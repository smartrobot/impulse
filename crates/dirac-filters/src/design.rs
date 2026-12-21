//! The receiver's multirate cell format and validated designs.
//!
//! Each matrix cell (input, output) carries one multirate FIR (MRFIR) per
//! base rate. The X3800H advertises:
//!
//! | base rate | diagonal variant | cross variant | layer rates |
//! |---|---|---|---|
//! | 32 000 | 0 | 1 | fs, fs/4, fs/16, fs/64 |
//! | 44 100 | 2 | 3 | |
//! | 48 000 | 4 | 5 | |
//!
//! Diagonal cells: 4 layers x 256 taps, per-layer `max_bulk_delay`.
//! Cross cells: taps only in the lowest-rate layer (`[0, 0, 0, 256]`), zero
//! bulk delay. Limits are always taken from `GetFilterInfo` at run time;
//! the table above is only the default mapping of rate to variant.

use avrcal_dirac::proto::{Fir, FilterCell, Mrfir, MrfirInfo, MrfirLayer, filter_cell};
use serde::Serialize;
use std::collections::BTreeMap;
use thiserror::Error;

/// Base rates the receiver processes, in transfer order.
pub const RATES: [u32; 3] = [32000, 44100, 48000];
/// Cumulative rate divisor of each layer.
pub const DIVISORS: [u32; 4] = [1, 4, 16, 64];

/// Symmetric 39-tap Kaiser-windowed sinc quarter-band resampling FIR
/// (`fc = 0.115 * fs`, `beta = 6.5`, exact unit DC sum, linear phase peak at tap 19,
/// `-77.8 dB` stopband rejection at `>= fs/4`). Uploaded to the receiver via
/// `SetFilterCommon` for the 4-layer factor-4 multirate engine.
pub const RESAMPLER_39: [f64; 39] = [
    1.44686312541561659e-04, 1.70993814880029239e-04, -2.21855441628554740e-04, -1.17170628832301087e-03,
    -2.20920289245623040e-03, -2.17286513341440751e-03, 1.56460849151477516e-04, 4.82197420965391980e-03,
    9.66310019418206191e-03, 1.06008171495271634e-02, 3.79887026644256743e-03, -1.10282141584250454e-02,
    -2.81475798917476747e-02, -3.63656672556816468e-02, -2.34260644676203833e-02, 1.73158996370227393e-02,
    8.14412421535223308e-02, 1.52782584075796618e-01, 2.08817812520751517e-01, 2.30057428691649885e-01,
    2.08817812520751517e-01, 1.52782584075796618e-01, 8.14412421535223308e-02, 1.73158996370227393e-02,
    -2.34260644676203833e-02, -3.63656672556816468e-02, -2.81475798917476747e-02, -1.10282141584250454e-02,
    3.79887026644256743e-03, 1.06008171495271634e-02, 9.66310019418206191e-03, 4.82197420965391980e-03,
    1.56460849151477516e-04, -2.17286513341440751e-03, -2.20920289245623040e-03, -1.17170628832301087e-03,
    -2.21855441628554740e-04, 1.70993814880029239e-04, 1.44686312541561659e-04,
];

#[derive(Debug, Error, PartialEq)]
pub enum DesignError {
    #[error("cell ({input},{output}) at {rate} Hz: {reason}")]
    Invalid { input: i32, output: i32, rate: u32, reason: String },
    #[error("{0}")]
    Shape(String),
}

/// Diagonal (input == output) or cross-channel cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CellKind {
    Diagonal,
    Cross,
}

impl CellKind {
    pub fn of(input: i32, output: i32) -> Self {
        if input == output { CellKind::Diagonal } else { CellKind::Cross }
    }

    /// Default variant for a base rate (see module table).
    pub fn variant(self, rate: u32) -> Option<i32> {
        let base = match rate {
            32000 => 0,
            44100 => 2,
            48000 => 4,
            _ => return None,
        };
        Some(if self == CellKind::Cross { base + 1 } else { base })
    }
}

/// One layer: FIR taps at the layer rate and a bulk delay in layer-rate samples.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ts_rs::TS)]
pub struct LayerDesign {
    pub taps: Vec<f32>,
    pub bulk_delay: u32,
}

/// The four layers of one cell at one base rate.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ts_rs::TS)]
pub struct CellDesign {
    pub layers: [LayerDesign; 4],
}

impl CellDesign {
    /// A single tap of `gain` (linear) at the start of the base-rate layer:
    /// a flat, zero-delay gain on a diagonal cell.
    pub fn gain(gain: f32) -> Self {
        let mut d = CellDesign::default();
        d.layers[0].taps = vec![gain];
        d
    }

    /// Check against the receiver's limits for this variant and build the
    /// cell message, zero-padding each layer to its advertised tap count.
    pub fn to_cell(&self, input: i32, output: i32, rate: u32, info: &MrfirInfo) -> Result<FilterCell, DesignError> {
        let bad = |reason: String| DesignError::Invalid { input, output, rate, reason };
        if info.layers.len() != 4 {
            return Err(bad(format!("receiver reports {} layers, expected 4", info.layers.len())));
        }
        let mut layers = Vec::with_capacity(4);
        for (i, (l, lim)) in self.layers.iter().zip(&info.layers).enumerate() {
            let max_taps = lim.num_fir_taps.max(0) as usize;
            if l.taps.len() > max_taps {
                return Err(bad(format!("layer {i} has {} taps, receiver allows {max_taps}", l.taps.len())));
            }
            if l.bulk_delay as i64 > lim.max_bulk_delay as i64 {
                return Err(bad(format!("layer {i} bulk delay {} exceeds {}", l.bulk_delay, lim.max_bulk_delay)));
            }
            if l.taps.iter().any(|t| !t.is_finite()) {
                return Err(bad(format!("layer {i} has non-finite taps")));
            }
            let mut taps = l.taps.clone();
            taps.resize(max_taps, 0.0);
            layers.push(MrfirLayer { fir: Some(Fir { info: None, fir_taps: taps }), bulk_delay: l.bulk_delay as i32 });
        }
        Ok(FilterCell {
            input_idx: input,
            output_idx: output,
            cell_delay: 0,
            filter: Some(filter_cell::Filter::Mrfir(Mrfir { info: Some(info.clone()), layers })),
        })
    }
}

/// Per-input gain and delay (`SetInputGainDelay`). No effect expected on the AVR-X3800H (its adapter is a stub).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct InputGainDelay {
    pub gain_db: f32,
    pub delay_ms: f32,
}

/// A complete slot: every cell at every base rate, plus input gain/delay.
/// Cells left out are sent as all-zero (the receiver expects every cell).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotDesign {
    pub inputs: usize,
    pub outputs: usize,
    /// (input, output, rate) -> design.
    pub cells: BTreeMap<(i32, i32, u32), CellDesign>,
    pub input_gain_delay: Vec<InputGainDelay>,
}

impl SlotDesign {
    pub fn empty(inputs: usize, outputs: usize) -> Self {
        Self { inputs, outputs, cells: BTreeMap::new(), input_gain_delay: vec![InputGainDelay::default(); inputs] }
    }

    /// Diagonal flat gain (linear) at every rate, cross terms zero.
    /// `identity(n, 1.0)` passes audio unchanged apart from latency.
    pub fn identity(n: usize, gain: f32) -> Self {
        let mut s = Self::empty(n, n);
        for ch in 0..n as i32 {
            for rate in RATES {
                s.cells.insert((ch, ch, rate), CellDesign::gain(gain));
            }
        }
        s
    }

    pub fn cell(&self, input: i32, output: i32, rate: u32) -> CellDesign {
        self.cells.get(&(input, output, rate)).cloned().unwrap_or_default()
    }

    pub fn check_shape(&self) -> Result<(), DesignError> {
        if self.input_gain_delay.len() != self.inputs {
            return Err(DesignError::Shape(format!(
                "{} input gain/delay entries for {} inputs",
                self.input_gain_delay.len(),
                self.inputs
            )));
        }
        for &(i, o, r) in self.cells.keys() {
            if i < 0 || o < 0 || i as usize >= self.inputs || o as usize >= self.outputs || !RATES.contains(&r) {
                return Err(DesignError::Shape(format!("cell ({i},{o}) at {r} Hz is outside the slot")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avrcal_dirac::proto::MrfirLayerInfo;

    fn info(taps: [i32; 4], delays: [i32; 4]) -> MrfirInfo {
        MrfirInfo {
            variant: 4,
            samplerate: 48000.0,
            layers: (0..4)
                .map(|i| MrfirLayerInfo { num_fir_taps: taps[i], max_bulk_delay: delays[i], resample_info_variant: if i == 0 { -1 } else { 0 } })
                .collect(),
        }
    }

    #[test]
    fn resampler_table_is_symmetric_unit_gain_linear_phase() {
        let s: f64 = RESAMPLER_39.iter().sum();
        assert!((s - 1.0).abs() < 1e-12, "{s}");
        let peak = (0..39).max_by(|&a, &b| RESAMPLER_39[a].total_cmp(&RESAMPLER_39[b])).unwrap();
        assert_eq!(peak, 19);
        for i in 0..19 {
            assert!((RESAMPLER_39[i] - RESAMPLER_39[38 - i]).abs() < 1e-15);
        }
    }

    #[test]
    fn variants_follow_the_receiver_table() {
        assert_eq!(CellKind::Diagonal.variant(44100), Some(2));
        assert_eq!(CellKind::Cross.variant(48000), Some(5));
        assert_eq!(CellKind::of(1, 1), CellKind::Diagonal);
    }

    #[test]
    fn cells_are_padded_and_validated() {
        let diag = info([256; 4], [1104, 204, 102, 0]);
        let cell = CellDesign::gain(0.5).to_cell(0, 0, 48000, &diag).unwrap();
        let Some(filter_cell::Filter::Mrfir(m)) = cell.filter else { panic!() };
        assert_eq!(m.layers.iter().map(|l| l.fir.as_ref().unwrap().fir_taps.len()).collect::<Vec<_>>(), vec![256; 4]);
        assert_eq!(m.layers[0].fir.as_ref().unwrap().fir_taps[0], 0.5);

        // Cross cells: taps only in the lowest layer, no bulk delay.
        let cross = info([0, 0, 0, 256], [0; 4]);
        assert!(CellDesign::gain(0.1).to_cell(0, 1, 48000, &cross).is_err(), "layer-0 tap on a cross cell");
        let mut low = CellDesign::default();
        low.layers[3].taps = vec![0.001];
        assert!(low.to_cell(0, 1, 48000, &cross).is_ok());
        low.layers[3].bulk_delay = 1;
        assert!(low.to_cell(0, 1, 48000, &cross).is_err());
        let mut nan = CellDesign::gain(f32::NAN);
        nan.layers[0].bulk_delay = 0;
        assert!(nan.to_cell(0, 0, 48000, &diag).is_err());
    }

    #[test]
    fn slot_shape() {
        let s = SlotDesign::identity(6, 1.0);
        s.check_shape().unwrap();
        assert_eq!(s.cells.len(), 18);
        let mut bad = s.clone();
        bad.cells.insert((6, 0, 48000), CellDesign::default());
        assert!(bad.check_shape().is_err());
    }
}
