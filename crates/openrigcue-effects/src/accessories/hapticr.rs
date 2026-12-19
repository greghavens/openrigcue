//! HaptiCR: four haptic motors, one per wheel, on an ESP32 driven over CmdMessenger.

use std::time::Duration;

use tracing::debug;

use openrigcue_model::native_value::{BigInt, LegacyValue};
use openrigcue_model::python_compare::native_equal;
use openrigcue_model::Telemetry;

use super::cmd_messenger::{self, Arg, CmdError, CommandSpec, Field};
use super::link::{Clock, PortLister, PortOpener, PortSettings, SerialLink};
use super::numeric::{map_clamped, DivisionByZero};
use super::open_gate::ask_identity;
use super::port_scan::{AllowedPorts, ClaimedPorts, Device, Exclusions, ScanRules};
use super::status::DeviceStatus;

use Field::{Byte as B, Text as S};

/// Command table of the HaptiCR firmware.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec { name: "who_are_you", fields: &[S] },
    CommandSpec { name: "i_am", fields: &[S, B, B, B, B, S] },
    CommandSpec { name: "send_message", fields: &[B, B, B, B, B, B, B, B, B] },
    CommandSpec { name: "received_std_message", fields: &[S, B, B, B, B, B, B, B, B, B] },
    CommandSpec { name: "received_remote_message", fields: &[S, B] },
    CommandSpec { name: "logger", fields: &[S] },
    CommandSpec { name: "gen_hash", fields: &[] },
    // Firmware command slot 7 (its firmware name); OpenRigCue never sends it.
    CommandSpec { name: "write_license_key", fields: &[S] },
    CommandSpec { name: "error", fields: &[S] },
];

const WHO_ARE_YOU: usize = 0;
const I_AM: usize = 1;
const SEND_MESSAGE: usize = 2;

/// `i_am` product byte of the HaptiCR.
const HAPTICR_PRODUCT: i64 = 7;
/// Minimum firmware version.
pub const SHIPPED_FIRMWARE: i64 = 1;
/// USB id of the ESP32 board's CH9102 bridge.
const USB_ID: &str = "1A86:55D4";
const BAUD_RATE: u32 = 115_200;
const READ_TIMEOUT: Duration = Duration::from_secs(1);
const SETTLE_TIME: Duration = Duration::from_secs(2);

/// Effect sliders are divided by this: slider 18 gives full scale.
const SLIDER_DIVIDER: i64 = 18;
/// PWM sent to the motor under test (`haptic_test_mode`).
const TEST_PWM: i64 = 250;

/// The wheels in motor order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wheel {
    FrontLeft,
    FrontRight,
    RearLeft,
    RearRight,
}

impl Wheel {
    /// The wheel codes in motor order: `lf`, `rf`, `lr`, `rr`.
    pub const ALL: [Wheel; 4] = [Wheel::FrontLeft, Wheel::FrontRight, Wheel::RearLeft, Wheel::RearRight];

    fn is_front(self) -> bool {
        matches!(self, Wheel::FrontLeft | Wheel::FrontRight)
    }
}

/// One effect's switch and slider (the tune keys `haptic_switch.wheel_<x>` and `haptic_effects.wheel_<x>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectLevel {
    pub enabled: bool,
    /// 0..20.
    pub level: i64,
}

/// HaptiCR tuning of the game profile.
#[derive(Debug, Clone, PartialEq)]
pub struct HapticTuning {
    pub wheel_slip: EffectLevel,
    pub abs_lock: EffectLevel,
    pub gear: EffectLevel,
    pub heave: EffectLevel,
    pub rumble_strips: EffectLevel,
    pub surge_acceleration: EffectLevel,
    pub surge_deceleration: EffectLevel,
    pub traction_loss: EffectLevel,
    pub engine: EffectLevel,
    /// Engine band, percent of max rpm (`rpm_start_rumble`, `rpm_start_fading`, `rpm_stop_fading`).
    pub rpm_start_rumble: i64,
    pub rpm_start_fading: i64,
    pub rpm_stop_fading: i64,
    /// Activation thresholds in percent.
    pub wheel_slip_min_activation: i64,
    pub wheel_lock_min_activation: i64,
    pub traction_loss_min_activation: i64,
    pub native_engine_rpm: Option<NativeEngineRpm>,
    pub native_engine_control: Option<NativeEngineControl>,
    /// ABS, wheel slip, rumble strips and gear, in their early-return order.
    pub native_event_controls: Option<[NativeEngineControl; 4]>,
    /// Acceleration surge, deceleration surge, heave and traction loss.
    pub native_continuous_controls: Option<[NativeEngineControl; 4]>,
    pub native_traction_maximum: Option<super::NativeTractionMaximum>,
    pub native_map_maxima: Option<super::NativeMapMaxima>,
    /// Raw profile retained until each required operation is reached.
    pub native_profile: Option<LegacyValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct NativeEngineError {
    pub class: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeEngineRpm {
    /// `rpm_start_rumble`, `rpm_start_fading` and `rpm_stop_fading` as integers of any width.
    pub start: Result<BigInt, NativeEngineError>,
    pub fade_start: Result<BigInt, NativeEngineError>,
    pub fade_end: Result<BigInt, NativeEngineError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeEngineControl {
    pub enabled: Result<bool, NativeEngineError>,
    /// The level as an integer of any width.
    pub level: Result<BigInt, NativeEngineError>,
}

impl NativeEngineControl {
    pub(crate) fn selected_level(&self) -> Result<Option<BigInt>, NativeEngineError> {
        if self.enabled.clone()? {
            self.level.clone().map(Some)
        } else {
            Ok(None)
        }
    }
}

pub(crate) enum EngineLevelError {
    Math(DivisionByZero),
    Native(NativeEngineError),
}

impl From<DivisionByZero> for EngineLevelError {
    fn from(error: DivisionByZero) -> Self {
        Self::Math(error)
    }
}

impl From<NativeEngineError> for EngineLevelError {
    fn from(error: NativeEngineError) -> Self {
        Self::Native(error)
    }
}

/// Normalisation maxima (the tune's `max_telemetry_vars`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HapticMaxima {
    pub surge_acceleration: f64,
    pub surge_deceleration: f64,
    pub heave: f64,
    pub traction_loss: f64,
}

/// What one wheel's motor sees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelInputs {
    pub abs_lock: f64,
    pub rumble_strips: f64,
    pub gear_change: bool,
    pub surge: f64,
    pub heave: f64,
    pub wheel_slip: f64,
    pub rpm: f64,
    pub max_rpm: f64,
    /// Normalised traction loss (sign selects the rear wheel).
    pub traction_loss: f64,
    /// `wheel_slip_min_activation / 25`.
    pub wheel_slip_min_activation: f64,
}

/// The engine contribution shared by HaptiCR and SIM3D: zero
/// below the start, a ramp with rpm up to the fade start, a fade from full to `floor` up to the fade end,
/// and the unscaled floor above it. The rpm percentage is clamped before band selection.
pub(crate) fn engine_level(
    rpm: f64,
    max_rpm: f64,
    slider: f64,
    divider: f64,
    start_rumble: i64,
    start_fading: i64,
    stop_fading: i64,
) -> Result<Option<f64>, DivisionByZero> {
    let rpm_perc = map_clamped(rpm, 0.0, max_rpm, 0.0, 100.0);
    engine_from_percent(rpm_perc, slider, divider, start_rumble, start_fading, stop_fading)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn engine_level_native(
    rpm: f64,
    max_rpm: f64,
    slider: f64,
    divider: f64,
    start_rumble: i64,
    start_fading: i64,
    stop_fading: i64,
) -> Result<Option<f64>, EngineLevelError> {
    engine_level(rpm, max_rpm, slider, divider, start_rumble, start_fading, stop_fading).map_err(Into::into)
}

fn engine_from_percent(
    rpm_perc: f64,
    slider: f64,
    divider: f64,
    start_rumble: i64,
    start_fading: i64,
    stop_fading: i64,
) -> Result<Option<f64>, DivisionByZero> {
    let (start, fade_start, fade_end) = (start_rumble as f64, start_fading as f64, stop_fading as f64);
    let floor = super::numeric::divide(2.0 * (100.0 - fade_end), 100.0 - fade_start)?;
    Ok(if rpm_perc < start {
        Some(0.0)
    } else if rpm_perc >= start && rpm_perc <= fade_start {
        Some(map_clamped(rpm_perc, 0.0, 100.0, 0.0, 255.0) * slider / divider)
    } else if rpm_perc > fade_start && rpm_perc <= fade_end {
        Some(map_clamped(rpm_perc, fade_end, fade_start, floor * 255.0, 255.0) * slider / divider)
    } else if rpm_perc > fade_end {
        Some(floor * 255.0)
    } else {
        None
    })
}

/// Motor level of one wheel (unclamped): ABS lock, wheel slip, rumble strips, gear change and engine return
/// early in that order; otherwise acceleration (rear) or braking (front) surge, heave and traction loss
/// (traction loss < 0 on the rear left, > 0 on the rear right) are summed.
pub fn wheel_level(
    wheel: Wheel,
    inputs: &WheelInputs,
    tuning: &HapticTuning,
    maxima: &HapticMaxima,
) -> Result<f64, HapticError> {
    wheel_level_values(wheel, inputs, tuning, maxima, None)
}

fn wheel_level_values(
    wheel: Wheel,
    inputs: &WheelInputs,
    tuning: &HapticTuning,
    maxima: &HapticMaxima,
    telemetry: Option<(&Telemetry, &str, &str)>,
) -> Result<f64, HapticError> {
    use super::values as v;
    let profile = tuning.native_profile.as_ref();
    let raw =
        |key, projection| telemetry.map_or(LegacyValue::Float(projection), |(t, _, _)| v::channel(t, key, projection));
    let heave = raw("vertical_acceleration", inputs.heave).py_mul(&LegacyValue::Int(3)).map_err(v::operation)?;
    let raw_rumble = raw(telemetry.map_or("rumble_pitch_lf", |(_, _, key)| key), inputs.rumble_strips);
    let rumble =
        if raw_rumble.py_gt(&LegacyValue::Int(5)).map_err(v::operation)? { LegacyValue::Int(1) } else { raw_rumble };
    let raw_slip = raw(telemetry.map_or("wheel_slip_lf", |(_, key, _)| key), inputs.wheel_slip);
    let slip = if raw_slip.py_gt(&LegacyValue::Float(inputs.wheel_slip_min_activation)).map_err(v::operation)? {
        LegacyValue::Int(1)
    } else {
        raw_slip
    };
    let abs = if wheel.is_front() { raw("abs_lock", inputs.abs_lock) } else { LegacyValue::Float(inputs.abs_lock) };
    for (index, (active, effect)) in [
        (native_equal(&abs, &LegacyValue::Int(1)), tuning.abs_lock),
        (native_equal(&slip, &LegacyValue::Int(1)), tuning.wheel_slip),
        (native_equal(&rumble, &LegacyValue::Int(1)), tuning.rumble_strips),
        (inputs.gear_change, tuning.gear),
    ]
    .into_iter()
    .enumerate()
    {
        if active {
            let key = ["wheel_abs_lock", "wheel_wheel_slip", "wheel_rumble_strips", "wheel_gear"][index];
            let level = v::selected(
                profile,
                ("haptic_switch", "haptic_effects"),
                key,
                tuning.native_event_controls.as_ref().map(|controls| &controls[index]),
                effect,
            )?;
            if let Some(level) = level {
                return v::full(&level, SLIDER_DIVIDER).map_err(Into::into);
            }
        }
    }
    let rpm = raw("rpm", inputs.rpm);
    let engine_level = if rpm.py_gt(&LegacyValue::Int(0)).map_err(v::operation)? {
        v::selected(
            profile,
            ("haptic_switch", "haptic_effects"),
            "wheel_engine",
            tuning.native_engine_control.as_ref(),
            tuning.engine,
        )?
    } else {
        None
    };
    if let Some(level) = engine_level {
        let engine = v::engine(
            profile,
            "haptic_effects",
            &rpm,
            &raw("max_rpm", inputs.max_rpm),
            &level,
            SLIDER_DIVIDER,
            [tuning.rpm_start_rumble, tuning.rpm_start_fading, tuning.rpm_stop_fading],
            tuning.native_engine_rpm.as_ref(),
        )
        .map_err(|error| {
            if profile.is_none() && error.class == "ZeroDivisionError" {
                HapticError::Math(DivisionByZero)
            } else {
                HapticError::NativeEngine(error)
            }
        })?;
        if let Some(level) = engine {
            return Ok(level);
        }
    }
    let selected = |index: usize, effect: EffectLevel| -> Result<LegacyValue, HapticError> {
        let key = ["wheel_surge_acceleration", "wheel_surge_deceleration", "wheel_heave", "wheel_traction_loss"][index];
        Ok(v::selected(
            profile,
            ("haptic_switch", "haptic_effects"),
            key,
            tuning.native_continuous_controls.as_ref().map(|controls| &controls[index]),
            effect,
        )?
        .unwrap_or(LegacyValue::Int(0)))
    };
    let raw_surge = raw("longitudinal_acceleration", inputs.surge);
    let mut surge = 0.0;
    if !wheel.is_front() && raw_surge.py_gt(&LegacyValue::Int(0)).map_err(v::operation)? {
        let slider = selected(0, tuning.surge_acceleration)?;
        let maximum = v::maximum(
            profile,
            "surge_acceleration",
            maxima.surge_acceleration,
            tuning.native_map_maxima.as_ref().map(|m| &m.surge_acceleration),
        )?;
        surge = v::scaled(
            map_clamped(raw_surge.py_as_double().map_err(v::operation)?, 0.0, maximum, 0.0, 255.0),
            &slider,
            SLIDER_DIVIDER,
        )?;
    }
    if wheel.is_front() && raw_surge.py_lt(&LegacyValue::Int(0)).map_err(v::operation)? {
        let slider = selected(1, tuning.surge_deceleration)?;
        let maximum = v::maximum(
            profile,
            "surge_deceleration",
            maxima.surge_deceleration,
            tuning.native_map_maxima.as_ref().map(|m| &m.surge_deceleration),
        )?;
        surge = v::scaled(
            map_clamped(
                raw_surge.py_abs().and_then(|v| v.py_as_double()).map_err(v::operation)?,
                0.0,
                maximum,
                0.0,
                255.0,
            ),
            &slider,
            SLIDER_DIVIDER,
        )?;
    }
    let heave_slider = selected(2, tuning.heave)?;
    let traction_slider = selected(3, tuning.traction_loss)?;
    let mut traction = 0.0;
    let picked = (inputs.traction_loss < 0.0 && wheel == Wheel::RearLeft)
        || (inputs.traction_loss > 0.0 && wheel == Wheel::RearRight);
    if !wheel.is_front() && picked {
        traction =
            v::scaled(map_clamped(inputs.traction_loss.abs(), 0.0, 1.0, 0.0, 255.0), &traction_slider, SLIDER_DIVIDER)?;
    }
    let maximum = v::maximum(profile, "heave", maxima.heave, tuning.native_map_maxima.as_ref().map(|m| &m.heave))?;
    let heave_level = v::scaled(
        map_clamped(heave.py_as_double().map_err(v::operation)?, 0.0, maximum, 0.0, 255.0),
        &heave_slider,
        SLIDER_DIVIDER,
    )?;
    Ok(surge + heave_level + traction)
}

/// Position validation: clamp to 0..=255.
fn clamp_pwm(value: i64) -> i64 {
    value.clamp(0, 255)
}

/// Switches the stream reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HapticSwitches {
    /// `haptic_test_mode`: 0, or 1..4 = wheel under test.
    pub test_mode: i64,
    /// `haptic_switch == 1`.
    pub on: bool,
    /// `listener_running` is a game (not 'none', 'emulator' or 'test').
    pub game_running: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum HapticError {
    #[error(transparent)]
    Send(#[from] CmdError),
    #[error("division by zero in the effect math")]
    Math(#[from] DivisionByZero),
    #[error(transparent)]
    NativeEngine(#[from] NativeEngineError),
    #[error("test mode {0} is not a wheel")]
    BadTestMode(i64),
    #[error("motor level is not a finite number")]
    NotFinite,
}

impl From<EngineLevelError> for HapticError {
    fn from(error: EngineLevelError) -> Self {
        match error {
            EngineLevelError::Math(error) => Self::Math(error),
            EngineLevelError::Native(error) => Self::NativeEngine(error),
        }
    }
}

/// An open HaptiCR with its gear-change memory.
pub struct HaptiCr {
    link: Box<dyn SerialLink>,
    /// `previous_gear` (starts at -1).
    previous_gear: LegacyValue,
}

impl HaptiCr {
    pub fn new(link: Box<dyn SerialLink>) -> Self {
        HaptiCr { link, previous_gear: LegacyValue::Int(-1) }
    }

    /// Sends the four PWM bytes padded with five zeros.
    fn send_levels(&mut self, levels: [i64; 4]) -> Result<(), CmdError> {
        let mut args: Vec<Arg> = levels.iter().map(|v| Arg::Number(*v as f64)).collect();
        args.extend(std::iter::repeat_n(Arg::Number(0.0), 5));
        cmd_messenger::send(self.link.as_mut(), COMMANDS, SEND_MESSAGE, &args)
    }

    /// Drive the four motors for one frame.
    ///
    /// The test wheel gets 250; with a game running each wheel
    /// gets its motor level (ABS only on the front wheels, traction loss only on the rear ones), clamped; the
    /// switch off sends zeros; no game sends nothing.
    pub fn send_stream(
        &mut self,
        telemetry: &Telemetry,
        switches: &HapticSwitches,
        tuning: &HapticTuning,
        maxima: &HapticMaxima,
    ) -> Result<(), HapticError> {
        if switches.test_mode != 0 {
            let index = usize::try_from(switches.test_mode - 1)
                .ok()
                .filter(|i| *i < 4)
                .ok_or(HapticError::BadTestMode(switches.test_mode))?;
            let mut levels = [0; 4];
            levels[index] = TEST_PWM;
            self.send_levels(levels.map(clamp_pwm))?;
            return Ok(());
        }
        if !switches.game_running {
            return Ok(());
        }
        let telemetry = super::haptic_stream_telemetry(telemetry);
        let gear = super::stream_gear(&telemetry);
        let gear_change = !native_equal(&self.previous_gear, &gear);
        let slip_activation = super::values::activation(
            tuning.native_profile.as_ref(),
            "haptic_effects",
            "wheel_slip_min_activation",
            tuning.wheel_slip_min_activation,
            25,
        )?;
        let traction_activation = super::values::activation(
            tuning.native_profile.as_ref(),
            "haptic_effects",
            "traction_loss_min_activation",
            tuning.traction_loss_min_activation,
            100,
        )?;
        let mut traction =
            super::traction_ratio(&telemetry, maxima.traction_loss, tuning.native_traction_maximum.as_ref(), false);
        if traction.abs() < traction_activation {
            traction = 0.0;
        }
        let mut levels = [0i64; 4];
        // The wheels are always computed.
        for (slot, wheel) in levels.iter_mut().zip(Wheel::ALL) {
            let (slip, rumble) = match wheel {
                Wheel::FrontLeft => (telemetry.wheel_slip_lf, telemetry.rumble_pitch_lf),
                Wheel::FrontRight => (telemetry.wheel_slip_rf, telemetry.rumble_pitch_rf),
                Wheel::RearLeft => (telemetry.wheel_slip_lr, telemetry.rumble_pitch_lr),
                Wheel::RearRight => (telemetry.wheel_slip_rr, telemetry.rumble_pitch_rr),
            };
            let inputs = WheelInputs {
                abs_lock: if wheel.is_front() { telemetry.abs_lock } else { 0.0 },
                rumble_strips: rumble,
                gear_change,
                surge: telemetry.longitudinal_acceleration,
                heave: telemetry.vertical_acceleration,
                wheel_slip: slip,
                rpm: telemetry.rpm,
                max_rpm: telemetry.max_rpm,
                traction_loss: traction,
                wheel_slip_min_activation: slip_activation,
            };
            let (slip_key, rumble_key) = match wheel {
                Wheel::FrontLeft => ("wheel_slip_lf", "rumble_pitch_lf"),
                Wheel::FrontRight => ("wheel_slip_rf", "rumble_pitch_rf"),
                Wheel::RearLeft => ("wheel_slip_lr", "rumble_pitch_lr"),
                Wheel::RearRight => ("wheel_slip_rr", "rumble_pitch_rr"),
            };
            *slot = super::values::clipped_integer(wheel_level_values(
                wheel,
                &inputs,
                tuning,
                maxima,
                Some((&telemetry, slip_key, rumble_key)),
            )?)
            .ok_or(HapticError::NotFinite)?;
        }
        if switches.on {
            self.send_levels(levels.map(clamp_pwm))?;
        } else {
            self.send_levels([0; 4])?;
        }
        self.previous_gear = gear;
        Ok(())
    }
}

/// A connected HaptiCR and what it reported.
pub struct ConnectedHaptiCr {
    pub port: String,
    pub model: i64,
    pub version: i64,
    pub device: HaptiCr,
}

/// Scan outcome.
pub enum HapticScan {
    Connected(ConnectedHaptiCr),
    /// A HaptiCR with firmware older than the minimum (manual update needed).
    FirmwareTooOld,
    NotFound,
}

/// Environment of a HaptiCR scan.
pub struct HapticScanContext<'a> {
    pub ports: &'a dyn PortLister,
    pub opener: &'a dyn PortOpener,
    pub clock: &'a dyn Clock,
    pub claimed: &'a ClaimedPorts,
    /// The port remembered from the last successful connection.
    pub cached_port: Option<&'a str>,
    /// `HAPTICR.com_port`.
    pub com_port: &'a str,
    pub allowed: &'a AllowedPorts,
    /// Publishes the HaptiCR status while the scan goes on (the firmware message is set
    /// when such a device is met, before the next port is tried).
    pub report: &'a dyn Fn(DeviceStatus),
}

/// Whether the next HaptiCR scan is the first one.
#[derive(Debug)]
pub struct HapticScanner {
    first_scan: bool,
}

impl Default for HapticScanner {
    fn default() -> Self {
        HapticScanner { first_scan: true }
    }
}

impl HapticScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// CH9102 ports at 115200, the XTEA handshake, product 7, firmware at
    /// least the minimum. The status number of the answer is not judged.
    pub fn scan(
        &mut self,
        ctx: &HapticScanContext<'_>,
        rng: &mut impl rand::Rng,
    ) -> Result<HapticScan, super::link::PortScanError> {
        let rules = ScanRules {
            device: Device::HaptiCr,
            exclusions: Exclusions::RaspberryUart,
            configured_port: ctx.com_port,
            allowed: ctx.allowed,
            claimed: ctx.claimed,
            cached_port: ctx.cached_port,
            first_scan: self.first_scan,
        };
        let mut outcome = HapticScan::NotFound;
        for port in ctx.ports.ports()? {
            if !rules.may_try(&port) || !port.hwid_contains(USB_ID)? {
                continue;
            }
            let settings = PortSettings { baud_rate: BAUD_RATE, read_timeout: Some(READ_TIMEOUT) };
            let Ok(mut link) = ctx.opener.open(&port.device, settings) else { continue };
            ctx.clock.sleep(SETTLE_TIME);
            let Some(answer) = ask_identity(link.as_mut(), COMMANDS, WHO_ARE_YOU, I_AM, rng) else { continue };
            if answer.product != HAPTICR_PRODUCT {
                debug!("This is not the HapticR, disconnecting and trying next port");
                continue;
            }
            if answer.version < SHIPPED_FIRMWARE {
                tracing::warn!("HapticR firmware update required — manual flashing needed (HapticR discontinued)");
                (ctx.report)(DeviceStatus::FirmwareUpdateRequired);
                outcome = HapticScan::FirmwareTooOld;
                continue;
            }
            outcome = HapticScan::Connected(ConnectedHaptiCr {
                port: port.device.clone(),
                model: answer.model,
                version: answer.version,
                device: HaptiCr::new(link),
            });
            break;
        }
        self.first_scan = false;
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::super::link::fakes::{FakeLink, FakeOpener, FakePorts, ManualClock};
    use super::super::link::PortEntry;
    use super::super::open_gate::{new_handshake, seal_for_tests};
    use super::*;
    use rand::SeedableRng;

    fn level(level: i64) -> EffectLevel {
        EffectLevel { enabled: true, level }
    }

    fn tuning() -> HapticTuning {
        HapticTuning {
            wheel_slip: level(10),
            abs_lock: level(18),
            gear: level(9),
            heave: level(18),
            rumble_strips: level(10),
            surge_acceleration: level(18),
            surge_deceleration: level(18),
            traction_loss: level(18),
            engine: level(18),
            rpm_start_rumble: 0,
            rpm_start_fading: 70,
            rpm_stop_fading: 95,
            wheel_slip_min_activation: 30,
            wheel_lock_min_activation: 50,
            traction_loss_min_activation: 40,
            native_engine_rpm: None,
            native_engine_control: None,
            native_event_controls: None,
            native_continuous_controls: None,
            native_traction_maximum: None,
            native_map_maxima: None,
            native_profile: None,
        }
    }

    const MAXIMA: HapticMaxima =
        HapticMaxima { surge_acceleration: 5.0, surge_deceleration: 5.0, heave: 2.0, traction_loss: 5.0 };

    fn quiet() -> WheelInputs {
        WheelInputs {
            abs_lock: 0.0,
            rumble_strips: 0.0,
            gear_change: false,
            surge: 0.0,
            heave: 0.0,
            wheel_slip: 0.0,
            rpm: 0.0,
            max_rpm: 8000.0,
            traction_loss: 0.0,
            wheel_slip_min_activation: 1.2,
        }
    }

    /// Continuous effects: surge direction per axle, traction loss sign per rear wheel.
    #[test]
    fn continuous_effects() {
        let mut i = quiet();
        i.surge = 2.5;
        assert_eq!(wheel_level(Wheel::RearLeft, &i, &tuning(), &MAXIMA).unwrap(), 127.5);
        assert_eq!(wheel_level(Wheel::FrontLeft, &i, &tuning(), &MAXIMA).unwrap(), 0.0);
        i.surge = -2.5;
        assert_eq!(wheel_level(Wheel::FrontRight, &i, &tuning(), &MAXIMA).unwrap(), 127.5);
        // Traction loss < 0 drives the rear left ('lr'), > 0 the rear right ('rr'); never a front wheel.
        let mut t = quiet();
        t.traction_loss = -0.5;
        assert_eq!(wheel_level(Wheel::RearLeft, &t, &tuning(), &MAXIMA).unwrap(), 127.5);
        assert_eq!(wheel_level(Wheel::RearRight, &t, &tuning(), &MAXIMA).unwrap(), 0.0);
        assert_eq!(wheel_level(Wheel::FrontLeft, &t, &tuning(), &MAXIMA).unwrap(), 0.0);
        t.traction_loss = 0.5;
        assert_eq!(wheel_level(Wheel::RearRight, &t, &tuning(), &MAXIMA).unwrap(), 127.5);
        assert_eq!(wheel_level(Wheel::RearLeft, &t, &tuning(), &MAXIMA).unwrap(), 0.0);
        assert_eq!(wheel_level(Wheel::FrontRight, &t, &tuning(), &MAXIMA).unwrap(), 0.0);
        let mut h = quiet();
        h.heave = 0.5; // tripled -> 1.5 of max 2
        assert_eq!(wheel_level(Wheel::RearLeft, &h, &tuning(), &MAXIMA).unwrap(), 191.25);
    }

    /// Scan: CH9102 port, product 7, firmware >= 1; a status number other than 1 is
    /// accepted too.
    #[test]
    fn scan_identifies_hapticr() {
        for status in ["1", "0"] {
            let link = FakeLink::new();
            let mut nonce_rng = rand::rngs::SmallRng::seed_from_u64(9);
            let nonce = new_handshake(&mut nonce_rng);
            link.queue_reply(
                format!("1,{},\x07,\x02,\x01,\x01,SN;", seal_for_tests(&format!("{nonce}^{status}"))).as_bytes(),
            );
            let opener = FakeOpener::with("/dev/ttyACM2", &link);
            let ports = FakePorts(vec![PortEntry::usb("/dev/ttyACM2", 0x1a86, 0x55d4, None, None)]);
            let clock = ManualClock::default();
            let claimed = ClaimedPorts::default();
            let allowed = AllowedPorts::default();
            let ctx = HapticScanContext {
                ports: &ports,
                opener: &opener,
                clock: &clock,
                claimed: &claimed,
                cached_port: None,
                com_port: "",
                allowed: &allowed,
                report: &|_| {},
            };
            let mut rng = rand::rngs::SmallRng::seed_from_u64(9);
            match HapticScanner::new().scan(&ctx, &mut rng).unwrap() {
                HapticScan::Connected(c) => assert_eq!((c.port.as_str(), c.model, c.version), ("/dev/ttyACM2", 2, 1)),
                _ => panic!("expected a HaptiCR (status {status})"),
            }
        }
    }
}
