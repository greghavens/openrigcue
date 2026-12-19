//! Project CARS (listener `projectcars`): the `$pcars$` shared memory.
//!
//! The 8000-byte block is mapped create-or-open and viewed live as a
//! `GameInstance` (7316-byte structure, `SHARED_MEMORY_VERSION` 5 required).

use std::sync::{Mutex, PoisonError};

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::answers::{write_all_raised, write_all_zero, zero_generic_channels, MotionRates, ZERO_NAME};
use super::block_reader::{BlockOpener, BlockReader, Fields, MappingSpec};
use super::pages::LiveMirrors;
use super::pcars::{
    native_channels, rates_without_game, write_common_channels, GameInstance, PcarsKind, GAME_INGAME_PLAYING, LF, LR,
    PCARS1, RF, RR,
};
use super::python_numeric::decode_utf8;
use crate::{NativeRead, Source, SourceError};

/// The `$pcars$` mapping: 8000 bytes (the structure uses the first 7316 bytes).
pub const MAPPING: MappingSpec = MappingSpec { name: "$pcars$", size: 8000 };
/// Every mapping this listener reads.
pub const MAPPINGS: &[MappingSpec] = &[MAPPING];

/// The required `SHARED_MEMORY_VERSION`.
const SHARED_MEMORY_VERSION: u32 = 5;

struct LiveGame {
    view: Box<dyn BlockReader>,
    seen: Vec<u8>,
}

/// Listener `projectcars`.
pub struct ProjectCars<O: BlockOpener = LiveMirrors> {
    opener: O,
    pause_when_not_playing: bool,
    pause_reader: Option<super::NativePauseReader>,
    /// The live view (it keeps its mapping alive), with the bytes it showed when
    /// it was made; `None` once the presence sum dropped it.
    game: Mutex<Option<LiveGame>>,
    rates: MotionRates,
}

impl ProjectCars<LiveMirrors> {
    /// Listener reading the bridge mirror. `pause_when_not_playing` is `APP/pause_telemetry_when_not_playing`.
    pub fn new(pause_when_not_playing: bool) -> Self {
        ProjectCars::with_opener(LiveMirrors, pause_when_not_playing)
    }
}

impl<O: BlockOpener> ProjectCars<O> {
    /// Listener reading the mappings `opener` opens.
    pub fn with_opener(opener: O, pause_when_not_playing: bool) -> Self {
        ProjectCars {
            opener,
            pause_when_not_playing,
            pause_reader: None,
            game: Mutex::new(None),
            rates: MotionRates::ZERO,
        }
    }

    /// Updates `APP/pause_telemetry_when_not_playing`.
    pub fn set_pause_when_not_playing(&mut self, pause: bool) {
        self.pause_when_not_playing = pause;
    }

    pub fn set_pause_reader(&mut self, reader: super::NativePauseReader) {
        self.pause_reader = Some(reader);
    }

    /// The rate channels answered by the last [`Source::poll`]: Project CARS implements none, so they fall through
    /// to `0`, except while there is no view with pausing enabled (the pause gate fails).
    pub fn motion_rates(&self) -> MotionRates {
        self.rates
    }

    fn native_answer(&self, name: &str) -> Option<LegacyValue> {
        let pause = super::native_pause(&self.pause_reader, self.pause_when_not_playing)?;
        let mut held = self.game.lock().unwrap_or_else(PoisonError::into_inner);
        let mut read = || {
            held.as_mut()
                .map(|LiveGame { view, seen }| view.read().map(<[u8]>::to_vec).unwrap_or_else(|_| seen.clone()))
        };
        if pause && (GameInstance { fields: Fields(&read()?), layout: &PCARS1 }).game_state() != GAME_INGAME_PLAYING {
            return Some(LegacyValue::Int(0));
        }
        if name == "flag" {
            let colour = (GameInstance { fields: Fields(&read()?), layout: &PCARS1 }).highest_flag_colour();
            return Some(LegacyValue::Int(if matches!(colour, 3 | 4) {
                3
            } else {
                // The test uses one read of the colour; the fallback reads the field again.
                i64::from((GameInstance { fields: Fields(&read()?), layout: &PCARS1 }).highest_flag_colour())
            }));
        }
        // The GameInstance is a live view: the channel expression reads after the pause check.
        let live = read();
        let game = live.as_ref().map(|bytes| GameInstance { fields: Fields(bytes), layout: &PCARS1 });
        native_channels(game.as_ref(), PcarsKind::ProjectCars, false, name)
    }
}

impl<O: BlockOpener> Source for ProjectCars<O> {
    fn id(&self) -> &'static str {
        "projectcars"
    }

    /// The liveness test: a new create-or-open mapping viewed in place, which fails when
    /// `mVersion != 5` (then the new mapping is dropped, the previous view is kept and the call is false);
    /// otherwise the new view replaces the previous one, and is dropped when `mSpeed + mRpm + mMaxRPM + mGear == 0`.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let Ok(mut live) = self.opener.create_held(MAPPING) else { return Ok(false) };
        let Ok(bytes) = live.read().map(<[u8]>::to_vec) else { return Ok(false) };
        let game = GameInstance { fields: Fields(&bytes), layout: &PCARS1 };
        if game.version() != SHARED_MEMORY_VERSION {
            return Ok(false);
        }
        // The version is validated before the view is assigned. The following presence expression reads the live
        // fields one at a time; a failed read retains this newly assigned view.
        let held = self.game.get_mut().unwrap_or_else(PoisonError::into_inner);
        *held = Some(LiveGame { view: live, seen: bytes });
        let view = &mut held.as_mut().expect("just assigned").view;
        let read = |view: &mut Box<dyn BlockReader>, offset| view.read_range(offset, 4).ok();
        let Some(speed) = read(view, PCARS1.speed) else { return Ok(false) };
        let Some(rpm) = read(view, PCARS1.rpm) else { return Ok(false) };
        let Some(max_rpm) = read(view, PCARS1.max_rpm) else { return Ok(false) };
        let Some(gear) = read(view, PCARS1.gear) else { return Ok(false) };
        let present =
            Fields(&speed).f32(0) + Fields(&rpm).f32(0) + Fields(&max_rpm).f32(0) + f64::from(Fields(&gear).i32(0))
                != 0.0;
        if !present {
            *held = None;
        }
        Ok(present)
    }

    fn receive_native(&mut self, _t: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        self.native_answer(name)
    }

    fn read_native(&self, name: &str) -> NativeRead {
        self.native_answer(name).map_or(NativeRead::Raised, NativeRead::Value)
    }

    /// Channel reads over the live view (the receive step does nothing).
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        self.rates = MotionRates::ZERO;
        let Some(LiveGame { view, seen }) = self.game.get_mut().unwrap_or_else(PoisonError::into_inner) else {
            // No view: with pausing enabled the pause gate's `mGameState` read fails for every channel.
            // Without it, every implemented channel fails except the names, which answer 0, and the
            // channels this listener does not implement fall through to 0 (only the suspension velocities differ
            // from their registry defaults).
            write_all_raised(t);
            self.rates = rates_without_game(self.pause_when_not_playing);
            if !self.pause_when_not_playing {
                t.vehicle = ZERO_NAME.to_owned();
                t.suspension_velocity_lf = 0.0;
                t.suspension_velocity_lr = 0.0;
                t.suspension_velocity_rf = 0.0;
                t.suspension_velocity_rr = 0.0;
            }
            return Ok(true);
        };
        let live = view.read().map(<[u8]>::to_vec).unwrap_or_else(|_| seen.clone());
        let game = GameInstance { fields: Fields(&live), layout: &PCARS1 };
        if self.pause_when_not_playing && game.game_state() != GAME_INGAME_PLAYING {
            write_all_zero(t);
            return Ok(true);
        }
        zero_generic_channels(t);
        write_common_channels(&game, t);
        let vertical = game.local_acceleration(1);
        t.vertical_acceleration = vertical / 10.0;
        // Project CARS has no suspension data: all four corners get the same pseudo travel.
        let pseudo_travel = vertical / 1000.0;
        t.suspension_travel_lf = pseudo_travel;
        t.suspension_travel_lr = pseudo_travel;
        t.suspension_travel_rf = pseudo_travel;
        t.suspension_travel_rr = pseudo_travel;
        t.wheel_slip_lf = game.tyre_slip_speed(LF);
        t.wheel_slip_rf = game.tyre_slip_speed(RF);
        t.wheel_slip_lr = game.tyre_slip_speed(LR);
        t.wheel_slip_rr = game.tyre_slip_speed(RR);
        // A name that cannot be decoded as UTF-8 answers 0.
        t.location = decode_utf8(game.track_location()).unwrap_or_else(|| ZERO_NAME.to_owned());
        t.vehicle = decode_utf8(game.car_name()).unwrap_or_else(|| ZERO_NAME.to_owned());
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::shared_memory::block_reader::fake::FakeBlocks;
    use crate::shared_memory::pcars::test_image::sample;
    use crate::shared_memory::python_numeric::rad_to_deg;

    fn listener(version: u32) -> ProjectCars<FakeBlocks> {
        let pages = FakeBlocks::default();
        pages.set(MAPPING, sample(&PCARS1, 7316, version).build());
        ProjectCars::with_opener(pages, true)
    }

    /// Channels: PC1 mapping including the /10 heave, the shared /1000 pseudo suspension and the 3/4 flag collapse.
    #[test]
    fn get_channel_mapping() {
        let mut pc = listener(5);
        assert!(pc.is_running().unwrap());
        let mut t = Telemetry::off();
        pc.poll(&mut t).unwrap();
        assert_eq!(t.rpm, 6999.0);
        assert_eq!(t.max_rpm, 8000.0);
        assert_eq!(t.gear, 3.0);
        assert_eq!(t.speed, 41.0);
        assert_eq!(t.wheel_slip_lr, f64::from(0.9f32));
        assert_eq!(t.location, "Brands Hatch");
        assert_eq!(t.vehicle, "Formula Renault");
        assert_eq!(t.steering_wheel_angle, -0.5);
        assert_eq!(t.lateral_acceleration, 2.0);
        assert_eq!(t.vertical_acceleration, 0.9);
        assert_eq!(t.suspension_travel_rr, 9.0 / 1000.0);
        assert_eq!(t.longitudinal_acceleration, 3.0);
        assert_eq!(t.vertical_velocity, -0.5);
        assert_eq!(t.longitudinal_velocity, 40.0);
        assert_eq!(t.lateral_velocity, -1.5);
        assert_eq!(t.roll, rad_to_deg(f64::from(0.3f32)));
        assert_eq!(t.pitch, rad_to_deg(f64::from(0.1f32)));
        assert_eq!(t.yaw, rad_to_deg(f64::from(-0.2f32)));
        assert_eq!(t.abs_lock, 1.0);
        assert_eq!(
            (t.rumble_pitch_lf, t.rumble_pitch_rf, t.rumble_pitch_lr, t.rumble_pitch_rr),
            (40.0, 40.0, 40.0, 0.0)
        );
        assert_eq!(t.flag, 3.0);
        assert_eq!(t.raw_flag, 4.0);
        assert_eq!(t.oil_temperature, 95.0);
        assert_eq!(t.fuel_level, 25.0);
        assert_eq!(t.suspension_velocity_lf, 0.0);
        assert_eq!(t.tyre_temperature_lf, 0.0);
    }
}
