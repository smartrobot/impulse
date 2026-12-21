//! Bank kinds, curves (modes) and rates.

/// Satellite or subwoofer: decides the filter layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BankKind {
    Satellite,
    Subwoofer,
}

/// The four bands of a filter bank: taps per band and each band's decimation
/// factor relative to the sample rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankLayout {
    pub bands: [usize; 4],
    pub decimation: [u32; 4],
}

impl BankKind {
    /// `SW...` channels are subwoofers, everything else a satellite.
    pub fn from_command_id(command_id: &str) -> BankKind {
        if command_id.starts_with("SW") { BankKind::Subwoofer } else { BankKind::Satellite }
    }

    pub fn layout(self) -> BankLayout {
        let bands = match self {
            BankKind::Satellite => [256, 256, 256, 235],
            BankKind::Subwoofer => [96, 96, 256, 239],
        };
        BankLayout { bands, decimation: [1, 4, 16, 64] }
    }

    /// Taps in a bank (sum of the band lengths).
    pub fn flat_len(self) -> usize {
        self.layout().bands.iter().sum()
    }

    /// Taps sent per filter (the bank, zero-padded).
    pub fn wire_len(self) -> usize {
        match self {
            BankKind::Satellite => 1024,
            BankKind::Subwoofer => 704,
        }
    }
}

/// Target curve: the Audyssey (reference) curve or Flat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Audyssey,
    Flat,
}

/// Sample rates, in transfer order.
pub const RATES: [u32; 3] = [32000, 44100, 48000];
/// Modes, in transfer order.
pub const MODES: [Mode; 2] = [Mode::Audyssey, Mode::Flat];

pub(crate) fn check_rate(rate: u32) -> Result<(), crate::Error> {
    if RATES.contains(&rate) {
        Ok(())
    } else {
        Err(crate::Error::Input(format!("rate {rate} Hz is not one of {RATES:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_sum_to_flat_len() {
        assert_eq!(BankKind::Satellite.flat_len(), 1003);
        assert_eq!(BankKind::Subwoofer.flat_len(), 687);
        assert_eq!(BankKind::from_command_id("SW1"), BankKind::Subwoofer);
        assert_eq!(BankKind::from_command_id("FL"), BankKind::Satellite);
    }
}
