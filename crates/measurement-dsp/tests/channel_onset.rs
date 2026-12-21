//! Per-speaker arrival is the onset (first arrival), not the envelope peak:
//! a reflection louder than the direct sound must not move it.

use avrcal_measurement_dsp::{Speaker, SweepInfo, TimingConfig, channel_timing, deconvolve, exponential_sweep};

const RATE: u32 = 48000;

#[test]
fn a_reflection_louder_than_the_direct_sound_does_not_move_the_arrival() {
    let s = SweepInfo { samplerate: 48000.0, start_freq: 20.0, end_freq: 20000.0, length: 48000, silence: 4800 };
    let x = exponential_sweep(&s, RATE).unwrap();
    let stride = (s.length + s.silence) as usize;
    let latency = (0.6 * RATE as f64) as usize;
    let reflection = (0.004 * RATE as f64) as usize; // 4 ms later, twice as loud
    let mut y = vec![0.0f64; latency + 3 * stride + RATE as usize];
    for k in 0..3 {
        let start = latency + k * stride;
        let room: &[(usize, f64)] = if k == 1 { &[(0, 0.5), (reflection, 1.0)] } else { &[(0, 1.0)] };
        for &(d, g) in room {
            for (i, v) in x.iter().enumerate() {
                y[start + d + i] += 0.2 * g * v;
            }
        }
    }
    let dec = deconvolve(&y, RATE, &s).unwrap();
    let speakers = [Speaker { name: "Front Left".into() }, Speaker { name: "Center".into() }];
    let t = channel_timing(&dec, 0.0, &s, &speakers, &TimingConfig::default()).unwrap();
    for band in &t.bands {
        let c = &band.channels[1];
        assert!(c.relative_onset_delay_ms.abs() < 0.3, "{:?}: centre onset {} ms (peak {} ms)", band.band_hz, c.relative_onset_delay_ms, c.relative_peak_delay_ms);
        let rep = &band.channels[2];
        assert!(rep.relative_onset_delay_ms.abs() < 0.05, "{:?}: repeat onset {}", band.band_hz, rep.relative_onset_delay_ms);
    }
    let hf = &t.bands[0].channels[1];
    assert!(hf.relative_peak_delay_ms > 3.0, "the peak follows the louder reflection: {}", hf.relative_peak_delay_ms);
}
