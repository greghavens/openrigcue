//! Conversion of a floating number of seconds to a sleep interval.

use std::time::Duration;

/// Convert a nonnegative floating number of seconds to the requested sleep interval.
/// The value is rounded away from zero to integer nanoseconds, signed-64 overflow is rejected,
/// and the result is rounded up once more to a multiple of 100 ns.
/// This represents the timeout, not the scheduler's actual wake-up time.
pub fn sleep_duration(seconds: f64) -> Result<Duration, &'static str> {
    sleep_duration_for_platform(seconds, cfg!(windows))
}

fn sleep_duration_for_platform(seconds: f64, windows: bool) -> Result<Duration, &'static str> {
    if seconds.is_nan() {
        return Err("Invalid value NaN (not a number)");
    }
    let scaled = seconds * 1_000_000_000.0;
    let nanos = if scaled >= 0.0 { scaled.ceil() } else { scaled.floor() };
    if nanos < i64::MIN as f64 || nanos >= -(i64::MIN as f64) || !nanos.is_finite() {
        return Err("timestamp out of range for platform time_t");
    }
    if nanos < 0.0 {
        return Err("sleep length must be non-negative");
    }
    let nanos = nanos as u64;
    let nanos = if windows { nanos.div_ceil(100) * 100 } else { nanos };
    Ok(Duration::from_nanos(nanos))
}
