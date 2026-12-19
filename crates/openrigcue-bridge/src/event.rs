//! On-demand native event waits and diagnostic event observations.
//!
//! The iRacing listener decides the connection state with `Local\IRSDKDataValidEvent`: start-up fails when
//! `OpenEventW` fails or a 32 ms `WaitForSingleObject` does not return `WAIT_OBJECT_0`, and staying connected
//! requires the event handle. Linux requests those native operations through the
//! control connection. The bridge also retains diagnostic observations next to
//! the section mirror (`/dev/shm/openrigcue/Local_IRSDKDataValidEvent`):
//!
//! | bytes | content |
//! |---|---|
//! | 0..8 | `signals`: little-endian `u64`, incremented after every wait that returned `WAIT_OBJECT_0`, written after the section copy that followed that wait |
//! | 8 | `open`: 1 while the bridge holds an open handle to the event, else 0 |
//! | 9..16 | zero |
//!
//! `signals` never decreases across runs. This file records requested waits;
//! product readiness uses the actual native wait result over the control route,
//! not a future change in this diagnostic counter.

pub mod consumer;

use crate::mirror::MirrorDir;

/// Length of an event file.
pub const EVENT_FILE_LEN: usize = 16;

/// Timeout of one wait on the data-valid event, in milliseconds.
pub const DATA_VALID_WAIT_MS: u32 = 32;

/// The published state of one event (its file next to the mirrors).
pub struct EventRelay {
    name: &'static str,
    state: EventState,
}

impl EventRelay {
    /// Start a run: the count continues from the previous run's file, with no handle yet.
    pub fn start(name: &'static str, dir: &mut MirrorDir) -> EventRelay {
        let previous = dir.last_copy(name).ok().flatten();
        let relay = EventRelay { name, state: EventState::resumed_from(previous.as_deref()) };
        relay.publish(dir);
        relay
    }

    /// Record one wait; the file is rewritten when the state changed.
    pub fn observe(&mut self, wait: EventWait, dir: &mut MirrorDir) {
        let next = self.state.after(wait);
        if next != self.state {
            self.state = next;
            self.publish(dir);
        }
    }

    fn publish(&self, dir: &mut MirrorDir) {
        if let Err(error) = dir.publish(self.name, &self.state.encode()) {
            tracing::warn!(event = self.name, %error, "write event file failed");
        }
    }
}

/// Outcome of one wait on a data-ready event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventWait {
    /// `OpenEventW` failed: the game has not created the event.
    Unavailable,
    /// `WaitForSingleObject` returned `WAIT_OBJECT_0`.
    Signalled,
    /// Any other result (timeout, failure), which counts as no valid data.
    NotSignalled,
}

/// What the bridge publishes about one event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventState {
    pub open: bool,
    pub signals: u64,
}

impl EventState {
    /// The state after one more wait.
    pub fn after(self, wait: EventWait) -> EventState {
        match wait {
            EventWait::Unavailable => EventState { open: false, ..self },
            EventWait::NotSignalled => EventState { open: true, ..self },
            EventWait::Signalled => EventState { open: true, signals: self.signals.wrapping_add(1) },
        }
    }

    /// The state a new run starts from: the signal count of the previous run (so it never goes backwards) and
    /// no handle yet.
    pub fn resumed_from(previous: Option<&[u8]>) -> EventState {
        let signals = previous.and_then(EventState::decode).map_or(0, |state| state.signals);
        EventState { open: false, signals }
    }

    pub fn encode(&self) -> [u8; EVENT_FILE_LEN] {
        let mut bytes = [0; EVENT_FILE_LEN];
        bytes[..8].copy_from_slice(&self.signals.to_le_bytes());
        bytes[8] = u8::from(self.open);
        bytes
    }

    /// Parse an event file; `None` when it is shorter than [`EVENT_FILE_LEN`].
    pub fn decode(bytes: &[u8]) -> Option<EventState> {
        let head = bytes.get(..EVENT_FILE_LEN)?;
        let mut count = [0; 8];
        count.copy_from_slice(&head[..8]);
        Some(EventState { open: head[8] != 0, signals: u64::from_le_bytes(count) })
    }
}
