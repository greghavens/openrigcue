use std::io::{Cursor, Read, Write};

use super::*;
use crate::catalog::Catalog;
use crate::import::migrate::Platform;
use crate::import::value::LegacyValue;
use crate::tunes::FactoryTunes;

fn factory(game: &str) -> Tune {
    FactoryTunes::builtin().get(game).unwrap().clone()
}

fn store() -> ProfileStore {
    let mut s = ProfileStore::default();
    for game in ["ac", "api", "emulator", "condor3"] {
        s.insert(game, factory(game));
    }
    s
}

fn car(name: &str) -> Vehicle {
    Vehicle::named(name)
}

/// Resolving the active tune: vehicle tune when stored, else the game tune without vehicles.
#[test]
fn resolution_rules() {
    let s = store();
    let (tune, level) = s.resolve("api", &car("Torque Drift")).unwrap();
    assert_eq!(level, ProfileLevel::Vehicle);
    assert_eq!(&tune, &factory("api").vehicles["Torque Drift"]);
    let (tune, level) = s.resolve("api", &car("Other")).unwrap();
    assert_eq!(level, ProfileLevel::Game);
    assert!(tune.vehicles.is_empty());
    assert_eq!(tune.gear_shift_perc, factory("api").gear_shift_perc);
    let (_, level) = s.resolve("ac", &car("bmw")).unwrap();
    assert_eq!(level, ProfileLevel::Game, "no vehicle tunes stored");
    let (tune, _) = s.resolve("none", &Vehicle::Unknown).unwrap();
    assert_eq!(tune.motion_smoothing_factor, factory("emulator").motion_smoothing_factor);
    assert_eq!(s.resolve("iracing", &Vehicle::Unknown), Err(ProfileError::UnknownGame("iracing".into())));
    assert!(s.has_vehicle_tune("api", &car("Flashout 3")));
    assert!(!s.has_vehicle_tune("api", &Vehicle::Unknown));
}

/// Save, game reset and vehicle reset.
#[test]
fn save_reset_delete() {
    let mut s = store();
    let mut edited = s.resolve("api", &Vehicle::Unknown).unwrap().0;
    edited.motion_max_power = 42.0;
    s.save("api", &SaveTarget::Game, edited.clone()).unwrap();
    assert_eq!(s.get("api").unwrap().motion_max_power, 42.0);
    assert_eq!(s.get("api").unwrap().vehicles.len(), 4, "game save keeps vehicle tunes");

    s.save("ac", &SaveTarget::Vehicle("bmw".into()), edited.clone()).unwrap();
    assert_eq!(s.resolve("ac", &car("bmw")).unwrap().1, ProfileLevel::Vehicle);
    s.save("ac", &SaveTarget::Vehicle(String::new()), edited.clone()).unwrap();
    assert_eq!(s.get("ac").unwrap().motion_max_power, 42.0, "'' vehicle saves at game level");
    assert_eq!(s.get("ac").unwrap().vehicles.len(), 1);

    s.delete_vehicle("ac", &car("bmw"));
    assert!(s.get("ac").unwrap().vehicles.is_empty());
    s.reset_game("api", FactoryTunes::builtin()).unwrap();
    assert_eq!(s.get("api").unwrap(), &factory("api"));
    assert_eq!(s.save("iracing", &SaveTarget::Game, edited), Err(ProfileError::UnknownGame("iracing".into())));
}

fn meta() -> (Vec<String>, &'static str) {
    (crate::catalog::registry::Registry::builtin().builtin_shaker_layouts.clone(), "P3")
}

fn unzip_single(bytes: &[u8]) -> (String, Vec<u8>) {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(archive.len(), 1);
    let mut member = archive.by_index(0).unwrap();
    assert_eq!(member.compression(), zip::CompressionMethod::Stored);
    let mut content = Vec::new();
    member.read_to_end(&mut content).unwrap();
    (member.name().to_owned(), content)
}

/// Single-profile export and its hardware metadata.
#[test]
fn export_profile_format() {
    let (layouts, model) = meta();
    let m =
        ExportMetadata { motion_model: model, shaker_layout: "4 Speakers - FL,FR,RL,RR", builtin_layouts: &layouts };
    let (name, bytes) = export_profile(&store(), Catalog::builtin(), "api", &car("Torque Drift"), None, &m).unwrap();
    assert_eq!(name, "api_Torque Drift.srs");
    let (member, content) = unzip_single(&bytes);
    assert_eq!(member, "api_Torque Drift.srs");
    let text = String::from_utf8(content).unwrap();
    assert!(text.starts_with("{\n    \"belt_heave_enabled\": true,\n"), "sorted keys, indent 4: {}", &text[..60]);
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["game"], "api");
    assert_eq!(json["vehicle"], "Torque Drift");
    assert_eq!(json["srs_version"], SRS_PROFILE_VERSION);
    assert_eq!(json["motion_model"], "P3");
    assert_eq!(json["shaker_profile"], "SRS ShakeKit or SRS Shakebox Elite");
    assert_eq!(json["vehicles"], serde_json::json!({}));

    let custom = ExportMetadata { shaker_layout: "My rig", ..m.clone() };
    let (name, bytes) =
        export_profile(&store(), Catalog::builtin(), "api", &car("Missing car"), Some("Nordschleife"), &custom)
            .unwrap();
    assert_eq!(name, "api_Nordschleife.srs", "falls back to the game tune");
    let json: serde_json::Value = serde_json::from_slice(&unzip_single(&bytes).1).unwrap();
    assert_eq!(json["vehicle"], "Missing car");
    assert_eq!(json["shaker_profile"], "Custom");
    let (name, _) = export_profile(&store(), Catalog::builtin(), "ac", &Vehicle::Unknown, None, &m).unwrap();
    assert_eq!(name, "ac.srs", "integer location 0 / -1");
    let (name, _) = export_profile(&store(), Catalog::builtin(), "ac", &Vehicle::Unknown, Some("0"), &m).unwrap();
    assert_eq!(name, "ac_0.srs", "only the integers 0 and -1 add nothing; str(location) is appended");
    let (name, _) = export_profile(&store(), Catalog::builtin(), "ac", &Vehicle::Unknown, Some("-1"), &m).unwrap();
    assert_eq!(name, "ac_-1.srs");
}

fn profile_file(game: impl Into<serde_json::Value>, vehicle: impl Into<serde_json::Value>, tune: &Tune) -> ProfileFile {
    let mut json = tune.to_json();
    let map = json.as_object_mut().unwrap();
    map.insert("game".into(), game.into());
    map.insert("vehicle".into(), vehicle.into());
    map.insert("srs_version".into(), "2.13.0.0".into());
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file("x.srs", zip::write::SimpleFileOptions::default()).unwrap();
    w.write_all(json.to_string().as_bytes()).unwrap();
    read_profile_file(&w.finish().unwrap().into_inner()).unwrap()
}

/// Confirmed import: old profiles get touchdown/turbulence and the front traction-loss family.
#[test]
fn import_backfills_and_stores() {
    let mut old = factory("ac");
    old.shaker_effects.touchdown = 3.0;
    let mut json = old.to_json();
    for group in ["shaker_effects", "shaker_dsp_type", "shaker_cutoff", "shaker_resonance", "shaker_switch"] {
        json[group].as_object_mut().unwrap().remove("touchdown");
        json[group].as_object_mut().unwrap().remove("turbulence");
    }
    for group in ["motion_effects", "motion_switch", "max_telemetry_vars", "motion_effect_smoothing_factor"] {
        json[group].as_object_mut().unwrap().remove("traction_loss_front");
    }
    json.as_object_mut().unwrap().remove("motion_main_actuators_traction_loss_front");
    json.as_object_mut().unwrap().remove("min_traction_loss_front_activation");
    json["motion_main_actuators_traction_loss"] = 12.into();
    json["motion_effects"]["traction_loss"] = 9.into();
    let old = Tune::from_legacy(&LegacyValue::from(json.clone()));
    assert!(old.is_err(), "old shape is not a complete tune");
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut with_meta = json;
    with_meta["game"] = "api".into();
    with_meta["vehicle"] = "Torque Drift".into();
    with_meta["srs_version"] = "2.13.0.0".into();
    with_meta["motion_model"] = "P3".into();
    w.start_file("x.srs", zip::write::SimpleFileOptions::default()).unwrap();
    w.write_all(with_meta.to_string().as_bytes()).unwrap();
    let file = read_profile_file(&w.finish().unwrap().into_inner()).unwrap();

    let mut s = store();
    assert_eq!(file.import_into(&mut s), Ok(SaveTarget::Vehicle("Torque Drift".into())));
    let imported = &s.get("api").unwrap().vehicles["Torque Drift"];
    assert_eq!(imported.shaker_effects.touchdown, 10.0);
    assert_eq!(imported.shaker_cutoff.turbulence, 400.0);
    assert_eq!(imported.motion_main_actuators_traction_loss_front, 12.0);
    assert_eq!(imported.min_traction_loss_front_activation, 12.0);
    assert_eq!(imported.motion_effects.traction_loss_front, 9.0);
    assert!(imported.game.is_none() && imported.srs_version.is_none());

    let game_file = profile_file("api", 0, &factory("ac"));
    assert_eq!(game_file.import_into(&mut s), Ok(SaveTarget::Game));
    assert_eq!(s.get("api").unwrap().gear_shift_perc, factory("ac").gear_shift_perc);
    assert_eq!(s.get("api").unwrap().vehicles.len(), 4, "stored vehicle tunes kept");

    let unknown = profile_file("iracing", 0, &factory("ac"));
    assert_eq!(unknown.import_into(&mut s), Err(ProfileFileError::Unreadable));
}

fn full_store() -> ProfileStore {
    let mut s = ProfileStore::default();
    for (game, tune) in FactoryTunes::builtin().games() {
        s.insert(game, tune.clone());
    }
    s
}

fn listed_ids<'a>(entries: &[ManagerEntry<'a>]) -> Vec<&'a str> {
    entries.iter().map(|e| e.game.id.as_str()).collect()
}

/// The Profile Manager listing on Windows: every catalog game except ccd,
/// sorted by lower-cased name ("American Truck Simulator" before "API"), vehicles sorted.
#[test]
fn manager_entries_on_windows() {
    let s = full_store();
    let entries = s.manager_entries(Catalog::builtin(), Platform::Windows).unwrap();
    let ids = listed_ids(&entries);
    assert_eq!(ids.len(), 125);
    assert_eq!(ids[..6], ["aceshigh", "acesofthunder", "aeroflyfs2", "ats", "api", "arca"]);
    assert_eq!(ids[ids.len() - 3..], ["wrcg", "wreckfest2", "xplane"]);
    let api = entries.iter().find(|e| e.game.id == "api").unwrap();
    assert_eq!(api.vehicles, ["Epic Roller Coasters", "Flashout 3", "Fly Dangerous", "Torque Drift"]);
}
