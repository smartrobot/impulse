//! Acoustic diagnostic building blocks:
//! - Excess group delay (`group_delay(total) - group_delay(min_phase)`)
//! - Morlet continuous wavelet spectrogram
//! - Octave / fractional-octave band decay (`EDT`, `T20`, `T30`, `C50`, `C80`, `D50`)
//! - Welch dual-FFT transfer function (`H1`, `H2`) & magnitude-squared coherence `gamma^2(f)`
//! - Farina logarithmic-sweep harmonic distortion extraction (`H1..Hk` + `THD`)

use crate::analysis::{group_delay_ms, schroeder_edc};
use crate::biquad::{butterworth_sections, filtfilt_samples};
use crate::error::{DspError, Result};
use crate::fft::{next_power_of_two, rfft};
use crate::grid::{DB_FLOOR_AMPLITUDE, amplitude_to_db, interpolate_log_freq, power_to_db, wrap_degrees};
use crate::phase::minimum_phase_spectrum;
use crate::window::{WindowKind, peak_index, taper_weight};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Excess group delay result on a frequency axis.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct ExcessGroupDelayResult {
    pub freqs_hz: Vec<f64>,
    pub total_gd_ms: Vec<f64>,
    pub min_phase_gd_ms: Vec<f64>,
    pub excess_gd_ms: Vec<f64>,
}

/// Compute total, minimum-phase, and excess group delay (ms) by differentiating on the dense linear
/// FFT bin grid (avoiding phase-unwrapping aliasing) and interpolating onto `freqs_hz`.
pub fn excess_group_delay_ms(
    ir: &[f64],
    sample_rate: f64,
    fft_len: Option<usize>,
    freqs_hz: &[f64],
) -> Result<ExcessGroupDelayResult> {
    if ir.is_empty() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("ir and freqs_hz must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let n = fft_len.unwrap_or_else(|| next_power_of_two(ir.len().max(4096)));
    let spec = rfft(ir, n)?;
    let mags: Vec<f64> = spec.iter().map(|c| c.norm()).collect();
    let mp_spec = minimum_phase_spectrum(&mags, n)?;
    let bin_hz = sample_rate / n as f64;

    // Bins 1..N/2 (strictly positive frequencies)
    let half = spec.len();
    let mut bin_freqs = Vec::with_capacity(half - 1);
    let mut tot_phase = Vec::with_capacity(half - 1);
    let mut mp_phase = Vec::with_capacity(half - 1);
    for k in 1..half {
        bin_freqs.push(k as f64 * bin_hz);
        tot_phase.push(wrap_degrees(spec[k].arg().to_degrees()));
        mp_phase.push(wrap_degrees(mp_spec[k].arg().to_degrees()));
    }

    let tot_gd_bins = group_delay_ms(&bin_freqs, &tot_phase)?;
    let mp_gd_bins = group_delay_ms(&bin_freqs, &mp_phase)?;
    let total_gd_ms = interpolate_log_freq(&bin_freqs, &tot_gd_bins, freqs_hz)?;
    let min_phase_gd_ms = interpolate_log_freq(&bin_freqs, &mp_gd_bins, freqs_hz)?;
    let excess_gd_ms: Vec<f64> = total_gd_ms.iter().zip(min_phase_gd_ms.iter()).map(|(&t, &m)| t - m).collect();

    Ok(ExcessGroupDelayResult { freqs_hz: freqs_hz.to_vec(), total_gd_ms, min_phase_gd_ms, excess_gd_ms })
}

/// Morlet Continuous Wavelet Transform spectrogram.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct WaveletSpectrogramResult {
    pub freqs_hz: Vec<f64>,
    pub times_ms: Vec<f64>,
    /// `slices_db[time_idx][freq_idx]` normalized so the global peak is `0 dB`.
    pub slices_db: Vec<Vec<f64>>,
    /// Peak-energy arrival time (ms relative to IR peak) at each frequency.
    pub peak_time_ms: Vec<f64>,
}

/// Compute a Morlet wavelet spectrogram over `(times_ms, freqs_hz)` referenced to the IR peak.
///
/// `cycles` sets the wavelet width (default `6.0` cycles — sharper time resolution with fewer cycles,
/// sharper frequency resolution with more cycles).
pub fn wavelet_spectrogram(
    ir: &[f64],
    sample_rate: f64,
    freqs_hz: &[f64],
    times_ms: &[f64],
    cycles: f64,
) -> Result<WaveletSpectrogramResult> {
    if ir.is_empty() || freqs_hz.is_empty() || times_ms.is_empty() {
        return Err(DspError::InvalidInput("ir, freqs_hz, and times_ms must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && cycles > 0.0 && sample_rate.is_finite() && cycles.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate and cycles must be positive".into()));
    }
    let pk = peak_index(ir)?;
    let nf = freqs_hz.len();
    let nt = times_ms.len();
    let mut amp_grid = vec![vec![0.0_f64; nf]; nt];
    let mut global_peak = DB_FLOOR_AMPLITUDE;
    let mut peak_time_ms = vec![0.0_f64; nf];

    for (fi, &hz) in freqs_hz.iter().enumerate() {
        if !(hz > 0.0 && hz.is_finite()) {
            return Err(DspError::InvalidInput(format!("frequency must be positive, got {hz}")));
        }
        // Morlet Gaussian sigma in samples: sigma_t = cycles / (2*pi*f)
        let sigma_s = (cycles * sample_rate) / (2.0 * PI * hz);
        let half_support = (3.5 * sigma_s).ceil() as isize;
        let omega = 2.0 * PI * hz / sample_rate;
        let norm = 1.0 / (sigma_s * (2.0 * PI).sqrt()).max(1e-12);

        let mut best_a = -1.0_f64;
        let mut best_t = times_ms[0];

        for (ti, &t_ms) in times_ms.iter().enumerate() {
            let center = pk as isize + (t_ms * 1e-3 * sample_rate).round() as isize;
            let lo = (center - half_support).max(0) as usize;
            let hi = (center + half_support).min(ir.len() as isize - 1);
            if hi < lo as isize {
                continue;
            }
            let hi = hi as usize;
            let mut re = 0.0;
            let mut im = 0.0;
            for (idx, &sample) in ir.iter().enumerate().take(hi + 1).skip(lo) {
                let dt = idx as f64 - center as f64;
                let env = (-0.5 * (dt / sigma_s).powi(2)).exp();
                let angle = omega * dt;
                re += sample * env * angle.cos();
                im -= sample * env * angle.sin();
            }
            let mag = re.hypot(im) * norm;
            amp_grid[ti][fi] = mag;
            if mag > global_peak {
                global_peak = mag;
            }
            if mag > best_a {
                best_a = mag;
                best_t = t_ms;
            }
        }
        peak_time_ms[fi] = best_t;
    }

    let slices_db: Vec<Vec<f64>> = amp_grid
        .into_iter()
        .map(|row| row.into_iter().map(|a| amplitude_to_db(a / global_peak)).collect())
        .collect();

    Ok(WaveletSpectrogramResult {
        freqs_hz: freqs_hz.to_vec(),
        times_ms: times_ms.to_vec(),
        slices_db,
        peak_time_ms,
    })
}

/// Octave or fractional-octave band decay and clarity metrics.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct BandDecayEntry {
    pub center_hz: f64,
    pub edt_s: Option<f64>,
    pub t20_s: Option<f64>,
    pub t30_s: Option<f64>,
    /// Speech clarity `C50` (dB): `10 * log10(E[0..50ms] / E[50ms..end])`.
    pub c50_db: f64,
    /// Music clarity `C80` (dB): `10 * log10(E[0..80ms] / E[80ms..end])`.
    pub c80_db: f64,
    /// Definition `D50` (%): `100 * E[0..50ms] / E[0..end]`.
    pub d50_pct: f64,
    /// Estimated noise-floor truncation point (ms after peak).
    pub truncation_ms: f64,
}

/// Compute band-pass filtered `EDT / T20 / T30 / C50 / C80 / D50` across `bands_hz`
/// using zero-phase Butterworth filtering and tail noise-floor truncation.
///
/// `octave_fraction`: `1.0` for 1/1-octave bands, `3.0` for 1/3-octave bands.
pub fn band_decay(ir: &[f64], sample_rate: f64, bands_hz: &[f64], octave_fraction: f64) -> Result<Vec<BandDecayEntry>> {
    if ir.is_empty() || bands_hz.is_empty() {
        return Err(DspError::InvalidInput("ir and bands_hz must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && octave_fraction > 0.0) {
        return Err(DspError::InvalidInput("sample_rate and octave_fraction must be positive".into()));
    }
    let pk = peak_index(ir)?;
    let nyquist = sample_rate * 0.48;
    let half_ratio = 2.0_f64.powf(0.5 / octave_fraction);
    let mut results = Vec::with_capacity(bands_hz.len());

    for &fc in bands_hz {
        let low_hz = (fc / half_ratio).max(5.0);
        let high_hz = (fc * half_ratio).min(nyquist);
        if low_hz >= high_hz {
            continue;
        }
        let mut secs = butterworth_sections(true, 2, low_hz, sample_rate)?;
        secs.extend(butterworth_sections(false, 2, high_hz, sample_rate)?);
        let filtered = filtfilt_samples(ir, &secs)?;
        let tail = &filtered[pk..];

        // Estimate background noise floor from the final 10% of the tail and truncate
        // where smoothed energy stays near the noise floor (Lundeby-style tail guard).
        let tail_len = tail.len();
        let noise_win = (tail_len / 10).max(16).min(tail_len);
        let noise_power: f64 = tail[tail_len - noise_win..].iter().map(|x| x * x).sum::<f64>() / noise_win as f64;
        let thresh = noise_power * 4.0; // +6 dB above tail floor
        let block = ((10.0e-3 * sample_rate).round() as usize).max(16);
        let mut trunc = tail_len;
        if tail_len > block * 3 && noise_power > 0.0 {
            for start in (block..tail_len.saturating_sub(block)).step_by(block / 2) {
                let end = (start + block).min(tail_len);
                let blk_p: f64 = tail[start..end].iter().map(|x| x * x).sum::<f64>() / (end - start) as f64;
                if blk_p <= thresh {
                    trunc = end;
                    break;
                }
            }
        }
        let active = &tail[..trunc.max(1)];
        let decay = schroeder_edc(active, sample_rate)?;

        let s50 = ((50.0e-3 * sample_rate).round() as usize).min(active.len());
        let s80 = ((80.0e-3 * sample_rate).round() as usize).min(active.len());
        let e_total: f64 = active.iter().map(|x| x * x).sum::<f64>().max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let e50: f64 = active[..s50].iter().map(|x| x * x).sum();
        let e80: f64 = active[..s80].iter().map(|x| x * x).sum();
        let late50 = (e_total - e50).max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let late80 = (e_total - e80).max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);

        results.push(BandDecayEntry {
            center_hz: fc,
            edt_s: decay.edt_s,
            t20_s: decay.t20_s,
            t30_s: decay.t30_s,
            c50_db: power_to_db(e50.max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE) / late50),
            c80_db: power_to_db(e80.max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE) / late80),
            d50_pct: (100.0 * e50 / e_total).clamp(0.0, 100.0),
            truncation_ms: (active.len() as f64 / sample_rate) * 1000.0,
        });
    }

    Ok(results)
}

/// Welch dual-FFT transfer function (`H1`, `H2`) and magnitude-squared coherence `gamma^2(f)`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct CoherenceResult {
    pub freqs_hz: Vec<f64>,
    pub h1_mag_db: Vec<f64>,
    pub h1_phase_deg: Vec<f64>,
    pub h2_mag_db: Vec<f64>,
    /// Magnitude-squared coherence `|Sxy|^2 / (Sxx * Syy)` in `[0.0, 1.0]`.
    pub coherence: Vec<f64>,
    pub segments: usize,
}

/// Dual-FFT Welch cross-spectral estimator of `H1 = Sxy / Sxx`, `H2 = Syy / Syx`, and coherence `gamma^2`.
pub fn transfer_coherence(
    input: &[f64],
    output: &[f64],
    sample_rate: f64,
    fft_len: usize,
    hop_samples: Option<usize>,
) -> Result<CoherenceResult> {
    let n_total = input.len().min(output.len());
    if n_total < 4 {
        return Err(DspError::InvalidInput("input and output must have at least 4 samples".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let n = next_power_of_two(fft_len.clamp(64, n_total));
    let hop = hop_samples.unwrap_or(n / 2).clamp(1, n);
    let half = n / 2 + 1;

    let mut win = vec![0.0_f64; n];
    for (i, w) in win.iter_mut().enumerate() {
        let u = 1.0 - ((i as f64 - (n - 1) as f64 * 0.5).abs() / ((n - 1) as f64 * 0.5));
        *w = taper_weight(WindowKind::Hann, u);
    }

    let mut sxx = vec![0.0_f64; half];
    let mut syy = vec![0.0_f64; half];
    let mut sxy = vec![Complex64::new(0.0, 0.0); half];
    let mut seg_x = vec![0.0_f64; n];
    let mut seg_y = vec![0.0_f64; n];
    let mut segments = 0usize;

    let mut offset = 0usize;
    while offset + n <= n_total {
        for i in 0..n {
            seg_x[i] = input[offset + i] * win[i];
            seg_y[i] = output[offset + i] * win[i];
        }
        let fx = rfft(&seg_x, n)?;
        let fy = rfft(&seg_y, n)?;
        for k in 0..half {
            sxx[k] += fx[k].norm_sqr();
            syy[k] += fy[k].norm_sqr();
            sxy[k] += fx[k].conj() * fy[k];
        }
        segments += 1;
        offset += hop;
    }

    if segments == 0 {
        return Err(DspError::InvalidInput("signals are shorter than fft_len".into()));
    }

    let bin_hz = sample_rate / n as f64;
    let mut freqs_hz = Vec::with_capacity(half);
    let mut h1_mag_db = Vec::with_capacity(half);
    let mut h1_phase_deg = Vec::with_capacity(half);
    let mut h2_mag_db = Vec::with_capacity(half);
    let mut coherence = Vec::with_capacity(half);

    for k in 0..half {
        freqs_hz.push(k as f64 * bin_hz);
        let px = sxx[k].max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let py = syy[k].max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let h1 = sxy[k] / px;
        let h2_mag = py / sxy[k].norm().max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let coh = (sxy[k].norm_sqr() / (px * py)).clamp(0.0, 1.0);
        h1_mag_db.push(amplitude_to_db(h1.norm()));
        h1_phase_deg.push(wrap_degrees(h1.arg().to_degrees()));
        h2_mag_db.push(amplitude_to_db(h2_mag));
        coherence.push(coh);
    }

    Ok(CoherenceResult { freqs_hz, h1_mag_db, h1_phase_deg, h2_mag_db, coherence, segments })
}

/// Farina log-sweep harmonic distortion curves.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct SweepHarmonicsResult {
    pub freqs_hz: Vec<f64>,
    /// Fundamental magnitude in dB.
    pub fundamental_db: Vec<f64>,
    /// Harmonic curves `[H2, H3, ...]` in dB evaluated at fundamental frequency `f` (measured at `k * f`).
    pub harmonics_db: Vec<Vec<f64>>,
    /// Total Harmonic Distortion in percent (`100 * sqrt(sum(|Hk|^2)) / |H1|`).
    pub thd_pct: Vec<f64>,
}

/// Extract harmonic distortion curves (`H2..=max_harmonic`) and `THD (%)` from a circularly
/// deconvolved logarithmic-sweep impulse response using Farina's exact negative-time shift:
/// `dt_k = T * ln(k) / ln(f_end / f_start)`.
pub fn sweep_harmonics(
    deconvolved_ir: &[f64],
    sample_rate: f64,
    sweep_start_hz: f64,
    sweep_end_hz: f64,
    sweep_duration_s: f64,
    max_harmonic: usize,
    freqs_hz: &[f64],
) -> Result<SweepHarmonicsResult> {
    if deconvolved_ir.is_empty() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("deconvolved_ir and freqs_hz must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && sweep_start_hz > 0.0 && sweep_end_hz > sweep_start_hz && sweep_duration_s > 0.0) {
        return Err(DspError::InvalidInput("invalid sweep parameters".into()));
    }
    let max_k = max_harmonic.clamp(2, 8);
    let n_ir = deconvolved_ir.len();
    let pk = peak_index(deconvolved_ir)?;
    let ln_ratio = (sweep_end_hz / sweep_start_hz).ln();
    let nyquist = sample_rate * 0.5;

    let extract_at = |center: isize, half_win: usize, query: &[f64], freq_scale: f64| -> Result<Vec<f64>> {
        let len = (half_win * 2).max(64);
        let fft_len = next_power_of_two(len.max(2048));
        let mut buf = vec![0.0_f64; fft_len];
        for (i, slot) in buf.iter_mut().enumerate().take(len) {
            let src = (center - half_win as isize + i as isize).rem_euclid(n_ir as isize) as usize;
            let u = 1.0 - ((i as f64 - half_win as f64).abs() / half_win as f64).min(1.0);
            *slot = deconvolved_ir[src] * taper_weight(WindowKind::Hann, u);
        }
        let spec = rfft(&buf, fft_len)?;
        let bin_hz = sample_rate / fft_len as f64;
        let last = spec.len() - 1;
        let mut out = Vec::with_capacity(query.len());
        for &f in query {
            let target_f = f * freq_scale;
            if target_f >= nyquist {
                out.push(-200.0);
                continue;
            }
            let pos = target_f / bin_hz;
            let lo = (pos.floor() as usize).min(last);
            let hi = (lo + 1).min(last);
            let frac = pos - lo as f64;
            let c = spec[lo] * (1.0 - frac) + spec[hi] * frac;
            out.push(amplitude_to_db(c.norm()));
        }
        Ok(out)
    };

    // Spacing between H1 and H2 limits the safe half-window around each harmonic impulse.
    let dt2_samples = ((sweep_duration_s * 2.0_f64.ln() / ln_ratio) * sample_rate).round() as usize;
    let fund_half = (dt2_samples / 3).clamp(32, n_ir / 4);
    let fundamental_db = extract_at(pk as isize, fund_half, freqs_hz, 1.0)?;

    let mut harmonics_db = Vec::with_capacity(max_k - 1);
    for k in 2..=max_k {
        let dt_k = ((sweep_duration_s * (k as f64).ln() / ln_ratio) * sample_rate).round() as isize;
        let dt_prev = ((sweep_duration_s * ((k - 1) as f64).ln() / ln_ratio) * sample_rate).round() as isize;
        let gap = (dt_k - dt_prev).unsigned_abs();
        let half_w = (gap / 3).clamp(16, fund_half);
        // Farina harmonics appear at negative time (-dt_k) relative to the fundamental peak.
        let center = pk as isize - dt_k;
        harmonics_db.push(extract_at(center, half_w, freqs_hz, k as f64)?);
    }

    let mut thd_pct = Vec::with_capacity(freqs_hz.len());
    for i in 0..freqs_hz.len() {
        let p_fund = 10.0_f64.powf(fundamental_db[i] / 10.0).max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
        let p_harm: f64 = harmonics_db
            .iter()
            .map(|h| if h[i] <= -190.0 { 0.0 } else { 10.0_f64.powf(h[i] / 10.0) })
            .sum();
        thd_pct.push(100.0 * (p_harm / p_fund).sqrt());
    }

    Ok(SweepHarmonicsResult { freqs_hz: freqs_hz.to_vec(), fundamental_db, harmonics_db, thd_pct })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::log_frequency_grid;

    #[test]
    fn excess_group_delay_recovers_pure_delay() {
        let fs = 48000.0;
        let mut ir = vec![0.0; 2048];
        ir[96] = 1.0; // 2.0 ms pure delay (zero minimum-phase GD, 2.0 ms excess GD)
        let freqs = log_frequency_grid(100.0, 8000.0, 12.0).unwrap();
        let res = excess_group_delay_ms(&ir, fs, Some(4096), &freqs).unwrap();
        for &eg in &res.excess_gd_ms {
            assert!((eg - 2.0).abs() < 0.05, "expected ~2.0 ms excess GD, got {eg}");
        }
    }

    #[test]
    fn wavelet_spectrogram_tracks_arrival_time() {
        let fs = 48000.0;
        let mut ir = vec![0.0; 4096];
        ir[500] = 1.0;
        let freqs = [200.0, 1000.0, 4000.0];
        let times: Vec<f64> = (-5..=10).map(|t| t as f64).collect();
        let wf = wavelet_spectrogram(&ir, fs, &freqs, &times, 6.0).unwrap();
        for &pt in &wf.peak_time_ms {
            assert!(pt.abs() <= 1.0, "expected peak near 0 ms, got {pt} ms");
        }
    }

    #[test]
    fn coherence_is_unity_for_linear_noiseless_system() {
        // Deterministic pseudo-noise input passed through a 3-tap FIR.
        let n = 8192;
        let mut state = 123456789u64;
        let x: Vec<f64> = (0..n)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((state >> 33) as f64 / (1u64 << 31) as f64) - 1.0
            })
            .collect();
        let mut y = vec![0.0; n];
        for i in 2..n {
            y[i] = 0.5 * x[i] + 0.3 * x[i - 1] - 0.1 * x[i - 2];
        }
        let res = transfer_coherence(&x, &y, 48000.0, 512, Some(256)).unwrap();
        let mid = res.coherence.len() / 2;
        assert!(res.coherence[mid] > 0.98, "expected coherence ~1.0, got {}", res.coherence[mid]);
    }

    #[test]
    fn band_decay_computes_positive_clarity_and_rt60() {
        let fs = 48000.0;
        let n = (fs * 0.5) as usize;
        let ir: Vec<f64> = (0..n)
            .map(|i| {
                let t = i as f64 / fs;
                (-6.907755278982137 * t / 0.35).exp() * (2.0 * PI * 1000.0 * t).cos()
            })
            .collect();
        let bands = band_decay(&ir, fs, &[1000.0], 1.0).unwrap();
        assert_eq!(bands.len(), 1);
        assert!(bands[0].d50_pct > 50.0);
        let t20 = bands[0].t20_s.unwrap();
        assert!((t20 - 0.35).abs() < 0.08, "got t20={t20}");
    }
}
