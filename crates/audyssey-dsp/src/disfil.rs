//! `SET_DISFIL` display data: the correction curve the receiver shows, from a
//! channel's full-rate impulse response (or a 48 kHz [`Bank`] with caller-supplied
//! decimation filters).

use crate::bank::Bank;
use crate::bank::model::impulse_response;
pub use crate::kind::Mode;

/// One channel's display curve for one mode: 61 + 9 whole dB values.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayFilter {
    pub command_id: String,
    pub mode: Mode,
    pub fil: Vec<i32>,
    pub disp: Vec<i32>,
}

/// The 61 display frequencies: 20 Hz to 20 kHz, log-spaced.
pub fn display_frequencies() -> [f64; 61] {
    std::array::from_fn(|k| 20.0 * 1000f64.powf(k as f64 / 60.0))
}

/// Magnitude in dB of a full-rate impulse response at the display frequencies;
/// frequencies at or above Nyquist read as -120 dB.
pub fn display_curve_from_ir(ir: &[f32], rate: u32) -> [f32; 61] {
    let rate = rate as f64;
    display_frequencies().map(|hz| {
        let m = if hz >= rate / 2.0 {
            1e-6
        } else {
            let w = 2.0 * std::f64::consts::PI * hz / rate;
            let (re, im) = ir.iter().enumerate().fold((0.0f64, 0.0f64), |(re, im), (n, &t)| {
                (re + t as f64 * (w * n as f64).cos(), im - t as f64 * (w * n as f64).sin())
            });
            re.hypot(im)
        };
        if m == 0.0 { 0.0 } else { (20.0 * m.log10()) as f32 }
    })
}

/// Magnitude in dB of a bank's response at the display frequencies, using
/// caller-supplied decimation filters for bands 0..2.
pub fn display_curve(bank: &Bank, decimation_filters: [&[f32]; 3]) -> [f32; 61] {
    let ir = impulse_response(bank, decimation_filters);
    display_curve_from_ir(&ir, bank.rate())
}

/// One FilData value: dB truncated toward zero.
pub fn fil_value(db: f32) -> i32 {
    db.trunc() as i32
}

/// DispData: the mean dB over fixed index ranges of the 61-point curve
/// (7-13, 13-19, ... 49-55 of 7 points each, then 56-60 of 5), rounded half up.
pub fn bands(db: &[f32; 61]) -> Vec<i32> {
    const RANGES: [(usize, usize); 9] = [(7, 13), (13, 19), (19, 25), (25, 31), (31, 37), (37, 43), (43, 49), (49, 55), (56, 60)];
    RANGES
        .iter()
        .map(|&(lo, hi)| {
            let sum: f32 = db[lo..=hi].iter().sum();
            (sum / (hi - lo + 1) as f32 + 0.5).floor() as i32
        })
        .collect()
}

/// The display data for one channel and mode, from its full-rate impulse response.
pub fn display_filter_from_ir(ir: &[f32], rate: u32, command_id: &str, mode: Mode) -> DisplayFilter {
    let curve = display_curve_from_ir(ir, rate);
    DisplayFilter { command_id: command_id.into(), mode, fil: curve.iter().map(|&d| fil_value(d)).collect(), disp: bands(&curve) }
}

/// The display data for one channel and mode, from a [`Bank`] and caller-supplied
/// decimation filters.
pub fn display_filter(bank: &Bank, decimation_filters: [&[f32]; 3], command_id: &str, mode: Mode) -> DisplayFilter {
    let curve = display_curve(bank, decimation_filters);
    DisplayFilter { command_id: command_id.into(), mode, fil: curve.iter().map(|&d| fil_value(d)).collect(), disp: bands(&curve) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::Bank;
    use crate::kind::BankKind;

    #[test]
    fn identity_ir_displays_flat() {
        let d = display_filter_from_ir(&[1.0], 48000, "FL", Mode::Audyssey);
        assert_eq!((d.fil.len(), d.disp.len()), (61, 9));
        assert!(d.fil.iter().chain(&d.disp).all(|&v| v == 0));
    }

    #[test]
    fn identity_bank_displays_flat() {
        let unit = [1.0f32];
        let d = display_filter(&Bank::identity(BankKind::Satellite, 48000), [&unit, &unit, &unit], "FL", Mode::Audyssey);
        assert_eq!((d.fil.len(), d.disp.len()), (61, 9));
        assert!(d.fil.iter().chain(&d.disp).all(|&v| v == 0));
    }

    #[test]
    fn gain_shows_in_db() {
        let d = display_filter_from_ir(&[2.0], 48000, "FL", Mode::Flat); // +6.02 dB
        assert!(d.fil.iter().all(|&v| v == 6), "{:?}", d.fil);
        assert!(d.disp.iter().all(|&v| v == 6), "{:?}", d.disp);
    }

    #[test]
    fn bands_average_fixed_index_ranges_rounding_half_up() {
        let mut db = [0.0f32; 61];
        db[7..=13].copy_from_slice(&[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5]); // 6.5 / 7 = 0.93 -> 1
        db[56..=60].copy_from_slice(&[-2.5; 5]); // -2.5 -> -2 (half up)
        let d = bands(&db);
        assert_eq!(d[0], 1);
        assert_eq!(d[1], 0); // 0.5 / 7 at index 13 only
        assert_eq!(d[8], -2);
    }

    #[test]
    fn fil_truncates_toward_zero() {
        assert_eq!(fil_value(-2.9), -2);
        assert_eq!(fil_value(2.9), 2);
    }
}
