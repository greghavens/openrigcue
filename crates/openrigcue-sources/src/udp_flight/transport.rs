//! UDP plumbing shared by the listeners that receive one datagram per liveness check.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::Telemetry;

use super::channels::{clear_listener_channels_except, AngularRates, FlightSource};
use crate::udp_racing::forward::Forwarder;
use crate::udp_racing::net::{Endpoint, Network, SystemNetwork};
use crate::udp_racing::receiver::{ReceiveFailure, Receiver};
use crate::udp_racing::socket::{socket_creation_failed, ImportedPort};
use crate::udp_racing::unhandled::DispatcherEnds;
use crate::{Source, SourceError};

/// Where a listener receives, and where it re-sends what it receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdpConfig {
    /// Local port (the listener's `NETWORK_PORT` setting).
    pub port: u16,
}

impl UdpConfig {
    /// The listener's port.
    pub fn port(port: u16) -> Self {
        UdpConfig { port }
    }
}

/// One blocking receive on a freshly bound socket that is closed again afterwards.
///
/// The liveness test of the small synchronous listeners: create, bind, set the timeout,
/// receive up to `max_len` bytes, close; so the port is only bound while the check runs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DatagramProbe {
    pub(crate) bind: SocketAddrV4,
    pub(crate) timeout: Duration,
    pub(crate) max_len: usize,
}

/// Room for the largest UDP payload, so a datagram longer than `max_len` can be recognised.
const LARGEST_DATAGRAM: usize = 65_536;

impl DatagramProbe {
    /// The datagram, or `None` on a bind error or when nothing arrived within the timeout (both
    /// are "not running"). A datagram longer than `max_len` is a receive error too,
    /// not a truncation.
    pub(crate) fn receive(&self) -> Option<Vec<u8>> {
        let socket = UdpSocket::bind(self.bind)
            .map_err(|error| tracing::debug!(bind = %self.bind, %error, "bind failed"))
            .ok()?;
        socket.set_read_timeout(Some(self.timeout)).ok()?;
        let mut buf = vec![0; LARGEST_DATAGRAM.max(self.max_len + 1)];
        let (len, _) = socket.recv_from(&mut buf).ok()?;
        if len > self.max_len {
            tracing::debug!(bind = %self.bind, len, max = self.max_len, "datagram larger than the receive buffer");
            return None;
        }
        buf.truncate(len);
        Some(buf)
    }
}

/// The stage of the liveness test in which a socket operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStage {
    Creation,
    Bind,
    Receive,
}

/// Game-specific half of a [`PolledUdpSource`]: socket parameters, datagram decoding and the channel view.
pub trait Decoder: Send {
    /// Listener id.
    const ID: &'static str;
    /// Default port (the `NETWORK_PORT` setting's default).
    const DEFAULT_PORT: u16;
    /// Local address the listener binds.
    const BIND_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
    /// Receive timeout of the liveness check.
    const TIMEOUT: Duration;
    /// Receive buffer size.
    const MAX_DATAGRAM: usize;
    /// Whether the liveness check itself hands the datagram to the UDP forwarder.
    const FORWARDS: bool = true;
    /// Whether a zero-length datagram still counts as running (otherwise an empty datagram
    /// reads as "not running").
    const EMPTY_DATAGRAM_IS_RUNNING: bool = false;
    /// Channels the dispatcher keeps at their previous value while the listener cannot answer them (the
    /// read fails and the registry default is `None`). They are not cleared before [`Decoder::write`],
    /// which writes them only when it has a value.
    const HELD_CHANNELS: &'static [&'static str] = &[];

    /// Takes in one datagram; `false` when it cannot be taken in. State not replaced by a
    /// failed decode keeps its previous value.
    fn decode(&mut self, datagram: &[u8]) -> bool;

    /// Writes the provided channels; every other listener channel except [`Decoder::HELD_CHANNELS`]
    /// has already been set to 0.
    fn write(&self, telemetry: &mut Telemetry);

    /// A typed channel answer; None keeps the numeric compatibility adapter.
    fn native_channel(&self, _name: &str) -> Option<LegacyValue> {
        None
    }

    /// A failed typed channel read, independent of any older compatibility frame value.
    fn channel_read_raised(&self, _name: &str) -> bool {
        false
    }

    /// Called when a liveness check receives nothing.
    fn on_silence(&mut self) {}

    /// Apply a failed liveness test and return its plain print message, when it has one.
    fn on_probe_failure(&mut self, _stage: ProbeStage, _error: &std::io::Error) -> Option<String> {
        self.on_silence();
        None
    }

    /// Whether the `speed` read fails for the stored datagram. The dispatcher's top-speed update then repeats
    /// that read without handling the failure and its loop ends.
    fn speed_raises(&self) -> bool {
        false
    }
}

/// A [`Decoder`] for a game that also provides rate channels.
pub trait RateDecoder: Decoder {
    /// The listener's `pitch_rate`, `roll_rate` and `yaw_rate` channels
    /// as of the last decoded datagram.
    fn rates(&self) -> AngularRates;
}

/// A listener that does one datagram receive per liveness check and decodes it on poll.
pub struct PolledUdpSource<D: Decoder> {
    probe: DatagramProbe,
    native_receiver: Option<Receiver>,
    /// The UDP forwarder.
    forwarder: Forwarder,
    datagram: Option<Vec<u8>>,
    decoder: D,
}

impl<D: Decoder> PolledUdpSource<D> {
    pub fn new(decoder: D, config: UdpConfig) -> Self {
        PolledUdpSource {
            probe: DatagramProbe {
                bind: SocketAddrV4::new(D::BIND_IP, config.port),
                timeout: D::TIMEOUT,
                max_len: D::MAX_DATAGRAM,
            },
            native_receiver: None,
            forwarder: Forwarder::default(),
            datagram: None,
            decoder,
        }
    }

    /// Keep the configured port as an integer until the socket is created and bind validates its range.
    pub fn from_imported_port(decoder: D, port: ImportedPort) -> Self {
        Self::with_imported_network(decoder, port, Box::new(SystemNetwork))
    }

    fn with_imported_network(decoder: D, port: ImportedPort, network: Box<dyn Network>) -> Self {
        let mut source = Self::new(decoder, UdpConfig::port(0));
        source.native_receiver = Some(Receiver::without_forwarding_imported(
            network,
            Endpoint::new(D::BIND_IP, 0, D::TIMEOUT),
            D::MAX_DATAGRAM,
            port,
        ));
        source
    }

    fn check_native_with(&mut self, print: impl FnOnce(&str)) -> Option<bool> {
        let receiver = self.native_receiver.as_mut()?;
        let datagram = match receiver.receive_and_keep() {
            Ok(datagram) => datagram,
            Err(failure) => {
                let (stage, error) = match &failure {
                    ReceiveFailure::Bind(error) if socket_creation_failed(error) => (ProbeStage::Creation, error),
                    ReceiveFailure::Bind(error) => (ProbeStage::Bind, error),
                    ReceiveFailure::Receive(error) => (ProbeStage::Receive, error),
                };
                if let Some(message) = self.decoder.on_probe_failure(stage, error) {
                    print(&message);
                }
                return Some(false);
            }
        };
        let running = D::EMPTY_DATAGRAM_IS_RUNNING || !datagram.is_empty();
        // The check stores the bytes before forwarding and explicitly closes afterwards.
        self.datagram = Some(datagram);
        if D::FORWARDS {
            self.forwarder.forward(self.datagram.as_ref().expect("stored datagram"));
        }
        receiver.close();
        Some(running)
    }

    /// The game-specific state, for values outside the [`Source`] contract.
    pub fn decoder(&self) -> &D {
        &self.decoder
    }
}

impl<D: Decoder> Source for PolledUdpSource<D> {
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        self.decoder.native_channel(name)
    }

    fn channel_read_raised(&self, name: &str) -> bool {
        self.decoder.channel_read_raised(name)
    }

    fn id(&self) -> &'static str {
        D::ID
    }

    /// The liveness test: the datagram is forwarded before the dispatcher records the result
    /// (the running listener is set after the test returns, and reset to none when it fails).
    fn is_running(&mut self) -> Result<bool, SourceError> {
        if let Some(running) = self.check_native_with(|message| println!("{message}")) {
            return Ok(running);
        }
        let Some(datagram) = self.probe.receive() else {
            self.decoder.on_silence();
            return Ok(false);
        };
        if D::FORWARDS {
            self.forwarder.forward(&datagram);
        }
        let running = D::EMPTY_DATAGRAM_IS_RUNNING || !datagram.is_empty();
        self.datagram = Some(datagram);
        Ok(running)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(match &self.datagram {
            Some(datagram) => self.decoder.decode(datagram),
            None => false,
        })
    }

    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.receive_native(telemetry)?;
        if self.decoder.speed_raises() {
            // The dispatcher's pass up to the top-speed update: the car name, the location and lateral_velocity are
            // stored, then the failure ends the pass; every other channel keeps its value.
            let before = telemetry.clone();
            publish(&self.decoder, telemetry);
            let (vehicle, location, lateral_velocity) = (
                std::mem::take(&mut telemetry.vehicle),
                std::mem::take(&mut telemetry.location),
                telemetry.lateral_velocity,
            );
            *telemetry = Telemetry { vehicle, location, lateral_velocity, ..before };
            return Err(DispatcherEnds::speed_read_raised().into());
        }
        publish(&self.decoder, telemetry);
        Ok(fresh)
    }
}

/// One dispatcher pass over the listener's channels: everything the dispatcher copies is reset (except the held
/// channels), then the decoder writes what it can answer. NaN is passed on as the listener answered it.
pub(crate) fn publish<D: Decoder>(decoder: &D, telemetry: &mut Telemetry) {
    clear_listener_channels_except(telemetry, D::HELD_CHANNELS);
    decoder.write(telemetry);
}

impl<D: RateDecoder> FlightSource for PolledUdpSource<D> {
    fn angular_rates(&self) -> AngularRates {
        self.decoder.rates()
    }
}
