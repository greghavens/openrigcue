//! Turns compensation passes into rig-pose samples: values, rates for the consumers' prediction, the
//! enabled flag, the centre-of-rotation offset and the re-centre generation.

use std::time::Duration;

use openrigcue_effects::accessories::compensation::{CompensationError, CompensationInputs, PoseTracker, RigPose};
use openrigcue_effects::accessories::imu::ImuSample;
use openrigcue_rigpose::{CorOffset, RateEstimator, RigSample, RigValues};

/// Smoothing of the finite-difference rates (sway, surge, heave, yaw, and pitch/roll without gyro data): about
/// a quarter of the JY901's 42 Hz filter period, so it adds little lag at 200 Hz.
pub const RATE_SMOOTHING_S: f64 = 0.005;
/// A gyro reading older than this, relative to the angles it would go with, is not used.
pub const GYRO_MAX_SKEW: Duration = Duration::from_millis(50);

/// What one pass starts from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// `CLOCK_MONOTONIC` time of the measurement (ns).
    pub timestamp_ns: u64,
    /// The IMU angles in `'W'` mode, `None` without a sensor (or in `'V'` mode).
    pub angles: Option<[f64; 3]>,
    /// The IMU's angular velocity (°/s) measured with those angles.
    pub gyro: Option<[f64; 3]>,
}

impl Reading {
    /// A pass without sensor data (IntelliComp, or no IMU connected) at `now_ns`.
    pub fn without_sensor(now_ns: u64) -> Reading {
        Reading { timestamp_ns: now_ns, angles: None, gyro: None }
    }

    /// An IMU reading; `now_ns` and `now` are the same moment on `CLOCK_MONOTONIC` and as an `Instant`.
    pub fn from_imu(sample: &ImuSample, now_ns: u64, now: std::time::Instant) -> Reading {
        let age = now.saturating_duration_since(sample.received);
        let gyro = sample
            .rates
            .filter(|(_, at)| {
                sample.received.saturating_duration_since(*at) <= GYRO_MAX_SKEW
                    && at.saturating_duration_since(sample.received) <= GYRO_MAX_SKEW
            })
            .map(|(rates, _)| rates);
        Reading {
            timestamp_ns: now_ns.saturating_sub(u64::try_from(age.as_nanos()).unwrap_or(u64::MAX)),
            angles: Some(sample.angles),
            gyro,
        }
    }
}

/// What the sample carries besides the pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    pub cor_offset: CorOffset,
    pub recenter_generation: u32,
}

fn values_of(pose: &RigPose) -> RigValues {
    RigValues::from_array(pose.fields())
}

/// The rig-pose producer: one [`PoseTracker`] pass per reading, plus rates.
#[derive(Debug)]
pub struct PoseStream {
    tracker: PoseTracker,
    rates: RateEstimator,
}

impl Default for PoseStream {
    fn default() -> Self {
        PoseStream { tracker: PoseTracker::new(), rates: RateEstimator::new(RATE_SMOOTHING_S) }
    }
}

impl PoseStream {
    pub fn new() -> Self {
        Self::default()
    }

    /// One sample. Outside a compensation session (`'W'` without a sensor) the sample is neutral and
    /// disabled, so the consumers pass through at once; in a session it is enabled while `mc_switch` is on.
    pub fn next(
        &mut self,
        reading: &Reading,
        inputs: &CompensationInputs<'_>,
        framing: Framing,
    ) -> Result<RigSample, CompensationError> {
        let tracked = self.tracker.update(reading.angles, reading.gyro, inputs)?;
        let base = RigSample {
            timestamp_ns: reading.timestamp_ns,
            cor_offset: framing.cor_offset,
            recenter_generation: framing.recenter_generation,
            ..RigSample::default()
        };
        let Some(tracked) = tracked else {
            self.rates = RateEstimator::new(RATE_SMOOTHING_S);
            return Ok(RigSample { values: RigValues::ZERO, rates: None, enabled: false, ..base });
        };
        let values = values_of(&tracked.pose);
        let estimated = self.rates.update(reading.timestamp_ns, values);
        let rates = match tracked.tilt_rates {
            Some(tilt) => {
                Some(RigValues { pitch: tilt.pitch, roll: tilt.roll, ..estimated.unwrap_or(RigValues::ZERO) })
            }
            None => estimated,
        };
        Ok(RigSample { values, rates, enabled: inputs.switch_on, ..base })
    }
}
