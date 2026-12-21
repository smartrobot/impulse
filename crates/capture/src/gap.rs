//! Lost-input detection from callback capture times, for backends without a
//! device frame counter.
//!
//! Each block's capture time minus the previous one, times the rate, is the
//! number of frames that should have arrived in between; anything beyond the
//! previous block's length was lost. Clock drift between the timestamp clock
//! and the audio clock is negligible over one block, and timestamp jitter is
//! tolerated up to half a block (at least 2 ms).

pub(crate) struct GapCheck {
    rate: f64,
    last: Option<(f64, usize)>,
}

impl GapCheck {
    pub(crate) fn new(rate: u32) -> Self {
        Self { rate: rate as f64, last: None }
    }

    /// Record a block captured at `t` seconds with `frames` frames. Returns
    /// the number of frames missing before it, if any were lost.
    pub(crate) fn push(&mut self, t: f64, frames: usize) -> Option<f64> {
        let missing = self.last.and_then(|(t0, n0)| {
            let missing = (t - t0) * self.rate - n0 as f64;
            let tolerance = (n0 as f64 * 0.5).max(self.rate * 0.002);
            (missing > tolerance).then_some(missing)
        });
        self.last = Some((t, frames));
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::GapCheck;

    #[test]
    fn steady_blocks_have_no_gap() {
        let mut g = GapCheck::new(48000);
        for i in 0..1000 {
            assert_eq!(g.push(i as f64 * 0.01, 480), None, "block {i}");
        }
    }

    #[test]
    fn jitter_below_half_a_block_is_tolerated() {
        let mut g = GapCheck::new(48000);
        for i in 0..1000 {
            let jitter = if i % 2 == 0 { 0.002 } else { -0.002 };
            assert_eq!(g.push(i as f64 * 0.01 + jitter, 480), None, "block {i}");
        }
    }

    #[test]
    fn a_lost_block_is_found_and_counted() {
        let mut g = GapCheck::new(48000);
        g.push(0.00, 480);
        g.push(0.01, 480);
        let missing = g.push(0.03, 480).expect("one 480-frame block lost");
        assert!((missing - 480.0).abs() < 1e-6, "{missing}");
        assert_eq!(g.push(0.04, 480), None, "back to steady");
    }

    #[test]
    fn varying_block_sizes_are_followed() {
        let mut g = GapCheck::new(48000);
        let mut t = 0.0;
        for n in [256usize, 512, 128, 1024, 333].iter().cycle().take(200) {
            assert_eq!(g.push(t, *n), None);
            t += *n as f64 / 48000.0;
        }
    }
}
