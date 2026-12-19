//! NoLimits 2 Roller Coaster: the game's telemetry server (started with `--telemetry --telemetryport=<port>`),
//! one request/response connection per poll (listener key `nl2`).

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::listener_support::Quaternion;
use crate::udp_flight::python::{fold_roll, truncate};
use crate::udp_flight::{clear_listener_channels, AngularRates, FlightSource};
use crate::udp_racing::socket::ImportedPort;
use crate::{Source, SourceError};
use socket2::{Domain, Protocol, Socket, Type};

/// `NETWORK_PORT/nl2` default.
pub const DEFAULT_PORT: u16 = 15151;

/// "Get telemetry" request: `'N'`, type 5, request id 43, no data, `'L'` (network byte order).
const TELEMETRY_REQUEST: [u8; 10] = [b'N', 0, 5, 0, 0, 0, 43, 0, 0, b'L'];
/// The decoded part of a telemetry reply: the header, eight integers and eleven floats.
const TELEMETRY_REPLY_LEN: usize = 85;
/// A message header: `'N'`, its type, its request id and the size of the data that follows.
const HEADER_LEN: usize = 9;

/// Reads one whole reply: the header, the data its size names and the closing `'L'`, and returns the header and
/// data. The closing byte is read too: a connection closed with unread data is reset, which the game logs as a
/// client error on every poll.
fn read_reply(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut reply = vec![0; HEADER_LEN];
    reader.read_exact(&mut reply)?;
    let size = usize::from(u16::from_be_bytes([reply[7], reply[8]]));
    reply.resize(HEADER_LEN + size + 1, 0);
    reader.read_exact(&mut reply[HEADER_LEN..])?;
    if reply.pop() != Some(b'L') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(reply)
}

/// The telemetry record (header and the fields the listener uses).
#[derive(Debug, Clone, Copy, PartialEq)]
struct CoasterFrame {
    state: i32,
    speed: f64,
    rotation: Quaternion,
    gforce: [f64; 3],
}

impl CoasterFrame {
    /// Decodes exactly 85 bytes; any other length is rejected.
    fn parse(reply: &[u8]) -> Option<Self> {
        if reply.len() != TELEMETRY_REPLY_LEN {
            return None;
        }
        let float = |index: usize| {
            let at = 9 + 32 + 4 * index;
            f64::from(f32::from_be_bytes([reply[at], reply[at + 1], reply[at + 2], reply[at + 3]]))
        };
        Some(CoasterFrame {
            state: i32::from_be_bytes([reply[9], reply[10], reply[11], reply[12]]),
            speed: float(0),
            rotation: Quaternion { x: float(4), y: float(5), z: float(6), w: float(7) },
            gforce: [float(8), float(9), float(10)],
        })
    }
}

/// Connects to the telemetry server (the production implementation is plain TCP to 127.0.0.1).
pub trait CoasterLink: Send {
    /// Sends the request on a new connection and returns the reply's header and data.
    fn exchange(&mut self, request: &[u8]) -> std::io::Result<Vec<u8>>;
}

/// TCP to `127.0.0.1:<port>`, blocking without timeout.
pub struct TcpCoasterLink {
    port: u16,
    imported_port: Option<ImportedPort>,
}

impl CoasterLink for TcpCoasterLink {
    fn exchange(&mut self, request: &[u8]) -> std::io::Result<Vec<u8>> {
        if let Some(port) = self.imported_port {
            return exchange_native(port, request, || Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)));
        }
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))?;
        // One write, whatever it accepts.
        let _ = stream.write(request)?;
        read_reply(&mut stream)
    }
}

/// Separates socket allocation from the connect argument conversion.
trait CoasterSocket: Read + Write {
    fn connect_port(&self, port: u16) -> io::Result<()>;
}

impl CoasterSocket for Socket {
    fn connect_port(&self, port: u16) -> io::Result<()> {
        self.connect(&SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into())
    }
}

fn exchange_native<S: CoasterSocket>(
    port: ImportedPort,
    request: &[u8],
    create: impl FnOnce() -> io::Result<S>,
) -> io::Result<Vec<u8>> {
    let mut socket = create()?;
    let port = match port {
        ImportedPort::Valid(port) => port,
        ImportedPort::OutOfRange => return Err(io::ErrorKind::InvalidInput.into()),
    };
    socket.connect_port(port)?;
    // A single send; the whole reply is read.
    let _ = socket.write(request)?;
    let reply = read_reply(&mut socket)?;
    // The socket is closed before decoding and publication. Close errors are not represented here.
    drop(socket);
    Ok(reply)
}

/// The NoLimits 2 listener.
pub struct NoLimits2<L: CoasterLink = TcpCoasterLink> {
    link: L,
    /// The values the last decoded record left (all 0.0 before the first one).
    latest: CoasterFrame,
}

impl NoLimits2<TcpCoasterLink> {
    pub fn new(port: u16) -> Self {
        Self::with_link(TcpCoasterLink { port, imported_port: None })
    }

    /// Keep the configured port as an integer until connect checks its socket range.
    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_link(TcpCoasterLink { port: 0, imported_port: Some(port) })
    }
}

impl<L: CoasterLink> NoLimits2<L> {
    pub fn with_link(link: L) -> Self {
        let level = Quaternion { x: 0.0, y: 0.0, z: 0.0, w: 0.0 };
        NoLimits2 { link, latest: CoasterFrame { state: 0, speed: 0.0, rotation: level, gforce: [0.0; 3] } }
    }
}

impl<L: CoasterLink> Source for NoLimits2<L> {
    fn id(&self) -> &'static str {
        "nl2"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        let f = &self.latest;
        let value = match name {
            "speed" => return crate::udp_racing::int_text(f.speed).map(LegacyValue::Str),
            "vertical_acceleration" => f.gforce[1] - 1.0,
            "longitudinal_acceleration" => f.gforce[2] * 100.0,
            "lateral_acceleration" => -(f.gforce[0] * 100.0),
            "yaw" => -f.rotation.yaw_deg(),
            "roll" => fold_roll(-f.rotation.roll_deg()),
            "pitch" => fold_roll(f.rotation.pitch_deg()),
            _ => return Some(LegacyValue::Int(0)),
        };
        Some(LegacyValue::Float(value))
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.native_channel(name).is_none()
    }

    /// The liveness test: a new connection, one request, one 85-byte reply; running while
    /// the reply's state word is non-zero. Any failure is "not running".
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let Some(frame) = self.link.exchange(&TELEMETRY_REQUEST).ok().and_then(|reply| CoasterFrame::parse(&reply))
        else {
            return Ok(false);
        };
        // The first reading of a ride has no g-force yet (exactly 0, 0, 0), which reads as a full 1 g drop. While
        // riding, gravity is always there, so such a reading is skipped and the ride starts with the next one.
        if frame.state != 0 && frame.gforce == [0.0; 3] {
            return Ok(false);
        }
        self.latest = frame;
        Ok(frame.state != 0)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    /// Numeric compatibility view of the last reply; other channels read 0.
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        let frame = self.latest;
        let previous_speed = t.speed;
        clear_listener_channels(t);
        // The speed as an integer. NaN and infinity have no integer value,
        // and the dispatcher then keeps the previous speed.
        t.speed = truncate(frame.speed).unwrap_or(previous_speed);
        t.vertical_acceleration = frame.gforce[1] - 1.0;
        t.longitudinal_acceleration = frame.gforce[2] * 100.0;
        t.lateral_acceleration = -(frame.gforce[0] * 100.0);
        t.yaw = -frame.rotation.yaw_deg();
        t.roll = fold_roll(-frame.rotation.roll_deg());
        t.pitch = fold_roll(frame.rotation.pitch_deg());
        Ok(true)
    }
}

impl<L: CoasterLink> FlightSource for NoLimits2<L> {
    fn angular_rates(&self) -> AngularRates {
        AngularRates::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeLink {
        reply: std::io::Result<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    impl CoasterLink for FakeLink {
        fn exchange(&mut self, request: &[u8]) -> std::io::Result<Vec<u8>> {
            self.sent.push(request.to_vec());
            match &self.reply {
                Ok(bytes) => Ok(bytes.clone()),
                Err(error) => Err(std::io::Error::new(error.kind(), "fake")),
            }
        }
    }

    /// A reply: the header, eight integers and eleven floats, in network byte order.
    fn reply(state: i32, floats: [f32; 11]) -> Vec<u8> {
        let mut bytes = vec![b'S'];
        bytes.extend_from_slice(&6u16.to_be_bytes());
        bytes.extend_from_slice(&43u32.to_be_bytes());
        bytes.extend_from_slice(&76u16.to_be_bytes());
        bytes.extend_from_slice(&state.to_be_bytes());
        bytes.extend_from_slice(&[0; 28]);
        for f in floats {
            bytes.extend_from_slice(&f.to_be_bytes());
        }
        bytes
    }

    /// Channels: integer speed, heave g-1, surge ×100, sway ×-100, quaternion angles.
    #[test]
    fn get_channel_mapping() {
        let floats = [12.75, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 2.0, -0.25];
        let mut s = NoLimits2::with_link(FakeLink { reply: Ok(reply(1, floats)), sent: vec![] });
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!(t.speed, 12.0);
        assert_eq!(t.vertical_acceleration, 1.0);
        assert_eq!(t.longitudinal_acceleration, -25.0);
        assert_eq!(t.lateral_acceleration, -50.0);
        assert_eq!((t.yaw, t.roll, t.pitch), (-0.0, -0.0, 0.0));
        assert_eq!(t.gear, 0.0);
    }

    /// The first reading of a ride, without g-force, is skipped: it is not running and leaves no values; the next
    /// reading starts the ride.
    #[test]
    fn a_riding_reading_without_g_force_is_skipped() {
        // As NoLimits 2 sends it: the ride's rotation and a speed, but no g-force.
        let first = [5.0, 0.0, 0.0, 0.0, 0.0, 0.998, 0.0, 0.062, 0.0, 0.0, 0.0];
        let mut s = NoLimits2::with_link(FakeLink { reply: Ok(reply(3, first)), sent: vec![] });
        assert!(!s.is_running().unwrap());
        assert_eq!(s.latest.speed, 0.0, "the skipped reading leaves no values");
        let mut second = first;
        second[9] = 1.0;
        s.link.reply = Ok(reply(3, second));
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        s.poll(&mut t).unwrap();
        assert_eq!((t.speed, t.vertical_acceleration), (5.0, 0.0), "1 g of gravity is no heave");
    }

    /// Both connections read the whole reply, closing `'L'` included, so the game's server sees a normal close
    /// rather than a reset.
    #[test]
    fn the_whole_reply_is_read_so_the_connection_closes_normally() {
        for imported in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut client, _) = listener.accept().unwrap();
                let mut request = [0; 10];
                client.read_exact(&mut request).unwrap();
                let gravity = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0];
                let mut message = reply(1, gravity);
                message.push(b'L');
                client.write_all(&message).unwrap();
                client.read(&mut [0; 1])
            });
            let mut source =
                if imported { NoLimits2::from_imported_port(ImportedPort::Valid(port)) } else { NoLimits2::new(port) };
            assert!(source.is_running().unwrap());
            assert_eq!(server.join().unwrap().unwrap(), 0, "the connection closed normally");
        }
    }
}
