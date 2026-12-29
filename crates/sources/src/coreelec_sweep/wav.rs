//! Multichannel 48 kHz 24-bit `WAVEFORMATEXTENSIBLE` log-sweep WAV generator
//! for lossless HDMI PCM playback through CoreELEC / Kodi.
//!
//! Every layout appends a repeat of Front Left as the final slot so
//! `avrcal-measurement-dsp` can lock CoreELEC's HDMI clock to the USB
//! microphone's clock and slice every channel onto one sample-accurate grid.

use avrcal_measurement_dsp::SweepInfo;
use avrcal_measurement_dsp::timing::exponential_sweep;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Sample rate of the generated multichannel sweep WAV (Hz).
pub const SAMPLE_RATE: u32 = 48_000;
/// Leading silence (2.0 s) so the AVR finishes HDMI PCM lock before FL begins.
pub const LEAD_SILENCE_FRAMES: usize = 96_000;
/// Trailing silence (1.0 s) after the repeat slot's gap for room decay.
pub const TAIL_SILENCE_FRAMES: usize = 48_000;
/// Half-Hann fade-in/out length on each sweep (5 ms at 48 kHz).
pub const FADE_FRAMES: usize = 240;

pub const MIN_SWEEP_LEVEL_DBFS: f64 = -40.0;
pub const MAX_SWEEP_LEVEL_DBFS: f64 = -3.0;
pub const MIN_LFE_OFFSET_DB: f64 = -24.0;
pub const MAX_LFE_OFFSET_DB: f64 = 0.0;

/// Speaker layout for the multichannel PCM stream sent over HDMI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    #[serde(rename = "2.0")]
    Stereo,
    #[serde(rename = "5.1")]
    Surround51,
    #[serde(rename = "7.1")]
    Surround71,
}

impl Layout {
    /// Number of interleaved PCM channels in the WAV file.
    pub fn channels(self) -> u16 {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }

    /// `dwChannelMask` for `WAVEFORMATEXTENSIBLE` (SMPTE / Kodi ActiveAE order).
    pub fn channel_mask(self) -> u32 {
        match self {
            // FL | FR
            Self::Stereo => 0x0000_0003,
            // FL | FR | FC | LFE | SL | SR (5.1 side, standard SMPTE/HDMI 5.1)
            Self::Surround51 => 0x0000_060F,
            // FL | FR | FC | LFE | BL | BR | SL | SR
            Self::Surround71 => 0x0000_063F,
        }
    }

    /// Emission order: `(wav_channel_index, dirac_speaker_name, is_lfe)`.
    /// Names match `receiver_sweep::set::channel_code` so the resulting
    /// `MeasurementSet` uses standard channel codes (`FL`, `C`, `FR`, `SRA`,
    /// `SLA`, `SBL`, `SBR`, `SW1`).
    pub fn speakers(self) -> &'static [(usize, &'static str, bool)] {
        match self {
            Self::Stereo => &[
                (0, "Front Left", false),
                (1, "Front Right", false),
            ],
            Self::Surround51 => &[
                (0, "Front Left", false),
                (2, "Center", false),
                (1, "Front Right", false),
                (5, "Surround Right", false),
                (4, "Surround Left", false),
                (3, "Subwoofer 1", true),
            ],
            Self::Surround71 => &[
                (0, "Front Left", false),
                (2, "Center", false),
                (1, "Front Right", false),
                (7, "Surround Right", false),
                (5, "Surround Back Right", false),
                (4, "Surround Back Left", false),
                (6, "Surround Left", false),
                (3, "Subwoofer 1", true),
            ],
        }
    }

    /// Channel codes (`FL`, `C`, ...) in emission order.
    pub fn channel_codes(self) -> Vec<String> {
        self.speakers()
            .iter()
            .filter_map(|(_, name, _)| crate::receiver_sweep::set::channel_code(name))
            .collect()
    }
}

/// Default log-sweep parameters: 10 Hz – 22 kHz, 5.0 s sweep + 1.0 s gap at 48 kHz.
pub fn default_sweep_info() -> SweepInfo {
    SweepInfo {
        samplerate: SAMPLE_RATE as f64,
        start_freq: 10.0,
        end_freq: 22_000.0,
        length: 240_000,
        silence: 48_000,
    }
}

/// Fast level-check probe sweep parameters: 10 Hz – 22 kHz, 1.5 s sweep + 1.5 s gap
/// (3.0 s stride so Kodi/HDMI buffering jitter up to 2.85 s is always captured cleanly).
pub fn level_probe_sweep_info() -> SweepInfo {
    SweepInfo {
        samplerate: SAMPLE_RATE as f64,
        start_freq: 10.0,
        end_freq: 22_000.0,
        length: 72_000,
        silence: 72_000,
    }
}

/// Validate digital sweep levels before generating the WAV.
pub fn check_levels(sweep_level_dbfs: f64, lfe_offset_db: f64) -> Result<(), String> {
    if !sweep_level_dbfs.is_finite() || !(MIN_SWEEP_LEVEL_DBFS..=MAX_SWEEP_LEVEL_DBFS).contains(&sweep_level_dbfs) {
        return Err(format!(
            "sweep level {sweep_level_dbfs} dBFS: must be {MIN_SWEEP_LEVEL_DBFS}..{MAX_SWEEP_LEVEL_DBFS} dBFS"
        ));
    }
    if !lfe_offset_db.is_finite() || !(MIN_LFE_OFFSET_DB..=MAX_LFE_OFFSET_DB).contains(&lfe_offset_db) {
        return Err(format!(
            "LFE offset {lfe_offset_db} dB: must be {MIN_LFE_OFFSET_DB}..{MAX_LFE_OFFSET_DB} dB"
        ));
    }
    Ok(())
}

/// The generated multichannel sweep media (WAV or Atmos MKA) and the exact schedule needed for analysis.
#[derive(Debug, Clone)]
pub struct SweepPlan {
    pub wav_bytes: Vec<u8>,
    /// File name served to Kodi (e.g. `"sweep.wav"` or `"sweep.mka"`).
    pub media_filename: String,
    /// HTTP `Content-Type` header (e.g. `"audio/wav"` or `"audio/x-matroska"`).
    pub content_type: String,
    pub layout: Layout,
    pub sweep: SweepInfo,
    pub lead_silence_frames: usize,
    pub total_frames: usize,
    /// Speaker names in emission order (without the final repeat slot).
    pub speakers: Vec<String>,
    /// All slot names including `"Front Left repeat"`.
    pub slot_names: Vec<String>,
    /// Digital gain applied to each speaker in the WAV, `(speaker_index, dB)`.
    /// Passed as `CaptureInput::stimulus_gains_db` so analysis restores every
    /// IR to true 0 dBFS digital-input reference scale.
    pub stimulus_gains_db: Vec<(i32, f64)>,
}

impl SweepPlan {
    pub fn duration_seconds(&self) -> f64 {
        self.total_frames as f64 / SAMPLE_RATE as f64
    }

    /// Which slot is playing at `elapsed_seconds` from frame 0 of the WAV.
    pub fn slot_at_seconds(&self, elapsed_seconds: f64) -> Option<(usize, &str)> {
        let lead = self.lead_silence_frames as f64 / SAMPLE_RATE as f64;
        if elapsed_seconds < lead {
            return None;
        }
        let stride = self.sweep.slot_stride_seconds();
        let idx = ((elapsed_seconds - lead) / stride).floor() as usize;
        self.slot_names.get(idx).map(|n| (idx, n.as_str()))
    }
}

/// Build the multichannel 48 kHz 24-bit `WAVEFORMATEXTENSIBLE` sweep WAV.
pub fn build_sweep_wav(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
) -> Result<SweepPlan, String> {
    build_sweep_wav_with_gains(layout, sweep, sweep_level_dbfs, lfe_offset_db, &[])
}

/// Same as [`build_sweep_wav`], applying optional per-speaker digital trims
/// `(speaker_index, dB)` (from auto level check, e.g. turning down a hot sub).
pub fn build_sweep_wav_with_gains(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
) -> Result<SweepPlan, String> {
    build_sweep_wav_full(layout, sweep, sweep_level_dbfs, lfe_offset_db, extra_gains_db, &[], LEAD_SILENCE_FRAMES, TAIL_SILENCE_FRAMES)
}

/// Same as [`build_sweep_wav_with_gains`], omitting any non-reference (`index > 0`)
/// source channels handled by dedicated MiniDSP solo passes (e.g. `SW1` when split
/// into `SW1` + `SW2`), while still looking up `extra_gains_db` by original layout index.
pub fn build_sweep_wav_excluding(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
    excluded_source_channels: &[String],
) -> Result<SweepPlan, String> {
    build_sweep_wav_full(
        layout,
        sweep,
        sweep_level_dbfs,
        lfe_offset_db,
        extra_gains_db,
        excluded_source_channels,
        LEAD_SILENCE_FRAMES,
        TAIL_SILENCE_FRAMES,
    )
}

/// Same as [`build_sweep_wav`], with explicit leading/trailing silence (handy in tests).
pub fn build_sweep_wav_with_silence(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    lead_silence_frames: usize,
    tail_silence_frames: usize,
) -> Result<SweepPlan, String> {
    build_sweep_wav_full(layout, sweep, sweep_level_dbfs, lfe_offset_db, &[], &[], lead_silence_frames, tail_silence_frames)
}

/// Build a fast level-check probe WAV containing only Center (if present, else
/// Front Left) plus Subwoofer 1 (if present) — no full-room sweep and no repeat slot.
///
/// Returns `(plan, real_speaker_indices)` where `real_speaker_indices[slot]` is
/// that speaker's index in `layout.speakers()`, so computed trims apply to the
/// right channel in the full measurement sweep.
pub fn build_level_probe_wav(
    layout: Layout,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
) -> Result<(SweepPlan, Vec<usize>), String> {
    check_levels(sweep_level_dbfs, lfe_offset_db)?;
    let sweep = level_probe_sweep_info();
    let mut base = exponential_sweep(&sweep, SAMPLE_RATE).map_err(|e| e.to_string())?;
    let fade = FADE_FRAMES.min(base.len() / 4);
    apply_hann_fades(&mut base, fade);

    let spk = layout.speakers();
    let main_real_idx = spk.iter().position(|(_, name, _)| *name == "Center").unwrap_or(0);
    let sub_real_idx = spk.iter().position(|(_, _, is_lfe)| *is_lfe);
    let mut real_indices = vec![main_real_idx];
    if let Some(si) = sub_real_idx {
        real_indices.push(si);
    }

    let lead_silence_frames = 72_000usize; // 1.5 s for HDMI PCM lock
    let tail_silence_frames = if real_indices.len() == 1 { 48_000usize } else { 24_000usize };
    let stride = (sweep.length + sweep.silence) as usize;
    let total_frames = lead_silence_frames + real_indices.len() * stride + tail_silence_frames;
    let n_ch = layout.channels() as usize;
    let bytes_per_sample = 3usize;
    let data_bytes = total_frames
        .checked_mul(n_ch)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or("WAV size overflow")?;
    let data_size_u32 = u32::try_from(data_bytes).map_err(|_| "WAV exceeds 4 GiB RIFF limit")?;

    let header_len = 68usize;
    let mut buf = vec![0u8; header_len + data_bytes];
    write_wav_extensible_header(&mut buf[..header_len], layout.channels(), SAMPLE_RATE, layout.channel_mask(), data_size_u32);

    let pcm = &mut buf[header_len..];
    let frame_stride_bytes = n_ch * bytes_per_sample;
    let mut speakers = Vec::with_capacity(real_indices.len());
    let mut slot_names = Vec::with_capacity(real_indices.len());
    let mut stimulus_gains_db = Vec::with_capacity(real_indices.len());

    let extra_for = |real_idx: usize| -> f64 {
        extra_gains_db.iter().find(|(k, _)| *k == real_idx as i32).map_or(0.0, |(_, g)| *g)
    };

    for (probe_slot, &real_idx) in real_indices.iter().enumerate() {
        let (wav_ch, name, is_lfe) = spk[real_idx];
        let base_db = if is_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs };
        let gain_db = (base_db + extra_for(real_idx)).min(MAX_SWEEP_LEVEL_DBFS);
        let scale = 10f64.powf(gain_db / 20.0);
        let start_frame = lead_silence_frames + probe_slot * stride;
        write_channel_sweep(pcm, frame_stride_bytes, wav_ch, start_frame, &base, scale);
        speakers.push(name.to_string());
        slot_names.push(name.to_string());
        stimulus_gains_db.push((probe_slot as i32, gain_db));
    }

    let plan = SweepPlan {
        wav_bytes: buf,
        media_filename: "level_probe.wav".into(),
        content_type: "audio/wav".into(),
        layout,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers,
        slot_names,
        stimulus_gains_db,
    };
    Ok((plan, real_indices))
}

/// Build a fast single-channel 1.5 s level-check probe WAV for one speaker
/// (used for main reference and per-output solo MiniDSP level probing).
pub fn build_single_channel_probe_wav(
    layout: Layout,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
    source_code: &str,
    label: &str,
) -> Result<SweepPlan, String> {
    check_levels(sweep_level_dbfs, lfe_offset_db)?;
    let sweep = level_probe_sweep_info();
    let mut base = exponential_sweep(&sweep, SAMPLE_RATE).map_err(|e| e.to_string())?;
    let fade = FADE_FRAMES.min(base.len() / 4);
    apply_hann_fades(&mut base, fade);

    let spk = layout.speakers();
    let norm = avrcal_minidsp::normalize_source_channel(source_code);
    let real_idx = spk
        .iter()
        .position(|(_, name, is_lfe)| {
            (*is_lfe && norm == "SW1")
                || crate::receiver_sweep::set::channel_code(name).as_deref() == Some(norm.as_str())
        })
        .ok_or_else(|| format!("source channel {source_code:?} is not present in layout {layout:?}"))?;

    let (wav_ch, _name, is_lfe) = spk[real_idx];
    let extra = extra_gains_db.iter().find(|(k, _)| *k == real_idx as i32).map_or(0.0, |(_, g)| *g);
    let base_db = if is_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs };
    let gain_db = (base_db + extra).min(MAX_SWEEP_LEVEL_DBFS);
    let scale = 10f64.powf(gain_db / 20.0);

    let lead_silence_frames = 72_000usize; // 1.5 s for HDMI PCM lock
    let tail_silence_frames = 24_000usize; // 0.5 s tail
    let stride = (sweep.length + sweep.silence) as usize;
    let total_frames = lead_silence_frames + stride + tail_silence_frames;
    let n_ch = layout.channels() as usize;
    let bytes_per_sample = 3usize;
    let data_bytes = total_frames
        .checked_mul(n_ch)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or("WAV size overflow")?;
    let data_size_u32 = u32::try_from(data_bytes).map_err(|_| "WAV exceeds 4 GiB RIFF limit")?;

    let header_len = 68usize;
    let mut buf = vec![0u8; header_len + data_bytes];
    write_wav_extensible_header(&mut buf[..header_len], layout.channels(), SAMPLE_RATE, layout.channel_mask(), data_size_u32);
    write_channel_sweep(&mut buf[header_len..], n_ch * bytes_per_sample, wav_ch, lead_silence_frames, &base, scale);

    let safe_slug: String = label.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    Ok(SweepPlan {
        wav_bytes: buf,
        media_filename: format!("level_probe_{safe_slug}.wav"),
        content_type: "audio/wav".into(),
        layout,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers: vec![label.to_string()],
        slot_names: vec![label.to_string()],
        stimulus_gains_db: vec![(0, gain_db)],
    })
}

/// Build a 2-slot clock-anchored sweep WAV for isolating one MiniDSP output fed
/// by `target_source_code` (e.g. `"SW1"` / `"LFE"` or `"FL"`):
/// `[ref_channel, target_source_code]`.
///
/// Using the same [`SweepInfo`] as the main sweep and reusing the main pass's
/// measured clock drift guarantees identical scale, sample rate, and
/// reference-locked timing without replaying a redundant trailing repeat slot.
pub fn build_solo_sweep_wav(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
    ref_code: &str,
    target_source_code: &str,
    output_label: &str,
) -> Result<SweepPlan, String> {
    check_levels(sweep_level_dbfs, lfe_offset_db)?;
    if (sweep.samplerate - SAMPLE_RATE as f64).abs() > 1e-6 {
        return Err(format!("CoreELEC sweep requires {SAMPLE_RATE} Hz, got {}", sweep.samplerate));
    }
    let spk = layout.speakers();
    let find_idx = |code: &str| -> Option<usize> {
        let norm = avrcal_minidsp::normalize_source_channel(code);
        spk.iter().position(|(_, name, is_lfe)| {
            if *is_lfe && norm == "SW1" {
                return true;
            }
            crate::receiver_sweep::set::channel_code(name).as_deref() == Some(norm.as_str())
        })
    };
    let ref_idx = find_idx(ref_code).unwrap_or(0);
    let target_idx = find_idx(target_source_code)
        .ok_or_else(|| format!("source channel {target_source_code:?} is not present in layout {layout:?}"))?;

    let mut base = exponential_sweep(&sweep, SAMPLE_RATE).map_err(|e| e.to_string())?;
    let fade = FADE_FRAMES.min(base.len() / 4);
    apply_hann_fades(&mut base, fade);

    let lead_silence_frames = LEAD_SILENCE_FRAMES;
    let tail_silence_frames = TAIL_SILENCE_FRAMES;
    let stride = (sweep.length + sweep.silence) as usize;
    let slots = 2usize; // ref, target (reuses main pass clock drift)
    let total_frames = lead_silence_frames + slots * stride + tail_silence_frames;
    let n_ch = layout.channels() as usize;
    let bytes_per_sample = 3usize;
    let data_bytes = total_frames
        .checked_mul(n_ch)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or("WAV size overflow")?;
    let data_size_u32 = u32::try_from(data_bytes).map_err(|_| "WAV exceeds 4 GiB RIFF limit")?;

    let header_len = 68usize;
    let mut buf = vec![0u8; header_len + data_bytes];
    write_wav_extensible_header(&mut buf[..header_len], layout.channels(), SAMPLE_RATE, layout.channel_mask(), data_size_u32);

    let pcm = &mut buf[header_len..];
    let frame_stride_bytes = n_ch * bytes_per_sample;
    let extra_for = |real_idx: usize| -> f64 {
        extra_gains_db.iter().find(|(k, _)| *k == real_idx as i32).map_or(0.0, |(_, g)| *g)
    };

    let (ref_ch, ref_name, ref_lfe) = spk[ref_idx];
    let (tgt_ch, _tgt_name, tgt_lfe) = spk[target_idx];
    let ref_db = ((if ref_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs }) + extra_for(ref_idx)).min(MAX_SWEEP_LEVEL_DBFS);
    let tgt_db = ((if tgt_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs }) + extra_for(target_idx)).min(MAX_SWEEP_LEVEL_DBFS);

    write_channel_sweep(pcm, frame_stride_bytes, ref_ch, lead_silence_frames, &base, 10f64.powf(ref_db / 20.0));
    write_channel_sweep(pcm, frame_stride_bytes, tgt_ch, lead_silence_frames + stride, &base, 10f64.powf(tgt_db / 20.0));

    let label_name = format!("Custom:{output_label}");
    Ok(SweepPlan {
        wav_bytes: buf,
        media_filename: format!("solo_{}.wav", output_label.replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
        content_type: "audio/wav".into(),
        layout,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers: vec![ref_name.to_string(), label_name.clone()],
        slot_names: vec![ref_name.to_string(), label_name],
        stimulus_gains_db: vec![(0, ref_db), (1, tgt_db)],
    })
}

/// Pick the best unsplit bed speaker to use as the acoustic clock-lock reference
/// (preferring `FL`, then `FR`, then `C`, then any other non-subwoofer speaker
/// not listed in `excluded_source_channels`). Falls back to `FL` if all bed
/// speakers are split.
pub fn pick_reference_channel(channel_codes: &[String], excluded_source_channels: &[String]) -> String {
    let excluded: Vec<String> = excluded_source_channels
        .iter()
        .map(|c| avrcal_minidsp::normalize_source_channel(c))
        .collect();
    let is_ok = |code: &str| {
        let norm = avrcal_minidsp::normalize_source_channel(code);
        !norm.starts_with("SW") && norm != "LFE" && !excluded.contains(&norm)
    };
    for preferred in ["FL", "FR", "C"] {
        if channel_codes.iter().any(|c| avrcal_minidsp::normalize_source_channel(c) == preferred)
            && is_ok(preferred)
        {
            return preferred.to_string();
        }
    }
    if let Some(code) = channel_codes.iter().find(|c| is_ok(c)) {
        return avrcal_minidsp::normalize_source_channel(code);
    }
    channel_codes
        .first()
        .map(|c| avrcal_minidsp::normalize_source_channel(c))
        .unwrap_or_else(|| "FL".to_string())
}

#[allow(clippy::too_many_arguments)]
fn build_sweep_wav_full(
    layout: Layout,
    sweep: SweepInfo,
    sweep_level_dbfs: f64,
    lfe_offset_db: f64,
    extra_gains_db: &[(i32, f64)],
    excluded_source_channels: &[String],
    lead_silence_frames: usize,
    tail_silence_frames: usize,
) -> Result<SweepPlan, String> {
    check_levels(sweep_level_dbfs, lfe_offset_db)?;
    if (sweep.samplerate - SAMPLE_RATE as f64).abs() > 1e-6 {
        return Err(format!("CoreELEC sweep requires {SAMPLE_RATE} Hz, got {}", sweep.samplerate));
    }
    let mut base = exponential_sweep(&sweep, SAMPLE_RATE).map_err(|e| e.to_string())?;
    let fade = FADE_FRAMES.min(base.len() / 4);
    apply_hann_fades(&mut base, fade);

    let excluded_norm: Vec<String> = excluded_source_channels
        .iter()
        .map(|c| avrcal_minidsp::normalize_source_channel(c))
        .collect();
    let all_spk = layout.speakers();
    let layout_codes = layout.channel_codes();
    let ref_code = pick_reference_channel(&layout_codes, &excluded_norm);

    let mut included: Vec<(usize, usize, &'static str, bool)> = all_spk
        .iter()
        .enumerate()
        .filter(|&(_, &(_, name, _))| {
            if excluded_norm.is_empty() {
                return true;
            }
            let code = crate::receiver_sweep::set::channel_code(name)
                .map(|c| avrcal_minidsp::normalize_source_channel(&c));
            match code {
                Some(c) if c == ref_code => true,
                Some(c) => !excluded_norm.contains(&c),
                None => true,
            }
        })
        .map(|(orig_idx, &(wav_ch, name, is_lfe))| (orig_idx, wav_ch, name, is_lfe))
        .collect();

    // Ensure the chosen reference channel is slot 0 so its trailing repeat locks the clock.
    if let Some(ref_pos) = included.iter().position(|&(_, _, name, _)| {
        crate::receiver_sweep::set::channel_code(name)
            .map(|c| avrcal_minidsp::normalize_source_channel(&c))
            .as_deref()
            == Some(ref_code.as_str())
    }) && ref_pos != 0
    {
        let ref_entry = included.remove(ref_pos);
        included.insert(0, ref_entry);
    }

    let stride = (sweep.length + sweep.silence) as usize;
    let slots = included.len() + 1; // +1 for Front Left repeat
    let total_frames = lead_silence_frames + slots * stride + tail_silence_frames;
    let n_ch = layout.channels() as usize;
    let bytes_per_sample = 3usize; // 24-bit PCM
    let data_bytes = total_frames
        .checked_mul(n_ch)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or("WAV size overflow")?;
    let data_size_u32 = u32::try_from(data_bytes).map_err(|_| "WAV exceeds 4 GiB RIFF limit")?;

    // Standard WAVEFORMATEXTENSIBLE header: 12 (RIFF) + 48 (fmt chunk) + 8 (data hdr) = 68 bytes.
    let header_len = 68usize;
    let mut buf = vec![0u8; header_len + data_bytes];
    write_wav_extensible_header(&mut buf[..header_len], layout.channels(), SAMPLE_RATE, layout.channel_mask(), data_size_u32);

    let pcm = &mut buf[header_len..];
    let frame_stride_bytes = n_ch * bytes_per_sample;
    let mut speakers = Vec::with_capacity(included.len());
    let mut slot_names = Vec::with_capacity(slots);
    let mut stimulus_gains_db = Vec::with_capacity(included.len());

    let extra_for = |orig_idx: usize| -> f64 {
        extra_gains_db.iter().find(|(k, _)| *k == orig_idx as i32).map_or(0.0, |(_, g)| *g)
    };

    // Emit each included speaker.
    for (slot_idx, &(orig_idx, wav_ch, name, is_lfe)) in included.iter().enumerate() {
        let base_db = if is_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs };
        let gain_db = (base_db + extra_for(orig_idx)).min(MAX_SWEEP_LEVEL_DBFS);
        let scale = 10f64.powf(gain_db / 20.0);
        let start_frame = lead_silence_frames + slot_idx * stride;
        write_channel_sweep(pcm, frame_stride_bytes, wav_ch, start_frame, &base, scale);
        speakers.push(name.to_string());
        slot_names.push(name.to_string());
        stimulus_gains_db.push((slot_idx as i32, gain_db));
    }

    // Final slot: repeat of speaker 0 (Front Left) at its exact gain.
    let (fl_orig_idx, fl_ch, fl_name, fl_is_lfe) = included[0];
    let fl_base_db = if fl_is_lfe { sweep_level_dbfs + lfe_offset_db } else { sweep_level_dbfs };
    let fl_gain_db = (fl_base_db + extra_for(fl_orig_idx)).min(MAX_SWEEP_LEVEL_DBFS);
    let fl_scale = 10f64.powf(fl_gain_db / 20.0);
    let repeat_start = lead_silence_frames + included.len() * stride;
    write_channel_sweep(pcm, frame_stride_bytes, fl_ch, repeat_start, &base, fl_scale);
    slot_names.push(format!("{fl_name} repeat"));

    Ok(SweepPlan {
        wav_bytes: buf,
        media_filename: "sweep.wav".into(),
        content_type: "audio/wav".into(),
        layout,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers,
        slot_names,
        stimulus_gains_db,
    })
}

fn apply_hann_fades(samples: &mut [f64], fade: usize) {
    if fade == 0 || samples.len() < fade * 2 {
        return;
    }
    let n = samples.len();
    for i in 0..fade {
        let w = 0.5 * (1.0 - (PI * i as f64 / fade as f64).cos());
        samples[i] *= w;
        samples[n - 1 - i] *= w;
    }
}

fn write_channel_sweep(
    pcm: &mut [u8],
    frame_stride_bytes: usize,
    wav_ch: usize,
    start_frame: usize,
    sweep: &[f64],
    scale: f64,
) {
    let ch_offset = wav_ch * 3;
    const MAX_I24: f64 = 8_388_607.0; // 2^23 - 1
    for (i, &s) in sweep.iter().enumerate() {
        let v = (s * scale).clamp(-1.0, 1.0);
        let q = (v * MAX_I24).round() as i32;
        let q = q.clamp(-8_388_608, 8_388_607);
        let b = q.to_le_bytes();
        let off = (start_frame + i) * frame_stride_bytes + ch_offset;
        pcm[off] = b[0];
        pcm[off + 1] = b[1];
        pcm[off + 2] = b[2];
    }
}

/// Write a 68-byte RIFF `WAVEFORMATEXTENSIBLE` 24-bit PCM header.
fn write_wav_extensible_header(out: &mut [u8], channels: u16, sample_rate: u32, channel_mask: u32, data_size: u32) {
    debug_assert_eq!(out.len(), 68);
    let block_align: u16 = channels * 3;
    let byte_rate: u32 = sample_rate * block_align as u32;
    let riff_size: u32 = 4 + 48 + 8 + data_size; // "WAVE" + fmt chunk (8+40) + data header (8) + data

    // RIFF header
    out[0..4].copy_from_slice(b"RIFF");
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out[8..12].copy_from_slice(b"WAVE");

    // fmt chunk (40 bytes payload -> total 48 bytes)
    out[12..16].copy_from_slice(b"fmt ");
    out[16..20].copy_from_slice(&40u32.to_le_bytes());
    out[20..22].copy_from_slice(&0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    out[22..24].copy_from_slice(&channels.to_le_bytes());
    out[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    out[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    out[32..34].copy_from_slice(&block_align.to_le_bytes());
    out[34..36].copy_from_slice(&24u16.to_le_bytes()); // wBitsPerSample
    out[36..38].copy_from_slice(&22u16.to_le_bytes()); // cbSize
    out[38..40].copy_from_slice(&24u16.to_le_bytes()); // wValidBitsPerSample
    out[40..44].copy_from_slice(&channel_mask.to_le_bytes());
    // KSDATAFORMAT_SUBTYPE_PCM = {00000001-0000-0010-8000-00aa00389b71}
    const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
        0x01, 0x00, 0x00, 0x00,
        0x00, 0x00,
        0x10, 0x00,
        0x80, 0x00,
        0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ];
    out[44..60].copy_from_slice(&KSDATAFORMAT_SUBTYPE_PCM);

    // data chunk header
    out[60..64].copy_from_slice(b"data");
    out[64..68].copy_from_slice(&data_size.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excluding_soloed_sub_omits_lfe_from_main_pass_and_preserves_gain_indices() {
        let sweep = SweepInfo {
            samplerate: SAMPLE_RATE as f64,
            start_freq: 20.0,
            end_freq: 20_000.0,
            length: 4800,
            silence: 2400,
        };
        let gains = vec![(1, -3.0), (5, -6.0)];
        let main = build_sweep_wav_excluding(
            Layout::Surround51,
            sweep.clone(),
            -12.0,
            -10.0,
            &gains,
            &["SW1".to_string()],
        )
        .unwrap();
        assert_eq!(
            main.speakers,
            vec!["Front Left", "Center", "Front Right", "Surround Right", "Surround Left"]
        );
        assert_eq!(main.slot_names.last().map(String::as_str), Some("Front Left repeat"));
        // Center is slot 1 (orig_idx 1) and keeps its -3.0 dB extra gain -> -15.0 dBFS.
        assert_eq!(main.stimulus_gains_db[1], (1, -15.0));

        // Solo pass for SW2 looks up orig_idx 5 (-6.0 dB extra) on top of -12 - 10 = -22 -> -28 dBFS.
        let solo = build_solo_sweep_wav(
            Layout::Surround51,
            sweep,
            -12.0,
            -10.0,
            &gains,
            "FL",
            "SW1",
            "SW2",
        )
        .unwrap();
        assert_eq!(solo.speakers, vec!["Front Left", "Custom:SW2"]);
        assert_eq!(solo.slot_names, vec!["Front Left", "Custom:SW2"]);
        assert_eq!(solo.stimulus_gains_db, vec![(0, -12.0), (1, -28.0)]);
    }

    #[test]
    fn active_multiway_fl_and_fr_switches_main_reference_to_unsplit_center() {
        let sweep = SweepInfo {
            samplerate: SAMPLE_RATE as f64,
            start_freq: 20.0,
            end_freq: 20_000.0,
            length: 4800,
            silence: 2400,
        };
        let excluded = vec!["FL".to_string(), "FR".to_string(), "SW1".to_string()];
        let ref_code = pick_reference_channel(&Layout::Surround51.channel_codes(), &excluded);
        assert_eq!(ref_code, "C");

        let main = build_sweep_wav_excluding(
            Layout::Surround51,
            sweep.clone(),
            -12.0,
            -10.0,
            &[],
            &excluded,
        )
        .unwrap();
        assert_eq!(main.speakers, vec!["Center", "Surround Right", "Surround Left"]);
        assert_eq!(main.slot_names.last().map(String::as_str), Some("Center repeat"));

        let solo_fl_hf = build_solo_sweep_wav(
            Layout::Surround51,
            sweep,
            -12.0,
            -10.0,
            &[],
            &ref_code,
            "FL",
            "FL_HF",
        )
        .unwrap();
        assert_eq!(solo_fl_hf.speakers, vec!["Center", "Custom:FL_HF"]);
        assert_eq!(solo_fl_hf.slot_names, vec!["Center", "Custom:FL_HF"]);
    }
}
