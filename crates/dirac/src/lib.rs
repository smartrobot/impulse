//! Typed client for DiracIO, the `dio.endpoint.EndpointDevice` gRPC service
//! served by Dirac-enabled receivers (plain HTTP/2, no credentials).
//!
//! Wire messages are defined as `prost` structs in [`proto`].
//! Every method is raw: it sends exactly the request given and returns exactly
//! what the receiver answered. No retries, read-backs or state restoration
//! happen here.

pub mod proto;
pub mod rest;

use proto::*;
use std::time::Duration;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Status};
use tonic_prost::ProstCodec;

pub use tonic::{Code, Status as RpcStatus, Streaming};

/// Why the receiver could not serve a method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// `UNIMPLEMENTED` with no message: what gRPC returns for a method the
    /// server has no handler for.
    MethodAbsent,
    /// `UNIMPLEMENTED` with a message from the receiver's own handler,
    /// e.g. "No capture backend": the method exists but this device cannot
    /// serve it.
    Unavailable(String),
}

/// An error from one DiracIO call, carrying the method name.
#[derive(Debug, Clone)]
pub enum DiracError {
    /// The receiver answered `UNIMPLEMENTED`.
    Unsupported { method: String, reason: Unsupported },
    /// Any other gRPC status.
    Rpc { method: String, status: Status },
}

impl DiracError {
    pub fn from_status(method: &str, status: Status) -> Self {
        let method = method.to_string();
        let status = normalize(status);
        if status.code() == Code::Unimplemented {
            let reason = if status.message().is_empty() {
                Unsupported::MethodAbsent
            } else {
                Unsupported::Unavailable(status.message().to_string())
            };
            DiracError::Unsupported { method, reason }
        } else {
            DiracError::Rpc { method, status }
        }
    }

    pub fn method(&self) -> &str {
        match self {
            DiracError::Unsupported { method, .. } | DiracError::Rpc { method, .. } => method,
        }
    }

    pub fn is_unsupported(&self) -> bool {
        matches!(self, DiracError::Unsupported { .. })
    }

    /// The gRPC code the receiver returned.
    pub fn code(&self) -> Code {
        match self {
            DiracError::Unsupported { .. } => Code::Unimplemented,
            DiracError::Rpc { status, .. } => status.code(),
        }
    }

    /// The receiver's message text (may be empty).
    pub fn message(&self) -> &str {
        match self {
            DiracError::Unsupported { reason: Unsupported::MethodAbsent, .. } => "",
            DiracError::Unsupported { reason: Unsupported::Unavailable(m), .. } => m,
            DiracError::Rpc { status, .. } => status.message(),
        }
    }
}

impl std::fmt::Display for DiracError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiracError::Unsupported { method, reason: Unsupported::MethodAbsent } => {
                write!(f, "{method}: not implemented by this receiver")
            }
            DiracError::Unsupported { method, reason: Unsupported::Unavailable(m) } => {
                write!(f, "{method}: unavailable on this receiver ({m})")
            }
            DiracError::Rpc { method, status } => {
                write!(f, "{method}: {:?} {}", status.code(), status.message())
            }
        }
    }
}

impl std::error::Error for DiracError {}

pub type Result<T> = std::result::Result<T, DiracError>;

pub const SERVICE: &str = "dio.endpoint.EndpointDevice";

/// How a method streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unary,
    ServerStreaming,
    ClientStreaming,
    Bidi,
}

#[derive(Debug, Clone, Copy)]
pub struct MethodInfo {
    pub name: &'static str,
    pub request: &'static str,
    pub response: &'static str,
    pub kind: Kind,
}

#[derive(Clone)]
pub struct DiracClient {
    grpc: tonic::client::Grpc<Channel>,
    timeout: Duration,
    stream_deadline: Option<Duration>,
}

/// tonic reports its own client-side deadline as CANCELLED "Timeout expired",
/// which a receiver-side CANCELLED would be confused with. Report it as
/// DEADLINE_EXCEEDED: the request may still have taken effect on the receiver.
fn normalize(status: Status) -> Status {
    if status.code() == Code::Cancelled && status.message() == "Timeout expired" {
        Status::deadline_exceeded("client deadline exceeded (the receiver may still have applied the request)")
    } else {
        status
    }
}

impl DiracClient {
    /// Connect to `host:port` (the port is the `X_port` from the receiver's
    /// Dirac UPnP description; it changes after a receiver restart, so
    /// rediscover rather than reuse an old one). HTTP/2 keepalive pings make
    /// a dead connection fail instead of hanging.
    pub async fn connect(address: &str) -> std::result::Result<Self, tonic::transport::Error> {
        let channel = Endpoint::from_shared(format!("http://{address}"))?
            .connect_timeout(Duration::from_secs(5))
            .tcp_keepalive(Some(Duration::from_secs(10)))
            .http2_keep_alive_interval(Duration::from_secs(10))
            .keep_alive_timeout(Duration::from_secs(5))
            .keep_alive_while_idle(true)
            .connect()
            .await?;
        Ok(Self::from_channel(channel))
    }

    pub fn from_channel(channel: Channel) -> Self {
        Self { grpc: tonic::client::Grpc::new(channel), timeout: Duration::from_secs(5), stream_deadline: None }
    }

    /// Deadline for unary calls and for setting up streaming calls (default
    /// 5 s). Expiry is reported as `DeadlineExceeded`. Clients are cheap to
    /// clone, so a per-call deadline is `client.clone().with_timeout(d)`.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Whole-call deadline sent with streaming calls (`grpc-timeout`); the
    /// receiver ends the stream when it passes. Default: none.
    pub fn with_stream_deadline(mut self, deadline: Option<Duration>) -> Self {
        self.stream_deadline = deadline;
        self
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn ready(&mut self) -> std::result::Result<(), Status> {
        self.grpc
            .ready()
            .await
            .map_err(|e| Status::unavailable(format!("channel not ready: {e}")))
    }

    fn path(method: &str) -> PathAndQuery {
        PathAndQuery::from_maybe_shared(format!("/{SERVICE}/{method}")).expect("valid path")
    }

    /// Bound `fut` by the client timeout, reporting expiry as DEADLINE_EXCEEDED.
    async fn bounded<T>(
        timeout: Duration,
        fut: impl std::future::Future<Output = std::result::Result<T, Status>>,
    ) -> std::result::Result<T, Status> {
        match tokio::time::timeout(timeout, fut).await {
            Ok(r) => r.map_err(normalize),
            Err(_) => Err(Status::deadline_exceeded(format!(
                "client deadline of {timeout:?} exceeded (the receiver may still have applied the request)"
            ))),
        }
    }

    fn stream_request<T>(&self, message: T) -> Request<T> {
        let mut r = Request::new(message);
        if let Some(d) = self.stream_deadline {
            r.set_timeout(d);
        }
        r
    }

    async fn unary<Q, R>(&mut self, method: &'static str, req: Q) -> Result<R>
    where
        Q: prost::Message + Send + Sync + 'static,
        R: prost::Message + Default + Send + Sync + 'static,
    {
        let t = self.timeout;
        let r = Self::bounded(t, async {
            self.ready().await?;
            let mut request = Request::new(req);
            request.set_timeout(t);
            Ok(self.grpc.unary(request, Self::path(method), ProstCodec::<Q, R>::default()).await?.into_inner())
        })
        .await;
        r.map_err(|s| DiracError::from_status(method, s))
    }

    async fn server_streaming<Q, R>(&mut self, method: &'static str, req: Q) -> Result<Streaming<R>>
    where
        Q: prost::Message + Send + Sync + 'static,
        R: prost::Message + Default + Send + Sync + 'static,
    {
        let request = self.stream_request(req);
        let r = Self::bounded(self.timeout, async {
            self.ready().await?;
            Ok(self.grpc.server_streaming(request, Self::path(method), ProstCodec::<Q, R>::default()).await?.into_inner())
        })
        .await;
        r.map_err(|s| DiracError::from_status(method, s))
    }

    /// Not bounded by the client timeout: some servers send response
    /// headers only after the first request arrives on `reqs`.
    async fn bidi<Q, R, S>(&mut self, method: &'static str, reqs: S) -> Result<Streaming<R>>
    where
        Q: prost::Message + Send + Sync + 'static,
        R: prost::Message + Default + Send + Sync + 'static,
        S: tokio_stream::Stream<Item = Q> + Send + 'static,
    {
        let request = self.stream_request(reqs);
        self.ready().await.map_err(|s| DiracError::from_status(method, s))?;
        let r = self.grpc.streaming(request, Self::path(method), ProstCodec::<Q, R>::default()).await;
        r.map(|r| r.into_inner()).map_err(|s| DiracError::from_status(method, normalize(s)))
    }

    /// Call any unary method with pre-encoded bytes.
    pub async fn call_raw(&mut self, method: &str, request: Vec<u8>) -> std::result::Result<Vec<u8>, Status> {
        let t = self.timeout;
        Self::bounded(t, async {
            self.ready().await?;
            let mut req = Request::new(request);
            req.set_timeout(t);
            Ok(self.grpc.unary(req, Self::path(method), raw::RawCodec).await?.into_inner())
        })
        .await
    }

    /// Raw server-streaming call: each item is one encoded response message.
    /// Setup is bounded by the client timeout; items by the stream deadline.
    pub async fn call_raw_server_streaming(
        &mut self,
        method: &str,
        request: Vec<u8>,
    ) -> std::result::Result<Streaming<Vec<u8>>, Status> {
        let request = self.stream_request(request);
        Self::bounded(self.timeout, async {
            self.ready().await?;
            Ok(self.grpc.server_streaming(request, Self::path(method), raw::RawCodec).await?.into_inner())
        })
        .await
    }

    /// Raw client-streaming call (the `AudioBuffers` family needs this or bidi).
    pub async fn call_raw_client_streaming<S>(&mut self, method: &str, requests: S) -> std::result::Result<Vec<u8>, Status>
    where
        S: tokio_stream::Stream<Item = Vec<u8>> + Send + 'static,
    {
        let request = self.stream_request(requests);
        self.ready().await?;
        self.grpc.client_streaming(request, Self::path(method), raw::RawCodec).await.map(|r| r.into_inner()).map_err(normalize)
    }

    /// Raw bidirectional call. Not bounded by the client timeout (see `bidi`).
    pub async fn call_raw_bidi<S>(&mut self, method: &str, requests: S) -> std::result::Result<Streaming<Vec<u8>>, Status>
    where
        S: tokio_stream::Stream<Item = Vec<u8>> + Send + 'static,
    {
        let request = self.stream_request(requests);
        self.ready().await?;
        self.grpc.streaming(request, Self::path(method), raw::RawCodec).await.map(|r| r.into_inner()).map_err(normalize)
    }
}

macro_rules! endpoint {
    ($( $kind:ident $fn_name:ident $name:literal ($req:ident) -> $resp:ident; )*) => {
        /// Every method in registration order.
        pub const METHODS: &[MethodInfo] = &[
            $( MethodInfo {
                name: $name,
                request: stringify!($req),
                response: stringify!($resp),
                kind: endpoint!(@kind $kind),
            }, )*
        ];
        impl DiracClient {
            $( endpoint!(@method $kind $fn_name $name $req $resp); )*
        }
    };
    (@kind unary) => { Kind::Unary };
    (@kind server) => { Kind::ServerStreaming };
    (@kind client) => { Kind::ClientStreaming };
    (@kind bidi) => { Kind::Bidi };
    (@method unary $fn_name:ident $name:literal $req:ident $resp:ident) => {
        #[doc = concat!("`", $name, "(", stringify!($req), ") -> ", stringify!($resp), "`")]
        pub async fn $fn_name(&mut self, request: $req) -> Result<$resp> {
            self.unary($name, request).await
        }
    };
    (@method server $fn_name:ident $name:literal $req:ident $resp:ident) => {
        #[doc = concat!("`", $name, "(", stringify!($req), ") -> stream ", stringify!($resp), "`")]
        pub async fn $fn_name(&mut self, request: $req) -> Result<Streaming<$resp>> {
            self.server_streaming($name, request).await
        }
    };
    (@method client $fn_name:ident $name:literal $req:ident $resp:ident) => {
        #[doc = concat!("`", $name, "(stream ", stringify!($req), ") -> ", stringify!($resp), "`")]
        pub async fn $fn_name<S>(&mut self, requests: S) -> Result<$resp>
        where S: tokio_stream::Stream<Item = $req> + Send + 'static {
            self.client_streaming($name, requests).await
        }
    };
    (@method bidi $fn_name:ident $name:literal $req:ident $resp:ident) => {
        #[doc = concat!("`", $name, "(stream ", stringify!($req), ") -> stream ", stringify!($resp), "`")]
        pub async fn $fn_name<S>(&mut self, requests: S) -> Result<Streaming<$resp>>
        where S: tokio_stream::Stream<Item = $req> + Send + 'static {
            self.bidi($name, requests).await
        }
    };
}

endpoint! {
    unary  get_device_info            "GetDeviceInfo"            (Void) -> DeviceInfo;
    unary  get_speaker_info           "GetSpeakerInfo"           (Index) -> SpeakerInfo;
    unary  get_pink_noise_info        "GetPinkNoiseInfo"         (Variant) -> PinkNoiseInfo;
    unary  get_log_sweep_info         "GetLogSweepInfo"          (Variant) -> LogSweepInfo;
    unary  get_slot_info              "GetSlotInfo"              (Index) -> SlotInfo;
    unary  get_speaker_gain_info      "GetSpeakerGainInfo"       (Void) -> GainInfo;
    unary  get_stimuli_gain_info      "GetStimuliGainInfo"       (Void) -> GainInfo;
    unary  get_speaker_gain           "GetSpeakerGain"           (Void) -> Gain;
    unary  get_stimuli_gain           "GetStimuliGain"           (Index) -> StimuliGain;
    unary  set_speaker_gain           "SetSpeakerGain"           (Gain) -> Void;
    unary  set_stimuli_gain           "SetStimuliGain"           (StimuliGain) -> Void;
    unary  get_operation_mode         "GetOperationMode"         (Void) -> OperationMode;
    unary  set_operation_mode         "SetOperationMode"         (OperationMode) -> Void;
    unary  prepare_stimuli            "PrepareStimuli"           (StimuliPrepare) -> Void;
    server start_stimuli              "StartStimuli"             (StimuliStart) -> Progress;
    unary  get_active_slot            "GetActiveSlot"            (Void) -> Index;
    unary  set_active_slot            "SetActiveSlot"            (Index) -> Void;
    unary  begin_filter_transfer      "BeginFilterTransfer"      (SlotInfo) -> Void;
    unary  set_transfer_cell          "SetTransferCell"          (CellIndex) -> Void;
    unary  set_input_gain_delay       "SetInputGainDelay"        (GainDelay) -> Void;
    unary  set_filter_channel_names   "SetFilterChannelNames"    (ChannelNames) -> Void;
    server end_filter_transfer        "EndFilterTransfer"        (Index) -> Progress;
    unary  delete_slot                "DeleteSlot"               (Index) -> Void;
    bidi   notifications              "Notifications"            (ClientNotificationInfo) -> NotificationInfo;
    unary  get_filter_info            "GetFilterInfo"            (FilterInfoQuery) -> FilterInfo;
    unary  set_filter_common          "SetFilterCommon"          (FilterCommon) -> Void;
    unary  set_filter_cell            "SetFilterCell"            (FilterCell) -> Void;
}

mod raw {
    use bytes::{Buf, BufMut};
    use tonic::Status;
    use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};

    #[derive(Default, Clone, Copy)]
    pub struct RawCodec;

    impl Codec for RawCodec {
        type Encode = Vec<u8>;
        type Decode = Vec<u8>;
        type Encoder = RawCodec;
        type Decoder = RawCodec;
        fn encoder(&mut self) -> Self::Encoder { RawCodec }
        fn decoder(&mut self) -> Self::Decoder { RawCodec }
    }

    impl Encoder for RawCodec {
        type Item = Vec<u8>;
        type Error = Status;
        fn encode(&mut self, item: Vec<u8>, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
            dst.put_slice(&item);
            Ok(())
        }
    }

    impl Decoder for RawCodec {
        type Item = Vec<u8>;
        type Error = Status;
        fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Vec<u8>>, Status> {
            let mut out = vec![0; src.remaining()];
            src.copy_to_slice(&mut out);
            Ok(Some(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unimplemented_is_classified() {
        let absent = DiracError::from_status("GetSpeakerFilter", Status::unimplemented(""));
        assert!(matches!(absent, DiracError::Unsupported { reason: Unsupported::MethodAbsent, .. }));
        let unavailable = DiracError::from_status("GetMicInfo", Status::unimplemented("No capture backend"));
        assert_eq!(unavailable.message(), "No capture backend");
        assert!(unavailable.is_unsupported());
        let other = DiracError::from_status("GetDRFIRInfo", Status::invalid_argument("variant out of range"));
        assert!(!other.is_unsupported());
        assert_eq!(other.code(), Code::InvalidArgument);
        assert_eq!(other.method(), "GetDRFIRInfo");
    }
}
