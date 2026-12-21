//! Interpolation through knots.


use interp::{InterpMode, interp_slice};
use kurbo::{ParamCurve, Point, QuadBez};

/// Piecewise linear through `(xk, yk)`; constant beyond the first and last knot.
pub fn linear(xq: &[f32], xk: &[f32], yk: &[f32]) -> Vec<f32> {
    assert_eq!(xk.len(), yk.len(), "knot length mismatch");
    match xk.len() {
        0 => vec![1.0; xq.len()],
        1 => vec![yk[0]; xq.len()],
        _ => interp_slice(xk, yk, xq, &InterpMode::FirstLast),
    }
}

/// [`linear`] in `f64`.
pub fn linear_f64(xq: &[f64], xk: &[f64], yk: &[f64]) -> Vec<f64> {
    assert!(xk.len() >= 2 && xk.len() == yk.len(), "interp needs matching knots");
    interp_slice(xk, yk, xq, &InterpMode::FirstLast)
}

/// Smooth curve through the knots with zero slope at every knot: each segment
/// is two quadratic Bezier halves meeting at the segment's midpoint
/// (control points level with the neighbouring knot). Constant beyond the
/// first and last knot. No knots gives 1.0.
pub fn eased(xq: &[f32], xk: &[f32], yk: &[f32]) -> Vec<f32> {
    assert_eq!(xk.len(), yk.len(), "knot length mismatch");
    match xk.len() {
        0 => return vec![1.0; xq.len()],
        1 => return vec![yk[0]; xq.len()],
        _ => {}
    }
    assert!(xk.windows(2).all(|w| w[0] <= w[1]), "knots must be non-decreasing");
    let last = xk.len() - 1;
    xq.iter()
        .map(|&x| {
            assert!(!x.is_nan(), "NaN query");
            if x < xk[0] {
                return yk[0];
            }
            if x >= xk[last] {
                return yk[last];
            }
            let j = xk.partition_point(|&k| k <= x) - 1;
            let (x0, x1, y0, y1) = (xk[j] as f64, xk[j + 1] as f64, yk[j] as f64, yk[j + 1] as f64);
            let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let (a, b, level) = if (x as f64) < xm { ((x0, y0), (xm, ym), y0) } else { ((xm, ym), (x1, y1), y1) };
            let curve = QuadBez::new(Point::new(a.0, a.1), Point::new((a.0 + b.0) / 2.0, level), Point::new(b.0, b.1));
            curve.eval((x as f64 - a.0) / (b.0 - a.0)).y as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const XK: [f32; 3] = [1.0, 2.0, 4.0];
    const YK: [f32; 3] = [0.0, 3.0, -2.0];

    #[test]
    fn linear_hits_knots_midpoints_and_clamps() {
        assert_eq!(linear(&[0.0, 1.0, 1.5, 3.0, 9.0], &XK, &YK), vec![0.0, 0.0, 1.5, 0.5, -2.0]);
    }

    #[test]
    fn eased_passes_knots_and_midpoints_with_level_ends() {
        let y = eased(&[0.5, 1.0, 1.5, 2.0, 3.0, 5.0], &XK, &YK);
        assert_eq!(y, vec![0.0, 0.0, 1.5, 3.0, 0.5, -2.0]);
        // Zero slope at a knot: tiny steps away barely move the value.
        let near = eased(&[1.0001, 1.9999], &XK, &YK);
        assert!(near[0].abs() < 1e-6 && (near[1] - 3.0).abs() < 1e-6);
    }

    #[test]
    fn no_knots_is_one() {
        assert_eq!(eased(&[5.0], &[], &[]), vec![1.0]);
    }
}
