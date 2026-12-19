//! Epic Roller Coasters `<letter>[<number>]…` telemetry (listener `epic`).
//!
//! The datagram is rewritten into a dictionary literal with a chain of text replacements ([`rewrite`]) and
//! then parsed as that literal ([`literal_eval_dict`]).

use std::time::Duration;

use openrigcue_model::Telemetry;

pub use super::socket::ListenerSettings;
use super::socket::{socket_creation_failed, ImportedPort};
use super::support::dict_channels::{DictValue, TelemetryDict};
use super::support::net::{Endpoint, Network, SystemNetwork};
use super::support::py_literal::{literal_eval_dict, Literal, LiteralError};
use super::support::pymath::parse_float;
use super::support::receiver::{ReceiveFailure, Receiver};
use super::unhandled::DispatcherEnds;
use crate::{Source, SourceError};

/// (The configuration default, which tests bind; the listener itself has none: it reads `NETWORK_PORT` at construction.)
#[cfg(test)]
const DEFAULT_PORT: u16 = 7701;
const RECEIVE_SIZE: usize = 1024;
/// Receive timeout of 1/3 s: binary64 0x3fd5555555555555, rounded up to 333,333,334 ns.
const RECEIVE_TIMEOUT: Duration = super::support::net::socket_timeout(333_333_334);

/// The replacement pairs applied after the bracket rewrite, in order.
const RENAMES: [(&str, &str); 10] = [
    ("S", "speed"),
    ("Y", "yaw"),
    ("R", "roll"),
    ("P", "pitch"),
    ("H", "vertical_acceleration"),
    ("W", "lateral_acceleration"),
    ("U", "longitudinal_acceleration"),
    (": ", ": \""),
    (", \"", "\", \""),
    ("}", "\"}"),
];

/// Rewrites a datagram's text into a dictionary literal.
fn rewrite(text: &str) -> String {
    let braced = format!("{{\"{text}").replace(']', ", \"").replace('[', "\": ");
    let mut cut: Vec<char> = braced.chars().collect();
    cut.truncate(cut.len().saturating_sub(3));
    let mut s: String = cut.into_iter().collect();
    s.push('}');
    RENAMES.iter().fold(s, |acc, (from, to)| acc.replace(from, to))
}

/// The receive step: each value becomes a float where its text is a float
/// (the text stays otherwise), then roll and pitch are multiplied by -1 (text times -1 is the empty string). Its other
/// failures are not handled: an undecodable datagram, a rewrite that is not a dictionary literal, or a missing `R` or
/// `P` entry fail the receive step and end the dispatcher's loop ([`DispatcherEnds`]). A literal whose
/// value a channel cannot hold is reported as malformed data.
fn decode(datagram: &[u8]) -> Result<TelemetryDict, SourceError> {
    let uncaught = |what: &str| SourceError::from(DispatcherEnds::at_receive_data(format!("epic receiveData: {what}")));
    let text = std::str::from_utf8(datagram).map_err(|_| uncaught("UnicodeDecodeError"))?;
    let entries = literal_eval_dict(&rewrite(text)).map_err(|error| match error {
        LiteralError::Rejected => uncaught("ast.literal_eval raised"),
        LiteralError::Unsupported => {
            SourceError::Malformed("epic: a dict value this port cannot represent".to_string())
        }
    })?;
    let mut values = TelemetryDict::default();
    for (key, value) in entries {
        let v = match value {
            Literal::Str(text) => parse_float(&text).map_or(DictValue::Text(text), DictValue::Number),
            Literal::Number(n) => DictValue::Number(n),
            Literal::Native(value) => DictValue::Native(value),
        };
        values.set(&key, v);
    }
    for name in ["roll", "pitch"] {
        let slot = values.get_mut(name).ok_or_else(|| uncaught(&format!("KeyError: {name}")))?;
        *slot = match &*slot {
            DictValue::Integer(n) => DictValue::Integer(-n),
            DictValue::Number(n) => DictValue::Number(*n * -1.0),
            DictValue::Text(_) => DictValue::Text(String::new()),
            DictValue::Native(value) => {
                return Err(uncaught(&format!(
                    "TypeError: unsupported operand type(s) for *: '{}' and 'int'",
                    value.type_name()
                )))
            }
        };
    }
    Ok(values)
}

/// The Epic Roller Coasters listener.
pub struct EpicRollerCoastersSource {
    receiver: Receiver,
    native_setup: bool,
    datagram: Vec<u8>,
    /// The telemetry dictionary, replaced as a whole by every good datagram.
    values: TelemetryDict,
}

impl EpicRollerCoastersSource {
    pub fn new(settings: ListenerSettings) -> Self {
        Self::with_network(settings, Box::new(SystemNetwork))
    }

    pub fn from_imported_port(port: ImportedPort) -> Self {
        Self::with_imported_network(port, Box::new(SystemNetwork))
    }

    fn with_imported_network(port: ImportedPort, net: Box<dyn Network>) -> Self {
        Self {
            receiver: Receiver::with_imported_port(net, Endpoint::loopback(0, RECEIVE_TIMEOUT), RECEIVE_SIZE, port),
            native_setup: true,
            datagram: Vec::new(),
            values: TelemetryDict::default(),
        }
    }

    fn with_network(settings: ListenerSettings, net: Box<dyn Network>) -> Self {
        let endpoint = Endpoint::loopback(settings.port, RECEIVE_TIMEOUT);
        EpicRollerCoastersSource {
            receiver: Receiver::new(net, endpoint, RECEIVE_SIZE),
            native_setup: false,
            datagram: Vec::new(),
            values: TelemetryDict::default(),
        }
    }

    fn check_status_with_report(&mut self, mut report: impl FnMut(String)) -> bool {
        match self.receiver.receive_once() {
            Ok(data) => {
                self.datagram = data;
                !self.datagram.is_empty()
            }
            Err(ReceiveFailure::Bind(error)) => {
                if !socket_creation_failed(&error) {
                    report("sw fail sock".into());
                }
                false
            }
            Err(ReceiveFailure::Receive(_)) => false,
        }
    }
}

impl Source for EpicRollerCoastersSource {
    fn native_channel(&self, name: &str) -> Option<openrigcue_model::native_value::LegacyValue> {
        Some(self.values.native_channel(name))
    }

    fn id(&self) -> &'static str {
        "epic"
    }

    /// The liveness test: whether a datagram arrived.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        if self.native_setup {
            Ok(self.check_status_with_report(|message| println!("{message}")))
        } else {
            match self.receiver.receive_once() {
                Ok(data) => {
                    self.datagram = data;
                    Ok(!self.datagram.is_empty())
                }
                Err(error) => {
                    tracing::debug!("sw fail sock {error}");
                    Ok(false)
                }
            }
        }
    }

    /// The receive step; getter conversions remain deferred to their actual callers.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        self.values = decode(&self.datagram)?;
        Ok(true)
    }

    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        let fresh = self.receive_native(telemetry)?;
        self.values.publish(telemetry)?;
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp_racing::support::net::fake::FakeNetwork;

    #[test]
    fn channels_and_sign_flips() {
        // Every value becomes a float; roll and pitch are multiplied by -1
        let net = FakeNetwork::default();
        let mut s =
            EpicRollerCoastersSource::with_network(ListenerSettings::with_port(DEFAULT_PORT), Box::new(net.clone()));
        net.push(DEFAULT_PORT, b"S[12.3]Y[1.0]R[-2.0]P[0.5]H[0.1]W[0.2]U[0.3]");
        assert!(s.is_running().unwrap());
        assert_eq!(net.bound()[0].bind, "127.0.0.1:7701".parse().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.speed, t.yaw, t.roll, t.pitch), (12.3, 1.0, 2.0, -0.5));
        assert_eq!((t.vertical_acceleration, t.lateral_acceleration, t.longitudinal_acceleration), (0.1, 0.2, 0.3));
    }
}
