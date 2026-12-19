//! RaceRoom Racing Experience / RaceRoom EvO through the `$R3E` block (SDK 3.4
//! layout, byte-packed, 43 996 bytes), plus the car-name table the game ships in `r3e-data.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use openrigcue_model::{native_value::LegacyValue, python_numeric::python_int_text, python_repr::str_value, Telemetry};

use super::block_reader::{BlockOpener, BridgeMirrors, Fields, KeptMapping, MappingSpec};
use super::listener_channels::begin_tick;
use super::python_numeric::{rad_to_deg, round_6, round_to_int, truncate_to_int};
use crate::{Source, SourceError};

/// The game's mapping, opened read-only.
pub const RACEROOM_MAPPING: MappingSpec = MappingSpec { name: "$R3E", size: 43996 };

/// The data file, relative to the Steam library's game folders; used to find the game and its data folder.
pub const R3E_DATA_FILE: &str = "raceroom racing experience\\Game\\GameData\\General\\r3e-data.json";

/// The file read from the data folder.
const R3E_DATA_FILE_NAME: &str = "r3e-data.json";

/// Body of the car-table loading thread: with the game found and its data folder present,
/// `r3e-data.json` in that folder, when it is a file,
/// is read into the table ([`RaceRoomCarNames::load`]).
fn load_r3e_cars(plugin_dir: impl FnOnce() -> Option<PathBuf>, table: &RwLock<RaceRoomCarNames>) {
    let Some(plugin_dir) = plugin_dir().filter(|dir| dir.is_dir()) else { return };
    let json_file = plugin_dir.join(R3E_DATA_FILE_NAME);
    if json_file.is_file() {
        if let Ok(text) = std::fs::read_to_string(&json_file) {
            publish_car_names(&text, table, || {});
        }
    }
}

/// Factor from rad/s to rev/min.
const RPS_TO_RPM: f64 = 9.549296596;
/// `R3E_MTRL_TYPE_RUMBLE`.
const SURFACE_RUMBLE: i32 = 5;
/// `rumble_pitch_*` value on a kerb.
const KERB_RUMBLE: f64 = 40.0;
/// `R3E_CONTROL_PLAYER`.
const CONTROL_PLAYER: i32 = 0;

/// RaceRoom car model id to display name, from `r3e-data.json` (`cars.<id>.Name`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RaceRoomCarNames(HashMap<i32, (String, LegacyValue)>);

impl RaceRoomCarNames {
    /// Loads the table from an already located file: a missing, unreadable or
    /// malformed file yields an empty table; an entry whose id is not an integer or whose value has no `Name`
    /// is skipped and loading goes on with the next one.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Parse the text of `r3e-data.json` (see [`RaceRoomCarNames::load`]).
    pub fn parse(json: &str) -> Self {
        let mut names = HashMap::new();
        parse_car_names(json, |id, text, name| {
            names.insert(id, (text, name));
        });
        RaceRoomCarNames(names)
    }

    /// Display name of a model id.
    pub fn get(&self, model_id: i32) -> Option<&str> {
        self.0.get(&model_id).map(|(text, _)| text.as_str())
    }

    fn native(&self, model_id: i32) -> Option<&LegacyValue> {
        self.0.get(&model_id).map(|(_, value)| value)
    }
}

fn parse_car_names(json: &str, mut publish: impl FnMut(i32, String, LegacyValue)) {
    let Ok(LegacyValue::Dict(root)) = openrigcue_config::import::json::parse(json) else { return };
    let Some(LegacyValue::Dict(cars)) = root.get("cars") else { return };
    for (key, car) in cars.iter() {
        let openrigcue_model::native_value::Key::Str(key) = key else { continue };
        // Name is read before converting the key; either failure skips the entry.
        let Some(name) = car.as_dict().and_then(|car| car.get("Name")) else { continue };
        let Some(CarKey::Id(id)) = parse_car_key(key) else { continue };
        publish(id, str_value(name), name.clone());
    }
}

fn publish_car_names(json: &str, table: &RwLock<RaceRoomCarNames>, mut after: impl FnMut()) {
    parse_car_names(json, |id, text, name| {
        table.write().unwrap_or_else(PoisonError::into_inner).0.insert(id, (text, name));
        after();
    });
}

/// A car key converted to an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarKey {
    /// An id a `model_id` can hold.
    Id(i32),
    /// A valid integer outside the `i32` range of `model_id`: it is stored, but no car ever matches it.
    Unmatchable,
}

/// Integer from a decimal string: surrounding whitespace, a sign and single `_` between digits
/// are allowed. `None` for any other text.
fn parse_car_key(text: &str) -> Option<CarKey> {
    let normalized = python_int_text(text)?;
    Some(normalized.parse().map_or(CarKey::Unmatchable, CarKey::Id))
}

/// `r3e_flags` fields used for the flag channel (-1 = unavailable, 0 = off, > 0 = on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RaceFlags {
    yellow: i32,
    yellow_caused_it: i32,
    yellow_overtake: i32,
    yellow_positions_gained: i32,
    blue: i32,
    black: i32,
    green: i32,
    checkered: i32,
    white: i32,
}

/// The fields of `r3e_shared` the listener reads.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RaceRoomFrame {
    game_paused: i32,
    local_velocity: [f64; 3],
    suspension_deflection: [f64; 4],
    suspension_velocity: [f64; 4],
    start_lights: i32,
    flags: RaceFlags,
    model_id: i32,
    control_type: i32,
    car_speed: f64,
    engine_rps: f64,
    max_engine_rps: f64,
    gear: i32,
    /// `car_orientation` pitch, yaw, roll (rad).
    orientation: [f64; 3],
    local_acceleration: [f64; 3],
    engine_oil_temp: f64,
    tire_on_mtrl: [i32; 4],
}

impl RaceRoomFrame {
    fn decode(bytes: &[u8]) -> Self {
        let f = Fields(bytes);
        let f64s = |base: usize| [f.f64(base), f.f64(base + 8), f.f64(base + 16), f.f64(base + 24)];
        let f32s = |base: usize| [f.f32(base), f.f32(base + 4), f.f32(base + 8)];
        let flag = |offset: usize| f.i32(932 + offset);
        RaceRoomFrame {
            game_paused: f.i32(20),
            local_velocity: [f.f64(104), f.f64(112), f.f64(120)],
            suspension_deflection: f64s(392),
            suspension_velocity: f64s(424),
            start_lights: f.i32(800),
            flags: RaceFlags {
                yellow: flag(0),
                yellow_caused_it: flag(4),
                yellow_overtake: flag(8),
                yellow_positions_gained: flag(12),
                blue: flag(32),
                black: flag(36),
                green: flag(40),
                checkered: flag(44),
                white: flag(48),
            },
            model_id: f.i32(1268),
            control_type: f.i32(1388),
            car_speed: f.f32(1392),
            engine_rps: f.f32(1396),
            max_engine_rps: f.f32(1400),
            gear: f.i32(1408),
            orientation: f32s(1428),
            local_acceleration: f32s(1440),
            engine_oil_temp: f.f32(1484),
            tire_on_mtrl: [f.i32(1952), f.i32(1956), f.i32(1960), f.i32(1964)],
        }
    }

    /// The flag chain (first match wins).
    fn flag(&self) -> f64 {
        let on = |v: i32| v != -1 && v != 0;
        let fl = &self.flags;
        let lights = self.start_lights;
        let code = if on(fl.checkered) {
            11
        } else if fl.blue == -1 && (1..=2).contains(&lights) {
            21
        } else if fl.blue == -1 && (3..=5).contains(&lights) {
            20
        } else if fl.black == 1 && lights == 6 {
            22
        } else if on(fl.green) {
            12
        } else if on(fl.yellow) || on(fl.yellow_caused_it) || on(fl.yellow_overtake) || on(fl.yellow_positions_gained) {
            6
        } else if on(fl.blue) {
            2
        } else if on(fl.black) {
            10
        } else if on(fl.white) {
            3
        } else {
            0
        };
        f64::from(code)
    }

    /// The pause gate: the player is not driving (AI, remote, replay,
    /// unavailable) while the "pause telemetry when not playing" option is on, or the game is paused.
    fn is_gated(&self, pause_when_not_playing: bool) -> bool {
        (pause_when_not_playing && self.control_type != CONTROL_PLAYER) || self.game_paused == 1
    }

    /// Writes the channels.
    fn write(&self, t: &mut Telemetry, names: &RaceRoomCarNames, pause_when_not_playing: bool) {
        let previous = begin_tick(t);
        if self.is_gated(pause_when_not_playing) {
            return;
        }
        let rumble = |surface: i32| if surface == SURFACE_RUMBLE { KERB_RUMBLE } else { 0.0 };
        let [pitch, yaw, roll] = self.orientation;
        let [accel_x, accel_y, accel_z] = self.local_acceleration;
        let [vel_x, vel_y, vel_z] = self.local_velocity;
        // R3E wheel order is front-left, front-right, rear-left, rear-right.
        let [defl_fl, defl_fr, defl_rl, defl_rr] = self.suspension_deflection;
        let [svel_fl, svel_fr, svel_rl, svel_rr] = self.suspension_velocity;
        let [mtrl_fl, mtrl_fr, mtrl_rl, mtrl_rr] = self.tire_on_mtrl;

        t.rpm = truncate_to_int(self.engine_rps * RPS_TO_RPM).unwrap_or(previous.rpm);
        t.max_rpm = truncate_to_int(self.max_engine_rps * RPS_TO_RPM).unwrap_or(previous.max_rpm);
        t.gear = f64::from(self.gear);
        t.speed = round_to_int(self.car_speed).unwrap_or(previous.speed);
        // `car_name` falls back to 0 (no name) for ids missing from the table; `track_loc` always falls back to
        // 0 because the track name bytes are not decoded as text.
        if let Some(name) = names.get(self.model_id) {
            t.vehicle = name.to_owned();
        }
        t.lateral_acceleration = accel_x;
        t.longitudinal_acceleration = -accel_z;
        t.vertical_acceleration = accel_y;
        t.yaw = rad_to_deg(yaw);
        t.roll = rad_to_deg(roll);
        t.pitch = rad_to_deg(pitch);
        t.vertical_velocity = round_6(vel_y);
        t.lateral_velocity = -round_6(vel_x);
        t.longitudinal_velocity = round_6(vel_z);
        t.suspension_travel_lf = round_6(defl_fl);
        t.suspension_travel_lr = round_6(defl_rl);
        t.suspension_travel_rf = round_6(defl_fr);
        t.suspension_travel_rr = round_6(defl_rr);
        t.suspension_velocity_lf = round_6(svel_fl);
        t.suspension_velocity_lr = round_6(svel_rl);
        t.suspension_velocity_rf = round_6(svel_fr);
        t.suspension_velocity_rr = round_6(svel_rr);
        t.oil_temperature = self.engine_oil_temp;
        t.rumble_pitch_lf = rumble(mtrl_fl);
        t.rumble_pitch_rf = rumble(mtrl_fr);
        t.rumble_pitch_lr = rumble(mtrl_rl);
        t.rumble_pitch_rr = rumble(mtrl_rr);
        t.flag = self.flag();
        t.raw_flag = -1.0;
    }
}

/// The RaceRoom listener (key `rre`).
pub struct RaceRoom {
    opener: Box<dyn BlockOpener>,
    /// The kept mapping object.
    handle: KeptMapping,
    pause_when_not_playing: bool,
    pause_reader: Option<super::NativePauseReader>,
    /// The car-name table, filled by [`load_r3e_cars`] in its own thread.
    car_names: Arc<RwLock<RaceRoomCarNames>>,
    frame: Option<RaceRoomFrame>,
}

impl RaceRoom {
    /// Listener reading the bridge mirror of [`RACEROOM_MAPPING`]. `pause_when_not_playing` is the
    /// `APP/pause_telemetry_when_not_playing` setting (default on).
    pub fn new(pause_when_not_playing: bool, car_names: RaceRoomCarNames) -> Self {
        Self::with_opener(Box::new(BridgeMirrors), pause_when_not_playing, car_names)
    }

    /// Listener reading the bridge mirror of [`RACEROOM_MAPPING`] whose car table is loaded in the background:
    /// a thread is
    /// started and the table stays empty until the thread has read the file.
    ///
    /// `plugin_dir` locates the game's data folder through the Steam libraries
    /// with [`R3E_DATA_FILE`]; it answers
    /// `None` when the game was not found (or the lookup failed, which ends the thread). It runs in the thread.
    pub fn with_car_loader(
        pause_when_not_playing: bool,
        plugin_dir: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) -> Self {
        let listener = Self::new(pause_when_not_playing, RaceRoomCarNames::default());
        let table = Arc::clone(&listener.car_names);
        let started = std::thread::Builder::new()
            .name("threadLoadRRECars".to_owned())
            .spawn(move || load_r3e_cars(plugin_dir, &table));
        if let Err(error) = started {
            tracing::error!(%error, "rreListener: threadLoadRRECars could not start");
        }
        listener
    }

    /// Listener reading mappings through `opener`.
    pub fn with_opener(
        opener: Box<dyn BlockOpener>,
        pause_when_not_playing: bool,
        car_names: RaceRoomCarNames,
    ) -> Self {
        RaceRoom {
            opener,
            handle: KeptMapping::new(RACEROOM_MAPPING),
            pause_when_not_playing,
            pause_reader: None,
            car_names: Arc::new(RwLock::new(car_names)),
            frame: None,
        }
    }

    /// Change the compatibility pause value used when no settings reader is installed.
    pub fn set_pause_when_not_playing(&mut self, pause: bool) {
        self.pause_when_not_playing = pause;
    }

    /// Use the current settings at each getter instead of the compatibility bool.
    pub fn set_pause_reader(&mut self, reader: super::NativePauseReader) {
        self.pause_reader = Some(reader);
    }

    /// Replace the car-name table.
    pub fn set_car_names(&mut self, car_names: RaceRoomCarNames) {
        *self.car_names.write().unwrap_or_else(PoisonError::into_inner) = car_names;
    }

    /// The liveness test: the read-only mapping is opened when it is not held
    /// (and kept), a snapshot is taken on every call, and a car must be loaded (`max_engine_rps > 0`,
    /// otherwise the mapping and the snapshot are dropped).
    fn refresh(&mut self) -> bool {
        let Ok(bytes) = self.handle.snapshot_read_only(self.opener.as_mut()) else { return false };
        let frame = RaceRoomFrame::decode(&bytes);
        if frame.max_engine_rps <= 0.0 {
            self.handle.release();
            self.frame = None;
            return false;
        }
        self.frame = Some(frame);
        true
    }
}

impl Source for RaceRoom {
    fn id(&self) -> &'static str {
        "rre"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        use LegacyValue::{Float, Int, Str};
        let pause = super::native_pause(&self.pause_reader, self.pause_when_not_playing)?;
        // Both gates read the shared-memory object before any channel-name branch.
        let f = self.frame.as_ref()?;
        if f.is_gated(pause) {
            return Some(Int(0));
        }
        let value = match name {
            "rpm" => return crate::udp_racing::int_text(f.engine_rps * RPS_TO_RPM).map(Str),
            "max_rpm" => return crate::udp_racing::int_text(f.max_engine_rps * RPS_TO_RPM).map(Str),
            "gear" => return Some(Str(f.gear.to_string())),
            "speed" => return round_to_int(f.car_speed).and_then(crate::udp_racing::int_text).map(Str),
            "car_name" => {
                return Some(
                    self.car_names
                        .read()
                        .unwrap_or_else(PoisonError::into_inner)
                        .native(f.model_id)
                        .cloned()
                        .unwrap_or(Int(0)),
                );
            }
            "track_loc" => return Some(Int(0)),
            "lateral_acceleration" => f.local_acceleration[0],
            "longitudinal_acceleration" => -f.local_acceleration[2],
            "vertical_acceleration" => f.local_acceleration[1],
            "yaw" => rad_to_deg(f.orientation[1]),
            "pitch" => rad_to_deg(f.orientation[0]),
            "roll" => rad_to_deg(f.orientation[2]),
            "vertical_velocity" => round_6(f.local_velocity[1]),
            "lateral_velocity" => -round_6(f.local_velocity[0]),
            "longitudinal_velocity" => round_6(f.local_velocity[2]),
            "suspension_travel_lf" => round_6(f.suspension_deflection[0]),
            "suspension_travel_rf" => round_6(f.suspension_deflection[1]),
            "suspension_travel_lr" => round_6(f.suspension_deflection[2]),
            "suspension_travel_rr" => round_6(f.suspension_deflection[3]),
            "suspension_velocity_lf" => round_6(f.suspension_velocity[0]),
            "suspension_velocity_rf" => round_6(f.suspension_velocity[1]),
            "suspension_velocity_lr" => round_6(f.suspension_velocity[2]),
            "suspension_velocity_rr" => round_6(f.suspension_velocity[3]),
            "oil_temperature" => f.engine_oil_temp,
            "rumble_pitch_lf" | "rumble_pitch_rf" | "rumble_pitch_lr" | "rumble_pitch_rr" => {
                let index = match name {
                    "rumble_pitch_lf" => 0,
                    "rumble_pitch_rf" => 1,
                    "rumble_pitch_lr" => 2,
                    _ => 3,
                };
                return Some(Int(if f.tire_on_mtrl[index] == SURFACE_RUMBLE { 40 } else { 0 }));
            }
            "flag" => return Some(Int(f.flag() as i64)),
            "raw_flag" => return Some(Int(-1)),
            _ => return Some(Int(0)),
        };
        Some(Float(value))
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.native_channel(name).is_none()
    }

    fn read_native(&self, name: &str) -> crate::NativeRead {
        self.native_channel(name).map_or(crate::NativeRead::Raised, crate::NativeRead::Value)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        Ok(self.refresh())
    }

    /// The receive step (always true) plus the channel mapping.
    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        if let Some(frame) = self.frame {
            let names = self.car_names.read().unwrap_or_else(PoisonError::into_inner);
            frame.write(telemetry, &names, self.pause_when_not_playing);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_memory::block_reader::fake::{BlockBuilder, FakeBlocks};

    fn driving_block() -> BlockBuilder {
        let mut b = BlockBuilder::new(RACEROOM_MAPPING.size);
        b.i32(20, 0) // game_paused
            .f64(104, 0.4) // player.local_velocity.x
            .f64(112, -0.1234567) // .y
            .f64(120, 50.0000004) // .z
            .f64(392, 0.01) // suspension_deflection FL
            .f64(400, 0.02) // FR
            .f64(408, 0.03) // RL
            .f64(416, 0.04) // RR
            .f64(424, 0.1) // suspension_velocity FL
            .f64(432, 0.2) // FR
            .f64(440, 0.3) // RL
            .f64(448, 0.4) // RR
            .i32(800, -1) // start_lights
            .bytes(932, &[0xff; 56]) // every flag -1 (unavailable)
            .i32(1268, 1703) // vehicle_info.model_id
            .i32(1388, 0) // control_type player
            .f32(1392, 52.5) // car_speed
            .f32(1396, 600.0) // engine_rps
            .f32(1400, 900.0) // max_engine_rps
            .i32(1408, 4) // gear
            .f32(1428, 0.02) // car_orientation.pitch
            .f32(1432, 1.0) // .yaw
            .f32(1436, -0.03) // .roll
            .f32(1440, 2.5) // local_acceleration.x
            .f32(1444, 9.75) // .y
            .f32(1448, -4.0) // .z
            .f32(1484, 105.0) // engine_oil_temp
            .i32(1952, 5) // tire_on_mtrl FL rumble
            .i32(1956, 1)
            .i32(1960, 1)
            .i32(1964, 5); // RR rumble
        b
    }

    fn names() -> RaceRoomCarNames {
        RaceRoomCarNames::parse(r#"{"cars": {"1703": {"Name": "BMW M4 GT3", "Class": 1}}}"#)
    }

    fn listener(blocks: &FakeBlocks, pause: bool) -> RaceRoom {
        RaceRoom::with_opener(Box::new(blocks.clone()), pause, names())
    }

    fn poll_block(block: Vec<u8>, pause: bool) -> Telemetry {
        let blocks = FakeBlocks::default();
        blocks.set(RACEROOM_MAPPING, block);
        let mut l = listener(&blocks, pause);
        assert!(l.is_running().unwrap());
        let mut t = Telemetry::off();
        t.location = "kept?".into();
        assert!(l.poll(&mut t).unwrap());
        t
    }

    #[test]
    fn get_channel_maps_the_block() {
        let t = poll_block(driving_block().build(), true);
        assert_eq!(t.rpm, (600.0 * RPS_TO_RPM).trunc());
        assert_eq!(t.max_rpm, (900.0 * RPS_TO_RPM).trunc());
        assert_eq!(t.gear, 4.0);
        assert_eq!(t.speed, 52.0);
        assert_eq!(t.vehicle, "BMW M4 GT3");
        assert_eq!(t.location, "", "track_loc always falls back to 0");
        assert_eq!(t.lateral_acceleration, 2.5);
        assert_eq!(t.longitudinal_acceleration, 4.0);
        assert_eq!(t.vertical_acceleration, 9.75);
        assert_eq!(t.yaw, rad_to_deg(1.0));
        assert_eq!(t.roll, rad_to_deg(f64::from(-0.03f32)));
        assert_eq!(t.pitch, rad_to_deg(f64::from(0.02f32)));
        assert_eq!(t.vertical_velocity, -0.123457);
        assert_eq!(t.lateral_velocity, -0.4);
        assert_eq!(t.longitudinal_velocity, 50.0);
        assert_eq!(
            [t.suspension_travel_lf, t.suspension_travel_rf, t.suspension_travel_lr, t.suspension_travel_rr],
            [0.01, 0.02, 0.03, 0.04]
        );
        assert_eq!(
            [t.suspension_velocity_lf, t.suspension_velocity_rf, t.suspension_velocity_lr, t.suspension_velocity_rr],
            [0.1, 0.2, 0.3, 0.4]
        );
        assert_eq!(t.oil_temperature, 105.0);
        assert_eq!(
            [t.rumble_pitch_lf, t.rumble_pitch_rf, t.rumble_pitch_lr, t.rumble_pitch_rr],
            [40.0, 0.0, 0.0, 40.0]
        );
        assert_eq!(t.flag, 0.0);
        assert_eq!(t.raw_flag, -1.0);
        assert_eq!(t.water_temperature, 0.0);
    }
}
