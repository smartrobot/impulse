//! Target / house-curve parsing, log-frequency evaluation, and soft boost/cut limiting.

use crate::error::{DspError, Result};
use crate::grid::interpolate_log_freq;

/// Parse a house-curve text file (`freq_hz  level_db` per line, `#` or `*` comments).
pub fn parse_house_curve(text: &str) -> Result<Vec<(f64, f64)>> {
    let mut points = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('*') || trimmed.starts_with("//") {
            continue;
        }
        let mut parts = trimmed.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|s| !s.is_empty());
        let (Some(f_str), Some(db_str)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let (Ok(hz), Ok(db)) = (f_str.parse::<f64>(), db_str.parse::<f64>())
            && hz > 0.0
            && hz.is_finite()
            && db.is_finite()
        {
            points.push((hz, db));
        }
    }
    if points.is_empty() {
        return Err(DspError::InvalidInput("no valid (freq_hz, db) points found in house curve text".into()));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
    Ok(points)
}

/// Evaluate a target curve defined by `(freq_hz, db)` control points onto `query_freqs`.
pub fn evaluate_target_curve(points: &[(f64, f64)], query_freqs: &[f64]) -> Result<Vec<f64>> {
    if points.is_empty() {
        return Err(DspError::InvalidInput("target curve must contain at least one point".into()));
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    sorted.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
    let freqs: Vec<f64> = sorted.iter().map(|p| p.0).collect();
    let vals: Vec<f64> = sorted.iter().map(|p| p.1).collect();
    interpolate_log_freq(&freqs, &vals, query_freqs)
}

/// Smoothly limit `values_db` to `[min_db, max_db]` using a smooth Gaussian-eased knee in octaves
/// so hard clip corners do not introduce ringing when synthesized into an EQ filter.
pub fn soft_limit_db(
    freqs_hz: &[f64],
    values_db: &[f64],
    min_db: f64,
    max_db: f64,
    width_octaves: f64,
) -> Result<Vec<f64>> {
    if freqs_hz.len() != values_db.len() {
        return Err(DspError::InvalidInput("freqs_hz and values_db must have equal length".into()));
    }
    if min_db > max_db {
        return Err(DspError::InvalidInput("min_db must be <= max_db".into()));
    }
    if values_db.is_empty() {
        return Ok(Vec::new());
    }
    // Hard clip first, then ease excursions smoothly over width_octaves without exceeding bounds.
    let clipped: Vec<f64> = values_db.iter().map(|&v| v.clamp(min_db, max_db)).collect();
    if !(width_octaves > 0.0 && width_octaves.is_finite())
        || values_db.iter().all(|&v| v >= min_db && v <= max_db)
    {
        return Ok(clipped);
    }

    let log_f: Vec<f64> = freqs_hz.iter().map(|&f| f.max(1e-6).log2()).collect();
    let sigma = (width_octaves * 0.25).max(1e-4);
    let reach = 3.0 * sigma;
    let n = values_db.len();
    let mut out = vec![0.0_f64; n];

    for i in 0..n {
        // Compute smoothed version of the clipped curve, then clamp strictly within [min_db, max_db]
        // and blend only near where clipping occurred.
        let excess = (values_db[i] - clipped[i]).abs();
        let center = log_f[i];
        let mut num = 0.0;
        let mut den = 0.0;
        let mut near_clip = excess > 0.0;
        let mut j = i;
        loop {
            let dx = center - log_f[j];
            if dx > reach {
                break;
            }
            if (values_db[j] - clipped[j]).abs() > 0.0 {
                near_clip = true;
            }
            let w = (-0.5 * (dx / sigma).powi(2)).exp();
            num += w * clipped[j];
            den += w;
            if j == 0 {
                break;
            }
            j -= 1;
        }
        for j in (i + 1)..n {
            let dx = log_f[j] - center;
            if dx > reach {
                break;
            }
            if (values_db[j] - clipped[j]).abs() > 0.0 {
                near_clip = true;
            }
            let w = (-0.5 * (dx / sigma).powi(2)).exp();
            num += w * clipped[j];
            den += w;
        }
        out[i] = if near_clip && den > 0.0 {
            (num / den).clamp(min_db, max_db)
        } else {
            clipped[i]
        };
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::log_frequency_grid;

    #[test]
    fn parse_and_evaluate_house_curve() {
        let text = "# Harman-like tilt\n20 6.0\n100 3.0\n20000 0.0\n";
        let pts = parse_house_curve(text).unwrap();
        assert_eq!(pts.len(), 3);
        let res = evaluate_target_curve(&pts, &[20.0, 20000.0]).unwrap();
        assert!((res[0] - 6.0).abs() < 1e-12);
        assert!((res[1] - 0.0).abs() < 1e-12);
    }

    #[test]
    fn soft_limit_respects_bounds() {
        let freqs = log_frequency_grid(20.0, 20000.0, 24.0).unwrap();
        let vals: Vec<f64> = freqs.iter().map(|&f| if (f - 100.0).abs() < 20.0 { 15.0 } else { 0.0 }).collect();
        let limited = soft_limit_db(&freqs, &vals, -12.0, 6.0, 0.5).unwrap();
        assert!(limited.iter().all(|&v| (-12.0..=6.0).contains(&v)));
    }
}
