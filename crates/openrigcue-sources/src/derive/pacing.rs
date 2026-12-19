//! Main-loop pacing.

use std::time::Duration;

/// Lowest main-loop rate, Hz.
const MIN_RATE_HZ: i64 = 30;

/// Refresh rates of the three output devices (`refresh_rate` of `[SHAKEBOX]`, `[INTELLIBOX]`, `[MOTIONBOX]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshRates {
    pub shakebox: i64,
    pub intellibox: i64,
    pub motionbox: i64,
}

/// Pause after each main-loop tick: one period of the fastest device, at least 30 Hz.
pub fn tick_period(rates: RefreshRates) -> Duration {
    let rate = rates.shakebox.max(rates.intellibox).max(rates.motionbox).max(MIN_RATE_HZ);
    // One period of the rate: the same conversion as the checked path below. A rate of at least 30 Hz
    // always gives a valid interval.
    openrigcue_model::python_time::sleep_duration(1.0 / rate as f64).unwrap_or_default()
}

/// The refresh rates are converted to integers from the canonical values, in device order. A failure ends
/// the main loop after the telemetry/export/session updates have already happened.
pub(super) fn native_tick_period(rates: &[Option<openrigcue_model::native_value::LegacyValue>; 3]) -> Option<Duration> {
    use openrigcue_model::native_value::LegacyValue;
    use openrigcue_model::python_numeric::python_int_text;
    fn integer(value: &LegacyValue) -> Option<f64> {
        let text = match value {
            LegacyValue::Int(value) => return Some(*value as f64),
            LegacyValue::Bool(value) => return Some(f64::from(*value)),
            LegacyValue::Float(value) => return value.is_finite().then(|| value.trunc()),
            LegacyValue::Str(text) => text.as_str(),
            LegacyValue::Bytes(bytes) if bytes.is_ascii() => std::str::from_utf8(bytes).ok()?,
            _ => return None,
        };
        // Integers of any size are accepted here: an enormous negative one loses to the
        // minimum rate, while a positive one too large for a finite float yields no
        // period at all.
        python_int_text(text)?.parse().ok()
    }
    let mut rate = MIN_RATE_HZ as f64;
    for value in rates {
        rate = rate.max(integer(value.as_ref()?)?);
    }
    rate.is_finite().then(|| openrigcue_model::python_time::sleep_duration(1.0 / rate).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastest_device_with_floor() {
        let rates = |s, i, m| RefreshRates { shakebox: s, intellibox: i, motionbox: m };
        // One period of the rate: the float is rounded up to whole nanoseconds, as on the checked path.
        let unix = |nanos| if cfg!(windows) { None } else { Some(Duration::from_nanos(nanos)) };
        let sleep = |rate: f64| openrigcue_model::python_time::sleep_duration(1.0 / rate).unwrap();
        assert_eq!(tick_period(rates(10, 20, 0)), sleep(30.0));
        assert_eq!(tick_period(rates(60, 100, 30)), sleep(100.0));
        assert_eq!(tick_period(rates(31, 0, 0)), sleep(31.0));
        for (rate, nanos) in [(30, 33_333_334), (90, 11_111_112), (100, 10_000_000), (31, 32_258_065)] {
            if let Some(expected) = unix(nanos) {
                assert_eq!(tick_period(rates(rate, 0, 0)), expected, "{rate} Hz");
            }
        }
    }
}
