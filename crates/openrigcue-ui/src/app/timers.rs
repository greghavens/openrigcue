//! Independent timer callbacks. The shared application-state mutex
//! protects the application's values; only callbacks marked as needing it take the
//! UI update lock before acquiring that state mutex.

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Instant;

use super::MyApp;
use crate::host::lock;

#[derive(Default)]
pub(super) struct Wake {
    state: Mutex<WakeState>,
    changed: Condvar,
}

#[derive(Default)]
struct WakeState {
    cancelled: bool,
    dispatched: bool,
}

impl Wake {
    /// Cancellation can prevent dispatch, but cannot retract an entered callback.
    pub(super) fn cancel(&self) -> bool {
        let mut state = lock(&self.state);
        if state.dispatched {
            return false;
        }
        state.cancelled = true;
        self.changed.notify_all();
        true
    }

    fn dispatch(&self) -> bool {
        let mut state = lock(&self.state);
        if state.cancelled || state.dispatched {
            return false;
        }
        state.dispatched = true;
        self.changed.notify_all();
        true
    }

    fn wait(&self, due: Instant) -> bool {
        let mut state = lock(&self.state);
        while !state.cancelled {
            let delay = due.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                return true;
            }
            (state, _) = self.changed.wait_timeout(state, delay).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        false
    }
}

struct Job {
    app: Arc<Mutex<MyApp>>,
    id: u64,
    due: Instant,
    wake: Arc<Wake>,
    update_lock: Option<Arc<crate::host::UpdateLock>>,
}

impl Job {
    fn run(self) {
        if self.wake.wait(self.due) {
            self.expire();
        }
    }

    fn expire(self) {
        // The timer checks its cancellation event before entering the
        // callback. The callback's own update lock is acquired afterward.
        if !self.wake.dispatch() {
            return;
        }
        // Only callbacks marked as needing the update lock use
        // this gate. Acquire it before touching the application state.
        let _update_guard = self.update_lock.as_ref().map(|gate| gate.lock());
        let mut app = lock(&self.app);
        let Some(index) = app.timers.iter().position(|timer| timer.id == self.id) else { return };
        let timer = app.timers.remove(index);
        (timer.run)(&mut app);
    }
}

pub(super) fn start(
    app: Weak<Mutex<MyApp>>,
    id: u64,
    due: Instant,
    wake: Arc<Wake>,
    update_lock: Option<Arc<crate::host::UpdateLock>>,
) {
    // A bound Timer callback retains its application until completion/cancel.
    let Some(app) = app.upgrade() else { return };
    let job = Job { app, id, due, wake, update_lock };
    if let Err(error) = std::thread::Builder::new().name("Timer".into()).spawn(move || job.run()) {
        tracing::error!(%error, "timer thread not started");
    }
}
