//! HyperStorm (listener `hyperstorm`): seven little-endian floats per datagram.

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::socket::ImportedPort;
pub use super::socket::ListenerSettings;
use super::support::channels::{publish_speed_unreadable, zero_listener_channels};
use super::support::net::{timeout_secs, Endpoint, Network, SystemNetwork};
use super::support::pymath::{native_int, trunc};
use super::support::receiver::Receiver;
use super::support::wire::{Fields, Short};
use super::unhandled::DispatcherEnds;
use crate::{Source, SourceError};

/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 20741;
const RECEIVE_SIZE: usize = 2000;
const PACKET_LEN: usize = 28;

/// One HyperStorm packet (seven little-endian floats).
#[derive(Debug, Clone, Copy, PartialEq)]
struct HyperStormPacket {
    pitch: f64,
    yaw: f64,
    roll: f64,
    lateral_acceleration: f64,
    vertical_acceleration: f64,
    longitudinal_acceleration: f64,
    speed: f64,
}

impl HyperStormPacket {
    fn parse(data: &[u8]) -> Result<Self, Short> {
        let f = Fields::new(data);
        Ok(HyperStormPacket {
            pitch: f.f32(0)?,
            yaw: f.f32(4)?,
            roll: f.f32(8)?,
            lateral_acceleration: f.f32(12)?,
            vertical_acceleration: f.f32(16)?,
            longitudinal_acceleration: f.f32(20)?,
            speed: f.f32(24)?,
        })
    }
}

/// The HyperStorm listener.
pub struct HyperStormSource {
    receiver: Receiver,
    datagram: Vec<u8>,
    packet: Option<HyperStormPacket>,
}

impl HyperStormSource {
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
            packet: None,
        }
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let endpoint = Endpoint::loopback(settings.port, timeout_secs(1.0 / 7.0));
        HyperStormSource { receiver: Receiver::new(net, endpoint, RECEIVE_SIZE), datagram: Vec::new(), packet: None }
    }

    /// Writes the channels from the stored packet, absent until the first packet, so
    /// every mapped read fails before it; a NaN or infinite speed has no integer value and fails too. Both end
    /// the tick after `lateral_velocity` ([`publish_speed_unreadable`]); `car_name` and `lateral_velocity` are
    /// not mapped and read 0.
    fn write_channels(&self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        let Some((p, speed)) = self.packet.and_then(|p| Some((p, trunc(p.speed)?))) else {
            return publish_speed_unreadable(t, Some(String::new()), 0.0);
        };
        zero_listener_channels(t);
        t.speed = speed;
        t.lateral_acceleration = p.lateral_acceleration;
        t.vertical_acceleration = p.vertical_acceleration;
        t.longitudinal_acceleration = p.longitudinal_acceleration;
        t.yaw = p.yaw;
        t.roll = -p.roll;
        t.pitch = p.pitch;
        Ok(())
    }
}

impl Source for HyperStormSource {
    fn id(&self) -> &'static str {
        "hyperstorm"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        let value = match name {
            "speed" => return native_int(self.packet?.speed),
            "lateral_acceleration" => self.packet?.lateral_acceleration,
            "vertical_acceleration" => self.packet?.vertical_acceleration,
            "longitudinal_acceleration" => self.packet?.longitudinal_acceleration,
            "yaw" => self.packet?.yaw,
            "roll" => -self.packet?.roll,
            "pitch" => self.packet?.pitch,
            _ => return Some(LegacyValue::Int(0)),
        };
        Some(LegacyValue::Float(value))
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.native_channel(name).is_none()
    }

    /// The liveness test: a 28-byte datagram.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let running = match self.receiver.receive_once() {
            Ok(data) => {
                self.datagram = data;
                self.datagram.len() == PACKET_LEN
            }
            Err(_) => false,
        };
        Ok(running)
    }

    /// The receive step.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.datagram.len() == PACKET_LEN;
        if fresh {
            self.packet = HyperStormPacket::parse(&self.datagram).ok();
        }
        Ok(fresh)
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

    fn datagram(values: [f32; 7]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn channels() {
        // Channels: speed as an integer, roll negated, others as sent, else 0
        let net = FakeNetwork::default();
        let mut s = HyperStormSource::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        net.push(DEFAULT_PORT, &datagram([1.5, 2.5, 3.5, 0.1, 0.2, 0.3, 12.9]));
        s.is_running().unwrap();
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.pitch, t.yaw, t.roll, t.speed), (1.5, 2.5, -3.5, 12.0));
        assert_eq!(t.lateral_acceleration, f64::from(0.1f32));
        assert_eq!(t.longitudinal_acceleration, f64::from(0.3f32));
        assert_eq!(t.gear, 0.0);
        assert_eq!(s.native_channel("speed"), Some(LegacyValue::Int(12)));
        assert_eq!(s.native_channel("roll"), Some(LegacyValue::Float(-3.5)));
        assert_eq!(s.native_channel("rpm"), Some(LegacyValue::Int(0)));
    }
}
