//! Tests of Tuning → Profiles: the list of games and vehicles, its edit, reset, delete and export, the export
//! of the profile in use, Export All, the downloads they offer, and the launcher's import hand-over.

use std::sync::{Arc, Mutex};

use openrigcue_model::native_value::Dict;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::{Backend, Failure, Method};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

/// A service with stored game rows and a controllable session identity; records the identity reads, the
/// edits and the exports.
struct ProfilesBackend {
    inner: Arc<FakeBackend>,
    rows: Mutex<Vec<(String, LegacyValue)>>,
    reads: Mutex<Vec<String>>,
    native_edits: Mutex<Vec<LegacyValue>>,
    exports: Mutex<Vec<LegacyValue>>,
    exports_at: Mutex<Vec<(String, LegacyValue, Option<LegacyValue>)>>,
    location: Mutex<LegacyValue>,
    game: Mutex<LegacyValue>,
    vehicle: Mutex<LegacyValue>,
    previous_vehicle: Mutex<LegacyValue>,
    identity_reads: Mutex<Vec<&'static str>>,
    failed_identity_read: Mutex<Option<&'static str>>,
    fail_delete: Mutex<bool>,
    fail_export: Mutex<bool>,
    fail_fetch: Mutex<bool>,
    download_native: Mutex<Option<(LegacyValue, LegacyValue)>>,
    download_reads: Mutex<Vec<String>>,
}

impl ProfilesBackend {
    fn identity(&self, field: &'static str) -> Result<(), Failure> {
        self.identity_reads.lock().unwrap().push(field);
        if *self.failed_identity_read.lock().unwrap() == Some(field) {
            Err(Failure { status: 500, detail: format!("KeyError: '{field}'") })
        } else {
            Ok(())
        }
    }

    fn export_failure(&self) -> Result<(), Failure> {
        if *self.fail_export.lock().unwrap() {
            Err(Failure { status: 500, detail: "ValueError: fixture profile export failed".into() })
        } else {
            Ok(())
        }
    }
}

impl Backend for ProfilesBackend {
    fn native_setting(&self, section: &str, key: &str) -> Result<LegacyValue, Failure> {
        if let Some((host, port)) = self.download_native.lock().unwrap().as_ref() {
            if section == "APP" && (key == "webui_hostname" || key == "webui_port") {
                self.download_reads.lock().unwrap().push(key.into());
                return Ok(if key == "webui_hostname" { host.clone() } else { port.clone() });
            }
        }
        self.inner.native_setting(section, key)
    }
    fn location_value(&self) -> LegacyValue {
        self.identity_reads.lock().unwrap().push("location");
        self.location.lock().unwrap().clone()
    }
    fn game_value(&self) -> Result<LegacyValue, Failure> {
        self.identity("game")?;
        Ok(self.game.lock().unwrap().clone())
    }
    fn session_value(&self, parameter: &str) -> Result<LegacyValue, Failure> {
        if parameter != "vehicle_name" {
            return self.inner.session_value(parameter);
        }
        self.identity("vehicle")?;
        Ok(self.vehicle.lock().unwrap().clone())
    }
    fn previous_vehicle_value(&self) -> Result<LegacyValue, Failure> {
        self.identity("previous_vehicle")?;
        Ok(self.previous_vehicle.lock().unwrap().clone())
    }
    fn profile_export_at(
        &self,
        game: &str,
        vehicle: &LegacyValue,
        location: Option<&LegacyValue>,
    ) -> Result<(Vec<u8>, String), Failure> {
        self.identity_reads.lock().unwrap().push("export");
        self.exports_at.lock().unwrap().push((game.into(), vehicle.clone(), location.cloned()));
        self.export_failure()?;
        Ok((b"current".to_vec(), "current.srs".into()))
    }
    fn profile_export(&self, _game: &str, vehicle: &LegacyValue) -> Result<(Vec<u8>, String), Failure> {
        self.exports.lock().unwrap().push(vehicle.clone());
        self.export_failure()?;
        Ok((b"profile".to_vec(), "profile.srs".into()))
    }
    fn begin_profile_edit(&self, game: &str, vehicle: &LegacyValue) -> Result<(), Failure> {
        self.native_edits.lock().unwrap().push(vehicle.clone());
        self.inner.begin_profile_edit(game, vehicle)
    }
    fn profile_row(&self, game: &str) -> Result<Option<LegacyValue>, Failure> {
        self.reads.lock().unwrap().push(game.into());
        Ok(self.rows.lock().unwrap().iter().find(|(key, _)| key == game).map(|(_, row)| row.clone()))
    }
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        if method == Method::Delete && path.starts_with("tunes/") {
            if *self.fail_delete.lock().unwrap() {
                return Err(Failure { status: 500, detail: "RuntimeError: fixture profile deletion failed".into() });
            }
            if let Some((game, vehicle)) = path["tunes/".len()..].split_once("/vehicles/") {
                for (key, row) in self.rows.lock().unwrap().iter_mut() {
                    if key == game {
                        let mut kept = Dict::new();
                        let vehicles = row.item_owned("vehicles").unwrap();
                        for (name, value) in vehicles.as_dict().unwrap().iter() {
                            if name.to_text() != vehicle {
                                kept.insert(name.clone(), value.clone());
                            }
                        }
                        let mut fields = Dict::new();
                        fields.insert("vehicles", kept.into());
                        *row = fields.into();
                    }
                }
            }
        }
        self.inner.call(method, path, body)
    }
    fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
        self.inner.upload(path, bytes)
    }
    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        if *self.fail_fetch.lock().unwrap() {
            return Err(Failure { status: 500, detail: "ValueError: fixture profile export failed".into() });
        }
        self.inner.fetch(path)
    }
    fn translate(&self, text: &str) -> String {
        self.inner.translate(text)
    }
    fn excluded_strings(&self) -> Vec<String> {
        Vec::new()
    }
}

/// A stored game row with these vehicle keys.
fn row(keys: &[Key]) -> LegacyValue {
    let vehicles: Dict = keys.iter().map(|key| (key.clone(), LegacyValue::None)).collect();
    let mut row = Dict::new();
    row.insert("vehicles", vehicles.into());
    row.into()
}

/// The started app on a service whose "ac" (Alpha) row is `first` and whose "acc" (Zulu) row has no
/// vehicles; game "ac" runs with no vehicle and no location.
fn fixture(first: LegacyValue) -> (MyApp, Arc<ProfilesBackend>) {
    let inner = FakeBackend::new();
    let mut app = loaded(inner.clone());
    let backend = Arc::new(ProfilesBackend {
        inner,
        rows: Mutex::new(vec![("ac".into(), first), ("acc".into(), row(&[]))]),
        reads: Mutex::new(Vec::new()),
        native_edits: Mutex::new(Vec::new()),
        exports: Mutex::new(Vec::new()),
        exports_at: Mutex::new(Vec::new()),
        location: Mutex::new(LegacyValue::Int(0)),
        game: Mutex::new(LegacyValue::Str("ac".into())),
        vehicle: Mutex::new(LegacyValue::Int(0)),
        previous_vehicle: Mutex::new(LegacyValue::Int(0)),
        identity_reads: Mutex::new(Vec::new()),
        failed_identity_read: Mutex::new(None),
        fail_delete: Mutex::new(false),
        fail_export: Mutex::new(false),
        fail_fetch: Mutex::new(false),
        download_native: Mutex::new(None),
        download_reads: Mutex::new(Vec::new()),
    });
    app.backend = backend.clone();
    app.docs.games = json!([{"id": "acc", "name": "Zulu"}, {"id": "ac", "name": "Alpha"}]);
    (app, backend)
}

/// Whether a notice with this message was raised.
fn noticed(app: &MyApp, message: &str) -> bool {
    app.ui.notices.history.iter().any(|n| n.message == message)
}

/// The vehicle names listed under a game.
fn listed(app: &MyApp, game: &str) -> Vec<String> {
    app.ui.profiles.entries.iter().find(|e| e.game == game).map(|e| e.vehicles.clone()).unwrap_or_default()
}

#[test]
fn export_current_reads_the_vehicle_then_location_and_game_and_a_failed_export_keeps_no_download() {
    let (mut app, backend) = fixture(row(&[]));
    *backend.fail_export.lock().unwrap() = true;
    *backend.game.lock().unwrap() = "acc".into();
    *backend.vehicle.lock().unwrap() = "Current car".into();
    *backend.location.lock().unwrap() = "Track".into();
    backend.identity_reads.lock().unwrap().clear();
    let error = dispatch(&mut app, "profile-export-current", "", "").unwrap_err();
    assert_eq!(error, "ValueError: fixture profile export failed");
    assert_eq!(*backend.exports_at.lock().unwrap(), [("acc".into(), "Current car".into(), Some("Track".into()))]);
    assert_eq!(*backend.identity_reads.lock().unwrap(), ["vehicle", "location", "game", "export"]);
    assert!(app.downloads.is_empty());
    assert!(!noticed(&app, "The file opens in your browser for download."));
    drop(app.take_threads());
}

#[test]
fn games_are_listed_by_name_with_their_vehicles_in_order_and_ccd_hidden() {
    let (mut app, backend) = fixture(row(&[Key::from("ä"), Key::from("Z"), Key::from("a")]));
    app.docs.games.as_array_mut().unwrap().push(json!({"id": "ccd", "name": "Middle"}));
    app.docs.games.as_array_mut().unwrap().push(json!({"id": "missing", "name": "Missing"}));
    navigate(&mut app, Screen::Profiles);
    assert_eq!(*backend.reads.lock().unwrap(), ["ac", "missing", "acc"]);
    let games: Vec<&str> = app.ui.profiles.entries.iter().map(|e| e.game.as_str()).collect();
    assert_eq!(games, ["ac", "missing", "acc"], "by name; ccd is not listed");
    assert_eq!(listed(&app, "ac"), ["Z", "a", "ä"]);
    assert!(listed(&app, "missing").is_empty(), "a game without a stored row has no vehicles");
    let body = crate::ui::screens::main(&app);
    let order: Vec<usize> = ["data-arg=\"ac^Z\"", "data-arg=\"ac^a\"", "data-arg=\"ac^ä\""]
        .iter()
        .map(|arg| body.find(arg).unwrap())
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    // The exports pass the number zero for the game and the name for a vehicle; the download is kept even
    // when the host setting cannot make its address.
    *backend.download_native.lock().unwrap() = Some((LegacyValue::Int(7), LegacyValue::from("not-a-port")));
    assert!(dispatch(&mut app, "profile-export", "ac", "").is_err());
    assert!(dispatch(&mut app, "profile-export", "ac^Z", "").is_err());
    assert_eq!(*backend.exports.lock().unwrap(), [LegacyValue::Int(0), LegacyValue::Str("Z".into())]);
    assert_eq!(app.downloads.len(), 2);
    // Edit of a game passes the number zero, of a vehicle its name.
    dispatch(&mut app, "profile-edit", "ac", "").unwrap();
    navigate(&mut app, Screen::Profiles);
    dispatch(&mut app, "profile-edit", "ac^a", "").unwrap();
    assert_eq!(*backend.native_edits.lock().unwrap(), [LegacyValue::Int(0), LegacyValue::Str("a".into())]);
    drop(app.take_threads());
}
