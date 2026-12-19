//! UDP socket handling shared by the UDP listeners: bind, receive timeout, one-datagram receive with the
//! buffer-size rule, all behind [`DatagramSocket`].
//!
//! The listeners all use an IPv4 datagram socket, a bind to an address and port,
//! a receive timeout and a bounded receive. Listeners talk to the [`DatagramSocket`] trait so tests can script
//! datagrams and failures; [`UdpEndpoint`] is the operating-system implementation.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use socket2::{Domain, Socket, Type};

/// Largest UDP payload; the receive buffer is this big so an oversized datagram can be detected.
const MAX_DATAGRAM: usize = 65_536;

/// A port integer cached when a listener is built. Socket range validation happens later, in bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportedPort {
    Valid(u16),
    OutOfRange,
}

impl ImportedPort {
    /// The integer value of a setting, without imposing the socket's range yet.
    /// None means the value has no integer conversion.
    pub fn from_native(value: &LegacyValue) -> Option<Self> {
        let integer = |value: i128| u16::try_from(value).map_or(Self::OutOfRange, Self::Valid);
        let text = |text: &str| {
            let normalized = openrigcue_model::python_numeric::python_int_text(text)?;
            Some(normalized.parse::<i128>().map_or(Self::OutOfRange, integer))
        };
        match value {
            LegacyValue::Int(value) => Some(integer(i128::from(*value))),
            LegacyValue::Bool(value) => Some(Self::Valid(u16::from(*value))),
            LegacyValue::Float(value) if value.is_finite() => {
                let value = value.trunc();
                Some(if (0.0..65536.0).contains(&value) { Self::Valid(value as u16) } else { Self::OutOfRange })
            }
            LegacyValue::Str(value) => text(value),
            LegacyValue::Bytes(value) if value.is_ascii() => text(std::str::from_utf8(value).ok()?),
            _ => None,
        }
    }

    pub(crate) fn for_bind(self) -> io::Result<u16> {
        match self {
            Self::Valid(port) => Ok(port),
            Self::OutOfRange => Err(io::Error::new(io::ErrorKind::InvalidInput, "bind(): port must be 0-65535.")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct SocketCreationError(#[source] io::Error);

pub(crate) fn socket_creation_error(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), SocketCreationError(error))
}

pub(crate) fn socket_creation_failed(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<SocketCreationError>())
}

/// Keep socket allocation ahead of the bind argument check. The callbacks also admit pure fake resources.
pub(crate) fn open_imported_with<S, T>(
    port: ImportedPort,
    create: impl FnOnce() -> io::Result<S>,
    bind: impl FnOnce(S, u16) -> io::Result<T>,
) -> io::Result<T> {
    let socket = create().map_err(socket_creation_error)?;
    let port = port.for_bind()?;
    bind(socket, port)
}

/// Where a listener binds and how long one receive may block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub address: Ipv4Addr,
    pub port: u16,
    pub timeout: Duration,
}

impl Endpoint {
    /// Bound to `127.0.0.1`, like the PC-only listeners.
    pub fn loopback(port: u16, timeout: Duration) -> Self {
        Endpoint { address: Ipv4Addr::LOCALHOST, port, timeout }
    }

    /// Bound to every interface (`0.0.0.0`), like the console-capable listeners.
    pub fn any_interface(port: u16, timeout: Duration) -> Self {
        Endpoint { address: Ipv4Addr::UNSPECIFIED, port, timeout }
    }
}

/// A listener's datagram socket. Methods take `&self` so one socket can be shared between a receiver thread and
/// the dispatcher thread, as the F1 2018 listener does.
pub trait DatagramSocket: Send + Sync {
    /// Drop the current socket (if any), then create and bind a new one with the receive timeout.
    fn reopen(&self) -> io::Result<()>;

    /// Socket creation on its own: a new, unbound socket becomes the current one, where
    /// another thread's `close` can already reach it. A socket that does not separate the steps leaves
    /// everything to [`DatagramSocket::bind_current`].
    fn create(&self) -> io::Result<()> {
        Ok(())
    }

    /// Bind and set the timeout on the current socket. Other threads can run during both
    /// calls; a socket another thread closed since [`DatagramSocket::create`] fails here as a closed
    /// descriptor does.
    fn bind_current(&self) -> io::Result<()> {
        self.reopen()
    }

    /// Close the current socket. Receiving afterwards fails until the next [`DatagramSocket::reopen`].
    fn close(&self);

    /// Wait (up to the timeout) for one datagram. Like a bounded receive on Windows, a datagram longer than
    /// `max_len` is an error rather than being truncated. A timeout is an error too.
    fn receive(&self, max_len: usize) -> io::Result<Vec<u8>>;
}

/// The operating system's UDP socket for one [`Endpoint`].
#[derive(Debug)]
pub struct UdpEndpoint {
    endpoint: Endpoint,
    imported_port: Option<ImportedPort>,
    socket: Mutex<Option<Arc<UdpSocket>>>,
}

impl UdpEndpoint {
    /// An endpoint with no socket yet; call [`DatagramSocket::reopen`] to bind it.
    pub fn new(endpoint: Endpoint) -> Self {
        UdpEndpoint { endpoint, imported_port: None, socket: Mutex::new(None) }
    }

    /// A cached port integer. No socket is allocated until the listener calls reopen.
    pub fn from_imported_port(address: Ipv4Addr, port: ImportedPort, timeout: Duration) -> Self {
        let endpoint = Endpoint { address, port: 0, timeout };
        UdpEndpoint { endpoint, imported_port: Some(port), socket: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<UdpSocket>>> {
        self.socket.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl DatagramSocket for UdpEndpoint {
    fn reopen(&self) -> io::Result<()> {
        let mut slot = self.lock();
        // The previous socket is released before binding.
        *slot = None;
        let socket = match self.imported_port {
            None => bind(self.endpoint)?,
            Some(port) => open_imported_with(
                port,
                || Socket::new(Domain::IPV4, Type::DGRAM, None),
                |socket, port| {
                    socket.bind(&SocketAddrV4::new(self.endpoint.address, port).into())?;
                    let socket: UdpSocket = socket.into();
                    socket.set_read_timeout(Some(self.endpoint.timeout))?;
                    Ok(socket)
                },
            )?,
        };
        *slot = Some(Arc::new(socket));
        Ok(())
    }

    fn create(&self) -> io::Result<()> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, None).map_err(socket_creation_error)?;
        // Replacing the current socket releases the previous one.
        *self.lock() = Some(Arc::new(socket.into()));
        Ok(())
    }

    fn bind_current(&self) -> io::Result<()> {
        // OS error 9 (bad file descriptor): what the calls on a socket that has been closed fail with.
        let closed = || io::Error::from_raw_os_error(9);
        let socket = self.lock().clone().ok_or_else(closed)?;
        let port = match self.imported_port {
            None => self.endpoint.port,
            Some(port) => port.for_bind()?,
        };
        socket2::SockRef::from(&*socket).bind(&SocketAddrV4::new(self.endpoint.address, port).into())?;
        // The timeout is set after the bind: closed in between, it finds no descriptor.
        if !self.lock().as_ref().is_some_and(|current| Arc::ptr_eq(current, &socket)) {
            return Err(closed());
        }
        socket.set_read_timeout(Some(self.endpoint.timeout))
    }

    fn close(&self) {
        *self.lock() = None;
    }

    fn receive(&self, max_len: usize) -> io::Result<Vec<u8>> {
        let socket = self.open_socket()?;
        receive_one(&socket, max_len)
    }
}

impl UdpEndpoint {
    fn open_socket(&self) -> io::Result<Arc<UdpSocket>> {
        self.lock().clone().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "socket is closed"))
    }
}

/// A UDP listener's user settings: its `NETWORK_PORT` value and its `PORT_FORWARDING` entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerSettings {
    pub port: u16,
}

impl ListenerSettings {
    /// The listener's port.
    pub fn with_port(port: u16) -> Self {
        ListenerSettings { port }
    }
}

/// Create a UDP socket bound to `endpoint` with its receive timeout set.
fn bind(endpoint: Endpoint) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddrV4::new(endpoint.address, endpoint.port))?;
    socket.set_read_timeout(Some(endpoint.timeout))?;
    Ok(socket)
}

/// Receive one datagram, failing when it is longer than `max_len` (the Windows bounded-receive rule).
fn receive_one(socket: &UdpSocket, max_len: usize) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; MAX_DATAGRAM];
    let length = socket.recv(&mut buffer)?;
    check_length(length, max_len)?;
    buffer.truncate(length);
    Ok(buffer)
}

fn check_length(length: usize, max_len: usize) -> io::Result<()> {
    if length > max_len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "datagram larger than the receive buffer"));
    }
    Ok(())
}

/// A scripted [`DatagramSocket`] for listener tests.
#[cfg(test)]
pub(crate) mod scripted {
    use super::*;
    use std::collections::VecDeque;

    /// What happened on a scripted socket, for assertions.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct Activity {
        pub reopened: usize,
        pub closed: usize,
        pub receives: Vec<usize>,
    }

    #[derive(Debug, Default)]
    struct State {
        incoming: VecDeque<io::Result<Vec<u8>>>,
        refuse_bind: bool,
        open: bool,
        activity: Activity,
    }

    /// Plays back queued datagrams and failures; an empty queue behaves like a receive timeout.
    #[derive(Debug, Clone, Default)]
    pub struct ScriptedSocket(Arc<Mutex<State>>);

    impl ScriptedSocket {
        pub fn new() -> Self {
            ScriptedSocket::default()
        }

        pub fn push(&self, datagram: &[u8]) {
            self.state().incoming.push_back(Ok(datagram.to_vec()));
        }

        pub fn activity(&self) -> Activity {
            self.state().activity.clone()
        }

        pub fn pending(&self) -> usize {
            self.state().incoming.len()
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap()
        }
    }

    impl DatagramSocket for ScriptedSocket {
        fn reopen(&self) -> io::Result<()> {
            let mut state = self.state();
            state.activity.reopened += 1;
            if state.refuse_bind {
                state.open = false;
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "address in use"));
            }
            state.open = true;
            Ok(())
        }

        fn close(&self) {
            let mut state = self.state();
            state.activity.closed += 1;
            state.open = false;
        }

        fn receive(&self, max_len: usize) -> io::Result<Vec<u8>> {
            let mut state = self.state();
            state.activity.receives.push(max_len);
            if !state.open {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "socket is closed"));
            }
            let Some(next) = state.incoming.pop_front() else {
                drop(state);
                // An empty script behaves like a short receive timeout, so receiver threads do not spin.
                std::thread::sleep(Duration::from_millis(1));
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "timed out"));
            };
            let datagram = next?;
            check_length(datagram.len(), max_len)?;
            Ok(datagram)
        }
    }
}
