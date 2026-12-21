//! Audio-nerd measurement review analytics: transforms any [`MeasurementSet`]
//! (live active session or loaded from disk) into frequency response, excess
//! phase, group delay, normalized impulse/step response (polarity), ETC, and
//! Cumulative Spectral Decay (CSD) waterfall slices for interactive UI plots.

use avrcal_measurement::MeasurementSet;
use realfft::RealFftPlanner;
use serde::Serialize;
use std::f64::consts::PI;

const FR_POINTS: usize = 240;
const FR_MIN_HZ: f64 = 10.0;
const FR_MAX_HZ: f64 = 22_000.0;

const WF_POINTS: usize = 120;
const WF_MIN_HZ: f64 = 20.0;
const WF_MAX_HZ: f64 = 500.0;
const WF_TIMES_MS: [f64; 25] = [
    0.0, 12.5, 25.0, 37.5, 50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 137.5, 150.0,
    162.5, 175.0, 187.5, 200.0, 212.5, 225.0, 237.5, 250.0, 262.5, 275.0, 287.5, 300.0,
];

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct ReviewData {
    pub title: String,
    pub sample_rate: u32,
    pub channels: Vec<String>,
    pub positions: Vec<u32>,
    /// Log-spaced frequency grid for SPL, phase, and group delay (Hz).
    pub freqs_hz: Vec<f64>,
    /// Log-spaced bass/mid frequency grid for CSD waterfall (Hz).
    pub waterfall_freqs_hz: Vec<f64>,
    /// Time slice offsets for CSD waterfall (ms).
    pub waterfall_times_ms: Vec<f64>,
    pub traces: Vec<ChannelTrace>,
}

/// Multi-way polarity diagnostics derived from causal band-limited onset detection.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PolarityInfo {
    /// Confidence in the primary LF/woofer polarity call (`0.0..=1.0`).
    /// Calls below `0.35` are downgraded to `polarity = 0` (`~ Uncertain`).
    pub confidence: f64,
    /// Human-readable description of the primary passband used (e.g. `"Woofer 120–260 Hz"`).
    pub band_label: String,
    /// Detected LF/woofer causal onset offset relative to broadband peak (ms).
    pub onset_ms: f64,
    /// Midrange band (`700–2500 Hz`) causal onset polarity (`+1`, `-1`, or `0` uncertain) for mains.
    pub mid_polarity: Option<i8>,
    /// High-frequency / tweeter band (`4.5–15 kHz`) causal onset polarity for mains.
    pub hf_polarity: Option<i8>,
    /// Normalized woofer-band cross-correlation `r` (`-1.0..=1.0`) against `FL` at the same position.
    /// Positive means in-phase with `FL`; negative means inverted relative to `FL` (immune to global
    /// mic/preamp/interface polarity inversion).
    pub rel_vs_ref: Option<f64>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct ChannelTrace {
    pub position: u32,
    pub channel: String,
    /// Unsmoothed SPL magnitude (dB, shared relative scale across all channels).
    pub mag_db: Vec<f64>,
    /// Arrival-aligned wrapped phase (degrees, -180..180).
    pub phase_deg: Vec<f64>,
    /// Group delay (ms) derived from arrival-aligned phase.
    pub group_delay_ms: Vec<f64>,
    /// Impulse response time axis (ms relative to channel peak) and signed normalized amplitude.
    pub ir_time_ms: Vec<f64>,
    pub ir_norm: Vec<f64>,
    /// Step response time axis (ms relative to channel peak) and signed normalized amplitude.
    pub step_time_ms: Vec<f64>,
    pub step_norm: Vec<f64>,
    /// Energy-Time Curve (dB relative to peak, -2..+60 ms).
    pub etc_time_ms: Vec<f64>,
    pub etc_db: Vec<f64>,
    /// CSD waterfall slices: `waterfall_db[slice_idx][freq_idx]` (dB).
    pub waterfall_db: Vec<Vec<f64>>,
    /// Acoustic arrival time relative to `reference_index` (ms).
    pub arrival_ms: f64,
    /// Arrival offset relative to Front Left at position 0 (ms).
    pub rel_delay_ms: f64,
    /// Distance equivalent of `rel_delay_ms` (m).
    pub rel_distance_m: f64,
    /// Primary LF / woofer acoustic polarity (`+1` Normal, `-1` Inverted, `0` Uncertain).
    pub polarity: i8,
    /// Multi-way polarity breakdown, confidence, and relative correlation vs `FL`.
    pub polarity_info: PolarityInfo,
    /// Band-averaged level relative to Front Left at position 0 (dB).
    pub rel_level_db: f64,
    /// Linear peak amplitude on the set's shared scale.
    pub peak_linear: f64,
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn lowpass(fc: f64, rate: f64, q: f64) -> Self {
        let fc = fc.clamp(1.0, rate * 0.45);
        let k = (PI * fc / rate).tan();
        let k2 = k * k;
        let norm = 1.0 / (1.0 + k / q + k2);
        let b0 = k2 * norm;
        Self {
            b0,
            b1: 2.0 * b0,
            b2: b0,
            a1: 2.0 * (k2 - 1.0) * norm,
            a2: (1.0 - k / q + k2) * norm,
        }
    }

    fn highpass(fc: f64, rate: f64, q: f64) -> Self {
        let fc = fc.clamp(1.0, rate * 0.45);
        let k = (PI * fc / rate).tan();
        let k2 = k * k;
        let norm = 1.0 / (1.0 + k / q + k2);
        Self {
            b0: norm,
            b1: -2.0 * norm,
            b2: norm,
            a1: 2.0 * (k2 - 1.0) * norm,
            a2: (1.0 - k / q + k2) * norm,
        }
    }

    fn apply(&self, input: &[f64]) -> Vec<f64> {
        let mut out = Vec::with_capacity(input.len());
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in input {
            let y = self.b0 * x + s1;
            s1 = self.b1 * x - self.a1 * y + s2;
            s2 = self.b2 * x - self.a2 * y;
            out.push(y);
        }
        out
    }
}

const BUTTER2_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;
const BUTTER4_Q1: f64 = 0.541_196_100_146_197;
const BUTTER4_Q2: f64 = 1.306_562_964_876_376_6;

fn causal_lp2(x: &[f64], fc: f64, rate: f64) -> Vec<f64> {
    Biquad::lowpass(fc, rate, BUTTER2_Q).apply(x)
}

fn causal_hp2(x: &[f64], fc: f64, rate: f64) -> Vec<f64> {
    Biquad::highpass(fc, rate, BUTTER2_Q).apply(x)
}

fn causal_lp4(x: &[f64], fc: f64, rate: f64) -> Vec<f64> {
    let s1 = Biquad::lowpass(fc, rate, BUTTER4_Q1).apply(x);
    Biquad::lowpass(fc, rate, BUTTER4_Q2).apply(&s1)
}

fn causal_bandpass_asym(x: &[f64], hp_fc: f64, lp_fc: f64, rate: f64) -> Vec<f64> {
    let hp = causal_hp2(x, hp_fc, rate);
    causal_lp4(&hp, lp_fc, rate)
}

#[allow(clippy::too_many_arguments)]
fn detect_causal_onset(
    y: &[f64],
    peak_idx: usize,
    rate: f64,
    win_start_ms: f64,
    win_end_ms: f64,
    noise_start_ms: f64,
    noise_end_ms: f64,
    rel_thresh: f64,
) -> (i8, f64, f64) {
    let idx_at = |ms: f64| -> usize {
        let delta = (ms * rate / 1000.0).round() as isize;
        (peak_idx as isize + delta).clamp(0, y.len() as isize) as usize
    };
    let n0 = idx_at(noise_start_ms);
    let n1 = idx_at(noise_end_ms);
    let a = idx_at(win_start_ms);
    let b = idx_at(win_end_ms);
    if b <= a + 3 {
        return (0, 0.0, 0.0);
    }

    let noise_rms = if n1 > n0 + 16 {
        let mean_sq: f64 = y[n0..n1].iter().map(|&v| v * v).sum::<f64>() / (n1 - n0) as f64;
        mean_sq.sqrt()
    } else {
        0.0
    };

    let seg = &y[a..b];
    let mx = seg.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    if mx < 1e-12 || (noise_rms > 0.0 && mx < 4.5 * noise_rms) {
        return (0, 0.0, 0.0);
    }

    let gate = (rel_thresh * mx).max(4.5 * noise_rms);
    for i in 1..seg.len() - 1 {
        let v = seg[i];
        let is_ext = (v > 0.0 && v >= seg[i - 1] && v >= seg[i + 1])
            || (v < 0.0 && v <= seg[i - 1] && v <= seg[i + 1]);
        if is_ext && v.abs() >= gate {
            let ratio = v.abs() / mx;
            let conf_ratio = if ratio > 0.15 { ((ratio - 0.15) / 0.45).clamp(0.0, 1.0) } else { 0.1 };
            let conf_snr = if noise_rms > 1e-15 {
                let snr_db = 20.0 * (v.abs() / noise_rms).max(1.0).log10();
                ((snr_db - 12.0) / 24.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let conf = (0.65 * conf_ratio + 0.35 * conf_snr).clamp(0.0, 1.0);
            let t_ms = ((a + i) as f64 - peak_idx as f64) * 1000.0 / rate;
            let sign = if v >= 0.0 { 1 } else { -1 };
            return (sign, conf, t_ms);
        }
    }
    (0, 0.0, 0.0)
}

/// Analyze acoustic polarity across driver bands using adaptive causal onset detection.
///
/// - **Subwoofers (`is_sub` or energy concentrated `<150 Hz`):** causal 2nd-order LP at `100 Hz`,
///   searching backward to `pk - 24 ms` so resonant room modes amplifying the 2nd half-cycle never
///   invert the call.
/// - **Full-range / 2-way / 3-way mains:** causal `HP 120 Hz (2nd) + LP 260 Hz (4th)` in `[0..+3.8 ms]`
///   — cleanly above `80 Hz` AVR bass management and below `300 Hz+` mid/tweeter crossovers.
/// - **Small satellites / Atmos heights** (where `120–260 Hz` is `>10 dB` below `260–1000 Hz`):
///   automatically adapts the primary band upward to `180–420 Hz`.
/// - Also reports Mid (`700–2500 Hz`) and HF (`4.5–15 kHz`) causal onsets for multi-way crossover
///   diagnostics, and downgrades low-confidence calls (`< 0.35`) to `0` (`~ Uncertain`).
fn analyze_multiway_polarity(
    samples: &[f64],
    peak_idx: usize,
    rate: f64,
    is_sub: bool,
    freqs_hz: &[f64],
    mag_db: &[f64],
) -> (i8, PolarityInfo, Vec<f64>) {
    // Also detect band-limited sub-only channels even if channel name isn't SW*/LFE.
    let sub_band_db = band_mean_db(freqs_hz, mag_db, 25.0, 100.0);
    let woofer_db = band_mean_db(freqs_hz, mag_db, 120.0, 260.0);
    let lower_mid_db = band_mean_db(freqs_hz, mag_db, 260.0, 1000.0);
    let treat_as_sub = is_sub || (sub_band_db > lower_mid_db + 18.0 && lower_mid_db < woofer_db - 6.0);

    if treat_as_sub {
        let y_sub = causal_lp2(samples, 100.0, rate);
        let (raw_pol, conf, onset_ms) =
            detect_causal_onset(&y_sub, peak_idx, rate, -24.0, 20.0, -60.0, -26.0, 0.22);
        let pol = if conf >= 0.35 { raw_pol } else { 0 };
        return (
            pol,
            PolarityInfo {
                confidence: conf,
                band_label: "Sub (<100 Hz)".into(),
                onset_ms,
                mid_polarity: None,
                hf_polarity: None,
                rel_vs_ref: None,
            },
            y_sub,
        );
    }

    let is_small_sat = woofer_db < lower_mid_db - 7.5;
    let (hp_fc, lp_fc, band_label) = if is_small_sat {
        (180.0, 420.0, "Midbass (180–420 Hz)")
    } else {
        (120.0, 260.0, "Woofer (120–260 Hz)")
    };

    let y_lf = causal_bandpass_asym(samples, hp_fc, lp_fc, rate);
    let (raw_pol, conf, onset_ms) =
        detect_causal_onset(&y_lf, peak_idx, rate, 0.0, 3.8, -20.0, -3.0, 0.28);
    let pol = if conf >= 0.35 { raw_pol } else { 0 };

    // Midrange (700–2500 Hz) & HF / Tweeter (4.5–15 kHz) causal onset diagnostics
    let y_mid = causal_bandpass_asym(samples, 700.0, 2500.0, rate);
    let (mid_pol, mid_conf, _) =
        detect_causal_onset(&y_mid, peak_idx, rate, -0.2, 1.5, -15.0, -2.0, 0.30);

    let y_hf = causal_lp2(&causal_hp2(samples, 4500.0, rate), 15_000.0, rate);
    let (hf_pol, hf_conf, _) =
        detect_causal_onset(&y_hf, peak_idx, rate, -0.2, 0.6, -15.0, -2.0, 0.30);

    (
        pol,
        PolarityInfo {
            confidence: conf,
            band_label: band_label.into(),
            onset_ms,
            mid_polarity: Some(if mid_conf >= 0.35 { mid_pol } else { 0 }),
            hf_polarity: Some(if hf_conf >= 0.35 { hf_pol } else { 0 }),
            rel_vs_ref: None,
        },
        y_lf,
    )
}

/// Normalized woofer-band cross-correlation `r` (`-1..+1`) between a reference
/// channel (`FL`) and another main channel within `±2.5 ms` lag around direct arrival.
fn woofer_xcorr(ref_lf: &[f64], ref_pk: usize, ch_lf: &[f64], ch_pk: usize, rate: f64) -> Option<f64> {
    let win = (0.0055 * rate).round() as usize;
    let max_lag = (0.0025 * rate).round() as isize;
    if ref_pk + win >= ref_lf.len() || ch_pk + win + (max_lag as usize) >= ch_lf.len() {
        return None;
    }
    let a = &ref_lf[ref_pk..ref_pk + win];
    let norm_a: f64 = a.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm_a < 1e-12 {
        return None;
    }
    let mut best_r = 0.0f64;
    for lag in -max_lag..=max_lag {
        let start = ch_pk as isize + lag;
        if start < 0 || (start as usize) + win > ch_lf.len() {
            continue;
        }
        let b = &ch_lf[start as usize..start as usize + win];
        let norm_b: f64 = b.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm_b < 1e-12 {
            continue;
        }
        let dot: f64 = a.iter().zip(b.iter()).map(|(u, v)| u * v).sum();
        let r = (dot / (norm_a * norm_b)).clamp(-1.0, 1.0);
        if r.abs() > best_r.abs() {
            best_r = r;
        }
    }
    Some(best_r)
}

fn log_grid(min_hz: f64, max_hz: f64, n: usize) -> Vec<f64> {
    let lo = min_hz.ln();
    let hi = max_hz.ln();
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1).max(1) as f64;
            (lo + t * (hi - lo)).exp()
        })
        .collect()
}

/// Sign normalization for acoustic polarity analysis: Denon/Marantz Audyssey
/// `GET_RESPON` (ACM1HB mic + AVR ADC input) is globally inverting (`× -1`)
/// relative to positive acoustic pressure, while raw `.ady` / `ir/*.wav`
/// samples are kept in the receiver's native convention.
fn mic_polarity_sign(set: &MeasurementSet) -> f64 {
    match set.manifest.mic {
        avrcal_measurement::Mic::Audyssey { .. } => -1.0,
        _ => 1.0,
    }
}

/// Compute full review analytics from a [`MeasurementSet`].
pub fn build_review(set: &MeasurementSet, title: impl Into<String>) -> ReviewData {
    let rate = set.manifest.sample_rate.max(1);
    let rate_f = rate as f64;
    let mic_sign = mic_polarity_sign(set);
    let channels = set.channels();
    let positions = set.positions();
    let freqs_hz = log_grid(FR_MIN_HZ, FR_MAX_HZ.min(rate_f * 0.48), FR_POINTS);
    let waterfall_freqs_hz = log_grid(WF_MIN_HZ, WF_MAX_HZ, WF_POINTS);

    let mut planner = RealFftPlanner::<f64>::new();
    let mut traces: Vec<ChannelTrace> = Vec::with_capacity(set.responses.len());
    // Filtered LF/woofer direct waveforms kept temporarily to compute relative polarity vs FL.
    let mut lf_signals: Vec<(u32, String, bool, usize, Vec<f64>)> = Vec::with_capacity(set.responses.len());

    for r in &set.responses {
        let samples: Vec<f64> = r.samples.iter().map(|&v| v as f64 * mic_sign).collect();
        if samples.is_empty() {
            continue;
        }
        // Find dominant peak (gives broadband arrival time).
        let (peak_idx, peak_val) = samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, &v)| (i, v))
            .unwrap_or((0, 0.0));
        let peak_abs = peak_val.abs().max(1e-12);
        let is_sub = r.channel.starts_with("SW") || r.channel == "LFE";
        let arrival_ms = (peak_idx as f64 - r.reference_index as f64) * 1000.0 / rate_f;

        // FFT aligned to peak_idx (circularly shifted) for clean excess phase & group delay.
        let n_fft = samples.len().next_power_of_two().max(16384);
        let fft = planner.plan_fft_forward(n_fft);
        let mut buf = vec![0.0f64; n_fft];
        let pre = peak_idx.min(samples.len());
        let post = samples.len() - pre;
        buf[..post].copy_from_slice(&samples[pre..]);
        buf[n_fft - pre..].copy_from_slice(&samples[..pre]);
        let mut spec = fft.make_output_vec();
        fft.process(&mut buf, &mut spec).expect("FFT size");

        let df = rate_f / n_fft as f64;
        // Unwrap phase across FFT bins so interpolation & group delay don't jump.
        let mut unwrapped = vec![0.0f64; spec.len()];
        for (k, c) in spec.iter().enumerate() {
            let ph = c.im.atan2(c.re);
            if k == 0 {
                unwrapped[0] = ph;
            } else {
                let mut d = ph - unwrapped[k - 1];
                while d > PI {
                    d -= 2.0 * PI;
                }
                while d < -PI {
                    d += 2.0 * PI;
                }
                unwrapped[k] = unwrapped[k - 1] + d;
            }
        }

        // Sample magnitude (RMS power-averaged within each log grid cell), phase, and group delay.
        let mut mag_db = Vec::with_capacity(freqs_hz.len());
        let mut phase_deg = Vec::with_capacity(freqs_hz.len());
        let mut group_delay_ms = Vec::with_capacity(freqs_hz.len());

        for i in 0..freqs_hz.len() {
            let f = freqs_hz[i];
            let f_lo = if i == 0 { f / 1.03 } else { (freqs_hz[i - 1] * f).sqrt() };
            let f_hi = if i + 1 == freqs_hz.len() { f * 1.03 } else { (f * freqs_hz[i + 1]).sqrt() };
            let k_lo = ((f_lo / df).floor() as usize).clamp(1, spec.len() - 1);
            let k_hi = ((f_hi / df).ceil() as usize).clamp(k_lo, spec.len() - 1);
            let pwr: f64 = spec[k_lo..=k_hi].iter().map(|c| c.norm_sqr()).sum::<f64>() / (k_hi - k_lo + 1) as f64;
            mag_db.push(10.0 * pwr.max(1e-24).log10());

            // Phase at center bin (wrapped -180..180)
            let k_mid = ((f / df).round() as usize).clamp(1, spec.len() - 2);
            let mut deg = (unwrapped[k_mid].to_degrees()) % 360.0;
            if deg > 180.0 {
                deg -= 360.0;
            } else if deg < -180.0 {
                deg += 360.0;
            }
            phase_deg.push(deg);

            // Group delay: -d(phi)/d(omega) over a ~1/6-oct span for clean in-room readability
            let span = (((f * 0.06) / df).round() as usize).max(2);
            let ka = k_mid.saturating_sub(span).max(1);
            let kb = (k_mid + span).min(spec.len() - 1);
            let dw = 2.0 * PI * (kb - ka) as f64 * df;
            let gd = if dw > 0.0 { -(unwrapped[kb] - unwrapped[ka]) / dw * 1000.0 } else { 0.0 };
            group_delay_ms.push(gd.clamp(-10.0, 50.0));
        }

        // Multi-way adaptive causal polarity analysis (woofer/sub primary + Mid/HF diagnostics)
        let (polarity, polarity_info, y_lf) =
            analyze_multiway_polarity(&samples, peak_idx, rate_f, is_sub, &freqs_hz, &mag_db);
        lf_signals.push((r.position, r.channel.clone(), is_sub, peak_idx, y_lf));

        // Impulse response (-4 ms .. +24 ms, ~280 points)
        let (ir_time_ms, ir_norm) = extract_time_series(&samples, peak_idx, rate_f, -4.0, 24.0, 280, peak_abs);

        // Step response (-3 ms .. +20 ms, cumulative sum normalized to peak abs)
        let pre_step = (0.003 * rate_f).round() as usize;
        let post_step = (0.020 * rate_f).round() as usize;
        let s0 = peak_idx.saturating_sub(pre_step);
        let s1 = (peak_idx + post_step).min(samples.len());
        let mut step_raw = Vec::with_capacity(s1.saturating_sub(s0));
        let mut acc = 0.0f64;
        for &v in &samples[s0..s1] {
            acc += v;
            step_raw.push(acc);
        }
        let step_max = step_raw.iter().fold(0.0f64, |m, v| m.max(v.abs())).max(1e-12);
        let (step_time_ms, step_norm) = downsample_window(&step_raw, peak_idx.saturating_sub(s0), rate_f, 240, step_max);

        // ETC (Energy-Time Curve, -2 ms .. +60 ms, short-window peak envelope in dB)
        let (etc_time_ms, etc_db) = compute_etc(&samples, peak_idx, rate_f, -2.0, 60.0, 260, peak_abs);

        // CSD Waterfall (25 slices from 0..300 ms across 20..500 Hz)
        let waterfall_db = compute_waterfall(&samples, peak_idx, rate_f, &waterfall_freqs_hz, &mut planner);

        traces.push(ChannelTrace {
            position: r.position,
            channel: r.channel.clone(),
            mag_db,
            phase_deg,
            group_delay_ms,
            ir_time_ms,
            ir_norm,
            step_time_ms,
            step_norm,
            etc_time_ms,
            etc_db,
            waterfall_db,
            arrival_ms,
            rel_delay_ms: 0.0,
            rel_distance_m: 0.0,
            polarity,
            polarity_info,
            rel_level_db: 0.0,
            peak_linear: peak_abs,
        });
    }

    // Relative woofer-band correlation vs FL at each position (immune to global mic/preamp inversion).
    for (idx, t) in traces.iter_mut().enumerate() {
        let (pos, ref ch_name, is_sub, ch_pk, ref ch_lf) = lf_signals[idx];
        if is_sub {
            continue;
        }
        let ref_sig = lf_signals
            .iter()
            .find(|(p, c, sub, _, _)| *p == pos && !sub && c == "FL")
            .or_else(|| lf_signals.iter().find(|(p, _, sub, _, _)| *p == pos && !sub));
        if let Some((_, ref_ch, _, ref_pk, ref_lf)) = ref_sig
            && ref_ch != ch_name
        {
            t.polarity_info.rel_vs_ref = woofer_xcorr(ref_lf, *ref_pk, ch_lf, ch_pk, rate_f);
        }
    }

    // Reference delay & band level against Front Left at position 0 (or first trace).
    let ref_trace = traces
        .iter()
        .find(|t| t.position == 0 && t.channel == "FL")
        .or_else(|| traces.first())
        .cloned();

    if let Some(ref_t) = ref_trace {
        let ref_band = band_mean_db(&freqs_hz, &ref_t.mag_db, 150.0, 2000.0);
        for t in &mut traces {
            t.rel_delay_ms = t.arrival_ms - ref_t.arrival_ms;
            t.rel_distance_m = t.rel_delay_ms * 0.343;
            let is_sub = t.channel.starts_with("SW") || t.channel == "LFE";
            let band = if is_sub {
                band_mean_db(&freqs_hz, &t.mag_db, 30.0, 100.0)
            } else {
                band_mean_db(&freqs_hz, &t.mag_db, 150.0, 2000.0)
            };
            t.rel_level_db = band - ref_band;
            // Shift mag_db so FL's 150 Hz-2 kHz average sits cleanly at 75.0 dB SPL reference!
            let shift = 75.0 - ref_band;
            for v in &mut t.mag_db {
                *v += shift;
            }
            for slice in &mut t.waterfall_db {
                for v in slice {
                    *v += shift;
                }
            }
        }
    }

    ReviewData {
        title: title.into(),
        sample_rate: rate,
        channels,
        positions,
        freqs_hz,
        waterfall_freqs_hz,
        waterfall_times_ms: WF_TIMES_MS.to_vec(),
        traces,
    }
}

fn band_mean_db(freqs: &[f64], mag_db: &[f64], lo: f64, hi: f64) -> f64 {
    let (mut sum, mut cnt) = (0.0, 0usize);
    for (&f, &m) in freqs.iter().zip(mag_db) {
        if f >= lo && f <= hi && m.is_finite() {
            sum += m;
            cnt += 1;
        }
    }
    if cnt > 0 { sum / cnt as f64 } else { 0.0 }
}

fn extract_time_series(
    samples: &[f64],
    peak_idx: usize,
    rate: f64,
    start_ms: f64,
    end_ms: f64,
    points: usize,
    scale: f64,
) -> (Vec<f64>, Vec<f64>) {
    let mut ts = Vec::with_capacity(points);
    let mut ys = Vec::with_capacity(points);
    let dt_ms = (end_ms - start_ms) / (points - 1).max(1) as f64;
    let half_bin = ((dt_ms * 0.0005 * rate).ceil() as isize).max(0);
    for i in 0..points {
        let t_ms = start_ms + i as f64 * dt_ms;
        let c = peak_idx as isize + (t_ms * 0.001 * rate).round() as isize;
        let lo = (c - half_bin).max(0) as usize;
        let hi = (c + half_bin + 1).min(samples.len() as isize).max(lo as isize) as usize;
        // Preserve peak excursion (signed) inside each bin so sharp impulses never vanish!
        let v = samples
            .get(lo..hi)
            .and_then(|s| {
                s.iter()
                    .copied()
                    .max_by(|a, b| a.abs().partial_cmp(&b.abs()).unwrap_or(std::cmp::Ordering::Equal))
            })
            .unwrap_or(0.0);
        ts.push(t_ms);
        ys.push((v / scale).clamp(-1.0, 1.0));
    }
    (ts, ys)
}

fn downsample_window(
    buf: &[f64],
    peak_offset: usize,
    rate: f64,
    points: usize,
    scale: f64,
) -> (Vec<f64>, Vec<f64>) {
    if buf.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut ts = Vec::with_capacity(points);
    let mut ys = Vec::with_capacity(points);
    let last = (buf.len() - 1) as f64;
    for i in 0..points {
        let idx = ((i as f64 / (points - 1).max(1) as f64) * last).round() as usize;
        let t_ms = (idx as f64 - peak_offset as f64) * 1000.0 / rate;
        ts.push(t_ms);
        ys.push((buf[idx] / scale).clamp(-1.0, 1.0));
    }
    (ts, ys)
}

fn compute_etc(
    samples: &[f64],
    peak_idx: usize,
    rate: f64,
    start_ms: f64,
    end_ms: f64,
    points: usize,
    peak_abs: f64,
) -> (Vec<f64>, Vec<f64>) {
    let mut ts = Vec::with_capacity(points);
    let mut ys = Vec::with_capacity(points);
    let dt_ms = (end_ms - start_ms) / (points - 1).max(1) as f64;
    let half_w = ((dt_ms * 0.00075 * rate).ceil() as isize).max(2);
    for i in 0..points {
        let t_ms = start_ms + i as f64 * dt_ms;
        let c = peak_idx as isize + (t_ms * 0.001 * rate).round() as isize;
        let lo = (c - half_w).max(0) as usize;
        let hi = (c + half_w + 1).min(samples.len() as isize).max(lo as isize) as usize;
        let pk = samples
            .get(lo..hi)
            .map(|w| w.iter().fold(0.0f64, |m, v| m.max(v.abs())))
            .unwrap_or(0.0);
        let db = 20.0 * (pk / peak_abs).max(1e-4).log10();
        ts.push(t_ms);
        ys.push(db.clamp(-65.0, 0.0));
    }
    (ts, ys)
}

fn compute_waterfall(
    samples: &[f64],
    peak_idx: usize,
    rate: f64,
    wf_freqs: &[f64],
    planner: &mut RealFftPlanner<f64>,
) -> Vec<Vec<f64>> {
    // 32k FFT (~1.46 Hz bins at 48 kHz) with REW-style 10 ms pre-peak capture on
    // slice 0 and 10 ms left-edge half-Hann rise time on decaying slices.
    let n_fft = 32768usize;
    let fft = planner.plan_fft_forward(n_fft);
    let df = rate / n_fft as f64;
    let pre_peak = (0.010 * rate).round() as usize;
    let fade_len = (0.010 * rate).round() as usize;
    let win_len = (0.350 * rate).round() as usize; // 350 ms CSD window length
    let half_oct = 2f64.powf(1.0 / 24.0); // 1/12-oct power averaging window

    let mut slices = Vec::with_capacity(WF_TIMES_MS.len());
    for &t_ms in &WF_TIMES_MS {
        let start = if t_ms <= 0.0 {
            peak_idx.saturating_sub(pre_peak)
        } else {
            peak_idx.saturating_add((t_ms * 0.001 * rate).round() as usize)
        };
        let mut buf = vec![0.0f64; n_fft];
        if start < samples.len() {
            let avail = (samples.len() - start).min(win_len).min(n_fft);
            let left_fade = if t_ms <= 0.0 { (0.002 * rate).round() as usize } else { fade_len };
            let tail_start = (avail * 4) / 5;
            for i in 0..avail {
                let mut w = 1.0;
                if i < left_fade && left_fade > 0 {
                    w = 0.5 * (1.0 - (PI * i as f64 / left_fade as f64).cos());
                }
                if i >= tail_start && avail > tail_start {
                    let u = (i - tail_start) as f64 / (avail - tail_start) as f64;
                    w *= 0.5 * (1.0 + (PI * u).cos());
                }
                buf[i] = samples[start + i] * w;
            }
        }
        let mut spec = fft.make_output_vec();
        fft.process(&mut buf, &mut spec).expect("waterfall FFT size");

        let mut row = Vec::with_capacity(wf_freqs.len());
        for &f in wf_freqs {
            let f_lo = f / half_oct;
            let f_hi = f * half_oct;
            let k_lo = ((f_lo / df).floor() as usize).clamp(1, spec.len() - 1);
            let k_hi = ((f_hi / df).ceil() as usize).clamp(k_lo, spec.len() - 1);
            let pwr: f64 = spec[k_lo..=k_hi].iter().map(|c| c.norm_sqr()).sum::<f64>() / (k_hi - k_lo + 1) as f64;
            row.push(10.0 * pwr.max(1e-24).log10());
        }
        slices.push(row);
    }
    slices
}

#[cfg(test)]
mod tests {
    use super::*;
    use avrcal_measurement::manifest::{Manifest, Mic, Receiver, Scale};
    use avrcal_measurement::Response;

    #[test]
    fn review_detects_delay_and_inverted_polarity() {
        let rate = 48_000u32;
        let mut fl = vec![0.0f32; 4096];
        let mut c = vec![0.0f32; 4096];
        let ref_idx = 500;
        fl[ref_idx] = -0.8; // vintage JBL negative polarity
        c[ref_idx + 48] = 0.8; // +1.0 ms later, positive polarity

        let manifest = Manifest::new(
            Receiver { model: Some("AVR-X3800H".into()), host: None, firmware: None },
            Mic::Umik { serial: None, sens_factor_db: None, cal_file: None, cal_file_sha256: None, correction_applied: false },
            rate,
            Scale { factor: 1.0, basis: "unit".into() },
        );
        let mut set = MeasurementSet::new(manifest);
        set.responses.push(Response { position: 0, channel: "FL".into(), reference_index: ref_idx, samples: fl });
        set.responses.push(Response { position: 0, channel: "C".into(), reference_index: ref_idx, samples: c });

        let rev = build_review(&set, "Test");
        assert_eq!(rev.traces.len(), 2);
        let t_fl = rev.traces.iter().find(|t| t.channel == "FL").unwrap();
        let t_c = rev.traces.iter().find(|t| t.channel == "C").unwrap();
        assert_eq!(t_fl.polarity, -1);
        assert_eq!(t_c.polarity, 1);
        assert!((t_c.rel_delay_ms - 1.0).abs() < 0.05, "got {}", t_c.rel_delay_ms);
        assert_eq!(t_fl.mag_db.len(), FR_POINTS);
        assert_eq!(t_fl.waterfall_db.len(), WF_TIMES_MS.len());
    }

    fn delay_samples(x: &[f64], ms: f64, rate: f64) -> Vec<f64> {
        let k = (ms * rate / 1000.0).round() as usize;
        let mut out = vec![0.0; x.len()];
        if k < x.len() {
            out[k..].copy_from_slice(&x[..x.len() - k]);
        }
        out
    }

    fn lr2_lp(x: &[f64], fc: f64, rate: f64) -> Vec<f64> {
        // LR2 = two cascaded 1st-order Butterworth; Q = 0.5 2nd-order is identical.
        Biquad::lowpass(fc, rate, 0.5).apply(x)
    }

    fn lr2_hp(x: &[f64], fc: f64, rate: f64) -> Vec<f64> {
        Biquad::highpass(fc, rate, 0.5).apply(x)
    }

    fn sum_vecs(a: &[f64], b: &[f64], scale_b: f64) -> Vec<f64> {
        a.iter().zip(b.iter()).map(|(u, v)| u + scale_b * v).collect()
    }

    fn run_single_polarity(samples: &[f64], is_sub: bool) -> (i8, PolarityInfo) {
        let rate = 48_000.0;
        let manifest = Manifest::new(
            Receiver { model: None, host: None, firmware: None },
            Mic::Umik { serial: None, sens_factor_db: None, cal_file: None, cal_file_sha256: None, correction_applied: false },
            rate as u32,
            Scale { factor: 1.0, basis: "unit".into() },
        );
        let mut set = MeasurementSet::new(manifest);
        set.responses.push(Response {
            position: 0,
            channel: if is_sub { "SW1".into() } else { "FL".into() },
            reference_index: 4800,
            samples: samples.iter().map(|&v| v as f32).collect(),
        });
        let rev = build_review(&set, "Test");
        let t = &rev.traces[0];
        (t.polarity, t.polarity_info.clone())
    }

    #[test]
    fn multiway_polarity_handles_2way_3way_post_eq_heights_and_resonant_subs() {
        let rate = 48_000.0;
        let mut imp = vec![0.0f64; 16_384];
        imp[4800] = 1.0;

        // 1. 2-way LR2 @ 2 kHz (Woofer +, Tweeter intentionally inverted -)
        let w2 = delay_samples(&lr2_lp(&causal_hp2(&imp, 60.0, rate), 2000.0, rate), 0.3, rate);
        let t2 = lr2_hp(&imp, 2000.0, rate);
        let spk_2way_lr2 = sum_vecs(&w2, &t2, -1.0);
        let (pol, info) = run_single_polarity(&spk_2way_lr2, false);
        assert_eq!(pol, 1, "2-way LR2 woofer should be +1");
        assert_eq!(info.hf_polarity, Some(-1), "2-way LR2 inverted tweeter should be flagged in HF diagnostic");

        // 2. 2-way LR4 @ 2 kHz (Woofer +, Tweeter +)
        let w4 = delay_samples(&causal_lp4(&causal_hp2(&imp, 60.0, rate), 2000.0, rate), 0.4, rate);
        let t4 = causal_hp2(&causal_hp2(&imp, 2000.0, rate), 2000.0, rate);
        let spk_2way_lr4 = sum_vecs(&w4, &t4, 1.0);
        let (pol, info) = run_single_polarity(&spk_2way_lr4, false);
        assert_eq!(pol, 1, "2-way LR4 woofer should be +1");
        assert_eq!(info.hf_polarity, Some(1), "2-way LR4 tweeter should be +1");

        // 3. 3-way LR2 @ 300 Hz & 3 kHz (Woofer +, Mid -, Tweeter +) — low mid crossover
        let w3 = delay_samples(&lr2_lp(&causal_hp2(&imp, 40.0, rate), 300.0, rate), 1.0, rate);
        let m3 = delay_samples(&lr2_lp(&lr2_hp(&imp, 300.0, rate), 3000.0, rate), 0.3, rate);
        let t3 = lr2_hp(&imp, 3000.0, rate);
        let spk_3way = sum_vecs(&sum_vecs(&w3, &m3, -1.0), &t3, 1.0);
        let (pol, _) = run_single_polarity(&spk_3way, false);
        assert_eq!(pol, 1, "3-way LR2 (300 Hz XO) woofer should still be +1");

        // 4. Post-EQ 2-way main (80 Hz HPF) + +15 dB inverted subwoofer
        let sub_hot_inv = delay_samples(&causal_lp4(&causal_hp2(&imp, 20.0, rate), 80.0, rate), 2.5, rate);
        let post_eq_main = sum_vecs(&causal_hp2(&spk_2way_lr2, 80.0, rate), &sub_hot_inv, -5.5);
        let (pol, _) = run_single_polarity(&post_eq_main, false);
        assert_eq!(pol, 1, "Post-EQ main with hot inverted sub should still read +1");

        // 5. Tiny 200 Hz HPF Atmos height speaker (adaptive midbass band)
        let wh = delay_samples(&lr2_lp(&causal_hp2(&causal_hp2(&imp, 200.0, rate), 200.0, rate), 2500.0, rate), 0.15, rate);
        let th = lr2_hp(&imp, 2500.0, rate);
        let spk_height = sum_vecs(&wh, &th, -1.0);
        let (pol, info) = run_single_polarity(&spk_height, false);
        assert_eq!(pol, 1, "200 Hz HPF height speaker should read +1");
        assert!(info.band_label.contains("180"), "expected adaptive midbass band, got {}", info.band_label);

        // 6. Inverted subwoofer with strong 35 Hz room resonance making 2nd half-cycle taller
        let sub_base = causal_lp4(&causal_hp2(&imp, 20.0, rate), 120.0, rate);
        let sub_mode = sum_vecs(&sub_base, &delay_samples(&sub_base, 13.0, rate), -0.85);
        let sub_inv: Vec<f64> = sub_mode.iter().map(|&v| -v).collect();
        let (pol, _) = run_single_polarity(&sub_inv, true);
        assert_eq!(pol, -1, "Inverted resonant subwoofer onset should read -1");

        // 7. Pure low-level noise -> Uncertain (0)
        let noise: Vec<f64> = (0..16_384).map(|i| ((i as f64 * 12.9898).sin() * 43_758.545_3).fract() * 2e-4 - 1e-4).collect();
        let (pol, _) = run_single_polarity(&noise, false);
        assert_eq!(pol, 0, "Pure noise should report Uncertain (0)");
    }
}
