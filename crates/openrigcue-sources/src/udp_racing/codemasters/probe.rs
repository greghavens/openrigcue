//! The receive pattern of the F1 2013–2017 and GRID listeners: the liveness test opens a fresh socket, waits for one
//! datagram, stores it, forwards it and closes the socket; the receive step parses that datagram.

use std::sync::Arc;

use super::packet::{Layout, MotionPacket};
use crate::udp_racing::forward::Forwarder;
use crate::udp_racing::parameters::GameErrors;
use crate::udp_racing::socket::{socket_creation_failed, DatagramSocket};

/// Receive buffer size.
const RECEIVE_SIZE: usize = 2048;

/// Fresh-socket probe plus the datagram it last received.
pub(super) struct ProbeReceiver {
    socket: Box<dyn DatagramSocket>,
    forwarder: Arc<Forwarder>,
    /// The stored datagram: `None` until the first datagram, then the last one received.
    data: Option<Vec<u8>>,
    /// Where the texts of a failed bind or timeout setting go (the game errors): the F1 listener's
    /// handle; `None` for GRID, which records none.
    pub(super) game_errors: Option<GameErrors>,
}

impl ProbeReceiver {
    pub(super) fn new(
        socket: Box<dyn DatagramSocket>,
        forwarder: Arc<Forwarder>,
        game_errors: Option<GameErrors>,
    ) -> Self {
        ProbeReceiver { socket, forwarder, data: None, game_errors }
    }

    /// The liveness test: the game is running when a non-empty
    /// datagram arrives within the timeout.
    pub(super) fn probe(&mut self) -> bool {
        let forwarder = self.forwarder.clone();
        self.probe_with_forward(|datagram| forwarder.forward(datagram))
    }

    fn probe_with_forward(&mut self, forward: impl FnOnce(&[u8])) -> bool {
        if let Err(error) = self.socket.reopen() {
            if !socket_creation_failed(&error) {
                if let Some(game_errors) = self.game_errors.as_mut() {
                    game_errors.record(&error);
                }
            }
            self.socket.close();
            return false;
        }
        let datagram = match self.socket.receive(RECEIVE_SIZE) {
            Ok(datagram) => datagram,
            Err(_) => {
                self.socket.close();
                return false;
            }
        };
        let running = !datagram.is_empty();
        self.data = Some(datagram);
        // The datagram is stored before forwarding,
        // then the receiving socket is explicitly closed after the forwarder returns.
        forward(self.data.as_deref().expect("the received datagram was just stored"));
        self.socket.close();
        running
    }

    /// The stored datagram the receive step parses (the dispatcher runs the liveness test before every
    /// receive step, so it is the datagram of the probe just made).
    pub(super) fn data(&self) -> Option<&[u8]> {
        self.data.as_deref()
    }
}

/// Parses a datagram: the 304-byte F1 layout from its first 304 bytes,
/// else the extradata=3 layout from its first 256 bytes; `None` when neither fits (the previous packet stays).
pub(super) fn parse_extradata(data: &[u8]) -> Option<MotionPacket> {
    MotionPacket::decode_prefix(data, Layout::Extended)
        .or_else(|| MotionPacket::decode_prefix(data, Layout::Extradata3))
}
