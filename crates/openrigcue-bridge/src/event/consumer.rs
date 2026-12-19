//! Opening and waiting on a game's named event (OpenEventW/WaitForSingleObject).
//! The creator decides reset behavior; this consumer neither creates nor resets the event.

pub const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
pub const WAIT_FAILED: u32 = u32::MAX;

pub trait EventApi {
    type Handle;
    fn open(&mut self, name: &str, access: u32, inherit: bool) -> Option<Self::Handle>;
    fn wait(&mut self, handle: &Self::Handle, milliseconds: u32) -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitResult {
    pub token: u64,
    pub result: u32,
}

/// Keeps every opened handle for this app control session without closing any;
/// the kernel decides what each requested wait consumes.
pub struct Consumer<A: EventApi> {
    api: A,
    handles: Vec<A::Handle>,
}

impl<A: EventApi> Consumer<A> {
    pub fn new(api: A) -> Self {
        Self { api, handles: Vec::new() }
    }
    pub fn has_handles(&self) -> bool {
        !self.handles.is_empty()
    }

    pub fn open_and_wait(&mut self, name: &str) -> WaitResult {
        let Some(handle) = self.api.open(name, SYNCHRONIZE_ACCESS, false) else {
            return WaitResult { token: 0, result: WAIT_FAILED };
        };
        self.handles.push(handle);
        self.wait(self.handles.len() as u64)
    }

    pub fn wait(&mut self, token: u64) -> WaitResult {
        let handle = token
            .checked_sub(1)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.handles.get(index));
        let result = handle.map_or(WAIT_FAILED, |handle| self.api.wait(handle, super::DATA_VALID_WAIT_MS));
        WaitResult { token, result }
    }
}
