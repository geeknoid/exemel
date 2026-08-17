//! XSLT type `RoundTo`.

use crate::float_math::Float;

pub(super) trait RoundTo {
    fn round_to(self, frac: usize) -> Self;
}
impl RoundTo for f64 {
    fn round_to(self, frac: usize) -> Self {
        round_to(self, frac)
    }
}

fn round_to(value: f64, frac: usize) -> f64 {
    #[expect(
        clippy::float_cmp,
        reason = "Exact integer check: finite IEEE-754 integer values satisfy trunc(x) == x"
    )]
    if
    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "For +/-inf, Float::trunc(value) == value is already true and returns value directly. For NaN, falling through produces scaled = NaN, so !scaled.is_finite() returns the exact same NaN without allocation or charging.")]
    !value.is_finite() || Float::trunc(value) == value {
        return value;
    }
    let scale = Float::powi(
        // #[gamma::skip(literal.float_negate, tag = "equivalent", reason = "Nonnegative integer powers of -10 have the same IEEE magnitude as powers of 10 and differ only by a possible sign. The ties-away-from-zero Float::round operation is odd, so this sign cancels between multiplication and division, including signed zero. Either nonfinite scale/scaled path returns the unchanged input in both cases. Both std powi and the no-std integer-valued libm pow path have the same exponent and bounded operation count; no allocation or metered work differs.")]
        10.0,
        i32::try_from(frac).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The changed i32::MAX is used only when frac does not fit i32. Both the original and decremented exponent are far above 309, so powi(10, exponent) is positive infinity and the shared !scale.is_finite guard returns the unchanged input value.")]
            i32::MAX,
        ),
    );
    let scaled = value * scale;
    if
    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "powi(10, nonnegative exponent) is positive finite or positive infinity, never zero/NaN. Infinite scale makes value*scale infinite or NaN even for zero, so the unchanged !scaled.is_finite operand already returns the original input. Removing the scale check changes only one constant-cost float classification, without allocation or charging.")]
    !scale.is_finite() || !scaled.is_finite() {
        // Large integral values need no fractional rounding. For precisions
        // beyond the floating-point scale, the fixed formatter rounds directly.
        value
    } else {
        Float::round(scaled) / scale
    }
}

#[cfg(test)]
mod tests {
    use super::RoundTo;

    #[test]
    fn round_to_returns_input_when_scale_or_scaled_overflows() {
        assert_eq!(2.5_f64.round_to(308), 2.5);
        assert_eq!(0.5_f64.round_to(309), 0.5);
    }
}
