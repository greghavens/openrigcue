//! Scripted listener for the dispatcher tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::listener::{Listener, Rate};

/// Values a [`FakeListener`] reports; shared so a test can change them while the dispatcher owns the listener.
#[derive(Debug, Default)]
pub struct FakeState {
    pub running: bool,
    pub check_status_raised: bool,
    pub check_calls: usize,
    pub poll_failure: Option<super::FailurePoint>,
    pub channels: HashMap<String, f64>,
    pub native_channels: HashMap<String, openrigcue_model::native_value::LegacyValue>,
    pub rates: HashMap<&'static str, f64>,
    pub vehicle: Option<String>,
    pub location: Option<String>,
    pub receive_calls: usize,
}

/// A listener whose answers come from a [`FakeState`].
pub struct FakeListener {
    id: String,
    pub state: Arc<Mutex<FakeState>>,
}

fn rate_key(rate: Rate) -> &'static str {
    match rate {
        Rate::Yaw => "yaw_rate",
        Rate::Pitch => "pitch_rate",
        Rate::Roll => "roll_rate",
    }
}

impl FakeListener {
    pub fn new(id: &str) -> Self {
        FakeListener { id: id.to_owned(), state: Arc::default() }
    }

    pub fn set(&mut self, channel: &str, value: f64) {
        self.state.lock().unwrap().channels.insert(channel.to_owned(), value);
    }

    pub fn set_rate(&mut self, rate: Rate, value: f64) {
        self.state.lock().unwrap().rates.insert(rate_key(rate), value);
    }
}

impl Listener for FakeListener {
    fn id(&self) -> &str {
        &self.id
    }
    fn is_running(&mut self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.check_calls += 1;
        !state.check_status_raised && state.running
    }
    fn check_status_raised(&self) -> bool {
        self.state.lock().unwrap().check_status_raised
    }
    fn failure_point(&self) -> Option<super::FailurePoint> {
        self.state.lock().unwrap().poll_failure
    }
    fn receive(&mut self) {
        self.state.lock().unwrap().receive_calls += 1;
    }
    fn channel(&self, name: &str) -> Option<f64> {
        self.state.lock().unwrap().channels.get(name).copied()
    }
    fn native_channel(&self, name: &str) -> Option<openrigcue_model::native_value::LegacyValue> {
        self.state.lock().unwrap().native_channels.get(name).cloned()
    }
    fn rate(&self, rate: Rate) -> Option<f64> {
        self.state.lock().unwrap().rates.get(rate_key(rate)).copied()
    }
    fn vehicle(&self) -> Option<String> {
        self.state.lock().unwrap().vehicle.clone()
    }
    fn location(&self) -> Option<String> {
        self.state.lock().unwrap().location.clone()
    }
}
