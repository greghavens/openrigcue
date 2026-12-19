//! Requests through the router against a service state without threads or devices.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use openrigcue_config::settings::Configuration;
use openrigcue_effects::accessories::dispatcher::Accessories;
use openrigcue_effects::shakers::SampleBank;
use openrigcue_sources::derive::Dispatcher;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::{router, ApiContext};
use crate::games::GameSetup;
use crate::motion::testing::OfflineHost;
use crate::motion::MotionHandle;
use crate::profile::{MainLoop, MainLoopHandle};
use crate::shakers::{ShakersHandle, SilentBeep};
use crate::state::{OriginalPlatform, ServiceState};
use crate::store::ConfigStore;
use crate::telemetry::TelemetryHandle;

pub(super) struct Harness {
    pub(super) context: ApiContext,
    pub(super) _tmp: tempfile::TempDir,
}

pub(super) fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let state = ServiceState::new(ConfigStore::in_memory(Configuration::first_run()), OriginalPlatform::Windows);
    let motion = MotionHandle::for_settings(state.config.read().settings(), Box::new(OfflineHost::default()));
    let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), false);
    let setup = GameSetup::discover(tmp.path(), &Default::default());
    let joystick = crate::joystick::JoystickService::new(
        state.clone(),
        Default::default(),
        crate::runtime::Shared::new("Default".into()),
    );
    let context = ApiContext {
        state,
        telemetry: TelemetryHandle::new(Dispatcher::new(Vec::new())),
        motion,
        shakers,
        accessories: Arc::new(Accessories::new(std::time::Instant::now())),
        compensation: crate::compensation::VrCompensation::new(None, tmp.path().join("rig-pose")),
        main_loop: MainLoopHandle::new(MainLoop::new(setup, tmp.path().join("proc"))),
        srs_install: None,
        host_ip: "192.168.1.10".into(),
        remote_control_url: None,
        voice: crate::voice::Voice::off(),
        ui: Arc::new(crate::api::ui_state::UiServices::off()),
        joystick,
        hotkeys: crate::hotkeys::Hotkeys::offline(),
    };
    context
        .motion
        .driver_settings()
        .yaw_shared
        .update(|shared| shared.share_motion_sensor(context.accessories.motion_sensor_values()));
    Harness { context, _tmp: tmp }
}

async fn call(h: &Harness, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let request = Request::builder().method(method).uri(uri);
    let request = match body {
        Some(json) => request.header("content-type", "application/json").body(Body::from(json.to_string())).unwrap(),
        None => request.body(Body::empty()).unwrap(),
    };
    let response = router(h.context.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

async fn json_of(h: &Harness, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, bytes) = call(h, method, uri, body).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The sidebar view: stand-by session, initial switches, not connected.
#[tokio::test]
async fn status_reports_standby() {
    let h = harness();
    let (status, body) = json_of(&h, Method::GET, "/api/v1/status", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["session"]["game"], Value::Null);
    assert_eq!(body["controls"]["switches"]["motion"], true);
    assert_eq!(body["motion"]["link"]["status"], "NotConnected");
    assert_eq!(body["profile"]["game"], "none");
}

/// The settings tree accepts in-memory scalar assignments. A malformed refresh rate is retained until the
/// motion loop converts it to an integer, rather than rejected at the service boundary.
#[tokio::test]
async fn settings_patch_and_problem_documents() {
    let h = harness();
    let (status, body) = json_of(&h, Method::PATCH, "/api/v1/settings", Some(json!({"motion": {"model": "P3"}}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["motion"]["model"], "P3");
    assert_eq!(h.context.state.config.read().settings().motion.model, "P3");
    let (status, value) =
        json_of(&h, Method::PATCH, "/api/v1/settings", Some(json!({"motion": {"refresh_rate": "fast"}}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["motion"]["refresh_rate"], "fast");
    assert_eq!(
        crate::motion::stream_pass(&h.context.state, &h.context.motion),
        Some(std::time::Duration::from_millis(500))
    );
    // The stream loop waits until the shared telemetry holds its `spotter_right` key; a completed
    // telemetry pass leaves the filled channels there and raises the readiness flag.
    *h.context.state.telemetry.write() = openrigcue_model::Telemetry::off();
    *h.context.state.telemetry_ready.write() = true;
    assert!(crate::motion::stream_pass(&h.context.state, &h.context.motion).is_none());
    let (status, bytes) = call(&h, Method::PATCH, "/api/v1/settings", Some(json!({"motion":[]}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let problem: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(problem["status"], 422);
}

/// Export then import a profile while no game runs: the import opens the game for editing.
#[tokio::test]
async fn export_and_import_a_profile() {
    let h = harness();
    let (status, bytes) = call(&h, Method::GET, "/api/v1/profiles/export?game=dirtrally2.0", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes.starts_with(b"PK"));
    let request =
        Request::builder().method(Method::POST).uri("/api/v1/profiles/import").body(Body::from(bytes)).unwrap();
    let response = router(h.context.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(h.context.state.controls.read().forced_game.as_deref(), Some("dirtrally2.0"));
    let (status, _) = call(&h, Method::GET, "/api/v1/profiles/export?game=nonsense", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Games page: the Console table and the port editor's refusal while a game runs.
#[tokio::test]
async fn games_page() {
    let h = harness();
    let (status, rows) = json_of(&h, Method::GET, "/api/v1/games?page=Console", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows["rows"][0]["key"], "testmode");
    h.context.state.session.write().game = Some("dirt4".into());
    // The port change confirmation checks nothing: the port changes in memory while the game runs.
    call(&h, Method::PUT, "/api/v1/games/dirt4/port", Some(json!({"port": 20999}))).await;
    assert_eq!(h.context.state.config.read().settings().network_ports.get("dirt"), Some(20999));
    let (status, _) = call(&h, Method::POST, "/api/v1/games/dirt4/patch", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The port dialog's hint follows the entry's own type, not the Console page's `instructions` status.
    let rows = rows["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["status"] == "instructions" && r["entry_type"] != "instructions"));
}

/// "Game Page" / "Instructions" hide a notification in the service (nothing remembered); Dismiss remembers
/// the running game in the game notification table.
#[tokio::test]
async fn notification_buttons() {
    use openrigcue_config::patch::GameStatus;
    let h = harness();
    h.context.state.notifications.write().check_game_config("beamng", &GameStatus::Instructions, false);
    let (_, items) = json_of(&h, Method::GET, "/api/v1/notifications", None).await;
    let id = items[0]["id"].as_u64().unwrap();
    let (status, _) = call(&h, Method::POST, &format!("/api/v1/notifications/{id}/hide"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, items) = json_of(&h, Method::GET, "/api/v1/notifications", None).await;
    assert_eq!(items, json!([]));
    assert!(!h.context.state.config.read().config().dismissals.game_setup_dismissed("beamng"));
    let (status, _) = call(&h, Method::POST, &format!("/api/v1/notifications/{id}/hide"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    h.context.state.notifications.write().check_game_config("dirt4", &GameStatus::NotPatched, false);
    h.context.state.session.write().game = Some("dirt4".into());
    let (_, items) = json_of(&h, Method::GET, "/api/v1/notifications", None).await;
    let id = items[0]["id"].as_u64().unwrap();
    let (status, _) = call(&h, Method::DELETE, &format!("/api/v1/notifications/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(h.context.state.config.read().config().dismissals.game_setup_dismissed("dirt4"));
}

/// The Hardware page's "Import" button through `POST /api/v1/srs-import`: the files of an SRS installation
/// (temporary, one sample and one firmware image) are copied into the configuration folder and the shakers play
/// the imported sample without a new start; a path without SRS files changes nothing.
#[tokio::test]
async fn srs_import_copies_the_files_and_reaches_the_running_shakers() {
    let h = harness();
    let (status, body) = json_of(&h, Method::POST, "/api/v1/srs-import", Some(json!({"path": "/anywhere"}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "a configuration held in memory has no folder: {body}");

    let directory = openrigcue_config::settings::paths::ConfigDir::at(h._tmp.path().join("configuration"));
    let store =
        ConfigStore::open(directory.clone(), openrigcue_config::import::migrate::Platform::Windows, None).unwrap();
    store.persist_first_run().unwrap();
    *h.context.state.config.write() = store;
    let imported = directory.root().join(crate::SRS_IMPORT_DIR);

    let (status, body) = json_of(&h, Method::POST, "/api/v1/srs-import", Some(json!({"path": "  "}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "no SRS installer or installation folder given");
    let missing = h._tmp.path().join("no-such-installer.exe");
    let (status, body) = json_of(&h, Method::POST, "/api/v1/srs-import", Some(json!({"path": missing}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["detail"].as_str().unwrap().starts_with(missing.to_str().unwrap()), "{body}");
    let empty = h._tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let (status, body) = json_of(&h, Method::POST, "/api/v1/srs-import", Some(json!({"path": empty}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["detail"].as_str().unwrap().contains("no SRS sound or firmware files found"), "{body}");
    assert_eq!(crate::imported_srs_install(directory.root()), None);
    let (_, body) = json_of(&h, Method::GET, "/api/v1/status", None).await;
    assert_eq!(body["shakers"]["srs_sounds_available"], false);

    let install = crate::shakers::tests::srs_install_with_one_sample();
    let firmware = install.path().join("firmware").join("intellibox");
    std::fs::create_dir_all(&firmware).unwrap();
    std::fs::write(firmware.join("intellibox.hex"), b"hex").unwrap();
    h.context.state.config.write().update(|config| config.settings.shakers.use_srs_sounds = true);
    // The way the UI reaches the service: an in-process call, with spaces around the typed path.
    let request = json!({"path": format!(" {} ", install.path().display())}).to_string();
    let response =
        super::direct::call(h.context.clone(), openrigcue_ui::backend::Method::Post, "srs-import", request.into())
            .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(install);
    assert_eq!(crate::imported_srs_install(directory.root()), Some(imported.clone()));
    assert!(imported.join("sounds/transmission/1.ogg").is_file());
    assert_eq!(std::fs::read(imported.join("firmware/intellibox/intellibox.hex")).unwrap(), b"hex");
    h.context.shakers.wait_for_sounds();
    let (_, body) = json_of(&h, Method::GET, "/api/v1/status", None).await;
    assert_eq!(body["shakers"]["srs_sounds_available"], true);
    assert_eq!(body["shakers"]["sample_source"], "srs_import");
    assert_eq!(body["shakers"]["imported_samples"], 1);
}
