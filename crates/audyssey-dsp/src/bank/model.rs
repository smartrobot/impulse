//! The bank's signal flow: rebuild the full-rate impulse response of a [`Bank`]
//! using caller-supplied decimation filters for bands 0..2.

use super::Bank;
use crate::dsp::convolve;

/// The full-rate impulse response a bank produces for the given three
/// decimation filters (bands 0, 1, 2). Starting from the slowest band, each
/// step convolves with every 4th tap of that band's decimation filter,
/// upsamples by 4 (gain 4), convolves with the decimation filter and adds the
/// next faster band's taps at the start.
///
/// # Panics
/// If any decimation filter is empty.
pub fn impulse_response(bank: &Bank, decimation_filters: [&[f32]; 3]) -> Vec<f32> {
    let bands = bank.bands();
    let mut acc = bands[3].clone();
    for b in (0..3).rev() {
        let h = decimation_filters[b];
        assert!(!h.is_empty(), "decimation filter for band {b} must not be empty");
        let h4: Vec<f32> = h.iter().step_by(4).copied().collect();
        let low = convolve(&acc, &h4);
        let mut up = vec![0.0f32; 4 * low.len() - 3];
        for (i, v) in low.iter().enumerate() {
            up[4 * i] = v * 4.0;
        }
        let mut out = convolve(&up, h);
        for (o, v) in out.iter_mut().zip(&bands[b]) {
            *o += v;
        }
        acc = out;
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::BankKind;

    #[test]
    fn identity_bank_is_an_impulse() {
        let unit = [1.0f32];
        let ir = impulse_response(&Bank::identity(BankKind::Satellite, 48000), [&unit, &unit, &unit]);
        assert_eq!(ir[0], 1.0);
        assert!(ir[1..].iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn band0_taps_appear_directly_at_full_rate() {
        let mut bands = BankKind::Satellite.layout().bands.map(|n| vec![0.0; n]);
        bands[0][0] = 0.5;
        bands[0][3] = -0.25;
        let bank = Bank::new(BankKind::Satellite, 48000, bands).unwrap();
        let unit = [1.0f32];
        let ir = impulse_response(&bank, [&unit, &unit, &unit]);
        assert!((ir[0] - 0.5).abs() < 1e-6);
        assert!((ir[3] + 0.25).abs() < 1e-6);
    }
}
