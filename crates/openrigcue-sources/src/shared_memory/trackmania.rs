//! TrackMania 2 / TrackMania Turbo: the ManiaPlanet engine's `ManiaPlanet_Telemetry` map (listener key
//! `trackmania`).

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::block_reader::{BlockOpener, BridgeMirrors, Fields, KeptMapping, MappingSpec};
use super::listener_channels::begin_tick;
use super::python_numeric::rad_to_deg;
use crate::udp_flight::python::fold_roll;
use crate::udp_flight::{AngularRates, FlightSource};
use crate::{Source, SourceError};

/// Name and size (the `STelemetry` structure, 4-byte packing) of the map.
const MAP: MappingSpec = MappingSpec { name: "ManiaPlanet_Telemetry", size: 1396 };

/// Byte offsets in `STelemetry`.
const GAME_STATE: usize = 0x2c;
const VELOCITY_Y: usize = 0x478 + 4;
const ENGINE_RPM: usize = 0x4bc;
const ENGINE_GEAR: usize = 0x4c0;
const WHEELS_SLIDING: usize = 0x4dc;
const WHEELS_DAMPER_LEN: usize = 0x4ec;
const SPEED_METER: usize = 0x508;
const EULER: usize = 0x540;

/// `EGameState` value of a race in progress.
const STATE_RUNNING: i32 = 2;

/// The fields the listener reads, in the game's wheel order (the SDK's FL, FR, RR, RL).
#[derive(Debug, Clone, PartialEq)]
struct ManiaFrame {
    game_state: i32,
    vertical_velocity: f64,
    engine_rpm: f64,
    gear: i32,
    wheel_sliding: [i32; 4],
    damper_len: [f64; 4],
    speed_meter: i32,
    euler: [f64; 3],
}

impl ManiaFrame {
    fn parse(bytes: &[u8]) -> Self {
        let fields = Fields(bytes);
        ManiaFrame {
            game_state: fields.i32(GAME_STATE),
            vertical_velocity: fields.f32(VELOCITY_Y),
            engine_rpm: fields.f32(ENGINE_RPM),
            gear: fields.i32(ENGINE_GEAR),
            wheel_sliding: std::array::from_fn(|i| fields.i32(WHEELS_SLIDING + 4 * i)),
            damper_len: std::array::from_fn(|i| fields.f32(WHEELS_DAMPER_LEN + 4 * i)),
            speed_meter: fields.i32(SPEED_METER),
            euler: std::array::from_fn(|i| fields.f32(EULER + 4 * i)),
        }
    }
}

/// `deg(a)` reduced to one turn the way the listener does it: `(d/360 - round(d/360)) * 360`, then folded into
/// ±180. `None` where the rounding fails (NaN, infinity): the read fails, and the dispatcher
/// stores 0 for a failed yaw / pitch / roll read.
fn wrapped_degrees(radians: f64) -> Option<f64> {
    let turns = rad_to_deg(radians) / 360.0;
    if !turns.is_finite() {
        return None;
    }
    let rounded = turns.round_ties_even();
    // The rounded value is an integer: even a rounded -0.0 becomes positive zero.
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    let mut angle = (turns - rounded) * 360.0;
    if angle > 180.0 {
        angle -= 360.0;
    } else if angle < -180.0 {
        angle += 360.0;
    }
    Some(angle)
}

/// The TrackMania listener.
pub struct TrackMania<O: BlockOpener = BridgeMirrors> {
    opener: O,
    /// The mapping object: re-made by every liveness test and kept until the next.
    handle: KeptMapping,
    latest: Option<ManiaFrame>,
}

impl TrackMania<BridgeMirrors> {
    pub fn new() -> Self {
        Self::with_opener(BridgeMirrors)
    }
}

impl Default for TrackMania<BridgeMirrors> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: BlockOpener> TrackMania<O> {
    pub fn with_opener(opener: O) -> Self {
        TrackMania { opener, handle: KeptMapping::new(MAP), latest: None }
    }

    fn check_with(&mut self, print: impl FnOnce(String)) -> bool {
        let bytes = match self.handle.remake(&mut self.opener) {
            Ok(bytes) => bytes,
            Err(error) => {
                // A failure is printed after "error".
                print(format!("error {}", crate::printed::os_error(&error)));
                return false;
            }
        };
        let frame = ManiaFrame::parse(&bytes);
        let running = frame.game_state == STATE_RUNNING;
        self.latest = Some(frame);
        running
    }

    /// Writes every channel the listener answers; all others read 0.
    fn write_channels(frame: &ManiaFrame, t: &mut Telemetry) {
        begin_tick(t);
        t.rpm = frame.engine_rpm;
        t.max_rpm = 10000.0;
        t.gear = f64::from(frame.gear);
        // The game's own speedometer value, km/h, passed through unconverted.
        t.speed = f64::from(frame.speed_meter);
        t.yaw = wrapped_degrees(frame.euler[0]).unwrap_or(0.0);
        t.roll = wrapped_degrees(frame.euler[2]).map_or(0.0, |roll| fold_roll(-roll));
        t.pitch = wrapped_degrees(frame.euler[1]).map_or(0.0, fold_roll);
        t.vertical_velocity = frame.vertical_velocity;
        // Left/right swapped against the SDK order: lf <- 1, rf <- 0, lr <- 3, rr <- 2.
        let slip = |i: usize| if frame.wheel_sliding[i] == 1 { 4.0 } else { 0.0 };
        t.wheel_slip_lf = slip(1);
        t.wheel_slip_rf = slip(0);
        t.wheel_slip_lr = slip(3);
        t.wheel_slip_rr = slip(2);
        t.suspension_travel_lf = frame.damper_len[1] / 10.0;
        t.suspension_travel_rf = frame.damper_len[0] / 10.0;
        t.suspension_travel_lr = frame.damper_len[3] / 10.0;
        t.suspension_travel_rr = frame.damper_len[2] / 10.0;
    }
}

impl<O: BlockOpener> Source for TrackMania<O> {
    fn id(&self) -> &'static str {
        "trackmania"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        use LegacyValue::{Float, Int};
        let f = self.latest.as_ref();
        let value = match name {
            "rpm" => f?.engine_rpm,
            "max_rpm" => return Some(Int(10000)),
            "gear" => return Some(Int(i64::from(f?.gear))),
            "speed" => return Some(Int(i64::from(f?.speed_meter))),
            "yaw" => wrapped_degrees(f?.euler[0])?,
            "pitch" => fold_roll(wrapped_degrees(f?.euler[1])?),
            "roll" => fold_roll(-wrapped_degrees(f?.euler[2])?),
            "vertical_velocity" => f?.vertical_velocity,
            "wheel_slip_lf" | "wheel_slip_rf" | "wheel_slip_lr" | "wheel_slip_rr" => {
                let i = match name {
                    "wheel_slip_lf" => 1,
                    "wheel_slip_rf" => 0,
                    "wheel_slip_lr" => 3,
                    _ => 2,
                };
                return Some(Int(if f?.wheel_sliding[i] == 1 { 4 } else { 0 }));
            }
            "suspension_travel_lf" | "suspension_travel_rf" | "suspension_travel_lr" | "suspension_travel_rr" => {
                let i = match name {
                    "suspension_travel_lf" => 1,
                    "suspension_travel_rf" => 0,
                    "suspension_travel_lr" => 3,
                    _ => 2,
                };
                f?.damper_len[i] / 10.0
            }
            _ => return Some(Int(0)),
        };
        Some(Float(value))
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.native_channel(name).is_none()
    }

    /// The liveness test: a fresh snapshot of the map; running while `egame_state == 2`.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        Ok(self.check_with(crate::printed::line))
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    /// Numeric compatibility view of the last snapshot.
    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        if let Some(frame) = &self.latest {
            Self::write_channels(frame, telemetry);
        }
        Ok(true)
    }
}

impl<O: BlockOpener> FlightSource for TrackMania<O> {
    /// The rate names read 0.
    fn angular_rates(&self) -> AngularRates {
        AngularRates::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_memory::block_reader::fake::FakeBlocks;

    fn map_bytes(build: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut bytes = vec![0u8; MAP.size];
        build(&mut bytes);
        bytes
    }

    fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_f32(bytes: &mut [u8], offset: usize, value: f32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn source_with(bytes: Vec<u8>) -> TrackMania<FakeBlocks> {
        let blocks = FakeBlocks::default();
        blocks.set(MAP, bytes);
        TrackMania::with_opener(blocks)
    }

    /// Channels: field mapping, wheel swap, /10 dampers, 10000 max rpm, other channels 0.
    #[test]
    fn get_channel_mapping() {
        let bytes = map_bytes(|b| {
            put_i32(b, GAME_STATE, 2);
            put_f32(b, VELOCITY_Y, -1.5);
            put_f32(b, ENGINE_RPM, 6500.0);
            put_i32(b, ENGINE_GEAR, 3);
            put_i32(b, WHEELS_SLIDING, 1);
            put_i32(b, WHEELS_SLIDING + 12, 1);
            for (i, len) in [0.1f32, 0.2, 0.3, 0.4].into_iter().enumerate() {
                put_f32(b, WHEELS_DAMPER_LEN + 4 * i, len);
            }
            put_i32(b, SPEED_METER, 187);
        });
        let mut source = source_with(bytes);
        assert!(source.is_running().unwrap());
        let mut t = Telemetry::off();
        t.lap = 9.0;
        assert!(source.poll(&mut t).unwrap());
        assert_eq!((t.rpm, t.max_rpm, t.gear, t.speed), (6500.0, 10000.0, 3.0, 187.0));
        assert_eq!(t.vertical_velocity, -1.5);
        assert_eq!((t.wheel_slip_lf, t.wheel_slip_rf, t.wheel_slip_lr, t.wheel_slip_rr), (0.0, 4.0, 4.0, 0.0));
        assert_eq!(t.suspension_travel_lf, f64::from(0.2f32) / 10.0);
        assert_eq!(t.suspension_travel_rf, f64::from(0.1f32) / 10.0);
        assert_eq!(t.suspension_travel_lr, f64::from(0.4f32) / 10.0);
        assert_eq!(t.suspension_travel_rr, f64::from(0.3f32) / 10.0);
        assert_eq!(t.lap, 0.0);
    }
}
