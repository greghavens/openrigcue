//! The data-valid event's Windows operations, relayed on demand over the existing
//! application control connection. Counters cannot reproduce current Win32
//! readiness, and an eager bridge waiter would consume auto-reset events.

use std::sync::Arc;
use std::time::Duration;

use super::super::held::{Registry, RemoteEvent};
use super::DATA_VALID_EVENT;

/// Native WaitForSingleObject timeout; the control proxy adds transport latency.
pub const DATA_VALID_TIMEOUT: Duration = Duration::from_millis(32);

pub trait DataValidEvent: Send {
    fn open_and_wait(&mut self) -> bool;
    fn wait(&mut self) -> bool;
    /// Shutdown forgets the handle value without closing the handle.
    fn forget(&mut self) {}
}

pub struct BridgeEvent {
    registry: Arc<Registry>,
    current: Option<RemoteEvent>,
}

impl BridgeEvent {
    pub fn new() -> Self {
        Self { registry: Registry::global(), current: None }
    }
}

impl Default for BridgeEvent {
    fn default() -> Self {
        Self::new()
    }
}

impl DataValidEvent for BridgeEvent {
    fn open_and_wait(&mut self) -> bool {
        // A new OpenEventW is performed on every startup attempt. Timeout or
        // failure forgets the logical handle, leaving the Windows handle open.
        let reply = self.registry.open_event(DATA_VALID_EVENT);
        self.current = reply.filter(|reply| reply.result == 0).and_then(|reply| reply.handle);
        self.current.is_some()
    }

    fn wait(&mut self) -> bool {
        // The wait succeeds with no handle (file mode).
        // A real opened handle succeeds only for WAIT_OBJECT_0.
        self.current.is_none_or(|handle| self.registry.wait_event(handle).is_some_and(|reply| reply.result == 0))
    }

    fn forget(&mut self) {
        self.current = None;
    }
}
