//! [`WireFilter`]: a bank scaled and padded to what `SET_COEFDT` sends.

pub use crate::kind::{BankKind, Mode};
use crate::bank::Bank;
use crate::kind::check_rate;
use crate::Error;

/// The gain applied to every tap before sending: `10^-0.45`.
pub fn wire_scale() -> f64 {
    10f64.powf(-0.45)
}

/// One tap as sent: `value * 10^-0.45`, rounded to six decimals (halves away
/// from zero); zero is always `+0.0`.
pub fn scale_tap(value: f32) -> Result<f32, Error> {
    if !value.is_finite() {
        return Err(Error::Input(format!("tap {value} is not finite")));
    }
    let micro = (value as f64 * wire_scale() * 1e6).round();
    Ok(if micro == 0.0 { 0.0 } else { (micro / 1e6) as f32 })
}

/// The taps sent for one channel, rate and mode: [`BankKind::wire_len`] values.
#[derive(Clone, Debug, PartialEq)]
pub struct WireFilter {
    command_id: String,
    kind: BankKind,
    rate: u32,
    mode: Mode,
    taps: Vec<f32>,
}

impl WireFilter {
    pub fn command_id(&self) -> &str {
        &self.command_id
    }

    pub fn kind(&self) -> BankKind {
        self.kind
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn taps(&self) -> &[f32] {
        &self.taps
    }
}

impl WireFilter {
    /// Scale and round the bank's taps, then zero-pad to the wire length.
    pub fn from_bank(b: &Bank, command_id: &str, mode: Mode) -> Result<WireFilter, Error> {
        let mut taps = b.to_flat().into_iter().map(scale_tap).collect::<Result<Vec<_>, _>>()?;
        taps.resize(b.kind().wire_len(), 0.0);
        Ok(WireFilter { command_id: command_id.into(), kind: b.kind(), rate: b.rate(), mode, taps })
    }

    /// Taps already in wire form ([`BankKind::wire_len`] finite values).
    pub fn from_taps(command_id: &str, kind: BankKind, rate: u32, mode: Mode, taps: Vec<f32>) -> Result<WireFilter, Error> {
        check_rate(rate)?;
        if BankKind::from_command_id(command_id) != kind {
            return Err(Error::Input(format!("{command_id} is not a {kind:?} channel")));
        }
        if taps.len() != kind.wire_len() || taps.iter().any(|t| !t.is_finite()) {
            return Err(Error::Input(format!("{command_id}: needs {} finite wire taps, got {}", kind.wire_len(), taps.len())));
        }
        Ok(WireFilter { command_id: command_id.into(), kind, rate, mode, taps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::Bank;

    #[test]
    fn one_scales_to_0_354813() {
        let w = WireFilter::from_bank(&Bank::identity(BankKind::Satellite, 48000), "FL", Mode::Audyssey).unwrap();
        assert_eq!(w.taps[0], 0.354813);
    }

    #[test]
    fn padding_to_1024_and_704() {
        for (kind, id, n) in [(BankKind::Satellite, "FL", 1024), (BankKind::Subwoofer, "SW1", 704)] {
            let w = WireFilter::from_bank(&Bank::identity(kind, 48000), id, Mode::Flat).unwrap();
            assert_eq!(w.taps.len(), n);
            assert!(w.taps[kind.flat_len()..].iter().all(|&v| v == 0.0));
        }
    }

    #[test]
    fn negative_tiny_rounds_to_positive_zero() {
        assert_eq!(scale_tap(-1e-7).unwrap().to_bits(), 0);
    }

    #[test]
    fn from_taps_rejects_wrong_length() {
        let e = WireFilter::from_taps("SW1", BankKind::Subwoofer, 48000, Mode::Flat, vec![0.0; 1024]).unwrap_err().to_string();
        assert!(e.contains("704"), "{e}");
    }

    #[test]
    fn from_taps_rejects_kind_that_does_not_match_channel() {
        let e = WireFilter::from_taps("SW1", BankKind::Satellite, 48000, Mode::Flat, vec![0.0; 1024]).unwrap_err().to_string();
        assert!(e.contains("SW1"), "{e}");
    }
}
