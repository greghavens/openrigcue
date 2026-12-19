//! WRC Generations (listener `wrc`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::kinematics::{frame_yaw, lateral_speed, roll_degrees, vertical_speed, HeaveEstimator, HeaveRule};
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
const TIMEOUT: Duration = Duration::from_millis(100);
/// Receive buffer size.
const RECEIVE_SIZE: usize = 512;
/// `max_rpm` when reading it fails.
const FALLBACK_MAX_RPM: f64 = 20000.0;

/// The WRC Generations listener: every probe binds a new socket that the next receive step reads from.
pub struct WrcSource {
    socket: Box<dyn DatagramSocket>,
    native_socket: bool,
    socket_assigned: bool,
    forwarder: Arc<Forwarder>,
    packet: Option<MotionPacket>,
    heave: Mutex<HeaveEstimator>,
    /// This listener's share of the game errors.
    game_errors: GameErrors,
}

impl WrcSource {
    /// Listen on `127.0.0.1:<settings.port>`.
    pub fn new(settings: &ListenerSettings) -> Self {
        let socket = UdpEndpoint::new(Endpoint::loopback(settings.port, TIMEOUT));
        WrcSource::with_socket(Box::new(socket), Arc::new(Forwarder::default()))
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
        WrcSource {
            socket,
            native_socket: false,
            socket_assigned: false,
            forwarder,
            packet: None,
            heave: Mutex::new(HeaveEstimator::new(HeaveRule::HoldLastNonZero)),
            game_errors: GameErrors::default(),
        }
    }

    /// The texts this listener added to the game errors (a failed bind or timeout setting in
    /// the liveness test), emptied when the receive step takes in a datagram.
    pub fn game_errors(&self) -> &std::collections::BTreeSet<String> {
        self.game_errors.messages()
    }

    /// The receive step: one datagram; only a 280-byte packet (70 floats) is parsed.
    fn receive(&mut self) -> bool {
        match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => {
                self.forwarder.forward(&datagram);
                // The game errors are cleared after the length test.
                self.game_errors.clear();
                let parsed = MotionPacket::decode(&datagram, Layout::Wrc);
                let fresh = parsed.is_some();
                if parsed.is_some() {
                    self.packet = parsed;
                }
                fresh
            }
            Err(_) => {
                self.socket.close();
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
        let lateral_velocity = -lateral_speed(&p.frame);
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
        t.suspension_travel_lf = p.suspension_position.front_left / 2.5;
        t.suspension_travel_lr = p.suspension_position.rear_left / 2.5;
        t.suspension_travel_rf = p.suspension_position.front_right / 2.5;
        t.suspension_travel_rr = p.suspension_position.rear_right / 2.5;
        t.suspension_velocity_lr = p.suspension_velocity.rear_left;
        t.suspension_velocity_rr = p.suspension_velocity.rear_right;
        t.suspension_velocity_lf = p.suspension_velocity.front_left;
        t.suspension_velocity_rf = p.suspension_velocity.front_right;
        t.steering_wheel_angle = p.steer;
        t.longitudinal_acceleration = -p.gforce_lon;
        t.lateral_acceleration = p.gforce_lat;
        // Roll from `rz`; a failed roll makes the dispatcher store 0.
        t.roll = roll_degrees(p.frame.right[2]).unwrap_or(0.0);
        t.pitch = 0.0;
        t.yaw = frame_yaw(&p.frame);
        t.lateral_velocity = lateral_velocity;
        t.vertical_acceleration =
            self.heave.get_mut().unwrap_or_else(PoisonError::into_inner).next(p.time, vertical_speed(&p.frame)) * 2.0;
        Ok(())
    }

    /// The liveness test: bind a new socket every call and wait up to 0.1 s for a datagram;
    /// the socket stays open for the receive step.
    fn check_status(&mut self) -> Result<bool, SourceError> {
        if let Err(error) = self.socket.reopen() {
            if self.native_socket && socket_creation_failed(&error) {
                if !self.socket_assigned {
                    return Err(
                        DispatcherEnds::new("AttributeError: 'NoneType' object has no attribute 'close'").into()
                    );
                }
                self.socket.close();
                return Ok(false);
            }
            self.socket_assigned = true;
            self.game_errors.record(&error);
            self.socket.close();
            return Ok(false);
        }
        self.socket_assigned = true;
        Ok(match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => {
                self.forwarder.forward(&datagram);
                true
            }
            Err(_) => {
                self.socket.close();
                false
            }
        })
    }
}

impl Source for WrcSource {
    fn id(&self) -> &'static str {
        "wrc"
    }

    fn is_running(&mut self) -> Result<bool, SourceError> {
        self.check_status()
    }

    fn receive_native(&mut self, _t: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.receive())
    }
    fn read_native(&self, name: &str) -> NativeRead {
        super::native::read(self.packet, &self.heave, super::native::Kind::Wrc, name)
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

    fn source() -> (WrcSource, ScriptedSocket) {
        let socket = ScriptedSocket::new();
        (WrcSource::with_socket(Box::new(socket.clone()), Arc::new(Forwarder::default())), socket)
    }

    #[test]
    fn channels_of_a_moving_car() {
        // Channels: /2.5 travel, -gforce_lon, roll from rz, pitch 0, -lateral, heave * 2.
        let (mut source, socket) = source();
        socket.push(b"probe");
        source.is_running().unwrap();
        let packet = encode(
            Layout::Wrc,
            &[
                (field::TIME, 0.5),
                (field::RPM, 300.0),
                (field::SPEED, 12.9),
                (field::GEAR, 2.0),
                (field::MAX_RPM, 800.0),
                (field::SUSP_POS_FL, 5.0),
                (field::GFORCE_LON, 0.25),
                (field::GFORCE_LAT, -1.0),
                (field::STEER, 0.75),
                (field::RX, 0.6),
                (field::RZ, 0.5),
                (field::FY, 1.0),
                (field::XV, 1.0),
                (field::ZV, 2.0),
            ],
        );
        socket.push(&packet);
        let mut t = Telemetry::off();
        assert!(source.poll(&mut t).unwrap());
        assert_eq!((t.rpm, t.max_rpm, t.gear, t.speed), (3000.0, 8000.0, 2.0, 12.0));
        assert_eq!(t.suspension_travel_lf, 2.0);
        assert_eq!((t.longitudinal_acceleration, t.lateral_acceleration, t.steering_wheel_angle), (-0.25, -1.0, 0.75));
        assert!((t.roll - 30.0).abs() < 1e-9);
        assert_eq!(t.pitch, 0.0);
        assert_eq!(t.yaw, yaw_reference(0.6, 0.5));
        assert_eq!(t.lateral_velocity, -(f64::from(0.6f32) * 1.0 + 0.5 * 2.0));
        // up = (fy*rz - fz*ry, fz*rx - fx*rz, fx*ry - fy*rx) = (0.5, 0, -0.6): vs = 0.5*1 - 0.6*2
        let vs = 0.5 * 1.0 + -f64::from(0.6f32) * 2.0;
        assert_eq!(t.vertical_acceleration, vs / 0.5 * 2.0);
    }

    fn yaw_reference(rx: f32, rz: f32) -> f64 {
        crate::udp_racing::codemasters::kinematics::yaw_degrees(f64::from(rx), f64::from(rz))
    }
}
