//! The routes of [`super::ui_state`] through the router, without threads or devices.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use openrigcue_config::settings::paths::ConfigDir;
use openrigcue_config::settings::Configuration;
use openrigcue_effects::shakers::SampleBank;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::ui_state::UiServices;
use super::{router, ApiContext};
use crate::motion::testing::OfflineHost;
use crate::motion::MotionHandle;
use crate::shakers::{ShakersHandle, SilentBeep};
use crate::state::{OriginalPlatform, ServiceState};
use crate::store::ConfigStore;

struct Harness {
    context: ApiContext,
    tmp: tempfile::TempDir,
    _base: super::tests::Harness,
}

/// A service on a configuration folder in a temporary directory (written once, as after a first start); the
/// other parts come from the API test harness.
fn harness_with(ui: impl FnOnce(&ServiceState) -> UiServices) -> Harness {
    harness_on(true, ui)
}

/// As [`harness_with`]; `saved: false` is a brand-new configuration folder nothing was written to yet.
fn harness_on(saved: bool, ui: impl FnOnce(&ServiceState) -> UiServices) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = ConfigStore::load(ConfigDir::at(tmp.path().join("config"))).unwrap();
    if saved {
        store.save().unwrap();
    }
    let state = ServiceState::new(store, OriginalPlatform::Windows);
    let base = super::tests::harness();
    let mut context = base.context.clone();
    context.motion = MotionHandle::for_settings(state.config.read().settings(), Box::new(OfflineHost::default()));
    context.shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), false);
    context.ui = Arc::new(ui(&state));
    context.joystick = crate::joystick::JoystickService::new(
        state.clone(),
        Default::default(),
        crate::runtime::Shared::new("Default".into()),
    );
    context.state = state;
    Harness { context, tmp, _base: base }
}

fn harness() -> Harness {
    harness_with(|_| UiServices::off())
}

async fn call(h: &Harness, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(uri);
    let request = match body {
        Some(json) => request.header("content-type", "application/json").body(Body::from(json.to_string())).unwrap(),
        None => request.body(Body::empty()).unwrap(),
    };
    let response = router(h.context.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The profile Save ends by storing the layout into the autocommitted speaker layout table: on a saved folder a matrix
/// edit saved with the tuning page's Save is kept at the next start without the settings Save. A failed layout
/// write answers an error, keeps the stored layout and the pending edit, and the next Save writes it.
#[tokio::test]
async fn matrix_edit_saved_with_the_profile_survives_a_restart() {
    let h = harness();
    let config_dir = ConfigDir::at(h.tmp.path().join("config"));
    let sub_accel = |c: &Configuration| c.shaker_layouts.get("Mine").map(|l| l.subwoofer.sfx.accel).unwrap_or_default();
    call(&h, Method::POST, "/api/v1/shakers/layouts/6%20Speakers%20-%205.1/duplicate", Some(json!({ "name": "Mine" })))
        .await;
    let stored = sub_accel(h.context.state.config.read().config());
    assert_ne!(stored, 7.0);
    call(&h, Method::PUT, "/api/v1/shakers/speakers/SUB/matrix", Some(json!({ "accel_lr": 7.0, "accel_rr": 3.0 })))
        .await;

    let layouts_file = config_dir.metadata_file();
    let connection = rusqlite::Connection::open(&layouts_file).unwrap();
    connection.execute_batch(
        "CREATE TRIGGER reject_matrix BEFORE INSERT ON shakers BEGIN SELECT RAISE(ABORT,'fixture matrix write failure'); END;",
    ).unwrap();
    let save = json!({ "level": "game" });
    assert_eq!(
        call(&h, Method::POST, "/api/v1/profile/save", Some(save.clone())).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(sub_accel(h.context.state.config.read().config()), stored);
    assert!(h.context.state.layout_edit.read().is_some());

    connection.execute_batch("DROP TRIGGER reject_matrix").unwrap();
    assert_eq!(call(&h, Method::POST, "/api/v1/profile/save", Some(save)).await.0, StatusCode::NO_CONTENT);
    assert!(h.context.state.layout_edit.read().is_none());
    assert_eq!(sub_accel(h.context.state.config.read().config()), 7.0);
    assert_eq!(sub_accel(&Configuration::load(&config_dir).unwrap()), 7.0);
}

/// A menu selection ends by setting the selected language again, whose
/// settings write stores the whole configuration: a settings edit left unsaved is on disk after a
/// page change, on a saved folder and on one nothing was written to yet; the language stays the selected one.
#[tokio::test]
async fn page_change_writes_the_settings() {
    for saved in [true, false] {
        let h = harness_on(saved, |_| UiServices::off());
        call(&h, Method::PATCH, "/api/v1/settings", Some(json!({ "app": { "start_page": "Motion" } }))).await;
        assert_eq!(call(&h, Method::POST, "/api/v1/i18n/reapply", None).await.0, StatusCode::NO_CONTENT);
        let loaded = Configuration::load(&ConfigDir::at(h.tmp.path().join("config"))).unwrap();
        assert_eq!((loaded.settings.app.start_page.as_str(), loaded.settings.app.language.as_str()), ("Motion", "en"));
        assert_eq!(loaded.profiles, Configuration::first_run().profiles);
    }
    let h = harness();
    call(&h, Method::PUT, "/api/v1/i18n", Some(json!({ "code": "FR" }))).await;
    call(&h, Method::POST, "/api/v1/i18n/reapply", None).await;
    assert_eq!(h.context.state.config.read().settings().app.language, "fr");
}

/// The factory reset: `config.ini`, `profile.db` and `metadata.db` go, the port cache with them
/// (it is `metadata.db`'s `cache` table), and the service restarts on the first-run configuration.
#[tokio::test]
async fn factory_reset() {
    let restarted = Arc::new(Mutex::new(0));
    let count = Arc::clone(&restarted);
    let h = harness_with(move |state| {
        UiServices::new(state.config.read().settings(), None, Some(Arc::new(move || *count.lock().unwrap() += 1)))
    });
    call(&h, Method::PATCH, "/api/v1/settings", Some(json!({ "app": { "start_page": "Motion" } }))).await;
    call(&h, Method::POST, "/api/v1/settings/save", None).await;
    let config = h.tmp.path().join("config");
    std::fs::write(config.join("ports.toml"), "").unwrap();
    assert!(config.join("config.ini").exists() && config.join("profile.db").exists());
    assert_eq!(call(&h, Method::POST, "/api/v1/factory-reset", None).await.0, StatusCode::ACCEPTED);
    for gone in [
        "config.ini",
        "settings.toml",
        "profile.db",
        "metadata.db",
        "tunes",
        "shaker_layouts.toml",
        "joysticks.toml",
        "state.toml",
        "ports.toml",
    ] {
        assert!(!config.join(gone).exists(), "{gone}");
    }
    assert_eq!(*h.context.state.config.read().config(), Configuration::first_run());
    for _ in 0..100 {
        if *restarted.lock().unwrap() == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(*restarted.lock().unwrap(), 1);
    // The fixture restart hook records the call instead of replacing the
    // process. Its reset store must still initialize a complete fresh folder.
    call(&h, Method::POST, "/api/v1/settings/save", None).await;
    for restored in ["config.ini", "profile.db", "metadata.db"] {
        assert!(config.join(restored).is_file(), "{restored}");
    }
    assert_eq!(
        Configuration::load(&openrigcue_config::settings::paths::ConfigDir::at(&config)).unwrap(),
        Configuration::first_run()
    );
}
