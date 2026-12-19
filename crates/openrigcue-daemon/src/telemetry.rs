//! The telemetry threads: the main loop, the window/process snapshot
//! and the LED/tachometer test pattern (the emulator).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use openrigcue_config::catalog::{Catalog, GameKind};
use openrigcue_config::detect::{
    running_games, Snapshotter, SystemSnapshot, WindowRule, WindowTitles, SNAPSHOT_PERIOD,
};
use openrigcue_config::settings::{MeasurementUnit, Settings};
use openrigcue_config::tunes::{AxisSource, FactoryTunes, Tune};
use openrigcue_model::native_value::LegacyValue;
use openrigcue_sources::derive::{
    AttitudeSource, DamsMode, DamsSettings, DispatchEvent, DispatchPublication, DispatchSettings, Dispatcher,
    GameDirectory, IntellituneReference, ListenerActivity, ProfileSettings, RefreshRates, RuntimeInputs, ScanHit,
    SpeedUnit, TestPattern, TickInput, TEST_PATTERN_PERIOD,
};

use crate::listeners::{SourceContext, SourceOutputs};
use crate::runtime::{Controls, OutputMode, SessionView, Shared};
use crate::state::{ServiceEvent, ServiceState};

/// The dispatcher, shared by the main loop and the API (Telemetry page).
/// The emulator writes the published telemetry independently.
#[derive(Clone)]
pub struct TelemetryHandle {
    dispatcher: Arc<Mutex<Dispatcher>>,
    activity: ListenerActivity,
    export_rows: Shared<Vec<openrigcue_sources::derive::ExportRow>>,
    history: openrigcue_sources::derive::TelemetryHistory,
    extremes: openrigcue_sources::derive::MinMaxHandle,
    intellitune: openrigcue_sources::derive::IntellituneHandle,
    show_all_channels: Shared<bool>,
    publication: Shared<Option<Arc<LivePublication>>>,
}

impl TelemetryHandle {
    pub fn for_settings(dispatcher: Dispatcher, settings: &Settings) -> TelemetryHandle {
        Self::new(dispatcher.with_initial_display_all(settings.app.show_all_telemetry_channels))
    }

    pub fn new(dispatcher: Dispatcher) -> TelemetryHandle {
        TelemetryHandle {
            export_rows: Shared::new(dispatcher.export_rows().to_vec()),
            history: dispatcher.history_handle(),
            extremes: dispatcher.extremes_handle(),
            intellitune: dispatcher.intellitune_handle(),
            show_all_channels: Shared::new(dispatcher.shows_all_channels()),
            publication: Shared::new(None),
            activity: dispatcher.listener_activity(),
            dispatcher: Arc::new(Mutex::new(dispatcher)),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Dispatcher> {
        self.dispatcher.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last completed export table remains readable during the next status/receive/getter pass.
    pub fn export_rows_snapshot(&self) -> Vec<openrigcue_sources::derive::ExportRow> {
        self.export_rows.snapshot()
    }

    pub fn history_snapshot(&self) -> std::collections::VecDeque<LegacyValue> {
        self.history.snapshot()
    }

    pub fn clear_history(&self) {
        self.history.clear();
    }

    pub fn extremes_snapshot(&self) -> openrigcue_sources::derive::MinMaxTable {
        self.extremes.snapshot()
    }

    pub fn reset_extremes(&self) {
        self.extremes.clear();
    }

    pub fn shows_all_channels(&self) -> bool {
        *self.show_all_channels.read()
    }

    pub fn intellitune_snapshot(&self) -> openrigcue_sources::derive::IntellituneSamples {
        self.intellitune.snapshot()
    }

    pub fn take_intellitune(&self) -> openrigcue_sources::derive::IntellituneSamples {
        self.intellitune.take()
    }

    /// UI/import assignments use the same shared target as the dispatcher, without waiting for it.
    pub fn publish_vehicle_value(&self, state: &ServiceState, value: LegacyValue, text: Option<String>) {
        if let Some(publication) = self.publication.snapshot() {
            publication.vehicle(&value, text.as_deref());
        } else {
            state.session.write().set_vehicle_value(value, text.clone());
            state.telemetry.write().vehicle = text.unwrap_or_default();
        }
        let current = state.session.read().vehicle_value();
        let mut dispatcher = match self.dispatcher.try_lock() {
            Ok(dispatcher) => dispatcher,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        dispatcher.synchronize_vehicle_value(current);
    }

    pub fn publish_game_value(&self, state: &ServiceState, game: Option<String>) {
        if let Some(publication) = self.publication.snapshot() {
            publication.game_running(game.as_deref());
        } else {
            state.session.write().game = game.clone();
            state.telemetry.write().game = game.clone().unwrap_or_default();
            openrigcue_sources::udp_racing::parameters::Parameters::shared()
                .set_game_running(game.as_deref().unwrap_or("none"));
        }
    }
}

struct LivePublication {
    telemetry: Shared<openrigcue_model::Telemetry>,
    ready: Shared<bool>,
    session: Shared<SessionView>,
    export_rows: Shared<Vec<openrigcue_sources::derive::ExportRow>>,
    controls: Shared<Controls>,
    profile: Shared<crate::profile::ActiveProfile>,
    show_all_channels: Shared<bool>,
    config: Shared<crate::store::ConfigStore>,
    context: Shared<SourceContext>,
    system_snapshot: Shared<SystemSnapshot>,
}

impl DispatchPublication for LivePublication {
    fn scan_hits(&self) -> Option<Box<dyn Iterator<Item = Result<ScanHit, String>> + Send>> {
        let config = self.config.clone();
        let snapshot = self.system_snapshot.clone();
        Some(Box::new(Catalog::builtin().games().iter().filter_map(move |game| {
            let raw = config.read().native_settings_tree();
            let enabled = (|| {
                let raw = openrigcue_cueing::PyValue::from(&raw);
                let features = raw.item_owned("CUSTOM_FEATURES")?;
                openrigcue_cueing::str2bool(&features.item_owned("disable_rfpro")?)
            })();
            let disabled = match enabled {
                Ok(disabled) => disabled,
                Err(error) => return Some(Err(format!("{}: {}", error.exception().name(), error.message()))),
            };
            if disabled && game.id == "rfpro" {
                return None;
            }
            let by_window = WindowRule::of(game)
                .is_some_and(|rule| snapshot.read().windows.as_ref().is_some_and(|windows| rule.matches_any(windows)));
            let found = by_window
                || game.process_name.as_ref().is_some_and(|name| snapshot.read().processes.contains_key(name));
            found.then(|| Ok(ScanHit { game_id: game.id.clone(), listener_id: game.listener.clone() }))
        })))
    }

    fn reset_min_max(&self) {
        self.controls.write().telemetry.reset_min_max = true;
    }

    fn assigned(&self, name: &'static str, source: &openrigcue_model::Telemetry) {
        {
            let mut telemetry = self.telemetry.write();
            if let Some(value) = source.native_value(name) {
                telemetry.set_native(name, value.clone());
            } else {
                *telemetry.get_mut(name).expect("dispatcher registry field") =
                    source.get(name).expect("registry field");
                telemetry.assigned(name);
            }
        }
        if name == "spotter_right" {
            *self.ready.write() = true;
        }
    }

    fn snapshot(&self) -> Option<openrigcue_model::Telemetry> {
        Some(self.telemetry.snapshot())
    }

    fn game_running(&self, game: Option<&str>) {
        self.session.write().game = game.map(str::to_owned);
        self.context.write().game_running = game.map(str::to_owned);
        self.telemetry.write().game = game.unwrap_or_default().to_owned();
        openrigcue_sources::udp_racing::parameters::Parameters::shared().set_game_running(game.unwrap_or("none"));
    }

    fn game_snapshot(&self) -> Option<Option<String>> {
        Some(self.session.read().game.clone())
    }

    fn listener_running(&self, listener: Option<&str>) {
        self.session.write().listener = listener.map(str::to_owned);
        self.context.write().listener_running = listener.map(str::to_owned);
        openrigcue_sources::udp_racing::parameters::Parameters::shared()
            .set_listener_running(listener.unwrap_or("none"));
    }

    fn telemetry_received(&self, listener: &str) -> Option<Result<(), String>> {
        Some(
            self.config
                .write()
                .record_notification_marker("notifications", listener)
                .map_err(|error| error.to_string()),
        )
    }

    fn vehicle(&self, value: &LegacyValue, text: Option<&str>) {
        self.session.write().set_vehicle_value(value.clone(), text.map(str::to_owned));
        self.telemetry.write().vehicle = text.unwrap_or_default().to_owned();
    }

    fn location(&self, value: &LegacyValue, text: Option<&str>) {
        self.session.write().set_location_value(value.clone(), text.map(str::to_owned));
        self.telemetry.write().location = text.unwrap_or_default().to_owned();
    }

    fn shift_light(&self, value: bool) {
        self.session.write().shift_light = value;
    }

    fn export_rows(&self, rows: &[openrigcue_sources::derive::ExportRow]) {
        *self.export_rows.write() = rows.to_vec();
    }

    fn show_all_channels(&self, value: bool) {
        *self.show_all_channels.write() = value;
    }

    fn runtime_inputs(&self) -> Option<RuntimeInputs> {
        Some(runtime_inputs(&self.controls.read()))
    }

    fn profile_settings(&self) -> Option<ProfileSettings> {
        let active = self.profile.read();
        let mut profile = profile_settings(&active.tune);
        profile.native = Some(active.native_telemetry_tune());
        Some(profile)
    }

    fn dispatch_settings(&self) -> Option<DispatchSettings> {
        let config = self.config.read();
        Some(dispatch_settings_native(config.settings(), &config.native_settings_tree()))
    }
}

/// Catalog facts the dispatcher asks for.
pub struct CatalogDirectory {
    catalog: &'static Catalog,
    factory: &'static FactoryTunes,
}

impl Default for CatalogDirectory {
    fn default() -> Self {
        CatalogDirectory { catalog: Catalog::builtin(), factory: FactoryTunes::builtin() }
    }
}

impl GameDirectory for CatalogDirectory {
    /// Whether the game's catalog type is `flying`.
    fn is_flying(&self, game_id: &str) -> bool {
        self.catalog.game(game_id).is_some_and(|game| game.kind == GameKind::Flying)
    }

    /// The game's factory `max_telemetry_vars`.
    fn intellitune_reference(&self, game_id: &str) -> Option<IntellituneReference> {
        let ranges = &self.factory.get(game_id)?.max_telemetry_vars;
        Some(IntellituneReference {
            sway: ranges.sway,
            heave: ranges.heave,
            surge_acceleration: ranges.surge_acceleration,
            yaw: ranges.yaw,
            roll: ranges.roll,
            pitch: ranges.pitch,
            traction_loss: ranges.traction_loss,
            native: Some(
                openrigcue_config::import::shipped::ShippedData::get()
                    .master_tunes
                    .get(game_id)
                    .and_then(|value| value.as_dict())
                    .and_then(|value| value.get("max_telemetry_vars"))
                    .cloned()
                    .ok_or_else(|| "'max_telemetry_vars'".to_owned()),
            ),
        })
    }
}

/// The `config.ini` values the main loop reads every tick.
pub fn dispatch_settings(settings: &Settings) -> DispatchSettings {
    dispatch_settings_native(settings, &LegacyValue::Dict(settings.native_snapshot()))
}

fn dispatch_settings_native(settings: &Settings, native: &LegacyValue) -> DispatchSettings {
    let field = |key| native.item_owned("CUSTOM_FEATURES").and_then(|features| features.item_owned(key)).ok();
    let number = |key| field(key).as_ref().and_then(native_float);
    DispatchSettings {
        dams: DamsSettings {
            mode: DamsMode::from_config(field("dams_front_tl_mode").as_ref().and_then(native_integer)),
            factor: number("dams_front_tl_factor"),
            front_lever: number("dams_rear_tl_a").unwrap_or(0.0),
            rear_lever: number("dams_rear_tl_b").unwrap_or(0.0),
            steering_ratio: number("dams_front_steerratio"),
        },
        refresh_rates: RefreshRates {
            shakebox: i64::from(settings.shakers.refresh_rate),
            intellibox: i64::from(settings.wind.refresh_rate),
            motionbox: i64::from(settings.motion.refresh_rate),
        },
        native_refresh_rates: Some(
            ["SHAKEBOX", "INTELLIBOX", "MOTIONBOX"]
                .map(|section| native.item_owned(section).and_then(|section| section.item_owned("refresh_rate")).ok()),
        ),
        native_speed_unit: Some((|| {
            let unit = native.item_owned("APP")?.item_owned("measurement_unit")?;
            Ok(if openrigcue_model::python_compare::native_equal_checked(&unit, &LegacyValue::from("K"))? {
                SpeedUnit::Kmh
            } else {
                SpeedUnit::Mph
            })
        })()),
        speed_unit: match settings.app.speed_unit {
            MeasurementUnit::KilometresPerHour => SpeedUnit::Kmh,
            MeasurementUnit::MilesPerHour => SpeedUnit::Mph,
        },
        show_all_channels: settings.app.show_all_telemetry_channels,
    }
}

fn native_integer(value: &LegacyValue) -> Option<i64> {
    let value = value.py_integer().ok()?;
    Some(i64::try_from(value.clone()).unwrap_or_else(|_| if value < 0.into() { i64::MIN } else { i64::MAX }))
}

fn native_float(value: &LegacyValue) -> Option<f64> {
    value.py_float_native().ok()
}

/// The tune values the main loop reads every tick.
pub fn profile_settings(tune: &Tune) -> ProfileSettings {
    let source = |s: Option<AxisSource>| match s {
        None | Some(AxisSource::Angle) => AttitudeSource::Angle,
        Some(AxisSource::Rate) => AttitudeSource::Rate,
    };
    ProfileSettings {
        default_max_speed_kmh: tune.default_max_speed_kmh,
        gear_shift_percent: tune.gear_shift_perc,
        pitch_source: source(tune.motion_effects.pitch_type),
        roll_source: source(tune.motion_effects.roll_type),
        native: None,
    }
}

/// The runtime values the main loop reads every tick; the canned effects are the hotkeys'
/// (`cannon_firing`, `missile_firing`).
pub fn runtime_inputs(controls: &Controls) -> RuntimeInputs {
    RuntimeInputs {
        cannon_firing: controls.canned.cannon_firing.map(|value| LegacyValue::Int(i64::from(value))),
        missile_firing: controls.canned.missile_firing.map(|value| LegacyValue::Int(i64::from(value))),
        plot_channel: controls.telemetry.plot_channel.clone(),
        intellitune_capture: controls.telemetry.intellitune_capture,
    }
}

/// Catalog games found in a snapshot, as the dispatcher's scan reads them.
pub fn scan_hits(snapshot: &SystemSnapshot, disable_rfpro: bool) -> Vec<ScanHit> {
    running_games(Catalog::builtin().games(), snapshot, disable_rfpro)
        .into_iter()
        .map(|game| ScanHit { game_id: game.id.clone(), listener_id: game.listener.clone() })
        .collect()
}

/// A window-title source chosen at run time.
pub struct Titles(pub Box<dyn WindowTitles + Send>);

impl WindowTitles for Titles {
    fn titles(&mut self) -> Vec<String> {
        self.0.titles()
    }
}

/// The window-title source: X11/XWayland.
pub fn system_titles() -> Titles {
    Titles(Box::new(openrigcue_config::detect::X11WindowTitles::default()))
}

/// What the telemetry threads share besides the service state.
#[derive(Clone)]
pub struct TelemetryParts {
    pub dispatcher: TelemetryHandle,
    pub snapshot: Shared<SystemSnapshot>,
    pub context: Shared<SourceContext>,
    pub outputs: Shared<SourceOutputs>,
    /// The selected joystick profile, set by the Joystick page.
    pub joystick_profile: Shared<String>,
}

fn refresh_system_snapshot(
    snapshot: &Shared<SystemSnapshot>,
    take: impl FnOnce(&mut dyn FnMut(&[String])) -> SystemSnapshot,
) {
    let mut publish_windows = |windows: &[String]| {
        snapshot.write().windows = Some(windows.to_vec());
    };
    let scanned = take(&mut publish_windows);
    snapshot.write().processes = scanned.processes;
}

/// One main-loop tick: refresh runtime inputs, publish assignments as the dispatcher runs, then finish
/// bookkeeping and handle its events. Returns the pause before the next tick.
///
/// This is one iteration of the telemetry main loop, together with the reactions of the rest of the
/// application to its events.
pub fn main_loop_tick(state: &ServiceState, parts: &TelemetryParts, games: &dyn GameDirectory) -> std::time::Duration {
    let settings = {
        let config = state.config.read();
        dispatch_settings_native(config.settings(), &config.native_settings_tree())
    };
    let controls = state.controls.snapshot();
    let profile = {
        let active = state.profile.read();
        let mut profile = profile_settings(&active.tune);
        profile.native = Some(active.native_tune());
        profile
    };
    let runtime = runtime_inputs(&controls);
    refresh_context(state, parts, &controls, &profile);
    let mut dispatcher = parts.dispatcher.lock();
    let publication = Arc::new(LivePublication {
        telemetry: state.telemetry.clone(),
        ready: state.telemetry_ready.clone(),
        session: state.session.clone(),
        export_rows: parts.dispatcher.export_rows.clone(),
        controls: state.controls.clone(),
        profile: state.profile.clone(),
        show_all_channels: parts.dispatcher.show_all_channels.clone(),
        config: state.config.clone(),
        context: parts.context.clone(),
        system_snapshot: parts.snapshot.clone(),
    });
    *parts.dispatcher.publication.write() = Some(publication.clone());
    dispatcher.set_publication(publication);
    dispatcher.load_shared_telemetry(state.telemetry.snapshot(), *state.telemetry_ready.read());
    let outcome =
        dispatcher.tick(&TickInput { hits: &[], settings: &settings, profile: &profile, runtime: &runtime, games });
    if dispatcher.has_ended() {
        parts
            .outputs
            .write()
            .dispatcher_ended
            .get_or_insert_with(|| "uncaught telemetry channel processing error".into());
    }
    publish_bookkeeping(state, parts, &dispatcher);
    dispatcher.synchronize_vehicle_value(state.session.read().vehicle_value());
    drop(dispatcher);
    for event in outcome.events {
        handle_event(state, event);
    }
    outcome.sleep
}

/// The runtime values the listeners read during the tick.
fn refresh_context(state: &ServiceState, parts: &TelemetryParts, controls: &Controls, profile: &ProfileSettings) {
    let session = state.session.read().clone();
    let config = state.config.read();
    let settings = config.settings();
    let (pitch_type, roll_type) = (profile.pitch_source(), profile.roll_source());
    let mut context = parts.context.write();
    context.listener_running.clone_from(&session.listener);
    // The `PORT_FORWARDING` section, which UDP forwarding reads on every datagram.
    openrigcue_sources::udp_racing::forward::PortForwarding::shared().set(settings.port_forwarding.clone());
    context.game_running.clone_from(&session.game);
    context.pause_when_not_playing = settings.app.pause_telemetry_when_not_playing;
    context.window_titles.clone_from(&parts.snapshot.read().windows);
    context.dams_front_tl_mode = config
        .native_settings_tree()
        .item_owned("CUSTOM_FEATURES")
        .and_then(|features| features.item_owned("dams_front_tl_mode"))
        .ok()
        .as_ref()
        .and_then(native_integer);
    context.rollback_xplane_lateral_g = settings.features.rollback_xplane_lateral_g;
    context.joystick_enabled = controls.switches.joystick;
    let name = parts.joystick_profile.read().clone();
    let stored = config.config().metadata_table("joystick").get(&name).cloned();
    context.joystick_raw_profile = Some((name, stored));
    context.joystick_options = openrigcue_sources::api::JoystickOptions {
        sway_when_roll: settings.features.sway_when_roll_joystick,
        surge_when_pitch: settings.features.surge_when_pitch_joystick,
        pitch_read_as_angle: pitch_type == AttitudeSource::Angle,
    };
    settings.app.playstation_address.clone_into(&mut context.playstation_ip);
    context.pitch_angle = pitch_type == AttitudeSource::Angle;
    context.roll_angle = roll_type == AttitudeSource::Angle;
}

/// Remaining end-of-tick metadata. Channel and identity assignments already reached shared state.
fn publish_bookkeeping(state: &ServiceState, parts: &TelemetryParts, dispatcher: &Dispatcher) {
    if dispatcher.telemetry_ready() {
        *state.telemetry_ready.write() = true;
    }
    let outputs = parts.outputs.read();
    let mut session = state.session.write();
    let parameters = openrigcue_sources::udp_racing::parameters::Parameters::shared();
    session.previous_game = dispatcher.previous_game_id().map(str::to_owned);
    session.wind_steering_angle = dispatcher.wind_steering_angle();
    session.show_all_channels = dispatcher.shows_all_channels();
    session.fan_override = outputs.fan_override;
    drop(outputs);
    // The game errors, the one set every listener adds to; the UI main loop empties it while no game
    // runs.
    session.game_errors = parameters.game_errors();
}

fn handle_event(state: &ServiceState, event: DispatchEvent) {
    match event {
        DispatchEvent::GameRunning(game) => {
            tracing::info!(game, "game running");
            state.announce(ServiceEvent::GameRunning { game });
        }
        DispatchEvent::TelemetryReceived(listener) => {
            if let Err(error) = state.config.write().record_notification_marker("notifications", &listener) {
                tracing::warn!(%error, "cannot store the telemetry marker");
            }
        }
        DispatchEvent::ConfigRefresh => tracing::debug!("loading config file"),
        DispatchEvent::MinMaxReset => state.announce(ServiceEvent::MinMaxReset),
    }
}

/// The running telemetry threads.
pub struct TelemetryThreads {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl TelemetryThreads {
    /// Starts the main loop, the emulator and the process snapshot threads, in that order.
    pub fn start(
        state: ServiceState,
        parts: TelemetryParts,
        titles: Titles,
        proc_root: std::path::PathBuf,
    ) -> std::io::Result<TelemetryThreads> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        {
            let (state, parts, stop) = (state.clone(), parts.clone(), Arc::clone(&stop));
            handles.push(spawn("MainLoopThread", move || {
                let games = CatalogDirectory::default();
                while !stop.load(Ordering::SeqCst) {
                    let pause = main_loop_tick(&state, &parts, &games);
                    if let Some(error) = parts.outputs.read().dispatcher_ended.clone() {
                        // The error leaves the main loop: the thread ends with it.
                        tracing::error!("Exception in thread MainLoopThread: {error}");
                        return;
                    }
                    std::thread::sleep(pause);
                }
            })?);
        }
        {
            let (state, parts, stop) = (state.clone(), parts.clone(), Arc::clone(&stop));
            handles.push(spawn("emulator", move || {
                let mut pattern = TestPattern::default();
                while !stop.load(Ordering::SeqCst) {
                    test_pattern_tick(&state, &parts, &mut pattern);
                    std::thread::sleep(TEST_PATTERN_PERIOD);
                }
            })?);
        }
        {
            let (state, parts, stop) = (state, parts, Arc::clone(&stop));
            handles.push(spawn("reload_processes", move || {
                let mut snapshotter = Snapshotter::new(titles, proc_root);
                while !stop.load(Ordering::SeqCst) {
                    let forced = state.controls.read().forced_game.clone();
                    refresh_system_snapshot(&parts.snapshot, |publish_windows| {
                        snapshotter.take_with_windows(forced.as_deref(), Catalog::builtin().games(), publish_windows)
                    });
                    std::thread::sleep(SNAPSHOT_PERIOD);
                }
            })?);
        }
        Ok(TelemetryThreads { stop, handles })
    }

    /// Ends every loop after its current pass and waits for it.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for handle in self.handles {
            let _ = handle.join();
        }
    }
}

/// One pass of the emulator thread: the LED/tachometer pattern while their switch is "Always On".
fn test_pattern_tick(state: &ServiceState, parts: &TelemetryParts, pattern: &mut TestPattern) {
    test_pattern_tick_with(state, parts, pattern, |_| {});
}

fn test_pattern_tick_with(
    state: &ServiceState,
    parts: &TelemetryParts,
    pattern: &mut TestPattern,
    mut after_assignment: impl FnMut(&'static str),
) {
    if pattern.apply_live_with(
        || parts.dispatcher.activity.test_pattern_allowed(),
        || state.controls.read().switches.led == OutputMode::AlwaysOn,
        || state.controls.read().switches.tach == OutputMode::AlwaysOn,
        |name, value| {
            state.telemetry.write().set_native(name, value);
            after_assignment(name);
        },
    ) {
        *state.telemetry_ready.write() = true;
    }
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.to_owned()).spawn(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::OriginalPlatform;
    use crate::store::ConfigStore;
    use openrigcue_config::settings::Configuration;
    use openrigcue_model::Telemetry;
    use openrigcue_sources::derive::{Listener, Rate};

    struct Scripted {
        id: &'static str,
        running: bool,
        bad_native: bool,
    }

    impl Listener for Scripted {
        fn id(&self) -> &str {
            self.id
        }
        fn is_running(&mut self) -> bool {
            self.running
        }
        fn receive(&mut self) {}
        fn channel(&self, name: &str) -> Option<f64> {
            match name {
                "speed" => Some(30.0),
                "rpm" => Some(5000.0),
                "max_rpm" => Some(8000.0),
                "gear" => Some(3.0),
                _ => Some(0.0),
            }
        }
        fn native_channel(&self, name: &str) -> Option<openrigcue_model::native_value::LegacyValue> {
            (self.bad_native && name == "pitch").then(|| openrigcue_model::native_value::LegacyValue::Str("bad".into()))
        }
        fn rate(&self, _rate: Rate) -> Option<f64> {
            Some(0.0)
        }
        fn vehicle(&self) -> Option<String> {
            Some("Car".into())
        }
        fn location(&self) -> Option<String> {
            Some("Track".into())
        }
    }

    fn parts(listeners: Vec<Box<dyn Listener>>) -> TelemetryParts {
        TelemetryParts {
            dispatcher: TelemetryHandle::new(Dispatcher::new(listeners)),
            snapshot: Shared::default(),
            context: Shared::default(),
            outputs: Shared::default(),
            joystick_profile: Shared::new("Default".to_owned()),
        }
    }

    fn state() -> ServiceState {
        ServiceState::new(ConfigStore::in_memory(Configuration::first_run()), OriginalPlatform::Windows)
    }

    /// Main loop: a detected game whose listener delivers becomes the running game and listener, its telemetry
    /// is published, and the delivery marker reaches the notifications table.
    #[test]
    fn detected_game_delivers() {
        let state = state();
        assert!(!*state.telemetry_ready.read());
        let parts = parts(vec![Box::new(Scripted { id: "dirt", running: true, bad_native: false })]);
        let snapshot = SystemSnapshot { windows: Some(vec!["DiRT 4".into()]), processes: Default::default() };
        *parts.snapshot.write() = snapshot;
        let games = CatalogDirectory::default();
        main_loop_tick(&state, &parts, &games);
        let session = state.session.snapshot();
        assert_eq!(session.listener.as_deref(), Some("dirt"));
        assert_eq!(session.vehicle.as_deref(), Some("Car"));
        assert!(state.config.read().config().dismissals.notification_keys.contains("dirt"));
        assert_eq!(state.telemetry.read().speed, 30.0);
        assert!(*state.telemetry_ready.read());
    }

    /// Emulator thread: with the tachometer "Always On" and no listener the pattern is published.
    #[test]
    fn tach_pattern_reaches_the_published_telemetry() {
        let state = state();
        let parts = parts(Vec::new());
        state.controls.write().switches.tach = OutputMode::AlwaysOn;
        let mut pattern = TestPattern::default();
        test_pattern_tick(&state, &parts, &mut pattern);
        let telemetry: Telemetry = state.telemetry.snapshot();
        assert_eq!((telemetry.rpm, telemetry.max_rpm), (11000.0, 10999.0));
        assert!(*state.telemetry_ready.read());
    }

    /// Main-loop scan: catalog order decides, `rfpro` shares `rFactor.exe` with `rf1` and is skipped with
    /// `CUSTOM_FEATURES.disable_rfpro`.
    #[test]
    fn scan_hits_in_catalog_order() {
        let snapshot = SystemSnapshot {
            windows: Some(Vec::new()),
            processes: [("rFactor.exe".to_owned(), 7)].into_iter().collect(),
        };
        let ids = |disable| scan_hits(&snapshot, disable).into_iter().map(|h| h.game_id).collect::<Vec<_>>();
        assert_eq!(ids(false).first().map(String::as_str), Some("rfpro"));
        assert!(!ids(true).contains(&"rfpro".to_owned()));
        assert!(ids(true).contains(&"rf1".to_owned()));
    }
}
