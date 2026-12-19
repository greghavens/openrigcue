//! Test Drive Unlimited Solar Crown (listener `tdusc`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::kinematics::{lateral_speed, tdusc_orientation, vertical_speed, HeaveEstimator, HeaveRule};
use super::packet::{Layout, MotionPacket};
use super::{publish_speed_unreadable, publish_unmapped_as_zero, stationary, CarName, GuardRule, Stationary};
use crate::udp_racing::forward::Forwarder;
use crate::udp_racing::listener_output::python_int;
use crate::udp_racing::parameters::GameErrors;
use crate::udp_racing::socket::{
    socket_creation_failed, DatagramSocket, Endpoint, ImportedPort, ListenerSettings, UdpEndpoint,
};
use crate::udp_racing::unhandled::DispatcherEnds;
use crate::{NativeRead, Source, SourceError};

/// Receive timeout.
const TIMEOUT: Duration = Duration::from_millis(200);
/// Receive buffer size.
const RECEIVE_SIZE: usize = 512;
/// The game sends the 70-float WRC-style packet.
const PACKET_SIZE: usize = 280;
/// `max_rpm` when reading it fails.
const FALLBACK_MAX_RPM: f64 = 20000.0;

/// The TDU Solar Crown listener: synchronous, like DiRT.
pub struct TduscSource {
    socket: Box<dyn DatagramSocket>,
    native_socket: bool,
    socket_assigned: bool,
    forwarder: Arc<Forwarder>,
    connected: bool,
    packet: Option<MotionPacket>,
    heave: Mutex<HeaveEstimator>,
    /// This listener's share of the game errors.
    game_errors: GameErrors,
}

impl TduscSource {
    /// Listen on `127.0.0.1:<settings.port>`.
    pub fn new(settings: &ListenerSettings) -> Self {
        let socket = UdpEndpoint::new(Endpoint::loopback(settings.port, TIMEOUT));
        TduscSource::with_socket(Box::new(socket), Arc::new(Forwarder::default()))
    }

    pub fn from_imported_port(port: ImportedPort) -> Self {
        let socket = UdpEndpoint::from_imported_port(std::net::Ipv4Addr::LOCALHOST, port, TIMEOUT);
        Self::with_native_socket(Box::new(socket), Arc::new(Forwarder::default()))
    }

    fn with_native_socket(socket: Box<dyn DatagramSocket>, forwarder: Arc<Forwarder>) -> Self {
        Self { native_socket: true, ..Self::with_socket(socket, forwarder) }
    }

    /// Use the given socket and forwarder (tests).
    pub fn with_socket(socket: Box<dyn DatagramSocket>, forwarder: Arc<Forwarder>) -> Self {
        TduscSource {
            socket,
            native_socket: false,
            socket_assigned: false,
            forwarder,
            connected: false,
            packet: None,
            heave: Mutex::new(HeaveEstimator::new(HeaveRule::Raw)),
            game_errors: GameErrors::default(),
        }
    }

    /// The texts this listener added to the game errors (a failed bind or timeout setting in
    /// the liveness test), emptied when the receive step takes in a datagram.
    pub fn game_errors(&self) -> &std::collections::BTreeSet<String> {
        self.game_errors.messages()
    }

    fn disconnect(&mut self) {
        self.socket.close();
        self.connected = false;
    }

    /// The receive step: a 280-byte datagram is parsed as an extradata=3 packet from its first 256 bytes and
    /// keeps the game connected; any other length disconnects.
    fn receive(&mut self) -> bool {
        let datagram = match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => datagram,
            Err(_) => {
                self.disconnect();
                return false;
            }
        };
        self.forwarder.forward(&datagram);
        // The game errors are cleared after both branches of the length test.
        self.game_errors.clear();
        if datagram.len() != PACKET_SIZE {
            self.disconnect();
            return false;
        }
        self.packet = MotionPacket::decode_prefix(&datagram, Layout::Extradata3);
        self.connected = true;
        true
    }

    /// Writes every registry channel the listener answers.
    fn publish(&mut self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        // No packet yet: nothing fails, every channel reads 0.
        let Some(p) = self.packet else {
            publish_unmapped_as_zero(t, CarName::Blank);
            return Ok(());
        };
        match stationary(&p, GuardRule::RpmSpeed) {
            Stationary::Unreadable => return publish_speed_unreadable(t, 0.0, CarName::Raised),
            Stationary::Yes => {
                publish_unmapped_as_zero(t, CarName::Blank);
                return Ok(());
            }
            Stationary::No => {}
        }
        let lateral_velocity = -lateral_speed(&p.frame);
        let Some(speed) = python_int(p.speed) else {
            return publish_speed_unreadable(t, lateral_velocity, CarName::Blank);
        };
        // A failed integer conversion leaves the channel as it was (no registry default).
        let rpm = python_int(p.rpm).unwrap_or(t.rpm);
        let gear = python_int(p.gear).unwrap_or(t.gear);
        publish_unmapped_as_zero(t, CarName::Blank);
        t.speed = speed;
        t.rpm = rpm;
        t.max_rpm = p.session.and_then(|s| python_int(s.max_rpm)).unwrap_or(FALLBACK_MAX_RPM);
        t.gear = gear;
        t.suspension_travel_lf = p.suspension_position.front_left / 10000.0;
        t.suspension_travel_lr = p.suspension_position.rear_left / 10000.0;
        t.suspension_travel_rf = p.suspension_position.front_right / 10000.0;
        t.suspension_travel_rr = p.suspension_position.rear_right / 10000.0;
        t.suspension_velocity_lr = p.suspension_velocity.rear_left;
        t.suspension_velocity_rr = p.suspension_velocity.rear_right;
        t.suspension_velocity_lf = p.suspension_velocity.front_left;
        t.suspension_velocity_rf = p.suspension_velocity.front_right;
        t.steering_wheel_angle = p.steer;
        t.longitudinal_acceleration = -p.gforce_lon;
        t.lateral_acceleration = p.gforce_lat;
        (t.pitch, t.yaw, t.roll) = tdusc_orientation(&p.frame);
        t.lateral_velocity = lateral_velocity;
        t.vertical_acceleration =
            -self.heave.get_mut().unwrap_or_else(PoisonError::into_inner).next(p.time, vertical_speed(&p.frame));
        Ok(())
    }

    /// The liveness test (the same state machine as the DiRT listener's).
    fn check_status(&mut self) -> Result<bool, SourceError> {
        if self.connected {
            return Ok(true);
        }
        if let Err(error) = self.socket.reopen() {
            if self.native_socket && socket_creation_failed(&error) {
                if !self.socket_assigned {
                    return Err(
                        DispatcherEnds::new("AttributeError: 'NoneType' object has no attribute 'close'").into()
                    );
                }
                self.disconnect();
                return Ok(false);
            }
            self.socket_assigned = true;
            self.game_errors.record(&error);
            self.disconnect();
            return Ok(false);
        }
        self.socket_assigned = true;
        Ok(match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => {
                self.forwarder.forward(&datagram);
                self.connected = true;
                true
            }
            Err(_) => {
                self.disconnect();
                false
            }
        })
    }
}

impl Source for TduscSource {
    fn id(&self) -> &'static str {
        "tdusc"
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        self.check_status()
    }

    fn receive_native(&mut self, _t: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.receive())
    }
    fn read_native(&self, name: &str) -> NativeRead {
        super::native::read(self.packet, &self.heave, super::native::Kind::Tdusc, name)
    }
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            _ => None,
        }
    }

    /// The receive step, then the channel reads.
    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let received = self.receive();
        self.publish(telemetry)?;
        Ok(received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::udp_racing::codemasters::packet::{encode, field};
    use crate::udp_racing::socket::scripted::ScriptedSocket;

    fn connected() -> (TduscSource, ScriptedSocket) {
        let socket = ScriptedSocket::new();
        let mut source = TduscSource::with_socket(Box::new(socket.clone()), Arc::new(Forwarder::default()));
        socket.push(b"probe");
        assert!(source.is_running().unwrap());
        (source, socket)
    }

    #[test]
    fn channels_of_a_moving_car() {
        // Channel values.
        let (mut source, socket) = connected();
        let packet = encode(
            Layout::Wrc,
            &[
                (field::TIME, 0.25),
                (field::RPM, 4321.9),
                (field::MAX_RPM, 7000.0),
                (field::SPEED, 33.3),
                (field::GEAR, 5.0),
                (field::SUSP_POS_RR, 50.0),
                (field::GFORCE_LON, 0.5),
                (field::GFORCE_LAT, 0.25),
                (field::STEER, -0.5),
                (field::RX, -1.0),
                (field::FY, -1.0),
                (field::XV, 3.0),
                (field::ZV, 1.0),
            ],
        );
        socket.push(&packet);
        let mut t = Telemetry::off();
        assert!(source.poll(&mut t).unwrap());
        assert_eq!((t.rpm, t.max_rpm, t.speed, t.gear), (4321.0, 7000.0, 33.0, 5.0));
        assert_eq!(t.suspension_travel_rr, 50.0 / 10000.0);
        assert_eq!((t.longitudinal_acceleration, t.lateral_acceleration, t.steering_wheel_angle), (-0.5, 0.25, -0.5));
        // r = (-1,0,0), f = (0,-1,0) negate to the identity matrix: all angles 0.
        assert_eq!((t.pitch, t.yaw, t.roll.abs()), (0.0, 0.0, 0.0));
        assert_eq!(t.lateral_velocity, 3.0);
        // up = (fy*rz - fz*ry, fz*rx - fx*rz, fx*ry - fy*rx) = (0, 0, -1): vs = -1, negated result.
        assert_eq!(t.vertical_acceleration, -(-1.0 / 0.25));
    }
}
