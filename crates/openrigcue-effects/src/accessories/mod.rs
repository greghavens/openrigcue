//! Accessories: wind fans, LED strip and tachometer (Intellibox), shift beep and voice prompts, belt
//! tensioners, HaptiCR, SIM3D, iFlag, the SymProjects gear indicator and the WitMotion IMU used for motion
//! compensation, the OBD2HUD Bluetooth LE head-up display, plus the dispatcher that connects and refreshes them.

pub mod alerts;
pub mod belt;
pub mod cmd_messenger;
pub mod cog_belt;
pub mod compensation;
pub mod dispatcher;
pub mod firmware;
pub mod gear_indicator;
pub mod hapticr;
pub mod hud;
pub mod iflag;
pub mod imu;
pub mod intellibox;
pub mod led;
pub mod link;
pub mod numeric;
pub mod open_gate;
pub mod port_scan;
pub mod pose_log;
pub mod rig_geometry;
pub mod serial_events;
pub mod sim3d;
pub mod status;
pub mod values;
pub mod wind;

/// The required normalization maximum; each haptic stream handles its absence locally.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeTractionMaximum {
    Missing,
    Value(openrigcue_model::native_value::LegacyValue),
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeMapMaxima {
    pub surge_acceleration: Result<f64, hapticr::NativeEngineError>,
    pub surge_deceleration: Result<f64, hapticr::NativeEngineError>,
    pub heave: Result<f64, hapticr::NativeEngineError>,
}

fn traction_ratio(
    telemetry: &openrigcue_model::Telemetry,
    legacy_maximum: f64,
    native: Option<&NativeTractionMaximum>,
    absolute_numerator: bool,
) -> f64 {
    use openrigcue_model::native_value::LegacyValue;
    let Some(native) = native else {
        let velocity = if absolute_numerator { telemetry.lateral_velocity.abs() } else { telemetry.lateral_velocity };
        return numeric::divide_or_zero(velocity, legacy_maximum);
    };
    let NativeTractionMaximum::Value(maximum) = native else { return 0.0 };
    let fallback = LegacyValue::Float(telemetry.lateral_velocity);
    let velocity = telemetry.native_value("lateral_velocity").unwrap_or(&fallback);
    let numerator = if absolute_numerator { velocity.py_abs() } else { Ok(velocity.clone()) };
    numerator.and_then(|value| value.py_truediv(maximum)).and_then(|value| value.py_as_double()).unwrap_or(0.0)
}

/// Both haptic stream senders copy these inputs and treat each missing lookup as integer zero.
/// This is a local calculation snapshot; their fallbacks never populate the shared telemetry dictionary.
fn haptic_stream_telemetry(
    telemetry: &openrigcue_model::Telemetry,
) -> std::borrow::Cow<'_, openrigcue_model::Telemetry> {
    const CHANNELS: [&str; 15] = [
        "gear",
        "wheel_slip_lf",
        "wheel_slip_rf",
        "wheel_slip_lr",
        "wheel_slip_rr",
        "rumble_pitch_lf",
        "rumble_pitch_rf",
        "rumble_pitch_lr",
        "rumble_pitch_rr",
        "rpm",
        "max_rpm",
        "abs_lock",
        "longitudinal_acceleration",
        "vertical_acceleration",
        "lateral_velocity",
    ];
    if CHANNELS.iter().all(|name| telemetry.get_assigned(name).is_some()) {
        return std::borrow::Cow::Borrowed(telemetry);
    }
    let mut local = telemetry.clone();
    for name in CHANNELS {
        if telemetry.get_assigned(name).is_none() {
            local.set_native(name, openrigcue_model::native_value::LegacyValue::Int(0));
        }
    }
    std::borrow::Cow::Owned(local)
}

fn stream_gear(telemetry: &openrigcue_model::Telemetry) -> openrigcue_model::native_value::LegacyValue {
    telemetry
        .native_value("gear")
        .cloned()
        .unwrap_or(openrigcue_model::native_value::LegacyValue::Float(telemetry.gear))
}
