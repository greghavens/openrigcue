//! The accessory threads (Intellibox, SIM3D/HaptiCR, belt,
//! iFlag, motion compensation and the connection scan), fed from the service state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openrigcue_config::settings::{CompensationAxis, CompensationSensor, LedSettings, SegmentKind, Settings};
use openrigcue_config::tunes::Tune;
use openrigcue_effects::accessories::belt::{BeltCalibration, BeltMaxima, BeltTuning};
use openrigcue_effects::accessories::compensation::{
    ActuatorPositions, AxisSettings, CompensationError, CompensationInputs, CompensationKind, CompensationSettings,
    HorizontalSurgeActuator, HorizontalSurgeSettings, NativeAxisControls, NativeCompensationError,
    NativeDisplacementSettings, NativeHorizontalSurgeSettings, Rig, RigModel,
};
use openrigcue_effects::accessories::dispatcher::{
    refresh_period, Accessories, AccessoryFeed, BeltCycleInputs, BeltSlotWatchdog, DeviceSearch, IFlagCycle,
    IntelliboxInputs, PortMemory, ScanConfig, ScanEnvironment, ScanError, ScanPass, Sim3dCycleInputs, WindSwitches,
};
use openrigcue_effects::accessories::firmware::SystemAvrdude;
use openrigcue_effects::accessories::hapticr::{EffectLevel, HapticMaxima, HapticSwitches, HapticTuning};
use openrigcue_effects::accessories::iflag::{IFlagInputs, IFlagSettings};
use openrigcue_effects::accessories::imu::{InstallationReader, NativeInstallationReader};
use openrigcue_effects::accessories::intellibox::{InitParameters, NativeInitParameters};
use openrigcue_effects::accessories::led::{
    LedByteOrder, LedConfig, LedMode, NativeLedError, NativeLedSettings, NativeSegmentRanges, NativeSegmentSettings,
    SegmentConfig, SegmentType,
};
use openrigcue_effects::accessories::link::{Clock, SystemClock, SystemPorts};
use openrigcue_effects::accessories::port_scan::{AllowedPorts, Device};
use openrigcue_effects::accessories::rig_geometry::Corners;
use openrigcue_effects::accessories::sim3d::{
    BrakeEffects, PortRole, SeatEffects, Sim3dMaxima, Sim3dSwitches, Sim3dTuning,
};
use openrigcue_effects::accessories::wind::{FanMode, WindTuning};
use openrigcue_model::Telemetry;

use crate::motion::convert::py_int;
use crate::motion::{model_is_serial, MotionHandle};
use crate::runtime::{OutputMode, Shared};
use crate::state::ServiceState;

/// Motion models whose `port_mapping` holds the entry `Surge`, with that entry's index.
const SURGE_PORTS: [(&str, usize); 18] = [
    ("5 Actuators (2 Front + 2 Rear + Surge) CANBus", 4),
    ("6 Actuators (2 Front + 2 Rear + TL + Surge) CANBus", 5),
    ("6 Actuators (2 Front + 2 Rear + Surge + Belt) CANBus", 4),
    ("7 Actuators (2 Front + 2 Rear + TL + Surge + Belt) CANBus", 5),
    ("7 Actuators (2 Front + 2 Rear + 2 TL + Surge) CANBus", 5),
    ("8 Actuators (2 Front + 2 Rear + 2 TL + Surge + Belt) CANBus", 5),
    ("5 Actuators [2 Front + 2 Rear + Surge]", 4),
    ("6 Actuators [2 Front + 2 Rear + TL + Surge]", 5),
    ("6 Actuators [2 Front + 2 Rear + Surge + Belt]", 4),
    ("7 Actuators [2 Front + 2 Rear + TL + Surge + Belt]", 5),
    ("7 Actuators [2 Front + 2 Rear + 2 TL + Surge]", 5),
    ("8 Actuators [2 Front + 2 Rear + 2 TL + Surge + Belt]", 5),
    ("5 Actuators <2 Front + 2 Rear + Surge>", 4),
    ("6 Actuators <2 Front + 2 Rear + TL + Surge>", 5),
    ("6 Actuators <2 Front + 2 Rear + Surge + Belt>", 4),
    ("7 Actuators <2 Front + 2 Rear + TL + Surge + Belt>", 5),
    ("7 Actuators <2 Front + 2 Rear + 2 TL + Surge>", 6),
    ("8 Actuators <2 Front + 2 Rear + 2 TL + Surge + Belt>", 6),
];

/// File name of the pose section's Linux side (`Local\SimRacingStudioMotionRigPose`, `\` flattened), which the
/// bridge publishes inside the game's prefix.
pub const POSE_EXPORT_FILE: &str = "Local_SimRacingStudioMotionRigPose";

fn fan_mode(mode: OutputMode) -> FanMode {
    match mode {
        OutputMode::Off => FanMode::Off,
        OutputMode::Auto => FanMode::Auto,
        OutputMode::AlwaysOn => FanMode::AlwaysOn,
    }
}

fn led_mode(mode: OutputMode) -> LedMode {
    match mode {
        OutputMode::Off => LedMode::Off,
        OutputMode::Auto => LedMode::Auto,
        OutputMode::AlwaysOn => LedMode::AlwaysOn,
    }
}

/// The wind keys of the active tune.
pub fn wind_tuning(tune: &Tune) -> WindTuning {
    WindTuning {
        min_percent: tune.power_wind_min_speed_perc,
        max_percent: tune.power_wind_max_speed_perc,
        center_min_percent: tune.power_center_wind_min_speed_perc,
        center_max_percent: tune.power_center_wind_max_speed_perc,
        speed_factor: tune.speed_factor,
        curving: tune.wind_curving == 1,
        curving_effect: tune.curving_effect,
        ejection_seat: tune.enable_ejection_seat,
        native_speed_factor: None,
        native_curving: None,
        native_ejection: None,
        native_arguments: None,
        native_bounds: None,
    }
}

fn native_wind_tuning(profile: &crate::profile::ActiveProfile) -> WindTuning {
    use openrigcue_effects::accessories::wind::{NativeCurving, NativeSpeedFactor, NativeWindBounds, NativeWindError};
    use openrigcue_model::{native_value::LegacyValue, python_compare::native_equal};
    let mut tuning = wind_tuning(&profile.tune);
    let native = profile.native_tune();
    let read = |key| -> Result<LegacyValue, NativeWindError> { Ok(native_item(&native, key)?) };
    let keys = [
        "power_wind_min_speed_perc",
        "power_wind_max_speed_perc",
        "power_center_wind_min_speed_perc",
        "power_center_wind_max_speed_perc",
    ];
    tuning.native_arguments = Some(keys.into_iter().try_for_each(|key| read(key).map(|_| ())));
    tuning.native_bounds = (|| {
        Some(NativeWindBounds {
            minimum: read(keys[0]).ok()?,
            maximum: read(keys[1]).ok()?,
            center_minimum: read(keys[2]).ok()?,
            center_maximum: read(keys[3]).ok()?,
        })
    })();
    // The range map takes doubles; a failed conversion is absorbed here.
    let factor = |key| {
        read(key)
            .ok()
            .and_then(|value| value.py_as_double().ok())
            .map_or(NativeSpeedFactor::Failed, NativeSpeedFactor::Number)
    };
    tuning.native_speed_factor = Some(factor("speed_factor"));
    tuning.native_curving = Some(NativeCurving {
        enabled: read("wind_curving").map(|value| native_equal(&value, &LegacyValue::Int(1))),
        factor: factor("curving_effect"),
    });
    tuning.native_ejection = Some(read("enable_ejection_seat").and_then(|value| native_str2bool(&value)));
    tuning
}

/// The `LED` section as the LED strip reads it; `hex_colors` is the order of the named colours as
/// [`Accessories::load_hex_colors`] last loaded it, the "Always On" colour follows the current `LED.model`.
pub fn led_config(leds: &LedSettings, hex_colors: Option<LedByteOrder>) -> LedConfig {
    let segment = |i: usize| {
        let s = &leds.segments[i];
        SegmentConfig {
            start: i64::from(s.start),
            end: i64::from(s.end),
            kind: segment_type(s.kind),
            always_on: s.color,
        }
    };
    LedConfig {
        segment_count: i64::from(leds.nbr_segments),
        led_count: i64::from(leds.nbr_leds),
        brightness: i64::from(leds.brightness),
        byte_order: hex_colors,
        always_on_order: LedByteOrder::from_model(&leds.model),
        segments: [segment(0), segment(1), segment(2), segment(3)],
    }
}

fn segment_type(kind: SegmentKind) -> SegmentType {
    match kind {
        SegmentKind::Rpm => SegmentType::Rpm,
        SegmentKind::Speed => SegmentType::Speed,
        SegmentKind::Flag => SegmentType::Flag,
        SegmentKind::RpmFlag => SegmentType::RpmOrFlag,
        SegmentKind::SpeedFlag => SegmentType::SpeedOrFlag,
        SegmentKind::SpotterRight => SegmentType::SpotterRight,
        SegmentKind::SpotterLeft => SegmentType::SpotterLeft,
        SegmentKind::SpotterRightFlag => SegmentType::SpotterRightOrFlag,
        SegmentKind::SpotterLeftFlag => SegmentType::SpotterLeftOrFlag,
        SegmentKind::Off => SegmentType::Off,
    }
}

fn native_led_settings(settings: &Settings) -> NativeLedSettings {
    native_led_settings_from(&openrigcue_model::native_value::LegacyValue::Dict(settings.native_snapshot()))
}

/// The segment stream's required reads of the `LED` section, as integers of any width.
fn native_led_settings_from(raw: &openrigcue_model::native_value::LegacyValue) -> NativeLedSettings {
    let field = |key: &str| -> Result<openrigcue_model::native_value::LegacyValue, NativeLedError> {
        Ok(native_path(raw, &["LED", key])?)
    };
    let integer = |key: &str| -> Result<_, NativeLedError> { Ok(native_int(&field(key)?)?) };
    NativeLedSettings {
        segment_count: integer("nbr_segments"),
        led_count: integer("nbr_leds"),
        always_on: std::array::from_fn(|index| native_led_color(raw, index)),
        ranges: native_led_ranges(raw),
        segments: std::array::from_fn(|index| {
            let prefix = format!("segment{}", index + 1);
            NativeSegmentSettings {
                start: integer(&format!("{prefix}_start")),
                end: integer(&format!("{prefix}_end")),
                // The segment type is matched by string equality; any other value matches no type.
                kind: field(&format!("{prefix}_type")).map(|value| {
                    value
                        .python_string()
                        .and_then(|text| text.scalar_string())
                        .map_or(SegmentType::Unknown, |code| SegmentType::from_code(&code))
                }),
            }
        }),
    }
}

/// The eight `segmentN_start|end` values the segment-change check compares, with the integers
/// the segment command packs.
fn native_led_ranges(raw: &openrigcue_model::native_value::LegacyValue) -> NativeSegmentRanges {
    let field = |index: usize| -> Result<openrigcue_model::native_value::LegacyValue, NativeLedError> {
        let key = format!("segment{}_{}", index / 2 + 1, if index.is_multiple_of(2) { "start" } else { "end" });
        Ok(native_path(raw, &["LED", &key])?)
    };
    NativeSegmentRanges {
        values: std::array::from_fn(field),
        positions: std::array::from_fn(|index| Ok(native_int(&field(index)?)?)),
    }
}

/// The "Always On" colour of a segment: the three integer channels of `LED.segmentN_color`
/// joined as two-digit hexadecimal fields and read back as one integer (green first for
/// GRB; channels of any width), or `None` for any other `LED.model` (`RGB` when missing).
fn native_led_color(
    raw: &openrigcue_model::native_value::LegacyValue,
    index: usize,
) -> Result<openrigcue_effects::accessories::led::ColorValue, NativeLedError> {
    use openrigcue_model::native_value::{BigInt, Key, LegacyValue};
    let section = native_item(raw, "LED")?;
    let color = native_item(&section, &format!("segment{}_color", index + 1))?.resolved();
    let channel = |index: usize| -> Result<LegacyValue, NativeLedError> {
        let (class, message) = match &color {
            LegacyValue::List(values) | LegacyValue::Tuple(values) => {
                if let Some(value) = values.get(index) {
                    return Ok(value.clone());
                }
                ("IndexError", format!("{} index out of range", color.type_name()))
            }
            LegacyValue::Str(_) | LegacyValue::Unicode(_) => {
                let text = color.python_string().expect("string value");
                if let Some(&point) = text.codepoints().get(index) {
                    let cell = openrigcue_model::native_value::PythonString::from_codepoints(vec![point])
                        .expect("one code point");
                    return Ok(LegacyValue::from_python_string(cell));
                }
                ("IndexError", "string index out of range".into())
            }
            LegacyValue::Bytes(values) => {
                if let Some(value) = values.get(index) {
                    return Ok(LegacyValue::Int(i64::from(*value)));
                }
                ("IndexError", "index out of range".into())
            }
            LegacyValue::ByteArray(_) | LegacyValue::MemoryView(_) => {
                if let Some(value) = color.buffer_bytes().and_then(|values| values.get(index).copied()) {
                    return Ok(LegacyValue::Int(i64::from(value)));
                }
                let message = if matches!(color, LegacyValue::ByteArray(_)) {
                    "bytearray index out of range"
                } else {
                    "index out of bounds on dimension 1"
                };
                ("IndexError", message.into())
            }
            LegacyValue::Dict(values) => {
                if let Some(value) = values.get_key(&Key::Int(index as i64)) {
                    return Ok(value.clone());
                }
                ("KeyError", index.to_string())
            }
            _ => ("TypeError", format!("'{}' object is not subscriptable", color.type_name())),
        };
        Err(NativeLedError { class, message })
    };
    let mut channels: Vec<BigInt> = Vec::with_capacity(3);
    for position in 0..3 {
        channels.push(native_int(&channel(position)?)?);
    }
    let model = section.resolved().as_dict().and_then(|fields| fields.get("model").map(LegacyValue::resolved));
    let is = |code: &str| {
        model.as_ref().and_then(LegacyValue::python_string).and_then(|text| text.scalar_string()).as_deref()
            == Some(code)
    };
    let grb = match model {
        None => false,
        Some(_) if is("RGB") => false,
        Some(_) if is("GRB") => true,
        Some(_) => return Ok(None),
    };
    if grb {
        channels.swap(0, 1);
    }
    // Two-digit upper-case hexadecimal of an integer: magnitude digits with a leading '-' for a negative channel.
    let digits: String = channels.iter().map(|channel| format!("{channel:02X}")).collect();
    let text = format!("0x{digits}");
    if digits.contains('-') {
        return Err(NativeLedError {
            class: "ValueError",
            message: format!(
                "invalid literal for int() with base 16: {}",
                openrigcue_model::python_repr::repr_str(&text),
            ),
        });
    }
    Ok(Some(BigInt::parse_bytes(digits.as_bytes(), 16).expect("hexadecimal digits")))
}

/// The four values the initialisation-change check compares and the initialisation converts.
fn native_intellibox_init(
    raw: &openrigcue_model::native_value::LegacyValue,
    profile: &openrigcue_model::native_value::LegacyValue,
) -> NativeInitParameters {
    let read = |root, path: &[&str]| -> Result<openrigcue_model::native_value::LegacyValue, NativeLedError> {
        Ok(native_path(root, path)?)
    };
    let values = [
        read(profile, &["gear_shift_dim_perc"]),
        read(raw, &["LED", "brightness"]),
        read(raw, &["LED", "nbr_leds"]),
        read(raw, &["INTELLIBOX", "fan_frequency"]),
    ];
    let integer =
        |index: usize| -> Result<_, NativeLedError> { Ok(native_int(values[index].as_ref().map_err(Clone::clone)?)?) };
    NativeInitParameters {
        dim_percent: values[0]
            .clone()
            .and_then(|value| value.py_as_double().map_err(|e| NativeFailure::operation(e).into())),
        brightness: integer(1),
        led_count: integer(2),
        fan_frequency: integer(3),
        values,
    }
}

fn level(enabled: bool, slider: f64) -> EffectLevel {
    EffectLevel { enabled, level: py_int(slider) }
}

/// The SIM3D keys of the active tune (`rumble_effects`, `rumble_switch`).
pub fn sim3d_tuning(tune: &Tune) -> Sim3dTuning {
    let e = &tune.rumble_effects;
    let s = &tune.rumble_switch;
    Sim3dTuning {
        throttle: SeatEffects {
            wheel_slip: level(s.throttle_wheel_slip, e.throttle_wheel_slip),
            rumble_strips: level(s.throttle_rumble_strips, e.throttle_rumble_strips),
            gear: level(s.throttle_gear, e.throttle_gear),
            engine: level(s.throttle_engine, e.throttle_engine),
            surge_acceleration: level(s.throttle_surge_acceleration, e.throttle_surge_acceleration),
            heave: level(s.throttle_heave, e.throttle_heave),
            traction_loss: level(s.throttle_traction_loss, e.throttle_traction_loss),
        },
        seat: SeatEffects {
            wheel_slip: level(s.seat_wheel_slip, e.seat_wheel_slip),
            rumble_strips: level(s.seat_rumble_strips, e.seat_rumble_strips),
            gear: level(s.seat_gear, e.seat_gear),
            engine: level(s.seat_engine, e.seat_engine),
            surge_acceleration: level(s.seat_surge_acceleration, e.seat_surge_acceleration),
            heave: level(s.seat_heave, e.seat_heave),
            traction_loss: level(s.seat_traction_loss, e.seat_traction_loss),
        },
        brake: BrakeEffects {
            wheel_lock: level(s.brake_wheel_slip, e.brake_wheel_slip),
            rumble_strips: level(s.brake_rumble_strips, e.brake_rumble_strips),
            gear: level(s.brake_gear, e.brake_gear),
            abs_lock: level(s.brake_abs_lock, e.brake_abs_lock),
            surge_deceleration: level(s.brake_surge_deceleration, e.brake_surge_deceleration),
            heave: level(s.brake_heave, e.brake_heave),
            traction_loss: level(s.brake_traction_loss, e.brake_traction_loss),
        },
        clutch_gear: level(s.clutch_gear, e.clutch_gear),
        rpm_start_rumble: py_int(e.rpm_start_rumble),
        rpm_start_fading: py_int(e.rpm_start_fading),
        rpm_stop_fading: py_int(e.rpm_stop_fading),
        wheel_slip_min_activation: py_int(e.wheel_slip_min_activation),
        wheel_lock_min_activation: py_int(e.wheel_lock_min_activation),
        traction_loss_min_activation: py_int(e.traction_loss_min_activation),
        native_engine_rpm: None,
        native_engine_control: [None, None],
        native_event_controls: None,
        native_continuous_controls: None,
        native_traction_maximum: None,
        native_map_maxima: None,
        native_profile: None,
    }
}

/// The HaptiCR keys of the active tune (`haptic_effects`, `haptic_switch`).
pub fn haptic_tuning(tune: &Tune) -> HapticTuning {
    let e = &tune.haptic_effects;
    let s = &tune.haptic_switch;
    HapticTuning {
        wheel_slip: level(s.wheel_wheel_slip, e.wheel_wheel_slip),
        abs_lock: level(s.wheel_abs_lock, e.wheel_abs_lock),
        gear: level(s.wheel_gear, e.wheel_gear),
        heave: level(s.wheel_heave, e.wheel_heave),
        rumble_strips: level(s.wheel_rumble_strips, e.wheel_rumble_strips),
        surge_acceleration: level(s.wheel_surge_acceleration, e.wheel_surge_acceleration),
        surge_deceleration: level(s.wheel_surge_deceleration, e.wheel_surge_deceleration),
        traction_loss: level(s.wheel_traction_loss, e.wheel_traction_loss),
        engine: level(s.wheel_engine, e.wheel_engine),
        rpm_start_rumble: py_int(e.rpm_start_rumble),
        rpm_start_fading: py_int(e.rpm_start_fading),
        rpm_stop_fading: py_int(e.rpm_stop_fading),
        wheel_slip_min_activation: py_int(e.wheel_slip_min_activation),
        wheel_lock_min_activation: py_int(e.wheel_lock_min_activation),
        traction_loss_min_activation: py_int(e.traction_loss_min_activation),
        native_engine_rpm: None,
        native_engine_control: None,
        native_event_controls: None,
        native_continuous_controls: None,
        native_traction_maximum: None,
        native_map_maxima: None,
        native_profile: None,
    }
}

/// SIM3D tuning for the stream: the raw profile row, which every read, integer conversion and
/// comparison uses at its own stage (selected levels, activation thresholds, rpm fade points, maxima),
/// plus the same reads carried per control (exact integers) for consumers without the row.
fn native_sim3d_tuning(profile: &crate::profile::ActiveProfile) -> Sim3dTuning {
    let mut tune = sim3d_tuning(&profile.tune);
    let raw = profile.native_tune();
    tune.native_traction_maximum = Some(native_traction_maximum(&raw));
    tune.native_map_maxima = Some(native_map_maxima(&raw));
    let control = |key: &str| native_engine_control(&raw, "rumble_switch", "rumble_effects", key);
    let continuous = |name: &str| {
        let surge = if name == "brake" { "surge_deceleration" } else { "surge_acceleration" };
        [surge, "heave", "traction_loss"].map(|suffix| control(&format!("{name}_{suffix}")))
    };
    tune.native_continuous_controls = Some(openrigcue_effects::accessories::sim3d::NativeSim3dContinuous {
        throttle: continuous("throttle"),
        brake: continuous("brake"),
        seat: continuous("seat"),
    });
    let group = |name: &str| ["wheel_slip", "rumble_strips", "gear"].map(|suffix| control(&format!("{name}_{suffix}")));
    tune.native_event_controls = Some(openrigcue_effects::accessories::sim3d::NativeSim3dEvents {
        throttle: group("throttle"),
        seat: group("seat"),
        brake: ["brake_abs_lock", "brake_wheel_slip", "brake_rumble_strips", "brake_gear"].map(control),
        clutch: control("clutch_gear"),
    });
    tune.native_engine_control = ["throttle_engine", "seat_engine"].map(|key| Some(control(key)));
    tune.native_engine_rpm = Some(native_engine_rpm(&raw, "rumble_effects"));
    tune.native_profile = Some(raw);
    tune
}

/// HaptiCR tuning for the stream, as [`native_sim3d_tuning`].
fn native_haptic_tuning(profile: &crate::profile::ActiveProfile) -> HapticTuning {
    let mut tune = haptic_tuning(&profile.tune);
    let raw = profile.native_tune();
    tune.native_traction_maximum = Some(native_traction_maximum(&raw));
    tune.native_map_maxima = Some(native_map_maxima(&raw));
    let control = |key: &str| native_engine_control(&raw, "haptic_switch", "haptic_effects", key);
    tune.native_continuous_controls = Some(
        ["wheel_surge_acceleration", "wheel_surge_deceleration", "wheel_heave", "wheel_traction_loss"].map(control),
    );
    tune.native_event_controls =
        Some(["wheel_abs_lock", "wheel_wheel_slip", "wheel_rumble_strips", "wheel_gear"].map(control));
    tune.native_engine_control = Some(control("wheel_engine"));
    tune.native_engine_rpm = Some(native_engine_rpm(&raw, "haptic_effects"));
    tune.native_profile = Some(raw);
    tune
}

/// The tune's `max_telemetry_vars` value of `key` as a double for the range map.
fn native_map_maxima(
    profile: &openrigcue_model::native_value::LegacyValue,
) -> openrigcue_effects::accessories::NativeMapMaxima {
    use openrigcue_effects::accessories::hapticr::NativeEngineError;
    let field = |key| -> Result<f64, NativeEngineError> {
        let value = native_path(profile, &["max_telemetry_vars", key])?;
        Ok(value.py_as_double().map_err(NativeFailure::operation)?)
    };
    openrigcue_effects::accessories::NativeMapMaxima {
        surge_acceleration: field("surge_acceleration"),
        surge_deceleration: field("surge_deceleration"),
        heave: field("heave"),
    }
}

/// The required integer rpm points of a tune section (`rpm_start_rumble`, `rpm_start_fading`, `rpm_stop_fading`).
fn native_engine_rpm(
    profile: &openrigcue_model::native_value::LegacyValue,
    section: &str,
) -> openrigcue_effects::accessories::hapticr::NativeEngineRpm {
    use openrigcue_effects::accessories::hapticr::NativeEngineError;
    let field = |key| -> Result<_, NativeEngineError> { Ok(native_int(&native_path(profile, &[section, key])?)?) };
    openrigcue_effects::accessories::hapticr::NativeEngineRpm {
        start: field("rpm_start_rumble"),
        fade_start: field("rpm_start_fading"),
        fade_end: field("rpm_stop_fading"),
    }
}

/// Whether the tune's switch of `key` is truthy, and its effect level as an integer.
fn native_engine_control(
    profile: &openrigcue_model::native_value::LegacyValue,
    switches: &str,
    effects: &str,
    key: &str,
) -> openrigcue_effects::accessories::hapticr::NativeEngineControl {
    use openrigcue_effects::accessories::hapticr::NativeEngineError;
    openrigcue_effects::accessories::hapticr::NativeEngineControl {
        enabled: native_path(profile, &[switches, key]).map(|value| value.is_truthy()).map_err(NativeEngineError::from),
        level: native_path(profile, &[effects, key])
            .and_then(|value| native_int(&value))
            .map_err(NativeEngineError::from),
    }
}

fn native_traction_maximum(
    profile: &openrigcue_model::native_value::LegacyValue,
) -> openrigcue_effects::accessories::NativeTractionMaximum {
    use openrigcue_effects::accessories::NativeTractionMaximum;
    match native_path(profile, &["max_telemetry_vars", "traction_loss"]) {
        Ok(value) => NativeTractionMaximum::Value(value),
        Err(_) => NativeTractionMaximum::Missing,
    }
}

/// The belt keys of the active tune.
pub fn belt_tuning(tune: &Tune) -> BeltTuning {
    BeltTuning {
        surge_enabled: tune.belt_surge_enabled,
        surge_reverse: tune.belt_surge_reverse,
        surge: tune.belt_surge,
        surge_smoothing: py_int(tune.belt_surge_smoothing),
        heave_enabled: tune.belt_heave_enabled,
        heave_factor: tune.belt_heave_factor,
        heave_smoothing: py_int(tune.belt_heave_smoothing),
        sway_enabled: tune.belt_sway_curving_enabled,
        sway_reverse: tune.belt_sway_curving_reverse,
        sway_factor: tune.belt_sway_curving_factor,
        sway_smoothing: py_int(tune.belt_sway_smoothing),
    }
}

/// The iFlag settings of the `IFLAG` section and of the tune's `iflag` entry.
pub fn iflag_settings(settings: &Settings, tune: &Tune) -> IFlagSettings {
    let flags: HashMap<String, bool> = match serde_json::to_value(&tune.iflag) {
        Ok(serde_json::Value::Object(map)) => map.into_iter().filter_map(|(k, v)| Some((k, v.as_bool()?))).collect(),
        _ => HashMap::new(),
    };
    let f = &tune.iflag;
    IFlagSettings {
        rotation: i64::from(settings.iflag.rotation_degrees),
        brightness: i64::from(settings.iflag.brightness),
        native_output: None,
        native_controls: None,
        native_flags: None,
        mirror: settings.iflag.mirror,
        gear_display: f.gear_display,
        rpm: f.rpm,
        sli: f.sli,
        spotter_left: f.spotter_left,
        spotter_right: f.spotter_right,
        flags,
    }
}

fn native_iflag_settings(settings: &Settings, profile: &crate::profile::ActiveProfile) -> IFlagSettings {
    use openrigcue_effects::accessories::hapticr::NativeEngineError;
    use openrigcue_effects::accessories::iflag::{NativeIFlagControls, NativeIFlagOutput};
    use openrigcue_model::native_value::LegacyValue;
    let mut projected = iflag_settings(settings, &profile.tune);
    let raw = LegacyValue::Dict(settings.native_snapshot());
    let value = |key| -> Result<LegacyValue, NativeEngineError> { Ok(native_path(&raw, &["IFLAG", key])?) };
    let field = |key| -> Result<_, NativeEngineError> { Ok(native_int(&value(key)?)?) };
    projected.native_output = Some(NativeIFlagOutput {
        rotation: field("rotation"),
        brightness: field("brightness"),
        mirror: value("mirror").and_then(|value| native_str2bool(&value)),
    });
    let native = profile.native_tune();
    let control = |key| -> Result<bool, NativeEngineError> { Ok(native_path(&native, &["iflag", key])?.is_truthy()) };
    projected.native_controls = Some(NativeIFlagControls {
        gear_display: control("gear_display").unwrap_or(false),
        rpm: control("rpm").unwrap_or(false),
        sli: control("sli"),
        spotter_left: control("spotter_left").unwrap_or(false),
        spotter_right: control("spotter_right").unwrap_or(false),
    });
    // The per-flag branch tests for a stored boolean false, rather than testing truthiness.
    // A failed required lookup suppresses that flag.
    projected.native_flags = Some(
        native_item(&native, "iflag")
            .ok()
            .map(|flags| flags.resolved())
            .and_then(|flags| {
                flags.as_dict().map(|flags| {
                    flags
                        .iter()
                        .filter_map(|(key, value)| match key {
                            openrigcue_model::native_value::Key::Str(name) => {
                                Some((name.clone(), !matches!(value.resolved(), LegacyValue::Bool(false))))
                            }
                            _ => None,
                        })
                        .collect()
                })
            })
            .unwrap_or_default(),
    );
    projected
}

fn axis(axis: &CompensationAxis) -> AxisSettings {
    AxisSettings { enabled: axis.enabled, reverse: axis.reverse, offset: axis.offset }
}

/// The `MOTION_COMPENSATION` section as the compensation pass reads it.
pub fn compensation_settings(settings: &Settings) -> CompensationSettings {
    compensation_settings_from_native(settings, &settings.native_snapshot())
}

fn compensation_settings_from_native(
    settings: &Settings,
    raw: &openrigcue_model::native_value::Dict,
) -> CompensationSettings {
    let c = &settings.compensation;
    // The estimator absorbs a failed required read, integer conversion or float conversion of
    // the arbitrary-width integer in its float product; the product then uses that converted factor.
    let factors = ["pitch_factor", "roll_factor", "yaw_factor"].map(|key| {
        native_compensation_field(raw, key)
            .ok()
            .and_then(|value| native_int(&value).ok())
            .and_then(|value| openrigcue_model::native_value::LegacyValue::from_integer(value).py_as_double().ok())
    });
    let typed = [c.pitch_factor, c.roll_factor, c.yaw_factor].map(py_int);
    CompensationSettings {
        kind: match c.sensor {
            CompensationSensor::Witmotion => CompensationKind::Sensor,
            CompensationSensor::Virtual => CompensationKind::Virtual,
        },
        pitch: axis(&c.pitch),
        roll: axis(&c.roll),
        sway: axis(&c.sway),
        surge: axis(&c.surge),
        yaw: axis(&c.yaw),
        heave: axis(&c.heave),
        swap_roll_pitch: c.swap_roll_pitch,
        pitch_factor: typed[0],
        roll_factor: typed[1],
        yaw_factor: typed[2],
        estimator_factor_failures: factors.map(|factor| factor.is_none()),
        native_estimator_factors: Some(std::array::from_fn(|i| factors[i].unwrap_or(typed[i] as f64))),
        surge_factor: py_int(c.surge_factor),
        sway_factor: py_int(c.sway_factor),
        height: c.height,
        actuator_spacing_mm: py_int(c.left_right_distance_mm),
        horizontal_surge: HorizontalSurgeSettings {
            stroke_mm: py_int(c.surge_horizontal_stroke),
            reverse: c.surge_horizontal_reverse,
            factor_percent: py_int(c.surge_horizontal_factor),
        },
        refresh_rate: i64::from(c.refresh_rate),
    }
}

fn native_displacement_settings(
    _settings: &Settings,
    raw: &openrigcue_model::native_value::Dict,
) -> NativeDisplacementSettings {
    NativeDisplacementSettings {
        height: native_compensation_field(raw, "height").and_then(|value| native_explicit_float(&value)),
        sway_factor: native_compensation_integer(raw, "sway_factor"),
        surge_factor: native_compensation_integer(raw, "surge_factor"),
    }
}

/// An explicit float conversion (text is parsed), resolving object handles.
fn native_explicit_float(value: &openrigcue_model::native_value::LegacyValue) -> Result<f64, NativeCompensationError> {
    openrigcue_cueing::PyValue::from(&value.resolved()).to_float().map_err(native_compensation_error)
}

fn native_compensation_field(
    raw: &openrigcue_model::native_value::Dict,
    key: &str,
) -> Result<openrigcue_model::native_value::LegacyValue, NativeCompensationError> {
    let root = openrigcue_model::native_value::LegacyValue::Dict(raw.clone());
    Ok(native_path(&root, &["MOTION_COMPENSATION", key])?)
}

fn native_horizontal_surge_settings(
    _settings: &Settings,
    raw: &openrigcue_model::native_value::Dict,
) -> NativeHorizontalSurgeSettings {
    NativeHorizontalSurgeSettings {
        stroke_mm: native_compensation_integer(raw, "surge_horizontal_stroke"),
        reverse: native_compensation_field(raw, "surge_horizontal_reverse").and_then(|value| native_str2bool(&value)),
        factor_percent: native_compensation_integer(raw, "surge_horizontal_factor"),
    }
}

fn native_str2bool<E: From<NativeFailure>>(value: &openrigcue_model::native_value::LegacyValue) -> Result<bool, E> {
    openrigcue_cueing::str2bool(&openrigcue_cueing::PyValue::from(value))
        .map_err(|error| NativeFailure { class: error.exception().name(), message: error.message().into() }.into())
}

fn native_axis_enabled(raw: &openrigcue_model::native_value::Dict) -> [Result<bool, NativeCompensationError>; 6] {
    ["pitch", "roll", "sway", "surge", "yaw", "heave"]
        .map(|axis| native_str2bool(&native_compensation_axis_field(raw, axis, "enabled")?))
}

fn native_compensation_axis_field(
    raw: &openrigcue_model::native_value::Dict,
    axis: &str,
    key: &str,
) -> Result<openrigcue_model::native_value::LegacyValue, NativeCompensationError> {
    Ok(native_item(&native_compensation_field(raw, axis)?, key)?)
}

fn native_axis_controls(_settings: &Settings, raw: &openrigcue_model::native_value::Dict) -> NativeAxisControls {
    NativeAxisControls {
        reverse: ["pitch", "roll", "sway", "surge", "yaw", "heave"]
            .map(|axis| native_str2bool(&native_compensation_axis_field(raw, axis, "reverse")?)),
        swap_roll_pitch: native_compensation_field(raw, "swap_roll_pitch").and_then(|value| native_str2bool(&value)),
        offsets: ["pitch", "roll"].map(|axis| {
            native_compensation_axis_field(raw, axis, "offset").and_then(|value| native_explicit_float(&value))
        }),
        actuator_spacing_mm: native_compensation_integer(raw, "mm_distance_left_right"),
    }
}

fn native_compensation_kind(
    raw: &openrigcue_model::native_value::Dict,
) -> Result<CompensationKind, NativeCompensationError> {
    let value = native_compensation_field(raw, "type")?;
    let text = value.python_string();
    let is = |code: &str| text.as_ref().is_some_and(|text| text.scalar_string().as_deref() == Some(code));
    Ok(if is("W") {
        CompensationKind::Sensor
    } else if is("V") {
        CompensationKind::Virtual
    } else {
        CompensationKind::Off
    })
}

fn native_compensation_error(error: openrigcue_cueing::CueError) -> NativeCompensationError {
    NativeCompensationError { class: error.exception().name(), message: error.message().into() }
}

/// A required `MOTION_COMPENSATION` integer, of arbitrary width.
fn native_compensation_integer(
    raw: &openrigcue_model::native_value::Dict,
    key: &str,
) -> Result<openrigcue_model::native_value::BigInt, NativeCompensationError> {
    Ok(native_int(&native_compensation_field(raw, key)?)?)
}

/// One failed value operation: the error class name and message.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeFailure {
    class: &'static str,
    message: String,
}

impl NativeFailure {
    /// A `Class: message` error of the shared value operations.
    fn operation(error: String) -> Self {
        let (class, message) = openrigcue_effects::accessories::values::split_exception(&error);
        NativeFailure { class, message }
    }
}

macro_rules! native_failure_into {
    ($($target:ty),*) => {$(
        impl From<NativeFailure> for $target {
            fn from(failure: NativeFailure) -> Self {
                Self { class: failure.class, message: failure.message }
            }
        }
    )*};
}
native_failure_into!(
    NativeCompensationError,
    NativeLedError,
    openrigcue_effects::accessories::hapticr::NativeEngineError,
    openrigcue_effects::accessories::wind::NativeWindError
);

/// A required lookup of `key` in `parent`, resolving object handles (a dictionary alias is not a
/// rejection): a missing key of a dictionary is a key failure, a lookup in any other value a type failure.
fn native_item(
    parent: &openrigcue_model::native_value::LegacyValue,
    key: &str,
) -> Result<openrigcue_model::native_value::LegacyValue, NativeFailure> {
    parent.item_owned(key).map_err(|message| NativeFailure {
        class: if parent.resolved().as_dict().is_some() { "KeyError" } else { "TypeError" },
        message,
    })
}

/// Successive required lookups along `path`, starting at `root`.
fn native_path(
    root: &openrigcue_model::native_value::LegacyValue,
    path: &[&str],
) -> Result<openrigcue_model::native_value::LegacyValue, NativeFailure> {
    path.iter().try_fold(root.clone(), |parent, key| native_item(&parent, key))
}

/// The value as an integer: the arbitrary-precision result, or the conversion's error.
fn native_int(
    value: &openrigcue_model::native_value::LegacyValue,
) -> Result<openrigcue_model::native_value::BigInt, NativeFailure> {
    value.py_integer().map_err(NativeFailure::operation)
}

/// `MOTION_COMPENSATION.installation`, read from the configuration whenever it is called.
fn installation_reader(state: &ServiceState) -> InstallationReader {
    let state = state.clone();
    Arc::new(move || state.config.read().settings().compensation.installation.clone())
}

fn native_installation_reader(state: &ServiceState) -> NativeInstallationReader {
    let state = state.clone();
    Arc::new(move || native_compensation_field(&state.config.read().settings().native_snapshot(), "installation"))
}

/// The pause of a refresh loop, evaluated at the sleep, after the cycle:
/// the section's integer `refresh_rate` of any width, then `1.0 / refresh` (the Windows rules apply no
/// cap); `None` where that fails (a failed read or conversion, a zero, negative or overflowing rate),
/// which ends the refresh thread.
fn native_refresh_period(state: &ServiceState, hardware: &str) -> Option<Duration> {
    use openrigcue_model::native_value::LegacyValue;
    let raw = LegacyValue::Dict(state.config.read().settings().native_snapshot());
    let rate = native_int(&native_path(&raw, &[hardware, "refresh_rate"]).ok()?).ok()?;
    let seconds = LegacyValue::Float(1.0).py_truediv(&LegacyValue::from_integer(rate)).and_then(|v| v.py_as_double());
    openrigcue_model::python_time::sleep_duration(seconds.ok()?).ok()
}

/// One telemetry value: the stored value, or its typed projection; `None` when the key is missing.
fn native_channel(telemetry: &Telemetry, key: &str) -> Option<openrigcue_model::native_value::LegacyValue> {
    telemetry
        .native_value(key)
        .cloned()
        .or_else(|| telemetry.get_assigned(key).map(openrigcue_model::native_value::LegacyValue::Float))
}

/// Whether a game listener runs, as the SIM3D and HaptiCR streams test it: a listener other than none
/// (`None` here), the emulator and the shaker test's `test`.
fn game_listener_running(listener: Option<&str>) -> bool {
    listener.is_some_and(|l| l != "emulator" && l != "test")
}

/// The rig as the compensation pass sees the selected motion model; `stream` is the published motion stream.
pub fn compensation_rig(model: &str, stream: Option<&[i64]>) -> Rig {
    compensation_rig_native(model, None, stream)
}

/// [`compensation_rig`] reading the published motor list itself (any
/// width or in-place driver edit), the projection only when no such list was published.
fn compensation_rig_native(
    model: &str,
    native: Option<&openrigcue_model::native_value::LegacyValue>,
    stream: Option<&[i64]>,
) -> Rig {
    let spec = openrigcue_devices::motion::motion_model(model, false);
    let horizontal_surge =
        SURGE_PORTS.iter().find(|(name, _)| *name == model).map(|&(_, index)| HorizontalSurgeActuator {
            max_motor_abs: spec.map_or(0, |s| s.max_motor_abs),
            position: match native {
                Some(list) => list.get_index(index).ok(),
                None => stream.and_then(|s| s.get(index)).map(|&p| openrigcue_model::native_value::LegacyValue::Int(p)),
            },
        });
    Rig {
        model: RigModel::from_model(model),
        dof_reality: spec.map(|s| s.manufacturer == "DOF REALITY"),
        horizontal_surge,
    }
}

/// The actuator positions as compensation reads them (zeros by default).
fn compensation_actuators(
    travel: Option<&openrigcue_devices::motion::driver_support::CornerTravel>,
    published: Option<&openrigcue_devices::motion::ActuatorPositions>,
) -> ActuatorPositions {
    let corners = travel.map_or_else(Corners::default, |t| Corners {
        front_left: t.front_left,
        front_right: t.front_right,
        rear_left: t.rear_left,
        rear_right: t.rear_right,
    });
    ActuatorPositions { corners, motors: published.map(|p| p.motors) }
}

/// The older cache file, read only to fill rows the cache table lacks.
pub const PORT_CACHE_FILE: &str = "ports.toml";

/// The port cache (the autocommitted `cache` table of `metadata.db`), shared by accessory scans and Thanos.
#[derive(Clone)]
pub struct PortCache {
    inner: Arc<Mutex<CacheFile>>,
}

struct CacheFile {
    path: Option<PathBuf>,
    store: CacheStore,
}

enum CacheStore {
    Memory(openrigcue_model::native_value::Dict),
    Native(Arc<openrigcue_config::import::sqlitedict::AutocommitTable>),
}

fn device_key(device: Device) -> &'static str {
    match device {
        Device::Intellibox => "intellibox",
        Device::Belt => "belt",
        Device::HaptiCr => "hapticr",
        Device::Sim3d => "sim3d",
        Device::IFlag => "iflag",
        Device::MotionCompensation => "mc",
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PortCacheError {
    #[error(transparent)]
    Database(#[from] openrigcue_config::import::sqlitedict::DbError),
    #[error("cached com_port is not a dictionary")]
    InvalidPorts,
}

impl CacheFile {
    fn get(&self, key: &str) -> Result<Option<openrigcue_model::native_value::LegacyValue>, PortCacheError> {
        match &self.store {
            CacheStore::Memory(table) => Ok(table.get(key).cloned()),
            CacheStore::Native(table) => Ok(table.get(key)?),
        }
    }

    fn contains(&self, key: &str) -> Result<bool, PortCacheError> {
        match &self.store {
            CacheStore::Memory(table) => Ok(table.contains(key)),
            CacheStore::Native(table) => Ok(table.contains(key)?),
        }
    }

    fn set(&mut self, key: &str, value: openrigcue_model::native_value::LegacyValue) -> Result<(), PortCacheError> {
        match &mut self.store {
            CacheStore::Memory(table) => table.insert(key, value),
            CacheStore::Native(table) => table.set(key, &value)?,
        }
        Ok(())
    }

    fn set_com_port(&mut self, key: &str, port: &str) -> Result<(), PortCacheError> {
        use openrigcue_model::native_value::{Dict, LegacyValue};
        let mut ports = match self.get("com_port")? {
            None => Dict::new(),
            Some(LegacyValue::Dict(ports)) => ports,
            Some(_) => return Err(PortCacheError::InvalidPorts),
        };
        ports.insert(key, LegacyValue::Str(port.to_owned()));
        self.set("com_port", LegacyValue::Dict(ports))
    }
}

impl PortCache {
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(Mutex::new(CacheFile {
                path: None,
                store: CacheStore::Memory(openrigcue_model::native_value::Dict::new()),
            })),
        }
    }

    /// Opens the cache table without decoding unrelated rows. The older ports.toml is a migration
    /// input only: each absent row is imported once; existing table values always win.
    pub fn open(path: &Path, legacy: Option<&Path>) -> Result<Self, PortCacheError> {
        use openrigcue_config::import::sqlitedict::AutocommitTable;
        Self::from_open_table(path, Arc::new(AutocommitTable::open(path, "cache")?), legacy)
    }

    pub(crate) fn from_open_table(
        path: &Path,
        table: Arc<openrigcue_config::import::sqlitedict::AutocommitTable>,
        legacy: Option<&Path>,
    ) -> Result<Self, PortCacheError> {
        use openrigcue_model::native_value::{Key, LegacyValue};
        let mut file = CacheFile { path: Some(path.to_owned()), store: CacheStore::Native(table) };
        if let Some(legacy) = legacy.filter(|path| path.exists()) {
            match std::fs::read_to_string(legacy)
                .ok()
                .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
                .and_then(|value| serde_json::to_value(value).ok())
                .map(LegacyValue::from)
            {
                Some(LegacyValue::Dict(table)) => {
                    for (key, value) in table.iter() {
                        if let Key::Str(key) = key {
                            if !file.contains(key)? {
                                file.set(key, value.clone())?;
                            }
                        }
                    }
                }
                _ => tracing::warn!(path = %legacy.display(), "cannot read the older Rust port cache"),
            }
        }
        Ok(Self { inner: Arc::new(Mutex::new(file)) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheFile> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Launcher close keeps the table handle, with its worker closed.
    pub(crate) fn close(&self) -> Result<(), PortCacheError> {
        if let CacheStore::Native(table) = &self.lock().store {
            table.close()?;
        }
        Ok(())
    }

    pub fn documents(&self) -> Option<PathBuf> {
        self.lock().path.as_deref().and_then(Path::parent).map(Path::to_path_buf)
    }

    fn read_port(&self, row: &str, key: &str) -> Option<String> {
        use openrigcue_model::native_value::LegacyValue;
        match self.lock().get(row) {
            Ok(Some(LegacyValue::Dict(table))) => match table.get(key) {
                Some(LegacyValue::Str(port)) => Some(port.clone()),
                _ => None,
            },
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "cannot read the port cache");
                None
            }
        }
    }
}

impl PortMemory for PortCache {
    fn recall(&self, device: Device) -> Option<String> {
        match device {
            Device::Intellibox => self.read_port("intellibox", "com_port"),
            device => self.read_port("com_port", device_key(device)),
        }
    }

    fn remember(&mut self, device: Device, port: &str) {
        use openrigcue_model::native_value::{Dict, LegacyValue};
        let mut file = self.lock();
        let result = match device {
            Device::Intellibox => {
                let mut row = Dict::new();
                row.insert("com_port", LegacyValue::Str(port.to_owned()));
                file.set("intellibox", LegacyValue::Dict(row))
            }
            device => file.set_com_port(device_key(device), port),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "cannot store the port cache");
        }
    }
}

impl openrigcue_devices::motion::thanos::ComPortCache for PortCache {
    fn get(&self, key: &str) -> Option<String> {
        self.read_port("com_port", key)
    }
    fn set(&self, key: &str, port: &str) {
        if let Err(error) = self.lock().set_com_port(key, port) {
            tracing::warn!(%error, "cannot store the port cache");
        }
    }
    fn python_str(&self) -> String {
        self.lock().get("com_port").ok().flatten().map_or_else(|| "{}".into(), |value| cache_repr(&value))
    }
}

fn cache_repr(value: &openrigcue_model::native_value::LegacyValue) -> String {
    use openrigcue_devices::motion::python::{bytes_repr, str_repr};
    use openrigcue_model::native_value::{Key, LegacyValue};
    match value {
        LegacyValue::Str(value) => str_repr(value),
        LegacyValue::Bytes(value) => bytes_repr(value),
        LegacyValue::Dict(table) => format!(
            "{{{}}}",
            table
                .iter()
                .map(|(key, value)| {
                    let key = match key {
                        Key::Str(key) => str_repr(key),
                        Key::Int(key) => key.to_string(),
                        Key::Bool(_) | Key::Float(_) => key.to_text(),
                        Key::None => "None".into(),
                        Key::Extra(_) => openrigcue_model::python_repr::repr(&key.to_value()),
                    };
                    format!("{key}: {}", cache_repr(value))
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        LegacyValue::List(items) => format!("[{}]", items.iter().map(cache_repr).collect::<Vec<_>>().join(", ")),
        LegacyValue::Tuple(items) => format!(
            "({}{})",
            items.iter().map(cache_repr).collect::<Vec<_>>().join(", "),
            if items.len() == 1 { "," } else { "" }
        ),
        LegacyValue::Set(items) if items.is_empty() => "set()".into(),
        LegacyValue::Set(items) => format!("{{{}}}", items.iter().map(cache_repr).collect::<Vec<_>>().join(", ")),
        value => value.to_string(),
    }
}

/// What the accessory threads read from the service each cycle.
pub struct ServiceFeed {
    state: ServiceState,
    motion: MotionHandle,
    accessories: Arc<Accessories>,
    memory: Mutex<PortCache>,
    /// Where the pose file for the bridge is written (`/dev/shm/openrigcue`), `None` to not write it.
    pose_dir: Option<PathBuf>,
    /// The VR compensation settings; their SRS-export switch gates the bridge pose file.
    vr: Option<crate::compensation::VrCompensation>,
    /// `MOTION_COMPENSATION.installation`, for the compensation pass and the sensor reader.
    installation: InstallationReader,
    native_installation: NativeInstallationReader,
    /// The translation into the selected UI language; English (the key) without it.
    ui: Option<Arc<crate::api::ui_state::UiServices>>,
}

impl ServiceFeed {
    pub fn new(
        state: ServiceState,
        motion: MotionHandle,
        accessories: Arc<Accessories>,
        memory: PortCache,
        pose_dir: Option<PathBuf>,
    ) -> ServiceFeed {
        // The named colours are loaded once at start-up, with the loaded
        // configuration.
        accessories.load_hex_colors(&state.config.read().settings().leds.model);
        let installation = installation_reader(&state);
        let native_installation = native_installation_reader(&state);
        ServiceFeed {
            state,
            motion,
            accessories,
            memory: Mutex::new(memory),
            pose_dir,
            vr: None,
            installation,
            native_installation,
            ui: None,
        }
    }

    /// Translates the texts the scan publishes (the Intellibox flashing failure) into the UI language.
    pub fn with_ui(mut self, ui: Arc<crate::api::ui_state::UiServices>) -> ServiceFeed {
        self.ui = Some(ui);
        self
    }

    fn translate(&self, text: &str) -> String {
        self.ui.as_ref().map_or_else(|| text.to_owned(), |ui| ui.translate(text))
    }

    /// Writes the bridge pose file only while the VR settings' SRS export is on.
    pub fn with_vr(mut self, vr: crate::compensation::VrCompensation) -> ServiceFeed {
        self.vr = Some(vr);
        self
    }

    /// The inputs of one compensation pass (from the configuration, the runtime state and
    /// the model table), shared by the sensor pass and the VR pose stream.
    pub fn with_compensation_inputs<R>(&self, work: impl FnOnce(&CompensationInputs<'_>) -> R) -> R {
        let switch_on = self.state.controls.read().switches.compensation;
        let game = self.state.session.read().game_key().to_owned();
        let motion = self.state.motion.snapshot();
        let (
            settings,
            native_kind,
            native_displacement,
            native_refresh_rate,
            native_horizontal_surge,
            native_axis_enabled,
            native_axis_controls,
            model,
        ) = {
            let config = self.state.config.read();
            let raw = config.settings().native_snapshot();
            (
                compensation_settings_from_native(config.settings(), &raw),
                native_compensation_kind(&raw),
                native_displacement_settings(config.settings(), &raw),
                native_compensation_integer(&raw, "refresh_rate"),
                native_horizontal_surge_settings(config.settings(), &raw),
                native_axis_enabled(&raw),
                native_axis_controls(config.settings(), &raw),
                config.settings().motion.model.clone(),
            )
        };
        let rig = compensation_rig_native(
            &model,
            motion.native_stream.as_ref(),
            motion.stream.as_ref().map(|s| s.as_slice()),
        );
        let actuators = compensation_actuators(motion.travel.as_ref(), motion.actuators.as_ref());
        let inputs = CompensationInputs {
            settings: &settings,
            native_kind: Some(&native_kind),
            native_displacement: Some(&native_displacement),
            native_refresh_rate: Some(&native_refresh_rate),
            native_horizontal_surge: Some(&native_horizontal_surge),
            native_axis_enabled: Some(&native_axis_enabled),
            native_axis_controls: Some(&native_axis_controls),
            switch_on,
            rig: &rig,
            actuators: &actuators,
            // Whether the published heave value equals 0.
            heave_from_actuators: motion.native_heave_cue.as_ref().map_or(motion.heave_cue == 0.0, |heave| {
                openrigcue_model::python_compare::native_equal(
                    heave,
                    &openrigcue_model::native_value::LegacyValue::Int(0),
                )
            }),
            game_running: Some(&game),
            installation: &self.installation,
            native_installation: Some(&self.native_installation),
        };
        work(&inputs)
    }

    fn wind_switches(&self) -> WindSwitches {
        let (switches, canned) = {
            let controls = self.state.controls.read();
            (controls.switches, controls.canned)
        };
        let session = self.state.session.read();
        WindSwitches {
            left_right: fan_mode(switches.wind),
            center: fan_mode(switches.wind_center),
            dual_max_steering_percent: session.wind_steering_angle.map_or(0.0, f64::from),
            // The ejection-seat canned effect, held by its hotkey.
            ejection_requested: canned.ejection_seat == Some(1),
            lla: session.fan_override,
        }
    }

    fn period(&self, rate: u32) -> Option<Duration> {
        refresh_period(i64::from(rate))
    }

    /// The accessory ports as the motion scan's port arbitration sees them.
    fn claimed_for_motion(&self) -> openrigcue_devices::discovery::ClaimedPorts {
        let claimed = self.accessories.claimed_ports(&[]);
        let held = |device: Device| Some(claimed.of(device).to_owned()).filter(|p| !p.is_empty());
        openrigcue_devices::discovery::ClaimedPorts {
            motion_compensation: held(Device::MotionCompensation),
            belt: held(Device::Belt),
            hapticr: held(Device::HaptiCr),
            intellibox: held(Device::Intellibox),
            iflag: held(Device::IFlag),
            sim3d: held(Device::Sim3d),
        }
    }

    /// The switches the belt slot shares with the UI (`belt_switch`, `belt_test_mode`, `belt_test_value`).
    fn sync_belt_switches(&self) {
        let controls = self.state.controls.snapshot();
        let mut slot = self.accessories.belt.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.switches.on = controls.switches.belt;
        slot.switches.test_mode = controls.tests.belt_test;
        slot.assign_test_value(controls.belt_test_value(), controls.tests.belt_test_value);
    }

    fn write_pose(&self) {
        let Some(dir) = &self.pose_dir else { return };
        let pose = self.accessories.imu.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pose();
        if let Err(error) = write_in_place(&dir.join(POSE_EXPORT_FILE), &pose.to_bytes()) {
            tracing::debug!(%error, "cannot write the rig pose file");
        }
    }
}

/// Writes `bytes` from offset 0 into the file at `path`, keeping the file (and its inode) for readers.
fn write_in_place(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)
}

impl AccessoryFeed for ServiceFeed {
    fn intellibox(
        &self,
        cycle: &mut dyn FnMut(&IntelliboxInputs<'_>, Option<Duration>) -> Option<Duration>,
    ) -> Option<Duration> {
        // The initial `spotter_right` lookup waits 0.5 s on a missing key.
        if !*self.state.telemetry_ready.read() {
            return Some(Duration::from_millis(500));
        }
        let telemetry: Telemetry = self.state.telemetry.snapshot();
        let switches = self.state.controls.read().switches;
        let shift_light = f64::from(u8::from(self.state.session.read().shift_light));
        let wind = self.wind_switches();
        let (tuning, init, native_init, led, native_led, period) = {
            let config = self.state.config.read();
            let settings = config.settings();
            let profile = self.state.profile.read();
            let init = InitParameters {
                gear_shift_dim_percent: profile.tune.gear_shift_dim_perc,
                led_brightness: i64::from(settings.leds.brightness),
                led_count: i64::from(settings.leds.nbr_leds),
                fan_frequency: i64::from(settings.wind.fan_frequency),
            };
            let led = led_config(&settings.leds, self.accessories.hex_colors());
            (
                native_wind_tuning(&profile),
                init,
                native_intellibox_init(
                    &openrigcue_model::native_value::LegacyValue::Dict(settings.native_snapshot()),
                    &profile.native_tune(),
                ),
                led,
                native_led_settings(settings),
                self.period(settings.wind.refresh_rate),
            )
        };
        // The helper's reads after a device command see the configuration and profile as they are then.
        let reread = || {
            let raw = openrigcue_model::native_value::LegacyValue::Dict(
                self.state.config.read().settings().native_snapshot(),
            );
            let profile = self.state.profile.read().native_tune();
            openrigcue_effects::accessories::intellibox::NativeHelperConfig {
                ranges: native_led_ranges(&raw),
                init: native_intellibox_init(&raw, &profile),
            }
        };
        let live_period = || native_refresh_period(&self.state, "INTELLIBOX");
        let inputs = IntelliboxInputs {
            telemetry: &telemetry,
            shift_light,
            wind,
            tuning: &tuning,
            led: &led,
            native_led: Some(&native_led),
            led_mode: led_mode(switches.led),
            tach_test: switches.tach == OutputMode::AlwaysOn,
            init,
            native_init: Some(&native_init),
            native_reread: Some(&reread),
            live_period: Some(&live_period),
        };
        cycle(&inputs, period)
    }

    fn sim3d(&self, cycle: &mut dyn FnMut(&Sim3dCycleInputs<'_>) -> Option<Duration>) -> Option<Duration> {
        let telemetry: Telemetry = self.state.telemetry.snapshot();
        let controls = self.state.controls.snapshot();
        let game_running = game_listener_running(self.state.session.read().listener.as_deref());
        let wind = self.wind_switches();
        let port = |label: &str| PortRole::from_label(label).unwrap_or(PortRole::None);
        // Everything is copied out before the cycle talks to the devices, so no configuration lock is held then.
        let (sim3d, hapticr_enabled, tuning, haptic, wind_tuning, sim3d_maxima, haptic_maxima) = {
            let config = self.state.config.read();
            let profile = self.state.profile.read();
            let ranges = &profile.tune.max_telemetry_vars;
            (
                config.settings().sim3d.clone(),
                enable_hapticr(config.settings()),
                native_sim3d_tuning(&profile),
                native_haptic_tuning(&profile),
                native_wind_tuning(&profile),
                Sim3dMaxima {
                    surge_acceleration: ranges.surge_acceleration,
                    heave: ranges.heave,
                    traction_loss: ranges.traction_loss,
                },
                HapticMaxima {
                    surge_acceleration: ranges.surge_acceleration,
                    surge_deceleration: ranges.surge_deceleration,
                    heave: ranges.heave,
                    traction_loss: ranges.traction_loss,
                },
            )
        };
        let haptic_reread = || {
            let telemetry: Telemetry = self.state.telemetry.snapshot();
            let controls = self.state.controls.snapshot();
            let game_running = game_listener_running(self.state.session.read().listener.as_deref());
            let config = self.state.config.read();
            let profile = self.state.profile.read();
            let ranges = &profile.tune.max_telemetry_vars;
            openrigcue_effects::accessories::dispatcher::HapticStage {
                telemetry,
                enabled: enable_hapticr(config.settings()),
                switches: HapticSwitches {
                    test_mode: controls.tests.haptic_test,
                    on: controls.switches.haptic,
                    game_running,
                },
                tuning: native_haptic_tuning(&profile),
                maxima: HapticMaxima {
                    surge_acceleration: ranges.surge_acceleration,
                    surge_deceleration: ranges.surge_deceleration,
                    heave: ranges.heave,
                    traction_loss: ranges.traction_loss,
                },
            }
        };
        let live_period = || native_refresh_period(&self.state, "SIM3D");
        let inputs = Sim3dCycleInputs {
            telemetry: &telemetry,
            wind,
            wind_tuning: &wind_tuning,
            sim3d_model_set: sim3d.model != "None",
            hapticr_enabled,
            ports: [port(&sim3d.port1), port(&sim3d.port2), port(&sim3d.port3), port(&sim3d.port4)],
            switches: Sim3dSwitches {
                test_port: controls.tests.rumble_test,
                on: controls.switches.sim3d,
                game_running,
            },
            tuning: &tuning,
            maxima: &sim3d_maxima,
            haptic_switches: HapticSwitches {
                test_mode: controls.tests.haptic_test,
                on: controls.switches.haptic,
                game_running,
            },
            haptic_tuning: &haptic,
            haptic_maxima: &haptic_maxima,
            haptic_reread: Some(&haptic_reread),
            period: self.period(sim3d.refresh_rate),
            live_period: Some(&live_period),
        };
        cycle(&inputs)
    }

    fn belt(&self, cycle: &mut dyn FnMut(&BeltCycleInputs<'_>) -> Option<Duration>) -> Option<Duration> {
        self.sync_belt_switches();
        let telemetry: Telemetry = self.state.telemetry.snapshot();
        let (tuning, maxima, calibration, period, native_profile, native_settings) = {
            let config = self.state.config.read();
            let settings = config.settings();
            let profile = self.state.profile.read();
            let ranges = &profile.tune.max_telemetry_vars;
            (
                belt_tuning(&profile.tune),
                BeltMaxima {
                    surge_acceleration: ranges.surge_acceleration,
                    surge_deceleration: ranges.surge_deceleration,
                    heave: ranges.heave,
                    sway: ranges.sway,
                },
                BeltCalibration {
                    power: py_int(settings.belt.calibration_factor),
                    retraction: py_int(settings.belt.calibration_retraction),
                },
                self.period(settings.belt.refresh_rate),
                profile.native_tune(),
                openrigcue_model::native_value::LegacyValue::Dict(settings.native_snapshot()),
            )
        };
        let live_period = || native_refresh_period(&self.state, "BELT_TENSIONER");
        let inputs = BeltCycleInputs {
            telemetry: &telemetry,
            tuning: &tuning,
            maxima: &maxima,
            calibration: &calibration,
            native_profile: Some(&native_profile),
            native_settings: Some(&native_settings),
            period,
            live_period: Some(&live_period),
        };
        let was_on = self.state.controls.snapshot().switches.belt;
        let pause = cycle(&inputs);
        // A failed calibration switches the belt and its test off for everyone, not only for the driver.
        let still_on = self.accessories.belt.lock().unwrap_or_else(std::sync::PoisonError::into_inner).switches.on;
        if was_on && !still_on {
            let mut controls = self.state.controls.write();
            controls.switches.belt = false;
            controls.tests.belt_test = false;
        }
        pause
    }

    fn iflag(&self, cycle: &mut IFlagCycle<'_>) -> Option<Duration> {
        let telemetry: Telemetry = self.state.telemetry.snapshot();
        let controls = self.state.controls.snapshot();
        let shift_light = f64::from(u8::from(self.state.session.read().shift_light));
        let settings = {
            let config = self.state.config.read();
            let profile = self.state.profile.read();
            native_iflag_settings(config.settings(), &profile)
        };
        let inputs = IFlagInputs {
            gear: telemetry.get_assigned("gear").unwrap_or(11.0),
            native_gear: telemetry.native_value("gear").cloned(),
            rpm: telemetry.get_assigned("rpm").unwrap_or(0.0),
            max_rpm: telemetry.get_assigned("max_rpm").unwrap_or(0.0),
            flag: telemetry.get_assigned("flag").unwrap_or(0.0),
            spotter_left: telemetry.get_assigned("spotter_left").unwrap_or(0.0),
            spotter_right: telemetry.get_assigned("spotter_right").unwrap_or(0.0),
            shift_light,
            test: controls.tests.iflag_test,
            on: controls.switches.iflag,
            native: Some(openrigcue_effects::accessories::iflag::NativeIFlagTelemetry {
                rpm: native_channel(&telemetry, "rpm"),
                max_rpm: native_channel(&telemetry, "max_rpm"),
                flag: native_channel(&telemetry, "flag"),
                spotter_left: native_channel(&telemetry, "spotter_left"),
                spotter_right: native_channel(&telemetry, "spotter_right"),
            }),
        };
        let reread = || {
            let config = self.state.config.read();
            let profile = self.state.profile.read();
            native_iflag_settings(config.settings(), &profile)
        };
        let live_period = || native_refresh_period(&self.state, "IFLAG");
        cycle(&settings, &inputs, &live_period, Some(&reread))
    }

    fn compensation(
        &self,
        cycle: &mut dyn FnMut(&CompensationInputs<'_>) -> Result<Duration, CompensationError>,
    ) -> Result<Duration, CompensationError> {
        let result = self.with_compensation_inputs(|inputs| cycle(inputs));
        if self.vr.as_ref().is_none_or(|vr| vr.settings().srs_export) {
            self.write_pose();
        }
        result
    }

    fn serial_event_wait(&self) -> Option<Duration> {
        let model = self.state.config.read().settings().motion.model.clone();
        openrigcue_effects::accessories::dispatcher::serial_event_wait_timeout(model_is_serial(&model))
    }

    /// One connection scan pass after its wait: step 2 (the motion connect), the accessory steps 3-6, then
    /// step 7 (the motion port check, after the accessory scans and their port-loss check).
    fn motion_connect(&self) {
        let claimed = self.claimed_for_motion();
        self.motion.connect_step(&self.state, claimed);
    }

    fn scan(&self, pass: &mut ScanPass<'_>) -> Result<(), ScanError> {
        self.motion_connect();
        let motion_ports = self.motion.ports();
        let config = || scan_config(self.state.config.read().settings());
        let ports = SystemPorts;
        let mut memory = self.memory.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let avrdude_log = openrigcue_effects::accessories::firmware::log_path(&memory.documents().unwrap_or_default());
        let mut avrdude = SystemAvrdude::default();
        let translate = |text: &str| self.translate(text);
        let mut env = ScanEnvironment {
            ports: &ports,
            opener: &ports,
            clock: Arc::new(SystemClock) as Arc<dyn Clock>,
            memory: &mut *memory,
            avrdude: &mut avrdude,
            motion_ports: &motion_ports,
            installation: Arc::clone(&self.installation),
            native_installation: Some(Arc::clone(&self.native_installation)),
            translate: &translate,
            avrdude_log,
            belt_watchdog: Arc::new(BeltSlotWatchdog(Arc::downgrade(&self.accessories.belt))),
        };
        let scan_result = pass(&mut env, &config);
        drop(env);
        drop(memory);
        let scan_result = scan_result
            .and_then(|()| self.motion.check_ports(&self.state).map_err(|e| ScanError::Motion(e.to_string())));
        crate::device_access::check(&self.state);
        scan_result
    }
}

/// `APP.enable_hapticr` as a boolean: the HaptiCR switch, which a configuration migration sets to `no`; `false`
/// while the configuration holds no such key.
pub fn enable_hapticr(settings: &Settings) -> bool {
    // The stored value through the lenient boolean parse (text such as 'yes' is true); a missing key or a
    // value the parse rejects is an error there, which skips the HaptiCR stream as a false switch does.
    let raw = openrigcue_model::native_value::LegacyValue::Dict(settings.native_snapshot());
    native_path(&raw, &["APP", "enable_hapticr"])
        .ok()
        .and_then(|value| native_str2bool::<NativeCompensationError>(&value).ok())
        .unwrap_or(false)
}

/// The search settings of the connection scan.
pub fn scan_config(settings: &Settings) -> ScanConfig {
    let search = |enabled: bool, port: &str| DeviceSearch { enabled, com_port: port.to_owned() };
    ScanConfig {
        allowed: AllowedPorts::parse(&settings.app.allowed_serial_ports.join(",")),
        intellibox: search(settings.wind.auto_search, &settings.wind.serial_port),
        belt: search(settings.belt.auto_search, &settings.belt.serial_port),
        sim3d: search(settings.sim3d.auto_search, &settings.sim3d.serial_port),
        sim3d_model_set: settings.sim3d.model != "None",
        hapticr: search(settings.hapticr.auto_search, &settings.hapticr.serial_port),
        hapticr_enabled: enable_hapticr(settings),
        iflag: search(settings.iflag.auto_search, &settings.iflag.serial_port),
        imu: search(settings.compensation.auto_search, &settings.compensation.serial_port),
        imu_sensor_mode: settings.compensation.sensor == CompensationSensor::Witmotion,
    }
}

/// Starts the motion-compensation CSV log on six-actuator rigs, when the compensation thread starts.
pub fn start_pose_log(accessories: &Accessories, model: &str, documents: &Path) {
    let started = chrono::Local::now().naive_local();
    if let Some(log) =
        openrigcue_effects::accessories::compensation::start_log(RigModel::from_model(model), Some(documents), started)
    {
        accessories.attach_pose_log(log);
    }
}

/// The scan wake of the connection scan: with `enable_event_driven_device_scan` a udev watcher reports device
/// changes to the scan trigger, which starts raised so the first pass runs at once; otherwise a scan every second.
///
/// A watcher that cannot start is logged and the scan still waits for device events.
pub fn scan_wake(settings: &Settings, stop: Arc<AtomicBool>) -> openrigcue_effects::accessories::dispatcher::ScanWake {
    use openrigcue_effects::accessories::dispatcher::ScanWake;
    if !settings.features.event_driven_device_scan {
        return ScanWake::EverySecond;
    }
    let trigger = primed_scan_trigger();
    if let Err(error) = openrigcue_effects::accessories::serial_events::watch_udev(Arc::clone(&trigger), stop) {
        tracing::error!(%error, "usb_device_monitor: the device event monitor did not start");
    }
    ScanWake::OnSerialEvents(trigger)
}

/// The connection scan event, already raised, so the first pass runs at start-up and finds the devices
/// that are already plugged in.
fn primed_scan_trigger() -> Arc<openrigcue_effects::accessories::serial_events::ScanTrigger> {
    let trigger = Arc::new(openrigcue_effects::accessories::serial_events::ScanTrigger::new());
    trigger.raise();
    trigger
}

/// The view of the accessories the Hardware page shows.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AccessoryStatus {
    pub intellibox: String,
    pub intellibox_port: String,
    pub belt: String,
    pub belt_port: String,
    pub hapticr: String,
    pub sim3d: String,
    pub iflag: String,
    pub compensation: String,
    pub compensation_port: String,
    /// The Intellibox model and version (-1 until identified).
    pub intellibox_model: i64,
    pub intellibox_version: i64,
    /// The model, version and serial number of the connected belt.
    pub belt_identity: Option<BeltIdentityView>,
    /// The belt homing state: 0 not calibrated, 1 calibrated, 2 requested, 3 running.
    pub belt_homing: u8,
    pub iflag_port: String,
    /// The iFlag firmware version: integer zero initially/on parse failure, then the float version.
    pub iflag_firmware: serde_json::Value,
    pub sim3d_port: String,
    pub hapticr_port: String,
    /// The HUD status of the OBD2HUD thread (`crate::hud`): `Not Connected`, `Connected` or the
    /// flashing progress.
    pub hud: String,
}

/// `belt_model`, `belt_version`, `belt_sn`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BeltIdentityView {
    pub model: i64,
    pub version: i64,
    pub serial: String,
}

/// The belt homing state as its integer code.
pub fn homing_code(homing: openrigcue_effects::accessories::belt::Homing) -> u8 {
    use openrigcue_effects::accessories::belt::Homing;
    match homing {
        Homing::NotCalibrated => 0,
        Homing::Calibrated => 1,
        Homing::Requested => 2,
        Homing::InProgress => 3,
    }
}

/// The belt slot's homing state for a homing code the UI writes (0 or 2).
pub fn homing_of(code: u8) -> openrigcue_effects::accessories::belt::Homing {
    use openrigcue_effects::accessories::belt::Homing;
    match code {
        1 => Homing::Calibrated,
        2 => Homing::Requested,
        3 => Homing::InProgress,
        _ => Homing::NotCalibrated,
    }
}

/// Each device's status and the held ports.
pub fn accessory_status(accessories: &Accessories) -> AccessoryStatus {
    let identity = accessories.belt_identity();
    AccessoryStatus {
        intellibox: accessories.connection_status(Device::Intellibox),
        intellibox_port: accessories.connection_port(Device::Intellibox),
        belt: accessories.connection_status(Device::Belt),
        belt_port: accessories.connection_port(Device::Belt),
        hapticr: accessories.connection_status(Device::HaptiCr),
        sim3d: accessories.connection_status(Device::Sim3d),
        iflag: accessories.connection_status(Device::IFlag),
        compensation: accessories.connection_status(Device::MotionCompensation),
        compensation_port: accessories.connection_port(Device::MotionCompensation),
        intellibox_model: accessories.intellibox_model(),
        intellibox_version: accessories.intellibox_version(),
        belt_identity: identity.as_ref().map(|i| BeltIdentityView {
            model: i.model,
            version: i.version,
            serial: i.serial.clone(),
        }),
        belt_homing: homing_code(accessories.belt_homing()),
        iflag_port: accessories.connection_port(Device::IFlag),
        iflag_firmware: serde_json::json!(accessories.iflag_version()),
        sim3d_port: accessories.connection_port(Device::Sim3d),
        hapticr_port: accessories.connection_port(Device::HaptiCr),
        hud: accessories.hud.status().text(),
    }
}

/// Keeps the shared state used by the API in one place.
pub type SharedAccessories = Arc<Accessories>;

/// The test the Hardware page is running (`current_test` while its buttons are disabled and the pressed one
/// reads "Testing").
static RUNNING_TEST: Mutex<Option<HardwareTest>> = Mutex::new(None);

/// The test whose button reads "Testing" while every test button is disabled; `None` when the buttons are
/// enabled and read "Test".
pub fn running_hardware_test() -> Option<HardwareTest> {
    *RUNNING_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The hardware-page "Test" buttons of wind, LEDs and tachometer: every test button is
/// disabled and the pressed one reads "Testing" ([`running_hardware_test`]); the switches go to "Always On" for
/// seven seconds, then back to what they were, and the buttons are enabled again. A press while a test runs
/// does nothing (its button is disabled); returns whether the test ran.
pub fn hardware_test(controls: &Shared<crate::runtime::Controls>, target: HardwareTest) -> bool {
    {
        let mut running = RUNNING_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if running.is_some() {
            return false;
        }
        *running = Some(target);
    }
    let previous = controls.read().switches;
    {
        let mut c = controls.write();
        match target {
            HardwareTest::Wind => {
                c.switches.wind = OutputMode::AlwaysOn;
                c.switches.wind_center = OutputMode::AlwaysOn;
            }
            HardwareTest::Led => c.switches.led = OutputMode::AlwaysOn,
            HardwareTest::Tach => c.switches.tach = OutputMode::AlwaysOn,
        }
    }
    std::thread::sleep(HARDWARE_TEST_DURATION);
    {
        let mut c = controls.write();
        match target {
            HardwareTest::Wind => {
                c.switches.wind = previous.wind;
                c.switches.wind_center = previous.wind_center;
            }
            HardwareTest::Led => c.switches.led = previous.led,
            HardwareTest::Tach => c.switches.tach = previous.tach,
        }
    }
    *RUNNING_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    true
}

/// The test lasts seven one-second sleeps.
pub const HARDWARE_TEST_DURATION: Duration = Duration::from_secs(7);

/// The outputs the hardware-page test buttons drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareTest {
    Wind,
    Led,
    Tach,
}

#[cfg(test)]
mod tests {

    use super::*;
    use openrigcue_config::tunes::FactoryTunes;

    /// Compensation pass: horizontal surge only on models whose port mapping holds the entry Surge; its position
    /// is the motion stream's value at that entry's index (none without a stream); manufacturer DOF REALITY
    /// decides the estimator.
    #[test]
    fn compensation_rig_from_the_model() {
        let rig = compensation_rig("P6", None);
        assert_eq!(rig.model, RigModel::P6);
        assert_eq!(rig.dof_reality, Some(true));
        assert!(rig.horizontal_surge.is_none());
        assert_eq!(compensation_rig("not a model", None).dof_reality, None);
        let stream = [0, 1, 2, 3, 40000, 5, 0, 0, 0, 0, 0, 0];
        let pt = compensation_rig("5 Actuators [2 Front + 2 Rear + Surge]", Some(&stream));
        let surge = pt.horizontal_surge.expect("surge actuator");
        assert_eq!(surge.position, Some(openrigcue_model::native_value::LegacyValue::Int(40000)));
        assert_eq!(
            surge.max_motor_abs,
            openrigcue_devices::motion::motion_model("5 Actuators [2 Front + 2 Rear + Surge]", false)
                .unwrap()
                .max_motor_abs
        );
        assert_eq!(pt.dof_reality, Some(false));
        assert_eq!(
            compensation_rig("5 Actuators [2 Front + 2 Rear + Surge]", None).horizontal_surge.unwrap().position,
            None
        );
    }

    #[test]
    fn native_activation_thresholds_change_fake_device_output_and_recover() {
        use crate::state::OriginalPlatform;
        use crate::store::ConfigStore;
        use openrigcue_config::settings::Configuration;
        use openrigcue_effects::accessories::{
            hapticr::HaptiCr,
            link::SerialLink,
            sim3d::{ShakeIt, Sim3d, Sim3dFans, Sim3dSwitches},
        };
        use openrigcue_model::native_value::LegacyValue;
        #[derive(Clone, Default)]
        struct Wire(Arc<Mutex<Vec<u8>>>);
        impl Wire {
            fn take_written(&self) -> Vec<u8> {
                std::mem::take(&mut *self.0.lock().unwrap())
            }
        }
        impl SerialLink for Wire {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend(bytes);
                Ok(bytes.len())
            }
            fn read_byte(&mut self) -> std::io::Result<Option<u8>> {
                Ok(None)
            }
            fn read_available(&mut self) -> std::io::Result<Vec<u8>> {
                Ok(vec![3, 0])
            }
            fn bytes_waiting(&mut self) -> std::io::Result<usize> {
                Ok(0)
            }
            fn try_clone(&self) -> std::io::Result<Box<dyn SerialLink>> {
                Ok(Box::new(self.clone()))
            }
        }
        struct NoSleep;
        impl Clock for NoSleep {
            fn now(&self) -> std::time::Instant {
                std::time::Instant::now()
            }
            fn sleep(&self, _: Duration) {
                panic!("immediate fake reply does not wait")
            }
        }
        let state = ServiceState::new(ConfigStore::in_memory(Configuration::first_run()), OriginalPlatform::Windows);
        let mut row = LegacyValue::from(FactoryTunes::builtin().get("ac").unwrap().to_json());
        // The event controls also come from the profile row. Isolate wheel
        // slip there, including its level, rather than changing typed fallbacks.
        let switches = row.as_dict_mut().unwrap().get_mut("haptic_switch").unwrap().as_dict_mut().unwrap();
        for key in [
            "wheel_abs_lock",
            "wheel_gear",
            "wheel_engine",
            "wheel_rumble_strips",
            "wheel_surge_acceleration",
            "wheel_surge_deceleration",
            "wheel_heave",
            "wheel_traction_loss",
        ] {
            switches.insert(key, false.into());
        }
        row.as_dict_mut()
            .unwrap()
            .get_mut("haptic_effects")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .insert("wheel_wheel_slip", 9.into());
        for section in ["rumble_effects", "haptic_effects"] {
            row.as_dict_mut()
                .unwrap()
                .get_mut(section)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .insert("wheel_slip_min_activation", "30.5".into());
        }
        state.profile.write().replace_native_tune(row.clone());
        let sim_link = Wire::default();
        let haptic_link = Wire::default();
        let mut sim = Sim3d::new(ShakeIt::new(Box::new(sim_link.clone())));
        let mut haptic = HaptiCr::new(Box::new(haptic_link.clone()));
        let clock = NoSleep;
        let mut telemetry = Telemetry::off();
        telemetry.gear = 0.0;
        telemetry.wheel_slip_lf = 0.5;
        let disabled = EffectLevel { enabled: false, level: 0 };
        for expected in [127, 0] {
            if expected == 0 {
                for section in ["rumble_effects", "haptic_effects"] {
                    row.as_dict_mut()
                        .unwrap()
                        .get_mut(section)
                        .unwrap()
                        .as_dict_mut()
                        .unwrap()
                        .insert("wheel_slip_min_activation", 30.into());
                }
                state.profile.write().replace_native_tune(row.clone());
            }
            let mut sim_tune = native_sim3d_tuning(&state.profile.read());
            let seat = SeatEffects {
                wheel_slip: EffectLevel { enabled: true, level: 10 },
                rumble_strips: disabled,
                gear: disabled,
                engine: disabled,
                surge_acceleration: disabled,
                heave: disabled,
                traction_loss: disabled,
            };
            sim_tune.throttle = seat;
            sim_tune.seat = seat;
            sim_tune.clutch_gear = disabled;
            sim.send_stream(
                &telemetry,
                Sim3dFans { left: 0, center: 0, right: 0 },
                &[PortRole::Throttle; 4],
                &Sim3dSwitches { test_port: 0, on: true, game_running: true },
                &sim_tune,
                &Sim3dMaxima { surge_acceleration: 5.0, heave: 2.0, traction_loss: 5.0 },
                &clock,
            )
            .unwrap();
            let frame = sim_link.take_written();
            assert_eq!(&frame[4..11], &[3, 86, 83, expected, expected, expected, expected]);
            let mut haptic_tune = native_haptic_tuning(&state.profile.read());
            haptic_tune.wheel_slip = EffectLevel { enabled: true, level: 9 };
            haptic_tune.abs_lock = disabled;
            haptic_tune.gear = disabled;
            haptic_tune.engine = disabled;
            haptic_tune.rumble_strips = disabled;
            haptic_tune.surge_acceleration = disabled;
            haptic_tune.surge_deceleration = disabled;
            haptic_tune.heave = disabled;
            haptic_tune.traction_loss = disabled;
            haptic
                .send_stream(
                    &telemetry,
                    &openrigcue_effects::accessories::hapticr::HapticSwitches {
                        test_mode: 0,
                        on: true,
                        game_running: true,
                    },
                    &haptic_tune,
                    &HapticMaxima { surge_acceleration: 5.0, surge_deceleration: 5.0, heave: 2.0, traction_loss: 5.0 },
                )
                .unwrap();
            let bytes: Vec<_> =
                haptic_link.take_written().into_iter().filter(|b| !matches!(*b, b',' | b';' | b'/')).collect();
            assert_eq!(bytes, vec![b'2', expected, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
    }

    /// LED settings: segment codes; the named colours keep the order `load_hex_colors` loaded, the "Always On"
    /// colour follows `LED.model` as it is now.
    #[test]
    fn led_configuration() {
        let mut leds = LedSettings::default();
        let config = led_config(&leds, Some(LedByteOrder::Rgb));
        assert_eq!(config.segments[0].kind, SegmentType::Rpm);
        assert_eq!(config.led_count, i64::from(leds.nbr_leds));
        assert_eq!(config.byte_order, Some(LedByteOrder::Rgb));
        assert_eq!(config.always_on_order, Some(LedByteOrder::Rgb));
        leds.model = "GRB".into();
        let accessories = Accessories::new(std::time::Instant::now());
        let config = led_config(&leds, accessories.hex_colors());
        assert_eq!((config.byte_order, config.always_on_order), (Some(LedByteOrder::Rgb), Some(LedByteOrder::Grb)));
        accessories.load_hex_colors(&leds.model);
        assert_eq!(led_config(&leds, accessories.hex_colors()).byte_order, Some(LedByteOrder::Grb));
        leds.model = "BGR".into();
        assert_eq!(led_config(&leds, None).always_on_order, None);
    }

    /// The port cache: the `com_port` entry of each device and the Intellibox `com_port`, stored at once and recalled
    /// after a reload of the cache file.
    #[test]
    fn port_cache_persists() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("metadata.db");
        let mut cache = PortCache::open(&path, None).unwrap();
        assert_eq!(cache.recall(Device::Belt), None);
        cache.remember(Device::Belt, "/dev/ttyACM3");
        cache.remember(Device::MotionCompensation, "/dev/ttyUSB0");
        cache.remember(Device::Intellibox, "/dev/ttyUSB1");
        use openrigcue_model::native_value::LegacyValue;
        let table = openrigcue_config::import::sqlitedict::read_table(&path, "cache").unwrap();
        let ports = table.get("com_port").unwrap().as_dict().unwrap();
        assert_eq!(ports.get("belt"), Some(&LegacyValue::Str("/dev/ttyACM3".into())));
        assert_eq!(ports.get("mc"), Some(&LegacyValue::Str("/dev/ttyUSB0".into())));
        assert_eq!(
            table.get("intellibox").unwrap().as_dict().unwrap().get("com_port"),
            Some(&LegacyValue::Str("/dev/ttyUSB1".into()))
        );
        assert!(!tmp.path().join(PORT_CACHE_FILE).exists());
        let reloaded = PortCache::open(&path, None).unwrap();
        assert_eq!(reloaded.recall(Device::Belt).as_deref(), Some("/dev/ttyACM3"));
        assert_eq!(reloaded.recall(Device::Intellibox).as_deref(), Some("/dev/ttyUSB1"));
        assert_eq!(reloaded.recall(Device::Sim3d), None);
        assert_eq!(reloaded.documents().as_deref(), Some(tmp.path()));
    }

    /// The pose file keeps its inode and holds exactly the latest bytes.
    #[test]
    fn pose_file_is_written_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(POSE_EXPORT_FILE);
        write_in_place(&path, &[1; 48]).unwrap();
        use std::os::unix::fs::MetadataExt;
        let inode = std::fs::metadata(&path).unwrap().ino();
        write_in_place(&path, &[2; 8]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), vec![2; 8]);
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    }
}
