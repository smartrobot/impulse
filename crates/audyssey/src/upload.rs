//! One-call coefficient upload: settings, display data and every filter, in
//! the order the receiver expects, with cleanup on failure.

use crate::client::{AudysseyClient, Error};
pub use crate::commands::EqType;
use crate::commands::{SETDAT_FIN, coef, set_setdat_chunks};
pub use crate::commands::coef::{Curve, DataType, Rate};

/// One filter: wire taps for a channel, curve and rate (1024 taps, 704 for `SW...`).
#[derive(Clone, Debug, PartialEq)]
pub struct CoefFilter {
    pub command_id: String,
    pub curve: Curve,
    pub rate: Rate,
    pub taps: Vec<f32>,
}

/// One channel's display curve for one EQ type (61 + 9 values).
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayItem {
    pub command_id: String,
    pub eq: EqType,
    pub fil: Vec<i32>,
    pub disp: Vec<i32>,
}

/// Everything one upload sends.
#[derive(Clone, Debug, PartialEq)]
pub struct UploadPlan {
    /// Every channel the receiver has; each needs 6 filters and 2 display items.
    pub channels: Vec<String>,
    /// `SET_SETDAT` fields in wire order, values as JSON text.
    pub setdat: Vec<(String, String)>,
    /// Display curves: empty skips `SET_DISFIL` (the receiver's EQ display is
    /// then not updated); otherwise one Audy and one Flat item per channel.
    pub display: Vec<DisplayItem>,
    /// Sent in this order.
    pub filters: Vec<CoefFilter>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UploadOptions {
    /// Channel codes of an XT32 receiver (`EQType` `MultEQXT32`).
    pub xt32: bool,
    pub griffin_lite: bool,
    /// From `GET_AVRINF` `DType`.
    pub dtype: DataType,
    /// From `GET_AVRINF` `CoefWaitTime.Init`; 0 skips `INIT_COEFS`.
    pub coef_wait_init_ms: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UploadReport {
    pub filters_sent: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    /// The plan is incomplete or malformed; nothing was sent.
    #[error("invalid upload: {0}")]
    Invalid(String),
    /// A step failed. Audyssey mode was aborted and exited; if that cleanup
    /// failed too, `cleanup` holds its error, the receiver may still be in
    /// Audyssey mode and the connection stays dirty.
    #[error("{step} failed: {source}{}", cleanup.as_ref().map(|e| format!("; cleanup failed: {e}")).unwrap_or_default())]
    Failed { step: String, source: Error, cleanup: Option<Error> },
}

const RATES: [Rate; 3] = [Rate::Hz32000, Rate::Hz44100, Rate::Hz48000];
const CURVES: [Curve; 2] = [Curve::Audyssey, Curve::Flat];

/// Everything to send, built before the first packet goes out.
struct Prepared {
    setdat: Vec<String>,
    coef: Vec<(String, Vec<coef::Chunk>)>,
}

fn prepare(plan: &UploadPlan, opts: &UploadOptions) -> Result<Prepared, UploadError> {
    let invalid = |m: String| Err(UploadError::Invalid(m));
    let mut codes = Vec::new();
    for id in &plan.channels {
        match coef::channel_code(id, opts.xt32, opts.griffin_lite) {
            Some(c) => codes.push(c),
            None => return invalid(format!("{id}: no channel code")),
        }
        for rate in RATES {
            for curve in CURVES {
                let n = plan.filters.iter().filter(|f| &f.command_id == id && f.rate == rate && f.curve == curve).count();
                if n != 1 {
                    return invalid(format!("{id} {rate:?} {curve:?}: {n} filters, need exactly 1"));
                }
            }
        }
        for eq in [EqType::Audy, EqType::Flat] {
            let n = plan.display.iter().filter(|d| &d.command_id == id && d.eq == eq).count();
            if !plan.display.is_empty() && n != 1 {
                return invalid(format!("{id} {eq:?}: {n} display items, need exactly 1 (or no display items at all)"));
            }
        }
    }
    for f in &plan.filters {
        if !plan.channels.contains(&f.command_id) {
            return invalid(format!("{}: filter for a channel not in the plan", f.command_id));
        }
        let want = if f.command_id.starts_with("SW") { 704 } else { 1024 };
        if f.taps.len() != want || f.taps.iter().any(|t| !t.is_finite()) {
            return invalid(format!("{} {:?} {:?}: needs {want} finite taps, got {}", f.command_id, f.rate, f.curve, f.taps.len()));
        }
    }
    for d in &plan.display {
        if d.fil.len() != 61 || d.disp.len() != 9 {
            return invalid(format!("{} {:?}: display needs 61 + 9 values", d.command_id, d.eq));
        }
    }
    let fields: Vec<(&str, String)> = plan.setdat.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let setdat = set_setdat_chunks(&fields).map_err(UploadError::Invalid)?;
    let mut coef = Vec::with_capacity(plan.filters.len());
    for f in &plan.filters {
        let code = codes[plan.channels.iter().position(|id| id == &f.command_id).expect("checked above")];
        let payload = coef::payload(coef::header(f.curve, f.rate, code), &f.taps, opts.dtype);
        let chunks = coef::chunks(&payload, true).map_err(UploadError::Invalid)?;
        coef.push((format!("SET_COEFDT {} {:?} {:?}", f.command_id, f.rate, f.curve), chunks));
    }
    Ok(Prepared { setdat, coef })
}

/// Send a complete plan: `ENTER_AUDY`, `SET_SETDAT`, `SET_DISFIL` if display
/// items are given (Audy items first), `INIT_COEFS` if required, every `SET_COEFDT`, `FINZ_COEFS`,
/// `SET_SETDAT` Fin, `EXIT_AUDMD`. The plan is checked first and nothing is
/// sent if it is incomplete. On a failure the receiver is told to abort and
/// leave Audyssey mode; the connection is left clean only if that worked.
pub async fn upload_filters(c: &mut AudysseyClient, plan: &UploadPlan, opts: &UploadOptions) -> Result<UploadReport, UploadError> {
    upload_filters_with_progress(c, plan, opts, |_, _, _| {}).await
}

/// Same as [`upload_filters`], reporting `(step_label, completed_steps, total_steps)`
/// before each wire stage so callers can render live progress.
pub async fn upload_filters_with_progress(
    c: &mut AudysseyClient,
    plan: &UploadPlan,
    opts: &UploadOptions,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<UploadReport, UploadError> {
    let prepared = prepare(plan, opts)?;
    match run(c, plan, opts, &prepared, &mut on_progress).await {
        Err(UploadError::Failed { step, source, .. }) => Err(UploadError::Failed { step, source, cleanup: abort_and_exit(c).await }),
        other => other,
    }
}

/// Abort and leave Audyssey mode. The connection is marked clean only after
/// `EXIT_AUDMD` got a reply (ACK or a rejection); otherwise the error is returned
/// and the connection stays dirty.
pub async fn abort_and_exit(c: &mut AudysseyClient) -> Option<Error> {
    let answered = |r: &Result<_, Error>| matches!(r, Ok(_) | Err(Error::Rejected { .. }));
    let abort = c.abort().await;
    if !answered(&abort) {
        return abort.err();
    }
    let exit = c.exit_audyssey().await;
    if answered(&exit) {
        c.clear_dirty();
        None
    } else {
        exit.err()
    }
}

async fn run(
    c: &mut AudysseyClient,
    plan: &UploadPlan,
    opts: &UploadOptions,
    prepared: &Prepared,
    on_progress: &mut impl FnMut(&str, usize, usize),
) -> Result<UploadReport, UploadError> {
    fn step<T>(name: impl Into<String>, r: Result<T, Error>) -> Result<T, UploadError> {
        r.map_err(|source| UploadError::Failed { step: name.into(), source, cleanup: None })
    }
    let total = 5 + plan.display.len() + usize::from(opts.coef_wait_init_ms != 0) + prepared.coef.len();
    let mut done = 0usize;
    let mut tick = |label: &str| {
        done += 1;
        on_progress(label, done, total);
    };

    tick("Entering Audyssey mode");
    step("ENTER_AUDY", c.enter_audyssey().await)?;
    tick("Sending speaker settings (SET_SETDAT)");
    step("SET_SETDAT", c.set_setting_data(&prepared.setdat).await)?;
    for eq in [EqType::Audy, EqType::Flat] {
        for id in &plan.channels {
            if let Some(d) = plan.display.iter().find(|d| &d.command_id == id && d.eq == eq) {
                let label = format!("Sending display curve ({id} {eq:?})");
                tick(&label);
                step(format!("SET_DISFIL {id} {eq:?}"), c.set_display_filter(eq, id, &d.fil, &d.disp).await)?;
            }
        }
    }
    if opts.coef_wait_init_ms != 0 {
        tick("Initializing DSP coefficients");
        step("INIT_COEFS", c.init_coefficients(|_| {}).await)?;
    }
    for (name, chunks) in &prepared.coef {
        tick(name);
        step(name.clone(), c.send_coefficients(chunks).await)?;
    }
    tick("Finalizing DSP coefficients");
    step("FINZ_COEFS", c.finalize_coefficients(|_| {}).await)?;
    tick("Committing calibration flag");
    step("SET_SETDAT Fin", c.set_setting_data(&[SETDAT_FIN.to_string()]).await)?;
    tick("Exiting Audyssey mode");
    step("EXIT_AUDMD", c.exit_audyssey().await)?;
    Ok(UploadReport { filters_sent: plan.filters.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{Framer, Packet};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn resp(command: &str, json: &str) -> Vec<u8> {
        let params = json.as_bytes();
        let mut name = command.as_bytes().to_vec();
        name.resize(10, 0);
        let size = 1 + 2 + 2 + 10 + 1 + 2 + params.len() + 1;
        let mut p = vec![b'R'];
        p.extend_from_slice(&(size as u16).to_be_bytes());
        p.extend_from_slice(&[0, 0]);
        p.extend_from_slice(&name);
        p.push(0);
        p.extend_from_slice(&(params.len() as u16).to_be_bytes());
        p.extend_from_slice(params);
        p.push(crate::packet::checksum(&p));
        p
    }

    /// A receiver that ACKs every request (NACKs the `nack_at`-th SET_COEFDT
    /// packet, 1-based) and records the command names it received.
    async fn receiver(nack_at: Option<usize>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut framer = Framer::default();
            let mut coef = 0;
            let mut buf = [0u8; 4096];
            loop {
                let n = match s.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                framer.push(&buf[..n]);
                while let Some(frame) = framer.next_frame().unwrap() {
                    let p = Packet::decode(&frame).unwrap();
                    seen.lock().unwrap().push(p.command.clone());
                    let comm = if p.command == "SET_COEFDT" {
                        coef += 1;
                        if Some(coef) == nack_at { "NACK" } else { "ACK" }
                    } else {
                        "ACK"
                    };
                    if s.write_all(&resp(&p.command, &format!(r#"{{"Comm":"{comm}"}}"#))).await.is_err() {
                        return;
                    }
                }
            }
        });
        (port, log)
    }

    fn plan(channels: &[&str]) -> UploadPlan {
        let mut filters = Vec::new();
        for rate in [Rate::Hz32000, Rate::Hz44100, Rate::Hz48000] {
            for curve in [Curve::Audyssey, Curve::Flat] {
                for id in channels {
                    let n = if id.starts_with("SW") { 704 } else { 1024 };
                    filters.push(CoefFilter { command_id: id.to_string(), curve, rate, taps: vec![0.0; n] });
                }
            }
        }
        let display = [EqType::Audy, EqType::Flat]
            .iter()
            .flat_map(|&eq| channels.iter().map(move |id| DisplayItem { command_id: id.to_string(), eq, fil: vec![0; 61], disp: vec![0; 9] }))
            .collect();
        UploadPlan {
            channels: channels.iter().map(|s| s.to_string()).collect(),
            setdat: vec![("AmpAssign".into(), r#""Zone2""#.into())],
            display,
            filters,
        }
    }

    fn opts() -> UploadOptions {
        UploadOptions { xt32: true, griffin_lite: false, dtype: DataType::Float, coef_wait_init_ms: 0 }
    }

    #[tokio::test]
    async fn rejects_incomplete_plan() {
        let (port, log) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let mut p = plan(&["FL", "SW1"]);
        p.filters.remove(3);
        let e = upload_filters(&mut c, &p, &opts()).await.unwrap_err().to_string();
        assert!(e.contains("SW1") && e.contains("Hz32000") && e.contains("Flat"), "{e}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_wrong_length() {
        let (port, _) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let mut p = plan(&["SW1"]);
        p.filters[0].taps = vec![0.0; 1024];
        let e = upload_filters(&mut c, &p, &opts()).await.unwrap_err().to_string();
        assert!(e.contains("704"), "{e}");
    }

    #[tokio::test]
    async fn full_sequence_in_order() {
        let (port, log) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let r = upload_filters(&mut c, &plan(&["FL", "SW1"]), &opts()).await.unwrap();
        assert_eq!(r.filters_sent, 12);
        let log = log.lock().unwrap().clone();
        let mut compact: Vec<String> = Vec::new();
        for cmd in log {
            if compact.last() != Some(&cmd) {
                compact.push(cmd);
            }
        }
        assert_eq!(compact, ["ENTER_AUDY", "SET_SETDAT", "SET_DISFIL", "SET_COEFDT", "FINZ_COEFS", "SET_SETDAT", "EXIT_AUDMD"]);
    }

    #[tokio::test]
    async fn nack_mid_upload_aborts_and_exits() {
        let (port, log) = receiver(Some(3)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let e = upload_filters(&mut c, &plan(&["FL"]), &opts()).await.unwrap_err();
        assert!(matches!(&e, UploadError::Failed { step, cleanup: None, .. } if step.starts_with("SET_COEFDT")), "{e}");
        let log = log.lock().unwrap().clone();
        let n = log.len();
        assert_eq!(&log[n - 2..], ["ABORT_OPRT", "EXIT_AUDMD"]);
        assert!(c.dirty_reason().is_none());
    }

    #[tokio::test]
    async fn empty_display_skips_set_disfil() {
        let (port, log) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let mut p = plan(&["FL"]);
        p.display.clear();
        upload_filters(&mut c, &p, &opts()).await.unwrap();
        assert!(!log.lock().unwrap().iter().any(|c| c == "SET_DISFIL"));
    }

    #[tokio::test]
    async fn partial_display_is_rejected() {
        let (port, _) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let mut p = plan(&["FL"]);
        p.display.pop();
        assert!(matches!(upload_filters(&mut c, &p, &opts()).await, Err(UploadError::Invalid(_))));
    }

    #[tokio::test]
    async fn failed_cleanup_leaves_connection_dirty_and_is_reported() {
        // The receiver goes silent at the 2nd SET_COEFDT packet: the step times
        // out, and so do ABORT and EXIT.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut framer = Framer::default();
            let mut coef = 0;
            let mut buf = [0u8; 4096];
            loop {
                let n = match s.read(&mut buf).await { Ok(0) | Err(_) => return, Ok(n) => n };
                framer.push(&buf[..n]);
                while let Some(frame) = framer.next_frame().unwrap() {
                    let p = Packet::decode(&frame).unwrap();
                    if p.command == "SET_COEFDT" { coef += 1; }
                    if coef >= 2 { continue; }
                    let _ = s.write_all(&resp(&p.command, r#"{"Comm":"ACK"}"#)).await;
                }
            }
        });
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        c.read_timeout = std::time::Duration::from_millis(200);
        let e = upload_filters(&mut c, &plan(&["FL"]), &opts()).await.unwrap_err();
        match e {
            UploadError::Failed { cleanup, .. } => assert!(cleanup.is_some()),
            other => panic!("{other}"),
        }
        assert!(c.dirty_reason().is_some());
    }

    #[tokio::test]
    async fn unchunkable_setting_is_rejected_before_sending() {
        let (port, log) = receiver(None).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let mut p = plan(&["FL"]);
        p.setdat.push(("SWSetup".into(), format!("\"{}\"", "x".repeat(600))));
        assert!(matches!(upload_filters(&mut c, &p, &opts()).await, Err(UploadError::Invalid(_))));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(log.lock().unwrap().is_empty());
    }
}
