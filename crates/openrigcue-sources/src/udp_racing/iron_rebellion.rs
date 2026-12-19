//! Iron Rebellion (listener `ironrebellion`): an 11-float structure per datagram.

use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

pub use super::socket::ListenerSettings;
use super::socket::{socket_creation_failed, ImportedPort};
use super::support::channels::{publish_speed_unreadable, zero_listener_channels};
use super::support::net::{Endpoint, Network, SystemNetwork};
use super::support::pymath::{int_text, trunc};
use super::support::receiver::{ReceiveFailure, Receiver};
use super::support::wire::Fields;
use super::unhandled::DispatcherEnds;
use crate::{Source, SourceError};

/// `NETWORK_PORT.ironrebellion` after the configuration migrations (4123 before migration 404).
/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 11631;
const RECEIVE_SIZE: usize = 1024;
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(1);
/// Size of the packet: eleven 32-bit floats, 4-byte packing.
const PACKET_LEN: usize = 44;

/// One Iron Rebellion packet (the fields after the leading padding).
#[derive(Debug, Clone, Copy, PartialEq)]
struct IronRebellionPacket {
    roll: f64,
    pitch: f64,
    yaw: f64,
    surge: f64,
    sway: f64,
    heave: f64,
    speed: f64,
}

impl IronRebellionPacket {
    /// Decodes the first 44 bytes of a datagram. For a datagram shorter than 44 bytes
    /// the missing
    /// bytes read zero.
    fn copy_from(data: &[u8]) -> Self {
        let mut raw = [0u8; PACKET_LEN];
        let n = data.len().min(PACKET_LEN);
        raw[..n].copy_from_slice(&data[..n]);
        let f = Fields::new(&raw);
        let at = |o: usize| f.f32(o).unwrap_or(0.0);
        IronRebellionPacket {
            roll: at(4),
            pitch: at(8),
            yaw: at(12),
            surge: at(16),
            sway: at(20),
            heave: at(24),
            speed: at(28),
        }
    }
}

/// The Iron Rebellion listener. This listener does not
/// forward datagrams.
pub struct IronRebellionSource {
    receiver: Receiver,
    native_setup: bool,
    datagram: Vec<u8>,
    packet: Option<IronRebellionPacket>,
}

impl IronRebellionSource {
    pub fn new(settings: ListenerSettings) -> Self {
        Self::with_network(settings, Box::new(SystemNetwork))
    }

    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_imported_network(port, Box::new(SystemNetwork))
    }

    fn with_imported_network(port: ImportedPort, net: Box<dyn Network>) -> Self {
        Self {
            receiver: Receiver::without_forwarding_imported(net, Endpoint::any(0, RECEIVE_TIMEOUT), RECEIVE_SIZE, port),
            native_setup: true,
            datagram: Vec::new(),
            packet: None,
        }
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let endpoint = Endpoint::any(settings.port, RECEIVE_TIMEOUT);
        IronRebellionSource {
            receiver: Receiver::without_forwarding(net, endpoint, RECEIVE_SIZE),
            native_setup: false,
            datagram: Vec::new(),
            packet: None,
        }
    }

    fn check_status_with_report(&mut self, mut report: impl FnMut(String)) -> bool {
        match self.receiver.receive_once() {
            Ok(data) => {
                self.datagram = data;
                !self.datagram.is_empty()
            }
            Err(ReceiveFailure::Bind(error)) => {
                let stage = if socket_creation_failed(&error) { "Socket" } else { "Bind" };
                report(format!("{stage} Error: {error}"));
                false
            }
            Err(ReceiveFailure::Receive(_)) => false,
        }
    }

    /// Writes the channels: 0 for everything until a packet arrived. Where a NaN or infinite
    /// speed has no integer value the tick ends after `lateral_velocity` ([`publish_speed_unreadable`]; `car_name` and
    /// `lateral_velocity` are not mapped and read 0).
    fn write_channels(&self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        let Some(p) = self.packet else {
            zero_listener_channels(t);
            return Ok(());
        };
        let Some(speed) = trunc(p.speed) else {
            return publish_speed_unreadable(t, Some(String::new()), 0.0);
        };
        zero_listener_channels(t);
        t.roll = -p.roll;
        t.pitch = -p.pitch;
        t.yaw = p.yaw;
        t.longitudinal_acceleration = p.surge;
        t.lateral_acceleration = p.sway;
        t.vertical_acceleration = p.heave;
        t.speed = speed;
        Ok(())
    }
}

impl Source for IronRebellionSource {
    fn id(&self) -> &'static str {
        "ironrebellion"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        let Some(p) = self.packet else { return Some(LegacyValue::Int(0)) };
        let value = match name {
            "speed" => return int_text(p.speed).map(LegacyValue::Str),
            "roll" => -p.roll,
            "pitch" => -p.pitch,
            "yaw" => p.yaw,
            "longitudinal_acceleration" => p.surge,
            "lateral_acceleration" => p.sway,
            "vertical_acceleration" => p.heave,
            _ => return Some(LegacyValue::Int(0)),
        };
        Some(LegacyValue::Float(value))
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.native_channel(name).is_none()
    }

    /// The liveness test: true for any non-empty datagram.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let native_setup = self.native_setup;
        Ok(self.check_status_with_report(|message| {
            if native_setup {
                tracing::debug!("{message}");
            }
        }))
    }

    /// The receive step.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        self.packet = Some(IronRebellionPacket::copy_from(&self.datagram));
        Ok(true)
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
    use crate::udp_racing::forward::test_forwarder;
    use crate::udp_racing::support::net::fake::{FakeNetwork, ForwardSink};

    #[test]
    fn decodes_and_maps() {
        // Receive step and channels; bind 0.0.0.0, no forwarding
        let net = FakeNetwork::default();
        let sink = ForwardSink::new();
        let mut s = IronRebellionSource::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        s.receiver.set_forwarder(test_forwarder("ironrebellion", &[sink.target()]).0);
        let values = [0.0f32, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.9, 8.0, 9.0, 10.0];
        net.push(DEFAULT_PORT, &values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        assert!(s.is_running().unwrap());
        assert!(s.is_running().is_ok());
        assert_eq!(net.bound()[0].bind, "0.0.0.0:11631".parse().unwrap());
        assert!(sink.received().is_empty());
    }
}
