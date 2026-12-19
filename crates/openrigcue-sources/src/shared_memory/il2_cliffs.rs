//! IL-2 Sturmovik: Cliffs of Dover: the DeviceLink map `CLODDeviceLink`, an array of doubles indexed by slot
//! (listener key `il2cliffs`).

use std::time::Instant;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::block_reader::{copy_block, BlockOpener, BridgeMirrors, Fields, MappingSpec};
use super::listener_channels::begin_tick;
use crate::udp_flight::{AngularRates, FlightSource};
use crate::{Source, SourceError};

const MAP: MappingSpec = MappingSpec { name: "CLODDeviceLink", size: 16384 };

/// DeviceLink slots the listener reads.
const SLOT_YAW: usize = 840;
const SLOT_PITCH: usize = 841;
const SLOT_ROLL: usize = 842;
const SLOT_RPM: usize = 1480;
const SLOT_SPEED: usize = 1609;
const SLOT_DIRECTION_INDICATOR: usize = 1769;

/// A slot value at or beyond this magnitude is "unavailable".
const UNAVAILABLE_LIMIT: f64 = 1e100;
/// Exponential smoothing weight of the previous rate (the new raw rate gets `1 - alpha`).
const RATE_SMOOTHING_ALPHA: f64 = 0.2;
/// Samples closer together than this (seconds) do not update the rates.
const MIN_RATE_INTERVAL: f64 = 0.0001;

/// A slot value, or `None` when it is NaN, infinite or at least 1e100 in magnitude.
fn slot(snapshot: &[u8], index: usize) -> Option<f64> {
    let value = Fields(snapshot).f64(index * 8);
    (value.is_finite() && value.abs() < UNAVAILABLE_LIMIT).then_some(value)
}

/// `v` modulo 360 with the sign of the divisor (result in `[0, 360)`).
fn normalize_360(value: f64) -> f64 {
    let normalized = value.rem_euclid(360.0);
    // An exact zero takes the divisor's positive sign.
    if normalized == 0.0 {
        0.0
    } else {
        normalized
    }
}

/// Shortest signed difference of two headings: `((c - p) + 180) % 360 - 180`.
fn wrapped_delta(current: f64, previous: f64) -> f64 {
    normalize_360((current - previous) + 180.0) - 180.0
}

/// Smoothed angular rates from successive attitudes.
#[derive(Debug, Clone, Default, PartialEq)]
struct RateTracker {
    previous_time: Option<f64>,
    previous: [f64; 3],
    rates: [f64; 3],
}

impl RateTracker {
    /// Takes in one sample: once a previous sample exists and more than 0.1 ms passed, each rate becomes
    /// `rate * alpha + raw * (1 - alpha)` (yaw and roll through the wrapped difference); the sample is always
    /// remembered. Returns (yaw, pitch, roll) rates in degrees per second.
    fn update(&mut self, attitude: [f64; 3], time: f64) -> [f64; 3] {
        if let Some(previous_time) = self.previous_time {
            let dt = time - previous_time;
            if dt > MIN_RATE_INTERVAL {
                let [yaw, pitch, roll] = attitude;
                let [previous_yaw, previous_pitch, previous_roll] = self.previous;
                let raw = [
                    wrapped_delta(yaw, previous_yaw) / dt,
                    (pitch - previous_pitch) / dt,
                    wrapped_delta(roll, previous_roll) / dt,
                ];
                for (rate, raw) in self.rates.iter_mut().zip(raw) {
                    *rate = *rate * RATE_SMOOTHING_ALPHA + raw * (1.0 - RATE_SMOOTHING_ALPHA);
                }
            }
        }
        self.previous = attitude;
        self.previous_time = Some(time);
        self.rates
    }
}

/// The channels decoded from one snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CliffsFrame {
    yaw: f64,
    pitch: f64,
    roll: f64,
    rates: [f64; 3],
    rpm: f64,
    max_rpm: f64,
    speed: f64,
}

/// The IL-2 Cliffs of Dover listener.
pub struct Il2Cliffs<O: BlockOpener = BridgeMirrors> {
    opener: O,
    epoch: Instant,
    tracker: Option<RateTracker>,
    max_observed_rpm: f64,
    latest: Option<CliffsFrame>,
}

impl Il2Cliffs<BridgeMirrors> {
    pub fn new() -> Self {
        Self::with_opener(BridgeMirrors)
    }
}

impl Default for Il2Cliffs<BridgeMirrors> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: BlockOpener> Il2Cliffs<O> {
    pub fn with_opener(opener: O) -> Self {
        Il2Cliffs { opener, epoch: Instant::now(), tracker: None, max_observed_rpm: 0.0, latest: None }
    }

    /// Decodes the channels of one snapshot; `None` when a required slot is unavailable. `max_rpm` is the
    /// highest rpm seen since the last reset plus one.
    fn decode(&mut self, snapshot: &[u8], clock: impl FnOnce() -> f64) -> Option<CliffsFrame> {
        let raw_yaw = slot(snapshot, SLOT_YAW)?;
        // The direction indicator falls back to the raw heading when unavailable.
        let indicator = slot(snapshot, SLOT_DIRECTION_INDICATOR).unwrap_or(raw_yaw);
        let yaw = normalize_360(if (-0.5..=360.5).contains(&indicator) { indicator } else { raw_yaw });
        let pitch = -slot(snapshot, SLOT_PITCH)?;
        let roll = slot(snapshot, SLOT_ROLL)?;
        let tracker = self.tracker.get_or_insert_with(RateTracker::default);
        let rates = tracker.update([yaw, pitch, roll], clock());
        let rpm = slot(snapshot, SLOT_RPM).unwrap_or(0.0);
        if rpm > self.max_observed_rpm {
            self.max_observed_rpm = rpm;
        }
        Some(CliffsFrame {
            yaw,
            pitch,
            roll,
            rates,
            rpm,
            max_rpm: self.max_observed_rpm + 1.0,
            speed: slot(snapshot, SLOT_SPEED).unwrap_or(0.0),
        })
    }

    /// The failure branch of the liveness test: forget the rates, the channels and the
    /// observed maximum rpm.
    fn reset(&mut self) {
        self.tracker = None;
        self.latest = None;
        self.max_observed_rpm = 0.0;
    }

    fn check_with_clock(&mut self, clock: impl FnOnce() -> f64) -> bool {
        let decoded = match copy_block(&mut self.opener, MAP) {
            Ok(snapshot) => self.decode(&snapshot, clock),
            Err(error) => {
                tracing::debug!(%error, "CLODDeviceLink telemetry unavailable");
                None
            }
        };
        match decoded {
            Some(frame) => {
                self.latest = Some(frame);
                true
            }
            None => {
                self.reset();
                false
            }
        }
    }

    #[cfg(test)]
    fn check_at(&mut self, time: f64) -> bool {
        self.check_with_clock(|| time)
    }
}

impl<O: BlockOpener> Source for Il2Cliffs<O> {
    fn id(&self) -> &'static str {
        "il2cliffs"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        let Some(f) = self.latest else { return Some(LegacyValue::Int(0)) };
        let value = match name {
            "yaw" => f.yaw,
            "pitch" => f.pitch,
            "roll" => f.roll,
            "rpm" => f.rpm,
            "max_rpm" => f.max_rpm,
            "speed" => f.speed,
            "yaw_rate" => f.rates[0],
            "pitch_rate" => f.rates[1],
            "roll_rate" => f.rates[2],
            _ => return Some(LegacyValue::Int(0)),
        };
        Some(LegacyValue::Float(value))
    }

    /// The liveness test: open the existing map (never created), decode, update the rates.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let epoch = self.epoch;
        Ok(self.check_with_clock(|| epoch.elapsed().as_secs_f64()))
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    /// Numeric compatibility view (a missing channel reads 0).
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        begin_tick(t);
        if let Some(frame) = self.latest {
            t.yaw = frame.yaw;
            t.pitch = frame.pitch;
            t.roll = frame.roll;
            t.rpm = frame.rpm;
            t.max_rpm = frame.max_rpm;
            t.speed = frame.speed;
        }
        Ok(true)
    }
}

impl<O: BlockOpener> FlightSource for Il2Cliffs<O> {
    /// The smoothed rates of the last snapshot; 0 while there is none.
    fn angular_rates(&self) -> AngularRates {
        match self.latest {
            Some(CliffsFrame { rates: [yaw, pitch, roll], .. }) => AngularRates { yaw, pitch, roll },
            None => AngularRates::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_memory::block_reader::fake::FakeBlocks;

    fn snapshot(values: &[(usize, f64)]) -> Vec<u8> {
        let mut bytes = vec![0u8; MAP.size];
        for &(index, value) in values {
            bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn source(bytes: Option<Vec<u8>>) -> Il2Cliffs<FakeBlocks> {
        let blocks = FakeBlocks::default();
        if let Some(bytes) = bytes {
            blocks.set(MAP, bytes);
        }
        Il2Cliffs::with_opener(blocks)
    }

    /// The direction indicator wins while within -0.5..360.5, else the raw
    /// heading; both are reduced modulo 360; pitch is negated; max_rpm is the highest observed rpm plus 1.0.
    #[test]
    fn heading_selection_and_channels() {
        let mut s = source(Some(snapshot(&[
            (SLOT_YAW, 370.0),
            (SLOT_DIRECTION_INDICATOR, 360.25),
            (SLOT_PITCH, 5.0),
            (SLOT_ROLL, -3.0),
            (SLOT_RPM, 0.5),
            (SLOT_SPEED, 250.0),
        ])));
        assert!(s.check_at(0.0));
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.yaw, t.pitch, t.roll), (0.25, -5.0, -3.0));
        assert_eq!((t.rpm, t.max_rpm, t.speed), (0.5, 1.5, 250.0));
        assert_eq!(t.gear, 0.0);

        s.opener.set(MAP, snapshot(&[(SLOT_YAW, -10.0), (SLOT_DIRECTION_INDICATOR, 400.0)]));
        assert!(s.check_at(1.0));
        assert_eq!(s.latest.unwrap().yaw, 350.0);
        // A lower rpm keeps the observed maximum.
        assert_eq!(s.latest.unwrap().max_rpm, 1.5);
        // An unavailable indicator (1e100) falls back to the raw heading.
        s.opener.set(MAP, snapshot(&[(SLOT_YAW, 20.0), (SLOT_DIRECTION_INDICATOR, 1e100)]));
        assert!(s.check_at(2.0));
        assert_eq!(s.latest.unwrap().yaw, 20.0);
    }
}
