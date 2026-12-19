//! The motion platform: the stream loop, the
//! test loop, the motion part of the connection scan
//! and the driver table.

pub mod convert;
pub mod drivers;
pub mod yaw_threads;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use openrigcue_config::catalog::{Catalog, GameKind as CatalogKind};
use openrigcue_config::import::value::LegacyValue;
use openrigcue_config::settings::Settings;
use openrigcue_config::tunes::Tune;
use openrigcue_cueing::{
    loop_period_from_config, test_action, test_period_from_config, ClipFactors, ConfigView, CueError, GameConfigView,
    GameKind, HostOs, Listener, Missing, MotionConfig, MotionCueing, NativeConfig, NativePositions, Positions, PyValue,
    RawGameConfig, SmoothingInputs, StreamContext, TestContext, IDLE_TEST_PERIOD,
};
use openrigcue_devices::discovery::ClaimedPorts;
use openrigcue_devices::motion::{
    motion_model, ActuatorPositions, ConnectPassInputs, ControllerIdentity, LinkState, MotionError, MotionHost,
    MotionRegistry, SharedLink, SystemHost,
};
use openrigcue_model::Telemetry;
use serde::Serialize;

use self::convert::DriverRuntime;
use self::drivers::{DriverSettings, Smc3Module};
use crate::runtime::Controls;
use crate::state::ServiceState;

/// The motion state the UI shows (`motion_status`, `motion_com_port`, `motion_warning`, `smc3_version`,
/// `actuators_position`, `motion_stream`, `mc_heave`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MotionView {
    pub link: LinkState,
    pub warning: String,
    /// The motion error flag. It starts `false` and nothing sets it: the Dyadic, PROSIMU,
    /// SimTech Revolution and SCN6 drivers only read it in their connect gates, and
    /// `set_hardware_widget` reads it for the Motionbox tooltip. It is
    /// published so the drivers and the sidebar read the same value.
    pub error: bool,
    pub identity: Option<ControllerIdentity>,
    pub actuators: Option<ActuatorPositions>,
    /// The actuator positions as the drivers compute them: each corner's travel in millimetres (float).
    pub travel: Option<openrigcue_devices::motion::driver_support::CornerTravel>,
    /// The last frame handed to the driver.
    pub stream: Option<Positions>,
    /// The shared motor list as dynamically typed values, including wide integers and in-place driver edits.
    pub native_stream: Option<LegacyValue>,
    /// `mc_heave`: the vertical acceleration of the last stream frame, or the heave slider / 10 in test mode.
    pub heave_cue: f64,
    #[serde(skip)]
    pub native_heave_cue: Option<LegacyValue>,
    /// The actuators, the axis assignment status and the traction-loss port of the Dyadic and
    /// PROSIMU drivers (Hardware page Axis Assignment).
    pub assignment: Option<openrigcue_devices::motion::AxisAssignment>,
}

/// A [`MotionHost`] whose port-arbitration inputs the service keeps current.
pub trait PortHost: MotionHost + Send {
    /// The accessory ports and `[APP] allowed_com_ports`, before every connect pass.
    fn set_port_rules(&mut self, claimed: ClaimedPorts, allowed_com_ports: String);
}

impl PortHost for SystemHost {
    fn set_port_rules(&mut self, claimed: ClaimedPorts, allowed_com_ports: String) {
        self.claimed = claimed;
        self.allowed_com_ports = allowed_com_ports;
    }
}

/// The cueing settings and tune of the current configuration revision and profile generation.
struct CachedInputs {
    key: (u64, u64),
    settings: NativeConfig,
    tune: RawGameConfig,
}

/// The same global configuration and profile the UI changes, without retaining its write locks
/// while calculating a frame or sleeping. Derived views are cached only for their revision.
struct LiveMotionInputs {
    controls: crate::runtime::Shared<Controls>,
    session: crate::runtime::Shared<crate::runtime::SessionView>,
    config: crate::runtime::Shared<crate::store::ConfigStore>,
    profile: crate::runtime::Shared<crate::profile::ActiveProfile>,
    config_cache: Mutex<Option<(u64, Arc<NativeConfig>)>>,
    profile_cache: Mutex<Option<(u64, Arc<RawGameConfig>)>>,
}

impl LiveMotionInputs {
    fn new(state: &ServiceState) -> Self {
        Self {
            controls: state.controls.clone(),
            session: state.session.clone(),
            config: state.config.clone(),
            profile: state.profile.clone(),
            config_cache: Mutex::new(None),
            profile_cache: Mutex::new(None),
        }
    }

    fn config(&self) -> Arc<NativeConfig> {
        let config = self.config.read();
        let mut cache = lock(&self.config_cache);
        if cache.as_ref().is_none_or(|(revision, _)| *revision != config.revision()) {
            *cache = Some((config.revision(), Arc::new(NativeConfig::live(&config.native_settings_tree()))));
        }
        Arc::clone(&cache.as_ref().expect("cached above").1)
    }

    fn profile(&self) -> Arc<RawGameConfig> {
        let profile = self.profile.read();
        let mut cache = lock(&self.profile_cache);
        if cache.as_ref().is_none_or(|(generation, _)| *generation != profile.generation) {
            *cache = Some((profile.generation, Arc::new(RawGameConfig::live(&profile.native_tune()))));
        }
        Arc::clone(&cache.as_ref().expect("cached above").1)
    }
}

impl ConfigView for LiveMotionInputs {
    fn current_test_value(&self, index: usize) -> Option<PyValue> {
        self.controls.read().native_motion_test_values().get(index).cloned()
    }
    fn current_game(&self) -> Option<String> {
        Some(self.session.read().game_key().to_owned())
    }
    fn current_previous_game(&self) -> Option<String> {
        Some(self.session.read().previous_game.clone().unwrap_or_default())
    }
    fn current_listener(&self) -> Option<Listener> {
        Some(listener(self.session.read().listener_key()))
    }
    fn current_game_kind(&self) -> Option<GameKind> {
        Some(game_kind(self.session.read().game_key()))
    }
    fn current_model(&self) -> Option<Result<PyValue, CueError>> {
        Some(self.read_value("MOTIONBOX", "model"))
    }
    fn value(&self, section: &str, key: &str) -> Result<std::borrow::Cow<'_, str>, Missing> {
        self.config().value(section, key).map(|value| std::borrow::Cow::Owned(value.into_owned()))
    }

    fn read_value(&self, section: &str, key: &str) -> Result<PyValue, CueError> {
        self.config().read_value(section, key)
    }
}

impl GameConfigView for LiveMotionInputs {
    fn item(&self, key: &str) -> Option<std::borrow::Cow<'_, PyValue>> {
        self.profile().item(key).map(|value| std::borrow::Cow::Owned(value.into_owned()))
    }

    fn read_item(&self, key: &str) -> Result<std::borrow::Cow<'_, PyValue>, CueError> {
        self.profile().read_item(key).map(|value| std::borrow::Cow::Owned(value.into_owned()))
    }
}

impl SmoothingInputs for LiveMotionInputs {
    fn soft_start_manufacturer(&self) -> String {
        // The worker looks up the selected model itself when it starts, with the
        // DOF REALITY fallback when the model lookup fails.
        self.read_value("MOTIONBOX", "model")
            .ok()
            .and_then(|model| {
                model
                    .to_native()
                    .python_string()
                    .and_then(|value| value.scalar_string())
                    .and_then(|model| motion_model(&model, false).map(|model| model.manufacturer))
            })
            .unwrap_or("DOF REALITY")
            .to_owned()
    }

    fn soft_start_timer(&self, manufacturer: &str) -> Result<i128, CueError> {
        self.read_value(manufacturer, "soft_start_stop_timer")?.to_int()
    }

    fn gear_smoothing_factor(&self) -> Result<i128, CueError> {
        self.read_item("gear_smoothing_factor")?.to_int()
    }
    fn soft_start_timer_value(&self, manufacturer: &str) -> Result<PyValue, CueError> {
        self.read_value(manufacturer, "soft_start_stop_timer")?.to_integer_value()
    }
    fn gear_smoothing_factor_value(&self) -> Result<PyValue, CueError> {
        self.read_item("gear_smoothing_factor")?.to_integer_value()
    }
}

/// The cueing half of the motion state: the stream state, the platform
/// table and the settings derived from the configuration.
pub struct CueingUnit {
    cueing: MotionCueing,
    /// The mixing tables as loaded (with the documents folder's CSV tables when there are any).
    config: MotionConfig,
    cached: Option<CachedInputs>,
    live: Option<Arc<LiveMotionInputs>>,
}

/// The driver half: the driver table, its connection state and the host it talks through.
pub struct DriverUnit {
    registry: MotionRegistry,
    host: Box<dyn PortHost>,
}

/// What one motion frame reads from the rest of the service.
pub struct FrameState<'a> {
    pub settings: &'a Settings,
    pub revision: u64,
    pub tune: &'a Tune,
    pub profile: &'a crate::profile::ActiveProfile,
    pub generation: u64,
    pub controls: &'a Controls,
    pub game: &'a str,
    pub listener: &'a str,
    pub previous_game: &'a str,
    pub telemetry: &'a Telemetry,
    /// The motion error flag ([`MotionView::error`]).
    pub motion_error: bool,
}

impl FrameState<'_> {
    fn driver_runtime(&self) -> DriverRuntime<'_> {
        DriverRuntime {
            game_running: self.game,
            listener_running: self.listener,
            motion_test: self.controls.tests.motion_test,
            motion_switch: self.controls.switches.motion,
            motion_error: self.motion_error,
            telemetry: self.telemetry,
            simtech_tune: self.profile.native_simtech_tune(),
        }
    }
}

impl CueingUnit {
    /// A fresh cueing state over the built-in mixing tables (no CSV tables); the clip factors are read once.
    pub fn new(settings: &Settings) -> CueingUnit {
        CueingUnit::with_config(settings, MotionConfig::builtin().clone())
    }

    fn with_config(settings: &Settings, config: MotionConfig) -> CueingUnit {
        let mut cueing = MotionCueing::without_platform(convert::clip_factors(settings));
        cueing.set_motion_config(Arc::new(config.clone()));
        CueingUnit { cueing, config, cached: None, live: None }
    }

    /// The cueing start-up (with the mixing tables and the override CSV tables of the `documents` folder).
    /// Clip factors are converted from the stored settings one by one;
    /// a missing or invalid value fails the start-up there.
    pub fn import(settings: &Settings, documents: &std::path::Path) -> Result<CueingUnit, String> {
        Self::import_stages(settings, documents, &mut false)
    }

    fn import_stages(
        settings: &Settings,
        documents: &std::path::Path,
        yaw_imported: &mut bool,
    ) -> Result<CueingUnit, String> {
        let config = MotionConfig::load(documents).map_err(|e| e.to_string())?;
        convert::native_smc3_startup(&settings.native_snapshot(), settings.motion.reaction_speed)?;
        // In the start-up order, Yaw VR follows SMC3 and precedes the clip reads.
        *yaw_imported = true;
        let native = NativeConfig(PyValue::from(&LegacyValue::Dict(settings.native_snapshot())));
        let clips = ClipFactors::read(&native).map_err(|error| error.traceback())?;
        let mut cueing = MotionCueing::without_platform(clips);
        cueing.set_motion_config(Arc::new(config.clone()));
        Ok(CueingUnit { cueing, config, cached: None, live: None })
    }

    /// Brings the cueing settings and the selected platform up to date with the configuration and tune. A model
    /// the platform table does not know is [`MotionConfig::unlisted`]: the stream path fails with a missing-model error on it
    /// every frame and test mode computes with the `None` model's values.
    fn prepare(&mut self, frame: &FrameState<'_>) {
        let key = (frame.revision, frame.generation);
        if self.cached.as_ref().is_none_or(|c| c.key != key) {
            let model = frame.settings.motion.model.clone();
            let platform = self.config.select(&model).unwrap_or_else(|error| {
                // Only broken built-in tables fail here.
                tracing::error!(model, %error, "motion platform tables do not load");
                None
            });
            match platform {
                Some(platform) => self.cueing.set_platform(platform),
                None => self.cueing.clear_platform(),
            }
            self.cached = Some(CachedInputs {
                key,
                settings: NativeConfig(PyValue::from(&LegacyValue::Dict(frame.settings.native_snapshot()))),
                tune: RawGameConfig(PyValue::from(&frame.profile.native_tune())),
            });
        }
    }

    /// The computation of one stream frame on the telemetry the stream loop passes (already scanned for
    /// NaN); `None` while no game listener runs or no platform model is selected. Nothing is recorded yet
    /// ([`MotionCueing::compute`]).
    pub fn stream_positions(&mut self, frame: &FrameState<'_>, now: Instant) -> Result<Option<Positions>, CueError> {
        self.stream_positions_native(frame, now)?
            .map(|values| {
                let mut out = [0; 12];
                for (i, v) in values.into_iter().enumerate() {
                    out[i] = v
                        .integer()
                        .and_then(|v| v.try_into().ok())
                        .ok_or_else(|| CueError::overflow("Python int too large to convert to C long"))?;
                }
                Ok(out)
            })
            .transpose()
    }
    pub fn stream_positions_native(
        &mut self,
        frame: &FrameState<'_>,
        now: Instant,
    ) -> Result<Option<NativePositions>, CueError> {
        self.prepare(frame);
        let cached = self.cached.as_ref().expect("prepared above");
        let (settings, tune): (&dyn ConfigView, &dyn GameConfigView) = self
            .live
            .as_ref()
            .map_or((&cached.settings as &dyn ConfigView, &cached.tune as &dyn GameConfigView), |live| {
                (live.as_ref() as &dyn ConfigView, live.as_ref() as &dyn GameConfigView)
            });
        let context = StreamContext {
            settings,
            tune,
            listener: listener(frame.listener),
            game: frame.game,
            previous_actual_game: frame.previous_game,
            game_kind: game_kind(frame.game),
        };
        self.cueing.compute_native(frame.telemetry, &context, now)
    }

    /// The computation of one test pass: the frame of the current test sliders and its `heave`
    /// (a tenth of the heave slider, published as `mc_heave`); `None` while no platform model is selected.
    pub fn test_positions(&mut self, frame: &FrameState<'_>) -> Result<Option<(Positions, f64)>, CueError> {
        self.prepare(frame);
        let cached = self.cached.as_ref().expect("prepared above");
        let (settings, tune): (&dyn ConfigView, &dyn GameConfigView) = self
            .live
            .as_ref()
            .map_or((&cached.settings as &dyn ConfigView, &cached.tune as &dyn GameConfigView), |live| {
                (live.as_ref() as &dyn ConfigView, live.as_ref() as &dyn GameConfigView)
            });
        let context = TestContext { settings, tune, game: frame.game };
        self.cueing.test_native_frame(&frame.controls.native_motion_test_values(), &context)
    }
}

impl DriverUnit {
    /// The driver table under the Windows rules; `translate` is the UI language's translation.
    pub fn new(
        settings: &Settings,
        drivers: &DriverSettings,
        host: Box<dyn PortHost>,
        translate: openrigcue_devices::motion::yaw_vr::Translate,
    ) -> DriverUnit {
        let smc3 = Smc3Module::new(drivers.smc3.clone());
        let registry = drivers::motion_registry(drivers::driver_environment(settings), drivers, &smc3, translate);
        DriverUnit { registry, host }
    }

    /// A unit over a prepared registry (tests).
    pub fn with_registry(registry: MotionRegistry, host: Box<dyn PortHost>) -> DriverUnit {
        DriverUnit { registry, host }
    }

    fn send_stream_native(&mut self, model: &str, positions: &mut LegacyValue) -> Result<(), MotionError> {
        self.registry.send_stream_native_in_place(model, positions, self.host.as_mut())
    }
    fn send_test_native(&mut self, model: &str, positions: &mut LegacyValue) -> Result<(), MotionError> {
        self.registry.send_test_native_in_place(model, positions, self.host.as_mut())
    }
    fn debug_native(&mut self, model: &str, positions: &LegacyValue) -> Result<(), MotionError> {
        self.registry.debug_native(model, positions, self.host.as_mut())
    }

    /// Disconnects and forgets the motion ports while the motion switch is off (test loop;
    /// an error ends the test thread).
    fn switch_off(&mut self, model: &str) -> Result<(), MotionError> {
        self.registry.switch_off(model, self.host.as_mut())
    }

    fn connect_inputs<'a>(settings: &'a Settings, motion_switch_on: bool) -> ConnectPassInputs<'a> {
        ConnectPassInputs {
            model: &settings.motion.model,
            motion_switch_on,
            auto_search: settings.motion.auto_search,
            enable_debug: settings.motion.debug,
        }
    }

    /// Both motion steps of one connection scan pass ([`MotionRegistry::connect_pass`]).
    fn connect_pass(&mut self, settings: &Settings, motion_switch_on: bool, claimed: ClaimedPorts) {
        self.host.set_port_rules(claimed, settings.app.allowed_serial_ports.join(","));
        self.registry.connect_pass(&Self::connect_inputs(settings, motion_switch_on), self.host.as_mut());
    }

    /// The motion connect of one connection scan pass ([`MotionRegistry::connect_step`]).
    fn connect_step(&mut self, settings: &Settings, motion_switch_on: bool, claimed: ClaimedPorts) {
        self.host.set_port_rules(claimed, settings.app.allowed_serial_ports.join(","));
        self.registry.connect_step(&Self::connect_inputs(settings, motion_switch_on), self.host.as_mut());
    }

    /// The motion port check of one connection scan pass ([`MotionRegistry::check_ports`]).
    fn check_ports(&mut self, settings: &Settings, motion_switch_on: bool) -> Result<(), MotionError> {
        self.registry.check_ports(&Self::connect_inputs(settings, motion_switch_on), self.host.as_mut())
    }

    /// The motion controller ports.
    pub fn ports(&self) -> Vec<String> {
        self.registry.link().ports.values().cloned().collect()
    }

    fn publish(&self, model: &str, drivers: &DriverSettings, view: &mut MotionView) {
        view.link = self.registry.link().clone();
        view.warning = drivers.warning();
        view.identity = self.registry.identity(model);
        view.actuators = self.registry.actuators_position(model);
        view.travel = self.registry.actuators_travel(model);
        view.assignment = self.registry.assignment(model);
    }
}

/// The running listener as the cueing sees it: none or a game listener.
fn listener(listener_running: &str) -> Listener {
    match listener_running {
        "none" => Listener::None,
        "emulator" => Listener::Emulator,
        "test" => Listener::Test,
        _ => Listener::Game,
    }
}

/// The running game's catalog type, `racing` for an id the catalog does not know.
fn game_kind(game: &str) -> GameKind {
    match Catalog::builtin().game(game).map(|g| g.kind) {
        None | Some(CatalogKind::Racing) => GameKind::Racing,
        Some(_) => GameKind::Other,
    }
}

/// Whether the `MOTIONBOX` model's type is serial, `None` when unknown.
pub fn model_is_serial(model: &str) -> Option<bool> {
    motion_model(model, false).map(|m| m.transport == openrigcue_devices::motion::Transport::Serial)
}

/// The motion state shared by its loops, the connection scan and the API. The cueing and the drivers have
/// separate locks so a slow connect (an SMC3 port probe takes seconds) does not hold up the cueing, which
/// is computed concurrently in its own thread.
#[derive(Clone)]
pub struct MotionHandle {
    test_motion_config: Arc<MotionConfig>,
    test_clips: ClipFactors,
    cueing: Arc<Mutex<CueingUnit>>,
    drivers: Arc<Mutex<DriverUnit>>,
    settings: DriverSettings,
    /// The motion status and ports as the drivers and their own threads write them.
    link: SharedLink,
    /// `false` when the cueing start-up failed ([`MotionHandle::import`]): no stream or test thread
    /// runs and no motion driver connects.
    available: bool,
    /// Whether start-up reached the Yaw VR driver before a later failure.
    yaw_imported: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn current_driver_model(state: &ServiceState) -> Result<String, MotionError> {
    let root = state.config.read().native_settings_tree();
    let config = NativeConfig::live(&root);
    let model = config
        .read_value("MOTIONBOX", "model")
        .map_err(|e| MotionError::Native(format!("{}: {}", e.exception().name(), e.message())))?;
    let raw = model.to_native().resolved();
    if let Some(text) = raw.python_string().and_then(|v| v.scalar_string()) {
        return Ok(text);
    }
    if matches!(raw, LegacyValue::List(_) | LegacyValue::Dict(_) | LegacyValue::Set(_) | LegacyValue::ByteArray(_)) {
        return Err(MotionError::Native(format!("TypeError: unhashable type: '{}'", raw.type_name())));
    }
    Err(MotionError::Native(format!("KeyError: {}", model.repr())))
}

impl MotionHandle {
    pub fn new(cueing: CueingUnit, drivers: DriverUnit, settings: DriverSettings) -> MotionHandle {
        let link = drivers.registry.shared_link();
        let test_motion_config = Arc::new(cueing.config.clone());
        let test_clips = *cueing.cueing.clip_factors();
        MotionHandle {
            test_motion_config,
            test_clips,
            cueing: Arc::new(Mutex::new(cueing)),
            drivers: Arc::new(Mutex::new(drivers)),
            settings,
            link,
            available: true,
            yaw_imported: true,
        }
    }

    /// A cueing state over the built-in tables and the driver table (Windows rules) on `host`.
    ///
    /// The SMC3 settings are filled from the configuration before the driver table is built, because the SMC3
    /// driver reads `left/right_debug_port` and `reaction_speed` when it is created.
    /// Texts the drivers write are left untranslated ([`MotionHandle::import`] translates them).
    pub fn for_settings(settings: &Settings, host: Box<dyn PortHost>) -> MotionHandle {
        Self::with_translate(settings, host, Arc::new(str::to_owned))
    }

    fn with_translate(
        settings: &Settings,
        host: Box<dyn PortHost>,
        translate: openrigcue_devices::motion::yaw_vr::Translate,
    ) -> MotionHandle {
        let driver_settings = DriverSettings::default();
        driver_settings.smc3.set(convert::smc3_settings(settings));
        let drivers = DriverUnit::new(settings, &driver_settings, host, translate);
        MotionHandle::new(CueingUnit::new(settings), drivers, driver_settings)
    }

    /// The service's setup: [`MotionHandle::for_settings`] with the cueing start-up for the documents
    /// folder ([`CueingUnit::import`]). When that fails, the error is logged and motion stays
    /// unavailable: no stream or test thread, no motion driver connect.
    pub fn import(
        settings: &Settings,
        documents: &std::path::Path,
        host: Box<dyn PortHost>,
        translate: openrigcue_devices::motion::yaw_vr::Translate,
    ) -> MotionHandle {
        let mut handle = MotionHandle::with_translate(settings, host, translate);
        handle.yaw_imported = false;
        match CueingUnit::import_stages(settings, documents, &mut handle.yaw_imported) {
            Ok(cueing) => {
                handle.test_motion_config = Arc::new(cueing.config.clone());
                handle.test_clips = *cueing.cueing.clip_factors();
                handle.cueing = Arc::new(Mutex::new(cueing));
            }
            Err(error) => {
                tracing::error!("importing the motion module failed: {error}");
                handle.available = false;
            }
        }
        handle
    }

    /// Driver shared state the UI reads (Yaw VR devices, Thanos controller, SimTech actuators).
    pub fn driver_settings(&self) -> &DriverSettings {
        &self.settings
    }

    /// The driver's current shared status, including writes by its background threads.
    pub fn link_state(&self) -> LinkState {
        self.link.get()
    }

    /// The motion controller ports, for the accessories' port arbitration.
    pub fn ports(&self) -> Vec<String> {
        lock(&self.drivers).ports()
    }

    /// Marks the platform not connected and forgets its ports, from the UI (the axis assignment confirmation).
    pub fn mark_disconnected(&self, state: &ServiceState) {
        self.link.drop_link();
        state.motion.write().link = self.link.get();
    }

    /// Runs `step` with the current frame state of the service, after the drivers' settings were refreshed.
    fn with_frame<R>(&self, state: &ServiceState, step: impl FnOnce(&FrameState<'_>) -> R) -> R {
        let motion_error = state.motion.read().error;
        let telemetry = state.telemetry.snapshot();
        let session = state.session.snapshot();
        let controls = state.controls.snapshot();
        let (settings, revision) = {
            let config = state.config.read();
            (config.settings().clone(), config.revision())
        };
        let profile = state.profile.snapshot();
        let frame = FrameState {
            settings: &settings,
            revision,
            tune: &profile.tune,
            profile: &profile,
            generation: profile.generation,
            controls: &controls,
            game: session.game_key(),
            listener: session.listener_key(),
            previous_game: session.previous_game.as_deref().unwrap_or(""),
            telemetry: &telemetry,
            motion_error,
        };
        let manufacturer = motion_model(&frame.settings.motion.model, false).map_or("", |m| m.manufacturer);
        self.settings.refresh(
            frame.settings,
            manufacturer,
            frame.tune,
            &frame.driver_runtime(),
            &frame.profile.native_thanos_tune(),
        );
        step(&frame)
    }

    fn publish(&self, state: &ServiceState, drivers: &DriverUnit, model: &str, delivered: Option<(Positions, f64)>) {
        let mut view = state.motion.write();
        drivers.publish(model, &self.settings, &mut view);
        if let Some((positions, heave)) = delivered {
            view.stream = Some(positions);
            view.heave_cue = heave;
        }
    }

    fn publish_native(
        &self,
        state: &ServiceState,
        drivers: &DriverUnit,
        model: &str,
        positions: &LegacyValue,
        heave: f64,
        native_heave: &LegacyValue,
    ) {
        let mut view = state.motion.write();
        drivers.publish(model, &self.settings, &mut view);
        view.native_stream = Some(positions.clone());
        view.stream = (|| {
            let mut values = [0; 12];
            for (i, value) in values.iter_mut().enumerate() {
                *value = positions.get_index(i).ok()?.integer()?.try_into().ok()?;
            }
            Some(values)
        })();
        view.heave_cue = heave;
        view.native_heave_cue = Some(native_heave.clone());
    }

    /// One stream frame of the stream loop on the telemetry as it stands (already scanned for NaN):
    /// the frame, delivered when the controller is connected and the motion switch is on,
    /// then the driver's debug hook while the
    /// Telemetry page's capture switch is on.
    ///
    /// `motion_stream` and `mc_heave` are published before the driver call, and hold the frame as
    /// the driver left it. A driver or debug hook error is returned.
    pub fn stream_frame(&self, state: &ServiceState, now: Instant) -> Result<(), FrameError> {
        let telemetry = openrigcue_cueing::capture_motion_arguments(|key| {
            let t = state.telemetry.read();
            t.native_value(key).cloned().or_else(|| t.get_assigned(key).map(LegacyValue::Float))
        })?;
        let (positions, model, heave, native_heave) = self.with_frame(state, |frame| {
            let frame = FrameState { telemetry: &telemetry, ..*frame };
            let positions = lock(&self.cueing).stream_positions_native(&frame, now)?;
            Ok::<_, CueError>((
                positions,
                frame.settings.motion.model.clone(),
                frame.telemetry.vertical_acceleration,
                frame
                    .telemetry
                    .native_value("vertical_acceleration")
                    .cloned()
                    .unwrap_or(LegacyValue::Float(frame.telemetry.vertical_acceleration)),
            ))
        })?;
        if let Some(positions) = positions {
            let mut positions = LegacyValue::Object(openrigcue_model::native_object::NativeObject::new(
                LegacyValue::List(positions.into_iter().collect()),
            ));
            // The motion status as the drivers and their threads keep it, and
            // the motion switch, read once the frame is computed.
            let output_active = self.link.is_connected() && state.controls.read().switches.motion;
            // The driver lock is taken only to deliver, so frames keep being computed while a connect runs.
            let mut drivers = lock(&self.drivers);
            if output_active {
                self.publish_native(state, &drivers, &model, &positions, heave, &native_heave);
                let actual_model =
                    current_driver_model(state).map_err(DriverFailure::at(1044)).map_err(FrameError::Driver)?;
                let sent = drivers.send_stream_native(&actual_model, &mut positions);
                self.publish_native(state, &drivers, &model, &positions, heave, &native_heave);
                sent.map_err(DriverFailure::at(1044)).map_err(FrameError::Driver)?;
                // The last delivered frame is the list as the driver left it, once the call returned.
                let delivered = std::array::from_fn(|i| positions.get_index(i).expect("source frame has 12 slots"));
                lock(&self.cueing).cueing.record_native_delivered(&delivered);
            }
            // The capture switch, read now.
            if state.controls.read().telemetry.capture {
                let actual_model =
                    current_driver_model(state).map_err(DriverFailure::at(1051)).map_err(FrameError::Driver)?;
                drivers
                    .debug_native(&actual_model, &positions)
                    .map_err(DriverFailure::at(1051))
                    .map_err(FrameError::Driver)?;
            }
        }
        // Reached when nothing failed.
        lock(&self.cueing).cueing.record_listener(listener(state.session.read().listener_key()));
        Ok(())
    }

    /// The computation half of one test pass: the frame and its `mc_heave`.
    pub fn test_positions(&self, state: &ServiceState) -> Result<Option<(Positions, f64)>, CueError> {
        self.test_positions_native(state)?
            .map(|(values, heave)| {
                let mut positions = [0; 12];
                for (slot, value) in values.into_iter().enumerate() {
                    positions[slot] = value
                        .integer()
                        .and_then(|value| value.try_into().ok())
                        .ok_or_else(|| CueError::overflow("Python int too large to convert to C long"))?;
                }
                Ok((positions, heave))
            })
            .transpose()
    }

    pub fn test_positions_native(&self, state: &ServiceState) -> Result<Option<(NativePositions, f64)>, CueError> {
        self.with_frame(state, |frame| {
            let platform = self
                .test_motion_config
                .select(&frame.settings.motion.model)
                .map_err(|error| CueError::new(openrigcue_cueing::Exception::Exception, error.to_string()))?;
            let computation =
                openrigcue_cueing::MotionTestSnapshot::new(platform, self.test_clips, self.test_motion_config.clone());
            let live = LiveMotionInputs::new(state);
            let context = TestContext { settings: &live, tune: &live, game: frame.game };
            computation.test_native_values_frame(&frame.controls.native_motion_test_values(), &context)
        })
    }

    /// The delivery half of one test pass, after its sleep: send while no game listener runs, the
    /// controller is connected and the motion switch is on; then disconnect when the motion switch, read
    /// again, is off.
    ///
    /// Neither call is guarded: a driver error, or the lookup of a model
    /// the model table does not know (a missing-model error), is returned and ends the test thread. `motion_stream`
    /// and `mc_heave` are published before the send, as the frame the driver left.
    pub fn deliver_test(&self, state: &ServiceState, frame: Option<(Positions, f64)>) -> Result<(), DriverFailure> {
        self.deliver_test_native(state, frame.map(|(positions, heave)| (positions.map(LegacyValue::Int), heave)))
    }

    pub fn deliver_test_native(
        &self,
        state: &ServiceState,
        frame: Option<(NativePositions, f64)>,
    ) -> Result<(), DriverFailure> {
        let listener_running = state.session.read().listener_key().to_owned();
        let connected = self.link.is_connected();
        let switch_on = state.controls.read().switches.motion;
        let send = test_action(listener(&listener_running), connected, switch_on).send;
        let mut drivers = lock(&self.drivers);
        if send {
            if let Some((positions, heave)) = frame {
                let model = state.config.read().settings().motion.model.clone();
                let mut native = LegacyValue::Object(openrigcue_model::native_object::NativeObject::new(
                    LegacyValue::List(positions.into_iter().collect()),
                ));
                self.publish_native(state, &drivers, &model, &native, heave, &LegacyValue::Float(heave));
                let actual_model = current_driver_model(state).map_err(DriverFailure::at(1147))?;
                let sent = drivers.send_test_native(&actual_model, &mut native);
                self.publish_native(state, &drivers, &model, &native, heave, &LegacyValue::Float(heave));
                sent.map_err(DriverFailure::at(1147))?;
            }
        }
        if !state.controls.read().switches.motion {
            let model = state.config.read().settings().motion.model.clone();
            let result = drivers.switch_off(&model);
            self.publish(state, &drivers, &model, None);
            result.map_err(DriverFailure::at(1149))?;
        }
        Ok(())
    }

    fn connect_settings(&self, state: &ServiceState) -> (Settings, bool) {
        self.with_frame(state, |frame| (frame.settings.clone(), frame.controls.switches.motion))
    }

    /// Both motion steps of one connection scan pass back to back (the connect and the port
    /// check); a port-check error is only logged. See [`connect_step`](Self::connect_step) and
    /// [`check_ports`](Self::check_ports) for the steps the scan loop runs separately.
    pub fn connect_pass(&self, state: &ServiceState, claimed: ClaimedPorts) {
        if !self.available {
            return;
        }
        let (settings, switch_on) = self.connect_settings(state);
        let mut drivers = lock(&self.drivers);
        drivers.connect_pass(&settings, switch_on, claimed);
        self.publish(state, &drivers, &settings.motion.model, None);
        drop(drivers);
        self.apply_driver_config_writes(state);
    }

    /// Step 2 of the connection scan loop: the motion connect when not connected, the
    /// motion switch is on and auto-search is enabled.
    pub fn connect_step(&self, state: &ServiceState, claimed: ClaimedPorts) {
        if !self.available {
            return;
        }
        let (settings, switch_on) = self.connect_settings(state);
        let mut drivers = lock(&self.drivers);
        drivers.connect_step(&settings, switch_on, claimed);
        self.publish(state, &drivers, &settings.motion.model, None);
        drop(drivers);
        self.apply_driver_config_writes(state);
    }

    /// Applies the configuration write a driver's `connect` made. The Thanos driver stores the controller's
    /// stroke in its manufacturer's `vertical_actuators_stroke`; the value is
    /// written as the driver produced it — a number, or repeated text for a controller field that is not one —
    /// so what later reads it (the Motion page's spike-filter millimetres) meets the same value.
    fn apply_driver_config_writes(&self, state: &ServiceState) {
        let mut pending = None;
        self.settings.thanos_shared.update(|shared| pending = shared.vertical_stroke.take());
        let Some((manufacturer, value)) = pending else {
            return;
        };
        let mut store = state.config.write();
        let settings = store.native_settings_tree();
        let Ok(section) = settings.item_owned(&manufacturer) else {
            return;
        };
        let mut section = section;
        if section.assign_item("vertical_actuators_stroke", value).is_err() {
            return;
        }
        store.update(|configuration| {
            configuration.settings.edit_native(|raw| {
                raw.insert(manufacturer.as_str(), section.resolved());
            })
        });
    }

    /// The motion port check of the connection scan loop (after the accessory devices). An
    /// error is the missing-model error for a model the model table does not know: it ends the
    /// connection scan thread.
    pub fn check_ports(&self, state: &ServiceState) -> Result<(), MotionError> {
        if !self.available {
            return Ok(());
        }
        let (settings, switch_on) = self.connect_settings(state);
        let mut drivers = lock(&self.drivers);
        let result = drivers.check_ports(&settings, switch_on);
        self.publish(state, &drivers, &settings.motion.model, None);
        result
    }
}

/// One frame of a call trace (a frame carries no source text).
fn frame_line(file: &str, function: &str, line: u32) -> String {
    let module = file.trim_end_matches(".py").replace('/', ".");
    format!("  File \"{file}\", line {line}, in {module}.{function}\n")
}

const CONTROLLERS_FILE: &str = "backend/controllers/controllers.py";
const MOTION_HELPERS_FILE: &str = "backend/controllers/motion_helpers.py";

/// A driver call that failed, and the trace line label of that call.
#[derive(Debug)]
pub struct DriverFailure {
    pub error: MotionError,
    /// The driver call: the send or debug call of the stream path, or the send or disconnect call
    /// of the test path.
    pub line: u32,
}

impl DriverFailure {
    fn at(line: u32) -> impl FnOnce(MotionError) -> DriverFailure {
        move |error| DriverFailure { error, line }
    }

    /// `<error class>: <message>` where the error's class name is known (see
    /// [`MotionError::exception_line`]); else this error's own text.
    fn exception_line(&self) -> String {
        self.error.exception_line().unwrap_or_else(|| self.error.to_string())
    }

    /// The error's message text.
    fn python_str(&self) -> String {
        match self.error.root() {
            MotionError::UnknownModel(model) => py_repr(model),
            MotionError::NoDriver(key) => py_repr(key),
            // A typed error's message, `list index out of range`, the serial text for a port error.
            MotionError::Native(_) | MotionError::TooFewMotors { .. } | MotionError::Link(_) => self.error.python_str(),
            other => other.to_string(),
        }
    }

    /// The call trace from the path the call is in (stream or test): its frame
    /// at the line of the driver call, the frames the driver recorded for the error (none where a driver
    /// does not record them), and the error line.
    fn traceback_from(&self, function: &str) -> String {
        let driver: String = self.error.frames().iter().map(|frame| frame.text()).collect();
        format!("{}{driver}{}\n", frame_line(MOTION_HELPERS_FILE, function, self.line), self.exception_line())
    }

    /// What is printed in front of that trace when the driver failed while it handled
    /// another error: the handled error's trace and the chaining sentence (see
    /// [`MotionError::handled_traceback`]). Empty otherwise, and where the handled error is not known.
    fn handled_traceback(&self) -> String {
        self.error.handled_traceback().unwrap_or_default()
    }
}

/// Why one stream frame failed; the stream loop logs it and goes on.
#[derive(Debug)]
pub enum FrameError {
    /// A failure of the frame computation, with its error kind and frames.
    Cue(CueError),
    /// A failure of the driver's send or debug call.
    Driver(DriverFailure),
}

impl From<CueError> for FrameError {
    fn from(error: CueError) -> FrameError {
        FrameError::Cue(error)
    }
}

impl FrameError {
    /// The line the stream loop logs: the message and the formatted call trace.
    pub fn refresh_motionbox_log(&self) -> String {
        match self {
            FrameError::Cue(error) => error.refresh_motionbox_log(),
            FrameError::Driver(failure) => format!(
                "error sending data to motionbox: {}, traceback: {}Traceback (most recent call last):\n{}{}",
                failure.python_str(),
                failure.handled_traceback(),
                frame_line(CONTROLLERS_FILE, "refresh_motionbox", 418),
                failure.traceback_from("send_stream")
            ),
        }
    }
}

/// A text in quotes, with escapes.
fn py_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{}\"", text.replace('\\', "\\\\"))
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// The report written when a thread ends with an error: `Exception in thread
/// <name>:` and the call trace (`frames`, outermost first, then the error line).
pub(crate) fn thread_died(name: &str, frames_and_exception: &str) {
    use std::io::Write;
    let _ = std::io::stderr().lock().write_all(thread_death_text(name, "", frames_and_exception).as_bytes());
}

/// The thread-death report's text: the thread line, the trace of an error that was being handled when
/// this one occurred (`handled`, with its chaining sentence; empty when there was none) and the trace.
fn thread_death_text(name: &str, handled: &str, frames_and_exception: &str) -> String {
    format!("Exception in thread {name}:\n{handled}Traceback (most recent call last):\n{frames_and_exception}")
}

/// [`thread_died`] for a driver call that failed.
fn driver_thread_died(name: &str, failure: &DriverFailure, function: &str) {
    use std::io::Write;
    let text = thread_death_text(name, &failure.handled_traceback(), &failure.traceback_from(function));
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// The call trace text of a computation error, after its header line.
fn cue_frames_and_exception(error: &CueError) -> String {
    let traceback = error.traceback();
    traceback.strip_prefix("Traceback (most recent call last):\n").unwrap_or(&traceback).to_string()
}

/// The running motion loops. They end
/// when the service stops ([`MotionThreads::stop`]).
pub struct MotionThreads {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
    /// The Yaw VR discovery and feedback threads, which run for the whole process (without a stop).
    yaw_handles: Vec<JoinHandle<()>>,
    /// The `YawVRGEFile` block, removed at [`MotionThreads::stop`].
    yaw_export: Option<Arc<openrigcue_devices::motion::yaw_vr::export::GameEngineExport>>,
    smoothing: Option<MotionSmoothing>,
}

struct MotionSmoothing(MotionHandle);

impl Drop for MotionSmoothing {
    fn drop(&mut self) {
        let mut cueing = lock(&self.0.cueing);
        cueing.cueing.stop_smoothing_workers();
        cueing.live = None;
    }
}

impl MotionThreads {
    /// Starts the threads in a fixed order: the Yaw VR driver's
    /// feedback and discovery threads (see [`yaw_threads`]), the test loop,
    /// then the stream loop. With `export_dir` (the bridge's mirror
    /// directory) the `YawVRGEFile` block is written there.
    pub fn start(
        state: ServiceState,
        motion: MotionHandle,
        export_dir: Option<&std::path::Path>,
    ) -> std::io::Result<MotionThreads> {
        Self::start_with(state, motion, export_dir, yaw_threads::SystemYawNet::with_export)
    }

    /// [`start`](Self::start) with the Yaw VR loops `yaw_net` builds over the export block.
    pub fn start_with<N: yaw_threads::YawNet>(
        state: ServiceState,
        motion: MotionHandle,
        export_dir: Option<&std::path::Path>,
        yaw_net: impl FnOnce(Option<Arc<openrigcue_devices::motion::yaw_vr::export::GameEngineExport>>) -> N,
    ) -> std::io::Result<MotionThreads> {
        let stop = Arc::new(AtomicBool::new(false));
        if !motion.yaw_imported {
            return Ok(MotionThreads {
                stop,
                handles: Vec::new(),
                yaw_handles: Vec::new(),
                yaw_export: None,
                smoothing: None,
            });
        }
        let smoothing = if motion.available {
            let live = Arc::new(LiveMotionInputs::new(&state));
            let mut cueing = lock(&motion.cueing);
            cueing.cueing.start_smoothing_workers(live.clone())?;
            cueing.live = Some(live);
            Some(MotionSmoothing(motion.clone()))
        } else {
            None
        };
        let yaw_export = yaw_threads::open_game_engine_export(export_dir);
        // The Yaw VR driver reads its configuration when it starts.
        motion.with_frame(&state, |_| ());
        let selected = {
            let state = state.clone();
            move || yaw_threads::yaw_vr_selected(&state.config.read().settings().motion.model)
        };
        let yaw_handles = yaw_threads::start(&mut yaw_net(yaw_export.clone()), motion.driver_settings(), selected)?;
        let mut handles = Vec::new();
        if !motion.available {
            return Ok(MotionThreads { stop, handles, yaw_handles, yaw_export, smoothing });
        }
        {
            let (state, motion, stop) = (state.clone(), motion.clone(), Arc::clone(&stop));
            handles.push(std::thread::Builder::new().name("motion_send_test".into()).spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if !test_pass(&state, &motion, &stop) {
                        return;
                    }
                }
            })?);
        }
        {
            let (state, motion, stop) = (state, motion, Arc::clone(&stop));
            handles.push(std::thread::Builder::new().name("refresh_motionbox".into()).spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let Some(pause) = stream_pass(&state, &motion) else { return };
                    std::thread::sleep(pause);
                }
            })?);
        }
        Ok(MotionThreads { stop, handles, yaw_handles, yaw_export, smoothing })
    }

    /// Ends the loops with the service; the `YawVRGEFile` block goes away with them.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for handle in self.handles {
            let _ = handle.join();
        }
        drop(self.smoothing);
        drop(self.yaw_handles);
        if let Some(export) = self.yaw_export {
            if let Err(error) = export.remove() {
                tracing::warn!(%error, "cannot remove the YawVRGEFile export");
            }
        }
    }
}

/// One stream loop iteration: the initial telemetry readiness probe, then the NaN scan
/// of the shared telemetry (a NaN field becomes 0
/// and is logged), the stream frame (an error is logged), then the pause for the refresh rate
/// read now. `None` when the refresh rate cannot be slept on: the thread ends there.
pub fn stream_pass(state: &ServiceState, motion: &MotionHandle) -> Option<Duration> {
    // Probe the telemetry's `spotter_right` key; on a missing
    // key sleep 0.5 and retry before scanning NaNs, sending or reading the rate.
    if state.telemetry.read().get_assigned("spotter_right").is_none() {
        return Some(Duration::from_millis(500));
    }
    if let Err(error) = clear_live_telemetry_nan(state) {
        tracing::error!("error while preraring data to motionbox: {error}, traceback: {}", error.traceback());
    }
    if let Err(error) = motion.stream_frame(state, Instant::now()) {
        tracing::error!("{}", error.refresh_motionbox_log());
    }
    let live = LiveMotionInputs::new(state);
    let config = live.config();
    match loop_period_from_config(config.as_ref(), HostOs::Windows) {
        Ok(pause) => Some(pause),
        Err(error) => {
            thread_died("refresh_motionbox", &cue_frames_and_exception(&error));
            None
        }
    }
}

/// The dictionary iterator and each assignment release the shared telemetry lock.
/// Producers can publish values between the scan's steps; no whole-scan write lock is held.
fn clear_live_telemetry_nan(state: &ServiceState) -> Result<(), CueError> {
    let at = |error: CueError, line| {
        error.at(openrigcue_cueing::Frame {
            file: CONTROLLERS_FILE,
            prefix: "backend.controllers.controllers.",
            function: "refresh_motionbox",
            line,
        })
    };
    let keys = state.telemetry.read().channel_names().to_vec();
    for key in &keys {
        let value = {
            let t = state.telemetry.read();
            if t.channel_names().len() != keys.len() {
                return Err(at(
                    CueError::new(
                        openrigcue_cueing::Exception::Named("RuntimeError"),
                        "dictionary changed size during iteration",
                    ),
                    405,
                ));
            }
            t.native_value(key).cloned().or_else(|| t.get_assigned(key).map(LegacyValue::Float)).ok_or_else(|| {
                at(
                    CueError::new(
                        openrigcue_cueing::Exception::Named("RuntimeError"),
                        "dictionary keys changed during iteration",
                    ),
                    405,
                )
            })?
        };
        let number = value.py_as_double().map_err(|error| {
            let (class, message) = error.split_once(": ").unwrap_or(("Exception", &error));
            at(
                CueError::new(
                    match class {
                        "TypeError" => openrigcue_cueing::Exception::TypeError,
                        "OverflowError" => openrigcue_cueing::Exception::OverflowError,
                        _ => openrigcue_cueing::Exception::Exception,
                    },
                    message,
                ),
                406,
            )
        })?;
        if number.is_nan() {
            state.telemetry.write().set_native(key, LegacyValue::Int(0));
            tracing::error!("found a nan in the telemetry, field: {key}");
        }
    }
    if state.telemetry.read().channel_names().len() != keys.len() {
        return Err(at(
            CueError::new(
                openrigcue_cueing::Exception::Named("RuntimeError"),
                "dictionary changed size during iteration",
            ),
            405,
        ));
    }
    Ok(())
}

/// One test loop pass; `false` when the thread ends (a failing frame, an unusable refresh rate or a failing
/// driver call; or the service stopping during the pause).
///
/// The model is checked first, the frame computed, then `motion_test_mode` and `refresh_rate` read
/// for the pause before delivery.
pub fn test_pass(state: &ServiceState, motion: &MotionHandle, stop: &AtomicBool) -> bool {
    let model = LiveMotionInputs::new(state).read_value("MOTIONBOX", "model");
    let model = match model {
        Ok(model) => model,
        Err(error) => {
            thread_died(
                "motion_send_test",
                &cue_frames_and_exception(&error.at(openrigcue_cueing::Frame {
                    file: "backend/controllers/motion_helpers.py",
                    prefix: "backend.controllers.motion_helpers.",
                    function: "send_test",
                    line: 1083,
                })),
            );
            return false;
        }
    };
    if model.equals_str("None") {
        std::thread::sleep(IDLE_TEST_PERIOD);
        return true;
    }
    let frame = match motion.test_positions_native(state) {
        Ok(frame) => frame,
        Err(error) => {
            thread_died("motion_send_test", &cue_frames_and_exception(&error));
            return false;
        }
    };
    let full_rate = state.controls.read().tests.motion_test;
    let live = LiveMotionInputs::new(state);
    let config = live.config();
    let pause = match test_period_from_config(full_rate, config.as_ref(), HostOs::Windows) {
        Ok(pause) => pause,
        Err(error) => {
            thread_died("motion_send_test", &cue_frames_and_exception(&error));
            return false;
        }
    };
    std::thread::sleep(pause);
    if stop.load(Ordering::SeqCst) {
        return false;
    }
    if let Err(failure) = motion.deliver_test_native(state, frame) {
        driver_thread_died("motion_send_test", &failure, "send_test");
        return false;
    }
    true
}

/// A motion host for tests: synthetic port listings, failed serial opens and no network.
#[cfg(test)]
pub(crate) mod testing {
    use std::net::SocketAddr;
    use std::time::Duration;

    use openrigcue_devices::discovery::{ClaimedPorts, PortInfo};
    use openrigcue_devices::motion::clock::Clock;
    use openrigcue_devices::motion::MotionHost;
    use openrigcue_devices::serial::{Link, LinkError, OpenOptions};

    use super::PortHost;

    /// A host with optional synthetic ports and no network: serial opens fail. Datagrams are recorded only.
    #[derive(Default)]
    pub(crate) struct OfflineHost {
        clock: StoppedClock,
        pub(crate) listed_ports: Vec<PortInfo>,
        pub(crate) rules: Option<(ClaimedPorts, String)>,
        pub(crate) datagrams: std::sync::Arc<std::sync::Mutex<Vec<SocketAddr>>>,
    }

    #[derive(Default)]
    struct StoppedClock(Duration);

    impl Clock for StoppedClock {
        fn now(&self) -> Duration {
            self.0
        }
        fn sleep(&mut self, d: Duration) {
            self.0 += d;
        }
    }

    impl MotionHost for OfflineHost {
        fn clock(&mut self) -> &mut dyn Clock {
            &mut self.clock
        }
        fn serial_ports(&mut self) -> Vec<PortInfo> {
            self.listed_ports.clone()
        }
        fn open_serial(&mut self, path: &str, _options: &OpenOptions) -> Result<Box<dyn Link>, LinkError> {
            Err(LinkError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, path.to_owned())))
        }
        fn claimed_ports(&self) -> ClaimedPorts {
            self.rules.as_ref().map(|r| r.0.clone()).unwrap_or_default()
        }
        fn allowed_com_ports(&self) -> String {
            self.rules.as_ref().map(|r| r.1.clone()).unwrap_or_default()
        }
        fn send_datagram(&mut self, target: SocketAddr, _payload: &[u8]) -> std::io::Result<()> {
            self.datagrams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(target);
            Err(std::io::Error::other("offline"))
        }
    }

    impl PortHost for OfflineHost {
        fn set_port_rules(&mut self, claimed: ClaimedPorts, allowed_com_ports: String) {
            self.rules = Some((claimed, allowed_com_ports));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::OfflineHost;
    use super::*;
    use crate::state::OriginalPlatform;
    use crate::store::ConfigStore;
    use openrigcue_config::settings::Configuration;
    use openrigcue_devices::motion::{DriverKind, LinkStatus, MotionContext, MotionDriver, MotionError};

    type Frames = Arc<Mutex<Vec<(&'static str, Vec<i64>)>>>;

    /// A controller that connects at once and records every frame.
    struct RecordingDriver(Frames);

    impl MotionDriver for RecordingDriver {
        fn connect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
            ctx.link.status = LinkStatus::Connected;
            ctx.link.ports.insert(0, "/dev/fake0".into());
            Ok(())
        }
        fn disconnect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
            ctx.link.status = LinkStatus::NotConnected;
            self.0.lock().unwrap().push(("disconnect", Vec::new()));
            Ok(())
        }
        fn send_stream(&mut self, motors: &[i64], _ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
            self.0.lock().unwrap().push(("stream", motors.to_vec()));
            Ok(())
        }
        fn send_test(&mut self, motors: &[i64], _ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
            self.0.lock().unwrap().push(("test", motors.to_vec()));
            Ok(())
        }
        fn describe(&self) -> String {
            "recording".into()
        }
    }

    fn state(model: &str) -> ServiceState {
        let mut config = Configuration::first_run();
        config.settings.motion.model = model.into();
        ServiceState::new(ConfigStore::in_memory(config), OriginalPlatform::Windows)
    }

    fn offline(state: &ServiceState) -> MotionHandle {
        MotionHandle::for_settings(state.config.read().settings(), Box::new(OfflineHost::default()))
    }

    /// A handle whose SMC3 driver is the recording one, already connected.
    fn connected(state: &ServiceState) -> (MotionHandle, Frames) {
        let frames: Frames = Arc::default();
        let settings = state.config.read().settings().clone();
        let mut registry = MotionRegistry::new(drivers::driver_environment(&settings));
        let sink = Arc::clone(&frames);
        registry.register(DriverKind::Smc3, Box::new(move || Box::new(RecordingDriver(Arc::clone(&sink)))));
        let mut host = OfflineHost::default();
        registry.connect(&settings.motion.model, &mut host).unwrap();
        let handle = MotionHandle::new(
            CueingUnit::new(&settings),
            DriverUnit::with_registry(registry, Box::new(host)),
            DriverSettings::default(),
        );
        handle.publish(state, &lock(&handle.drivers), &settings.motion.model, None);
        (handle, frames)
    }

    fn race(state: &ServiceState) {
        *state.telemetry.write() = Telemetry::off();
        let mut session = state.session.write();
        session.listener = Some("dirt".into());
        session.game = Some("dirt4".into());
    }

    /// Test loop: connected, switch on, no game listener: the frame goes to the driver's send_test and
    /// becomes motion_stream; mc_heave is the heave slider / 10.
    #[test]
    fn send_test_delivers_in_standby() {
        let state = state("P3");
        state.controls.write().tests.motion_sliders.heave = 30.0;
        let (motion, frames) = connected(&state);
        let positions = motion.test_positions(&state).unwrap();
        motion.deliver_test(&state, positions).unwrap();
        let recorded = frames.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "test");
        assert_eq!(state.motion.read().stream.map(|p| p.to_vec()), Some(recorded[0].1.clone()));
        assert_eq!(state.motion.read().heave_cue, 3.0);
        race(&state);
        motion.deliver_test(&state, positions).unwrap();
        assert_eq!(frames.lock().unwrap().len(), 1, "no test frame while a game listener runs");
    }

    /// Stream frame: no frame without a game listener; with one, the frame reaches the driver
    /// when connected with the motion switch on, and mc_heave is the vertical acceleration.
    #[test]
    fn send_stream_delivery_rules() {
        let state = state("P3");
        let (motion, frames) = connected(&state);
        *state.telemetry.write() = Telemetry::off();
        motion.stream_frame(&state, Instant::now()).unwrap();
        assert!(frames.lock().unwrap().is_empty());
        race(&state);
        state.telemetry.write().vertical_acceleration = 0.4;
        motion.stream_frame(&state, Instant::now()).unwrap();
        assert_eq!(frames.lock().unwrap().len(), 1);
        assert_eq!(frames.lock().unwrap()[0].0, "stream");
        assert_eq!(state.motion.read().heave_cue, 0.4);
        state.controls.write().switches.motion = false;
        motion.stream_frame(&state, Instant::now()).unwrap();
        assert_eq!(frames.lock().unwrap().len(), 1, "motion switch off: nothing sent");
    }

    /// Connection scan: the accessory ports and allowed_com_ports reach the host before the motion connect;
    /// with no controller present nothing connects.
    #[test]
    fn connect_pass_sets_port_rules() {
        let state = state("P3");
        state.config.write().update(|c| c.settings.app.allowed_serial_ports = vec!["/dev/ttyUSB7".into()]);
        let motion = offline(&state);
        let claimed = ClaimedPorts { belt: Some("/dev/ttyACM0".into()), ..ClaimedPorts::default() };
        motion.connect_pass(&state, claimed.clone());
        let drivers = lock(&motion.drivers);
        assert_eq!(drivers.host.claimed_ports(), claimed);
        assert_eq!(drivers.host.allowed_com_ports(), "/dev/ttyUSB7");
        assert!(!state.motion.read().link.is_connected());
    }
}
