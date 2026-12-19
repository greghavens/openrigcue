use super::*;
use openrigcue_config::import::{sqlitedict, value::LegacyValue};

const DEVICE: &str = "Fixture pad";

fn stored(trigger: i64) -> LegacyValue {
    serde_json::json!({"right":{"joystick":DEVICE,"type":"axis","trigger":trigger,"mode":"Single Axis","invert_axis":false}}).into()
}

#[test]
fn canonical_mapping_reads_live_sqlite_row_and_stops_on_selected_decode_error() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("metadata.db");
    let table = Arc::new(sqlitedict::AutocommitTable::open(&path, "joystick").unwrap());
    table.set("Default", &stored(0)).unwrap();
    let inputs = JoystickInputs::default();
    inputs.set_axis(DEVICE, 0, 32767);
    inputs.set_axis(DEVICE, 1, -32768);
    let mut source = JoystickSource::stepped(JoystickProfile::default(), JoystickOptions::default(), &inputs);
    let database = table.clone();
    source.set_runtime_reader(JoystickRuntimeReader::with_profile_lookup(
        || JoystickRuntime { enabled: true, name: "Default".into(), profile: None },
        move |name| database.get(name).map_err(|error| error.to_string()),
    ));
    source.step();
    let mut telemetry = Telemetry::off();
    source.poll(&mut telemetry).unwrap();
    assert_eq!(telemetry.roll, 10.0);
    let fixture = sqlitedict::PendingTable::open(&path, "joystick").unwrap();
    fixture.execute_batch("INSERT INTO joystick (key,value) VALUES ('opaque',X'ff')").unwrap();
    sqlitedict::set_item(&path, "joystick", "Default", &stored(1)).unwrap();
    source.step();
    source.poll(&mut telemetry).unwrap();
    assert_eq!(telemetry.roll, 0.0, "mapping uses the external current row");
    assert!(!source.mapping_ended(), "unrelated opaque row remains unread");
    fixture.execute_batch("REPLACE INTO joystick (key,value) VALUES ('Default',X'ff')").unwrap();
    source.step();
    assert!(source.mapping_ended());
    sqlitedict::set_item(&path, "joystick", "Default", &stored(0)).unwrap();
    source.step();
    source.poll(&mut telemetry).unwrap();
    assert_eq!(telemetry.roll, 0.0, "row repair leaves the ended thread's previous deflections");
}
