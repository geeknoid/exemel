//! `f64` math for the `XPath` and XSLT evaluators.
//!
//! Call these as `Float::floor(x)`, not `x.floor()`. Without `std`, a method call resolves to
//! std's inherent `f64` method whenever any crate in the build links std, so the library would use
//! std or `libm` depending on its dependency graph. The path form always uses `libm` in a `no_std`
//! library build, including tests without the `std` feature.

#[cfg(not(feature = "std"))]
pub(crate) use FloatMath as Float;
#[cfg(feature = "std")]
pub(crate) use core::primitive::f64 as Float;

#[cfg(not(feature = "std"))]
macro_rules! unary_math {
    ($($name:ident => $function:path),+ $(,)?) => {
        #[cfg_attr(
            all(not(feature = "xslt"), not(test)),
            expect(dead_code, reason = "smaller feature slices use only some math methods")
        )]
        pub(crate) trait FloatMath {
            $(fn $name(self) -> f64;)+
            fn powf(self, exponent: f64) -> f64;
            fn powi(self, exponent: i32) -> f64;
            fn atan2(self, other: f64) -> f64;
            fn fract(self) -> f64;
        }

        impl FloatMath for f64 {
            $(
                #[inline]
                fn $name(self) -> f64 {
                    $function(self)
                }
            )+

            #[inline]
            fn powf(self, exponent: f64) -> f64 {
                libm::pow(self, exponent)
            }

            #[inline]
            fn powi(self, exponent: i32) -> f64 {
                libm::pow(self, f64::from(exponent))
            }

            #[inline]
            fn atan2(self, other: f64) -> f64 {
                libm::atan2(self, other)
            }

            #[inline]
            fn fract(self) -> f64 {
                self - libm::trunc(self)
            }
        }
    };
}

#[cfg(not(feature = "std"))]
unary_math! {
    trunc => libm::trunc,
    floor => libm::floor,
    ceil => libm::ceil,
    round => libm::round,
    sqrt => libm::sqrt,
    ln => libm::log,
    exp => libm::exp,
    sin => libm::sin,
    cos => libm::cos,
    tan => libm::tan,
    asin => libm::asin,
    acos => libm::acos,
    atan => libm::atan,
    log10 => libm::log10,
}

#[cfg(all(test, not(feature = "std")))]
mod tests {
    use super::FloatMath;
    use core::f64::consts;

    #[test]
    fn alloc_math_keeps_signs_domains_and_negative_exponents() {
        assert_eq!(FloatMath::trunc(-1.75), -1.0);
        assert_eq!(FloatMath::floor(-1.25), -2.0);
        assert_eq!(FloatMath::ceil(-1.25), -1.0);
        assert_eq!(FloatMath::round(-1.5), -2.0);
        assert_eq!(FloatMath::sqrt(9.0), 3.0);
        assert_eq!(FloatMath::ln(1.0), 0.0);
        assert_eq!(FloatMath::exp(0.0), 1.0);
        assert_eq!(FloatMath::sin(0.0), 0.0);
        assert_eq!(FloatMath::cos(0.0), 1.0);
        assert_eq!(FloatMath::tan(0.0), 0.0);
        assert_eq!(FloatMath::asin(0.0), 0.0);
        assert_eq!(FloatMath::acos(1.0), 0.0);
        assert_eq!(FloatMath::atan(0.0), 0.0);
        assert_eq!(FloatMath::log10(100.0), 2.0);
        assert_eq!(FloatMath::powf(9.0, 0.5), 3.0);
        assert_eq!(FloatMath::powi(2.0, -3), 0.125);
        assert_eq!(FloatMath::atan2(0.0, -1.0), consts::PI);
        assert_eq!(FloatMath::fract(-1.25), -0.25);
        assert!(FloatMath::sqrt(-1.0).is_nan());
        assert_eq!(FloatMath::ln(0.0), f64::NEG_INFINITY);
        assert!(FloatMath::sin(-0.0).is_sign_negative());
    }
}
