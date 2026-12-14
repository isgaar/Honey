//! Exact replacements for `round`, `floor` and `ceil` on the glyph hot path.
//!
//! The x86-64 baseline target has no SSE4.1 `roundss`/`roundsd`, so `f32::round`, `floor` and
//! `ceil` compile to libm calls that cost ~10% of a glyph load + render. These versions use the
//! inline truncating conversion and return exactly the same values as the std functions for the
//! finite, in-range inputs a glyph produces (|x| < 2^52 for f64, |x| < 2^24 for f32).

/// `x.round() as i64` (half away from zero) for |x| < 2^52; NaN maps to 0 like the cast.
#[inline(always)]
pub fn round_f64_i64(x: f64) -> i64 {
    let t = x as i64;
    let f = x - t as f64;
    if f >= 0.5 {
        t + 1
    } else if f <= -0.5 {
        t - 1
    } else {
        t
    }
}

/// `x.round() as i64` (half away from zero) for f32 input.
#[inline(always)]
pub fn round_f32_i64(x: f32) -> i64 {
    round_f64_i64(x as f64)
}

/// `x.floor()` for 0 <= x < 2^24.
#[inline(always)]
pub fn floor_nonneg(x: f32) -> f32 {
    (x as u32) as f32
}

/// `x.ceil()` for 0 <= x < 2^24.
#[inline(always)]
pub fn ceil_nonneg(x: f32) -> f32 {
    let f = (x as u32) as f32;
    if f < x {
        f + 1.0
    } else {
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_std_rounding() {
        let mut x = -5000.0f64;
        while x < 5000.0 {
            assert_eq!(round_f64_i64(x), x.round() as i64, "{x}");
            x += 0.0625 * 0.999;
        }
        for &x in &[0.5f64, -0.5, 1.5, -1.5, 2.5, -2.5, 0.49999999999999994, -0.49999999999999994, 1e15 + 0.5] {
            assert_eq!(round_f64_i64(x), x.round() as i64, "{x}");
        }
        for &x in &[0.5f32, -0.5, 2.5, 0.49999997, -0.49999997, 8388607.5, 1e7] {
            assert_eq!(round_f32_i64(x), x.round() as i64, "{x}");
        }
        assert_eq!(round_f64_i64(f64::NAN), 0);
    }

    #[test]
    fn matches_std_floor_ceil() {
        let mut x = 0.0f32;
        while x < 3000.0 {
            assert_eq!(floor_nonneg(x), x.floor(), "{x}");
            assert_eq!(ceil_nonneg(x), x.ceil(), "{x}");
            x += 0.013;
        }
        for &x in &[0.0f32, 1.0, 0.99999994, 1.0000001, 16777215.0] {
            assert_eq!(floor_nonneg(x), x.floor(), "{x}");
            assert_eq!(ceil_nonneg(x), x.ceil(), "{x}");
        }
    }
}
