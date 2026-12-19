//! Vector 36 "XSim Telemetry" comma-separated stream (listener `vector36`).

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::socket::ImportedPort;
pub use super::socket::ListenerSettings;
use super::support::channels::zero_listener_channels;
use super::support::net::{timeout_secs, Endpoint, Network, SystemNetwork};
use super::support::pymath::parse_float;
use super::support::receiver::Receiver;
use crate::{Source, SourceError};

/// `NETWORK_PORT.vector36` as seeded by configuration migration 291.
/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 4123;
const RECEIVE_SIZE: usize = 2000;
/// The column mapping: CSV column → channel and multiplier.
const MAPPING: [(&str, f64); 6] = [
    ("roll", 1.0),
    ("pitch", 1.0),
    ("yaw", 1.0),
    ("vertical_acceleration", 100.0),
    ("lateral_acceleration", 100.0),
    ("longitudinal_acceleration", 100.0),
];

/// The Vector 36 listener.
pub struct Vector36Source {
    receiver: Receiver,
    datagram: Vec<u8>,
    /// The stored values, by column: present once written.
    values: [Option<f64>; 6],
}

impl Vector36Source {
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
            values: [None; 6],
        }
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let endpoint = Endpoint::loopback(settings.port, timeout_secs(1.0 / 7.0));
        Vector36Source { receiver: Receiver::new(net, endpoint, RECEIVE_SIZE), datagram: Vec::new(), values: [None; 6] }
    }

    /// The receive step: columns 0–5 in order until one fails to convert.
    fn decode(&mut self) -> bool {
        let Ok(text) = std::str::from_utf8(&self.datagram) else { return false };
        let columns: Vec<&str> = text.split(',').collect();
        for (i, (_, multiplier)) in MAPPING.iter().enumerate() {
            match columns.get(i).and_then(|c| parse_float(c)) {
                Some(v) => self.values[i] = Some(v * multiplier),
                None => return false,
            }
        }
        true
    }
}

impl Source for Vector36Source {
    fn id(&self) -> &'static str {
        "vector36"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        let value = MAPPING.iter().position(|(channel, _)| *channel == name).and_then(|i| self.values[i]);
        Some(value.map_or(LegacyValue::Int(0), LegacyValue::Float))
    }

    /// The liveness test: a non-empty datagram.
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

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.decode())
    }

    /// Numeric compatibility view (the stored value, 0 when absent).
    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.receive_native(telemetry)?;
        zero_listener_channels(telemetry);
        for ((channel, _), value) in MAPPING.iter().zip(self.values) {
            if let Some(slot) = telemetry.get_mut(channel) {
                *slot = value.unwrap_or(0.0);
            }
        }
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp_racing::support::net::fake::FakeNetwork;

    #[test]
    fn columns_and_multipliers() {
        // Receive step: mapping 0..5, accelerations x100
        let net = FakeNetwork::default();
        let mut s = Vector36Source::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        assert_eq!(s.native_channel("roll"), Some(LegacyValue::Int(0)));
        net.push(DEFAULT_PORT, b"1.5,-2,3,0.01,0.02,-0.03,99");
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.roll, t.pitch, t.yaw), (1.5, -2.0, 3.0));
        assert_eq!((t.vertical_acceleration, t.lateral_acceleration, t.longitudinal_acceleration), (1.0, 2.0, -3.0));
        assert_eq!(t.speed, 0.0);
        assert_eq!(s.native_channel("roll"), Some(LegacyValue::Float(1.5)));
        assert_eq!(s.native_channel("longitudinal_acceleration"), Some(LegacyValue::Float(-3.0)));
        assert_eq!(s.native_channel("speed"), Some(LegacyValue::Int(0)));
        net.push(DEFAULT_PORT, b"4,5");
        assert!(s.is_running().unwrap());
        assert!(!s.poll(&mut t).unwrap());
        assert_eq!((t.roll, t.pitch, t.yaw), (4.0, 5.0, 3.0), "columns before the failure are updated");
        assert_eq!(s.native_channel("pitch"), Some(LegacyValue::Float(5.0)));
        assert_eq!(s.native_channel("yaw"), Some(LegacyValue::Float(3.0)));
    }
}
