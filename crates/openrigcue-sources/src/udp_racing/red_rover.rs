//! Red Rover `S~KEY:VALUE …~E` text telemetry (listener `redrover`).

use openrigcue_model::Telemetry;

use super::socket::ImportedPort;
pub use super::socket::ListenerSettings;
use super::support::dict_channels::{DictValue, TelemetryDict};
use super::support::net::{timeout_secs, Endpoint, Network, SystemNetwork};
use super::support::pymath::parse_float;
use super::support::receiver::Receiver;
use crate::{Source, SourceError};

/// `NETWORK_PORT.redrover` as seeded by configuration migration 199.
/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 3001;
const RECEIVE_SIZE: usize = 1000;
const MAX_RPM: i64 = 7000;

/// The text between the first `first` and the next `last`, or
/// empty when either is missing.
fn find_between<'a>(s: &'a str, first: &str, last: &str) -> &'a str {
    let Some(start) = s.find(first).map(|i| i + first.len()) else { return "" };
    match s[start..].find(last) {
        Some(len) => &s[start..start + len],
        None => "",
    }
}

/// The square of `x`: `None` for an overflow (a finite `x` whose square overflows).
fn square(x: f64) -> Option<f64> {
    let s = x * x;
    (s.is_finite() || !x.is_finite()).then_some(s)
}

/// The speed the receive step derives from the velocity: `|v| · 0.036 / 3.6`, or 0 where that fails (a
/// missing or text component, an overflowing square).
fn speed(values: &TelemetryDict) -> f64 {
    let component = |key: &str| values.number(key).and_then(square);
    match (component("velox"), component("veloy"), component("veloz")) {
        (Some(x), Some(y), Some(z)) => (x + y + z).sqrt() * 0.036 / 3.6,
        _ => 0.0,
    }
}

/// Decodes a datagram; `None` where decoding fails (telemetry unchanged). Each
/// `KEY:VALUE` item is split at `:` and its first two parts used, so parts after the second are ignored.
fn decode(datagram: &[u8]) -> Option<TelemetryDict> {
    let text = std::str::from_utf8(datagram).ok()?;
    let mut values = TelemetryDict::default();
    for item in find_between(text, "S~", "~E").split(' ') {
        let mut parts = item.split(':');
        let (key, value) = (parts.next()?, parts.next()?);
        let v = parse_float(value).map_or_else(|| DictValue::Text(value.to_string()), DictValue::Number);
        values.set(&key.to_lowercase(), v);
    }
    let gear = values.get_mut("gear")?;
    let named_gear = match &*gear {
        DictValue::Text(t) if t == "N" => Some(0),
        DictValue::Text(t) if t == "R" => Some(-1),
        _ => None,
    };
    if let Some(number) = named_gear {
        *gear = DictValue::Integer(number);
    }
    let speed = speed(&values);
    values.set("speed", DictValue::Number(speed));
    values.set("max_rpm", DictValue::Integer(MAX_RPM));
    let jets = values.get("jets")?.clone();
    values.set("afterburner", jets);
    Some(values)
}

/// The Red Rover listener.
pub struct RedRoverSource {
    receiver: Receiver,
    datagram: Vec<u8>,
    /// The stored telemetry values, replaced by every good datagram.
    values: TelemetryDict,
}

impl RedRoverSource {
    pub fn new(settings: ListenerSettings) -> Self {
        Self::with_network(settings, Box::new(SystemNetwork))
    }

    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_imported_network(port, Box::new(SystemNetwork))
    }

    fn with_imported_network(port: ImportedPort, net: Box<dyn Network>) -> Self {
        Self {
            receiver: Receiver::with_imported_port(
                net,
                Endpoint::loopback(0, timeout_secs(1.0 / 7.0)),
                RECEIVE_SIZE,
                port,
            ),
            datagram: Vec::new(),
            values: TelemetryDict::default(),
        }
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let endpoint = Endpoint::loopback(settings.port, timeout_secs(1.0 / 7.0));
        RedRoverSource {
            receiver: Receiver::new(net, endpoint, RECEIVE_SIZE),
            datagram: Vec::new(),
            values: TelemetryDict::default(),
        }
    }
}

impl Source for RedRoverSource {
    fn native_channel(&self, name: &str) -> Option<openrigcue_model::native_value::LegacyValue> {
        Some(self.values.native_channel(name))
    }

    fn id(&self) -> &'static str {
        "redrover"
    }

    /// The liveness test: true for a non-empty datagram.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let running = match self.receiver.receive_once() {
            Ok(data) => {
                self.datagram = data;
                !self.datagram.is_empty()
            }
            Err(_) => false,
        };
        Ok(running)
    }

    /// The receive step; raw stored values are read by the dispatcher later.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let decoded = decode(&self.datagram);
        let fresh = decoded.is_some();
        if let Some(values) = decoded {
            self.values = values;
        }
        Ok(fresh)
    }

    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.receive_native(telemetry)?;
        self.values.publish(telemetry)?;
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp_racing::support::net::fake::FakeNetwork;

    #[test]
    fn keys_gear_speed_and_jets() {
        // Receive step
        let net = FakeNetwork::default();
        let mut s = RedRoverSource::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        net.push(DEFAULT_PORT, b"S~RPM:4000 Gear:R VeloX:300 VeloY:400 VeloZ:0 Jets:1 Pitch:2.5~E");
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.rpm, t.gear, t.max_rpm, t.afterburner, t.pitch), (4000.0, -1.0, 7000.0, 1.0, 2.5));
        assert_eq!(t.speed, 500.0 * 0.036 / 3.6);
        assert_eq!(s.native_channel("gear"), Some(openrigcue_model::native_value::LegacyValue::Int(-1)));
        assert_eq!(s.native_channel("max_rpm"), Some(openrigcue_model::native_value::LegacyValue::Int(7000)));
        assert_eq!(s.native_channel("rpm"), Some(openrigcue_model::native_value::LegacyValue::Float(4000.0)));
        assert_eq!(s.native_channel("missing"), Some(openrigcue_model::native_value::LegacyValue::Int(0)));
    }
}
