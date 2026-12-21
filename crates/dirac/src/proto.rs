//! Protobuf wire message definitions for `dio.endpoint.EndpointDevice`
//! gRPC interoperability (hand-written `prost` structs — no binary descriptor dumps
//! and no `protoc` build dependency).

use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct Void {}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct Index {
    #[prost(int32, tag = "1")]
    pub i: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct Variant {
    #[prost(int32, tag = "1")]
    pub v: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct Uuid {
    #[prost(uint64, tag = "1")]
    pub low: u64,
    #[prost(uint64, tag = "2")]
    pub high: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct CellIndex {
    #[prost(int32, tag = "1")]
    pub input_idx: i32,
    #[prost(int32, tag = "2")]
    pub output_idx: i32,
    #[prost(int32, tag = "3")]
    pub section_idx: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct DeviceInfo {
    #[prost(string, tag = "1")]
    pub manufacturer: String,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub model_name: String,
    #[prost(string, tag = "4")]
    pub unique_device_identifier: String,
    #[prost(int32, tag = "5")]
    pub num_speakers: i32,
    #[prost(int32, tag = "6")]
    pub num_mics: i32,
    #[prost(int32, tag = "7")]
    pub num_filter_slots: i32,
    #[prost(string, tag = "8")]
    pub system_name: String,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct SpeakerInfo {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(int32, tag = "2")]
    pub r#type: i32,
    #[prost(int32, tag = "3")]
    pub group_id: i32,
    #[prost(float, tag = "4")]
    pub pos_x: f32,
    #[prost(float, tag = "5")]
    pub pos_y: f32,
    #[prost(float, tag = "6")]
    pub pos_z: f32,
    #[prost(float, tag = "7")]
    pub rot_x: f32,
    #[prost(float, tag = "8")]
    pub rot_y: f32,
    #[prost(float, tag = "9")]
    pub rot_z: f32,
    #[prost(map = "string, string", tag = "10")]
    pub key_values: HashMap<String, String>,
    #[prost(float, tag = "11")]
    pub cutoff_low: f32,
    #[prost(float, tag = "12")]
    pub cutoff_high: f32,
    #[prost(message, optional, tag = "13")]
    pub associated_input: Option<Index>,
    #[prost(int32, tag = "14")]
    pub label: i32,
    #[prost(bool, tag = "15")]
    pub exclude_from_support: bool,
    #[prost(int32, repeated, tag = "16")]
    pub overlapping_speaker_indices: Vec<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct OperationMode {
    #[prost(bool, tag = "1")]
    pub gain_enabled: bool,
    #[prost(bool, tag = "2")]
    pub delay_enabled: bool,
    #[prost(bool, tag = "3")]
    pub filtering_enabled: bool,
    #[prost(bool, tag = "4")]
    pub measure_enabled: bool,
    #[prost(bool, tag = "5")]
    pub streaming_enabled: bool,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct GainInfo {
    #[prost(double, tag = "1")]
    pub min_value: f64,
    #[prost(double, tag = "2")]
    pub step_size: f64,
    #[prost(double, tag = "3")]
    pub max_value: f64,
    #[prost(string, tag = "4")]
    pub units: String,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct Gain {
    #[prost(double, tag = "1")]
    pub gain: f64,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct GainDelay {
    #[prost(int32, tag = "1")]
    pub input_idx: i32,
    #[prost(float, tag = "2")]
    pub gain_db: f32,
    #[prost(float, tag = "3")]
    pub delay_ms: f32,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct StimuliGain {
    #[prost(int32, tag = "1")]
    pub index: i32,
    #[prost(double, tag = "2")]
    pub gain: f64,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct PinkNoiseInfo {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(float, tag = "2")]
    pub samplerate: f32,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct LogSweepInfo {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(float, tag = "2")]
    pub samplerate: f32,
    #[prost(float, tag = "3")]
    pub start_freq: f32,
    #[prost(float, tag = "4")]
    pub end_freq: f32,
    #[prost(int32, tag = "5")]
    pub length: i32,
    #[prost(int32, tag = "6")]
    pub silence: i32,
    #[prost(int32, tag = "7")]
    pub num_periods: i32,
    #[prost(double, tag = "8")]
    pub fade_out_tail_hz: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration)]
#[repr(i32)]
pub enum StimuliType {
    PeriodicSweepStimulus = 0,
    PinkNoiseStimulus = 1,
    MlsStimulus = 2,
    LogSweepStimulus = 3,
    OverlappedLogSweepStimulus = 4,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct Stimulus {
    #[prost(enumeration = "StimuliType", tag = "1")]
    pub r#type: i32,
    #[prost(int32, tag = "2")]
    pub variant: i32,
    #[prost(bool, tag = "15")]
    pub supports_override: bool,
    #[prost(oneof = "stimulus::Info", tags = "11, 13")]
    pub info: Option<stimulus::Info>,
}

pub mod stimulus {
    #[derive(Clone, Copy, PartialEq, ::prost::Oneof)]
    pub enum Info {
        #[prost(message, tag = "11")]
        PinkNoiseInfo(super::PinkNoiseInfo),
        #[prost(message, tag = "13")]
        LogSweepInfo(super::LogSweepInfo),
    }
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct StimuliPrepare {
    #[prost(message, optional, tag = "1")]
    pub stimulus: Option<Stimulus>,
    #[prost(int32, repeated, tag = "4")]
    pub speaker_idxs: Vec<i32>,
    #[prost(bool, tag = "5")]
    pub stream_recording: bool,
    #[prost(int32, repeated, tag = "6")]
    pub speaker_offsets: Vec<i32>,
    #[prost(bool, tag = "7")]
    pub loop_mode: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct StimuliStart {
    #[prost(uint64, tag = "1")]
    pub start_time: u64,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct Progress {
    #[prost(float, tag = "1")]
    pub progress: f32,
    #[prost(string, tag = "2")]
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration)]
#[repr(i32)]
pub enum ClientChangeType {
    MeasurementModeEntered = 0,
    MeasurementModeExited = 1,
}

#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct ClientNotificationInfo {
    #[prost(enumeration = "ClientChangeType", repeated, tag = "1")]
    pub changes: Vec<i32>,
}

#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct NotificationInfo {
    #[prost(int32, repeated, tag = "1")]
    pub changes: Vec<i32>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct SlotInfo {
    #[prost(int32, tag = "1")]
    pub slot_index: i32,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub filter_type_name: String,
    #[prost(int32, tag = "4")]
    pub num_inputs: i32,
    #[prost(int32, tag = "5")]
    pub num_outputs: i32,
    #[prost(int32, tag = "6")]
    pub max_delay: i32,
    #[prost(float, tag = "7")]
    pub min_gain: f32,
    #[prost(float, tag = "8")]
    pub max_gain: f32,
    #[prost(int32, tag = "9")]
    pub num_sections: i32,
    #[prost(int64, tag = "10")]
    pub creation_time: i64,
    #[prost(message, optional, tag = "11")]
    pub unique_id: Option<Uuid>,
    #[prost(string, tag = "12")]
    pub description: String,
    #[prost(int32, repeated, tag = "13")]
    pub sub_sampling_factor: Vec<i32>,
}

#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct ChannelNames {
    #[prost(string, repeated, tag = "1")]
    pub inputs: Vec<String>,
    #[prost(string, repeated, tag = "2")]
    pub outputs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration)]
#[repr(i32)]
pub enum FilterType {
    FirFilter = 0,
    IirFilter = 1,
    FiirFilter = 2,
    DualRateFilter = 3,
    ParametricIirFilter = 4,
    DelaygainFilter = 5,
    MultiRateFilter = 6,
    ResampleFilter = 7,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct FilterInfoQuery {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(enumeration = "FilterType", tag = "2")]
    pub r#type: i32,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct FirInfo {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(float, tag = "2")]
    pub samplerate: f32,
    #[prost(int32, tag = "3")]
    pub num_fir_taps: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct MrfirLayerInfo {
    #[prost(int32, tag = "1")]
    pub num_fir_taps: i32,
    #[prost(int32, tag = "2")]
    pub max_bulk_delay: i32,
    #[prost(int32, tag = "3")]
    pub resample_info_variant: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct MrfirInfo {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(float, tag = "2")]
    pub samplerate: f32,
    #[prost(message, repeated, tag = "3")]
    pub layers: Vec<MrfirLayerInfo>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Message)]
pub struct ResampleStageInfo {
    #[prost(int32, tag = "1")]
    pub factor: i32,
    #[prost(oneof = "resample_stage_info::MaxCoeffs", tags = "2, 3")]
    pub max_coeffs: Option<resample_stage_info::MaxCoeffs>,
}

pub mod resample_stage_info {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, ::prost::Oneof)]
    pub enum MaxCoeffs {
        #[prost(int32, tag = "2")]
        NumSos(i32),
        #[prost(int32, tag = "3")]
        NumFirTaps(i32),
    }
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ResampleInfo {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(int32, tag = "2")]
    pub r#type: i32,
    #[prost(message, repeated, tag = "3")]
    pub stages: Vec<ResampleStageInfo>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct FilterInfo {
    #[prost(oneof = "filter_info::Info", tags = "1, 6, 7")]
    pub info: Option<filter_info::Info>,
}

pub mod filter_info {
    #[derive(Clone, PartialEq, ::prost::Oneof)]
    pub enum Info {
        #[prost(message, tag = "1")]
        Fir(super::FirInfo),
        #[prost(message, tag = "6")]
        Mrfir(super::MrfirInfo),
        #[prost(message, tag = "7")]
        Resample(super::ResampleInfo),
    }
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct Fir {
    #[prost(message, optional, tag = "1")]
    pub info: Option<FirInfo>,
    #[prost(float, repeated, tag = "2")]
    pub fir_taps: Vec<f32>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct MrfirLayer {
    #[prost(message, optional, tag = "1")]
    pub fir: Option<Fir>,
    #[prost(int32, tag = "2")]
    pub bulk_delay: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct Mrfir {
    #[prost(message, optional, tag = "1")]
    pub info: Option<MrfirInfo>,
    #[prost(message, repeated, tag = "2")]
    pub layers: Vec<MrfirLayer>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct FilterCell {
    #[prost(int32, tag = "1")]
    pub input_idx: i32,
    #[prost(int32, tag = "2")]
    pub output_idx: i32,
    #[prost(int32, tag = "20")]
    pub cell_delay: i32,
    #[prost(oneof = "filter_cell::Filter", tags = "7, 9")]
    pub filter: Option<filter_cell::Filter>,
}

pub mod filter_cell {
    #[derive(Clone, PartialEq, ::prost::Oneof)]
    pub enum Filter {
        #[prost(message, tag = "7")]
        Fir(super::Fir),
        #[prost(message, tag = "9")]
        Mrfir(super::Mrfir),
    }
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ResampleStage {
    #[prost(int32, tag = "1")]
    pub factor: i32,
    #[prost(oneof = "resample_stage::Coeffs", tags = "3")]
    pub coeffs: Option<resample_stage::Coeffs>,
}

pub mod resample_stage {
    #[derive(Clone, PartialEq, ::prost::Oneof)]
    pub enum Coeffs {
        #[prost(message, tag = "3")]
        Fir(super::Fir),
    }
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ResampleCoeffsCommon {
    #[prost(int32, tag = "1")]
    pub variant: i32,
    #[prost(int32, tag = "2")]
    pub r#type: i32,
    #[prost(message, repeated, tag = "3")]
    pub stages: Vec<ResampleStage>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct FilterCommon {
    #[prost(oneof = "filter_common::Common", tags = "2")]
    pub common: Option<filter_common::Common>,
}

pub mod filter_common {
    #[derive(Clone, PartialEq, ::prost::Oneof)]
    pub enum Common {
        #[prost(message, tag = "2")]
        Resample(super::ResampleCoeffsCommon),
    }
}
