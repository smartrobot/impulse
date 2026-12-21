//! Levinson-Durbin recursion: autocorrelation → minimum-phase prediction filter.

use super::dot;

/// The Levinson-Durbin recursion. With `r` the autocorrelation, `f = flip(r[..n])` and
/// `a` the reflection-coefficient buffer, iteration `i = 0..n-1`:
///
/// ```text
/// dot  = i == 0 ? 0 : dot(f[n-1-i .. n-1], a[..i])
/// g    = f[n-2-i] - dot
/// fail if err <= |g|
/// k    = g / err
/// a[i] = k
/// err  = err - k * g
/// fail if err <= 0
/// a[j] = a_old[j] - k * a_old[i-1-j]   for j < i, all from the old values
/// ```
///
/// The result is `[1, -a[0], ..., -a[n-2]]`. On failure the partially built
/// output, which is still `[1, 0, ..., 0]`, is returned with `false`.
/// `err` starts at `r[0]`. A shorter `r` is zero-padded to `n`.
pub fn levinson_durbin(
    autocorr: &[f32],
    num_taps: usize,
) -> (Vec<f32>, bool) {
    if num_taps == 0 {
        return (vec![1.0], true);
    }
    let mut output = vec![0.0f32; num_taps];
    output[0] = 1.0;
    let mut padded;
    let autocorr = if autocorr.len() < num_taps {
        padded = autocorr.to_vec();
        padded.resize(num_taps, 0.0);
        &padded[..]
    } else {
        autocorr
    };
    let flipped: Vec<f32> = autocorr[..num_taps].iter().rev().copied().collect();
    let mut coeffs = vec![0.0f32; num_taps];
    let mut previous = vec![0.0f32; num_taps];
    let mut error_power = autocorr[0];
    let iterations = num_taps - 1;
    for i in 0..iterations {
        let idx = iterations - i;
        let dot = if i == 0 {
            0.0
        } else {
            let window = &flipped[idx..idx + i];
            dot(window, &coeffs[..i])
        };
        let g = flipped[idx - 1] - dot;
        if error_power <= g.abs() {
            return (output, false);
        }
        let k = g / error_power;
        coeffs[i] = k;
        error_power = (-k).mul_add(g, error_power);
        if error_power <= 0.0 {
            return (output, false);
        }
        if i > 0 {
            // flip(a[..i]) * (-k) + a[..i] is evaluated into a new array before
            // assigning it, so every term reads the old values.
            previous[..i].copy_from_slice(&coeffs[..i]);
            for j in 0..i {
                coeffs[j] = (previous[i - 1 - j]).mul_add(-k, previous[j]);
            }
        }
    }
    for (out, &a) in output[1..].iter_mut().zip(&coeffs[..iterations]) {
        *out = -a;
    }
    (output, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_autocorrelation_gives_impulse() {
        let (a, ok) = levinson_durbin(&[1.0, 0.0, 0.0, 0.0], 4);
        assert!(ok);
        assert_eq!(a, vec![1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn first_order_process_is_recovered() {
        // AR(1) with coefficient 0.5: r[k] = 0.5^k.
        let r: Vec<f32> = (0..6).map(|k| 0.5f32.powi(k)).collect();
        let (a, ok) = levinson_durbin(&r, 3);
        assert!(ok);
        assert!((a[1] + 0.5).abs() < 1e-6 && a[2].abs() < 1e-6, "{a:?}");
    }
}
