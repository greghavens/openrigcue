use std::path::Path;

use super::*;
use crate::import::sqlitedict::tests::write_table;
use crate::import::value::Key;
use crate::settings::Settings;

/// Protocol-2 pickle of a legacy value (what sqlitedict stores), for building fixture databases.
fn pickle(root: &LegacyValue) -> Vec<u8> {
    fn key(k: &Key, out: &mut Vec<u8>) {
        match k {
            Key::Str(s) => value(&LegacyValue::Str(s.clone()), out),
            Key::Int(i) => value(&LegacyValue::Int(*i), out),
            Key::Bool(v) => value(&LegacyValue::Bool(*v), out),
            Key::Float(v) => value(&LegacyValue::Float(v.value()), out),
            Key::None => value(&LegacyValue::None, out),
            Key::Extra(k) => value(&k.to_value(), out),
        }
    }
    fn value(v: &LegacyValue, out: &mut Vec<u8>) {
        match v {
            LegacyValue::None => out.push(b'N'),
            LegacyValue::Bool(true) => out.push(0x88),
            LegacyValue::Bool(false) => out.push(0x89),
            LegacyValue::Int(i) => {
                out.push(0x8a);
                out.push(8);
                out.extend_from_slice(&i.to_le_bytes());
            }
            LegacyValue::Float(f) => {
                out.push(b'G');
                out.extend_from_slice(&f.to_be_bytes());
            }
            LegacyValue::Str(s) => {
                out.push(b'X');
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            LegacyValue::List(items) => {
                out.extend_from_slice(b"](");
                items.iter().for_each(|i| value(i, out));
                out.push(b'e');
            }
            LegacyValue::Dict(d) => {
                out.extend_from_slice(b"}(");
                for (k, v) in d.iter() {
                    key(k, out);
                    value(v, out);
                }
                out.push(b'u');
            }
            other => panic!("fixture encoder does not need {}", other.type_name()),
        }
    }
    let mut out = vec![0x80, 2];
    value(root, &mut out);
    out.push(b'.');
    out
}

/// INI text: scalars as plain text, lists comma-joined (`x,` for one item), dicts as subsections.
fn configobj_text(config: &Dict) -> String {
    fn scalar(v: &LegacyValue) -> String {
        match v {
            LegacyValue::Str(s) if s.is_empty() => "\"\"".into(),
            LegacyValue::Str(s) if s.contains(',') => format!("\"{s}\""),
            LegacyValue::List(items) if items.is_empty() => ",".into(),
            LegacyValue::List(items) if items.len() == 1 => format!("{},", scalar(&items[0])),
            LegacyValue::List(items) => items.iter().map(scalar).collect::<Vec<_>>().join(", "),
            other => other.py_str().unwrap(),
        }
    }
    fn section(name: &str, d: &Dict, depth: usize, out: &mut String) {
        out.push_str(&format!("{}{}{}\n", "[".repeat(depth), name, "]".repeat(depth)));
        for (k, v) in d.iter() {
            if !matches!(v, LegacyValue::Dict(_)) {
                let key = k.to_text();
                let key = if key.trim() != key { format!("\"{key}\"") } else { key };
                out.push_str(&format!("{key} = {}\n", scalar(v)));
            }
        }
        for (k, v) in d.iter() {
            if let LegacyValue::Dict(sub) = v {
                section(&k.to_text(), sub, depth + 1, out);
            }
        }
    }
    let mut out = String::new();
    for (name, v) in config.iter() {
        section(&name.to_text(), v.as_dict().unwrap(), 1, &mut out);
    }
    out
}

fn write_folder(dir: &Path, state: &migrate::LegacyState) {
    write_folder_with(dir, state, "profile.db", "metadata.db");
}

/// `config.ini` plus the profile table in `profile_db` and the metadata tables in `metadata_db`.
fn write_folder_with(dir: &Path, state: &migrate::LegacyState, profile_db: &str, metadata_db: &str) {
    std::fs::write(dir.join("config.ini"), configobj_text(&state.config)).unwrap();
    let rows = |d: &Dict| d.iter().map(|(k, v)| (k.to_text(), pickle(v))).collect::<Vec<_>>();
    let profile_rows = rows(&state.profiles);
    let refs: Vec<(&str, &[u8])> = profile_rows.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    write_table(&dir.join(profile_db), "unnamed", &refs);
    for (table, d) in [("shakers", &state.shaker_layouts), ("joystick", &state.joysticks)] {
        let r = rows(d);
        let refs: Vec<(&str, &[u8])> = r.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        write_table(&dir.join(metadata_db), table, &refs);
    }
    let dismissed = pickle(&LegacyValue::Bool(true));
    write_table(&dir.join(metadata_db), "game_config_notifications", &[("ac", &dismissed)]);
    write_table(&dir.join(metadata_db), "notifications", &[("backend.controllers.smc3", &dismissed)]);
}

fn fresh_state() -> migrate::LegacyState {
    let data = shipped::ShippedData::get();
    let mut state = data.fresh_install_state();
    migrate::migrate(&mut state, &data.sources(Platform::Windows, &LegacyLayouts::Absent)).unwrap();
    state
}

/// A current (v412) SRS folder imports without running steps and converts every store.
#[test]
fn imports_a_current_srs_folder() {
    let dir = tempfile::tempdir().unwrap();
    write_folder(dir.path(), &fresh_state());
    let imported = import_srs_folder(dir.path(), Platform::Windows).unwrap();
    assert!(imported.report.applied.is_empty());
    let unexpected: Vec<_> = imported.warnings.iter().filter(|w| !w.is_ignored_key()).collect();
    assert!(unexpected.is_empty(), "{unexpected:?}");
    let first = first_run();
    assert_eq!(imported.configuration.settings, first.settings, "same values through config.ini text");
    assert_eq!(imported.configuration.profiles, first.profiles, "same values through pickled profile.db");
    assert_eq!(imported.configuration.shaker_layouts, first.shaker_layouts);
    assert_eq!(imported.configuration.joysticks, first.joysticks);
    assert!(imported.configuration.dismissals.game_setup_dismissed("ac"));
    assert!(imported.configuration.dismissals.driver_dismissed("backend.controllers.smc3"));
}

/// A legacy folder with only `config.db` reads the profile table and the
/// metadata tables from it.
#[test]
fn imports_a_legacy_config_db_folder() {
    let dir = tempfile::tempdir().unwrap();
    write_folder_with(dir.path(), &fresh_state(), "config.db", "config.db");
    let imported = import_srs_folder(dir.path(), Platform::Windows).unwrap();
    let first = first_run();
    assert_eq!(imported.configuration.profiles, first.profiles);
    assert_eq!(imported.configuration.shaker_layouts, first.shaker_layouts);
    assert_eq!(imported.configuration.joysticks, first.joysticks);
    assert!(imported.configuration.dismissals.game_setup_dismissed("ac"));
    assert!(imported.configuration.dismissals.driver_dismissed("backend.controllers.smc3"));
}

/// The first-run configuration saves and loads back unchanged; an empty directory loads first-run.
#[test]
fn configuration_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = crate::settings::paths::ConfigDir::at(dir.path().join("openrigcue"));
    let first = Configuration::first_run();
    assert_eq!(Configuration::load(&config_dir).unwrap(), first);
    first.save(&config_dir).unwrap();
    assert_eq!(Configuration::load(&config_dir).unwrap(), first);
    assert_eq!(Settings::load(&config_dir.settings_file()).unwrap(), Settings::default());
}
