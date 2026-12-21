//! [`Bank`]: a filter in the receiver's four-band layout.

pub mod model;

pub use crate::kind::BankKind;
use crate::kind::check_rate;
use crate::Error;

/// A filter in the four-band layout of [`BankKind::layout`].
#[derive(Clone, Debug, PartialEq)]
pub struct Bank {
    kind: BankKind,
    rate: u32,
    bands: [Vec<f32>; 4],
}

impl Bank {
    /// Band lengths must match the layout; taps must be finite.
    pub fn new(kind: BankKind, rate: u32, bands: [Vec<f32>; 4]) -> Result<Bank, Error> {
        check_rate(rate)?;
        let want = kind.layout().bands;
        let got = bands.each_ref().map(Vec::len);
        if got != want {
            return Err(Error::Input(format!("{kind:?} bank needs band lengths {want:?}, got {got:?}")));
        }
        if bands.iter().flatten().any(|t| !t.is_finite()) {
            return Err(Error::Input("bank taps must be finite".into()));
        }
        Ok(Bank { kind, rate, bands })
    }

    /// From the bands laid end to end ([`BankKind::flat_len`] taps).
    pub fn from_flat(kind: BankKind, rate: u32, taps: &[f32]) -> Result<Bank, Error> {
        if taps.len() != kind.flat_len() {
            return Err(Error::Input(format!("{kind:?} bank needs {} taps, got {}", kind.flat_len(), taps.len())));
        }
        let mut rest = taps;
        let bands = kind.layout().bands.map(|n| {
            let (head, tail) = rest.split_at(n);
            rest = tail;
            head.to_vec()
        });
        Bank::new(kind, rate, bands)
    }

    /// Pass-through: 1.0 at the first tap of band 0.
    pub fn identity(kind: BankKind, rate: u32) -> Bank {
        let mut bands = kind.layout().bands.map(|n| vec![0.0; n]);
        bands[0][0] = 1.0;
        Bank { kind, rate, bands }
    }

    /// The bands laid end to end.
    pub fn to_flat(&self) -> Vec<f32> {
        self.bands.concat()
    }

    pub fn kind(&self) -> BankKind {
        self.kind
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn bands(&self) -> &[Vec<f32>; 4] {
        &self.bands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bands(kind: BankKind) -> [Vec<f32>; 4] {
        kind.layout().bands.map(|n| (0..n).map(|i| i as f32).collect())
    }

    #[test]
    fn lengths_follow_layout() {
        let mut b = bands(BankKind::Satellite);
        b[3].pop();
        let e = Bank::new(BankKind::Satellite, 48000, b).unwrap_err().to_string();
        assert!(e.contains("235"), "{e}");
    }

    #[test]
    fn flat_round_trip() {
        let b = Bank::new(BankKind::Subwoofer, 44100, bands(BankKind::Subwoofer)).unwrap();
        assert_eq!(Bank::from_flat(BankKind::Subwoofer, 44100, &b.to_flat()).unwrap(), b);
        assert!(Bank::from_flat(BankKind::Satellite, 48000, &[0.0; 1002]).is_err());
    }

    #[test]
    fn identity_is_one_tap() {
        let b = Bank::identity(BankKind::Satellite, 32000);
        assert_eq!(b.bands()[0][0], 1.0);
        assert_eq!(b.to_flat().iter().filter(|&&v| v != 0.0).count(), 1);
    }
}
