//! The motion inputs (configuration, tune and runtime values), built from the typed
//! settings: the cueing settings and tune, and every motion driver's settings.

use openrigcue_config::settings::Settings;
use openrigcue_config::tunes::{AxisSource, Tune};
use openrigcue_cueing::{
    Axis, ClipFactors, Effects, LowSpeedSmoothing, MainActuatorShares, Manufacturer, ManufacturerSettings,
    MotionSettings, MotionTune, PerAxis, RotationInput, SliderMap, TelemetryMaxima, TractionLossAutoSmoothing,
};
use openrigcue_devices::motion::prosimu::ProsimuSettings;
use openrigcue_devices::motion::pt_actuator::ptamotion::PtaMotionSettings;
use openrigcue_devices::motion::pt_actuator::ptcan::PtCanSettings;
use openrigcue_devices::motion::scn6::DyadicSettings;
use openrigcue_devices::motion::simtech::SimTechSettings;
use openrigcue_devices::motion::smc3::{NativeSmc3Startup, NativeSmc3Switches, Smc3Settings};
use openrigcue_devices::motion::thanos::{NativeSpikeFilters, ThanosSettings};
use openrigcue_devices::motion::vnm::VnmSettings;
use openrigcue_devices::motion::yaw_vr::YawVrSettings;
use openrigcue_model::{
    native_value::{Dict, LegacyValue},
    Telemetry,
};

/// The integer of a configuration number: truncation toward zero.
pub fn py_int(value: f64) -> i64 {
    value.trunc() as i64
}

/// The `[MOTIONBOX] *_clip_factor` values, read once at start-up.
pub fn clip_factors(settings: &Settings) -> ClipFactors {
    let m = &settings.motion;
    ClipFactors(PerAxis::from_fn(|axis| match axis {
        Axis::Pitch => m.pitch_clip_factor,
        Axis::Roll => m.roll_clip_factor,
        Axis::Yaw => m.yaw_clip_factor,
        Axis::Sway => m.sway_clip_factor,
        Axis::Surge => m.surge_clip_factor,
        Axis::Heave => m.heave_clip_factor,
        Axis::TractionLoss => m.traction_loss_clip_factor,
        Axis::TractionLossFront => m.traction_loss_front_clip_factor,
    }))
}

/// The `[MOTIONBOX]`, `[CUSTOM_FEATURES]` and manufacturer-section values the stream path reads per frame.
pub fn motion_settings(settings: &Settings, manufacturer: Manufacturer) -> MotionSettings {
    let m = &settings.motion;
    let f = &settings.features;
    MotionSettings {
        refresh_rate: i64::from(m.refresh_rate),
        soft_crash_factor: py_int(m.soft_crash_factor),
        soft_crash_enabled: m.soft_crash_enabled,
        boost_multiplier: m.boost_multiplier,
        sway_curving_factor: m.sway_curving_factor,
        surge_curving_factor: m.surge_curving_factor,
        low_speed_smoothing: LowSpeedSmoothing {
            enabled: m.auto_smoothing_low_speed,
            below_speed: m.auto_smoothing_speed,
            window: py_int(m.auto_smoothing_slider),
        },
        gear_smoothing_min_delta: py_int(m.gear_smoothing_min_delta),
        overall_smoothing_map: SliderMap {
            min: py_int(m.overall_smoothing_map_min_slider),
            max: py_int(m.overall_smoothing_map_max_slider),
        },
        legacy_gear_smoothing: f.legacy_gear_smoothing,
        traction_loss_auto_smoothing: TractionLossAutoSmoothing {
            mode: i64::from(f.dams_front_traction_loss_mode),
            max_window: py_int(f.dams_traction_loss_max_auto_smoothing),
            max_speed_kmh: f.dams_traction_loss_auto_smoothing_max_speed_kmh,
        },
        manufacturer: manufacturer_settings(settings, manufacturer),
    }
}

/// The manufacturer's section: smoothing, soft-crash and boost thresholds and the soft start/stop values.
fn manufacturer_settings(settings: &Settings, manufacturer: Manufacturer) -> ManufacturerSettings {
    let section = |smoothing: f64, crash: f64, boost: f64, factor: f64, timer: f64| ManufacturerSettings {
        smoothing_threshold: Some(smoothing),
        soft_crash_threshold: Some(crash),
        boost_threshold: Some(boost),
        soft_start_stop_factor: Some(py_int(factor)),
        soft_start_stop_timer: Some(py_int(timer)),
    };
    match manufacturer {
        Manufacturer::None => ManufacturerSettings::for_manufacturer(Manufacturer::None),
        Manufacturer::DofReality => {
            let s = &settings.dof_reality;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::YawVr => {
            let s = &settings.yaw_vr;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::Prosimu => {
            let s = &settings.prosimu;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::PtActuator => {
            let s = &settings.pt_actuator;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::Thanos => {
            let s = &settings.thanos;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::VnmSimulation => {
            let s = &settings.vnm;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
        Manufacturer::SimTechRevolution => {
            let s = &settings.simtech;
            section(
                s.smoothing_threshold,
                s.soft_crash_threshold,
                s.boost_threshold,
                s.soft_start_stop_factor,
                s.soft_start_stop_timer,
            )
        }
    }
}

/// The motion keys of the active tune.
pub fn motion_tune(tune: &Tune) -> MotionTune {
    let e = &tune.motion_effects;
    let s = &tune.motion_switch;
    let r = &tune.max_telemetry_vars;
    let smoothing = &tune.motion_effect_smoothing_factor;
    MotionTune {
        effects: Effects {
            pitch: e.pitch,
            roll: e.roll,
            yaw: e.yaw,
            sway: e.sway,
            surge_acceleration: e.surge_acceleration,
            surge_deceleration: e.surge_deceleration,
            heave: e.heave,
            traction_loss: e.traction_loss,
            traction_loss_front: e.traction_loss_front,
            wheel_slip: e.wheel_slip,
            rumble_strips: e.rumble_strips,
            afterburner: e.afterburner,
            cannon_firing: e.cannon_firing,
            landing_gear: e.landing_gear,
            missile_firing: e.missile_firing,
            canopy: e.canopy,
            engine: e.engine,
            abs_lock: e.abs_lock,
        },
        switches: Effects {
            pitch: s.pitch,
            roll: s.roll,
            yaw: s.yaw,
            sway: s.sway,
            surge_acceleration: s.surge_acceleration,
            surge_deceleration: s.surge_deceleration,
            heave: s.heave,
            traction_loss: s.traction_loss,
            traction_loss_front: s.traction_loss_front,
            wheel_slip: s.wheel_slip,
            rumble_strips: s.rumble_strips,
            afterburner: s.afterburner,
            cannon_firing: s.cannon_firing,
            landing_gear: s.landing_gear,
            missile_firing: s.missile_firing,
            canopy: s.canopy,
            engine: s.engine,
            abs_lock: s.abs_lock,
        },
        pitch_input: rotation_input(e.pitch_type),
        roll_input: rotation_input(e.roll_type),
        maxima: TelemetryMaxima {
            pitch: r.pitch,
            roll: r.roll,
            yaw: r.yaw,
            sway: r.sway,
            heave: r.heave,
            traction_loss: r.traction_loss,
            traction_loss_front: r.traction_loss_front,
            surge_acceleration: r.surge_acceleration,
            surge_deceleration: r.surge_deceleration,
            pitch_rate: r.pitch_rate,
            roll_rate: r.roll_rate,
        },
        smoothing_factor: tune.motion_smoothing_factor,
        boost_factor: tune.motion_boost_factor,
        effect_smoothing: PerAxis::from_fn(|axis| match axis {
            Axis::Pitch => smoothing.pitch,
            Axis::Roll => smoothing.roll,
            Axis::Yaw => smoothing.yaw,
            Axis::Sway => smoothing.sway,
            Axis::Surge => smoothing.surge,
            Axis::Heave => smoothing.heave,
            Axis::TractionLoss => smoothing.traction_loss,
            Axis::TractionLossFront => smoothing.traction_loss_front,
        }),
        max_power: tune.motion_max_power,
        max_horizontal: tune.motion_max_horizontal,
        min_traction_loss_activation: tune.min_traction_loss_activation,
        min_traction_loss_front_activation: tune.min_traction_loss_front_activation,
        enhanced_gforces: tune.motion_enhanced_gforces != 0,
        belt_tensioner: tune.motion_belt_tensioner,
        main_actuator_shares: MainActuatorShares {
            sway: tune.motion_main_actuators_sway,
            surge: tune.motion_main_actuators_surge,
            traction_loss: tune.motion_main_actuators_traction_loss,
            traction_loss_front: tune.motion_main_actuators_traction_loss_front,
        },
        gear_smoothing_factor: py_int(tune.gear_smoothing_factor),
    }
}

/// `motion_effects.pitch_type` / `roll_type`: missing or `angle` reads the angle, anything else the rate.
fn rotation_input(source: Option<AxisSource>) -> RotationInput {
    match source {
        None | Some(AxisSource::Angle) => RotationInput::Angle,
        Some(AxisSource::Rate) => RotationInput::Rate,
    }
}

/// Runtime values some drivers read on every call (the runtime state and the telemetry).
#[derive(Debug, Clone)]
pub struct DriverRuntime<'a> {
    /// The running game (`'none'` when idle).
    pub game_running: &'a str,
    /// The running listener (`'none'` when idle).
    pub listener_running: &'a str,
    /// Whether the full-rate motion test runs.
    pub motion_test: bool,
    /// Whether the motion switch is on.
    pub motion_switch: bool,
    /// Whether a motion error is set.
    pub motion_error: bool,
    pub telemetry: &'a Telemetry,
    /// The tune fields the SimTech driver reads, as stored, or the tune's malformed root value.
    pub simtech_tune: LegacyValue,
}

/// `[DOF REALITY]` and `[MOTIONBOX]` values of the SMC3 driver, under the Windows rules:
/// no pre-connection reset, ports opened exclusively.
pub fn smc3_settings(settings: &Settings) -> Smc3Settings {
    smc3_settings_with_native(settings, &settings.native_snapshot())
}

pub(super) fn smc3_settings_with_native(settings: &Settings, native: &Dict) -> Smc3Settings {
    use openrigcue_model::native_value::LegacyValue;
    let d = &settings.dof_reality;
    let resolution =
        |key: &str| match native.get("DOF REALITY").and_then(LegacyValue::as_dict).and_then(|section| section.get(key))
        {
            Some(LegacyValue::Str(text)) => text.clone(),
            Some(LegacyValue::Bytes(bytes)) if bytes.is_ascii() => String::from_utf8(bytes.clone()).expect("ASCII"),
            value => value.and_then(LegacyValue::py_int).map(|value| value.to_string()).unwrap_or_default(),
        };
    Smc3Settings {
        runtime: Default::default(),
        native_startup: Some(native_smc3_startup(native, settings.motion.reaction_speed)),
        native_reaction_speed: Some(native_setting_value(native, "MOTIONBOX", "reaction_speed").cloned()),
        native_switches: Some(NativeSmc3Switches {
            enable_debug: native_setting_boolean(native, "MOTIONBOX", "enable_debug"),
            update_kp: native_setting_boolean(native, "DOF REALITY", "update_kp"),
        }),
        enable_debug: settings.motion.debug,
        reaction_speed: settings.motion.reaction_speed,
        update_kp: d.update_kp,
        left_controller_com_port: d.left_serial_port.clone(),
        right_controller_com_port: d.right_serial_port.clone(),
        left_controller_resolution: resolution("left_controller_resolution"),
        right_controller_resolution: resolution("right_controller_resolution"),
        left_debug_port: d.left_debug_port,
        right_debug_port: d.right_debug_port,
        pre_connection_reset: false,
        exclusive_open: true,
    }
}

/// The SMC3 driver's start-up values. The second argument (the typed reaction speed)
/// is unused; every value is converted as an integer of any width.
pub(super) fn native_smc3_startup(config: &Dict, _typed_reaction: i64) -> Result<NativeSmc3Startup, String> {
    let frame = |line, error| {
        format!(
        "Traceback (most recent call last):\n  File \"backend/controllers/motion_helpers.py\", line 16, in init backend.controllers.motion_helpers\n  File \"backend/controllers/smc3.py\", line {line}, in init backend.controllers.smc3\n{error}\n"
    )
    };
    // The `DOF REALITY` port as an integer of any width; a port outside 0..=65535 is a valid integer whose
    // later send fails where it is used.
    let port = |key| -> Result<Option<u16>, String> {
        let value = native_setting_value(config, "DOF REALITY", key)?;
        let port = openrigcue_devices::motion::native::to_bigint(value).map_err(|e| e.to_string())?;
        Ok(u16::try_from(port).ok())
    };
    let left = port("left_debug_port").map_err(|error| frame(26, error))?;
    let right = port("right_debug_port").map_err(|error| frame(27, error))?;
    // The previous reaction speed starts as `MOTIONBOX.reaction_speed` + 20, at any width.
    let reaction = native_setting_value(config, "MOTIONBOX", "reaction_speed")
        .and_then(|raw| openrigcue_devices::motion::native::to_bigint(raw).map_err(|e| e.to_string()))
        .map_err(|error| frame(785, error))?;
    Ok(NativeSmc3Startup { debug_ports: [left, right], previous_kp: reaction + 20 })
}

/// `[MOTION_COMPENSATION] vertical_actuators_stroke` as an integer.
fn compensation_stroke(settings: &Settings) -> i64 {
    py_int(settings.compensation.actuator_vertical_stroke)
}

/// The values the PROSIMU PRS200 drivers read.
pub fn prosimu_settings(settings: &Settings) -> ProsimuSettings {
    prosimu_settings_with_native(settings, &settings.native_snapshot())
}

pub(super) fn prosimu_settings_with_native(settings: &Settings, native: &Dict) -> ProsimuSettings {
    ProsimuSettings {
        runtime: Default::default(),
        model: native_setting_value(native, "MOTIONBOX", "model").cloned(),
        port1: native_setting_value(native, "PROSIMU", "prs200_com_port1").cloned(),
        port2: native_setting_value(native, "PROSIMU", "prs200_com_port2").cloned(),
        firmware: native_setting_value(native, "PROSIMU", "prs200_firmware").cloned(),
        enable_dyadic_tl: native_setting_boolean(native, "PROSIMU", "enable_dyatic_tl"),
        invert_tl: native_setting_boolean(native, "PROSIMU", "invert_tl"),
        reaction_speed: native_setting_value(native, "MOTIONBOX", "reaction_speed").cloned(),
        vertical_stroke_mm: native_setting_value(native, "MOTION_COMPENSATION", "vertical_actuators_stroke").cloned(),
        axis_assignment: settings.motion.motor_axes.clone(),
    }
}

/// The values the SCN6 Dyadic drivers read. Required first-frame lookups/conversions retain their errors
/// until the driver reaches that read; migrations do not create these two keys.
pub fn dyadic_settings(settings: &Settings) -> DyadicSettings {
    dyadic_settings_with_native(settings, &settings.native_snapshot())
}

pub(super) fn dyadic_settings_with_native(settings: &Settings, native: &Dict) -> DyadicSettings {
    let p = &settings.prosimu;
    DyadicSettings {
        runtime: Default::default(),
        invert_tl: p.invert_traction_loss,
        reaction_speed: settings.motion.reaction_speed,
        native_reaction_speed: Some(native_setting_value(native, "MOTIONBOX", "reaction_speed").cloned()),
        post_homing_speed: i64::from(p.post_homing_speed),
        post_homing_speed_timeout: py_int(p.post_homing_speed_timeout),
        simtech_scn6_speed: native_setting_value(native, "SIMTECHREVOLUTION", "scn6_speed").cloned(),
        simtech_scn6_acceleration: native_setting_value(native, "SIMTECHREVOLUTION", "scn6_acceleration").cloned(),
        axis_assignment: settings.motion.motor_axes.clone(),
    }
}

fn native_field<'a>(document: &'a LegacyValue, key: &str) -> Result<&'a LegacyValue, String> {
    document.item(key).map_err(|detail| {
        let class = if document.as_dict().is_some() { "KeyError" } else { "TypeError" };
        format!("{class}: {detail}")
    })
}

fn native_setting_section<'a>(config: &'a Dict, section: &str) -> Result<&'a LegacyValue, String> {
    config.get(section).ok_or_else(|| format!("KeyError: {}", openrigcue_model::python_repr::repr_str(section)))
}

fn native_setting_value<'a>(config: &'a Dict, section: &str, key: &str) -> Result<&'a LegacyValue, String> {
    native_field(native_setting_section(config, section)?, key)
}

fn native_setting_boolean(config: &Dict, section: &str, key: &str) -> Result<bool, String> {
    let value = native_setting_value(config, section, key)?;
    openrigcue_cueing::str2bool(&openrigcue_cueing::PyValue::from(value))
        .map_err(|error| format!("{}: {}", error.exception().name(), error.message()))
}

/// The values the Thanos driver reads from its manufacturer's section (THANOS, or PT-ACTUATOR for the PT models
/// it drives), `MOTION_COMPENSATION`, the tune and the runtime state.
pub fn thanos_settings(
    settings: &Settings,
    manufacturer: &str,
    tune: &Tune,
    runtime: &DriverRuntime<'_>,
) -> ThanosSettings {
    let (com_port, spike_filter, reverse) = if manufacturer == "PT-ACTUATOR" {
        let p = &settings.pt_actuator;
        (
            p.thanos_serial_port.clone(),
            p.spike_filter,
            [
                p.reverse_controller_port_5,
                p.reverse_controller_port_6,
                p.reverse_controller_port_7,
                p.reverse_controller_port_8,
            ],
        )
    } else {
        let t = &settings.thanos;
        (
            t.serial_port.clone(),
            t.spike_filter,
            [
                t.reverse_controller_port_5,
                t.reverse_controller_port_6,
                t.reverse_controller_port_7,
                t.reverse_controller_port_8,
            ],
        )
    };
    let native = settings.native_snapshot();
    ThanosSettings {
        runtime: Default::default(),
        section: if manufacturer == "PT-ACTUATOR" { "PT-ACTUATOR" } else { "THANOS" }.into(),
        com_port,
        send_spike_filter: spike_filter,
        native_send_spike_filter: Some(native_thanos_filter(&native, manufacturer)),
        reverse_ports: reverse,
        native_reverse_ports: Some(std::array::from_fn(|index| {
            let section = if manufacturer == "PT-ACTUATOR" { "PT-ACTUATOR" } else { "THANOS" };
            native_setting_boolean(&native, section, &format!("reverse_controller_port_{}", index + 5))
        })),
        compensation_stroke_mm: compensation_stroke(settings),
        native_compensation_stroke_mm: Some(
            native_setting_value(&native, "MOTION_COMPENSATION", "vertical_actuators_stroke").cloned(),
        ),
        spike_filter_horizontal: tune.thanos_spike_filter_horizontal,
        spike_filter_vertical: tune.thanos_spike_filter_vertical,
        native_spike_filters: None,
        test_mode: runtime.motion_test,
        no_game_running: runtime.game_running == "none",
    }
}

pub(super) fn thanos_settings_with_native_profile(
    settings: &Settings,
    manufacturer: &str,
    tune: &Tune,
    runtime: &DriverRuntime<'_>,
    profile: &LegacyValue,
) -> ThanosSettings {
    let mut converted = thanos_settings(settings, manufacturer, tune, runtime);
    let values = (|| {
        Ok([
            native_field(profile, "thanos_spike_filter_horizontal")?.clone(),
            native_field(profile, "thanos_spike_filter_vertical")?.clone(),
        ])
    })();
    converted.native_spike_filters = Some(NativeSpikeFilters { values });
    converted
}

/// One section of the live settings tree, resolved one level, as the one-section dictionary the lookups
/// above take (a missing section is an error here).
fn live_section(tree: &LegacyValue, section: &str) -> Result<Dict, String> {
    let fields = tree.lookup_owned(&LegacyValue::from(section))?.resolved();
    let mut config = Dict::new();
    config.insert(section, fields);
    Ok(config)
}

/// One setting read from the live tree now.
pub(super) fn live_setting_value(tree: &LegacyValue, section: &str, key: &str) -> Result<LegacyValue, String> {
    native_setting_value(&live_section(tree, section)?, section, key).cloned()
}

/// One boolean setting read from the live tree now.
pub(super) fn live_setting_boolean(tree: &LegacyValue, section: &str, key: &str) -> Result<bool, String> {
    native_setting_boolean(&live_section(tree, section)?, section, key)
}

/// The Thanos/Actuon spike-filter switch of `section` read from the live tree now.
pub(super) fn live_thanos_filter(tree: &LegacyValue, section: &str) -> Result<bool, String> {
    native_thanos_filter(&live_section(tree, section)?, section)
}

fn native_thanos_filter(config: &Dict, manufacturer: &str) -> Result<bool, String> {
    let section = if manufacturer == "PT-ACTUATOR" { "PT-ACTUATOR" } else { "THANOS" };
    let fields = native_setting_section(config, section)?;
    let fallback = LegacyValue::from("yes");
    let selected = match fields {
        LegacyValue::Dict(fields) => {
            fields.get("filter").or_else(|| fields.get("send_spike_filter")).unwrap_or(&fallback)
        }
        LegacyValue::Bytes(_) => return Err("TypeError: a bytes-like object is required, not 'str'".into()),
        LegacyValue::Str(value) => {
            if value.contains("filter") {
                return Err("TypeError: string indices must be integers, not 'str'".into());
            }
            return Err("AttributeError: 'str' object has no attribute 'get'".into());
        }
        LegacyValue::List(values) | LegacyValue::Tuple(values) | LegacyValue::Set(values) => {
            if values.iter().any(|value| matches!(value, LegacyValue::Str(value) if value == "filter")) {
                return Err(format!("TypeError: {}", fields.item("filter").unwrap_err()));
            }
            return Err(format!("AttributeError: '{}' object has no attribute 'get'", fields.type_name()));
        }
        value => return Err(format!("TypeError: argument of type '{}' is not iterable", value.type_name())),
    };
    openrigcue_cueing::str2bool(&openrigcue_cueing::PyValue::from(selected))
        .map_err(|error| format!("{}: {}", error.exception().name(), error.message()))
}

/// The values the Yaw VR driver reads.
pub fn yaw_vr_settings(settings: &Settings, tune: &Tune, runtime: &DriverRuntime<'_>) -> YawVrSettings {
    yaw_vr_settings_with_native(settings, &settings.native_snapshot(), tune, runtime)
}

pub(super) fn yaw_vr_settings_with_native(
    settings: &Settings,
    native: &Dict,
    tune: &Tune,
    runtime: &DriverRuntime<'_>,
) -> YawVrSettings {
    let y = &settings.yaw_vr;
    let t = runtime.telemetry;
    let yaw = native
        .get("MOTION_COMPENSATION")
        .and_then(LegacyValue::as_dict)
        .and_then(|section| section.get("yaw"))
        .and_then(LegacyValue::as_dict);
    let native_compensation = openrigcue_devices::motion::yaw_vr::NativeYawCompensation {
        reverse: yaw.and_then(|yaw| yaw.get("reverse")).map(LegacyValue::is_truthy),
        offset: yaw
            .and_then(|yaw| yaw.get("offset"))
            .and_then(|value| openrigcue_cueing::PyValue::from(value).to_float().ok()),
    };
    YawVrSettings {
        runtime: Default::default(),
        native: Some(openrigcue_devices::motion::yaw_vr::NativeYawConfig {
            udp_port: native_setting_value(native, "Yaw VR", "udp_port").cloned(),
            device_id: native_setting_value(native, "Yaw VR", "device_id").cloned(),
            auto_park: native_setting_boolean(native, "Yaw VR", "auto_park"),
            center_before_start_alert: native_setting_boolean(native, "Yaw VR", "center_before_start_alert"),
            vibration_power: native_setting_value(native, "Yaw VR", "vibration_power").cloned(),
            min_degree_null_yaw_movement: native_setting_value(native, "MOTIONBOX", "min_degree_null_yaw_movement")
                .cloned(),
        }),
        udp_port: i64::from(y.udp_port),
        device_id: y.device_id.clone(),
        auto_park: y.auto_park,
        center_before_start_alert: y.center_before_start_alert,
        disable_two_way_communication: y.disable_two_way_communication,
        sixdof_mode: y.six_dof_mode,
        vibration_power: Some(i64::from(y.vibration_power)),
        min_degree_null_yaw_movement: py_int(settings.motion.min_null_yaw_movement_degrees),
        compensation_yaw_offset: settings.compensation.yaw.offset,
        compensation_yaw_reverse: settings.compensation.yaw.reverse,
        native_compensation: Some(native_compensation),
        yaw_motion_switch: i64::from(tune.motion_switch.yaw),
        game_running: runtime.game_running.to_owned(),
        listener_running: runtime.listener_running.to_owned(),
        test_mode: runtime.motion_test,
        yaw_angle: t.yaw_angle,
        speed: t.speed,
        max_speed: t.max_speed,
        rpm: t.rpm,
        max_rpm: t.max_rpm,
    }
}

/// The values the PT-Actuator CANBus driver reads.
pub fn pt_can_settings(settings: &Settings, runtime: &DriverRuntime<'_>) -> PtCanSettings {
    let p = &settings.pt_actuator;
    let native = settings.native_snapshot();
    // Each read in the driver converts the raw value to an integer itself.
    let raw = |section: &str, key: &str| native_setting_value(&native, section, key).cloned();
    PtCanSettings {
        runtime: Default::default(),
        pt_com_port: p.canbus_serial_port.clone(),
        baud_rate: raw("PT-ACTUATOR", "pt_com_baud_rate"),
        parking_speed: raw("PT-ACTUATOR", "parking_speed"),
        reaction_speed_map_min: raw("PT-ACTUATOR", "reaction_speed_map_min"),
        reaction_speed_map_max: raw("PT-ACTUATOR", "reaction_speed_map_max"),
        park_to_motion_speed_delay_s: raw("PT-ACTUATOR", "park_to_motion_speed_delay_s"),
        reverse_ports: [p.reverse_controller_port_5, p.reverse_controller_port_6, p.reverse_controller_port_7],
        reaction_speed: raw("MOTIONBOX", "reaction_speed"),
        compensation_stroke_mm: raw("MOTION_COMPENSATION", "vertical_actuators_stroke"),
        vehicle_speed: runtime.telemetry.speed,
        motion_test_mode: i64::from(runtime.motion_test),
        no_game_running: runtime.game_running == "none",
    }
}

/// The values the PT-Actuator UDP driver reads.
pub fn pta_motion_settings(settings: &Settings) -> PtaMotionSettings {
    PtaMotionSettings {
        runtime: Default::default(),
        udp_config: settings.pt_actuator.udp_targets.clone(),
        refresh_rate: i64::from(settings.motion.refresh_rate),
        native_refresh_rate: Some(
            native_setting_value(&settings.native_snapshot(), "MOTIONBOX", "refresh_rate").cloned(),
        ),
    }
}

/// The values the VNM driver reads.
pub fn vnm_settings(settings: &Settings) -> VnmSettings {
    let v = &settings.vnm;
    let native = settings.native_snapshot();
    VnmSettings {
        runtime: Default::default(),
        port: v.serial_port.clone(),
        reverse_ports: [
            v.reverse_controller_port_5,
            v.reverse_controller_port_6,
            v.reverse_controller_port_7,
            v.reverse_controller_port_8,
            v.reverse_controller_port_9,
        ],
        native_reverse_ports: Some(std::array::from_fn(|index| {
            native_setting_boolean(&native, "VNM SIMULATION", &format!("reverse_controller_port_{}", index + 5))
        })),
        vertical_stroke_mm: compensation_stroke(settings),
        native_vertical_stroke_mm: Some(
            native_setting_value(&native, "MOTION_COMPENSATION", "vertical_actuators_stroke").cloned(),
        ),
    }
}

/// The values the SimTech Revolution driver reads.
pub fn simtech_settings(settings: &Settings, runtime: &DriverRuntime<'_>) -> SimTechSettings {
    simtech_settings_with_native(settings, &settings.native_snapshot(), runtime)
}

pub(super) fn simtech_settings_with_native(
    settings: &Settings,
    native: &Dict,
    runtime: &DriverRuntime<'_>,
) -> SimTechSettings {
    // Each raw value is converted to an integer by the driver read that uses it.
    let setting = |section: &str, key: &str| native_setting_value(native, section, key).cloned();
    SimTechSettings {
        runtime: Default::default(),
        motion_switch_on: runtime.motion_switch,
        motion_error: runtime.motion_error,
        post_homing_speed: setting("SIMTECHREVOLUTION", "post_homing_speed"),
        post_homing_acceleration: setting("SIMTECHREVOLUTION", "post_homing_acceleration"),
        post_homing_speed_timeout: setting("SIMTECHREVOLUTION", "post_homing_speed_timeout"),
        scn6_speed: native_field(&runtime.simtech_tune, "scn6_speed").cloned(),
        scn6_acceleration: native_field(&runtime.simtech_tune, "scn6_acceleration").cloned(),
        axis_assignment: settings.motion.motor_axes.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        refresh_rate: setting("MOTIONBOX", "refresh_rate"),
        // The Windows rules apply.
        windows: true,
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use openrigcue_config::tunes::FactoryTunes;

    /// Start-up: the clip factors are the `MOTIONBOX.<axis>_clip_factor` floats,
    /// 1000 on a fresh install.
    #[test]
    fn clip_factors_from_motionbox() {
        let mut settings = Settings::default();
        assert_eq!(clip_factors(&settings), ClipFactors::default());
        settings.motion.traction_loss_front_clip_factor = 250.0;
        assert_eq!(clip_factors(&settings).0[Axis::TractionLossFront], 250.0);
    }

    /// The stream path reads `MOTIONBOX` integers and the manufacturer's section: a fresh install gives the
    /// cueing defaults of the DOF REALITY section.
    #[test]
    fn fresh_install_motion_settings_match_the_cueing_defaults() {
        let settings = Settings::default();
        let converted = motion_settings(&settings, Manufacturer::DofReality);
        assert_eq!(converted, MotionSettings::default());
    }

    /// Thanos reads its manufacturer's section: PT-ACTUATOR models use the PT-ACTUATOR com port and filter.
    #[test]
    fn thanos_section_follows_the_manufacturer() {
        let mut settings = Settings::default();
        settings.pt_actuator.thanos_serial_port = "/dev/pt".into();
        settings.thanos.serial_port = "/dev/thanos".into();
        let tune = FactoryTunes::builtin().get("emulator").unwrap().clone();
        let telemetry = Telemetry::off();
        let runtime = DriverRuntime {
            game_running: "none",
            listener_running: "none",
            motion_test: true,
            motion_switch: true,
            motion_error: false,
            telemetry: &telemetry,
            simtech_tune: LegacyValue::from(tune.to_json()),
        };
        assert_eq!(thanos_settings(&settings, "PT-ACTUATOR", &tune, &runtime).com_port, "/dev/pt");
        let thanos = thanos_settings(&settings, "THANOS", &tune, &runtime);
        assert_eq!(thanos.com_port, "/dev/thanos");
        assert!(thanos.test_mode && thanos.no_game_running);
    }
}
