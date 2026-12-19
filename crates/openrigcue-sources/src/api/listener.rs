//! The public telemetry API listener: third-party senders on UDP port 33001.

use std::net::Ipv4Addr;
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::Telemetry;

use super::packet::{BasicPacket, FanPacket, Header, MotionPacket};
use crate::udp_flight::python::{is_python_space, round_to, truncate};
use crate::udp_flight::transport::ProbeStage;
use crate::udp_flight::{assign, clear_listener_channels, Decoder, PolledUdpSource};

/// The API listener (`api`).
pub type ApiSource = PolledUdpSource<ApiDecoder>;

/// Version whose channel reads use `wind_direction`, falling back to `right_fan_power`.
const BASIC_VERSION: u32 = 101;
/// Digits `wind_direction` is rounded to where it stands in for a channel.
const WIND_DIRECTION_DIGITS: usize = 6;
/// `rumble_pitch_*` of a wheel on a rumble surface.
const RUMBLE_PITCH: f64 = 40.0;
/// `wheel_terrain` value of a rumble surface.
const RUMBLE_TERRAIN: u32 = 1;

/// The last packet taken in.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiPacket {
    /// Version 101.
    Basic(BasicPacket),
    /// Version 102 or 103.
    Motion(Box<MotionPacket>),
    /// `lla` tag: fan powers sent directly.
    Fans(FanPacket),
}

/// Last packet and the fan-override flag.
#[derive(Debug, Default)]
pub struct ApiDecoder {
    packet: Option<ApiPacket>,
    fan_override: bool,
}

impl ApiDecoder {
    /// Whether the last datagram was an `lla` packet whose fan powers drive the wind fans directly (published
    /// through `speed` = left fan power and, when the packet's version field reads 101, `lateral_acceleration` =
    /// right fan power).
    pub fn fan_override(&self) -> bool {
        self.fan_override
    }

    /// The last packet taken in.
    pub fn packet(&self) -> Option<&ApiPacket> {
        self.packet.as_ref()
    }

    /// Decodes an `api` / `srs` datagram by version; `Ok(None)` for an unknown version (nothing stored).
    fn parse_versioned(version: u32, datagram: &[u8]) -> Result<Option<ApiPacket>, ()> {
        let packet = match version {
            101 => BasicPacket::parse(datagram).map(ApiPacket::Basic),
            102 => MotionPacket::parse_102(datagram).map(|p| ApiPacket::Motion(Box::new(p))),
            103 => MotionPacket::parse_103(datagram).map(|p| ApiPacket::Motion(Box::new(p))),
            _ => return Ok(None),
        };
        packet.map(Some).ok_or(())
    }
}

impl Decoder for ApiDecoder {
    const ID: &'static str = "api";
    const DEFAULT_PORT: u16 = 33001;
    const BIND_IP: Ipv4Addr = Ipv4Addr::UNSPECIFIED;
    const TIMEOUT: Duration = Duration::from_secs(1);
    const MAX_DATAGRAM: usize = 1024;
    const FORWARDS: bool = false;

    fn on_probe_failure(&mut self, stage: ProbeStage, error: &std::io::Error) -> Option<String> {
        match stage {
            ProbeStage::Creation => {
                self.fan_override = false;
                tracing::debug!(target: "App.apiListener.checkStatus", "Socket Error: {error}");
            }
            ProbeStage::Bind => {
                tracing::debug!(target: "App.apiListener.checkStatus", "Bind Error: {error}");
                self.fan_override = false;
            }
            ProbeStage::Receive => self.fan_override = false,
        }
        None
    }
    /// Once a packet is stored, the `rpm`, `max_rpm`, `gear`, `speed` and `lateral_acceleration` reads fail on a
    /// non-finite number that cannot become an integer
    /// and (`lateral_acceleration`) on an `lla` packet of a version other than 101; the dispatcher then keeps the
    /// previous value (registry default `None`). Before the first packet
    /// every channel answers 0, so nothing is held then (see `write`).
    const HELD_CHANNELS: &'static [&'static str] = &["rpm", "max_rpm", "gear", "speed", "lateral_acceleration"];

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        if matches!(name, "game" | "car_name" | "track_loc") {
            let Some(ApiPacket::Motion(packet)) = &self.packet else { return Some(LegacyValue::Int(0)) };
            return Some(if name == "track_loc" {
                LegacyValue::Bytes(packet.location.to_vec())
            } else {
                game_name(&packet.game).map_or(LegacyValue::Int(0), LegacyValue::Str)
            });
        }
        if !Telemetry::CHANNELS.contains(&name) && !matches!(name, "yaw_rate" | "pitch_rate" | "roll_rate") {
            return None;
        }
        let Some(packet) = &self.packet else { return Some(LegacyValue::Int(0)) };
        let integer_text = |value| crate::udp_racing::int_text(value).map(LegacyValue::Str);
        match name {
            "rpm" => return integer_text(packet.rpm()?),
            "max_rpm" => return integer_text(packet.max_rpm()?),
            "gear" => return Some(LegacyValue::Str(packet.gear().to_string())),
            "speed" => return integer_text(packet.speed()?),
            "lateral_acceleration" => return Some(LegacyValue::Float(packet.lateral_acceleration()?)),
            "steering_wheel_angle" => {
                return match packet {
                    ApiPacket::Fans(packet) if packet.version == 103 => Some(LegacyValue::Int(0)),
                    ApiPacket::Fans(packet) if packet.version != BASIC_VERSION => None,
                    _ => Some(LegacyValue::Float(packet.steering_wheel_angle())),
                }
            }
            _ => {}
        }
        let ApiPacket::Motion(packet) = packet else { return Some(LegacyValue::Int(0)) };
        Some(match name {
            "pitch" => LegacyValue::Float(f64::from(packet.pitch)),
            "roll" => LegacyValue::Float(f64::from(packet.roll)),
            "yaw" => LegacyValue::Float(f64::from(packet.yaw)),
            "vertical_acceleration" => LegacyValue::Float(f64::from(packet.vertical_acceleration)),
            "longitudinal_acceleration" => LegacyValue::Float(f64::from(packet.longitudinal_acceleration)),
            "lateral_velocity" => LegacyValue::Float(f64::from(packet.lateral_velocity)),
            "longitudinal_velocity" => {
                packet.longitudinal_velocity.map_or(LegacyValue::Int(0), |value| LegacyValue::Float(f64::from(value)))
            }
            "suspension_travel_lf" => LegacyValue::Float(f64::from(packet.suspension_travel[0])),
            "suspension_travel_rf" => LegacyValue::Float(f64::from(packet.suspension_travel[1])),
            "suspension_travel_lr" => LegacyValue::Float(f64::from(packet.suspension_travel[2])),
            "suspension_travel_rr" => LegacyValue::Float(f64::from(packet.suspension_travel[3])),
            "rumble_pitch_lf" => LegacyValue::Int(if packet.wheel_terrain[0] == RUMBLE_TERRAIN { 40 } else { 0 }),
            "rumble_pitch_rf" => LegacyValue::Int(if packet.wheel_terrain[1] == RUMBLE_TERRAIN { 40 } else { 0 }),
            "rumble_pitch_lr" => LegacyValue::Int(if packet.wheel_terrain[2] == RUMBLE_TERRAIN { 40 } else { 0 }),
            "rumble_pitch_rr" => LegacyValue::Int(if packet.wheel_terrain[3] == RUMBLE_TERRAIN { 40 } else { 0 }),
            _ => LegacyValue::Int(0),
        })
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        let Some(packet) = &self.packet else { return false };
        match name {
            "rpm" => packet.rpm().is_none(),
            "max_rpm" => packet.max_rpm().is_none(),
            "speed" => packet.speed().is_none(),
            "lateral_acceleration" => packet.lateral_acceleration().is_none(),
            "steering_wheel_angle" => {
                matches!(packet, ApiPacket::Fans(packet) if !matches!(packet.version, BASIC_VERSION | 103))
            }
            _ => false,
        }
    }

    /// Takes in the newest datagram.
    fn decode(&mut self, datagram: &[u8]) -> bool {
        let Some(header) = Header::parse(datagram) else {
            tracing::debug!("Header Error: datagram shorter than the header");
            self.fan_override = false;
            return false;
        };
        match std::str::from_utf8(&header.tag) {
            Ok("api" | "srs") => match Self::parse_versioned(header.version, datagram) {
                Ok(packet) => {
                    let stored = packet.is_some();
                    if let Some(packet) = packet {
                        self.packet = Some(packet);
                    }
                    self.fan_override = false;
                    stored
                }
                Err(()) => {
                    tracing::debug!(version = header.version, len = datagram.len(), "Failed to parse packet");
                    self.fan_override = false;
                    false
                }
            },
            Ok("lla") => match FanPacket::parse(datagram) {
                Some(packet) => {
                    self.packet = Some(ApiPacket::Fans(packet));
                    self.fan_override = true;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// A failed liveness test (bind error or nothing within 1 s) clears the fan override.
    fn on_silence(&mut self) {
        self.fan_override = false;
    }

    /// The `speed` read: the packet's speed as an integer, falling back to the left fan power as an integer.
    /// A non-finite speed (an `api`/`srs` packet has no
    /// left fan power) or a non-finite `lla` fan power makes the read fail.
    fn speed_raises(&self) -> bool {
        self.packet.as_ref().is_some_and(|packet| packet.speed().is_none())
    }

    /// Writes every channel. Before the first packet each channel read answers 0
    /// without failing, so every channel, held ones included, reads 0 and vehicle and location are cleared.
    fn write(&self, t: &mut Telemetry) {
        let Some(packet) = &self.packet else {
            clear_listener_channels(t);
            return;
        };
        assign(&mut t.rpm, packet.rpm());
        assign(&mut t.max_rpm, packet.max_rpm());
        t.gear = f64::from(packet.gear());
        assign(&mut t.speed, packet.speed());
        assign(&mut t.lateral_acceleration, packet.lateral_acceleration());
        t.steering_wheel_angle = packet.steering_wheel_angle();
        if let ApiPacket::Motion(m) = packet {
            t.pitch = f64::from(m.pitch);
            t.roll = f64::from(m.roll);
            t.yaw = f64::from(m.yaw);
            t.vertical_acceleration = f64::from(m.vertical_acceleration);
            t.longitudinal_acceleration = f64::from(m.longitudinal_acceleration);
            t.lateral_velocity = f64::from(m.lateral_velocity);
            assign(&mut t.longitudinal_velocity, m.longitudinal_velocity.map(f64::from));
            let [lf, rf, lr, rr] = m.suspension_travel.map(f64::from);
            (t.suspension_travel_lf, t.suspension_travel_rf, t.suspension_travel_lr, t.suspension_travel_rr) =
                (lf, rf, lr, rr);
            let [lf, rf, lr, rr] = m.wheel_terrain.map(rumble_pitch);
            (t.rumble_pitch_lf, t.rumble_pitch_rf, t.rumble_pitch_lr, t.rumble_pitch_rr) = (lf, rf, lr, rr);
            if let Some(game) = game_name(&m.game) {
                t.vehicle = game;
            }
            t.location = python_bytes_str(&m.location);
        }
    }
}

fn rumble_pitch(terrain: u32) -> f64 {
    if terrain == RUMBLE_TERRAIN {
        RUMBLE_PITCH
    } else {
        0.0
    }
}

/// The vehicle name (`car_name`): the game field decoded as UTF-8, stripped of surrounding whitespace and of
/// trailing NULs. `None` for invalid UTF-8 (no vehicle).
fn game_name(field: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(field).ok()?;
    Some(text.trim_matches(is_python_space).trim_end_matches('\0').to_owned())
}

/// The `track_loc` channel is the raw 50-byte location field (NUL padding
/// included, not decoded); `Telemetry::location` holds
/// its printed byte-string form, the text every reader of `location` gets
/// (for example `b'Spa\x00\x00…'`).
fn python_bytes_str(field: &[u8]) -> String {
    let quote = if field.contains(&b'\'') && !field.contains(&b'"') { '"' } else { '\'' };
    let mut text = String::with_capacity(field.len() + 3);
    text.push('b');
    text.push(quote);
    for &byte in field {
        match byte {
            b'\\' => text.push_str("\\\\"),
            b'\t' => text.push_str("\\t"),
            b'\n' => text.push_str("\\n"),
            b'\r' => text.push_str("\\r"),
            _ if char::from(byte) == quote => {
                text.push('\\');
                text.push(quote);
            }
            0x20..=0x7e => text.push(char::from(byte)),
            _ => text.push_str(&format!("\\x{byte:02x}")),
        }
    }
    text.push(quote);
    text
}

/// `x` truncated to an integer; `None` where it has no integer value (NaN, infinity).
fn whole(value: f32) -> Option<f64> {
    truncate(f64::from(value))
}

impl ApiPacket {
    /// The `rpm` read: rpm as an integer; `None` where that fails.
    fn rpm(&self) -> Option<f64> {
        whole(match self {
            ApiPacket::Basic(p) => p.rpm,
            ApiPacket::Motion(p) => p.rpm,
            ApiPacket::Fans(p) => p.rpm,
        })
    }

    /// The `max_rpm` read: maximum rpm as an integer; `None` where that fails.
    fn max_rpm(&self) -> Option<f64> {
        whole(match self {
            ApiPacket::Basic(p) => p.max_rpm,
            ApiPacket::Motion(p) => p.max_rpm,
            ApiPacket::Fans(p) => p.max_rpm,
        })
    }

    /// The `gear` read.
    fn gear(&self) -> i32 {
        match self {
            ApiPacket::Basic(p) => p.gear,
            ApiPacket::Motion(p) => p.gear,
            ApiPacket::Fans(p) => p.gear,
        }
    }

    /// The `speed` read: speed as an integer, falling back to
    /// the left fan power, which only an `lla` packet has; `None` where both fail.
    fn speed(&self) -> Option<f64> {
        match self {
            ApiPacket::Basic(p) => whole(p.speed),
            ApiPacket::Motion(p) => whole(p.speed),
            ApiPacket::Fans(p) => whole(p.left_fan_power),
        }
    }

    /// The `lateral_acceleration` read. Version 101: wind direction
    /// rounded to 6 digits; 102/103: lateral acceleration; `lla`: right fan power when its version field reads
    /// 101 (the missing wind direction falls back to it), otherwise `None` (the packet has no lateral
    /// acceleration). Only the version decides, not the packet tag.
    fn lateral_acceleration(&self) -> Option<f64> {
        match self {
            ApiPacket::Basic(p) => Some(round_to(f64::from(p.wind_direction), WIND_DIRECTION_DIGITS)),
            ApiPacket::Motion(p) => Some(f64::from(p.lateral_acceleration)),
            ApiPacket::Fans(p) => (p.version == BASIC_VERSION).then(|| f64::from(p.right_fan_power)),
        }
    }

    /// The `steering_wheel_angle` read. Version 101: wind direction
    /// rounded to 6 digits; 103: steering angle; 102: lateral acceleration; `lla`: right fan
    /// power when its version field reads 101 (the wind direction fallback), otherwise 0 (the read fails and
    /// the default 0 is written).
    fn steering_wheel_angle(&self) -> f64 {
        match self {
            ApiPacket::Basic(p) => round_to(f64::from(p.wind_direction), WIND_DIRECTION_DIGITS),
            ApiPacket::Motion(p) => f64::from(p.steering_wheel_angle.unwrap_or(p.lateral_acceleration)),
            ApiPacket::Fans(p) if p.version == BASIC_VERSION => f64::from(p.right_fan_power),
            ApiPacket::Fans(_) => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::packet::build::{basic, motion, sample};
    use crate::udp_flight::transport::publish;

    /// One dispatcher pass over `previous`.
    fn publish_over(decoder: &ApiDecoder, mut previous: Telemetry) -> Telemetry {
        publish(decoder, &mut previous);
        previous
    }

    fn view(decoder: &ApiDecoder) -> Telemetry {
        publish_over(decoder, Telemetry::off())
    }

    #[test]
    fn receive_data_101_wind_direction_feeds_lateral_and_steering() {
        let mut d = ApiDecoder::default();
        assert!(d.decode(&basic(b"srs", 101, [12.9, 45.123_455, 3000.7, 7000.2], 4)));
        let t = view(&d);
        assert_eq!((t.speed, t.rpm, t.max_rpm, t.gear), (12.0, 3000.0, 7000.0, 4.0));
        assert_eq!(t.lateral_acceleration, round_to(f64::from(45.123_455_f32), 6));
        assert_eq!(t.steering_wheel_angle, t.lateral_acceleration);
        assert_eq!(t.pitch, 0.0);
        assert!(t.vehicle.is_empty());
        assert!(!d.fan_override());
    }

    #[test]
    fn receive_data_102_and_103() {
        let mut d = ApiDecoder::default();
        let p = sample(false);
        assert!(d.decode(&motion(b"api", 102, "  My Game", "Spa", &p)));
        let t = view(&d);
        assert_eq!((t.speed, t.rpm, t.max_rpm, t.gear), (27.0, 6543.0, 8000.0, -1.0));
        assert_eq!((t.pitch, t.roll, t.yaw), (1.5, -2.5, 3.5));
        assert_eq!(t.steering_wheel_angle, 0.5, "102 falls back to lateral acceleration");
        assert_eq!(t.longitudinal_velocity, 0.0);
        assert_eq!((t.suspension_travel_lf, t.suspension_travel_rf), (f64::from(0.1f32), f64::from(0.2f32)));
        assert_eq!((t.suspension_travel_lr, t.suspension_travel_rr), (f64::from(0.3f32), f64::from(0.4f32)));
        assert_eq!(
            (t.rumble_pitch_lf, t.rumble_pitch_rf, t.rumble_pitch_lr, t.rumble_pitch_rr),
            (40.0, 0.0, 0.0, 40.0)
        );
        assert_eq!(t.vehicle, "My Game", "car_name is the game field");
        assert_eq!(t.location, format!("b'Spa{}'", "\\x00".repeat(47)), "str() of the raw 50-byte field");
        assert_eq!(d.native_channel("game"), Some(LegacyValue::Str("My Game".into())));
        assert_eq!(d.native_channel("car_name"), Some(LegacyValue::Str("My Game".into())));
        let mut raw_location = vec![0; crate::api::packet::TEXT_LEN];
        raw_location[..3].copy_from_slice(b"Spa");
        assert_eq!(d.native_channel("track_loc"), Some(LegacyValue::Bytes(raw_location)));
        assert!(d.decode(&motion(b"api", 103, "G", "", &sample(true))));
        let t = view(&d);
        assert_eq!((t.steering_wheel_angle, t.longitudinal_velocity), (45.0, 26.0));
    }

    #[test]
    fn receive_data_lla_sets_the_fan_override() {
        let mut d = ApiDecoder::default();
        assert!(d.decode(&basic(b"lla", 1, [60.7, 30.5, 900.0, 1000.0], 2)));
        assert!(d.fan_override());
        assert!(d.decode(&basic(b"api", 101, [0.0; 4], 0)));
        assert!(!d.fan_override(), "any api packet clears the override");
    }
}
