//! DiRT 2/3/4, DiRT Rally (2.0), DiRT Showdown, F1 2011/2012 (listener `dirt`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::kinematics::{
    frame_pitch, frame_yaw, lateral_speed, roll_degrees, vertical_speed, HeaveEstimator, HeaveRule,
};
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
/// `max_rpm` when the packet has no `max_rpm` field.
const FALLBACK_MAX_RPM: f64 = 20000.0;

/// Which DiRT game an open window title names, checked in this order: `"DiRT 3"`, `"DiRT 4"`,
/// `"DiRT Rally"`, `"DiRT Rally 2.0"` (a DiRT Rally 2.0 window therefore answers `"dirtrally"`).
/// This is the `game` channel.
pub fn game_from_windows<S: AsRef<str>>(windows: &[S]) -> Option<&'static str> {
    [("DiRT 3", "dirt3"), ("DiRT 4", "dirt4"), ("DiRT Rally", "dirtrally"), ("DiRT Rally 2.0", "dirtrally2.0")]
        .into_iter()
        .find(|(needle, _)| windows.iter().any(|w| w.as_ref().contains(needle)))
        .map(|(_, game)| game)
}

/// The DiRT listener: synchronous, one datagram per `is_running` probe and one per `poll`.
pub struct DirtSource {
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

impl DirtSource {
    /// Listen on `127.0.0.1:<settings.port>`.
    pub fn new(settings: &ListenerSettings) -> Self {
        let socket = UdpEndpoint::new(Endpoint::loopback(settings.port, TIMEOUT));
        DirtSource::with_socket(Box::new(socket), Arc::new(Forwarder::default()))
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
        DirtSource {
            socket,
            native_socket: false,
            socket_assigned: false,
            forwarder,
            connected: false,
            packet: None,
            game_errors: GameErrors::default(),
            heave: Mutex::new(HeaveEstimator::new(HeaveRule::HoldLastNonZero)),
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

    /// The receive step: one datagram; a 152-byte extradata=1 packet is parsed but marks
    /// the game as not connected; anything else is parsed as an extradata=3 packet from its first 256 bytes.
    fn receive(&mut self) -> bool {
        let datagram = match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => datagram,
            Err(_) => {
                self.disconnect();
                return false;
            }
        };
        self.forwarder.forward(&datagram);
        if datagram.len() == Layout::Extradata1.bytes() {
            self.packet = MotionPacket::decode(&datagram, Layout::Extradata1);
            self.connected = false;
            self.game_errors.clear();
            return true;
        }
        match MotionPacket::decode_prefix(&datagram, Layout::Extradata3) {
            Some(packet) => {
                self.packet = Some(packet);
                self.connected = true;
                self.game_errors.clear();
                true
            }
            None => {
                self.disconnect();
                false
            }
        }
    }

    /// Writes every registry channel the listener answers.
    fn publish(&mut self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        // No packet yet: nothing fails, every channel reads 0.
        let Some(p) = self.packet else {
            publish_unmapped_as_zero(t, CarName::Blank);
            return Ok(());
        };
        match stationary(&p, GuardRule::RpmTimesTenSpeedPitch) {
            Stationary::Unreadable => return publish_speed_unreadable(t, 0.0, CarName::Raised),
            Stationary::Yes => {
                publish_unmapped_as_zero(t, CarName::Blank);
                return Ok(());
            }
            Stationary::No => {}
        }
        let lateral_velocity = lateral_speed(&p.frame);
        let Some(speed) = python_int(p.speed) else {
            return publish_speed_unreadable(t, lateral_velocity, CarName::Blank);
        };
        // A failed integer conversion leaves the channel as it was (no registry default).
        let rpm = python_int(p.rpm * 10.0).unwrap_or(t.rpm);
        let gear = python_int(p.gear).unwrap_or(t.gear);
        publish_unmapped_as_zero(t, CarName::Blank);
        t.speed = speed;
        t.rpm = rpm;
        t.max_rpm = p.session.and_then(|s| python_int(s.max_rpm * 10.0)).unwrap_or(FALLBACK_MAX_RPM);
        t.gear = gear;
        t.suspension_travel_lf = p.suspension_position.front_left / 10000.0;
        t.suspension_travel_lr = p.suspension_position.rear_left / 10000.0;
        t.suspension_travel_rf = p.suspension_position.front_right / 10000.0;
        t.suspension_travel_rr = p.suspension_position.rear_right / 10000.0;
        t.suspension_velocity_lf = p.suspension_velocity.front_left;
        t.suspension_velocity_lr = p.suspension_velocity.rear_left;
        t.suspension_velocity_rf = p.suspension_velocity.front_right;
        t.suspension_velocity_rr = p.suspension_velocity.rear_right;
        t.steering_wheel_angle = p.steer;
        t.longitudinal_acceleration = p.gforce_lon * 10.0;
        t.lateral_acceleration = p.gforce_lat * 10.0;
        // A failed roll computation makes the dispatcher store 0 for roll.
        t.roll = roll_degrees(p.frame.right[1]).map_or(0.0, |roll| -roll);
        t.pitch = frame_pitch(&p.frame);
        t.yaw = frame_yaw(&p.frame);
        t.lateral_velocity = lateral_velocity;
        t.vertical_acceleration =
            self.heave.get_mut().unwrap_or_else(PoisonError::into_inner).next(p.time, vertical_speed(&p.frame)) * 2.0;
        Ok(())
    }

    /// The liveness test: while not connected, rebind and wait up to 0.2 s for a datagram.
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

impl Source for DirtSource {
    fn id(&self) -> &'static str {
        "dirt"
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        self.check_status()
    }

    fn receive_native(&mut self, _t: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.receive())
    }
    fn read_native(&self, name: &str) -> NativeRead {
        super::native::read(self.packet, &self.heave, super::native::Kind::Dirt, name)
    }
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            _ => None,
        }
    }

    /// The receive step, then the channel reads; channels are published every tick, as the dispatcher reads them
    /// whatever the receive step did.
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

    fn source() -> (DirtSource, ScriptedSocket) {
        let socket = ScriptedSocket::new();
        (DirtSource::with_socket(Box::new(socket.clone()), Arc::new(Forwarder::default())), socket)
    }

    /// A moving car: right = +x, forward = +y (pitch 90, yaw 90), up = -z, vertical speed 2 m/s.
    fn moving(layout: Layout, extra: &[(usize, f32)]) -> Vec<u8> {
        let mut fields = vec![
            (field::TIME, 1.0),
            (field::SPEED, 25.7),
            (field::RPM, 512.5),
            (field::GEAR, 3.0),
            (field::RX, 1.0),
            (field::FY, 1.0),
            (field::ZV, -2.0),
            (field::XV, 0.5),
        ];
        fields.extend_from_slice(extra);
        encode(layout, &fields)
    }

    fn connect(source: &mut DirtSource, socket: &ScriptedSocket) {
        socket.push(b"probe");
        assert!(source.is_running().unwrap());
    }

    #[test]
    fn receive_data_maps_extradata3_channels() {
        // Channel values.
        let (mut source, socket) = source();
        connect(&mut source, &socket);
        let mut packet = moving(
            Layout::Extradata3,
            &[
                (field::MAX_RPM, 750.0),
                (field::SUSP_POS_FL, 100.0),
                (field::SUSP_POS_RL, 200.0),
                (field::SUSP_POS_FR, 300.0),
                (field::SUSP_POS_RR, 400.0),
                (field::SUSP_VEL_FL, 1.5),
                (field::STEER, -0.25),
                (field::GFORCE_LON, 0.5),
                (field::GFORCE_LAT, -0.25),
            ],
        );
        packet.extend_from_slice(&[0; 8]); // DiRT Rally sends 264 bytes; only the first 256 are parsed.
        socket.push(&packet);
        let mut t = Telemetry::off();
        assert!(source.poll(&mut t).unwrap());
        assert_eq!(t.rpm, 5125.0);
        assert_eq!(t.max_rpm, 7500.0);
        assert_eq!(t.gear, 3.0);
        assert_eq!(t.speed, 25.0);
        assert_eq!(t.suspension_travel_lf, 100.0 / 10000.0);
        assert_eq!(t.suspension_travel_lr, 200.0 / 10000.0);
        assert_eq!(t.suspension_travel_rf, 300.0 / 10000.0);
        assert_eq!(t.suspension_travel_rr, 400.0 / 10000.0);
        assert_eq!(t.suspension_velocity_lf, 1.5);
        assert_eq!(t.steering_wheel_angle, -0.25);
        assert_eq!(t.longitudinal_acceleration, 5.0);
        assert_eq!(t.lateral_acceleration, -2.5);
        assert_eq!((t.pitch, t.yaw, t.lateral_velocity), (90.0, 90.0, 0.5));
        assert_eq!(t.roll, -0.0);
        // First frame: (2 - 0) / (1 - 0) * 2.
        assert_eq!(t.vertical_acceleration, 4.0);
        assert!(source.is_running().unwrap());
    }
}
