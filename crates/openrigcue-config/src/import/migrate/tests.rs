use super::steps::{Migrator, STEPS};
use super::*;
use crate::import::shipped::ShippedData;
use crate::import::value::Key;

fn s(v: &str) -> LegacyValue {
    LegacyValue::Str(v.into())
}

fn dict(entries: Vec<(&str, LegacyValue)>) -> Dict {
    entries.into_iter().map(|(k, v)| (Key::from(k), v)).collect()
}

fn config(sections: Vec<(&str, Dict)>) -> Dict {
    let mut d = dict(sections.into_iter().map(|(k, v)| (k, LegacyValue::Dict(v))).collect());
    if !d.contains("APP") {
        d.insert("APP", LegacyValue::Dict(Dict::new()));
    }
    if let Some(LegacyValue::Dict(app)) = d.get_mut("APP") {
        app.set_default("config_file_version", s("83"));
        app.set_default("first_time_installation", s("no"));
    }
    d
}

/// Applies the single step `version` to `state`.
fn apply(version: u32, state: &mut LegacyState, platform: Platform) -> Result<MigrationReport, String> {
    let data = ShippedData::get();
    let no_legacy_layouts = LegacyLayouts::Absent;
    let sources = data.sources(platform, &no_legacy_layouts);
    let mut m = Migrator::new(state, &sources).map_err(|e| e.message)?;
    m.current = version;
    let step = STEPS.iter().find(|s| s.version == version).expect("step exists");
    (step.apply)(&mut m)?;
    Ok(m.report)
}

fn get<'a>(d: &'a Dict, path: &[&str]) -> &'a LegacyValue {
    let mut v = d.get(path[0]).unwrap_or_else(|| panic!("{path:?}"));
    for p in &path[1..] {
        v = v.as_dict().unwrap().get(p).unwrap_or_else(|| panic!("{path:?}"));
    }
    v
}

fn fresh() -> (LegacyState, MigrationReport) {
    let data = ShippedData::get();
    let mut state = data.fresh_install_state();
    let report = migrate(&mut state, &data.sources(Platform::Linux, &LegacyLayouts::Absent)).unwrap();
    (state, report)
}

/// The fresh-install chain ends with the factory tunes except where steps
/// copy one game's factory profile into another or set vehicle values differently.
#[test]
fn fresh_install_matches_factory_tunes_except_original_quirks() {
    let (state, report) = fresh();
    assert_eq!(report.from_version, 84.into(), "template.ini");
    assert_eq!(report.applied.first(), Some(&85));
    assert_eq!(report.applied.last(), Some(&412));
    let master = &ShippedData::get().master_tunes;
    let mut diffs = Vec::new();
    fn walk(a: &LegacyValue, b: Option<&LegacyValue>, path: String, out: &mut Vec<String>) {
        match (a, b) {
            (LegacyValue::Dict(x), Some(LegacyValue::Dict(y))) => {
                for (k, v) in x.iter() {
                    walk(v, y.get_key(k), format!("{path}/{}", k.to_text()), out);
                }
                for (k, _) in y.iter() {
                    if x.get_key(k).is_none() {
                        out.push(format!("{path}/{} missing", k.to_text()));
                    }
                }
            }
            (_, None) => out.push(format!("{path} extra")),
            (x, Some(y)) => {
                let numeric_equal = matches!((x.py_float(), y.py_float()), (Some(p), Some(q)) if p == q)
                    && !matches!(x, LegacyValue::Str(_));
                if !numeric_equal && x != y {
                    out.push(format!("{path} {x} != {y}"));
                }
            }
        }
    }
    walk(
        &LegacyValue::Dict(state.profiles.clone()),
        Some(&LegacyValue::Dict(master.clone())),
        String::new(),
        &mut diffs,
    );
    diffs.sort();
    assert_eq!(
        diffs,
        [
            "/aceshigh/min_traction_loss_activation 30 != 0",
            "/api/vehicles/Epic Roller Coasters/intellitune_motion_preference None != ",
            "/api/vehicles/Epic Roller Coasters/min_traction_loss_activation 30 != 0",
            "/api/vehicles/Torque Drift/intellitune_motion_preference None != ",
            "/ed/vehicles/spaceship/intellitune_motion_preference None != ",
            "/ed/vehicles/srv/intellitune_motion_preference None != ",
            "/emulator/motion_effects/motion_switch extra",
            "/forzamotorsports8/min_traction_loss_activation 30 != 0",
            "/joy/vehicles/Default/intellitune_motion_preference None != ",
            "/rfpro/min_traction_loss_activation 30 != 0",
        ]
    );
}

/// A file already at 412 runs no step.
#[test]
fn current_files_are_untouched() {
    let mut state = LegacyState { config: config(vec![]), ..LegacyState::default() };
    state.config.get_mut("APP").unwrap().as_dict_mut().unwrap().insert("config_file_version", s("412"));
    let data = ShippedData::get();
    let report = migrate(&mut state, &data.sources(Platform::Windows, &LegacyLayouts::Absent)).unwrap();
    assert!(report.applied.is_empty());
}

/// MOTIONBOX.model renames: v161 `2 Surge` → `Surge + Belt`, v275 `DEMO` → `STR-SCN6150`, v347
/// PT-Actuator `(…)` → Thanos `[…]` (the table has no 4-actuator entry; CANBus names keep theirs).
#[test]
fn motion_model_renames() {
    let model = |m: &str| config(vec![("MOTIONBOX", dict(vec![("model", s(m))]))]);
    let renamed = |version: u32, m: &str| {
        let mut state = LegacyState { config: model(m), profiles: Dict::new(), ..LegacyState::default() };
        if version == 275 {
            state.config.insert(
                "SIMTECHREVOLUTION",
                LegacyValue::Dict(dict(vec![
                    ("stroke_mm", s("1")),
                    ("max_motor_abs", s("1")),
                    ("model_code", s("1")),
                    ("nbr_controllers", s("1")),
                    ("nbr_motors", s("1")),
                ])),
            );
        }
        apply(version, &mut state, Platform::Windows).unwrap();
        get(&state.config, &["MOTIONBOX", "model"]).as_str().unwrap().to_owned()
    };
    assert_eq!(
        renamed(161, "6 Actuators (2 Front + 2 Rear + 2 Surge)"),
        "6 Actuators (2 Front + 2 Rear + Surge + Belt)"
    );
    assert_eq!(renamed(275, "DEMO"), "STR-SCN6150");
    assert_eq!(renamed(275, "DEMO2"), "DEMO2");
    assert_eq!(renamed(347, "3 Actuators (2 Front + 1 Rear)"), "3 Actuators [2 Front + 1 Rear]");
    assert_eq!(
        renamed(347, "8 Actuators (2 Front + 2 Rear + 2 TL + Surge + Belt)"),
        "8 Actuators [2 Front + 2 Rear + 2 TL + Surge + Belt]"
    );
    assert_eq!(renamed(347, "4 Actuators (2 Front + 2 Rear)"), "4 Actuators (2 Front + 2 Rear)");
    assert_eq!(renamed(347, "3 Actuators (2 Front + 1 Rear) CANBus"), "3 Actuators (2 Front + 1 Rear) CANBus");
}

/// v354: only the untouched factory compensation values (sum 300) select the virtual sensor.
#[test]
fn v354_sensor_type() {
    let axis = |offset: &str| LegacyValue::Dict(dict(vec![("offset", s(offset)), ("reverse", s("False"))]));
    let state_for = |sway: &str| LegacyState {
        config: config(vec![(
            "MOTION_COMPENSATION",
            dict(vec![
                ("sway_factor", s(sway)),
                ("surge_factor", s("100")),
                ("surge_horizontal_factor", s("0")),
                ("surge_horizontal_stroke", s("100")),
                ("roll", axis("0")),
                ("pitch", axis("0.0")),
                ("surge", axis("0")),
            ]),
        )]),
        ..LegacyState::default()
    };
    let mut state = state_for("100");
    apply(354, &mut state, Platform::Linux).unwrap();
    assert_eq!(get(&state.config, &["MOTION_COMPENSATION", "type"]), &s("V"));
    assert_eq!(get(&state.config, &["MOTION_COMPENSATION", "surge", "reverse"]), &LegacyValue::Bool(true));
    let mut state = state_for("90");
    apply(354, &mut state, Platform::Linux).unwrap();
    assert_eq!(get(&state.config, &["MOTION_COMPENSATION", "type"]), &s("W"));
    assert_eq!(get(&state.config, &["MOTION_COMPENSATION", "surge", "reverse"]), &s("False"));
}
