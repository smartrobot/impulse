//! Setting the sweep level from a measured sweep: from the peak the mic saw
//! in each speaker's slot at a safe volume, choose the master volume and any
//! per-speaker stimulus gain (a hot subwoofer's test signal turned down) that
//! put the loudest slot at the target, in one move (slot peaks follow the
//! volume dB for dB). The next sweep at that setting confirms it. Nothing is
//! assumed about how loud a speaker is: it is measured on the real sweep.

use serde::Serialize;

/// Aim for the loudest slot's peak here (dBFS): ~80–84 dB SPL on a UMIK-1 (clean SNR without ear fatigue).
pub const TARGET_PEAK_DBFS: f64 = -34.0;
/// Close enough to the target to measure.
pub const TOLERANCE_DB: f64 = 3.0;
/// Never let a slot peak above this (dBFS): headroom below clipping.
pub const CEILING_DBFS: f64 = -20.0;
/// Largest step down per run.
pub const MAX_STEP_DOWN_DB: f64 = 12.0;
/// A speaker this much above the median slot is turned down at the source.
pub const HOT_SPEAKER_DB: f64 = 6.0;
/// The receiver's stimulus gain range (AVR-X3800H).
pub const MIN_STIMULUS_GAIN_DB: f64 = -12.0;
/// Fast probe guard: peaks at or above this may be compressed/clipped, so step down and re-probe.
pub const PROBE_CLIP_GUARD_DBFS: f64 = -10.0;
/// Fast probe floor: peaks at or below this are too close to room noise to extrapolate linearly.
pub const PROBE_NOISE_FLOOR_DBFS: f64 = -52.0;
/// Dead-mic / digital-silence threshold: any peak at or below this means the
/// selected capture device is disconnected, muted, or a silent virtual cable.
/// Never raise receiver volume when the mic hears digital silence.
pub const PROBE_DEAD_MIC_DBFS: f64 = -90.0;

/// Returns an actionable error message when a probe capture recorded digital
/// silence (`<= PROBE_DEAD_MIC_DBFS`) so callers abort immediately instead of
/// stepping receiver volume louder.
pub fn dead_mic_error(peak_dbfs: f64, device_name: &str) -> Option<String> {
    if peak_dbfs <= PROBE_DEAD_MIC_DBFS {
        Some(format!(
            "No microphone signal detected on \"{device_name}\" (peak {peak_dbfs:.1} dBFS). Check that your measurement microphone is plugged in, selected, and unmuted."
        ))
    } else {
        None
    }
}

/// The next run's settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LevelPlan {
    /// Master volume for the next run (dB).
    pub level_db: f64,
    /// Per-speaker stimulus gains for the next run, `(speaker index, dB)`.
    pub stimulus_gains: Vec<(i32, f64)>,
    /// The levels are right: measure at `level_db` / `stimulus_gains`.
    pub done: bool,
    /// What the plan does and why.
    pub reason: String,
}

pub(crate) fn half_db(x: f64) -> f64 {
    (x * 2.0).round() / 2.0
}

/// Safe hardware gain bounds (dB) written to a MiniDSP spare preset during level matching.
pub const MINIDSP_LEVEL_MIN_GAIN_DB: f64 = -24.0;
pub const MINIDSP_LEVEL_MAX_GAIN_DB: f64 = 12.0;

/// Compute the MiniDSP output gain (dB, 0.5 dB steps) needed to bring a soloed
/// output from `predicted_peak_dbfs` (at the target AVR master volume) to
/// [`TARGET_PEAK_DBFS`]. When `can_write_hardware` is `true` (dedicated spare
/// preset), allows both cut and modest boost (`-24..+6 dB`); when `false`
/// (active preset untouched), computes a safe digital cut only (`-24..0 dB`,
/// or `0 dB` if `allow_digital_trim` is false).
pub fn compute_solo_output_gain_db(
    predicted_peak_dbfs: f64,
    can_write_hardware: bool,
    allow_digital_trim: bool,
) -> f64 {
    let delta = TARGET_PEAK_DBFS - predicted_peak_dbfs;
    if can_write_hardware {
        let g = half_db(delta).clamp(MINIDSP_LEVEL_MIN_GAIN_DB, MINIDSP_LEVEL_MAX_GAIN_DB);
        if g.abs() < 0.5 { 0.0 } else { g }
    } else if allow_digital_trim {
        let g = half_db(delta.min(0.0)).clamp(MINIDSP_LEVEL_MIN_GAIN_DB, 0.0);
        if g.abs() < 0.5 { 0.0 } else { g }
    } else {
        0.0
    }
}

/// Plan the next run from this run's slot peaks (`slot_peaks[i]` for speaker
/// `i`; a trailing repeat slot is ignored), its master volume and stimulus
/// gains. `max_level_db` is the loudest master volume allowed.
pub fn plan_level(level_db: f64, gains: &[(i32, f64)], slot_peaks: &[f64], speakers: usize, max_level_db: f64) -> LevelPlan {
    plan_level_with_options(level_db, gains, slot_peaks, speakers, max_level_db, true)
}

/// Same as [`plan_level`], with control over whether per-speaker stimulus gain
/// trim is allowed (`true` for Dirac / LPCM WAV, `false` for pre-encoded TrueHD
/// Atmos streams whose individual clip gains are fixed).
pub fn plan_level_with_options(
    level_db: f64,
    gains: &[(i32, f64)],
    slot_peaks: &[f64],
    speakers: usize,
    max_level_db: f64,
    allow_stimulus_gains: bool,
) -> LevelPlan {
    let peaks = &slot_peaks[..speakers.min(slot_peaks.len())];
    let gain_of = |i: usize| gains.iter().find(|(k, _)| *k == i as i32).map_or(0.0, |g| g.1);
    let mut sorted = peaks.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    // Balance: turn hot speakers down at the source (within the receiver's range).
    let mut new_gains: Vec<(i32, f64)> = if allow_stimulus_gains { gains.to_vec() } else { Vec::new() };
    let mut predicted = peaks.to_vec();
    let mut turned_down = Vec::new();
    if allow_stimulus_gains {
        for (i, &p) in peaks.iter().enumerate() {
            if p > median + HOT_SPEAKER_DB {
                let g = gain_of(i);
                let wanted = half_db(g - (p - (median + HOT_SPEAKER_DB / 2.0))).clamp(MIN_STIMULUS_GAIN_DB, 0.0);
                if wanted < g {
                    new_gains.retain(|(k, _)| *k != i as i32);
                    new_gains.push((i as i32, wanted));
                    predicted[i] = p + (wanted - g);
                    turned_down.push(format!("speaker {i} test signal {g} -> {wanted} dB"));
                }
            }
        }
    }
    new_gains.sort_by_key(|(k, _)| *k);
    let loudest = predicted.iter().cloned().fold(f64::MIN, f64::max);
    let step = half_db((TARGET_PEAK_DBFS - loudest).max(-MAX_STEP_DOWN_DB));
    let next = (level_db + step).clamp(-80.0, max_level_db);
    let in_range = (TARGET_PEAK_DBFS - loudest).abs() <= TOLERANCE_DB && loudest <= CEILING_DBFS;
    let done = in_range && turned_down.is_empty();
    let reason = if done {
        format!("loudest slot {loudest:.1} dBFS: within {TOLERANCE_DB} dB of {TARGET_PEAK_DBFS} dBFS, measure at {level_db} dB")
    } else if !turned_down.is_empty() {
        format!("{}; loudest slot then about {loudest:.1} dBFS, next run at {next} dB", turned_down.join(", "))
    } else if next >= max_level_db && step > 0.0 && level_db >= max_level_db {
        format!("loudest slot {loudest:.1} dBFS at the {max_level_db} dB limit: raise the mic gain or accept the level")
    } else {
        format!("loudest slot {loudest:.1} dBFS, {step:+} dB to {next} dB")
    };
    let done = done || (step > 0.0 && level_db >= max_level_db);
    LevelPlan { level_db: if done { level_db } else { next }, stimulus_gains: new_gains, done, reason }
}

/// Plan the measurement volume and optional subwoofer digital trim in a single
/// pass from a fast 1- or 2-channel probe (`[Center or FL]` and optional `[SW1]`).
///
/// Unlike [`plan_level_with_options`], this marks `done = true` immediately
/// whenever the measured peaks lie in the clean linear operating range
/// (`PROBE_NOISE_FLOOR_DBFS < peak < PROBE_CLIP_GUARD_DBFS`), applying the
/// computed AVR master volume and any subwoofer trim directly without forcing
/// redundant confirmation sweeps. It only asks for a quick re-probe when the
/// probe was near clipping (`>= -10 dBFS`) or buried in room noise (`<= -52 dBFS`).
pub fn plan_probe_level(
    level_db: f64,
    gains: &[(i32, f64)],
    probe_peaks: &[f64],
    probe_real_indices: &[usize],
    sub_probe_slot: Option<usize>,
    max_level_db: f64,
    allow_stimulus_gains: bool,
) -> LevelPlan {
    let mut new_gains: Vec<(i32, f64)> = if allow_stimulus_gains { gains.to_vec() } else { Vec::new() };
    let gain_of = |real_idx: i32| gains.iter().find(|(k, _)| *k == real_idx).map_or(0.0, |g| g.1);

    let main_peak = probe_peaks.first().copied().unwrap_or(-96.0);
    let sub_peak = sub_probe_slot.and_then(|idx| probe_peaks.get(idx).copied());
    let loudest_raw = sub_peak.map_or(main_peak, |s| main_peak.max(s));

    // Near clipping / preamp compression: back off safely and verify with one quick re-probe.
    if loudest_raw >= PROBE_CLIP_GUARD_DBFS {
        let step = half_db((TARGET_PEAK_DBFS - loudest_raw).max(-MAX_STEP_DOWN_DB));
        let next = (level_db + step).clamp(-80.0, max_level_db);
        return LevelPlan {
            level_db: next,
            stimulus_gains: new_gains,
            done: false,
            reason: format!("probe peak {loudest_raw:.1} dBFS near clipping; stepping {step:+} dB to {next} dB to verify"),
        };
    }

    // Buried in room noise: boost +12 dB and verify once so we extrapolate from real signal, not noise floor.
    if loudest_raw <= PROBE_NOISE_FLOOR_DBFS {
        if level_db >= max_level_db {
            return LevelPlan {
                level_db,
                stimulus_gains: new_gains,
                done: true,
                reason: format!("probe peak {loudest_raw:.1} dBFS at the {max_level_db} dB limit: raise mic gain or measure at {level_db} dB"),
            };
        }
        let next = (level_db + 12.0).clamp(-80.0, max_level_db);
        return LevelPlan {
            level_db: next,
            stimulus_gains: new_gains,
            done: false,
            reason: format!("probe peak {loudest_raw:.1} dBFS near noise floor; stepping up to {next} dB"),
        };
    }

    // Clean linear probe reading: attenuate hot sub (if supported) and compute exact target MV in one step.
    let mut sub_note: Option<String> = None;
    let pred_sub = match (sub_probe_slot, sub_peak) {
        (Some(slot), Some(sp)) => {
            if allow_stimulus_gains && sp > main_peak + HOT_SPEAKER_DB {
                if let Some(&real_idx) = probe_real_indices.get(slot) {
                    let k = real_idx as i32;
                    let cur_g = gain_of(k);
                    let wanted = half_db(cur_g - (sp - (main_peak + HOT_SPEAKER_DB / 2.0))).clamp(MIN_STIMULUS_GAIN_DB, 0.0);
                    if wanted < cur_g {
                        new_gains.retain(|(idx, _)| *idx != k);
                        new_gains.push((k, wanted));
                        sub_note = Some(format!("subwoofer trim {cur_g} -> {wanted} dB"));
                        Some(sp + (wanted - cur_g))
                    } else {
                        Some(sp)
                    }
                } else {
                    Some(sp)
                }
            } else {
                Some(sp)
            }
        }
        _ => None,
    };
    new_gains.sort_by_key(|(k, _)| *k);

    let loudest_pred = pred_sub.map_or(main_peak, |s| main_peak.max(s));
    let step = half_db((TARGET_PEAK_DBFS - loudest_pred).max(-MAX_STEP_DOWN_DB));
    let target_mv = (level_db + step).clamp(-80.0, max_level_db);

    let reason = match sub_note {
        Some(note) => format!("ready: {note}, measuring at {target_mv} dB (est. peak {loudest_pred:.1} -> ~{TARGET_PEAK_DBFS:.0} dBFS)"),
        None => format!("ready: probe {loudest_pred:.1} dBFS, measuring at {target_mv} dB"),
    };

    LevelPlan {
        level_db: target_mv,
        stimulus_gains: new_gains,
        done: true,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_measured_sweep_moves_straight_to_the_target() {
        // Loudest slot -50.4 dBFS at -45 dB: 16.4 dB short of -34, so -28.5 dB.
        let p = plan_level(-45.0, &[], &[-53.0, -53.6, -52.5, -54.0, -50.4, -55.2, -52.4], 6, -10.0);
        assert!(!p.done, "the setting is confirmed by the next sweep");
        assert_eq!(p.level_db, -28.5, "{}", p.reason);
        // The confirming sweep lands on the target: done.
        let p = plan_level(-28.5, &[], &[-36.6, -37.2, -36.1, -37.6, -34.0, -38.8, -36.0], 6, -10.0);
        assert!(p.done, "{}", p.reason);
    }

    #[test]
    fn near_the_target_is_done() {
        let p = plan_level(-25.0, &[(5, -12.0)], &[-35.0, -36.5, -34.2, -37.0, -37.4, -36.0, -35.1], 6, -10.0);
        assert!(p.done, "{}", p.reason);
        assert_eq!(p.level_db, -25.0);
        assert_eq!(p.stimulus_gains, [(5, -12.0)]);
    }

    #[test]
    fn a_hot_subwoofer_is_turned_down_at_the_source() {
        // The sub 25 dB above the mains (as measured with pink noise).
        let p = plan_level(-40.0, &[], &[-55.0, -55.0, -55.0, -55.0, -55.0, -30.0, -55.0], 6, -10.0);
        assert_eq!(p.stimulus_gains, [(5, -12.0)], "{}", p.reason);
        assert!(!p.done);
        // Loudest after -12 dB is about -42: up 8 dB to -34 dBFS target -> -32.0 dB.
        assert_eq!(p.level_db, -32.0, "{}", p.reason);
    }

    #[test]
    fn a_slot_above_the_ceiling_steps_down() {
        let p = plan_level(-15.0, &[], &[-25.0, -24.0, -17.7, -26.0, -26.0, -24.0, -25.0], 6, -10.0);
        assert!(!p.done);
        assert!(p.level_db < -15.0, "{}", p.reason);
    }

    #[test]
    fn never_louder_than_the_limit() {
        let p = plan_level(-12.0, &[], &[-60.0; 7], 6, -10.0);
        assert!(p.level_db <= -10.0);
        let p = plan_level(-10.0, &[], &[-60.0; 7], 6, -10.0);
        assert!(p.done && p.level_db == -10.0, "at the limit it stops: {}", p.reason);
    }

    #[test]
    fn fixed_bitstream_mode_adjusts_master_volume_without_stimulus_trims() {
        // Atmos clips have fixed per-channel digital levels: even with a hot sub,
        // plan_level_with_options(..., false) moves MV to place the loudest slot at target.
        let p = plan_level_with_options(-45.0, &[], &[-55.0, -55.0, -55.0, -55.0, -55.0, -38.0, -55.0], 6, -10.0, false);
        assert!(p.stimulus_gains.is_empty(), "must not emit per-speaker trims for Atmos");
        assert!(!p.done);
        assert_eq!(p.level_db, -41.0, "loudest -38 dBFS -> +4 dB to -41 dB: {}", p.reason);
        let p2 = plan_level_with_options(-41.0, &[], &[-51.0, -51.0, -51.0, -51.0, -51.0, -34.0, -51.0], 6, -10.0, false);
        assert!(p2.done && p2.stimulus_gains.is_empty(), "{}", p2.reason);
    }

    #[test]
    fn fast_probe_settles_in_one_pass_and_trims_hot_sub_by_real_index() {
        // 5.1 layout: probe [Center (real idx 1), SW1 (real idx 5)] at -35 dB.
        // Center peaks at -41 dBFS, Sub peaks at -33 dBFS (+8 dB hot).
        let p = plan_probe_level(-35.0, &[], &[-41.0, -33.0], &[1, 5], Some(1), -10.0, true);
        assert!(p.done, "should settle in one pass: {}", p.reason);
        // Sub trimmed -5.0 dB on real speaker index 5 (SW1) -> predicted sub peak -38 dBFS -> MV +4 dB to -31 dB.
        assert_eq!(p.stimulus_gains, vec![(5, -5.0)], "{}", p.reason);
        assert_eq!(p.level_db, -31.0, "{}", p.reason);
    }

    #[test]
    fn fast_probe_without_sub_uses_single_reference_channel_in_one_pass() {
        // Stereo 2.0: probe [FL (real idx 0)] at -35 dB, peak -42.5 dBFS -> +8.5 dB -> -26.5 dB, done=true.
        let p = plan_probe_level(-35.0, &[], &[-42.5], &[0], None, -10.0, true);
        assert!(p.done, "{}", p.reason);
        assert_eq!(p.level_db, -26.5, "{}", p.reason);
        assert!(p.stimulus_gains.is_empty());
    }

    #[test]
    fn fast_probe_reprobes_if_clipped_or_in_noise_floor() {
        let hot = plan_probe_level(-35.0, &[], &[-28.0, -7.0], &[1, 5], Some(1), -10.0, true);
        assert!(!hot.done, "near clipping must step down and re-probe: {}", hot.reason);
        assert_eq!(hot.level_db, -47.0, "{}", hot.reason);

        let quiet = plan_probe_level(-35.0, &[], &[-56.0, -55.0], &[1, 5], Some(1), -10.0, true);
        assert!(!quiet.done, "noise floor must step up and re-probe: {}", quiet.reason);
        assert_eq!(quiet.level_db, -23.0, "{}", quiet.reason);
    }

    #[test]
    fn solo_output_gain_levels_hot_and_quiet_subs_within_safe_bounds() {
        assert_eq!(compute_solo_output_gain_db(-28.0, true, true), -6.0);
        assert_eq!(compute_solo_output_gain_db(-38.0, true, true), 4.0);
        assert_eq!(compute_solo_output_gain_db(-48.0, true, true), 12.0);
        assert_eq!(compute_solo_output_gain_db(-34.2, true, true), 0.0);
        assert_eq!(compute_solo_output_gain_db(-28.0, false, true), -6.0);
        assert_eq!(compute_solo_output_gain_db(-40.0, false, true), 0.0);
        assert_eq!(compute_solo_output_gain_db(-28.0, false, false), 0.0);
    }

    #[test]
    fn dead_mic_guard_catches_digital_silence_and_allows_real_room_noise() {
        assert!(dead_mic_error(-240.0, "CABLE Output").is_some());
        assert!(dead_mic_error(-95.0, "UMIK-1").is_some());
        assert!(dead_mic_error(-68.0, "UMIK-1").is_none());
    }
}
