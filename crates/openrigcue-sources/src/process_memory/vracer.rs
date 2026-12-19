//! V-Racer Hoverbike: JSON datagrams to `127.0.0.1:<port>` as configured in the game's `telemetry.json`
//! (listener key `vracer`).

use std::net::UdpSocket;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::listener_support::set_channel;
use super::python::json::{loads_bytes, Json};
use crate::udp_flight::{clear_listener_channels, AngularRates, FlightSource};
use crate::udp_racing::net::{Endpoint, Network, SystemNetwork};
use crate::udp_racing::receiver::Receiver;
use crate::udp_racing::socket::ImportedPort;
use crate::{NativeRead, Source, SourceError};

/// `NETWORK_PORT/vracer` default.
pub const DEFAULT_PORT: u16 = 8051;
/// Receive timeout.
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(1);
/// Receive buffer size; a longer datagram is an error rather than a truncation.
const MAX_DATAGRAM: usize = 2000;

/// JSON key → channel copied on every datagram, in copy order.
const FIELD_CHANNELS: [(&str, &str); 12] = [
    ("accelerationX", "lateral_acceleration"),
    ("accelerationZ", "longitudinal_acceleration"),
    ("accelerationY", "vertical_acceleration"),
    ("angularSpeedX", "lateral_velocity"),
    ("angularSpeedZ", "longitudinal_velocity"),
    ("angularSpeedY", "vertical_velocity"),
    ("rotationX", "pitch"),
    ("rotationZ", "roll"),
    ("rotationY", "yaw"),
    ("gear", "gear"),
    ("rpm", "rpm"),
    ("speed", "speed"),
];

/// Receives every raw datagram before it is decoded (UDP forwarding).
pub type DatagramForwarder = Box<dyn FnMut(&[u8]) + Send>;

/// Receives one datagram; the production implementation binds a fresh UDP socket per call.
pub trait DatagramPort: Send {
    fn receive_one(&mut self) -> std::io::Result<Vec<u8>>;
}

/// A new socket bound to `127.0.0.1:<port>` for every receive, closed afterwards.
pub struct LocalUdpPort {
    port: u16,
}

impl DatagramPort for LocalUdpPort {
    fn receive_one(&mut self) -> std::io::Result<Vec<u8>> {
        let socket = UdpSocket::bind(("127.0.0.1", self.port))?;
        socket.set_read_timeout(Some(RECEIVE_TIMEOUT))?;
        let mut buffer = vec![0; MAX_DATAGRAM + 1];
        let (received, _) = socket.recv_from(&mut buffer)?;
        if received > MAX_DATAGRAM {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "datagram longer than 2000 bytes"));
        }
        buffer.truncate(received);
        Ok(buffer)
    }
}

/// The V-Racer listener.
pub struct VRacer<P: DatagramPort = LocalUdpPort> {
    port: P,
    native_receiver: Option<Receiver>,
    datagram: Vec<u8>,
    /// Last decoded document and the channel values copied from it.
    document: Option<Json>,
    copied: Mutex<Vec<(&'static str, Json)>>,
    forward: Option<DatagramForwarder>,
    /// Whether the dispatcher asks for `roll` (the profile's `motion_effects.roll_type` is `'angle'`, its default
    /// when the key is missing) rather than `roll_rate`.
    roll_angle_mode: bool,
}

impl VRacer<LocalUdpPort> {
    pub fn new(port: u16) -> Self {
        Self::with_port(LocalUdpPort { port })
    }

    /// The configured `NETWORK_PORT/vracer` is converted to an integer once, and only the later bind
    /// checks its socket range. Numeric constructors take the port as given.
    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_imported_network(port, Box::new(SystemNetwork))
    }

    fn with_imported_network(port: ImportedPort, network: Box<dyn Network>) -> Self {
        let mut source = Self::new(0);
        source.native_receiver = Some(Receiver::without_forwarding_imported(
            network,
            Endpoint::loopback(0, RECEIVE_TIMEOUT),
            MAX_DATAGRAM,
            port,
        ));
        source
    }
}

impl<P: DatagramPort> VRacer<P> {
    pub fn with_port(port: P) -> Self {
        VRacer {
            port,
            native_receiver: None,
            datagram: Vec::new(),
            document: None,
            copied: Mutex::new(Vec::new()),
            forward: None,
            roll_angle_mode: true,
        }
    }

    /// The game configuration's `motion_effects.roll_type`: `true` for `'angle'` (also when the key is missing),
    /// `false` for a rate mode. Only in angle mode does the dispatcher read `roll`, whose read
    /// negates the stored roll; in rate mode it reads `roll_rate` and the stored roll keeps its sign.
    /// This selects the numeric compatibility poll; typed dispatch calls the requested getter directly.
    pub fn set_roll_angle_mode(&mut self, angle: bool) {
        self.roll_angle_mode = angle;
    }

    /// Every received datagram is handed to `forward` before decoding.
    pub fn set_forwarder(&mut self, forward: DatagramForwarder) {
        self.forward = Some(forward);
    }

    /// The receive step: decode the datagram and copy the mapped fields in table order. A
    /// datagram that is not JSON keeps the previous document; a document without one of the fields (or not an
    /// object) stops the copy there. Both failures make the receive step return false.
    fn decode(&mut self) -> bool {
        let Ok(document) = loads_bytes(&self.datagram) else { return false };
        let document = self.document.insert(document);
        let copied = self.copied.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (key, channel) in FIELD_CHANNELS {
            let Some(value) = document.get(key).cloned() else { return false };
            match copied.iter_mut().find(|(name, _)| *name == channel) {
                Some(slot) => slot.1 = value,
                None => copied.push((channel, value)),
            }
        }
        true
    }

    /// A channel read: values only while the document's `onTrack` is truthy and
    /// its `paused` is the JSON literal `false`, everything else 0. A missing key
    /// reads 0. Each gated roll read stores the negated roll back, so the sign of
    /// a roll that no datagram refreshed flips on every tick: the dispatcher reads roll once per tick, in roll angle
    /// mode only (see [`VRacer::set_roll_angle_mode`]).
    fn write_channels(&mut self, t: &mut Telemetry) {
        clear_listener_channels(t);
        let Some(document) = &self.document else { return };
        let on_track = document.get("onTrack").is_some_and(Json::is_truthy);
        let paused_is_false = document.get("paused") == Some(&Json::Bool(false));
        if !(on_track && paused_is_false) {
            return;
        }
        for (channel, value) in self.copied.get_mut().unwrap_or_else(PoisonError::into_inner) {
            if *channel == "roll" {
                if !self.roll_angle_mode {
                    continue;
                }
                let Some(negated) = negated(value) else { continue };
                *value = negated;
            }
            if let Some(number) = value.channel_value() {
                set_channel(t, channel, number);
            }
        }
    }
}

/// A JSON value multiplied by -1; `None` where that is an error (null, object). Strings and arrays repeated
/// -1 times are empty.
fn negated(value: &Json) -> Option<Json> {
    Some(match value {
        Json::Bool(b) => Json::Int(-i64::from(*b)),
        Json::Int(i) => i.checked_neg().map_or(Json::Float(-(*i as f64)), Json::Int),
        Json::Float(f) => Json::Float(-f),
        Json::Str(_) => Json::Str(String::new()),
        Json::Array(_) => Json::Array(Vec::new()),
        Json::Null | Json::Object(_) => return None,
    })
}

impl<P: DatagramPort> Source for VRacer<P> {
    fn id(&self) -> &'static str {
        "vracer"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            NativeRead::Raised | NativeRead::Unsupported => None,
        }
    }

    fn read_native(&self, name: &str) -> NativeRead {
        let zero = NativeRead::Value(LegacyValue::Int(0));
        let Some(document) = &self.document else { return zero };
        if !document.get("onTrack").is_some_and(Json::is_truthy) || document.get("paused") != Some(&Json::Bool(false)) {
            return zero;
        }
        let mut copied = self.copied.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, value)) = copied.iter_mut().find(|(channel, _)| *channel == name) else { return zero };
        if name == "roll" {
            let Some(negated) = negated(value) else { return zero };
            *value = negated;
        }
        NativeRead::Value(value.native())
    }

    /// The liveness test: one datagram within a second on a freshly bound socket.
    /// An empty datagram counts as not running.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        if let Some(receiver) = self.native_receiver.as_mut() {
            let Ok(datagram) = receiver.receive_and_keep() else { return Ok(false) };
            self.datagram = datagram;
            if let Some(forward) = self.forward.as_mut() {
                forward(&self.datagram);
            }
            receiver.close();
            return Ok(!self.datagram.is_empty());
        }
        let Ok(datagram) = self.port.receive_one() else { return Ok(false) };
        if let Some(forward) = self.forward.as_mut() {
            forward(&datagram);
        }
        self.datagram = datagram;
        Ok(!self.datagram.is_empty())
    }

    /// Receives and writes the channels. The channels are written even when the datagram
    /// does not decode: the dispatcher ignores the receive result and reads them from the previous
    /// document.
    /// Raw getter answers reach the shared dispatcher through native_channel, retaining its conversion and
    /// failure order rather than predicting a later error here.
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        let decoded = self.decode();
        self.write_channels(t);
        Ok(decoded)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.decode())
    }
}

impl<P: DatagramPort> FlightSource for VRacer<P> {
    fn angular_rates(&self) -> AngularRates {
        AngularRates::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Script(Vec<std::io::Result<Vec<u8>>>);

    impl DatagramPort for Script {
        fn receive_one(&mut self) -> std::io::Result<Vec<u8>> {
            self.0.remove(0)
        }
    }

    const FULL: &str = r#"{"onTrack": true, "paused": false, "accelerationX": 0.1, "accelerationY": 0.2,
        "accelerationZ": 0.3, "angularSpeedX": 1, "angularSpeedY": 2, "angularSpeedZ": 3,
        "rotationX": 4.5, "rotationY": 90, "rotationZ": 12.5, "gear": 2, "rpm": 7000, "speed": 33.3}"#;

    /// Field mapping, roll negated, gated by onTrack/paused.
    #[test]
    fn datagram_mapping() {
        let mut s = VRacer::with_port(Script(vec![Ok(FULL.as_bytes().to_vec())]));
        let forwarded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = forwarded.clone();
        s.set_forwarder(Box::new(move |d| sink.lock().unwrap().push(d.len())));
        assert!(s.is_running().unwrap());
        assert_eq!(forwarded.lock().unwrap()[0], FULL.len());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.lateral_acceleration, t.longitudinal_acceleration, t.vertical_acceleration), (0.1, 0.3, 0.2));
        assert_eq!((t.lateral_velocity, t.longitudinal_velocity, t.vertical_velocity), (1.0, 3.0, 2.0));
        assert_eq!((t.pitch, t.roll, t.yaw), (4.5, -12.5, 90.0));
        assert_eq!((t.gear, t.rpm, t.speed), (2.0, 7000.0, 33.3));
    }
}
