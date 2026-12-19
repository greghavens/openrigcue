//! The two numeric conversions the dispatcher relies on.

/// Rounds to `digits` decimals: the exact binary value is rounded, exact
/// ties go to the even digit. Rust's fixed-precision formatting rounds the same way, so the formatted text is
/// parsed back as the result.
pub fn round_to(value: f64, digits: i32) -> f64 {
    if !value.is_finite() || digits < 0 {
        return value;
    }
    let precision = digits as usize;
    format!("{value:.precision$}").parse().unwrap_or(value)
}

/// Truncation toward zero; `None` for NaN and ±inf.
pub fn truncate(value: f64) -> Option<f64> {
    value.is_finite().then(|| value.trunc())
}
