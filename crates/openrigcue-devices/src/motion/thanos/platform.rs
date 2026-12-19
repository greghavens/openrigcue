//! Controller discovery, identification, streaming and parameter push: the connect, the
//! identification of a controller, the motion frame, the queued parameter writes, stream and test
//! frames, and the disconnect.

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use rand::seq::SliceRandom;
use tracing::debug;

use super::amc::{Amc, AmcError, CHALLENGE_ALPHABET, CHALLENGE_LEN};
use super::protocol::{
    self, compare_loose_versions, ConfigKind, ControllerConfig, Field, FieldValue, Parameter, AMC_MODELS, MDBOX_MODEL,
    SECONDARY_SYNC_FIELDS, STROKE_REPORTING_FIRMWARE,
};
use super::{at, has_usb_id, ActuatorLayout, VerticalPositions};
use crate::discovery::{allowed_search_com_ports, PortInfo};
use crate::motion::driver_support::CornerTravel;
use crate::motion::native::{self, NativeSetting};
use crate::motion::{
    python, python_print, ActuatorPositions, DriverFactory, LinkStatus, LiveSettings, ModelSpec, MotionContext,
    MotionDriver, MotionError, PyFrame,
};
use crate::serial::OpenOptions;
use num_bigint::BigInt;

/// The file name in the frames of a failed version comparison.
const DISTUTILS_VERSION_FILE: &str = "setuptools\\_distutils\\version.py";
/// The largest motor value of every THANOS model; also the reverse-flag pivot (`65536 - value`).
const FULL_SCALE: i64 = 65_536;
/// Twice the integer vertical spike filter is capped at this value before the spike range is computed.
const SPIKE_PRE_MAX: i64 = 64_530;
/// `disable_park_type` queued for the main and the secondary controller once the secondary is verified.
const MAIN_DISABLE_PARK_TYPE: i64 = 1;
const SECONDARY_DISABLE_PARK_TYPE: i64 = 5;
/// USB ids accepted for the main controller (FTDI FT232R, Arduino Mega 2560 R3); the secondary is FTDI only.
const FTDI: (u16, u16) = (0x0403, 0x6001);
const ARDUINO_MEGA: (u16, u16) = (0x2341, 0x0042);
/// The open options of a controller's port: 250000 baud, no read timeout, a write timeout of 3 s.
const OPEN_OPTIONS: OpenOptions =
    OpenOptions { baud_rate: protocol::BAUD, write_timeout: Some(Duration::from_secs(3)) };

/// Which controller the identification checks: main (`'M'`) or secondary (`'S'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Main,
    Secondary,
}

impl Role {
    fn letter(self) -> char {
        match self {
            Role::Main => 'M',
            Role::Secondary => 'S',
        }
    }
}

/// A queued parameter write (an entry of the pending configuration of the main or the secondary controller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingChange {
    pub field: Field,
    pub value: FieldValue,
}

/// The controller data: the firmware text, the controller name, the configuration of each
/// controller and the pending configuration of each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerState {
    pub firmware: String,
    pub controller: String,
    pub main_config: ControllerConfig,
    pub secondary_config: ControllerConfig,
    pub main_pending: Vec<PendingChange>,
    pub secondary_pending: Vec<PendingChange>,
}

impl ControllerState {
    fn is_thanos4u(&self) -> bool {
        self.controller == "Thanos4U(S)" || self.controller == "Thanos4U(M)"
    }

    fn is_mdbox(&self) -> bool {
        self.controller == MDBOX_MODEL
    }

    /// Queue a parameter change as the Hardware page does (replace in place or append).
    pub fn queue(&mut self, role: Role, field: Field, value: FieldValue) {
        let list = match role {
            Role::Main => &mut self.main_pending,
            Role::Secondary => &mut self.secondary_pending,
        };
        match list.iter_mut().find(|c| c.field == field) {
            Some(c) => c.value = value,
            None => list.push(PendingChange { field, value }),
        }
    }
}

/// The port cache: the persistent map (written to disk at once) of the port each device last
/// connected on, shared by the Thanos driver (`'thanos'`, `'thanos2'`) and the accessory scans. The service
/// provides the stored one; a driver without it keeps the map in memory.
pub trait ComPortCache: Send + Sync {
    /// The cached port of `key`; `None` when the key is missing.
    fn get(&self, key: &str) -> Option<String>;
    /// Stores the port of `key` (written to disk at
    /// once).
    fn set(&self, key: &str, port: &str);
    /// The cache as text.
    fn python_str(&self) -> String;
}

/// A [`ComPortCache`] held in memory, in insertion order.
#[derive(Default)]
pub struct MemoryComPortCache(std::sync::Mutex<Vec<(String, String)>>);

impl ComPortCache for MemoryComPortCache {
    fn get(&self, key: &str) -> Option<String> {
        let entries = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn set(&self, key: &str, port: &str) {
        let mut entries = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = port.to_string(),
            None => entries.push((key.to_string(), port.to_string())),
        }
    }

    fn python_str(&self) -> String {
        let entries = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pairs: Vec<(&str, &str)> = entries.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        crate::motion::python::str_dict_repr(&pairs)
    }
}

/// The driver's handle on the port cache (keys `'thanos'` and `'thanos2'`).
#[derive(Clone)]
pub struct PortCache(Arc<dyn ComPortCache>);

impl PortCache {
    /// The cache key of the main controller's port.
    pub const MAIN: &'static str = "thanos";
    /// The cache key of the secondary controller's port.
    pub const SECONDARY: &'static str = "thanos2";

    pub fn new(store: Arc<dyn ComPortCache>) -> Self {
        PortCache(store)
    }

    /// The cached port of the main controller.
    pub fn main(&self) -> Option<String> {
        self.0.get(Self::MAIN)
    }

    /// The cached port of the secondary controller.
    pub fn secondary(&self) -> Option<String> {
        self.0.get(Self::SECONDARY)
    }

    pub fn set(&self, key: &str, port: &str) {
        self.0.set(key, port);
    }

    /// The cache as text.
    pub fn python_str(&self) -> String {
        self.0.python_str()
    }
}

impl Default for PortCache {
    fn default() -> Self {
        PortCache(Arc::new(MemoryComPortCache::default()))
    }
}

impl std::fmt::Debug for PortCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.python_str())
    }
}

/// Handles compare equal: they carry no value of their own, only access to the shared one.
impl PartialEq for PortCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// State the driver and the UI both read and write: controller data, the port cache, and the stroke
/// to write into the manufacturer's `vertical_actuators_stroke` setting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThanosShared {
    pub controller: ControllerState,
    pub cache: PortCache,
    /// The write the identification makes to the manufacturer's `vertical_actuators_stroke` setting:
    /// the manufacturer of the selected model and the controller's stroke `* 10`, a number or, when the
    /// controller's field is not one, its text ten times over. The daemon takes it and writes the configuration.
    pub vertical_stroke: Option<(String, LegacyValue)>,
    /// Last actuator positions published by a streamed frame (mm).
    pub vertical_positions: Option<VerticalPositions>,
}

/// What the driver reads on every call (the manufacturer's settings, `MOTION_COMPENSATION`, the tune,
/// the service state).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSpikeFilters {
    /// The horizontal then the vertical value; their lookups precede even the test for a known configuration.
    pub values: Result<[LegacyValue; 2], String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThanosSettings {
    /// The settings section of the manufacturer: `THANOS`, or `PT-ACTUATOR` for the PT models this driver serves.
    pub section: String,
    /// `com_port` (legacy `thanos_com_port`); empty means auto search.
    pub com_port: String,
    /// `filter` (legacy `send_spike_filter`, default `'yes'`).
    pub send_spike_filter: bool,
    pub native_send_spike_filter: Option<Result<bool, String>>,
    /// `reverse_controller_port_5` … `_8`.
    pub reverse_ports: [bool; 4],
    pub native_reverse_ports: Option<[Result<bool, String>; 4]>,
    /// `MOTION_COMPENSATION.vertical_actuators_stroke`, the scale of the actuator positions.
    pub compensation_stroke_mm: i64,
    /// The stroke as a raw value, converted to an integer after the main position frame is sent.
    pub native_compensation_stroke_mm: Option<NativeSetting>,
    /// The tune's `thanos_spike_filter_horizontal`.
    pub spike_filter_horizontal: f64,
    /// The tune's `thanos_spike_filter_vertical`.
    pub spike_filter_vertical: f64,
    pub native_spike_filters: Option<NativeSpikeFilters>,
    /// Whether the motion test mode is on.
    pub test_mode: bool,
    /// Whether no game is running.
    pub no_game_running: bool,
    /// Live state for the steps that read it.
    pub runtime: crate::motion::driver_support::RuntimeReader,
}

impl Default for ThanosSettings {
    fn default() -> Self {
        ThanosSettings {
            section: "THANOS".into(),
            com_port: String::new(),
            send_spike_filter: true,
            native_send_spike_filter: None,
            reverse_ports: [false; 4],
            native_reverse_ports: None,
            compensation_stroke_mm: 1,
            native_compensation_stroke_mm: None,
            spike_filter_horizontal: 0.0,
            spike_filter_vertical: 0.0,
            native_spike_filters: None,
            test_mode: false,
            no_game_running: true,
            runtime: Default::default(),
        }
    }
}

/// Whether a test frame is sent: the motion test mode is on and no game is running, read when the
/// test frame tests them.
fn live_test_gate(settings: &ThanosSettings) -> bool {
    match settings.runtime.read() {
        Some(view) => view.motion_test_mode && view.game_running == "none",
        None => settings.test_mode && settings.no_game_running,
    }
}

fn prepare_upper_positions(settings: &ThanosSettings, motors: &LegacyValue) -> Result<[LegacyValue; 4], MotionError> {
    let mut upper: [LegacyValue; 4] = std::array::from_fn(|_| LegacyValue::None);
    for (index, result) in upper.iter_mut().enumerate() {
        let reverse = match &settings.native_reverse_ports {
            Some(native) => settings
                .runtime
                .switch(&settings.section, &format!("reverse_controller_port_{}", index + 5), &native[index])
                .map_err(MotionError::Native)?,
            None => settings.reverse_ports[index],
        };
        let value = native::item(motors, index + 4)?;
        *result = if reverse { native::sub(&native::int(FULL_SCALE), &value)? } else { value };
    }
    Ok(upper)
}

/// The spike-filter values of a motion frame from the tune's raw values:
/// twice the integer vertical value, capped at 64530 when greater; the spike range is that divided by 255,
/// truncated; then the horizontal and the vertical level,
/// each its value divided by the range, truncated. The commands send those integers: range,
/// vertical level, TL (horizontal) level, at any width.
fn native_spike_values(values: &[LegacyValue; 2]) -> Result<[BigInt; 3], MotionError> {
    let [horizontal, vertical] = values;
    let pre = native::mul(&native::to_int(vertical)?, &native::int(2))?;
    let pre = if native::gt(&pre, &native::int(SPIKE_PRE_MAX))? { native::int(SPIKE_PRE_MAX) } else { pre };
    let range = native::trunc_float(native::double(&native::truediv(&pre, &native::int(255))?)?)?;
    let level = |value: &LegacyValue| -> Result<BigInt, MotionError> {
        let quotient = native::truediv(value, &range)?;
        native::to_bigint(&native::trunc_float(native::double(&quotient)?)?)
    };
    let tl_level = level(horizontal)?;
    let vertical_level = level(vertical)?;
    Ok([native::to_bigint(&range)?, vertical_level, tl_level])
}

/// A random challenge of 16 ASCII letters and digits.
pub fn random_challenge() -> String {
    let mut rng = rand::thread_rng();
    (0..CHALLENGE_LEN).map(|_| char::from(*CHALLENGE_ALPHABET.choose(&mut rng).expect("non-empty alphabet"))).collect()
}

/// The Thanos driver: one main controller and, for Thanos4U rigs, possibly a secondary one.
pub struct ThanosDriver {
    settings: LiveSettings<ThanosSettings>,
    shared: LiveSettings<ThanosShared>,
    /// The main and the secondary controller.
    main: Option<Amc>,
    secondary: Option<Amc>,
    /// Models whose controller count was raised to 2 (for the rest of the run).
    two_controller_models: Vec<&'static str>,
    first_time_main: bool,
    first_time_secondary: bool,
    /// The spike filters last pushed by a motion frame (`(0, 0)` at start).
    previous_spike_filters: (f64, f64),
    previous_native_spike_filters: [LegacyValue; 2],
    challenge: Box<dyn FnMut() -> String + Send>,
}

impl ThanosDriver {
    pub fn new(settings: LiveSettings<ThanosSettings>, shared: LiveSettings<ThanosShared>) -> Self {
        ThanosDriver {
            settings,
            shared,
            main: None,
            secondary: None,
            two_controller_models: Vec::new(),
            first_time_main: true,
            first_time_secondary: true,
            previous_spike_filters: (0.0, 0.0),
            previous_native_spike_filters: [LegacyValue::Int(0), LegacyValue::Int(0)],
            challenge: Box::new(random_challenge),
        }
    }

    /// Registry factory.
    pub fn factory(settings: LiveSettings<ThanosSettings>, shared: LiveSettings<ThanosShared>) -> DriverFactory {
        Box::new(move || Box::new(ThanosDriver::new(settings.clone(), shared.clone())))
    }

    /// Replace the challenge source (tests).
    pub fn with_challenge(mut self, challenge: impl FnMut() -> String + Send + 'static) -> Self {
        self.challenge = Box::new(challenge);
        self
    }

    fn connect_manual(&mut self, port: &str, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        debug!("The motion controller port is hardcoded {port}");
        let link = match ctx.host.open_serial(port, &OPEN_OPTIONS) {
            Ok(link) => link,
            Err(e) => {
                debug!("Failed to instance AMC in this com port {}", MotionError::from(e).python_str());
                debug!("disconnecting");
                // The main controller is disconnected; it may still be the controller of an
                // earlier connection ('failed to disconnect' is printed when there is none).
                match self.main.take() {
                    Some(previous) => previous.close(),
                    None => python_print(&["failed to disconnect"]),
                }
                return Ok(());
            }
        };
        debug!("Creating AMC Connection");
        // The new controller replaces the main one: the earlier controller is released once the new port is
        // open.
        self.main = None;
        let mut amc = Amc::new(link);
        // The identification as a main controller.
        if self.identify(&mut amc, Role::Main, ctx).map_err(|e| e.through(at("connect", 750)))? {
            debug!("connected manual");
            ctx.link.status = LinkStatus::Connected;
            ctx.link.ports.insert(0, port.to_string());
            self.main = Some(amc);
        } else {
            debug!("disconnecting");
            amc.close();
            self.give_up(ctx);
        }
        Ok(())
    }

    /// The "Trying to connect to" debug line with the port, its description and its hardware id.
    fn log_trying(info: &PortInfo, ctx: &mut MotionContext<'_>) {
        let details = ctx.host.port_details(info);
        debug!("Trying to connect to {} {} {}", info.path, details.description, details.hwid_text());
    }

    fn connect_by_scan(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let ports = ctx.host.serial_ports_checked()?;
        for info in &ports {
            let port = info.path.as_str();
            let details = ctx.host.port_details(info);
            // The hardware id must contain `0403:6001` or `2341:0042`.
            let has_id = |id: (u16, u16)| has_usb_id(&details, id.0, id.1).map_err(|e| e.in_frame(at("connect", 768)));
            let usb_ok = has_id(FTDI)? || has_id(ARDUINO_MEGA)?;
            if !usb_ok || !usable(port, ctx) {
                continue;
            }
            let cached = self.shared.read(|s| s.cache.main());
            if self.first_time_main && cached.as_deref().is_some_and(|c| c != port) {
                continue;
            }
            Self::log_trying(info, ctx);
            let link = match ctx.host.open_serial(port, &OPEN_OPTIONS) {
                Ok(link) => link,
                Err(e) => {
                    debug!("Failed to instance AMC in this com port {}", MotionError::from(e).python_str());
                    continue;
                }
            };
            // The new controller replaces the main one (the earlier controller is released).
            self.main = None;
            let mut amc = Amc::new(link);
            // The identification as a main controller.
            if !self.identify(&mut amc, Role::Main, ctx).map_err(|e| e.through(at("connect", 797)))? {
                debug!("disconnecting");
                continue;
            }
            let mut secondary_port = None;
            if self.shared.get().controller.controller == "Thanos4U(M)" {
                debug!("This is the main Controller");
                // Only a model with more than four actuators has, and is searched for, a secondary controller.
                if ctx.model.motors > 4 {
                    if !self.two_controller_models.contains(&ctx.model.name) {
                        self.two_controller_models.push(ctx.model.name);
                    }
                    secondary_port = self.find_secondary(port, ctx)?;
                    if secondary_port.is_none() {
                        // No secondary controller: the main one is released and the platform stays unconnected.
                        debug!("disconnecting");
                        return Ok(());
                    }
                }
            }
            debug!("connected");
            ctx.link.status = LinkStatus::Connected;
            ctx.link.ports.insert(0, port.to_string());
            let cache = self.shared.read(|s| s.cache.clone());
            cache.set(PortCache::MAIN, port);
            self.main = Some(amc);
            debug!("connection is completed");
            // The motion ports as text, in insertion order: the secondary's slot 1 first.
            let mut entries: Vec<String> = Vec::new();
            if let Some(secondary) = &secondary_port {
                entries.push(format!("1: {}", python::str_repr(secondary)));
            }
            entries.push(format!("0: {}", python::str_repr(port)));
            debug!("{{{}}}", entries.join(", "));
            debug!("Connected");
            return Ok(());
        }
        self.give_up(ctx);
        Ok(())
    }

    /// The common exit of a connect when no controller was accepted: the cached port is no
    /// longer preferred, `Not connected`, empty motion ports.
    fn give_up(&mut self, ctx: &mut MotionContext<'_>) {
        self.first_time_main = false;
        ctx.link.status = LinkStatus::NotConnected;
        ctx.link.ports.clear();
    }

    /// The secondary-controller loop of a connect over a new port listing. Returns
    /// the port of the secondary controller it accepted.
    fn find_secondary(&mut self, main_port: &str, ctx: &mut MotionContext<'_>) -> Result<Option<String>, MotionError> {
        let ports = ctx.host.serial_ports_checked()?;
        for info in &ports {
            let port = info.path.as_str();
            // Each port of the loop is logged ("trying to find secondary controller").
            debug!("trying to find secondary controller {port}");
            // The hardware id must contain `0403:6001`.
            let details = ctx.host.port_details(info);
            if !has_usb_id(&details, FTDI.0, FTDI.1).map_err(|e| e.in_frame(at("connect", 817)))? {
                debug!("invalid address");
                continue;
            }
            if port == main_port {
                debug!("conflict with main controller port");
                continue;
            }
            // A port outside the allowed list is skipped without a log line; a claimed one is logged.
            if !allowed_search_com_ports(port, &ctx.host.allowed_com_ports()) {
                continue;
            }
            if ctx.host.claimed_ports().contains(port) {
                debug!("port in use");
                continue;
            }
            if self.first_time_secondary {
                debug!("first time");
                self.first_time_secondary = false;
                let cached = self.shared.read(|s| s.cache.secondary());
                if let Some(cached) = &cached {
                    debug!("cached_com_port {cached}");
                    debug!("port_no2 {port}");
                }
                if cached.as_deref().is_some_and(|c| c != port) {
                    continue;
                }
            }
            Self::log_trying(info, ctx);
            let link = match ctx.host.open_serial(port, &OPEN_OPTIONS) {
                Ok(link) => link,
                Err(e) => {
                    debug!("Failed to instance AMC2 in this com port {}", MotionError::from(e).python_str());
                    continue;
                }
            };
            // The new controller replaces the secondary one (the earlier controller is released).
            self.secondary = None;
            let mut amc = Amc::new(link);
            // The identification as a secondary controller.
            if self.identify(&mut amc, Role::Secondary, ctx).map_err(|e| e.through(at("connect", 856)))? {
                ctx.link.ports.insert(1, port.to_string());
                let cache = self.shared.read(|s| s.cache.clone());
                cache.set(PortCache::SECONDARY, port);
                self.secondary = Some(amc);
                debug!("new com port cache");
                debug!("{}", cache.python_str());
                return Ok(Some(port.to_string()));
            }
            debug!("disconnecting");
        }
        Ok(None)
    }

    /// Identifies a controller as main or secondary. `Ok(false)` for a controller that is not accepted.
    fn identify(&mut self, amc: &mut Amc, role: Role, ctx: &mut MotionContext<'_>) -> Result<bool, MotionError> {
        debug!("checking if serial is open");
        // The port of a new controller is open.
        debug!("serial is open");
        let firmware = match amc.firmware(ctx.host.clock()) {
            Ok(f) => f,
            Err(e) => {
                debug!("failed to get the firmware str {}", amc_error(e).python_str());
                return Ok(false);
            }
        };
        debug!("get the firmware str {firmware}");
        let fields: Vec<&str> = firmware.split(':').collect();
        let model = fields[0].to_string();
        debug!("got the model model {model}");
        let mut shared = self.shared.get();
        // The frame of a step of the identification whose error leaves it.
        let left_at = |line: u32| move |e: AmcError| amc_error(e).through(at("AMC.is_connected", line));
        // The short configuration is read only for a firmware line with a third field.
        let short_config = if fields.len() > 2 {
            Some(amc.config(ConfigKind::Short, ctx.host.clock()).map_err(left_at(289))?)
        } else {
            None
        };
        if let (Role::Main, Some(cfg)) = (role, &short_config) {
            let version = text_of(cfg, Field::FirmwareVersion)?.replace('v', "");
            shared.controller.firmware = format!("{version}.{}", text_of(cfg, Field::BetaVersion)?);
        }
        // The log line queries the firmware again.
        let again = amc.firmware(ctx.host.clock()).map_err(left_at(293))?;
        debug!("connection is open {model} output {again}");

        let accepted = if AMC_MODELS.contains(&model.as_str()) {
            // The firmware version is compared with `2.11.fix4`. A comparison
            // that fails carries two frames of the version comparison, where the
            // component lists are compared.
            let reports_stroke = compare_loose_versions(&shared.controller.firmware, STROKE_REPORTING_FIRMWARE)
                .ok_or_else(|| {
                    let (ours, theirs) =
                        protocol::loose_version_mismatch(&shared.controller.firmware, STROKE_REPORTING_FIRMWARE)
                            .unwrap_or(("str", "int"));
                    MotionError::Native(format!(
                        "TypeError: '<' not supported between instances of '{ours}' and '{theirs}'"
                    ))
                    .in_frames([
                        at("AMC.is_connected", 297),
                        PyFrame::new(DISTUTILS_VERSION_FILE, "__ge__", 90),
                        PyFrame::new(DISTUTILS_VERSION_FILE, "_cmp", 343),
                    ])
                })?;
            if reports_stroke != Ordering::Less {
                // The configuration is stored; without the third field there is none to store.
                let cfg = short_config.ok_or_else(|| {
                    MotionError::Native(
                        "UnboundLocalError: local variable 'config_dict' referenced before assignment".into(),
                    )
                    .in_frame(at("AMC.is_connected", 298))
                })?;
                // The vertical stroke setting becomes the configuration's `stroke_cm` times 10.
                shared.vertical_stroke = Some(stroke_write(ctx, value_of(&cfg, Field::StrokeCm)?));
                shared.controller.main_config = cfg;
            }
            shared.controller.controller = model;
            self.shared.set(shared);
            return Ok(true);
        } else if model == format!("Thanos4U({})", role.letter()) {
            // The long configuration is read.
            let cfg = amc.config(ConfigKind::Long, ctx.host.clock()).map_err(left_at(305))?;
            match role {
                Role::Main => {
                    // The same write from the configuration's `stroke1` times 10.
                    shared.vertical_stroke = Some(stroke_write(ctx, value_of(&cfg, Field::Stroke(1))?));
                    shared.controller.controller = model;
                    shared.controller.main_config = cfg;
                }
                Role::Secondary => {
                    shared.controller.secondary_config = cfg;
                    debug!("main {}", shared.controller.main_config.python_str());
                    debug!("secondary {}", shared.controller.secondary_config.python_str());
                    queue_secondary_sync(&mut shared.controller)?;
                }
            }
            true
        } else {
            false
        };
        self.shared.set(shared);
        if !accepted {
            return Ok(false);
        }
        // The result is that of the XTEA handshake.
        let challenge = (self.challenge)();
        amc.authenticate(&challenge, ctx.host.clock()).map_err(|e| amc_error(e).through(at("AMC.is_connected", 341)))
    }

    fn has_secondary_port(ctx: &MotionContext<'_>) -> bool {
        ctx.link.ports.len() > 1
    }

    /// Filter output and reverse preparation precede the handled send block. Their errors skip
    /// the update of the last-pushed filters; the public stream/test callers suppress them. Errors of the
    /// send block are printed and the last-pushed filters are still updated.
    fn send_motor_position(&mut self, motors: &LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.send_motor_position_with_print(motors, ctx, python_print)
    }

    fn send_motor_position_with_print(
        &mut self,
        motors: &LegacyValue,
        ctx: &mut MotionContext<'_>,
        mut print: impl FnMut(&[&str]),
    ) -> Result<(), MotionError> {
        let mut settings = self.settings.get();
        // The current filter values are taken once from the tune as it is now.
        if let Some(native) = settings.native_spike_filters.as_mut() {
            if settings.runtime.game_config().is_some() {
                let refreshed =
                    |index: usize| native.values.clone().map(|values: [LegacyValue; 2]| values[index].clone());
                let horizontal = settings.runtime.game_value("thanos_spike_filter_horizontal", &refreshed(0));
                native.values = horizontal.and_then(|horizontal| {
                    let vertical = settings.runtime.game_value("thanos_spike_filter_vertical", &refreshed(1))?;
                    Ok([horizontal, vertical])
                });
            }
            native.values.as_ref().map_err(|detail| MotionError::Native(detail.clone()))?;
        }
        let current = (settings.spike_filter_horizontal, settings.spike_filter_vertical);
        self.push_spike_filter(&settings, current, ctx)?;
        let upper = prepare_upper_positions(&settings, motors)?;
        let result = self.stream_positions(&settings, motors, &upper, ctx);
        if let Err(e) = result {
            print(&["error", &e.python_str()]);
        }
        self.previous_spike_filters = current;
        self.previous_native_spike_filters = settings
            .native_spike_filters
            .and_then(|native| native.values.ok())
            .unwrap_or([LegacyValue::Float(current.0), LegacyValue::Float(current.1)]);
        Ok(())
    }

    /// The spike-filter update, sent when a configuration is known and the filter changed.
    fn push_spike_filter(
        &mut self,
        settings: &ThanosSettings,
        (horizontal, vertical): (f64, f64),
        ctx: &mut MotionContext<'_>,
    ) -> Result<(), MotionError> {
        let shared = self.shared.get();
        let unchanged = match &settings.native_spike_filters {
            Some(native) => match native.values.as_ref() {
                Ok(values) => {
                    let mut equal = true;
                    for (a, b) in values.iter().zip(&self.previous_native_spike_filters) {
                        if !native::eq(a, b)? {
                            equal = false;
                            break;
                        }
                    }
                    equal
                }
                Err(_) => false,
            },
            None => self.previous_spike_filters == (horizontal, vertical),
        };
        if shared.controller.main_config.is_empty() || unchanged {
            return Ok(());
        }
        let [range, level, tl_level] = match &settings.native_spike_filters {
            Some(native) => {
                let values = native.values.as_ref().map_err(|detail| MotionError::Native(detail.clone()))?;
                native_spike_values(values)?
            }
            None => {
                let range = protocol::spike_range((vertical.trunc() as i64 * 2).min(SPIKE_PRE_MAX));
                let zero_division = || MotionError::Protocol("float division by zero".into());
                let tl_level = protocol::spike_level(horizontal, range).ok_or_else(zero_division)?;
                let level = protocol::spike_level(vertical, range).ok_or_else(zero_division)?;
                [BigInt::from(range), BigInt::from(level), BigInt::from(tl_level)]
            }
        };
        let enabled = match &settings.native_send_spike_filter {
            Some(native) => settings.runtime.filter(&settings.section, native).map_err(MotionError::Native)?,
            None => settings.send_spike_filter,
        };
        if !enabled {
            return Ok(());
        }
        let commands = [
            (Parameter::SpikeRange, range),
            (Parameter::SpikeLevel, level),
            (Parameter::TlSpikeLevel, tl_level),
            (Parameter::SpikeOnOff, BigInt::from(1)),
            (Parameter::TlSpikeOnOff, BigInt::from(1)),
        ];
        let mdbox = shared.controller.is_mdbox();
        let secondary = if Self::has_secondary_port(ctx) { self.secondary.as_mut() } else { None };
        for amc in [self.main.as_mut(), secondary].into_iter().flatten() {
            for (parameter, value) in &commands {
                amc.write_parameter_wide(*parameter, value, mdbox, ctx.host.clock()).map_err(amc_error)?;
            }
        }
        Ok(())
    }

    /// The position frames and the actuator positions: the handled send block of a motion frame.
    fn stream_positions(
        &mut self,
        settings: &ThanosSettings,
        motors: &LegacyValue,
        upper: &[LegacyValue; 4],
        ctx: &mut MotionContext<'_>,
    ) -> Result<(), MotionError> {
        // The main controller is looked up (there is none until a
        // connect set it) before the list is read; the position frame packs each value as
        // the big-endian low 16 bits of any integer.
        let main = self.main.as_mut().ok_or_else(|| {
            MotionError::Native("AttributeError: 'NoneType' object has no attribute 'send_position'".into())
        })?;
        let mut positions: Vec<LegacyValue> =
            (0..4).map(|index| native::item(motors, index)).collect::<Result<_, _>>()?;
        positions.extend(upper.iter().cloned());
        let words = positions.iter().map(native::c_uint16).collect::<Result<Vec<_>, _>>()?;
        main.send_words(&words).map_err(amc_error)?;
        // Each entry is its slot rescaled from 0..65535 to 0..the vertical stroke setting as an
        // integer; the positions are assigned once all four exist.
        let layout = ActuatorLayout::from_model_name(ctx.model.name);
        let mut corners = [0.0; 4];
        for (corner, slot) in corners.iter_mut().zip(layout.slots()) {
            let value = native::item(motors, slot)?;
            let stroke = match &settings.native_compensation_stroke_mm {
                Some(stroke) => native::to_int(
                    &settings
                        .runtime
                        .value("MOTION_COMPENSATION", "vertical_actuators_stroke", stroke)
                        .map_err(MotionError::Native)?,
                )?,
                None => native::int(settings.compensation_stroke_mm),
            };
            *corner = native::map([&value, &native::int(0), &native::int(65_535), &native::int(0), &stroke])?;
        }
        let [front_left, front_right, rear_left, rear_right] = corners;
        let positions = VerticalPositions { front_left, front_right, rear_left, rear_right };
        self.shared.update(|s| s.vertical_positions = Some(positions));
        if Self::has_secondary_port(ctx) {
            if let Some(secondary) = self.secondary.as_mut() {
                // The secondary controller gets ports 5 to 8, then four zeros.
                let mut words = upper.iter().map(native::c_uint16).collect::<Result<Vec<_>, _>>()?;
                words.extend([0; 4]);
                secondary.send_words(&words).map_err(amc_error)?;
            }
        }
        Ok(())
    }

    /// The parameter push: writes the queued parameters of each Thanos4U controller, then saves
    /// them (`spv45`, `spv46`) and re-reads the long configuration.
    fn push_pending_parameters(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let mut shared = self.shared.get();
        if !shared.controller.is_thanos4u() || !ctx.link.is_connected() {
            return Ok(());
        }
        let mdbox = shared.controller.is_mdbox();
        let with_secondary = Self::has_secondary_port(ctx);
        let state = &mut shared.controller;
        let targets = [
            (self.main.as_mut(), &mut state.main_pending, &mut state.main_config),
            (
                if with_secondary { self.secondary.as_mut() } else { None },
                &mut state.secondary_pending,
                &mut state.secondary_config,
            ),
        ];
        let mut result = Ok(());
        for (amc, pending, config) in targets {
            let Some(amc) = amc else { continue };
            result = push_to(amc, pending, config, mdbox, ctx);
            if result.is_err() {
                break;
            }
        }
        self.shared.update(|s| {
            s.controller.main_pending = std::mem::take(&mut shared.controller.main_pending);
            s.controller.secondary_pending = std::mem::take(&mut shared.controller.secondary_pending);
            s.controller.main_config = std::mem::take(&mut shared.controller.main_config);
            s.controller.secondary_config = std::mem::take(&mut shared.controller.secondary_config);
        });
        result
    }
}

/// One controller's part of the parameter push.
fn push_to(
    amc: &mut Amc,
    pending: &mut Vec<PendingChange>,
    config: &mut ControllerConfig,
    mdbox: bool,
    ctx: &mut MotionContext<'_>,
) -> Result<(), MotionError> {
    push_to_with_print(amc, pending, config, mdbox, ctx, python_print)
}

fn push_to_with_print(
    amc: &mut Amc,
    pending: &mut Vec<PendingChange>,
    config: &mut ControllerConfig,
    mdbox: bool,
    ctx: &mut MotionContext<'_>,
    mut print: impl FnMut(&[&str]),
) -> Result<(), MotionError> {
    let mut sent = false;
    for change in pending.iter() {
        let Some(parameter) = change.field.parameter() else {
            continue;
        };
        // The command (including its pause) precedes its printed line; a failed command prints nothing.
        // A plain key and a per-motor key each have their own frame line.
        // Only the plain commands format their value as a zero-padded number.
        let dispatch = if parameter.motor().is_some() { 1007 } else { 1000 };
        amc.write_parameter(parameter, &change.value, mdbox, ctx.host.clock())
            .map_err(|e| amc_error(e).through(at("handle_motor_cmds", dispatch)))?;
        let (name, value) = (change.field.name(), change.value.to_string());
        match parameter.motor() {
            Some(m) => print(&["sending motor", &name, &m.to_string(), &value]),
            None => print(&["sending value", &name, &value]),
        }
        sent = true;
    }
    if sent {
        pending.clear();
        // The frame of the parameter push.
        let left_at = |line: u32| move |e: AmcError| amc_error(e).through(at("handle_motor_cmds", line));
        amc.save_all(false, mdbox, ctx.host.clock()).map_err(left_at(1012))?;
        amc.save_all(true, mdbox, ctx.host.clock()).map_err(left_at(1013))?;
        *config = amc.config(ConfigKind::Long, ctx.host.clock()).map_err(left_at(1014))?;
    }
    Ok(())
}

/// The field comparison of a secondary controller's identification.
fn queue_secondary_sync(state: &mut ControllerState) -> Result<(), MotionError> {
    for field in SECONDARY_SYNC_FIELDS {
        let main = value_of(&state.main_config, field)?.clone();
        if &main != value_of(&state.secondary_config, field)? {
            state.queue(Role::Secondary, field, main);
        }
    }
    state.queue(Role::Main, Field::DisableParkType, FieldValue::Int(MAIN_DISABLE_PARK_TYPE));
    state.queue(Role::Secondary, Field::DisableParkType, FieldValue::Int(SECONDARY_DISABLE_PARK_TYPE));
    Ok(())
}

/// The scan filters of a connect: the port is allowed and not in use.
fn usable(port: &str, ctx: &MotionContext<'_>) -> bool {
    allowed_search_com_ports(port, &ctx.host.allowed_com_ports()) && !ctx.host.claimed_ports().contains(port)
}

fn amc_error(e: AmcError) -> MotionError {
    match e {
        AmcError::Link(l) => MotionError::Link(l),
        AmcError::Raised(error) => error,
        other => MotionError::Protocol(other.to_string()),
    }
}

fn value_of(cfg: &ControllerConfig, field: Field) -> Result<&FieldValue, MotionError> {
    // The key error of a configuration without that key.
    cfg.get(field).ok_or_else(|| MotionError::Native(format!("KeyError: {}", python::str_repr(&field.name()))))
}

fn text_of(cfg: &ControllerConfig, field: Field) -> Result<String, MotionError> {
    Ok(value_of(cfg, field)?.to_string())
}

/// The vertical stroke setting to write: the value times 10, in the section of the selected model's
/// manufacturer; `* 10` multiplies a number and repeats text (a configuration field that is not an integer
/// is kept as text). A product beyond 64 bits stays at the limit.
fn stroke_write(ctx: &MotionContext<'_>, value: &FieldValue) -> (String, LegacyValue) {
    let written = match value {
        FieldValue::Int(stroke) => LegacyValue::Int(stroke.saturating_mul(10)),
        FieldValue::Text(text) => LegacyValue::Str(text.repeat(10)),
    };
    (ctx.model.manufacturer.to_string(), written)
}

impl MotionDriver for ThanosDriver {
    /// Connects: the configured port when `com_port` is set, else the USB scan with the
    /// cached-port preference and the secondary search. An error is returned with the link state as it was.
    /// The controllers of an earlier connection stay open until a new port
    /// opens in their place, so a port they still hold cannot be opened again.
    fn connect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let port = self.settings.get().com_port;
        if port.is_empty() {
            self.connect_by_scan(ctx)
        } else {
            self.connect_manual(&port, ctx)
        }
    }

    /// Disconnects: closes both controllers.
    fn disconnect(&mut self, _ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        for amc in [self.main.take(), self.secondary.take()].into_iter().flatten() {
            amc.close();
        }
        Ok(())
    }

    /// A stream frame; errors that escape the handled send block are suppressed silently.
    fn send_stream(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.send_stream_native(&mut native::list_of(motors), ctx)
    }

    /// A stream frame on the caller's list (which is only read).
    fn send_stream_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let _ = self.send_motor_position(motors, ctx);
        Ok(())
    }

    /// A test frame: parameter push, then a frame in test mode with no game running.
    fn send_test(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.send_test_native(&mut native::list_of(motors), ctx)
    }

    fn send_test_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        // The parameter push.
        self.push_pending_parameters(ctx).map_err(|e| e.through(at("send_test", 1114)))?;
        let settings = self.settings.get();
        if live_test_gate(&settings) {
            let _ = self.send_motor_position(motors, ctx);
        }
        Ok(())
    }

    /// The model's controller count after a connect: 2 once a Thanos4U(M) main with more than four
    /// motors raised it for this model (for the rest of the run), else the table value.
    fn expected_controllers(&self, model: &ModelSpec) -> Option<i64> {
        let raised = self.two_controller_models.contains(&model.name);
        Some(if raised { 2 } else { model.controllers as i64 })
    }

    fn actuators_position(&self) -> Option<ActuatorPositions> {
        self.actuators_travel().map(CornerTravel::to_positions)
    }

    fn actuators_travel(&self) -> Option<CornerTravel> {
        self.shared.get().vertical_positions.map(CornerTravel::from)
    }

    fn describe(&self) -> String {
        let shared = self.shared.get();
        format!("Thanos {} firmware {}", shared.controller.controller, shared.controller.firmware)
    }
}

#[cfg(test)]
mod tests {
    use super::super::amc::{upper_hex, ANSWER_KEY, REQUEST_KEY};
    use super::super::xtea;
    use super::*;
    use crate::discovery::UsbIdentity;
    use crate::motion::testing::{Device, FakeHost};
    use crate::motion::{motion_model, LinkState};

    const CHALLENGE: &str = "abcdefghABCDEFGH";

    fn usb_port(path: &str, vid: u16, pid: u16) -> PortInfo {
        PortInfo {
            path: path.into(),
            stable_path: None,
            usb: Some(UsbIdentity {
                vendor_id: vid,
                product_id: pid,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        }
    }

    fn host_with(ports: Vec<PortInfo>) -> FakeHost {
        let mut host = FakeHost::default();
        host.ports = ports;
        host
    }

    /// Replies of a controller that passes the handshake for [`CHALLENGE`].
    fn handshake_replies() -> Vec<(Vec<u8>, Vec<u8>)> {
        let enc = upper_hex(&xtea::encrypt_ecb(&REQUEST_KEY, CHALLENGE.as_bytes()).unwrap());
        let answer = upper_hex(&xtea::encrypt_ecb(&ANSWER_KEY, CHALLENGE.as_bytes()).unwrap());
        vec![
            (
                protocol::terminated(format!("ZP{}0", &enc[..16]).as_bytes()),
                format!("1st half:{}", &enc[..16]).into_bytes(),
            ),
            (
                protocol::terminated(format!("ZP{}1", &enc[16..]).as_bytes()),
                format!("\r\n2st half:{}", &enc[16..]).into_bytes(),
            ),
            (b"CMD88".to_vec(), format!("\r\nOK\r\nTX:{answer}\r\n").into_bytes()),
        ]
    }

    /// A long configuration line (`CMD55`) with every value `v` except the listed overrides.
    fn long_config_line(v: i64, overrides: &[(usize, &str)]) -> String {
        let mut fields: Vec<String> = (0..42).map(|_| v.to_string()).collect();
        fields[0] = "SRS".into();
        for (i, text) in overrides {
            fields[*i] = text.to_string();
        }
        fields.join(":") + "\r\n"
    }

    fn thanos4u(role: char, long_config: &str) -> Device {
        let mut replies = handshake_replies();
        replies.push((b"RQM".to_vec(), format!("Thanos4U({role}):x\r\n").into_bytes()));
        replies.push((b"CMD55".to_vec(), long_config.as_bytes().to_vec()));
        Device { replies, ..Device::default() }
    }

    struct Rig {
        driver: ThanosDriver,
        settings: LiveSettings<ThanosSettings>,
        shared: LiveSettings<ThanosShared>,
        link: LinkState,
        host: FakeHost,
        model: &'static str,
    }

    impl Rig {
        fn new(host: FakeHost, model: &'static str) -> Self {
            let settings = LiveSettings::new(ThanosSettings::default());
            let shared = LiveSettings::new(ThanosShared::default());
            let driver = ThanosDriver::new(settings.clone(), shared.clone()).with_challenge(|| CHALLENGE.to_string());
            Rig { driver, settings, shared, link: LinkState::default(), host, model }
        }

        fn call<R>(&mut self, f: impl FnOnce(&mut ThanosDriver, &mut MotionContext<'_>) -> R) -> R {
            let mut ctx = MotionContext {
                model: motion_model(self.model, false).unwrap(),
                link: &mut self.link,
                host: &mut self.host,
            };
            f(&mut self.driver, &mut ctx)
        }

        fn connect(&mut self) -> Result<(), MotionError> {
            self.call(|d, ctx| d.connect(ctx))
        }

        fn stream(&mut self, motors: &[i64]) -> Result<(), MotionError> {
            self.call(|d, ctx| d.send_stream(motors, ctx))
        }

        fn test(&mut self, motors: &[i64]) -> Result<(), MotionError> {
            self.call(|d, ctx| d.send_test(motors, ctx))
        }
    }

    /// Connect: with no cached port (none or missing) the first pass
    /// tries every port; an AMC-AASD15A is accepted without the handshake; firmware >= 2.11.fix4 stores the
    /// stroke.
    #[test]
    fn connect_first_pass_without_cache_accepts_amc_model() {
        let mut host = host_with(vec![usb_port("/dev/ttyUSB3", 0x0403, 0x6001)]);
        host.devices.insert(
            "/dev/ttyUSB3".into(),
            Device::replying(&[
                (b"RQM", b"AMC-AASD15A:a:b\r\n"),
                (b"CMD56", b"SRS:v2:11.fix4:AMC-AASD15A::4:0:5:6:1:15:7:1:1:2\r\n"),
            ]),
        );
        let mut rig = Rig::new(host, "4 Actuators [2 Front + 2 Rear]");
        rig.connect().unwrap();
        assert!(rig.link.is_connected());
        assert_eq!(rig.link.ports.get(&0).map(String::as_str), Some("/dev/ttyUSB3"));
        let shared = rig.shared.get();
        assert_eq!(shared.controller.controller, "AMC-AASD15A");
        assert_eq!(shared.controller.firmware, "2.11.fix4");
        assert_eq!(shared.vertical_stroke.map(|(_, value)| value), Some(LegacyValue::Int(150)));
        assert_eq!(shared.cache.main().as_deref(), Some("/dev/ttyUSB3"));
        let writes = rig.host.log("/dev/ttyUSB3").written();
        assert_eq!(writes, vec![b"RQM".to_vec(), b"CMD56".to_vec(), b"RQM".to_vec()], "no handshake for AMC models");
        assert_eq!(rig.host.log("/dev/ttyUSB3").opens[0], OPEN_OPTIONS);
    }

    /// The identification of a Thanos4U(M) as main: long config, stroke1 × 10, then the XTEA handshake.
    #[test]
    fn connect_thanos4u_main_runs_handshake() {
        let mut host = host_with(vec![usb_port("/dev/ttyUSB1", 0x2341, 0x0042)]);
        host.devices.insert("/dev/ttyUSB1".into(), thanos4u('M', &long_config_line(3, &[(26, "15")])));
        let mut rig = Rig::new(host, "4 Actuators [2 Front + 2 Rear]");
        rig.shared.read(|s| s.cache.set(PortCache::MAIN, "/dev/ttyUSB1"));
        rig.connect().unwrap();
        assert!(rig.link.is_connected());
        let shared = rig.shared.get();
        assert_eq!(shared.controller.controller, "Thanos4U(M)");
        assert_eq!(shared.vertical_stroke.map(|(_, value)| value), Some(LegacyValue::Int(150)));
        let writes = rig.host.log("/dev/ttyUSB1").written();
        assert_eq!(&writes[..3], &[b"RQM".to_vec(), b"RQM".to_vec(), b"CMD55".to_vec()]);
        assert!(writes[3].starts_with(b"ZP") && writes[5] == b"CMD88");
    }

    fn connected_amc_rig(model: &'static str) -> Rig {
        let mut host = host_with(vec![usb_port("/dev/ttyUSB3", 0x0403, 0x6001)]);
        host.devices.insert(
            "/dev/ttyUSB3".into(),
            Device::replying(&[
                (b"RQM", b"AMC-AASD15A:a:b\r\n"),
                (b"CMD56", b"SRS:v2:12:AMC-AASD15A::4:0:5:6:1:15:7:1:1:2\r\n"),
            ]),
        );
        let mut rig = Rig::new(host, model);
        rig.shared.read(|s| s.cache.set(PortCache::MAIN, "/dev/ttyUSB3"));
        rig.connect().unwrap();
        assert!(rig.link.is_connected());
        rig
    }

    fn frames_after_connect(rig: &mut Rig) -> Vec<Vec<u8>> {
        rig.host.log("/dev/ttyUSB3").written().into_iter().skip(3).collect()
    }

    /// A motion frame: reverse flags (65536 - v) on ports 5..8, the spike filter pushed once when it
    /// changes (range, level, TL level, on/off ×2), the actuator positions in mm.
    #[test]
    fn send_stream_reverse_flags_and_spike_filter() {
        let mut rig = connected_amc_rig("8 Actuators [2 Front + 2 Rear + 2 TL + Surge + Belt]");
        rig.settings.update(|s| {
            s.reverse_ports = [true, false, false, true];
            s.spike_filter_vertical = 1000.0;
            s.spike_filter_horizontal = 600.0;
            s.compensation_stroke_mm = 100;
        });
        let motors = [100, 200, 300, 65535, 1000, 2000, 3000, 0, 0, 0, 0, 0];
        rig.stream(&motors).unwrap();
        rig.stream(&motors).unwrap();
        let frames = frames_after_connect(&mut rig);
        // pre = 2000 → range trunc(2000/255) = 7; level trunc(1000/7) = 142; TL trunc(600/7) = 85
        assert_eq!(
            &frames[..5],
            &[b"spv15007".to_vec(), b"spv16142".to_vec(), b"spv18085".to_vec(), b"spv171".to_vec(), b"spv191".to_vec()]
        );
        let expected = protocol::position_frame(&[100, 200, 300, 65535, 64536, 2000, 3000, 65536]);
        assert_eq!(frames[5], expected);
        assert_eq!(frames[6], expected, "spike filter unchanged: not sent again");
        assert_eq!(frames.len(), 7);
        let p = rig.shared.get().vertical_positions.unwrap();
        assert_eq!(p.rear_right, 100.0);
        assert_eq!(rig.driver.actuators_travel().unwrap().rear_right, 100.0);
        assert_eq!(rig.driver.actuators_position().unwrap().rear_right, 100);
    }

    /// The parameter push: queued fields are written in their parameter's format, then spv45, spv46 and CMD55;
    /// the queue is emptied and the configuration re-read.
    #[test]
    fn send_test_pushes_pending_parameters() {
        let mut host = host_with(vec![usb_port("/dev/ttyUSB1", 0x0403, 0x6001)]);
        host.devices.insert("/dev/ttyUSB1".into(), thanos4u('M', &long_config_line(3, &[(26, "15")])));
        let mut rig = Rig::new(host, "4 Actuators [2 Front + 2 Rear]");
        rig.shared.read(|s| s.cache.set(PortCache::MAIN, "/dev/ttyUSB1"));
        rig.connect().unwrap();
        let before = rig.host.log("/dev/ttyUSB1").written().len();
        rig.shared.update(|s| {
            s.controller.queue(Role::Main, Field::Stroke(2), FieldValue::Int(20));
            s.controller.queue(Role::Main, Field::ParkMoveSpeed, FieldValue::Int(2));
            s.controller.queue(Role::Main, Field::Model, FieldValue::Int(9));
        });
        rig.test(&[0; 12]).unwrap();
        let writes: Vec<Vec<u8>> = rig.host.log("/dev/ttyUSB1").written().into_iter().skip(before).collect();
        assert_eq!(
            writes,
            vec![b"spv25020".to_vec(), b"spv05002".to_vec(), b"spv45".to_vec(), b"spv46".to_vec(), b"CMD55".to_vec()]
        );
        assert!(rig.shared.get().controller.main_pending.is_empty());
    }
}
