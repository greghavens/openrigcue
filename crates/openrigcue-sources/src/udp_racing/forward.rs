//! UDP port forwarding: raw datagrams a listener receives are re-sent to the user's targets.
//!
//! For one datagram: when the running listener has a `PORT_FORWARDING` section, each `host:port` entry of
//! that section gets the datagram from a new UDP socket. Any failure prints
//! "something went wrong while doing the udp port forward" with the error text.
//!
//! The target loop looks the running listener and its
//! section up again, so a listener change between the membership test and the loop is a failure.
//! The target address is converted in this order: the host text, the port as a C `int` (an overflow is reworded
//! to the port-range message), the host lookup, and only then the 0-65535 test of the port.
//!
//! The forwarder takes no listener argument: whichever listener received the datagram (the dispatcher's running
//! listener, or a receive thread of another listener such as the always-on F1 2019–2025 threads), it reads
//! the running listener and `PORT_FORWARDING` on every datagram, so a Games-page edit of
//! `PORT_FORWARDING` applies to the next datagram. The running listener is
//! [`Parameters::listener_running`]; the service installs a live configuration reader in [`PortForwarding`].
//! One failure handler covers the whole target loop, so the
//! first malformed entry or failed send ends forwarding of that datagram (later targets are skipped) and the
//! message is printed again for every datagram.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use super::parameters::Parameters;
use super::support::resolver::{convert_host, resolve_converted, HostError};
use crate::udp_flight::python::{parse_int_text_checked, IntTextError, PyInt};

/// One `"host:port"` forwarding target, split at `:` with its port converted to an integer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ForwardTarget {
    host: String,
    port: PyInt,
}

/// Why forwarding failed for one entry, with the printed error text.
#[derive(Debug)]
enum ForwardError {
    /// The listener's section has gone since the
    /// membership test.
    Key(String),
    /// An entry without `:` has no port.
    NoPort,
    /// The port text is not an integer.
    InvalidPort(String),
    DigitLimit(IntTextError),
    /// The port is outside 0–65535.
    PortRange,
    /// The host did not convert or resolve.
    Host(HostError),
    /// Creating the socket or sending failed.
    Io(io::Error),
}

impl fmt::Display for ForwardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ForwardError::Key(key) => f.write_str(&openrigcue_model::python_repr::repr_str(key)),
            ForwardError::NoPort => f.write_str("list index out of range"),
            ForwardError::InvalidPort(text) => {
                let shown: String = openrigcue_model::python_repr::repr_str(text).chars().take(200).collect();
                write!(f, "invalid literal for int() with base 10: {shown}")
            }
            ForwardError::DigitLimit(error) => error.fmt(f),
            ForwardError::PortRange => f.write_str("sendto(): port must be 0-65535."),
            ForwardError::Host(error) => error.fmt(f),
            ForwardError::Io(error) => f.write_str(&crate::printed::os_error(error)),
        }
    }
}

impl ForwardTarget {
    /// Splits an entry at `:`: the first piece is the host, the second the port as an integer.
    fn parse(entry: &str) -> Result<ForwardTarget, ForwardError> {
        let mut parts = entry.split(':');
        let host = parts.next().unwrap_or_default().to_string();
        let text = parts.next().ok_or(ForwardError::NoPort)?;
        let port = match parse_int_text_checked(text) {
            Ok(port) => port,
            Err(IntTextError::Invalid) => return Err(ForwardError::InvalidPort(text.to_string())),
            Err(error @ IntTextError::DigitLimit(_)) => return Err(ForwardError::DigitLimit(error)),
        };
        Ok(ForwardTarget { host, port })
    }

    /// The address conversion of a send, in its order: host text, port
    /// as a C `int`, host lookup, port range.
    fn address(&self) -> Result<SocketAddrV4, ForwardError> {
        let host = convert_host(&self.host).map_err(ForwardError::Host)?;
        let port = match self.port {
            PyInt::Small(port) => i32::try_from(port).map_err(|_| ForwardError::PortRange)?,
            PyInt::Large => return Err(ForwardError::PortRange),
        };
        let host = resolve_converted(&host).map_err(ForwardError::Host)?;
        let port = u16::try_from(port).map_err(|_| ForwardError::PortRange)?;
        Ok(SocketAddrV4::new(host, port))
    }
}

/// The `PORT_FORWARDING` settings: listener id → its `"host:port"` entries, as the Games page edits
/// them.
#[derive(Default)]
pub struct PortForwarding {
    entries: Mutex<BTreeMap<String, Vec<String>>>,
    reader: Mutex<Option<ForwardingEntriesReader>>,
}

/// Current ordinary string-list entries for one listener, read at each datagram.
pub type ForwardingEntriesReader = Arc<dyn Fn(&str) -> Option<Vec<String>> + Send + Sync>;

impl fmt::Debug for PortForwarding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortForwarding").field("entries", &self.lock()).finish_non_exhaustive()
    }
}

impl PortForwarding {
    /// The instance of the process, whose live reader the service installs before listeners start.
    pub fn shared() -> Arc<PortForwarding> {
        static SHARED: OnceLock<Arc<PortForwarding>> = OnceLock::new();
        SHARED.get_or_init(Arc::default).clone()
    }

    /// The instance a listener uses by default: the process-wide one, or in unit tests a fresh one so that
    /// tests running in parallel do not see each other's entries.
    pub(crate) fn for_listener() -> Arc<PortForwarding> {
        #[cfg(not(test))]
        return PortForwarding::shared();
        #[cfg(test)]
        return Arc::default();
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Vec<String>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the whole section (as loaded or saved).
    pub fn set(&self, entries: BTreeMap<String, Vec<String>>) {
        *self.lock() = entries;
    }

    /// Sets one listener's entries (the Games page).
    pub fn set_entries(&self, key: &str, entries: Vec<String>) {
        self.lock().insert(key.to_owned(), entries);
    }

    /// Use live settings without depending on a dispatcher tick. Cached setters remain
    /// available for compatibility callers; a live reader is authoritative when installed.
    pub fn set_reader(&self, reader: ForwardingEntriesReader) {
        *self.reader.lock().unwrap_or_else(PoisonError::into_inner) = Some(reader);
    }

    /// One listener's entries, when it has a section.
    fn entries(&self, key: &str) -> Option<Vec<String>> {
        // Release our lock before invoking code that acquires the configuration lock.
        // refresh_context takes those locks in the opposite order when updating the cache.
        let reader = self.reader.lock().unwrap_or_else(PoisonError::into_inner).clone();
        match reader {
            Some(reader) => reader(key),
            None => self.lock().get(key).cloned(),
        }
    }
}

/// The UDP forwarder, with the shared state it reads.
#[derive(Debug, Clone)]
pub struct Forwarder {
    parameters: Arc<Parameters>,
    port_forwarding: Arc<PortForwarding>,
}

impl Default for Forwarder {
    /// The process-wide parameters and `PORT_FORWARDING` (in unit tests, fresh ones).
    fn default() -> Self {
        Forwarder::with(Parameters::for_listener(), PortForwarding::for_listener())
    }
}

impl Forwarder {
    /// A forwarder reading the given parameters and `PORT_FORWARDING`.
    pub fn with(parameters: Arc<Parameters>, port_forwarding: Arc<PortForwarding>) -> Self {
        Forwarder { parameters, port_forwarding }
    }

    /// Forwards one datagram.
    pub fn forward(&self, datagram: &[u8]) {
        self.forward_with(datagram, send_all, |line| crate::printed::line(line));
    }

    fn forward_with(
        &self,
        datagram: &[u8],
        send: impl FnOnce(&[String], &[u8]) -> Result<(), ForwardError>,
        print: impl FnOnce(&str),
    ) {
        // The membership test: does the running listener have a section?
        if self.port_forwarding.entries(&self.parameters.listener_running()).is_none() {
            return;
        }
        // The target loop reads the running listener and its section again.
        let running = self.parameters.listener_running();
        let sent = match self.port_forwarding.entries(&running) {
            Some(targets) => send(&targets, datagram),
            None => Err(ForwardError::Key(running)),
        };
        if let Err(error) = sent {
            print(&format!("something went wrong while doing the udp port forward {error}"));
        }
    }
}

/// The target loop: one new socket per target.
fn send_all(entries: &[String], datagram: &[u8]) -> Result<(), ForwardError> {
    for entry in entries {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).map_err(ForwardError::Io)?;
        let target = ForwardTarget::parse(entry)?;
        socket.send_to(datagram, target.address()?).map_err(ForwardError::Io)?;
    }
    Ok(())
}

/// A forwarder for tests: the running listener is `listener` and
/// its `PORT_FORWARDING` section is `entries`; the returned parameters change the running listener.
#[cfg(test)]
pub(crate) fn test_forwarder(listener: &str, entries: &[String]) -> (Forwarder, Arc<Parameters>) {
    let (parameters, port_forwarding) = (Arc::new(Parameters::default()), Arc::new(PortForwarding::default()));
    parameters.set_listener_running(listener);
    port_forwarding.set_entries(listener, entries.to_vec());
    (Forwarder::with(parameters.clone(), port_forwarding), parameters)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn receiver() -> (UdpSocket, u16) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, port)
    }

    fn received(socket: &UdpSocket) -> Option<Vec<u8>> {
        let mut buffer = [0u8; 2048];
        socket.recv(&mut buffer).ok().map(|n| buffer[..n].to_vec())
    }

    fn forwarder() -> (Forwarder, Arc<Parameters>, Arc<PortForwarding>) {
        let (parameters, port_forwarding) = (Arc::new(Parameters::default()), Arc::new(PortForwarding::default()));
        (Forwarder::with(parameters.clone(), port_forwarding.clone()), parameters, port_forwarding)
    }

    #[test]
    fn forwards_to_the_running_listeners_entries() {
        // Forwarding happens only when the running listener is a PORT_FORWARDING key.
        let (socket, port) = receiver();
        let (forwarder, parameters, port_forwarding) = forwarder();
        port_forwarding.set_entries("forza", vec![format!("127.0.0.1:{port}")]);
        forwarder.forward(b"listener_running is 'none'");
        assert_eq!(received(&socket), None);
        parameters.set_listener_running("forza");
        forwarder.forward(b"datagram");
        assert_eq!(received(&socket).as_deref(), Some(&b"datagram"[..]));
        parameters.set_listener_running("ac");
        forwarder.forward(b"ac has no entry");
        assert_eq!(received(&socket), None);
    }
}
