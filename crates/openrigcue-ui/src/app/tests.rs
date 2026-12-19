//! `MyApp` on a fake service: the page tree, events and the main loop.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::backend::{Failure, HardwareNotification, HardwareNotificationState, Method};
use crate::remi::gui::dispatch;

type ProfileReloadProbe = Box<dyn Fn(&str) + Send + Sync>;

/// A service answering from documents kept in memory; records the calls.
#[derive(Default)]
pub struct FakeBackend {
    pub synchronized: std::sync::atomic::AtomicUsize,
    /// The game setup checks asked for.
    pub game_setup_checks: std::sync::atomic::AtomicUsize,
    pub fail_shaker_save: std::sync::atomic::AtomicBool,
    reload_lock_probe: Mutex<Option<std::sync::Weak<crate::host::UpdateLock>>>,
    finish_probe: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    reload_probe: Mutex<Option<ProfileReloadProbe>>,
    hardware_notification_state: Mutex<HardwareNotificationState>,
    pub calls: Mutex<Vec<(Method, String, Option<Value>)>>,
    pub translations: Mutex<Vec<String>>,
    pub docs: Mutex<Value>,
}

impl FakeBackend {
    pub fn new() -> Arc<FakeBackend> {
        let mut docs = json!({
            "status": {
                "session": {"game": null, "listener": null, "vehicle": null},
                "controls": {"switches": {"wind": "auto", "wind_center": "auto", "led": "auto", "motion": true, "shakers": true, "belt": true, "sim3d": true, "hud": true, "iflag": true, "haptic": true, "compensation": true}, "tests": {"belt_homing": 0}, "profile_edit": null},
                "profile": {"game": null, "vehicle_level": false, "generation": 1},
                "motion": {"link": {"status": "Not Connected", "ports": {}}, "warning": ""},
                "devices": {"thanos": {"controller":"", "firmware":"", "config":{}, "config2":{}}},
                "accessories": {"intellibox": "Not Connected"},
                "platform": "linux",
                "host_ip": "127.0.0.1",
                "displayed_vehicle": null
            },
            "settings": {
                "app": {"speed_unit": "kmh", "start_page": "Wind", "log_level": 20, "hide_standby_tuning_alert": false},
                "wind": {"auto_search": true, "serial_port": "", "fan_count": "2"},
                "motion": {"model": "None", "auto_search": true},
                "shakers": {"sound_card": "None"},
                "belt": {"auto_search": true, "serial_port": ""},
                "sim3d": {"auto_search": true, "serial_port": ""},
                "iflag": {"auto_search": true, "serial_port": ""},
                "hud": {"auto_search": true},
                "features": {}
            },
            "tune": {"default_max_speed_kmh": 200, "speed_factor": 3, "wind_curving": 1, "curving_effect": 4,
                     "power_wind_min_speed_perc": 10, "power_wind_max_speed_perc": 90,
                     "power_center_wind_min_speed_perc": 0, "power_center_wind_max_speed_perc": 100,
                     "enable_ejection_seat": 0}
        });
        let mut settings = serde_json::to_value(openrigcue_config::settings::Settings::default()).unwrap();
        merge(&mut settings, &docs["settings"]);
        docs["settings"] = settings;
        let mut tune = openrigcue_config::tunes::FactoryTunes::builtin().get("emulator").unwrap().to_json();
        merge(&mut tune, &docs["tune"]);
        docs["tune"] = tune;
        docs["joystick_db"] = json!({"Default": {}});
        docs["joystick_profile"] = json!("Default");
        docs["notifications"] = json!([]);
        docs["catalog_games"] = json!(openrigcue_config::catalog::Catalog::builtin()
            .games()
            .iter()
            .map(|game| json!({"id": game.id, "name": game.name}))
            .collect::<Vec<_>>());
        docs["hardware"] = json!({"sound_cards": ["None", "USB Sound Device"], "serial_ports": []});
        docs["status"]["shakers"] = json!({"refresh_soundcard": false});
        docs["status"]["devices"]["yaw_vr"] = json!({"centered": false});
        docs["status"]["accessories"]["iflag_firmware"] = json!(0);
        for key in ["compensation_port", "belt_port", "intellibox_port", "iflag_port", "sim3d_port", "hapticr_port"] {
            docs["status"]["accessories"][key] = json!("");
        }
        docs["status"]["controls"]["switches"]["joystick_status"] = json!(0);
        docs["status"]["controls"]["tests"] = json!({
            "motion_test": false, "motion_sliders": {}, "belt_test": false,
            "belt_test_value": 0, "belt_homing": 0, "iflag_test": false,
            "haptic_test": 0, "rumble_test": 0
        });
        docs["status"]["controls"]["telemetry"] = json!({
            "capture": false, "plot_channel": null, "intellitune_capture": false, "export": false,
            "reset_min_max": false
        });
        Arc::new(FakeBackend {
            synchronized: std::sync::atomic::AtomicUsize::new(0),
            game_setup_checks: std::sync::atomic::AtomicUsize::new(0),
            fail_shaker_save: std::sync::atomic::AtomicBool::new(false),
            reload_lock_probe: Mutex::new(None),
            finish_probe: Mutex::new(None),
            reload_probe: Mutex::new(None),
            hardware_notification_state: Mutex::new(HardwareNotificationState::default()),
            calls: Mutex::new(Vec::new()),
            translations: Mutex::new(Vec::new()),
            docs: Mutex::new(docs),
        })
    }

    pub fn patches(&self, path: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| *m == Method::Patch && p == path)
            .filter_map(|(_, _, b)| b.clone())
            .collect()
    }
}

impl Backend for FakeBackend {
    fn hardware_parameter(&self, name: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        {
            let mut docs = self.docs.lock().unwrap();
            if let Some(sequence) = docs
                .get_mut("hardware_parameter_sequence")
                .and_then(|values| values.get_mut(name))
                .and_then(Value::as_array_mut)
            {
                if !sequence.is_empty() {
                    return Ok(sequence.remove(0).into());
                }
            }
        }
        crate::backend::hardware_parameter_from_backend(self, name)
    }

    fn native_setting(&self, section: &str, key: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        {
            let mut docs = self.docs.lock().unwrap();
            if let Some(settings) = docs.get("native_settings") {
                let settings = openrigcue_model::native_value::LegacyValue::from(settings.clone());
                let section = settings
                    .item(section)
                    .map_err(|detail| Failure { status: 500, detail: format!("KeyError: {detail}") })?;
                return section.item(key).cloned().map_err(|detail| Failure {
                    status: 500,
                    detail: format!("{}: {detail}", if section.as_dict().is_some() { "KeyError" } else { "TypeError" }),
                });
            }
            if let Some(sequence) = docs
                .get_mut("native_setting_sequence")
                .and_then(|sections| sections.get_mut(section))
                .and_then(|values| values.get_mut(key))
                .and_then(Value::as_array_mut)
            {
                if !sequence.is_empty() {
                    return Ok(sequence.remove(0).into());
                }
            }
        }
        crate::backend::projected_native_setting(self, section, key)
    }

    fn ui_actions(&self) -> Vec<String> {
        self.docs.lock().unwrap()["ui_actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    }
    fn clear_ui_actions(&self) {
        self.docs.lock().unwrap()["ui_actions"] = json!([]);
    }
    fn store_shaker_effects(&self) -> Result<(), Failure> {
        self.calls.lock().unwrap().push((Method::Post, "shakers/store-effects".into(), None));
        if self.fail_shaker_save.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Failure { status: 500, detail: "RuntimeError: fixture shaker save failed".into() });
        }
        Ok(())
    }
    fn assign_app_setting(&self, key: &str, value: Value) -> Result<Value, Failure> {
        let mut docs = self.docs.lock().unwrap();
        let app = docs["settings"]
            .as_object_mut()
            .ok_or_else(|| Failure { status: 500, detail: "TypeError: settings are not subscriptable".into() })?
            .get_mut("app")
            .ok_or_else(|| Failure { status: 500, detail: "KeyError: 'APP'".into() })?;
        let mut native = openrigcue_config::import::value::LegacyValue::from(app.clone());
        native
            .assign_item(key, openrigcue_config::import::value::LegacyValue::from(value.clone()))
            .map_err(|error| Failure { status: 500, detail: format!("TypeError: {error}") })?;
        let field = crate::backend::app_field(key);
        let value = if key == "measurement_unit" {
            match value.as_str() {
                Some("K") => Value::from("kmh"),
                Some("M") => Value::from("mph"),
                _ => value,
            }
        } else {
            value
        };
        app.as_object_mut().unwrap().insert(field.into(), value.clone());
        self.calls.lock().unwrap().push((
            Method::Patch,
            "settings".into(),
            Some(crate::backend::patch_for(&["app", field], value)),
        ));
        Ok(docs["settings"].clone())
    }

    fn close_opened_files(&self) {
        self.calls.lock().unwrap().push((Method::Post, "desktop/close-files".into(), None));
    }

    fn quit_after_pagehide(&self) -> Result<(), Failure> {
        self.calls.lock().unwrap().push((Method::Post, "desktop/kill".into(), None));
        Ok(())
    }
    fn capture_window_geometry(&self) {
        self.calls.lock().unwrap().push((Method::Post, "desktop/capture-geometry".into(), None));
    }
    fn synchronize_profile(&self) -> Result<(), Failure> {
        if let Some(probe) = self.reload_probe.lock().unwrap().as_ref() {
            probe("synchronize");
        }
        if let Some(error) = self.docs.lock().unwrap()["profile_sync_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        self.synchronized.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn profile_reload_needed(&self) -> Result<Option<bool>, Failure> {
        if let Some(probe) = self.reload_probe.lock().unwrap().as_ref() {
            probe("decision");
        }
        if let Some(error) = self.docs.lock().unwrap()["profile_decision_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        Ok(self.docs.lock().unwrap()["native_profile_reload"].as_bool())
    }
    fn load_current_profile(&self) -> Result<(), Failure> {
        if let Some(probe) = self.reload_probe.lock().unwrap().as_ref() {
            probe("load");
        }
        if let Some(error) = self.docs.lock().unwrap()["profile_load_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        if let Some(gate) = self.reload_lock_probe.lock().unwrap().as_ref().and_then(std::sync::Weak::upgrade) {
            if !gate.owned_by_current_thread() {
                return Err(Failure { status: 500, detail: "RuntimeError: reload without update lock".into() });
            }
        }
        self.synchronize_profile()
    }
    fn hardware_notification(&self, notification: HardwareNotification) -> Result<(), Failure> {
        self.calls.lock().unwrap().push((Method::Post, format!("hardware-notification/{notification:?}"), None));
        if let Some(error) = self.docs.lock().unwrap()["hardware_notification_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        Ok(())
    }
    fn hardware_notification_state(&self) -> HardwareNotificationState {
        *self.hardware_notification_state.lock().unwrap()
    }
    fn finish_main_loop(&self) -> Result<(), Failure> {
        if let Some(probe) = self.finish_probe.lock().unwrap().as_ref() {
            probe();
        }
        if let Some(gate) = self.reload_lock_probe.lock().unwrap().as_ref().and_then(std::sync::Weak::upgrade) {
            if gate.owned_by_current_thread() {
                return Err(Failure {
                    status: 500,
                    detail: "RuntimeError: notification tail retained update lock".into(),
                });
            }
        }
        if let Some(error) = self.docs.lock().unwrap()["finish_main_loop_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        Ok(())
    }
    fn check_game_config(&self) -> Result<(), Failure> {
        self.game_setup_checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(error) = self.docs.lock().unwrap()["game_setup_check_failure"].as_str() {
            return Err(Failure { status: 500, detail: error.into() });
        }
        Ok(())
    }
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        self.calls.lock().unwrap().push((method, path.to_owned(), body.clone()));
        let mut docs = self.docs.lock().unwrap();
        let profile_failure = match (method, path) {
            (Method::Post, "profile/save") => "profile_save_failure",
            (Method::Delete, "profile/edit") => "profile_clear_failure",
            _ => "",
        };
        if let Some(error) = docs.get(profile_failure).and_then(Value::as_str) {
            return Err(Failure { status: 500, detail: error.into() });
        }
        if method == Method::Post && path.starts_with("device-access/") {
            if let Some(error) = docs["device_access_failure"].as_str() {
                return Err(Failure { status: 500, detail: error.into() });
            }
        }
        if method == Method::Patch && path == "controls" {
            if let Some(error) = docs["control_failure"].as_str() {
                return Err(Failure { status: 500, detail: error.into() });
            }
        }
        if method == Method::Patch && path == "settings" {
            if let Some(error) = docs["settings_failure"].as_str() {
                return Err(Failure { status: 500, detail: error.into() });
            }
        }
        if method == Method::Post && path == "mobile-companion" {
            if let Some(error) = docs["mobile_companion_failure"].as_str() {
                return Err(Failure { status: 500, detail: error.into() });
            }
        }
        if method == Method::Get && path == "compensation" {
            if let Some(sequence) = docs.get_mut("compensation_sequence").and_then(Value::as_array_mut) {
                if sequence.len() > 1 {
                    return Ok(sequence.remove(0));
                }
                if let Some(value) = sequence.first() {
                    return Ok(value.clone());
                }
            }
            return Ok(Value::Null);
        }
        if method == Method::Post && path.starts_with("compensation/actions/") {
            if docs["mc_calibration_failure"]
                .as_str()
                .is_some_and(|effect| path.ends_with(&format!("{effect}_calibrate")))
            {
                return Err(Failure { status: 500, detail: "TypeError: fixture calibration failure".into() });
            }
            if let Some(Value::Array(additions)) = docs.get_mut("enqueue_ui_actions_after_calibration").map(Value::take)
            {
                docs["ui_actions"].as_array_mut().unwrap().extend(additions);
            }
            return Ok(Value::Null);
        }
        if path == "hardware" {
            if let Some(model) = docs.as_object_mut().unwrap().shift_remove("motion_model_after_enumeration") {
                docs["settings"]["motion"]["model"] = model;
            }
            return match docs["hardware_failure"].as_str() {
                Some(error) => Err(Failure { status: 500, detail: error.into() }),
                None => Ok(docs["hardware"].clone()),
            };
        }
        if path == "shakers/refresh-soundcard" && method == Method::Delete {
            docs["status"]["shakers"]["refresh_soundcard"] = json!(false);
            return Ok(Value::Null);
        }
        if path == "settings/hide-standby-alert" && method == Method::Post {
            let failure = docs["standby_write_failure"].as_str().map(str::to_owned);
            let section = docs["settings"]
                .get_mut("app")
                .ok_or_else(|| Failure { status: 500, detail: "KeyError: 'APP'".into() })?;
            let fields = section.as_object_mut().ok_or_else(|| Failure {
                status: 500,
                detail: "TypeError: APP does not support item assignment".into(),
            })?;
            fields.insert("hide_standby_tuning_alert".into(), json!("yes"));
            return failure.map_or(Ok(Value::Null), |detail| Err(Failure { status: 500, detail }));
        }
        if let Some(answer) = super::shaker_test_backend::call(&mut docs, method, path, body.as_ref()) {
            return answer;
        }
        match path {
            "start-info" => return Ok(docs["start_info"].clone()),
            "catalog/games" => return Ok(docs["catalog_games"].clone()),
            "joystick/db" => {
                match method {
                    Method::Put => {
                        let value = body.as_ref().unwrap();
                        let key = value["key"].as_str().unwrap();
                        docs["joystick_db"][key] = value["value"].clone();
                    }
                    Method::Delete => {
                        let key = body.as_ref().unwrap()["key"].as_str().unwrap();
                        docs["joystick_db"].as_object_mut().unwrap().remove(key);
                    }
                    _ => {}
                }
                return Ok(docs["joystick_db"].clone());
            }
            "joystick/profile" => {
                if method == Method::Put {
                    docs["joystick_profile"] = body.as_ref().unwrap()["name"].clone();
                }
                return Ok(json!({"name": docs["joystick_profile"]}));
            }
            "joystick/devices" => return Ok(json!({"joysticks": {}, "state": {}, "last_state": {}})),
            "telemetry/history" => {
                if method == Method::Delete {
                    docs["telemetry_history"] = json!([]);
                    return Ok(Value::Null);
                }
                if let Some(sequence) = docs.get_mut("telemetry_history_sequence").and_then(Value::as_array_mut) {
                    if sequence.is_empty() {
                        return Err(Failure { status: 500, detail: "fixture history sequence exhausted".into() });
                    }
                    return Ok(sequence.remove(0));
                }
                return Ok(docs["telemetry_history"].clone());
            }
            "telemetry/table" => return Ok(docs["telemetry_table"].clone()),
            "compensation/setup" => return Ok(docs["compensation/setup"].clone()),
            _ => {}
        }
        let key = match path {
            "status" => "status",
            "settings" => "settings",
            "profile" => "tune",
            "controls" => "controls",
            "notifications" => "notifications",
            _ => return Ok(Value::Null),
        };
        if method == Method::Patch {
            let target = if key == "controls" { &mut docs["status"]["controls"] } else { &mut docs[key] };
            if key == "tune" {
                merge_assignment(target, body.as_ref().unwrap_or(&Value::Null));
                if let Some(Value::Array(additions)) =
                    docs.get_mut("enqueue_ui_actions_after_profile_write").map(Value::take)
                {
                    let queue = docs
                        .as_object_mut()
                        .unwrap()
                        .entry("ui_actions")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .unwrap();
                    queue.extend(additions);
                }
                if let Some(Value::String(game)) = docs.get_mut("game_after_profile_write").map(Value::take) {
                    docs["status"]["session"]["game"] = Value::String(game);
                }
            } else {
                merge(target, body.as_ref().unwrap_or(&Value::Null));
                if key == "settings" && body.as_ref().is_some_and(|body| body["motion"].get("model").is_some()) {
                    if let Some(model) = docs.as_object_mut().unwrap().shift_remove("motion_model_after_write") {
                        docs["settings"]["motion"]["model"] = model;
                    }
                }
            }
        }
        Ok(match key {
            "tune" => json!({"tune": docs["tune"].clone()}),
            "controls" => docs["status"]["controls"].clone(),
            "status" => {
                if let Some(sequence) = docs.get_mut("status_sequence").and_then(Value::as_array_mut) {
                    if !sequence.is_empty() {
                        return Ok(sequence.remove(0));
                    }
                }
                let mut status = docs["status"].clone();
                if let Some(accessories) = status.get_mut("accessories").and_then(Value::as_object_mut) {
                    for key in ["intellibox", "belt", "iflag", "sim3d", "hapticr", "hud", "compensation"] {
                        accessories.entry(key).or_insert_with(|| json!("Not Connected"));
                    }
                }
                status
            }
            other => docs[other].clone(),
        })
    }

    fn upload(&self, _path: &str, _bytes: Vec<u8>) -> Result<Value, Failure> {
        Ok(Value::Null)
    }

    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        self.calls.lock().unwrap().push((Method::Get, path.to_owned(), None));
        Ok((b"zip".to_vec(), "file.srs".to_owned()))
    }

    fn translate(&self, text: &str) -> String {
        self.translations.lock().unwrap().push(text.to_owned());
        // An optional fixture language: `docs["translations"][text]`.
        let docs = self.docs.lock().unwrap();
        docs.get("translations").and_then(|table| table.get(text)).and_then(Value::as_str).unwrap_or(text).to_owned()
    }

    fn excluded_strings(&self) -> Vec<String> {
        Vec::new()
    }
}

fn merge(target: &mut Value, patch: &Value) {
    if let (Some(t), Some(p)) = (target.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            merge(t.entry(k.clone()).or_insert(Value::Null), v);
        }
    } else {
        *target = patch.clone();
    }
}

fn merge_assignment(target: &mut Value, patch: &Value) {
    if let (Some(target), Some(patch)) = (target.as_object_mut(), patch.as_object().filter(|patch| !patch.is_empty())) {
        for (key, value) in patch {
            merge_assignment(target.entry(key.clone()).or_insert(Value::Null), value);
        }
    } else {
        *target = patch.clone();
    }
}

/// The message of the alert the interface shows (the newest "Alert" warning still on screen).
pub fn alert_text(app: &MyApp) -> Option<String> {
    let title = app.backend.translate("Alert");
    app.ui
        .notices
        .history
        .iter()
        .rev()
        .find(|n| n.title == title && app.ui.notices.toasts.contains(&n.id))
        .map(|n| n.message.clone())
}

/// The app after the page load (`main`, `onload` → `deferred_main`) and one main-loop pass.
pub fn loaded(backend: Arc<FakeBackend>) -> MyApp {
    let mut app = MyApp::new(backend);
    let body = app.gui.create("body", "BODY");
    let root = app.main(body);
    app.gui.set_root(root);
    dispatch(&mut app, body, "onload", &Default::default());
    app.main_loop_pass();
    app
}

#[test]
fn native_ini_constructs_complete_ui_without_running_jobs() {
    let settings = if let Some(path) = std::env::var_os("OPENRIGCUE_UI_READONLY_INI") {
        let path = std::path::PathBuf::from(path);
        let mut settings = openrigcue_config::settings::Settings::load_ini_only(&path).unwrap();
        settings.recover_legacy_typed_integers(&path, &path.with_file_name("settings.toml"));
        settings
    } else {
        openrigcue_config::settings::Settings::default()
    };
    let backend = FakeBackend::new();
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["settings"] = settings.ui_view().unwrap();
        docs["native_settings"] =
            serde_json::to_value(openrigcue_model::native_value::LegacyValue::Dict(settings.native_snapshot()))
                .unwrap();
    }
    let mut app = MyApp::new(backend);
    let body = app.gui.create("body", "BODY");
    let root = app.main(body);
    app.gui.set_root(root);
    // The first page `onload`: `deferred_main` builds the frame and starts its threads.
    crate::remi::gui::dispatch(&mut app, body, "onload", &Default::default());
    app.threads.clear();
    assert_eq!(app.callback_error, None, "constructor stopped");
    assert!(app.gui.child(root, "loading_label").is_none(), "startup still shows loading");
    assert!(app.ui.mounted, "the interface was built");
    app.main_loop_pass();
    app.threads.clear();
    assert_eq!(app.ml.fatal_error, None, "first UI pass stopped");
    // Every screen draws from these settings.
    for screen in crate::ui::Screen::ALL {
        crate::ui::navigate(&mut app, screen);
        assert!(!crate::ui::screens::main(&app).is_empty(), "{screen:?}");
    }
    app.threads.clear();
}

#[test]
fn uncaught_profile_reload_failure_ends_the_main_loop() {
    use std::sync::atomic::Ordering;

    let backend = FakeBackend::new();
    let mut app = loaded(backend.clone());
    assert_eq!(app.ml.fatal_error, None);
    let generation = app.ml.loaded_generation;
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["native_profile_reload"] = json!(true);
        docs["profile_load_failure"] = json!("TypeError: fixture reload failure");
    }
    app.main_loop_pass();
    assert_eq!(app.ml.fatal_error.as_deref(), Some("TypeError: fixture reload failure"));
    assert_eq!(app.ml.loaded_generation, generation, "the failed reload loaded nothing");
    // The loop has ended: later passes neither synchronize nor load.
    let synchronized = backend.synchronized.load(Ordering::SeqCst);
    backend.docs.lock().unwrap().as_object_mut().unwrap().shift_remove("profile_load_failure");
    app.main_loop_pass();
    assert_eq!(backend.synchronized.load(Ordering::SeqCst), synchronized);
    assert_eq!(app.ml.fatal_error.as_deref(), Some("TypeError: fixture reload failure"));
    app.threads.clear();
}

#[test]
fn a_failed_device_access_install_is_shown_and_keeps_the_notice() {
    let backend = FakeBackend::new();
    let shared = Arc::new(Mutex::new(loaded(backend.clone())));
    let id = {
        let mut app = crate::host::lock(&shared);
        drop(app.take_threads());
        app.attach_shared(Arc::downgrade(&shared));
        {
            let mut docs = backend.docs.lock().unwrap();
            docs["notifications"] = json!([{"id": 4, "game": "", "kind": "device_permissions",
                "devices": ["/dev/ttyUSB0"], "title": "Controller access required", "message": "unused",
                "colour": "red"}]);
            docs["device_access_failure"] = json!("Error accessing the installer: Permission denied");
        }
        crate::ui::notices::synchronize(&mut app);
        let id = app.ui.notices.service[&4];
        crate::ui::dispatch(&mut app, "notice", &format!("{id}:0"), "").unwrap();
        id
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while alert_text(&crate::host::lock(&shared)).is_none() {
        assert!(std::time::Instant::now() < deadline, "the failure was not shown");
        std::thread::sleep(Duration::from_millis(10));
    }
    let app = crate::host::lock(&shared);
    assert_eq!(alert_text(&app).as_deref(), Some("Error accessing the installer: Permission denied"));
    assert!(app.ui.notices.get(id).is_some_and(|notice| !notice.busy), "the notice stays for another try");
}

/// The hardware status of a device as the rig panel shows it: its colour and explanation.
fn hardware_state(app: &MyApp, key: &str) -> Option<(String, String)> {
    app.ml.hardware_states.get(key).cloned()
}

/// The hardware status: each device's colour and explanation are recorded for the rig panel, which shows the
/// explanation on the device row; the main loop runs the status rules again only when what they read changed.
#[test]
fn hardware_tooltips_and_snapshot() {
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["status"]["accessories"]["belt"] = json!("Not Connected");
    let mut app = loaded(backend.clone());
    assert_eq!(hardware_state(&app, "Belt"), Some(("red".to_owned(), "No USB link to the belt".to_owned())));
    let rig = crate::ui::themes::rig(&app);
    assert!(rig.contains("title=\"No USB link to the belt\""), "{rig}");
    assert!(alert_text(&app).is_none());
    // Nothing the rules read changed: the next pass leaves the recorded status alone.
    app.ml.hardware_states.insert("Belt".into(), ("kept".into(), "kept".into()));
    app.main_loop_pass();
    assert_eq!(hardware_state(&app, "Belt"), Some(("kept".to_owned(), "kept".to_owned())));
    // A status change runs them again; a powerless belt has its own explanation.
    backend.docs.lock().unwrap()["status"]["accessories"]["belt"] = json!("Motor Offline");
    app.main_loop_pass();
    assert_eq!(hardware_state(&app, "Belt"), Some(("red".to_owned(), "Belt has no power connection".to_owned())));
    assert!(crate::ui::themes::rig(&app).contains("Belt has no power connection"));
}

#[test]
fn the_start_keeps_the_stored_fan_count_and_one_fan_turns_wind_curving_off() {
    for (stored, curving) in [(json!("1"), json!(0)), (json!("2"), json!(1))] {
        let backend = FakeBackend::new();
        backend.docs.lock().unwrap()["settings"]["wind"]["fan_count"] = stored.clone();
        let app = loaded(backend.clone());
        assert!(app.ml.fatal_error.is_none(), "{stored}: {:?}", app.ml.fatal_error);
        assert_eq!(backend.docs.lock().unwrap()["settings"]["wind"]["fan_count"], stored);
        assert_eq!(backend.docs.lock().unwrap()["tune"]["wind_curving"], curving, "{stored}");
        drop(app);
    }
}

/// The entries of one of the service's locale files (`locales/<code>.json` of the daemon crate, which builds
/// them into the program).
fn locale_entries(code: &str) -> serde_json::Map<String, Value> {
    let path = format!("{}/../openrigcue-daemon/assets/locales/{code}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"))).unwrap()
}

/// Whether `text` is `template` with its `^name^` parts filled in: the template's fixed parts in order, the
/// first at the start and the last at the end.
fn is_filled(template: &str, text: &str) -> bool {
    let parts: Vec<&str> = template.split('^').step_by(2).collect();
    if parts.len() < 2 || !text.starts_with(parts[0]) || !text.ends_with(parts[parts.len() - 1]) {
        return false;
    }
    let mut rest = text;
    parts.iter().all(|part| match rest.find(part) {
        Some(at) => {
            rest = &rest[at + part.len()..];
            true
        }
        None => false,
    })
}

/// The looked-up texts that would be shown in English only: those without an entry in `en.json` (every other
/// locale file is checked against `en.json`'s keys). Not counted: names (products, devices, games, motion
/// models named after a product, and `names`, the fixture's own data), numbers and units, and a text made by
/// filling the `^name^` parts of a sentence that was looked up itself. The page tests use this for the windows
/// they open.
pub(crate) fn texts_without_entry(looked_up: &std::collections::BTreeSet<String>, names: &[&str]) -> Vec<String> {
    let mut known: std::collections::BTreeSet<String> = [
        "Fanalab",
        "Simucube 2 True Drive Paddock",
        "CrewChief",
        "DOF REALITY",
        "PROSIMU",
        "PT-ACTUATOR",
        "THANOS",
        "VNM SIMULATION",
        "Yaw VR",
        "SIMTECHREVOLUTION",
        "OpenRigCue",
        "MagicBox",
        "IntelliComp",
    ]
    .map(str::to_owned)
    .into();
    known.extend(names.iter().map(|name| (*name).to_owned()));
    let catalog = openrigcue_config::catalog::Catalog::builtin();
    known.extend(catalog.games().iter().map(|game| game.name.clone()));
    known.extend(openrigcue_config::patch::GAME_ENTRIES.iter().map(|entry| entry.name.to_owned()));
    // A motion model named after a product is a name; one that describes its actuators is a text.
    known.extend(crate::catalog::models().iter().map(|m| m.name.clone()).filter(|name| !name.contains(" Actuators ")));
    let templates: Vec<&String> = looked_up.iter().filter(|text| text.matches('^').count() >= 2).collect();
    let english = locale_entries("en");
    for code in ["de", "es", "fr", "it", "ja", "pt", "zh"] {
        let own = locale_entries(code);
        let missing: Vec<&String> = english.keys().filter(|key| !own.contains_key(*key)).collect();
        assert_eq!(missing, Vec::<&String>::new(), "{code}.json");
    }
    let mut missing = Vec::new();
    for text in looked_up {
        // A shown text is looked up once more as it is written into the page (`>` as `&gt;`), and an indented
        // text also without its indentation.
        let text = &text.replace("&gt;", ">").replace("&lt;", "<").replace("&amp;", "&");
        let plain = text.trim_start_matches(' ');
        if !text.chars().any(char::is_alphabetic)
            || super::excluded_pattern(text)
            || known.contains(text)
            || english.contains_key(text)
            || english.contains_key(plain)
            || templates.iter().any(|template| is_filled(template, text))
        {
            continue;
        }
        missing.push(text.clone());
    }
    missing
}

// ---- The start with values the old pages refused ----------------------------------------------------------

// ---- The session and the hardware status in the shared main loop ----------------------------------------

// ---- Timers --------------------------------------------------------------------------------------------------

// ---- Attribute calls -----------------------------------------------------------------------------------------
