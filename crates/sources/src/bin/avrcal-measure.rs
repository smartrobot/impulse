//! `avrcal-measure`: record a USB measurement microphone while the receiver
//! plays its Dirac sweeps, restore the receiver, and save the capture.
//!
//!   avrcal-measure devices
//!   avrcal-measure discover [--host IP]
//!   avrcal-measure record --host 192.168.1.85 --level -35 [--device umik]
//!   avrcal-measure set --out session/ CAPTURE_P0 [CAPTURE_P1 ...] [--cal umik.txt] [--npz set.npz]
//!
//! Ctrl-C cancels the sweep; the receiver is restored either way.

use avrcal_denon::Denon;
use avrcal_dirac::DiracClient;
use avrcal_dirac::proto::StimuliType;
use avrcal_capture::{self as capture, CaptureConfig, Recorder};
use avrcal_measurement_dsp::{AnalysisConfig, CaptureInput, analyze};
use avrcal_sources::receiver_sweep::capture_folder::{
    CaptureMeta, analyse_into, build_measurement_set, capture_input, load_capture_input, write_capture_folder,
};
use avrcal_sources::receiver_sweep::session::{EventLog, SessionConfig, measure};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(version, about = "Dirac measurement with a USB microphone (no filters are written)")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List capture devices (does not record).
    Devices,
    /// Record a few seconds from the microphone only (no receiver involved).
    MicCheck {
        #[arg(long, default_value = "umik")]
        device: String,
        #[arg(long, default_value_t = 1)]
        channel: u16,
        #[arg(long, default_value_t = 48000)]
        rate: u32,
        #[arg(long)]
        shared: bool,
        #[arg(long, default_value_t = 3.0)]
        seconds: f64,
        /// Also save the recording as this WAV file.
        #[arg(long)]
        wav: Option<PathBuf>,
    },
    /// Analyse a saved capture folder (avrcal or audyssy format).
    Analyze { folder: PathBuf },
    /// Build a measurement set from analysed capture folders, one per position
    /// (the first is position 0, the main listening position).
    Set {
        /// Output folder for manifest.json and ir/*.wav.
        #[arg(long)]
        out: PathBuf,
        /// UMIK-1 calibration file: apply its correction (optional, recommended).
        #[arg(long)]
        cal: Option<PathBuf>,
        /// Correction filter length in samples.
        #[arg(long, default_value_t = 8192)]
        cal_taps: usize,
        /// Also write the set as one numpy .npz (responses[position, channel, sample]).
        #[arg(long)]
        npz: Option<PathBuf>,
        #[arg(required = true)]
        captures: Vec<PathBuf>,
    },
    /// Find receivers and their DiracIO port (does not change anything).
    Discover {
        #[arg(long)]
        host: Option<IpAddr>,
    },
    /// Set the sweep level: one sweep at a safe volume measures every slot's
    /// peak, the volume (and a hot speaker's test signal) is set from it to
    /// put the loudest near -30 dBFS, and one more sweep confirms. Receiver
    /// restored after every sweep.
    LevelCheck {
        #[arg(long)]
        host: IpAddr,
        /// First run's volume, dB.
        #[arg(long, default_value_t = -45.0, allow_hyphen_values = true)]
        start: f64,
        #[arg(long, default_value = "umik")]
        device: String,
        #[arg(long, default_value_t = 1)]
        channel: u16,
        /// Most runs before giving up.
        #[arg(long, default_value_t = 8)]
        runs: u32,
        /// Captures go to <output>/level<N>.
        #[arg(long, default_value = "captures")]
        output: PathBuf,
    },
    /// Record continuously, run the receiver's sweeps, restore, save.
    Record {
        /// Receiver IP (its DiracIO port is discovered; it changes on restart).
        #[arg(long)]
        host: IpAddr,
        /// Receiver master volume during the stimulus, dB (-80..=-10, 0.5 dB steps). Sweeps play near full scale: start low.
        #[arg(long, default_value_t = -60.0, allow_hyphen_values = true)]
        level: f64,
        /// Substring of the microphone's device name.
        #[arg(long, default_value = "umik")]
        device: String,
        /// 1-based microphone input channel.
        #[arg(long, default_value_t = 1)]
        channel: u16,
        #[arg(long, default_value_t = 48000)]
        rate: u32,
        /// Shared device access (WASAPI shared mode; on Linux a non-`hw:` device) instead of direct.
        #[arg(long)]
        shared: bool,
        /// Optional microphone calibration file, copied unchanged.
        #[arg(long)]
        calibration: Option<PathBuf>,
        /// Output directory (a capture-<timestamp> folder is created in it).
        #[arg(long, default_value = "captures")]
        output: PathBuf,
        /// What the receiver plays: `sweep` (the measurement) or `pink`
        /// (pink noise, e.g. for a level check).
        #[arg(long, default_value = "sweep")]
        stimulus: String,
        /// Speaker indices to request, comma separated (0 = first speaker).
        #[arg(long, value_delimiter = ',', default_value = "0")]
        speakers: Vec<i32>,
        /// Give up on the stimulus stream after this many seconds (the
        /// receiver is restored either way).
        #[arg(long, default_value_t = 75)]
        deadline: u64,
        /// Per-speaker stimulus gain for this measurement, `index:dB`, comma
        /// separated (e.g. `5:-12` to turn a hot subwoofer's test signal down).
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        stimulus_gain: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("avrcal-measure: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<std::process::ExitCode, String> {
    match cli.command {
        Cmd::Devices => {
            for (name, id) in capture::list_devices().map_err(|e| e.to_string())? {
                println!("{name}\n    {id}");
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        Cmd::MicCheck { device, channel, rate, shared, seconds, wav } => {
            let cfg = CaptureConfig { device, rate, channel, exclusive: !shared };
            let recorder = Recorder::start(&cfg).map_err(|e| format!("microphone: {e}"))?;
            println!("{:?}", recorder.stream());
            let until = std::time::Instant::now() + Duration::from_secs_f64(seconds.max(0.1));
            while std::time::Instant::now() < until {
                if let Err(e) = recorder.check() {
                    println!("capture error: {e}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let rec = recorder.stop();
            let s = &rec.summary;
            let blocks = rec.blocks.len();
            let mean_block = if blocks > 0 { s.frames as f64 / blocks as f64 } else { 0.0 };
            println!(
                "frames {} ({:.3} s), blocks {blocks} (mean {mean_block:.0} frames), peak {:.1} dBFS, clipped {}, integrity {}",
                s.frames,
                s.frames as f64 / s.stream.rate as f64,
                s.peak_dbfs,
                s.clipped_samples,
                if s.sample_integrity_ok { "ok" } else { "FAILED" }
            );
            for e in &s.errors {
                println!("  error: {e}");
            }
            if let Some(p) = wav {
                rec.write_wav(&p).map_err(|e| e.to_string())?;
                println!("saved {}", p.display());
            }
            Ok(if s.sample_integrity_ok { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE })
        }
        Cmd::Analyze { folder } => {
            let input = load_capture_input(&folder)?;
            Ok(if run_analysis(&folder, &input) { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE })
        }
        Cmd::Set { out, cal, cal_taps, npz, captures } => build_set(&out, cal.as_deref(), cal_taps, npz.as_deref(), &captures).map(|()| std::process::ExitCode::SUCCESS),
        Cmd::Discover { host } => {
            let found = discover(host).await?;
            for r in &found {
                println!("{r:?}");
            }
            Ok(if found.is_empty() { std::process::ExitCode::FAILURE } else { std::process::ExitCode::SUCCESS })
        }
        Cmd::LevelCheck { host, start, device, channel, runs, output } => level_check(host, start, device, channel, runs, output).await,
        Cmd::Record { host, level, device, channel, rate, shared, calibration, output, stimulus, speakers, deadline, stimulus_gain } => {
            let gains = stimulus_gain
                .iter()
                .map(|g| {
                    let (i, db) = g.split_once(':').ok_or(format!("--stimulus-gain {g:?}: use index:dB"))?;
                    Ok((i.parse::<i32>().map_err(|e| format!("{g}: {e}"))?, db.parse::<f64>().map_err(|e| format!("{g}: {e}"))?))
                })
                .collect::<Result<Vec<(i32, f64)>, String>>()?;
            let stimulus = match stimulus.as_str() {
                "sweep" => StimuliType::LogSweepStimulus,
                "pink" => StimuliType::PinkNoiseStimulus,
                other => return Err(format!("--stimulus {other:?}: use sweep or pink")),
            };
            let play = Play { stimulus, speakers, deadline: Duration::from_secs(deadline), gains };
            record(host, level, device, channel, rate, !shared, calibration, output, play).await
        }
    }
}

async fn discover(host: Option<IpAddr>) -> Result<Vec<avrcal_discovery::Receiver>, String> {
    let opts = match host {
        Some(h) => avrcal_discovery::Options::for_host(h),
        None => avrcal_discovery::Options::default(),
    };
    avrcal_discovery::discover(&opts).await.map_err(|e| format!("discovery: {e}"))
}

async fn level_check(host: IpAddr, start: f64, device: String, channel: u16, runs: u32, output: PathBuf) -> Result<std::process::ExitCode, String> {
    use avrcal_sources::receiver_sweep::{ReceiverSweep, ReceiverSweepConfig};
    let mut sweep = ReceiverSweep::new(ReceiverSweepConfig {
        host,
        level_db: start,
        capture: CaptureConfig { device, rate: 48000, channel, exclusive: true },
        calibration: None,
        cal_taps: 8192,
        work_dir: output.clone(),
        stimulus_gains: Vec::new(),
    });
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = cancel_tx.send(true);
        }
    });
    let (mut level, mut gains) = (start, Vec::new());
    let mut outcome = Err(format!("no settled level after {runs} runs"));
    for n in 1..=runs {
        println!("run {n}: {level} dB, stimulus gains {gains:?}");
        let step = match sweep.level_step(n, level, &gains, &mut |_| {}, cancel_rx.clone()).await {
            Ok(s) => s,
            Err(e) => {
                outcome = Err(e.to_string());
                break;
            }
        };
        let cells: Vec<String> = step.slot_names.iter().zip(&step.slot_peaks).map(|(n, p)| format!("{n} {p:.1}")).collect();
        println!("  slot peaks dBFS: {}", cells.join(" | "));
        if step.receiver_restored == Some(false) {
            outcome = Err("the receiver was not restored; check its settings".into());
            break;
        }
        let Some(plan) = step.plan else {
            outcome = Err(format!("run {n} gave no slot peaks: {}", step.failed.unwrap_or_default()));
            break;
        };
        println!("  {}", plan.reason);
        if plan.done {
            println!("level: {} dB, stimulus gains {:?}", plan.level_db, plan.stimulus_gains);
            outcome = Ok(std::process::ExitCode::SUCCESS);
            break;
        }
        level = plan.level_db;
        gains = plan.stimulus_gains;
        if *cancel_rx.borrow() {
            outcome = Err("cancelled".into());
            break;
        }
    }
    let _ = sweep.restore_raw().await;
    outcome
}

/// What the session plays.
struct Play {
    stimulus: StimuliType,
    speakers: Vec<i32>,
    deadline: Duration,
    gains: Vec<(i32, f64)>,
}

#[allow(clippy::too_many_arguments)]
async fn record(
    host: IpAddr,
    level: f64,
    device: String,
    channel: u16,
    rate: u32,
    exclusive: bool,
    calibration: Option<PathBuf>,
    output: PathBuf,
    play: Play,
) -> Result<std::process::ExitCode, String> {
    let found = discover(Some(host)).await?;
    let rx = found.into_iter().next().ok_or(format!("no receiver answered discovery at {host}"))?;
    let addr = rx.dirac_address().ok_or(format!("{host} advertises no DiracIO port"))?;
    let dirac = DiracClient::connect(&addr).await.map_err(|e| format!("{addr}: {e}"))?;
    let denon = Denon::new(host.to_string());

    let stamp = chrono_like_stamp();
    let folder = output.join(format!("capture-{stamp}"));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    if let Some(c) = &calibration {
        std::fs::copy(c, folder.join("microphone-calibration.txt")).map_err(|e| format!("calibration: {e}"))?;
    }

    println!("Receiver: {} ({addr})", rx.name.as_deref().unwrap_or("?"));
    let cfg = CaptureConfig { device, rate, channel, exclusive };
    // The microphone is opened (and delivering) before the receiver is touched.
    let recorder = Recorder::start(&cfg).map_err(|e| format!("microphone: {e}"))?;
    let stream = recorder.stream().clone();
    println!(
        "Microphone: {} [{}, {} Hz, {}ch, channel {}]",
        stream.device,
        if stream.exclusive { "exclusive" } else { "shared" },
        stream.rate,
        stream.device_channels,
        stream.channel
    );
    println!("Level {level} dB. The receiver sweeps every speaker, then repeats Front Left (~45 s). Ctrl-C cancels and restores.");

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = cancel_tx.send(true);
        }
    });
    let session = SessionConfig {
        level_db: level,
        stimulus: play.stimulus,
        speakers: play.speakers,
        stream_deadline: play.deadline,
        stimulus_gains: play.gains,
        ..SessionConfig::default()
    };
    let sweep = play.stimulus == StimuliType::LogSweepStimulus;
    let mut log = EventLog::new();
    let outcome = measure(&dirac, Some(&denon), &recorder, &session, &mut log, cancel_rx).await;
    let peak = recorder.peak_dbfs();
    let recording = recorder.stop();

    let meta = CaptureMeta {
        host: host.to_string(),
        dirac_address: addr.clone(),
        name: rx.name.clone(),
        model: rx.model.clone(),
        level_db: level,
        tool: concat!("avrcal-measure ", env!("CARGO_PKG_VERSION")).into(),
    };
    let summary = write_capture_folder(&folder, &meta, &outcome, &log, &recording).map_err(|e| e.to_string())?;

    println!("\nStatus: {}", outcome.status);
    if let Some(e) = &outcome.error {
        println!("Error: {e}");
    }
    match outcome.receiver_restored {
        Some(true) => println!("Receiver restored."),
        Some(false) => println!("RESTORATION FAILED: {} -- check the receiver's mode and volume.", outcome.restoration_error.clone().unwrap_or_default()),
        None => println!("Receiver was not changed."),
    }
    println!("Microphone peak {peak:.1} dBFS, {} frames, integrity {}", recording.summary.frames, if recording.summary.sample_integrity_ok { "ok" } else { "FAILED" });
    if !recording.summary.errors.is_empty() {
        println!("Capture errors: {}", recording.summary.errors.join("; "));
    }
    if sweep && summary["usable_for_alignment_review"] == true {
        let input = capture_input(&outcome, &log, &recording)?;
        println!();
        run_analysis(&folder, &input);
    }
    println!("Files: {}", folder.display());
    Ok(if summary["usable_for_alignment_review"] == true { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE })
}

/// UTC timestamp YYYYMMDD-HHMMSS without a date crate.
fn chrono_like_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}


fn build_set(out: &std::path::Path, cal: Option<&std::path::Path>, cal_taps: usize, npz: Option<&std::path::Path>, captures: &[PathBuf]) -> Result<(), String> {
    let mut reports = Vec::new();
    for (position, folder) in captures.iter().enumerate() {
        let input = load_capture_input(folder)?;
        let a = analyze(&input, &AnalysisConfig::default()).map_err(|e| format!("{}: {e}", folder.display()))?;
        println!("position {position}: {} analysed", folder.display());
        reports.push((position as u32, a.report));
    }
    let pairs: Vec<(u32, &avrcal_measurement_dsp::AnalysisReport)> = reports.iter().map(|(p, r)| (*p, r)).collect();
    let extra = json!({ "captures": captures.iter().map(|p| p.display().to_string()).collect::<Vec<_>>() });
    let set = build_measurement_set(&pairs, cal, cal_taps, extra)?;
    set.write(out).map_err(|e| e.to_string())?;
    if let Some(path) = npz {
        avrcal_measurement::export::write_npz(&set, path).map_err(|e| e.to_string())?;
        println!("wrote {}", path.display());
    }
    println!("wrote {} responses ({} positions, channels {:?}) to {}", set.responses.len(), set.positions().len(), set.channels(), out.display());
    Ok(())
}

/// Analyse and write analysis.json, the clock-corrected WAV and per-slot
/// impulse responses; on failure write analysis-error.json. Returns success.
fn run_analysis(folder: &std::path::Path, input: &CaptureInput) -> bool {
    match analyse_into(folder, input) {
        Ok((result, files)) => {
            let r = &result.report;
            // analyze() fails at the first stage that does not pass, so a
            // result here means the corrected check passed too.
            let resid = r.corrected_drift.measured_gap_frames - r.corrected_drift.nominal_gap_frames;
            println!(
                "Alignment: clock drift {:.3} ppm (impulse correlation {:.4}, impulse SNR {:.1} dB, FL vs repeat {:.2} dB rms); corrected repeat {resid:+.3} samples from schedule",
                r.drift.drift_ppm, r.drift.correlation, r.drift.impulse_snr_db, r.drift.spectral_mismatch_db
            );
            for band in &r.channel_timing.bands {
                let cells: Vec<String> = band
                    .channels
                    .iter()
                    .map(|c| format!("{} {:+.2}", c.name, c.relative_onset_delay_ms))
                    .collect();
                println!("  {:>5}-{:<5} Hz  {}", band.band_hz.0, band.band_hz.1, cells.join(" | "));
            }
            println!("Wrote {files} analysis files (analysis.json, corrected WAV, impulse responses).");
            true
        }
        Err(e) => {
            println!("Alignment: FAILED: {e}");
            false
        }
    }
}
