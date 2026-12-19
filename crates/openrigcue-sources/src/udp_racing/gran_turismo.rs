//! Gran Turismo 7 and Gran Turismo Sport on PlayStation (listeners `gt7` and `gtsport`).
//!
//! The console only streams while it receives a heartbeat: every liveness test binds a fresh socket, sends
//! `b"A"` to the PlayStation and waits up to 3 s for one encrypted 296-byte "packet A".

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::forward::Forwarder;
use super::socket::{socket_creation_failed, ImportedPort};
use super::support::channels::{publish_speed_unreadable, zero_listener_channels};
use super::support::clock::{Clock, SystemClock};
use super::support::net::{Endpoint, Network, SystemNetwork};
use super::support::pymath::{degrees, rad_to_deg, trunc};
use super::support::resolver::resolve_ipv4_host;
use super::support::salsa20;
use super::support::wire::{Fields, Short};
use super::unhandled::DispatcherEnds;
use crate::{NativeRead, Source, SourceError};

/// Size of the "packet A" telemetry datagram.
const PACKET_LEN: usize = 296;
/// The magic word of a decrypted packet: `b"0S7G"` little-endian.
const MAGIC: i32 = 0x4737_5330;
/// XOR mask applied to the nonce word.
const NONCE_MASK: u32 = 0xDEAD_BEAF;
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(3);
const GRAVITY: f64 = 9.81;

pub type NativeConsoleReader = std::sync::Arc<dyn Fn() -> Option<LegacyValue> + Send + Sync>;

/// Which game the listener serves; the two differ only in ports and key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GranTurismo {
    Gt7,
    Sport,
}

impl GranTurismo {
    /// Port the console's telemetry reaches (default of `NETWORK_PORT.gt7` / `.gtsport`).
    pub fn default_bind_port(self) -> u16 {
        match self {
            GranTurismo::Gt7 => 33740,
            GranTurismo::Sport => 33340,
        }
    }

    /// The console's heartbeat port.
    fn heartbeat_port(self) -> u16 {
        match self {
            GranTurismo::Gt7 => 33739,
            GranTurismo::Sport => 33339,
        }
    }

    fn key(self) -> &'static [u8; 32] {
        match self {
            GranTurismo::Gt7 => b"Simulator Interface Packet GT7 v",
            GranTurismo::Sport => b"Simulator Interface Packet ver 0",
        }
    }

    fn id(self) -> &'static str {
        match self {
            GranTurismo::Gt7 => "gt7",
            GranTurismo::Sport => "gtsport",
        }
    }
}

/// User settings the listener reads.
#[derive(Debug, Clone, PartialEq)]
pub struct GranTurismoSettings {
    /// `NETWORK_PORT.gt7` / `NETWORK_PORT.gtsport`.
    pub bind_port: u16,
    /// `APP.playstation_ip` when the listener is built; empty disables the listener. The listener reads the
    /// current value on every call ([`GranTurismoSource::set_playstation_ip`]).
    pub playstation_ip: String,
}

impl GranTurismoSettings {
    pub fn new(game: GranTurismo, playstation_ip: &str) -> Self {
        GranTurismoSettings { bind_port: game.default_bind_port(), playstation_ip: playstation_ip.to_string() }
    }
}

/// The decoded fields of a "packet A" that the listener uses.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GtPacket {
    magic: i32,
    world_velocity: [f64; 3],
    /// `rotation_x/y/z` and `northorientation`: a quaternion with the scalar last.
    rotation: [f64; 4],
    rpm: f64,
    speed: f64,
    min_alert_rpm: i16,
    flags: i16,
    suggested_gear_gear: u8,
}

impl GtPacket {
    /// Decodes the fields in use from a 296-byte little-endian packet.
    fn parse(plain: &[u8]) -> Result<Self, Short> {
        let f = Fields::new(plain);
        Ok(GtPacket {
            magic: f.i32(0x00)?,
            world_velocity: [f.f32(0x10)?, f.f32(0x14)?, f.f32(0x18)?],
            rotation: [f.f32(0x1C)?, f.f32(0x20)?, f.f32(0x24)?, f.f32(0x28)?],
            rpm: f.f32(0x3C)?,
            speed: f.f32(0x4C)?,
            min_alert_rpm: f.i16(0x88)?,
            flags: f.i16(0x8E)?,
            suggested_gear_gear: f.u8(0x90)?,
        })
    }

    fn on_track(&self) -> bool {
        self.flags & 1 != 0
    }

    fn paused(&self) -> bool {
        self.flags & 2 != 0
    }
}

/// Decrypts a datagram: the Salsa20 nonce is the little-endian word
/// at 0x40 XOR `0xDEADBEAF`, followed by the word itself.
fn decrypt(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>, Short> {
    let iv1 = Fields::new(data).u32(0x40)?;
    let mut nonce = [0u8; 8];
    nonce[..4].copy_from_slice(&(iv1 ^ NONCE_MASK).to_le_bytes());
    nonce[4..].copy_from_slice(&iv1.to_le_bytes());
    Ok(salsa20::xor(key, &nonce, data))
}

type Vec3 = [f64; 3];

/// The cross product.
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// Rotates `v` by a quaternion: `v + 2·q⃗ × (q⃗ × v + w·v)` for `q = (x, y, z, w)`.
fn rotate(v: Vec3, q: [f64; 4]) -> Vec3 {
    let qv = [q[0], q[1], q[2]];
    let p = add(cross(qv, v), scale(v, q[3]));
    add(v, cross(scale(qv, 2.0), p))
}

/// World velocity expressed in the car frame: `V` rotated by the conjugate of `Q`.
/// Index 0 is lateral, 1 vertical, 2 longitudinal.
fn local_velocity(p: &GtPacket) -> Vec3 {
    let q = p.rotation;
    rotate(p.world_velocity, [-q[0], -q[1], -q[2], q[3]])
}

/// Euler angles in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Attitude {
    roll: f64,
    pitch: f64,
    yaw: f64,
}

/// Whether `a` and `b` are close, with a relative tolerance of 1e-9.
fn is_close(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs())
}

/// Roll, pitch and yaw for `q = (x, y, z, w)`. `None` where the arcsine is outside its domain
/// (a non-unit quaternion), which makes every channel read fail.
fn attitude(q: [f64; 4]) -> Option<Attitude> {
    let p = [q[3], q[2], q[0], q[1]];
    let e = -1.0;
    let sin_pitch = 2.0 * (p[0] * p[2] + e * p[1] * p[3]);
    if sin_pitch.abs() > 1.0 {
        return None;
    }
    let pitch = sin_pitch.asin();
    let (roll, yaw) = if is_close(pitch.abs(), std::f64::consts::PI / 2.0) {
        (p[1].atan2(p[0]), 0.0)
    } else {
        let roll = (2.0 * (p[0] * p[1] - e * p[2] * p[3])).atan2(1.0 - 2.0 * (p[1] * p[1] + p[2] * p[2]));
        let yaw = (2.0 * (p[0] * p[3] - e * p[1] * p[2])).atan2(1.0 - 2.0 * (p[2] * p[2] + p[3] * p[3]));
        (roll, yaw)
    };
    Some(Attitude { roll: rad_to_deg(roll), pitch: rad_to_deg(pitch), yaw: rad_to_deg(yaw) })
}

/// Per-axis finite difference of the car-frame velocity (the previous time and
/// previous velocity of each axis, initialised when the listener is built).
#[derive(Debug, Clone)]
struct Differentiator {
    previous_time: [Duration; 3],
    previous_velocity: Vec3,
}

impl Differentiator {
    fn new(now: Duration) -> Self {
        Differentiator { previous_time: [now; 3], previous_velocity: [0.0; 3] }
    }

    /// The acceleration of one axis: velocity change per
    /// second over the sub-second part of the elapsed time, in g, times `gain`.
    fn acceleration(&mut self, axis: usize, velocity: f64, now: Duration, gain: f64) -> f64 {
        self.native_acceleration(axis, velocity, now, gain).number().expect("numeric acceleration")
    }

    fn native_acceleration(&mut self, axis: usize, velocity: f64, now: Duration, gain: f64) -> LegacyValue {
        // Times have microsecond resolution. The interval used is the normalized subsecond part,
        // including for a negative interval; whole seconds and days do not enter this calculation.
        let micros = (now.subsec_micros() + 1_000_000 - self.previous_time[axis].subsec_micros()) % 1_000_000;
        self.previous_time[axis] = Duration::new(now.as_secs(), now.subsec_micros() * 1000);
        let value = if micros != 0 {
            LegacyValue::Float(
                (velocity - self.previous_velocity[axis]) * 1_000_000.0 / f64::from(micros) / GRAVITY * gain,
            )
        } else {
            LegacyValue::Int(0)
        };
        self.previous_velocity[axis] = velocity;
        value
    }
}

/// The Gran Turismo 7 / Gran Turismo Sport listener.
pub struct GranTurismoSource {
    game: GranTurismo,
    settings: GranTurismoSettings,
    console_reader: Option<NativeConsoleReader>,
    imported_port: Option<ImportedPort>,
    net: Box<dyn Network>,
    clock: Box<dyn Clock>,
    forwarder: Forwarder,
    /// Last datagram the liveness test received.
    datagram: Option<Vec<u8>>,
    /// Last decoded packet, kept even when its magic is wrong.
    packet: Option<GtPacket>,
    differentiator: Mutex<Differentiator>,
}

impl GranTurismoSource {
    pub fn new(game: GranTurismo, settings: GranTurismoSettings) -> Self {
        Self::with_parts(game, settings, Box::new(SystemNetwork), Box::new(SystemClock))
    }

    /// The configured port as an integer, before the socket applies its port range.
    pub fn from_imported_port(game: GranTurismo, settings: GranTurismoSettings, port: ImportedPort) -> Self {
        let mut source = Self::new(game, settings);
        source.imported_port = Some(port);
        source
    }

    fn with_parts(
        game: GranTurismo,
        settings: GranTurismoSettings,
        net: Box<dyn Network>,
        clock: Box<dyn Clock>,
    ) -> Self {
        let forwarder = Forwarder::default();
        // The current time is read separately for x, y and z.
        let mut differentiator = Differentiator::new(clock.now());
        differentiator.previous_time[1] = clock.now();
        differentiator.previous_time[2] = clock.now();
        let differentiator = Mutex::new(differentiator);
        GranTurismoSource {
            game,
            settings,
            console_reader: None,
            imported_port: None,
            net,
            clock,
            forwarder,
            datagram: None,
            packet: None,
            differentiator,
        }
    }

    /// Numeric compatibility setting; production typed calls use the optional current raw reader.
    pub fn set_playstation_ip(&mut self, playstation_ip: &str) {
        playstation_ip.clone_into(&mut self.settings.playstation_ip);
    }

    pub fn set_console_reader(&mut self, reader: NativeConsoleReader) {
        self.console_reader = Some(reader);
    }

    fn enabled(&self) -> bool {
        !self.settings.playstation_ip.is_empty()
    }

    fn console_value(&self) -> Option<LegacyValue> {
        match &self.console_reader {
            Some(reader) => reader(),
            None => Some(LegacyValue::Str(self.settings.playstation_ip.clone())),
        }
    }

    fn native_enabled(&self) -> Option<bool> {
        self.console_value().map(|value| !matches!(value, LegacyValue::Str(text) if text.is_empty()))
    }

    /// The liveness test: heartbeat, then wait for one datagram on a fresh socket; the datagram is
    /// forwarded and kept, and the game counts as running only when it is exactly 296 bytes.
    fn heartbeat_and_receive(&mut self) -> bool {
        self.heartbeat_and_receive_with(crate::printed::line)
    }

    fn heartbeat_and_receive_with(&mut self, mut report: impl FnMut(String)) -> bool {
        let endpoint = Endpoint { broadcast: true, ..Endpoint::any(self.settings.bind_port, RECEIVE_TIMEOUT) };
        let opened = match self.imported_port {
            Some(port) => self.net.bind_imported(&endpoint, port),
            None => self.net.bind(&endpoint),
        };
        let mut socket = match opened {
            Ok(s) => s,
            Err(e) => {
                // Socket creation and SO_BROADCAST fail silently.
                if !socket_creation_failed(&e) {
                    report(format!("socket error {}", crate::printed::os_error(&e)));
                }
                return false;
            }
        };
        // The heartbeat send resolves a host name as well as a dotted address.
        // A missing setting and a setting of another type each fail with their own text.
        let console = match self.console_value() {
            Some(LegacyValue::Str(host)) => resolve_ipv4_host(&host)
                .map(|address| std::net::SocketAddrV4::new(address, self.game.heartbeat_port()).into())
                .map_err(|error| error.to_string()),
            Some(other) => Err(format!("str, bytes or bytearray expected, not {}", other.type_name())),
            None => Err("'playstation_ip'".to_owned()),
        };
        // Prints "error sending a" and the error text.
        let sent = console.and_then(|to| socket.send_to(b"A", to).map_err(|error| crate::printed::os_error(&error)));
        if let Err(text) = sent {
            report(format!("error sending a {text}"));
            return false;
        }
        match socket.receive(PACKET_LEN) {
            Ok((data, _)) => {
                self.forwarder.forward(&data);
                let accepted = data.len() == PACKET_LEN;
                self.datagram = Some(data);
                accepted
            }
            Err(e) => {
                // Prints "recev from error" and the error text: `timed out` while the console is silent.
                report(format!("recev from error {}", crate::printed::os_error(&e)));
                false
            }
        }
    }

    /// The receive step: decrypt the last datagram and keep the packet.
    fn decode(&mut self) -> bool {
        let Some(data) = self.datagram.as_deref() else { return false };
        let Ok(plain) = decrypt(self.game.key(), data) else {
            crate::printed::line("Failed to decrypt data");
            return false;
        };
        if data.len() != PACKET_LEN {
            return false;
        }
        match GtPacket::parse(&plain) {
            Ok(packet) => {
                self.packet = Some(packet);
                packet.magic == MAGIC
            }
            // A decode failure cannot be reached: a 296-byte packet always decodes.
            Err(_) => false,
        }
    }

    /// Writes every channel the dispatcher reads. The packet
    /// (absent before the first one) and the attitude (arcsine outside its domain) are read before any
    /// channel and their failure is not handled, so every read fails; so does a NaN or infinite
    /// speed for the speed read. In both cases the tick ends after `lateral_velocity`
    /// ([`publish_speed_unreadable`]). Where the rpm has no integer value the dispatcher keeps the previous rpm.
    fn write_channels(&mut self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        if !self.enabled() {
            zero_listener_channels(t);
            return Ok(());
        }
        let Some(p) = self.packet else {
            return publish_speed_unreadable(t, None, 0.0);
        };
        if !p.on_track() || p.paused() {
            zero_listener_channels(t);
            return Ok(());
        }
        let Some(att) = attitude(p.rotation) else {
            return publish_speed_unreadable(t, None, 0.0);
        };
        let lv = local_velocity(&p);
        let lateral_velocity = if lv[2] == 0.0 { 0.0 } else { degrees((lv[0] / lv[2].abs()).atan()) };
        let Some(speed) = trunc(p.speed) else {
            return publish_speed_unreadable(t, Some(String::new()), lateral_velocity);
        };
        let rpm = t.rpm;
        zero_listener_channels(t);
        t.rpm = trunc(p.rpm).unwrap_or(rpm);
        t.max_rpm = f64::from(p.min_alert_rpm);
        t.gear = f64::from(p.suggested_gear_gear & 0x0F);
        t.speed = speed;
        t.lateral_velocity = lateral_velocity;
        // The dispatcher reads lateral, longitudinal, then vertical acceleration.
        t.lateral_acceleration = self.differentiator.lock().unwrap_or_else(PoisonError::into_inner).acceleration(
            0,
            lv[0],
            self.clock.now(),
            8.0,
        );
        t.longitudinal_acceleration = self.differentiator.lock().unwrap_or_else(PoisonError::into_inner).acceleration(
            2,
            lv[2],
            self.clock.now(),
            -8.0,
        );
        t.vertical_acceleration = self.differentiator.lock().unwrap_or_else(PoisonError::into_inner).acceleration(
            1,
            lv[1],
            self.clock.now(),
            10.0,
        );
        t.yaw = att.yaw;
        t.roll = -att.roll;
        t.pitch = att.pitch;
        Ok(())
    }
}

impl Source for GranTurismoSource {
    fn id(&self) -> &'static str {
        self.game.id()
    }

    fn read_native(&self, name: &str) -> NativeRead {
        use LegacyValue::{Float, Int};
        match self.native_enabled() {
            None => return NativeRead::Raised,
            Some(false) => return NativeRead::Value(Int(0)),
            Some(true) => {}
        }
        let Some(p) = self.packet else { return NativeRead::Raised };
        if !p.on_track() || p.paused() {
            return NativeRead::Value(Int(0));
        }
        let Some(att) = attitude(p.rotation) else { return NativeRead::Raised };
        let lv = local_velocity(&p);
        let value = match name {
            "rpm" => return super::native_int(p.rpm).map_or(NativeRead::Raised, NativeRead::Value),
            "speed" => return super::native_int(p.speed).map_or(NativeRead::Raised, NativeRead::Value),
            "max_rpm" => Int(i64::from(p.min_alert_rpm)),
            "gear" => Int(i64::from(p.suggested_gear_gear & 0x0f)),
            "yaw" => Float(att.yaw),
            "roll" => Float(-att.roll),
            "pitch" => Float(att.pitch),
            "lateral_velocity" => {
                if lv[2] == 0.0 {
                    Int(0)
                } else {
                    Float(degrees((lv[0] / lv[2].abs()).atan()))
                }
            }
            "lateral_acceleration" | "longitudinal_acceleration" | "vertical_acceleration" => {
                let (axis, gain) = match name {
                    "lateral_acceleration" => (0, 8.0),
                    "longitudinal_acceleration" => (2, -8.0),
                    _ => (1, 10.0),
                };
                self.differentiator.lock().unwrap_or_else(PoisonError::into_inner).native_acceleration(
                    axis,
                    lv[axis],
                    self.clock.now(),
                    gain,
                )
            }
            _ => Int(0),
        };
        NativeRead::Value(value)
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            NativeRead::Raised | NativeRead::Unsupported => None,
        }
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let enabled = self
            .native_enabled()
            .ok_or_else(|| DispatcherEnds::at_receive_data("required APP.playstation_ip lookup raised"))?;
        Ok(enabled && self.decode())
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        let enabled =
            self.native_enabled().ok_or_else(|| DispatcherEnds::new("required APP.playstation_ip lookup raised"))?;
        Ok(enabled && self.heartbeat_and_receive())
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
    use crate::udp_racing::support::clock::fake::FakeClock;
    use crate::udp_racing::support::net::fake::FakeNetwork;

    /// A plaintext packet A in the layout [`GtPacket::parse`] reads.
    fn plain_packet(flags: i16, rotation: [f32; 4], world_velocity: [f32; 3]) -> Vec<u8> {
        let mut p = vec![0u8; PACKET_LEN];
        p[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        for (i, v) in world_velocity.iter().enumerate() {
            p[0x10 + 4 * i..0x14 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in rotation.iter().enumerate() {
            p[0x1C + 4 * i..0x20 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        p[0x3C..0x40].copy_from_slice(&6543.9f32.to_le_bytes());
        p[0x40..0x44].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        p[0x4C..0x50].copy_from_slice(&41.7f32.to_le_bytes());
        p[0x88..0x8A].copy_from_slice(&7200i16.to_le_bytes());
        p[0x8E..0x90].copy_from_slice(&flags.to_le_bytes());
        p[0x90] = 0x43;
        p
    }

    /// Encrypt like the console: Salsa20 is symmetric, the nonce word at 0x40 travels in clear.
    fn encrypt(game: GranTurismo, plain: &[u8]) -> Vec<u8> {
        let mut cipher = decrypt(game.key(), plain).unwrap();
        cipher[0x40..0x44].copy_from_slice(&plain[0x40..0x44]);
        cipher
    }

    fn source(game: GranTurismo, ip: &str) -> (GranTurismoSource, FakeNetwork, FakeClock) {
        let net = FakeNetwork::default();
        let clock = FakeClock::default();
        let s = GranTurismoSource::with_parts(
            game,
            GranTurismoSettings::new(game, ip),
            Box::new(net.clone()),
            Box::new(clock.clone()),
        );
        (s, net, clock)
    }

    #[test]
    fn check_status_sends_heartbeat_and_needs_a_datagram() {
        // GT7 liveness test
        let (mut s, net, _) = source(GranTurismo::Gt7, "192.168.1.50");
        assert!(!s.is_running().unwrap(), "no datagram within the timeout");
        net.push(33740, &[0u8; PACKET_LEN]);
        assert!(s.is_running().unwrap());
        let bound = net.bound();
        assert_eq!(bound[0].bind, "0.0.0.0:33740".parse().unwrap());
        assert!(bound[0].broadcast);
        assert_eq!(bound[0].timeout, Some(Duration::from_secs(3)));
        assert_eq!(net.sent()[0], (b"A".to_vec(), "192.168.1.50:33739".parse().unwrap()));
    }

    #[test]
    fn gt_sport_uses_its_own_ports_and_key() {
        // GT Sport: heartbeat port 33339, key 'Simulator Interface Packet ver 0'
        let (mut s, net, _) = source(GranTurismo::Sport, "10.0.0.2");
        let plain = plain_packet(1, [0.0, 0.0, 0.0, 1.0], [0.0; 3]);
        net.push(33340, &encrypt(GranTurismo::Sport, &plain));
        assert!(s.is_running().unwrap());
        assert_eq!(net.sent()[0].1, "10.0.0.2:33339".parse().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!(t.rpm, 6543.0);
    }

    #[test]
    fn decodes_channels_from_a_decrypted_packet() {
        // Receive step and channels: rpm/max_rpm/gear/speed and the identity attitude
        let (mut s, net, _) = source(GranTurismo::Gt7, "192.168.1.50");
        net.push(33740, &encrypt(GranTurismo::Gt7, &plain_packet(1, [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 20.0])));
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!(t.rpm, 6543.0);
        assert_eq!(t.max_rpm, 7200.0);
        assert_eq!(t.gear, 3.0, "low nibble of suggestedgear_gear");
        assert_eq!(t.speed, 41.0);
        assert_eq!((t.roll, t.pitch, t.yaw), (-0.0, 0.0, 0.0));
        assert_eq!(t.lateral_velocity, 0.0, "atan(0 / 20)");
        assert_eq!(t.steering_wheel_angle, 0.0, "every other channel reads 0");
    }
}
