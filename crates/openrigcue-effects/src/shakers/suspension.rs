//! Suspension texture, rumble strips and road bumps: travel deltas to an intensity sample.

use super::tables::{lookup, py_round, ROAD_BUMP, SUSPENSION};
use super::tuning::{DspError, NativeSuspensionSettings, ShakeboxConfig};

/// Which row set of the suspension / road-bump tables applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VelocityKind {
    /// Type 0: the game reports a shock velocity inside the configured window.
    Measured,
    /// Type 1: the game reports no (zero) velocity; the gentler rows apply.
    Missing,
}

impl VelocityKind {
    fn rows(self) -> usize {
        match self {
            VelocityKind::Measured => 0,
            VelocityKind::Missing => 1,
        }
    }
}

/// Travel of one wheel and of the other wheel of the same axle, this frame and last frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxleTravel {
    pub current: f64,
    pub previous: f64,
    pub side_current: f64,
    pub side_previous: f64,
}

/// The adjusted travel: the per-frame travel change in mm, zeroed when the
/// other wheel of the axle dominates ("side enhancement") or when a reported shock velocity is
/// outside `[min_suspension_velocity, max_suspension_velocity]` mm/s; replaced by
/// `rumble_pitch / 15` on a kerb.
pub fn adjusted_travel(
    axle: AxleTravel,
    shock_velocity: f64,
    rumble_pitch: f64,
    config: &ShakeboxConfig,
) -> (f64, VelocityKind) {
    adjusted_travel_checked(axle, shock_velocity, rumble_pitch, config, None).expect("compatibility thresholds")
}

pub(super) fn adjusted_travel_checked(
    axle: AxleTravel,
    shock_velocity: f64,
    rumble_pitch: f64,
    config: &ShakeboxConfig,
    native: Option<&NativeSuspensionSettings>,
) -> Result<(f64, VelocityKind), DspError> {
    let mut travel = (axle.current - axle.previous).abs() * 1000.0;
    let side = (axle.side_current - axle.side_previous).abs() * 1000.0;
    let velocity = shock_velocity.abs() * 1000.0;
    if travel < side {
        let enhancement = threshold(native.map(|n| &n.side_enhancement), config.side_enhancement)?;
        if greater(side - travel, enhancement) {
            let minimum = threshold(native.map(|n| &n.min_side_enhancement), config.min_side_enhancement)?;
            if greater(side, minimum) {
                travel = 0.0;
            }
        }
    }
    let kind = if velocity == 0.0 {
        VelocityKind::Missing
    } else {
        let min = threshold(native.map(|n| &n.min_suspension_velocity), config.min_suspension_velocity)?;
        let in_window = if at_least(velocity, min) {
            let max = threshold(native.map(|n| &n.max_suspension_velocity), config.max_suspension_velocity)?;
            at_most(velocity, max)
        } else {
            false
        };
        if !in_window {
            travel = 0.0;
        }
        VelocityKind::Measured
    };
    if rumble_pitch > 0.0 {
        travel = rumble_pitch / 15.0;
    }
    Ok((travel, kind))
}

/// The exact integer `SHAKEBOX` setting, or the typed setting when no raw snapshot exists.
fn threshold(
    native: Option<&Result<super::tuning::NativeInt, DspError>>,
    compatibility: i64,
) -> Result<super::tuning::NativeInt, DspError> {
    native.cloned().unwrap_or(Ok(super::tuning::NativeInt::Int(compatibility)))
}

/// A frame float against an exact integer of any width (no float rounding of the integer).
fn compare(value: f64, threshold: &super::tuning::NativeInt) -> Option<std::cmp::Ordering> {
    use openrigcue_model::{native_value::LegacyValue, python_compare::numeric_cmp};
    numeric_cmp(&LegacyValue::Float(value), threshold).expect("int() results are integers")
}

fn greater(value: f64, threshold: super::tuning::NativeInt) -> bool {
    compare(value, &threshold) == Some(std::cmp::Ordering::Greater)
}

fn at_least(value: f64, threshold: super::tuning::NativeInt) -> bool {
    matches!(compare(value, &threshold), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal))
}

fn at_most(value: f64, threshold: super::tuning::NativeInt) -> bool {
    matches!(compare(value, &threshold), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal))
}

/// The suspension sample number for one wheel (-1 = none). A parked car
/// (`rpm < 400` and `speed_kmh < 1`) selects sample 0 (silence).
pub fn suspension_sample(
    axle: AxleTravel,
    shock_velocity: f64,
    rumble_pitch: f64,
    rpm: f64,
    speed_kmh: f64,
    config: &ShakeboxConfig,
) -> i64 {
    suspension_sample_checked(axle, shock_velocity, rumble_pitch, rpm, speed_kmh, config, None)
        .expect("compatibility thresholds")
}

pub(super) fn suspension_sample_checked(
    axle: AxleTravel,
    shock_velocity: f64,
    rumble_pitch: f64,
    rpm: f64,
    speed_kmh: f64,
    config: &ShakeboxConfig,
    native: Option<&NativeSuspensionSettings>,
) -> Result<i64, DspError> {
    let (travel, kind) = if rpm < 400.0 && speed_kmh < 1.0 {
        (0.0, VelocityKind::Measured)
    } else {
        adjusted_travel_checked(axle, shock_velocity, rumble_pitch, config, native)?
    };
    Ok(lookup(&SUSPENSION[kind.rows()], travel))
}

/// The road-bump sample: the sample for
/// the vertical acceleration, gated by the largest (signed) shock velocity of the four wheels.
pub fn road_bump_sample(vertical_acceleration: f64, max_shock_velocity: f64, config: &ShakeboxConfig) -> i64 {
    road_bump_sample_checked(vertical_acceleration, max_shock_velocity, config, None).expect("compatibility thresholds")
}

pub(super) fn road_bump_sample_checked(
    vertical_acceleration: f64,
    max_shock_velocity: f64,
    config: &ShakeboxConfig,
    native: Option<&NativeSuspensionSettings>,
) -> Result<i64, DspError> {
    let mut level = py_round(vertical_acceleration.abs(), 2);
    let velocity = max_shock_velocity.abs() * 1000.0;
    let kind = if velocity == 0.0 {
        VelocityKind::Missing
    } else {
        let min = threshold(native.map(|n| &n.min_bump_velocity), config.min_bump_velocity)?;
        let in_window = if at_least(velocity, min) {
            let max = threshold(native.map(|n| &n.max_bump_velocity), config.max_bump_velocity)?;
            at_most(velocity, max)
        } else {
            false
        };
        if !in_window {
            level = 0.0;
        }
        VelocityKind::Measured
    };
    Ok(if level != 0.0 { lookup(&ROAD_BUMP[kind.rows()], level) } else { -1 })
}

/// The largest of the four shock velocities, in the order LF, LR, RF, RR (first maximum wins, NaN never replaces).
pub fn max_velocity(velocities: [f64; 4]) -> f64 {
    velocities.into_iter().skip(1).fold(velocities[0], |m, v| if v > m { v } else { m })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axle(cur: f64, prev: f64, side_cur: f64, side_prev: f64) -> AxleTravel {
        AxleTravel { current: cur, previous: prev, side_current: side_cur, side_previous: side_prev }
    }

    #[test]
    fn get_suspension_vibration_parked_and_tables() {
        let c = ShakeboxConfig::default();
        assert_eq!(suspension_sample(axle(0.01, 0.0, 0.0, 0.0), 0.0, 0.0, 399.0, 0.5, &c), 0);
        // 10 mm, no velocity -> type 1 row [8, 10.99] -> 5.
        assert_eq!(suspension_sample(axle(0.01, 0.0, 0.0, 0.0), 0.0, 0.0, 400.0, 0.5, &c), 5);
        // 10 mm, velocity 1 m/s -> type 0 row [8, 10.99] -> 5; 2.5 mm -> 4.
        assert_eq!(suspension_sample(axle(0.0025, 0.0, 0.0, 0.0), 1.0, 0.0, 3000.0, 50.0, &c), 4);
    }
}
