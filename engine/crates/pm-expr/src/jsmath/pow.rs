//! `Math.pow` and `**` as V8 15.2 computes them: the ECMAScript special cases
//! of `v8::internal::math::pow` (`src/numbers/ieee754.cc`), then, because V8's
//! `--use-std-math-pow` defaults to true on every platform but AIX, the C
//! library's `pow` of the platform it runs on.
//!
//! On macOS that is the platform's `pow` here too (`f64::powf`), the same
//! libsystem_m `pow` Electron's V8 calls: bit-identical to the shipping
//! editor. Other systems' are off in other places, so they take
//! [`correctly_rounded_pow`]. wasm32 has no platform `pow`. With the `js-pow`
//! feature it imports the embedding JavaScript's `Math.pow` (`pm_expr.pow`),
//! which in the editor's renderer is V8's, so the result is again identical.
//! Without it, it falls back to [`correctly_rounded_pow`], which agrees with
//! macOS's `pow` on 99.91% of measured inputs (Apple's `pow` is off by one
//! unit in the last place on the rest). See `docs/engine/expressions.md`.

/// `Number::exponentiate` / `Math.pow` in V8 15.2.
pub(crate) fn js_pow(mut x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return f64::NAN;
    }
    if y.is_infinite() && (x == 1.0 || x == -1.0) {
        return f64::NAN;
    }
    if x.is_nan() {
        x = f64::NAN;
    }
    if y == 2.0 {
        return x * x;
    } else if y == 0.5 {
        if x.is_infinite() {
            return f64::INFINITY;
        }
        return (x + 0.0).sqrt();
    }
    platform_pow(x, y)
}

#[cfg(target_os = "macos")]
fn platform_pow(x: f64, y: f64) -> f64 {
    x.powf(y)
}

#[cfg(all(target_family = "wasm", feature = "js-pow"))]
#[allow(unsafe_code)]
mod host {
    // The embedding JavaScript's `Math.pow`, imported as `pm_expr.pow`.
    #[link(wasm_import_module = "pm_expr")]
    unsafe extern "C" {
        pub(super) safe fn pow(x: f64, y: f64) -> f64;
    }
}

#[cfg(all(target_family = "wasm", feature = "js-pow"))]
fn platform_pow(x: f64, y: f64) -> f64 {
    host::pow(x, y)
}

#[cfg(not(any(target_os = "macos", all(target_family = "wasm", feature = "js-pow"))))]
fn platform_pow(x: f64, y: f64) -> f64 {
    correctly_rounded_pow(x, y)
}

/// `pow` with every C99 Annex F special case handled here and the finite
/// positive-base case from `pxfm::f_pow`, which is correctly rounded for
/// normal results. pxfm 0.1.30 itself mishandles `pow(NaN, 0)`, negative
/// zero and infinite bases with non-integer exponents, and results below
/// 2^-1022 (`pow(10, -323.4)` gives 5e-309, not 5e-324): [`positive_pow`].
#[cfg_attr(
    any(target_os = "macos", all(target_family = "wasm", feature = "js-pow")),
    allow(dead_code)
)]
pub(crate) fn correctly_rounded_pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if y.is_infinite() {
        let ax = x.abs();
        if ax == 1.0 {
            return 1.0;
        }
        return if (ax < 1.0) == (y < 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    let y_integer = y.trunc() == y;
    let y_odd = y_integer && y.abs() < 9_007_199_254_740_992.0 && y % 2.0 != 0.0;
    if x == 0.0 {
        let negative = x.is_sign_negative() && y_odd;
        return match (y < 0.0, negative) {
            (true, true) => f64::NEG_INFINITY,
            (true, false) => f64::INFINITY,
            (false, true) => -0.0,
            (false, false) => 0.0,
        };
    }
    if x.is_infinite() {
        let negative = x < 0.0 && y_odd;
        return match (y < 0.0, negative) {
            (true, true) => -0.0,
            (true, false) => 0.0,
            (false, true) => f64::NEG_INFINITY,
            (false, false) => f64::INFINITY,
        };
    }
    // pxfm's inverse-square-root path overflows its intermediate near
    // f64::MAX. Avoid changing its well-conditioned, near-one results.
    if x > f64::MAX / 2.0 && y == -0.5 {
        return 1.0 / x.sqrt();
    }
    if x < 0.0 {
        if !y_integer {
            return f64::NAN;
        }
        let magnitude = positive_pow(-x, y);
        return if y_odd { -magnitude } else { magnitude };
    }
    positive_pow(x, y)
}

/// `pow` of a finite positive base. A subnormal result is the product of two
/// normal ones, whose exponents add up to `y` exactly, so that only their
/// multiplication rounds to the few bits there are.
#[cfg_attr(
    any(target_os = "macos", all(target_family = "wasm", feature = "js-pow")),
    allow(dead_code)
)]
fn positive_pow(x: f64, y: f64) -> f64 {
    let whole = pxfm::f_pow(x, y);
    if whole >= f64::MIN_POSITIVE || y.abs() == 1.0 {
        return whole;
    }
    let half = if y.trunc() == y {
        (y / 2.0).trunc()
    } else {
        y / 2.0
    };
    pxfm::f_pow(x, half) * pxfm::f_pow(x, y - half)
}

#[cfg(test)]
mod tests {
    use super::correctly_rounded_pow;

    /// The wasm32 fallback must agree with the platform `pow` on every
    /// special result (zeros, infinities, NaN, one), whatever the rounding of
    /// ordinary results.
    #[test]
    fn special_cases_match_the_platform() {
        let values = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -0.5,
            2.0,
            -2.0,
            3.0,
            -3.0,
            1.5,
            -1.5,
            10.0,
            0.1,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::MIN_POSITIVE,
            5e-324,
            -5e-324,
            f64::MAX,
            -f64::MAX,
            1e300,
            1e-300,
            9007199254740993.0,
            -9007199254740991.0,
            1023.0,
            1024.0,
            -1074.0,
            1.0000000000000002,
            0.9999999999999999,
        ];
        let special = |v: f64| v.is_nan() || v.is_infinite() || v == 0.0 || v.abs() == 1.0;
        let mut mismatches = Vec::new();
        for &x in &values {
            for &y in &values {
                let platform = x.powf(y);
                let ours = correctly_rounded_pow(x, y);
                if !(special(platform) || special(ours)) {
                    continue;
                }
                let same =
                    platform.to_bits() == ours.to_bits() || (platform.is_nan() && ours.is_nan());
                // At x = 1 - 2^-53, Apple's pow returns 1 where the correctly
                // rounded results are 1 + 2^-52 (y = -1) and x itself (y = 0.5;
                // JavaScript takes sqrt there before calling pow).
                let known = x == 0.9999999999999999 && (y == -1.0 || y == 0.5);
                if !same && !known {
                    mismatches.push(format!(
                        "pow({x:e}, {y:e}): platform {platform:e}, fallback {ours:e}"
                    ));
                }
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }
    #[test]
    fn subnormal_results_are_within_one_unit_of_the_platforms() {
        assert_eq!(correctly_rounded_pow(10.0, -323.4), 5e-324);
        assert_eq!(correctly_rounded_pow(2.0, -1074.0), 5e-324);
        assert_eq!(correctly_rounded_pow(2.0, -1075.0), 0.0);
        assert_eq!(correctly_rounded_pow(-2.0, -1073.0), -1e-323);
        for x in [0.001_f64, 0.37, 0.999, 1.01, 2.0, 2.5, 3.0, 10.0, 12345.678] {
            for step in 0..=2200 {
                let y = (-1077.0 + f64::from(step) * 0.025) / x.log2();
                for y in [y, y.round()] {
                    let (ours, platform) = (correctly_rounded_pow(x, y), x.powf(y));
                    assert!(
                        ours.to_bits().abs_diff(platform.to_bits()) <= 1,
                        "pow({x:e}, {y:e}): platform {platform:e}, fallback {ours:e}"
                    );
                }
            }
        }
    }
    #[test]
    fn inverse_square_root_at_extreme_finite_bases_is_not_nan() {
        for x in [f64::MAX, f64::MAX * 0.75] {
            let got = correctly_rounded_pow(x, -0.5);
            let wanted = x.powf(-0.5);
            assert!(got.is_finite() && got > 0.0);
            assert!((got - wanted).abs() <= wanted * 2.0 * f64::EPSILON);
        }
    }
}
