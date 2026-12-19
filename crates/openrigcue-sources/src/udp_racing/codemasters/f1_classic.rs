//! F1 2013, 2014, 2015, 2016 and 2017 (listener `f1`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::kinematics::{
    frame_pitch, frame_yaw, lateral_speed, roll_degrees, vertical_speed, HeaveEstimator, HeaveRule,
};
use super::packet::MotionPacket;
use super::probe::{parse_extradata, ProbeReceiver};
use super::{publish_speed_unreadable, publish_unmapped_as_zero, CarName};
use crate::udp_racing::forward::Forwarder;
use crate::udp_racing::listener_output::{python_index, python_int};
use crate::udp_racing::parameters::GameErrors;
use crate::udp_racing::socket::{DatagramSocket, Endpoint, ImportedPort, ListenerSettings, UdpEndpoint};
use crate::udp_racing::unhandled::DispatcherEnds;
use crate::{NativeRead, Source, SourceError};

/// Receive timeout.
const TIMEOUT: Duration = Duration::from_millis(200);
/// Speed factor 0.6214 (binary64 0x3fe3e28240b78034).
const SPEED_FACTOR: f64 = 0.6214;

/// The 2016 team table (13 slots, indexed by `team_info`), used when the packet has no `era` or `era == -1`.
const VEHICLES_2016: [Option<&str>; 13] = [
    Some("Redbull"),
    Some("Ferrari"),
    Some("McLaren"),
    Some("Lotus"),
    Some("Mercedes"),
    Some("Sauber"),
    Some("Force India"),
    Some("Williams"),
    Some("Toro Rosso"),
    Some("Caterham"),
    Some("Marussia"),
    Some("Haas"),
    Some("Manor"),
];
/// The 2017 team table (12 slots), used when `era == 2017`.
const VEHICLES_2017: [Option<&str>; 12] = [
    Some("Redbull"),
    Some("Ferrari"),
    Some("McLaren"),
    Some("Renault"),
    Some("Mercedes"),
    Some("Sauber"),
    Some("Force India"),
    Some("Williams"),
    Some("Toro Rosso"),
    None,
    None,
    Some("Haas"),
];
/// The 2017 classic-car table (13 slots), used when `era == 1980`.
const VEHICLES_2017_CLASSIC: [Option<&str>; 13] = [
    Some("Williams 1992"),
    Some("McLaren 1988"),
    Some("McLaren 2008"),
    Some("Ferrari 2004"),
    Some("Ferrari 1995"),
    Some("Ferrari 2007"),
    Some("McLaren 1998"),
    Some("Williams 1996"),
    Some("Renault 2006"),
    None,
    Some("Ferrari 2002"),
    Some("Redbull 2010"),
    Some("McLaren 1991"),
];

/// The `car_name` channel: the era is the packet's `era` as an integer (-1
/// when the packet has no `era` or it is not finite); era -1 looks up the 2016 table by `team_info`
/// and answers 0 on any failure; era 2017 / 1980 look up the 2017 /
/// 2017 classic table, where a NaN or out-of-range `team_info` is a failed read; any other era answers 0.
/// A negative index counts from the end of the table; an empty table slot answers `None`.
pub fn car_name(packet: &MotionPacket) -> CarName {
    let era = packet.extended.and_then(|e| python_int(e.era)).unwrap_or(-1.0);
    let (table, failure): (&[Option<&'static str>], CarName) = if era == -1.0 {
        (&VEHICLES_2016, CarName::Blank)
    } else if era == 2017.0 {
        (&VEHICLES_2017, CarName::Raised)
    } else if era == 1980.0 {
        (&VEHICLES_2017_CLASSIC, CarName::Raised)
    } else {
        return CarName::Blank;
    };
    let slot = packet
        .session
        .and_then(|session| python_int(session.team_info))
        .and_then(|team| python_index(team as i64, table.len()));
    match slot {
        Some(index) => table[index].map_or(CarName::Blank, CarName::Named),
        None => failure,
    }
}

pub(super) fn native_car_name(packet: Option<MotionPacket>) -> Option<LegacyValue> {
    let Some(packet) = packet else { return Some(LegacyValue::Int(0)) };
    let era = packet.extended.and_then(|e| python_int(e.era)).unwrap_or(-1.0);
    let table: &[Option<&str>] = if era == -1.0 {
        &VEHICLES_2016
    } else if era == 2017.0 {
        &VEHICLES_2017
    } else if era == 1980.0 {
        &VEHICLES_2017_CLASSIC
    } else {
        return Some(LegacyValue::Int(0));
    };
    let slot =
        packet.session.and_then(|s| python_int(s.team_info)).and_then(|team| python_index(team as i64, table.len()));
    match slot {
        Some(index) => Some(table[index].map_or(LegacyValue::None, |name| LegacyValue::Str(name.into()))),
        None if era == -1.0 => Some(LegacyValue::Int(0)),
        None => None,
    }
}

/// Which F1 (or GRID 2) game an open window title names, checked in table order.
/// This is the `game` channel.
pub fn game_from_windows<S: AsRef<str>>(windows: &[S]) -> Option<&'static str> {
    [
        ("F1 2013", "f12013"),
        ("F1 2014", "f12014"),
        ("F1 2015", "f12015"),
        ("F1 2016", "f12016"),
        ("F1 2017", "f12017"),
        ("GRID 2", "grid2"),
    ]
    .into_iter()
    .find(|(needle, _)| windows.iter().any(|w| w.as_ref().contains(needle)))
    .map(|(_, game)| game)
}

/// The F1 2013–2017 listener: a fresh socket on every probe, bound to all interfaces for consoles.
pub struct F1ClassicSource {
    receiver: ProbeReceiver,
    packet: Option<MotionPacket>,
    heave: Mutex<HeaveEstimator>,
}

impl F1ClassicSource {
    /// Listen on `0.0.0.0:<settings.port>`.
    pub fn new(settings: &ListenerSettings) -> Self {
        let socket = UdpEndpoint::new(Endpoint::any_interface(settings.port, TIMEOUT));
        F1ClassicSource::with_socket(Box::new(socket), Arc::new(Forwarder::default()))
    }

    /// Keeps the configured port as any integer; bind checks its range on every probe.
    pub fn from_imported_port(port: ImportedPort) -> Self {
        let socket = UdpEndpoint::from_imported_port(std::net::Ipv4Addr::UNSPECIFIED, port, TIMEOUT);
        Self::with_socket(Box::new(socket), Arc::new(Forwarder::default()))
    }

    /// Use the given socket and forwarder (tests).
    pub fn with_socket(socket: Box<dyn DatagramSocket>, forwarder: Arc<Forwarder>) -> Self {
        F1ClassicSource {
            receiver: ProbeReceiver::new(socket, forwarder, Some(GameErrors::default())),
            packet: None,
            heave: Mutex::new(HeaveEstimator::new(HeaveRule::HoldLastNonZero)),
        }
    }

    /// The texts this listener added to the game errors (a failed bind or timeout setting in
    /// the liveness test), emptied when the receive step parses a datagram.
    pub fn game_errors(&self) -> &std::collections::BTreeSet<String> {
        static NONE: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        self.receiver.game_errors.as_ref().map_or(&NONE, GameErrors::messages)
    }

    fn receive(&mut self) -> bool {
        let fresh = self.receiver.data().and_then(parse_extradata);
        if fresh.is_some() {
            if let Some(errors) = self.receiver.game_errors.as_mut() {
                errors.clear();
            }
        }
        self.packet = fresh.or(self.packet);
        fresh.is_some()
    }

    /// Writes every registry channel the listener answers.
    fn publish(&mut self, t: &mut Telemetry) -> Result<(), DispatcherEnds> {
        // No packet yet: every read fails except `car_name`, whose era -1 lookup
        // answers 0 on failure.
        let Some(p) = self.packet else { return publish_speed_unreadable(t, 0.0, CarName::Blank) };
        let angular = p.extended.map(|e| e.angular_velocity);
        let lateral_velocity = angular.map_or_else(|| lateral_speed(&p.frame), |a| a[0] * 10.0);
        let Some(speed) = python_int(p.speed * SPEED_FACTOR) else {
            return publish_speed_unreadable(t, lateral_velocity, car_name(&p));
        };
        // A failed integer conversion leaves the channel as it was (no registry default).
        let rpm = python_int(p.rpm).unwrap_or(t.rpm);
        let max_rpm = p.session.and_then(|s| python_int(s.max_rpm)).unwrap_or(t.max_rpm);
        // The gear: truncate first, then subtract 1.
        let gear = python_int(p.gear).map_or(t.gear, |gear| gear - 1.0);
        publish_unmapped_as_zero(t, car_name(&p));
        t.speed = speed;
        t.rpm = rpm;
        t.max_rpm = max_rpm;
        t.gear = gear;
        t.suspension_travel_lf = p.suspension_position.front_left / 1000.0;
        t.suspension_travel_lr = p.suspension_position.rear_left / 1000.0;
        t.suspension_travel_rf = p.suspension_position.front_right / 1000.0;
        t.suspension_travel_rr = p.suspension_position.rear_right / 1000.0;
        t.suspension_velocity_lr = p.suspension_velocity.rear_left;
        t.suspension_velocity_rr = p.suspension_velocity.rear_right;
        t.suspension_velocity_lf = p.suspension_velocity.front_left;
        t.suspension_velocity_rf = p.suspension_velocity.front_right;
        t.steering_wheel_angle = p.steer * 10.0;
        t.vertical_acceleration = match p.extended {
            Some(extended) => extended.gforce_vert,
            None => self.heave.get_mut().unwrap_or_else(PoisonError::into_inner).next(p.time, vertical_speed(&p.frame)),
        };
        t.lateral_acceleration = p.gforce_lat;
        t.longitudinal_acceleration = p.gforce_lon * 10.0;
        t.longitudinal_velocity = angular.map_or(0.0, |a| a[2]);
        t.vertical_velocity = angular.map_or(0.0, |a| a[1]);
        t.lateral_velocity = lateral_velocity;
        // A failed roll computation makes the dispatcher store 0 for roll.
        t.roll = roll_degrees(p.frame.right[1]).unwrap_or(0.0);
        t.pitch = frame_pitch(&p.frame);
        t.yaw = frame_yaw(&p.frame);
        Ok(())
    }
}

impl Source for F1ClassicSource {
    fn id(&self) -> &'static str {
        "f1"
    }

    /// The liveness test.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        Ok(self.receiver.probe())
    }

    fn receive_native(&mut self, _t: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.receive())
    }
    fn read_native(&self, name: &str) -> NativeRead {
        super::native::read(self.packet, &self.heave, super::native::Kind::F1, name)
    }
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            _ => None,
        }
    }

    /// The receive step (parse the stored datagram) followed by the channel reads.
    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let received = self.receive();
        self.publish(telemetry)?;
        Ok(received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp_racing::codemasters::packet::{encode, field, Layout};
    use crate::udp_racing::socket::scripted::ScriptedSocket;

    fn source() -> (F1ClassicSource, ScriptedSocket) {
        let socket = ScriptedSocket::new();
        (F1ClassicSource::with_socket(Box::new(socket.clone()), Arc::new(Forwarder::default())), socket)
    }

    fn run(source: &mut F1ClassicSource, socket: &ScriptedSocket, datagram: &[u8]) -> Telemetry {
        socket.push(datagram);
        assert!(source.is_running().unwrap());
        let mut t = Telemetry::off();
        // A tick whose speed read fails also ends the dispatcher; its channels are what is checked.
        if let Err(error) = source.poll(&mut t) {
            assert!(crate::udp_racing::unhandled::ends_dispatcher(&error), "{error}");
        }
        t
    }

    #[test]
    fn udp_data_packet_channels() {
        // Channel values with the 304-byte F1 2016/2017 packet.
        let (mut source, socket) = source();
        let packet = encode(
            Layout::Extended,
            &[
                (field::RPM, 11250.7),
                (field::MAX_RPM, 12000.0),
                (field::GEAR, 0.0),
                (field::SPEED, 50.0),
                (field::SUSP_POS_FL, 10.0),
                (field::SUSP_POS_RR, 20.0),
                (field::STEER, 0.5),
                (field::GFORCE_VERT, 1.25),
                (field::GFORCE_LAT, 2.0),
                (field::GFORCE_LON, 0.3),
                (field::ANG_VEL_X, 0.2),
                (field::ANG_VEL_Y, -1.0),
                (field::ANG_VEL_Z, 3.0),
                (field::ERA, 2017.0),
                (field::TEAM_INFO, 3.0),
                (field::RY, 0.5),
            ],
        );
        let t = run(&mut source, &socket, &packet);
        assert_eq!((t.rpm, t.max_rpm, t.gear), (11250.0, 12000.0, -1.0));
        assert_eq!(t.speed, 31.0); // 50 * 0.6214, truncated
        assert_eq!(t.suspension_travel_lf, 10.0 / 1000.0);
        assert_eq!(t.suspension_travel_rr, 20.0 / 1000.0);
        assert_eq!(t.steering_wheel_angle, 5.0);
        assert_eq!(t.vertical_acceleration, 1.25);
        assert_eq!((t.lateral_acceleration, t.longitudinal_acceleration), (2.0, f64::from(0.3f32) * 10.0));
        assert_eq!(t.lateral_velocity, f64::from(0.2f32) * 10.0);
        assert_eq!((t.vertical_velocity, t.longitudinal_velocity), (-1.0, 3.0));
        assert!((t.roll - 30.0).abs() < 1e-9);
        assert_eq!(t.vehicle, "Renault");
    }
}
