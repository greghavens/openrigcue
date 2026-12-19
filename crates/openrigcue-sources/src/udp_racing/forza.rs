//! Forza Motorsport 7 / Forza Motorsport (2023) and Forza Horizon 4/5/6 "Data Out" (listener `forza`).
//!
//! The packet kind is told by its length only: 311 bytes (FM7 "Car Dash"), 331 (FM 2023, the trailing 20
//! bytes are ignored) or 324 (Forza Horizon, the trailing byte is ignored and 12 unknown bytes sit before the
//! dash block).

mod cars;

use std::collections::BTreeSet;
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::Telemetry;

use super::forward::Forwarder;
use super::parameters::GameErrors;
pub use super::socket::ListenerSettings;
use super::socket::{socket_creation_failed, ImportedPort};
use super::support::channels::{publish_speed_unreadable, zero_listener_channels};
use super::support::net::{Endpoint, Network, SystemNetwork};
use super::support::pymath::{int_text, rad_to_deg, round_to, trunc};
use super::support::wire::{Fields, Short};
use super::unhandled::DispatcherEnds;
use crate::{Source, SourceError};

/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 10001;
const RECEIVE_SIZE: usize = 336;
const RECEIVE_TIMEOUT: Duration = Duration::from_millis(200);

const MOTORSPORT_LEN: usize = 311;
const MOTORSPORT_2023_LEN: usize = 331;
const HORIZON_LEN: usize = 324;
/// Extra bytes of the Horizon layout between the sled block and the dash block.
const HORIZON_SHIFT: usize = 12;

/// Front-left, front-right, rear-left, rear-right.
type Corners = [f64; 4];

/// The fields of the Motorsport and Horizon packets that the listener uses.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ForzaPacket {
    is_race_on: i32,
    engine_max_rpm: f64,
    current_engine_rpm: f64,
    acceleration: [f64; 3],
    velocity: [f64; 3],
    yaw: f64,
    pitch: f64,
    roll: f64,
    tire_slip_ratio: Corners,
    wheel_on_rumble_strip: Corners,
    suspension_travel_meters: Corners,
    car_ordinal: i32,
    speed: f64,
    fuel: f64,
    gear: u8,
}

fn corners(f: &Fields, offset: usize) -> Result<Corners, Short> {
    Ok([f.f32(offset)?, f.f32(offset + 4)?, f.f32(offset + 8)?, f.f32(offset + 12)?])
}

impl ForzaPacket {
    /// Decodes the fields in use from a Motorsport packet (`dash_shift` 0) or
    /// a Horizon packet (`dash_shift` 12).
    fn parse(data: &[u8], dash_shift: usize) -> Result<Self, Short> {
        let f = Fields::new(data);
        Ok(ForzaPacket {
            is_race_on: f.i32(0)?,
            engine_max_rpm: f.f32(8)?,
            current_engine_rpm: f.f32(16)?,
            acceleration: [f.f32(20)?, f.f32(24)?, f.f32(28)?],
            velocity: [f.f32(32)?, f.f32(36)?, f.f32(40)?],
            yaw: f.f32(56)?,
            pitch: f.f32(60)?,
            roll: f.f32(64)?,
            tire_slip_ratio: corners(&f, 84)?,
            wheel_on_rumble_strip: corners(&f, 116)?,
            suspension_travel_meters: corners(&f, 196)?,
            car_ordinal: f.i32(212)?,
            speed: f.f32(244 + dash_shift)?,
            fuel: f.f32(276 + dash_shift)?,
            gear: f.u8(307 + dash_shift)?,
        })
    }

    /// Chooses the packet kind by the datagram's length.
    fn from_datagram(data: &[u8]) -> Option<Self> {
        match data.len() {
            MOTORSPORT_LEN | MOTORSPORT_2023_LEN => Self::parse(&data[..MOTORSPORT_LEN], 0).ok(),
            HORIZON_LEN => Self::parse(&data[..HORIZON_LEN - 1], HORIZON_SHIFT).ok(),
            _ => None,
        }
    }
}

/// The Forza listener.
pub struct ForzaSource {
    settings: ListenerSettings,
    imported_port: Option<ImportedPort>,
    net: Box<dyn Network>,
    forwarder: Forwarder,
    datagram: Option<Vec<u8>>,
    packet: Option<ForzaPacket>,
    game_errors: GameErrors,
}

impl ForzaSource {
    pub fn new(settings: ListenerSettings) -> Self {
        Self::with_network(settings, Box::new(SystemNetwork))
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let forwarder = Forwarder::default();
        ForzaSource {
            settings,
            imported_port: None,
            net,
            forwarder,
            datagram: None,
            packet: None,
            game_errors: GameErrors::default(),
        }
    }

    /// Keep the configured port as an integer until socket creation and bind validation.
    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_imported_network(port, Box::new(SystemNetwork))
    }

    fn with_imported_network(port: ImportedPort, net: Box<dyn Network>) -> Self {
        Self { imported_port: Some(port), ..Self::with_network(ListenerSettings::with_port(0), net) }
    }

    /// The error texts this listener contributes to the game errors.
    pub fn game_errors(&self) -> &BTreeSet<String> {
        self.game_errors.messages()
    }

    /// The liveness test: one datagram on a fresh socket, accepted by length. Creation failure only
    /// answers false; a bind or timeout-setting failure records game errors, and receive failure answers false.
    fn receive(&mut self) -> bool {
        let endpoint = Endpoint::any(self.settings.port, RECEIVE_TIMEOUT);
        let socket = match self.imported_port {
            Some(port) => self.net.bind_imported(&endpoint, port),
            None => self.net.bind(&endpoint),
        };
        let mut socket = match socket {
            Ok(socket) => socket,
            Err(e) => {
                if !socket_creation_failed(&e) {
                    self.game_errors.record(&e);
                }
                return false;
            }
        };
        match socket.receive(RECEIVE_SIZE) {
            Ok((data, _)) => {
                self.forwarder.forward(&data);
                let accepted = matches!(data.len(), MOTORSPORT_LEN | HORIZON_LEN | MOTORSPORT_2023_LEN);
                self.datagram = Some(data);
                accepted
            }
            Err(e) => {
                tracing::debug!("forza: {e}");
                false
            }
        }
    }

    /// Writes every channel the dispatcher reads. Before the first packet
    /// there is nothing to read, so every read fails; where a NaN or infinite speed has no integer value the
    /// tick ends after `lateral_velocity` (both [`publish_speed_unreadable`]). Where the rpm or max
    /// rpm has no integer value, the dispatcher keeps the previous value (registry default `None`).
    fn write_channels(&self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        let Some(p) = self.packet else {
            return publish_speed_unreadable(t, None, 0.0);
        };
        let vehicle = cars::name(i64::from(p.car_ordinal)).unwrap_or_else(|| p.car_ordinal.to_string());
        let lateral_velocity = round_to(p.velocity[0], 6);
        let Some(speed) = trunc(p.speed) else {
            return publish_speed_unreadable(t, Some(vehicle), lateral_velocity);
        };
        let (rpm, max_rpm) = (t.rpm, t.max_rpm);
        zero_listener_channels(t);
        t.rpm = trunc(p.current_engine_rpm).unwrap_or(rpm);
        t.max_rpm = trunc(p.engine_max_rpm).unwrap_or(max_rpm);
        t.gear = f64::from(p.gear);
        t.speed = speed;
        t.vehicle = vehicle;
        let [fl, fr, rl, rr] = p.tire_slip_ratio;
        (t.wheel_slip_lf, t.wheel_slip_rf, t.wheel_slip_lr, t.wheel_slip_rr) = (fl.abs(), fr.abs(), rl.abs(), rr.abs());
        let [fl, fr, rl, rr] = p.suspension_travel_meters;
        (t.suspension_travel_lf, t.suspension_travel_rf, t.suspension_travel_lr, t.suspension_travel_rr) =
            (fl / 10.0, fr / 10.0, rl / 10.0, rr / 10.0);
        t.lateral_acceleration = -round_to(p.acceleration[0], 6);
        t.vertical_acceleration = round_to(p.acceleration[1], 6);
        t.longitudinal_acceleration = round_to(p.acceleration[2], 6);
        t.yaw = rad_to_deg(p.yaw);
        t.roll = -rad_to_deg(p.roll);
        t.pitch = -rad_to_deg(p.pitch);
        t.lateral_velocity = lateral_velocity;
        t.vertical_velocity = round_to(p.velocity[1], 6);
        t.longitudinal_velocity = round_to(p.velocity[2], 6);
        t.fuel_level = p.fuel * 100.0;
        let rumble = |x: f64| if x > 0.0 { 40.0 } else { 0.0 };
        let [fl, fr, rl, rr] = p.wheel_on_rumble_strip;
        (t.rumble_pitch_lf, t.rumble_pitch_rf, t.rumble_pitch_lr, t.rumble_pitch_rr) =
            (rumble(fl), rumble(fr), rumble(rl), rumble(rr));
        Ok(())
    }
}

impl Source for ForzaSource {
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        if name == "car_name" {
            let ordinal = i64::from(self.packet?.car_ordinal);
            return Some(cars::name(ordinal).map_or(LegacyValue::Int(ordinal), LegacyValue::Str));
        }
        if name == "track_loc" {
            return Some(LegacyValue::Int(0));
        }
        if !Telemetry::CHANNELS.contains(&name) && !matches!(name, "yaw_rate" | "pitch_rate" | "roll_rate") {
            return None;
        }
        let uses_packet = matches!(
            name,
            "rpm"
                | "max_rpm"
                | "gear"
                | "speed"
                | "wheel_slip_lf"
                | "wheel_slip_rf"
                | "wheel_slip_lr"
                | "wheel_slip_rr"
                | "suspension_travel_lf"
                | "suspension_travel_rf"
                | "suspension_travel_lr"
                | "suspension_travel_rr"
                | "lateral_acceleration"
                | "vertical_acceleration"
                | "longitudinal_acceleration"
                | "yaw"
                | "roll"
                | "pitch"
                | "lateral_velocity"
                | "vertical_velocity"
                | "longitudinal_velocity"
                | "fuel_level"
                | "rumble_pitch_lf"
                | "rumble_pitch_rf"
                | "rumble_pitch_lr"
                | "rumble_pitch_rr"
        );
        if !uses_packet {
            return Some(LegacyValue::Int(0));
        }
        let packet = self.packet?;
        let integer_text = |value| int_text(value).map(LegacyValue::Str);
        let integer = |value| {
            trunc(value).map(|value| {
                if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value) {
                    LegacyValue::Int(value as i64)
                } else {
                    // The shared model keeps wider finite integers in its compatibility number view.
                    LegacyValue::Float(value)
                }
            })
        };
        let rumble = |value| LegacyValue::Int(if value > 0.0 { 40 } else { 0 });
        Some(match name {
            "rpm" => return integer_text(packet.current_engine_rpm),
            "max_rpm" => return integer_text(packet.engine_max_rpm),
            "gear" => LegacyValue::Str(packet.gear.to_string()),
            "speed" => return integer(packet.speed),
            "wheel_slip_lf" => LegacyValue::Float(packet.tire_slip_ratio[0].abs()),
            "wheel_slip_rf" => LegacyValue::Float(packet.tire_slip_ratio[1].abs()),
            "wheel_slip_lr" => LegacyValue::Float(packet.tire_slip_ratio[2].abs()),
            "wheel_slip_rr" => LegacyValue::Float(packet.tire_slip_ratio[3].abs()),
            "suspension_travel_lf" => LegacyValue::Float(packet.suspension_travel_meters[0] / 10.0),
            "suspension_travel_rf" => LegacyValue::Float(packet.suspension_travel_meters[1] / 10.0),
            "suspension_travel_lr" => LegacyValue::Float(packet.suspension_travel_meters[2] / 10.0),
            "suspension_travel_rr" => LegacyValue::Float(packet.suspension_travel_meters[3] / 10.0),
            "lateral_acceleration" => LegacyValue::Float(-round_to(packet.acceleration[0], 6)),
            "vertical_acceleration" => LegacyValue::Float(round_to(packet.acceleration[1], 6)),
            "longitudinal_acceleration" => LegacyValue::Float(round_to(packet.acceleration[2], 6)),
            "yaw" => LegacyValue::Float(rad_to_deg(packet.yaw)),
            "roll" => LegacyValue::Float(-rad_to_deg(packet.roll)),
            "pitch" => LegacyValue::Float(-rad_to_deg(packet.pitch)),
            "lateral_velocity" => LegacyValue::Float(round_to(packet.velocity[0], 6)),
            "vertical_velocity" => LegacyValue::Float(round_to(packet.velocity[1], 6)),
            "longitudinal_velocity" => LegacyValue::Float(round_to(packet.velocity[2], 6)),
            "fuel_level" => LegacyValue::Float(packet.fuel * 100.0),
            "rumble_pitch_lf" => rumble(packet.wheel_on_rumble_strip[0]),
            "rumble_pitch_rf" => rumble(packet.wheel_on_rumble_strip[1]),
            "rumble_pitch_lr" => rumble(packet.wheel_on_rumble_strip[2]),
            "rumble_pitch_rr" => rumble(packet.wheel_on_rumble_strip[3]),
            _ => unreachable!("packet channels checked above"),
        })
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        let Some(packet) = self.packet else { return self.native_channel(name).is_none() };
        match name {
            "rpm" => !packet.current_engine_rpm.is_finite(),
            "max_rpm" => !packet.engine_max_rpm.is_finite(),
            "speed" => !packet.speed.is_finite(),
            _ => false,
        }
    }

    fn id(&self) -> &'static str {
        "forza"
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        Ok(self.receive())
    }

    /// The receive step: decode the last datagram; it counts as fresh, and clears the game errors,
    /// only while `is_race_on`.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let decoded = self.datagram.as_deref().and_then(ForzaPacket::from_datagram);
        if let Some(packet) = decoded {
            self.packet = Some(packet);
        }
        let race_on = decoded.is_some_and(|p| p.is_race_on != 0);
        if race_on {
            self.game_errors.clear();
        }
        Ok(race_on)
    }

    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.receive_native(telemetry)?;
        self.write_channels(telemetry)?;
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp_racing::support::net::fake::FakeNetwork;

    fn put(p: &mut [u8], off: usize, v: f32) {
        p[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// A "Car Dash" packet in the Data Out layout.
    fn packet(len: usize, shift: usize) -> Vec<u8> {
        let mut p = vec![0u8; len];
        p[0..4].copy_from_slice(&1i32.to_le_bytes());
        put(&mut p, 8, 8000.0);
        put(&mut p, 16, 4321.9);
        put(&mut p, 20, 1.2345674);
        put(&mut p, 24, -2.5);
        put(&mut p, 28, 3.0);
        put(&mut p, 32, 0.5);
        put(&mut p, 36, 0.25);
        put(&mut p, 40, 30.0);
        put(&mut p, 56, std::f32::consts::PI);
        put(&mut p, 60, 0.0);
        put(&mut p, 64, 0.0);
        put(&mut p, 84, -0.5);
        put(&mut p, 120, 1.0);
        put(&mut p, 196, 0.2);
        p[212..216].copy_from_slice(&2489i32.to_le_bytes());
        put(&mut p, 244 + shift, 30.9);
        put(&mut p, 276 + shift, 0.75);
        p[307 + shift] = 4;
        p
    }

    fn running_source(datagram: &[u8]) -> (ForzaSource, FakeNetwork) {
        let net = FakeNetwork::default();
        let mut s = ForzaSource::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        net.push(DEFAULT_PORT, datagram);
        let _ = s.is_running().unwrap();
        (s, net)
    }

    #[test]
    fn motorsport_channels() {
        // Channels of a Motorsport packet
        let (mut s, _) = running_source(&packet(311, 0));
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.rpm, t.max_rpm, t.gear, t.speed), (4321.0, 8000.0, 4.0, 30.0));
        assert_eq!(t.vehicle, "2016 Abarth 695 Biposto");
        assert_eq!(t.wheel_slip_lf, 0.5);
        assert_eq!(t.suspension_travel_lf, f64::from(0.2f32) / 10.0);
        assert_eq!(t.lateral_acceleration, -1.234567);
        assert_eq!(t.vertical_acceleration, -2.5);
        assert_eq!(t.longitudinal_acceleration, 3.0);
        assert_eq!(t.lateral_velocity, 0.5);
        assert_eq!(t.vertical_velocity, 0.25);
        assert_eq!(t.longitudinal_velocity, 30.0);
        assert!((t.yaw - 180.0).abs() < 1e-4);
        assert_eq!(t.fuel_level, 75.0);
        assert_eq!((t.rumble_pitch_lf, t.rumble_pitch_rf), (0.0, 40.0));
        assert_eq!(t.steering_wheel_angle, 0.0, "unknown channels read 0");
    }

    #[test]
    fn horizon_and_2023_layouts() {
        // Receive step: the first 323 bytes are a Horizon packet; the first 311 of a 331-byte datagram a Motorsport one
        let (mut s, _) = running_source(&packet(324, 12));
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.speed, t.gear, t.fuel_level), (30.0, 4.0, 75.0));
        let (mut s, _) = running_source(&packet(331, 0));
        assert!(s.poll(&mut t).unwrap());
        assert_eq!(t.gear, 4.0);
    }
}
