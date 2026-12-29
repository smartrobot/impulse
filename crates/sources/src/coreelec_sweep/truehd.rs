//! Pure-Rust Dolby TrueHD Atmos major-sync splicer and Matroska (`.mka`) muxer.
//!
//! Takes the bundled single-speaker `.mlp` / `.thd` sweep clips (exact multiples
//! of 5,120 samples = 128 TrueHD access units) and dynamically splices only the
//! speakers in the active AVR layout (`[lead_silence, FL, gap, C, ..., TFL, ...,
//! FL_repeat, gap]`) on major-sync boundaries (`F8 72 6F BA`), rewriting the
//! monotonic 16-bit `input_timing` counter and 4-bit header parity nibble, then
//! muxing into a `.mka` stream for Kodi HDMI passthrough.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use avrcal_measurement_dsp::SweepInfo;
use super::wav::{Layout, SAMPLE_RATE, SweepPlan};

/// True when `code` is an Atmos height or Front Wide speaker requiring TrueHD Atmos transport.
pub fn is_atmos_object_speaker(code: &str) -> bool {
    matches!(
        code,
        "FWL" | "FWR" | "FHL" | "FHR" | "TFL" | "TFR" | "TML" | "TMR" | "TRL" | "TRR" | "RHL" | "RHR"
    )
}

/// True when a directory contains a usable TrueHD Atmos clip bank (`silence.mlp` or `silence.thd`).
pub fn has_clip_bank(dir: &Path) -> bool {
    dir.join("silence.mlp").is_file() || dir.join("silence.thd").is_file()
}

/// Automatically locate the bundled TrueHD Atmos clip bank without user configuration.
pub fn default_clip_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("AVRCAL_ATMOS_CLIP_DIR")
        && !env_dir.trim().is_empty()
    {
        candidates.push(PathBuf::from(env_dir));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("resources/atmos-clips"));
        candidates.push(dir.join("atmos-clips"));
        candidates.push(dir.join("../resources/atmos-clips"));
        candidates.push(dir.join("../Resources/resources/atmos-clips"));
        candidates.push(dir.join("../lib/Impulse/resources/atmos-clips"));
        candidates.push(dir.join("../lib/impulse/resources/atmos-clips"));
        candidates.push(dir.join("../share/impulse/resources/atmos-clips"));
    }
    // Workspace dev/test bundled location
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/resources/atmos-clips"));
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        candidates.push(PathBuf::from(xdg).join("avrcal/atmos-clips"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        let h = PathBuf::from(home);
        candidates.push(h.join(".local/share/avrcal/atmos-clips"));
        candidates.push(h.join("avrcal-atmos-thd"));
    }
    candidates.into_iter().find(|p| has_clip_bank(p))
}

/// 48 kHz TrueHD access unit duration: 40 samples (0.833333 ms).
pub const SAMPLES_PER_AU_48K: u32 = 40;
/// TrueHD major sync word (FBA = Dolby TrueHD).
pub const TRUEHD_MAJOR_SYNC: [u8; 4] = [0xF8, 0x72, 0x6F, 0xBA];
/// Silent lead/tail inside each pre-encoded Atmos sweep clip (samples).
pub const ATMOS_CLIP_LEAD_FRAMES: usize = 320;
/// Active Farina log-sweep length inside each Atmos sweep clip (samples = 5.0 s).
pub const ATMOS_SWEEP_LENGTH: u32 = 240_000;
/// Digital level baked into the Atmos main/height/wide clips (dBFS).
pub const ATMOS_MAIN_LEVEL_DBFS: f64 = -12.0;
/// Digital level baked into the Atmos LFE clip (dBFS, -10 dB offset).
pub const ATMOS_LFE_LEVEL_DBFS: f64 = -22.0;

/// One parsed TrueHD access unit.
#[derive(Debug, Clone)]
pub struct AccessUnit {
    pub bytes: Vec<u8>,
    pub is_major_sync: bool,
    pub input_timing: u16,
}

/// XOR of the 4 nibbles of a 16-bit big-endian word.
#[inline]
pub fn nibble_xor16(v: u16) -> u8 {
    (((v >> 12) ^ (v >> 8) ^ (v >> 4) ^ v) & 0xF) as u8
}

/// Compute the 4-bit TrueHD access-unit header parity nibble (`0..=15`) for an
/// access unit with zero-XOR substream words (useful for synthetic test AUs).
pub fn au_header_parity_nibble(au_len_words: u16, input_timing: u16) -> u8 {
    let w0 = au_len_words & 0x0FFF;
    let x = ((w0 >> 8) & 0xF) ^ ((w0 >> 4) & 0xF) ^ (w0 & 0xF) ^ (nibble_xor16(input_timing) as u16);
    (0xF ^ x) as u8
}

/// Parse a raw `.thd` / `.mlp` clip into individual TrueHD access units.
pub fn parse_access_units(data: &[u8]) -> Result<Vec<AccessUnit>, String> {
    if data.len() < 8 {
        return Err("TrueHD clip is too short".into());
    }
    let mut aus = Vec::new();
    let mut pos = 0usize;

    while pos < data.len() {
        if pos + 4 > data.len() {
            return Err(format!("truncated TrueHD AU header at byte {pos}"));
        }
        let hdr = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
        let words = (u16::from_be_bytes([hdr[0], hdr[1]]) & 0x0FFF) as usize;
        let au_len = words * 2;
        if au_len < 4 || pos + au_len > data.len() {
            return Err(format!("invalid TrueHD AU length {au_len} at byte {pos} (file len {})", data.len()));
        }
        let is_major_sync = au_len >= 8 && data[pos + 4..pos + 8] == TRUEHD_MAJOR_SYNC;
        let input_timing = u16::from_be_bytes([hdr[2], hdr[3]]);
        aus.push(AccessUnit {
            bytes: data[pos..pos + au_len].to_vec(),
            is_major_sync,
            input_timing,
        });
        pos += au_len;
    }

    if !aus.first().is_some_and(|a| a.is_major_sync) {
        return Err("TrueHD clip does not begin with a major sync header (F8 72 6F BA)".into());
    }
    Ok(aus)
}

/// TrueHD major-sync CRC-16 (`poly = 0x002D`, `init = 0x0000`, unaugmented).
pub fn truehd_major_sync_crc16(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in bytes {
        let mut t = (crc >> 8) << 8;
        for _ in 0..8 {
            t = if t & 0x8000 != 0 { (t << 1) ^ 0x002D } else { t << 1 };
        }
        crc = t ^ (crc << 8) ^ (b as u16);
    }
    crc
}

/// Find the byte length of `major_sync_info` (starting at byte 4 of a major-sync AU,
/// excluding the trailing 2-byte CRC) by verifying the existing CRC at the candidate
/// `ChannelMeaning`-derived offset. Returns `None` for synthetic minimal test AUs.
fn major_sync_crc_offset(au: &[u8]) -> Option<usize> {
    // Minimum real major sync is 26 bytes of payload + 2 bytes CRC at au[30..32].
    // With extra_channel_meaning_present (Atmos), 2 + 2*extra_words extra bytes appear.
    for payload_len in [30usize, 26, 28, 32, 34, 36] {
        let crc_off = 4 + payload_len;
        if crc_off + 2 <= au.len() {
            let stored = u16::from_be_bytes([au[crc_off], au[crc_off + 1]]);
            if truehd_major_sync_crc16(&au[4..crc_off]) == stored {
                return Some(crc_off);
            }
        }
    }
    None
}

/// Splice a sequence of TrueHD `.thd` / `.mlp` clips cleanly along major-sync
/// boundaries, unifying `peak_data_rate` (+ recomputing the 16-bit major-sync
/// CRC), rewriting the 16-bit `input_timing` counter (+40 ticks/AU mod 65536),
/// and applying the exact XOR-delta to the 4-bit header parity nibble.
///
/// Returns `(raw_spliced_thd, per_au_buffers)` where `per_au_buffers` can be
/// fed directly into [`mux_truehd_mka`].
pub fn splice_clips(clips: &[&[u8]]) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    if clips.is_empty() {
        return Err("no TrueHD clips to splice".into());
    }
    let mut parsed_clips: Vec<Vec<AccessUnit>> = Vec::with_capacity(clips.len());
    let mut expected_format: Option<[u8; 4]> = None;
    let mut max_peak_rate: u16 = 0;

    for (clip_idx, clip) in clips.iter().enumerate() {
        let aus = parse_access_units(clip).map_err(|e| format!("clip {clip_idx}: {e}"))?;
        // Verify format signature bytes right after major sync (bytes 8..12) match across clips.
        if let Some(first) = aus.first()
            && first.bytes.len() >= 12
        {
            let fmt: [u8; 4] = first.bytes[8..12].try_into().unwrap();
            match expected_format {
                None => expected_format = Some(fmt),
                Some(prev) if prev != fmt => {
                    return Err(format!(
                        "clip {clip_idx}: TrueHD format header {fmt:02X?} differs from first clip {prev:02X?} (re-encode all clips with identical DME settings)"
                    ));
                }
                _ => {}
            }
            if first.bytes.len() >= 20 {
                let peak = u16::from_be_bytes([first.bytes[18], first.bytes[19]]) & 0x7FFF;
                max_peak_rate = max_peak_rate.max(peak);
            }
        }
        parsed_clips.push(aus);
    }

    let mut out_aus: Vec<Vec<u8>> = Vec::new();
    let mut raw = Vec::new();
    let mut timing: u16 = 0;

    for aus in parsed_clips {
        for mut au in aus {
            if au.is_major_sync
                && max_peak_rate > 0
                && let Some(crc_off) = major_sync_crc_offset(&au.bytes)
            {
                let old_rate_word = u16::from_be_bytes([au.bytes[18], au.bytes[19]]);
                let new_rate_word = (old_rate_word & 0x8000) | (max_peak_rate & 0x7FFF);
                if new_rate_word != old_rate_word {
                    au.bytes[18..20].copy_from_slice(&new_rate_word.to_be_bytes());
                    let new_crc = truehd_major_sync_crc16(&au.bytes[4..crc_off]);
                    au.bytes[crc_off..crc_off + 2].copy_from_slice(&new_crc.to_be_bytes());
                }
            }

            let old_w0 = u16::from_be_bytes([au.bytes[0], au.bytes[1]]);
            let words = old_w0 & 0x0FFF;
            let old_parity = ((old_w0 >> 12) & 0xF) as u8;
            let old_timing = u16::from_be_bytes([au.bytes[2], au.bytes[3]]);
            let new_parity = old_parity ^ nibble_xor16(old_timing) ^ nibble_xor16(timing);
            let new_w0 = ((new_parity as u16) << 12) | words;
            au.bytes[0..2].copy_from_slice(&new_w0.to_be_bytes());
            au.bytes[2..4].copy_from_slice(&timing.to_be_bytes());
            timing = timing.wrapping_add(SAMPLES_PER_AU_48K as u16);

            raw.extend_from_slice(&au.bytes);
            out_aus.push(au.bytes);
        }
    }

    Ok((raw, out_aus))
}

/// Map a standard IMPULSE/Audyssey speaker code (`"TFL"`, `"FWL"`, `"SW1"`, ...)
/// to the canonical Dirac-style display name expected by `receiver_sweep::set::channel_code`.
pub fn speaker_name_for_code(code: &str) -> String {
    match code {
        "FL" => "Front Left".into(),
        "FR" => "Front Right".into(),
        "C" => "Center".into(),
        "SLA" => "Surround Left".into(),
        "SRA" => "Surround Right".into(),
        "SBL" => "Surround Back Left".into(),
        "SBR" => "Surround Back Right".into(),
        "FWL" => "Front Wide Left".into(),
        "FWR" => "Front Wide Right".into(),
        "FHL" => "Front Height Left".into(),
        "FHR" => "Front Height Right".into(),
        "TFL" => "Top Front Left".into(),
        "TFR" => "Top Front Right".into(),
        "TML" => "Top Middle Left".into(),
        "TMR" => "Top Middle Right".into(),
        "TRL" => "Top Rear Left".into(),
        "TRR" => "Top Rear Right".into(),
        "RHL" => "Rear Height Left".into(),
        "RHR" => "Rear Height Right".into(),
        "LFE" | "SW" | "SW1" => "Subwoofer 1".into(),
        other if other.starts_with("SW") => format!("Subwoofer {}", &other[2..]),
        other => other.to_string(),
    }
}

/// Build a full [`SweepPlan`] backed by a dynamically spliced Dolby TrueHD
/// Atmos `.mka` stream for `speaker_codes` (e.g. `["FL", "C", "FR", ..., "TFL", "TFR", "TRL", "TRR", "SW1"]`).
///
/// The resulting `SweepPlan` carries exact sample-accurate `SweepInfo`,
/// `lead_silence_frames`, and `stimulus_gains_db` so `avrcal-measurement-dsp`
/// deconvolves every speaker on one shared sub-sample clock-locked grid.
pub fn build_atmos_sweep_plan(clip_dir: &Path, speaker_codes: &[String]) -> Result<SweepPlan, String> {
    if speaker_codes.is_empty() {
        return Err("speaker layout is empty".into());
    }
    let mut cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut load = |code: &str| -> Result<(), String> {
        if cache.contains_key(code) {
            return Ok(());
        }
        let mapped = if code.starts_with("SW") { "LFE" } else { code };
        for ext in ["mlp", "thd"] {
            let p = clip_dir.join(format!("{mapped}.{ext}"));
            if p.is_file() {
                let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                cache.insert(code.to_string(), bytes);
                return Ok(());
            }
        }
        Err(format!("missing Atmos clip for {code:?} ({mapped}.mlp or {mapped}.thd) in {}", clip_dir.display()))
    };

    load("silence")?;
    for c in speaker_codes {
        load(c)?;
    }

    let sil = cache["silence"].as_slice();
    let sil_aus = parse_access_units(sil)?.len();
    let sil_frames = sil_aus * SAMPLES_PER_AU_48K as usize;

    let first_clip = cache[&speaker_codes[0]].as_slice();
    let sweep_clip_aus = parse_access_units(first_clip)?.len();
    let sweep_clip_frames = sweep_clip_aus * SAMPLES_PER_AU_48K as usize;
    if sweep_clip_frames < ATMOS_SWEEP_LENGTH as usize + ATMOS_CLIP_LEAD_FRAMES * 2 {
        return Err(format!(
            "Atmos sweep clip {} has {sweep_clip_frames} frames, expected >= {}",
            speaker_codes[0],
            ATMOS_SWEEP_LENGTH as usize + ATMOS_CLIP_LEAD_FRAMES * 2
        ));
    }

    let mut seq: Vec<&[u8]> = Vec::new();
    // 2× silence lead (~1.92 s) for HDMI TrueHD Atmos decoder lock
    seq.push(sil);
    seq.push(sil);
    for c in speaker_codes {
        seq.push(cache[c].as_slice());
        seq.push(sil);
    }
    // Trailing repeat of speaker 0 (Front Left) for sub-sample clock-drift lock
    seq.push(first_clip);
    seq.push(sil);

    let (_raw, aus) = splice_clips(&seq)?;
    let total_frames = aus.len() * SAMPLES_PER_AU_48K as usize;
    let mka = mux_truehd_mka(&aus, 8, SAMPLE_RATE);

    let lead_silence_frames = 2 * sil_frames + ATMOS_CLIP_LEAD_FRAMES;
    let slot_stride_frames = sweep_clip_frames + sil_frames;
    let sweep = SweepInfo {
        samplerate: SAMPLE_RATE as f64,
        start_freq: 10.0,
        end_freq: 22_000.0,
        length: ATMOS_SWEEP_LENGTH as u64,
        silence: (slot_stride_frames - ATMOS_SWEEP_LENGTH as usize) as u64,
    };

    let mut speakers = Vec::with_capacity(speaker_codes.len());
    let mut slot_names = Vec::with_capacity(speaker_codes.len() + 1);
    let mut stimulus_gains_db = Vec::with_capacity(speaker_codes.len());
    for (idx, code) in speaker_codes.iter().enumerate() {
        let name = speaker_name_for_code(code);
        let gain = if code == "LFE" || code.starts_with("SW") {
            ATMOS_LFE_LEVEL_DBFS
        } else {
            ATMOS_MAIN_LEVEL_DBFS
        };
        speakers.push(name.clone());
        slot_names.push(name);
        stimulus_gains_db.push((idx as i32, gain));
    }
    slot_names.push(format!("{} repeat", speakers[0]));

    Ok(SweepPlan {
        wav_bytes: mka,
        media_filename: "sweep.mka".into(),
        content_type: "audio/x-matroska".into(),
        layout: Layout::Surround71,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers,
        slot_names,
        stimulus_gains_db,
    })
}

/// Load a directory of pre-encoded `.thd` / `.mlp` speaker clips (`FL.mlp`,
/// `C.mlp`, ..., `TFL.mlp`, `silence.mlp`) and return just the muxed `.mka` bytes.
pub fn build_atmos_mka_for_layout(clip_dir: &Path, speaker_codes: &[String]) -> Result<Vec<u8>, String> {
    Ok(build_atmos_sweep_plan(clip_dir, speaker_codes)?.wav_bytes)
}

/// Build a 2-slot TrueHD Atmos `.mka` sweep for isolating one external DSP output
/// (`[ref_code, target_source_code]`, reusing the main pass's clock drift),
/// matching [`build_atmos_sweep_plan`]'s exact `SweepInfo` and digital scale.
pub fn build_atmos_solo_plan(
    clip_dir: &Path,
    ref_code: &str,
    target_source_code: &str,
    output_label: &str,
) -> Result<SweepPlan, String> {
    let codes = vec![ref_code.to_string(), target_source_code.to_string()];
    let mut cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut load = |code: &str| -> Result<(), String> {
        if cache.contains_key(code) {
            return Ok(());
        }
        let mapped = if code.starts_with("SW") { "LFE" } else { code };
        for ext in ["mlp", "thd"] {
            let p = clip_dir.join(format!("{mapped}.{ext}"));
            if p.is_file() {
                let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                cache.insert(code.to_string(), bytes);
                return Ok(());
            }
        }
        Err(format!("missing Atmos clip for {code:?} ({mapped}.mlp or {mapped}.thd) in {}", clip_dir.display()))
    };

    load("silence")?;
    for c in &codes {
        load(c)?;
    }

    let sil = cache["silence"].as_slice();
    let sil_frames = parse_access_units(sil)?.len() * SAMPLES_PER_AU_48K as usize;
    let first_clip = cache[&codes[0]].as_slice();
    let sweep_clip_frames = parse_access_units(first_clip)?.len() * SAMPLES_PER_AU_48K as usize;
    if sweep_clip_frames < ATMOS_SWEEP_LENGTH as usize + ATMOS_CLIP_LEAD_FRAMES * 2 {
        return Err(format!(
            "Atmos sweep clip {} has {sweep_clip_frames} frames, expected >= {}",
            codes[0],
            ATMOS_SWEEP_LENGTH as usize + ATMOS_CLIP_LEAD_FRAMES * 2
        ));
    }

    let seq: Vec<&[u8]> = vec![sil, sil, first_clip, sil, cache[&codes[1]].as_slice(), sil];
    let (_raw, aus) = splice_clips(&seq)?;
    let total_frames = aus.len() * SAMPLES_PER_AU_48K as usize;
    let mka = mux_truehd_mka(&aus, 8, SAMPLE_RATE);

    let lead_silence_frames = 2 * sil_frames + ATMOS_CLIP_LEAD_FRAMES;
    let slot_stride_frames = sweep_clip_frames + sil_frames;
    let sweep = SweepInfo {
        samplerate: SAMPLE_RATE as f64,
        start_freq: 10.0,
        end_freq: 22_000.0,
        length: ATMOS_SWEEP_LENGTH as u64,
        silence: (slot_stride_frames - ATMOS_SWEEP_LENGTH as usize) as u64,
    };

    let ref_name = speaker_name_for_code(ref_code);
    let label_name = format!("Custom:{output_label}");
    let gain_for = |code: &str| {
        if code == "LFE" || code.starts_with("SW") { ATMOS_LFE_LEVEL_DBFS } else { ATMOS_MAIN_LEVEL_DBFS }
    };
    let safe_slug: String = output_label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();

    Ok(SweepPlan {
        wav_bytes: mka,
        media_filename: format!("solo_{safe_slug}.mka"),
        content_type: "audio/x-matroska".into(),
        layout: Layout::Surround71,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers: vec![ref_name.clone(), label_name.clone()],
        slot_names: vec![ref_name, label_name],
        stimulus_gains_db: vec![(0, gain_for(ref_code)), (1, gain_for(target_source_code))],
    })
}

/// Build a compact Dolby TrueHD Atmos level-check probe `.mka` containing only
/// Center (if present, else speaker 0 / Front Left) and Subwoofer (if present),
/// without splicing the full layout or a repeat slot.
///
/// Returns `(plan, real_speaker_indices)` mapping each probe slot back to
/// `speaker_codes`.
pub fn build_atmos_level_probe_plan(clip_dir: &Path, speaker_codes: &[String]) -> Result<(SweepPlan, Vec<usize>), String> {
    if speaker_codes.is_empty() {
        return Err("speaker layout is empty".into());
    }
    let main_real_idx = speaker_codes.iter().position(|c| c == "C").unwrap_or(0);
    let sub_real_idx = speaker_codes.iter().position(|c| c == "LFE" || c.starts_with("SW"));
    let mut real_indices = vec![main_real_idx];
    if let Some(si) = sub_real_idx {
        real_indices.push(si);
    }
    let probe_codes: Vec<String> = real_indices.iter().map(|&i| speaker_codes[i].clone()).collect();

    let mut cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut load = |code: &str| -> Result<(), String> {
        if cache.contains_key(code) {
            return Ok(());
        }
        let mapped = if code.starts_with("SW") { "LFE" } else { code };
        for ext in ["mlp", "thd"] {
            let p = clip_dir.join(format!("{mapped}.{ext}"));
            if p.is_file() {
                let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                cache.insert(code.to_string(), bytes);
                return Ok(());
            }
        }
        Err(format!("missing Atmos clip for {code:?} ({mapped}.mlp or {mapped}.thd) in {}", clip_dir.display()))
    };

    load("silence")?;
    for c in &probe_codes {
        load(c)?;
    }

    let sil = cache["silence"].as_slice();
    let sil_frames = parse_access_units(sil)?.len() * SAMPLES_PER_AU_48K as usize;
    let first_clip = cache[&probe_codes[0]].as_slice();
    let sweep_clip_frames = parse_access_units(first_clip)?.len() * SAMPLES_PER_AU_48K as usize;

    let mut seq: Vec<&[u8]> = Vec::new();
    seq.push(sil);
    seq.push(sil);
    for c in &probe_codes {
        seq.push(cache[c].as_slice());
        seq.push(sil);
    }
    let (_raw, aus) = splice_clips(&seq)?;
    let total_frames = aus.len() * SAMPLES_PER_AU_48K as usize;
    let mka = mux_truehd_mka(&aus, 8, SAMPLE_RATE);

    let lead_silence_frames = 2 * sil_frames + ATMOS_CLIP_LEAD_FRAMES;
    let slot_stride_frames = sweep_clip_frames + sil_frames;
    let sweep = SweepInfo {
        samplerate: SAMPLE_RATE as f64,
        start_freq: 10.0,
        end_freq: 22_000.0,
        length: ATMOS_SWEEP_LENGTH as u64,
        silence: (slot_stride_frames - ATMOS_SWEEP_LENGTH as usize) as u64,
    };

    let mut speakers = Vec::with_capacity(probe_codes.len());
    let mut slot_names = Vec::with_capacity(probe_codes.len());
    let mut stimulus_gains_db = Vec::with_capacity(probe_codes.len());
    for (idx, code) in probe_codes.iter().enumerate() {
        let name = speaker_name_for_code(code);
        let gain = if code == "LFE" || code.starts_with("SW") {
            ATMOS_LFE_LEVEL_DBFS
        } else {
            ATMOS_MAIN_LEVEL_DBFS
        };
        speakers.push(name.clone());
        slot_names.push(name);
        stimulus_gains_db.push((idx as i32, gain));
    }

    let plan = SweepPlan {
        wav_bytes: mka,
        media_filename: "level_probe.mka".into(),
        content_type: "audio/x-matroska".into(),
        layout: Layout::Surround71,
        sweep,
        lead_silence_frames,
        total_frames,
        speakers,
        slot_names,
        stimulus_gains_db,
    };
    Ok((plan, real_indices))
}

/// Build a single-channel Dolby TrueHD Atmos level probe `.mka` for `source_code`.
pub fn build_atmos_single_channel_probe_plan(
    clip_dir: &Path,
    source_code: &str,
    label: &str,
) -> Result<SweepPlan, String> {
    let codes = vec![source_code.to_string()];
    let (mut plan, _) = build_atmos_level_probe_plan(clip_dir, &codes)?;
    let safe_slug: String = label.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    plan.media_filename = format!("level_probe_{safe_slug}.mka");
    plan.speakers = vec![label.to_string()];
    plan.slot_names = vec![label.to_string()];
    Ok(plan)
}

/// Wrap spliced TrueHD access units into a valid Matroska (`.mka`) container
/// (`CodecID = A_TRUEHD`, 48 kHz) ready for HTTP streaming to Kodi / CoreELEC.
pub fn mux_truehd_mka(access_units: &[Vec<u8>], channels: u16, sample_rate: u32) -> Vec<u8> {
    // 1. EBML Header (DocType = "matroska", version 4)
    let mut ebml_body = Vec::new();
    push_uint(&mut ebml_body, 0x4286, 1); // EBMLVersion
    push_uint(&mut ebml_body, 0x42F7, 1); // EBMLReadVersion
    push_uint(&mut ebml_body, 0x42F2, 4); // EBMLMaxIDLength
    push_uint(&mut ebml_body, 0x42F3, 8); // EBMLMaxSizeLength
    push_str(&mut ebml_body, 0x4282, "matroska"); // DocType
    push_uint(&mut ebml_body, 0x4287, 4); // DocTypeVersion
    push_uint(&mut ebml_body, 0x4285, 2); // DocTypeReadVersion
    let ebml = wrap_master(0x1A45DFA3, &ebml_body);

    // 2. Segment -> Info (TimestampScale = 1 ms, Duration in ms)
    let duration_ms = (access_units.len() as f64 * SAMPLES_PER_AU_48K as f64) * 1000.0 / sample_rate as f64;
    let mut info_body = Vec::new();
    push_uint(&mut info_body, 0x2AD7B1, 1_000_000); // TimestampScale = 1 ms
    push_f64(&mut info_body, 0x4489, duration_ms); // Duration
    push_str(&mut info_body, 0x4D80, "IMPULSE TrueHD Splicer"); // MuxingApp
    push_str(&mut info_body, 0x5741, "IMPULSE"); // WritingApp
    let info = wrap_master(0x1549A966, &info_body);

    // 3. Segment -> Tracks (Track 1: Audio, A_TRUEHD)
    let mut audio_body = Vec::new();
    push_f64(&mut audio_body, 0xB5, sample_rate as f64); // SamplingFrequency
    push_uint(&mut audio_body, 0x9F, channels as u64); // Channels
    push_uint(&mut audio_body, 0x6264, 24); // BitDepth
    let audio = wrap_master(0xE1, &audio_body);

    let mut track_entry_body = Vec::new();
    push_uint(&mut track_entry_body, 0xD7, 1); // TrackNumber
    push_uint(&mut track_entry_body, 0x73C5, 1); // TrackUID
    push_uint(&mut track_entry_body, 0x83, 2); // TrackType = Audio (2)
    push_str(&mut track_entry_body, 0x86, "A_TRUEHD"); // CodecID
    track_entry_body.extend_from_slice(&audio);
    let track_entry = wrap_master(0xAE, &track_entry_body);
    let tracks = wrap_master(0x1654AE6B, &track_entry);

    // 4. Segment -> Clusters (~1200 AUs = 1.0 s per Cluster)
    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks);

    const AUS_PER_CLUSTER: usize = 1200; // 1.0 s at 48 kHz
    for (cluster_idx, chunk) in access_units.chunks(AUS_PER_CLUSTER).enumerate() {
        let base_au = cluster_idx * AUS_PER_CLUSTER;
        let cluster_ts_ms = ((base_au as u64 * SAMPLES_PER_AU_48K as u64 * 1000) / sample_rate as u64) as u64;
        let mut cbody = Vec::new();
        push_uint(&mut cbody, 0xE7, cluster_ts_ms); // Cluster Timestamp

        for (i, au) in chunk.iter().enumerate() {
            let abs_au = (base_au + i) as u64;
            let abs_ms = (abs_au * SAMPLES_PER_AU_48K as u64 * 1000) / sample_rate as u64;
            let rel_ms = (abs_ms.saturating_sub(cluster_ts_ms)).min(i16::MAX as u64) as i16;
            // SimpleBlock: TrackNumber VINT (0x81 = track 1) + rel_ts (i16 BE) + flags (0x80 = keyframe) + data
            let mut sb = Vec::with_capacity(4 + au.len());
            sb.push(0x81);
            sb.extend_from_slice(&rel_ms.to_be_bytes());
            sb.push(0x80);
            sb.extend_from_slice(au);
            push_raw(&mut cbody, 0xA3, &sb);
        }
        seg_body.extend_from_slice(&wrap_master(0x1F43B675, &cbody));
    }

    let segment = wrap_master(0x18538067, &seg_body);
    let mut out = Vec::with_capacity(ebml.len() + segment.len());
    out.extend_from_slice(&ebml);
    out.extend_from_slice(&segment);
    out
}

fn push_id(out: &mut Vec<u8>, id: u32) {
    if id <= 0xFF {
        out.push(id as u8);
    } else if id <= 0xFFFF {
        out.extend_from_slice(&(id as u16).to_be_bytes());
    } else if id <= 0xFF_FFFF {
        out.push(((id >> 16) & 0xFF) as u8);
        out.push(((id >> 8) & 0xFF) as u8);
        out.push((id & 0xFF) as u8);
    } else {
        out.extend_from_slice(&id.to_be_bytes());
    }
}

fn push_vint_size(out: &mut Vec<u8>, size: u64) {
    if size < (1 << 7) - 1 {
        out.push(0x80 | size as u8);
    } else if size < (1 << 14) - 1 {
        out.extend_from_slice(&(0x4000 | size as u16).to_be_bytes());
    } else if size < (1 << 21) - 1 {
        let v = 0x20_0000 | size as u32;
        out.push(((v >> 16) & 0xFF) as u8);
        out.push(((v >> 8) & 0xFF) as u8);
        out.push((v & 0xFF) as u8);
    } else if size < (1 << 28) - 1 {
        out.extend_from_slice(&(0x1000_0000 | size as u32).to_be_bytes());
    } else {
        // 8-byte VINT
        out.extend_from_slice(&(0x0100_0000_0000_0000u64 | size).to_be_bytes());
    }
}

fn wrap_master(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + body.len());
    push_id(&mut out, id);
    push_vint_size(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn push_raw(out: &mut Vec<u8>, id: u32, payload: &[u8]) {
    push_id(out, id);
    push_vint_size(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

fn push_str(out: &mut Vec<u8>, id: u32, s: &str) {
    push_raw(out, id, s.as_bytes());
}

fn push_uint(out: &mut Vec<u8>, id: u32, val: u64) {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    push_raw(out, id, &bytes[start..]);
}

fn push_f64(out: &mut Vec<u8>, id: u32, val: f64) {
    push_raw(out, id, &val.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_au(is_major: bool, timing: u16, fmt: [u8; 4]) -> Vec<u8> {
        let mut body = vec![0u8; 16]; // 8 words = 16 bytes
        let words = (body.len() / 2) as u16;
        let parity = au_header_parity_nibble(words, timing);
        let w0 = ((parity as u16) << 12) | words;
        body[0..2].copy_from_slice(&w0.to_be_bytes());
        body[2..4].copy_from_slice(&timing.to_be_bytes());
        if is_major {
            body[4..8].copy_from_slice(&TRUEHD_MAJOR_SYNC);
            body[8..12].copy_from_slice(&fmt);
        }
        body
    }

    #[test]
    fn splices_truehd_clips_with_continuous_timing_and_muxes_mka() {
        let fmt = [0x00, 0x00, 0x08, 0x20];
        let mut clip1 = Vec::new();
        clip1.extend_from_slice(&make_synthetic_au(true, 0, fmt));
        clip1.extend_from_slice(&make_synthetic_au(false, 40, fmt));

        let mut clip2 = Vec::new();
        clip2.extend_from_slice(&make_synthetic_au(true, 0, fmt));
        clip2.extend_from_slice(&make_synthetic_au(false, 40, fmt));

        let (raw, aus) = splice_clips(&[&clip1, &clip2]).unwrap();
        assert_eq!(aus.len(), 4);
        let parsed = parse_access_units(&raw).unwrap();
        assert_eq!(parsed.len(), 4);
        assert_eq!(
            parsed.iter().map(|a| a.input_timing).collect::<Vec<_>>(),
            vec![0, 40, 80, 120]
        );
        assert!(parsed[0].is_major_sync && parsed[2].is_major_sync);

        let mka = mux_truehd_mka(&aus, 8, 48_000);
        assert_eq!(&mka[0..4], &[0x1A, 0x45, 0xDF, 0xA3], "EBML magic");
        assert!(mka.windows(8).any(|w| w == b"A_TRUEHD"), "A_TRUEHD codec id present");
    }

    #[test]
    fn rejects_mismatched_truehd_format_headers() {
        let c1 = make_synthetic_au(true, 0, [0x00, 0x00, 0x08, 0x20]);
        let c2 = make_synthetic_au(true, 0, [0x00, 0x00, 0x08, 0xFF]);
        let err = splice_clips(&[&c1, &c2]).unwrap_err();
        assert!(err.contains("differs from first clip"), "{err}");
    }
}
