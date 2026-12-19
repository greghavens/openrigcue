//! Numeric conversions the shared-memory listeners use.
//!
//! A conversion that can fail returns `None` where it fails
//! (rounding NaN, truncating infinity, invalid UTF-8): the listener then leaves that channel unchanged, which is what
//! the dispatcher does when a read fails for a channel without a registry default.

use std::f64::consts::PI;

/// Rounds a float to the nearest integer, ties to even. `None` for NaN and infinities.
pub(crate) fn round_to_int(x: f64) -> Option<f64> {
    x.is_finite().then(|| x.round_ties_even())
}

/// Rounds a float to 6 decimals: correctly rounded from the exact binary value, ties to
/// even; NaN and infinities pass through unchanged.
pub(crate) fn round_6(x: f64) -> f64 {
    // Doubles of this magnitude have no fractional digits; they are returned unchanged.
    if !x.is_finite() || x.abs() >= 1e17 {
        return x;
    }
    // Rust formats with exact decimal expansion and ties-to-even.
    format!("{x:.6}").parse().unwrap_or(x)
}

/// Truncates a float toward zero. `None` for NaN and infinities.
pub(crate) fn truncate_to_int(x: f64) -> Option<f64> {
    x.is_finite().then(|| x.trunc())
}

/// Radians to degrees: `radians * 180.0 / π`, in that evaluation order.
pub(crate) fn rad_to_deg(radians: f64) -> f64 {
    radians * 180.0 / PI
}

/// Strict UTF-8 decoding of a character array value. `None` for invalid UTF-8.
pub(crate) fn decode_utf8(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// `a / b * 100` for floats, 0 for a zero divisor (the
/// listeners' fuel-level expressions).
pub(crate) fn percent_or_zero(numerator: f64, denominator: f64) -> f64 {
    if denominator == 0.0 {
        0.0
    } else {
        numerator / denominator * 100.0
    }
}
