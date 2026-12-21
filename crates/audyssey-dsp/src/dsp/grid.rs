//! Frequency grids.

/// `num` evenly spaced values from 0 to `stop` inclusive.
pub fn linspace_from_zero_f64(stop: f64, num: usize) -> Vec<f64> {
    match num {
        0 => Vec::new(),
        1 => vec![0.0],
        _ => {
            let step = stop / (num - 1) as f64;
            let mut grid: Vec<f64> = (0..num).map(|i| i as f64 * step + 0.0).collect();
            grid[num - 1] = stop;
            grid
        }
    }
}

/// [`linspace_from_zero_f64`] as `f32`.
pub fn linspace_from_zero(stop: f64, num: usize) -> Vec<f32> {
    linspace_from_zero_f64(stop, num)
        .iter()
        .map(|&v| v as f32)
        .collect()
}
