//! War Thunder / Aces of Thunder: the game's local web server, `/indicators` and `/state` polled by a
//! background thread (listener key `warthunder`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, python_compare::native_equal, Telemetry};

use super::http::{HttpClient, HttpGet};
use super::python::int_of_round6;
use super::python::json::{loads_bytes, Json};
use crate::udp_flight::python::fold_roll;
use crate::udp_flight::{clear_listener_channels, AngularRates, FlightSource};
use crate::udp_racing::project_motor_racing::NetworkPortsReader;
use crate::{NativeRead, Source, SourceError};

/// `NETWORK_PORT/warthunder` default.
pub const DEFAULT_PORT: u16 = 8111;
/// Timeout of one GET request.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(50);
/// Poll pause while the game answers, and while it does not.
const CONNECTED_PAUSE: Duration = Duration::from_millis(10);
const DISCONNECTED_PAUSE: Duration = Duration::from_secs(1);

/// The two documents of the last successful poll.
#[derive(Debug, Clone, Default)]
struct Documents {
    indicators: Option<Json>,
    state: Option<Json>,
    connected: bool,
}

/// One poll: both GETs must answer 200 with JSON for `connected`.
fn poll_once(http: &mut dyn HttpGet, indicators_url: &str, state_url: &str, documents: &Mutex<Documents>) -> bool {
    // A failed `/indicators` request skips the `/state` request.
    let responses = match http.get(indicators_url, &[]) {
        Ok(indicators) => http.get(state_url, &[]).map(|state| (indicators, state)),
        Err(error) => Err(error),
    };
    let Ok((i, s)) = responses else {
        documents.lock().unwrap_or_else(PoisonError::into_inner).connected = false;
        return false;
    };
    if i.status != 200 || s.status != 200 {
        documents.lock().unwrap_or_else(PoisonError::into_inner).connected = false;
        return false;
    }
    let Ok(indicators) = loads_bytes(&i.body) else {
        documents.lock().unwrap_or_else(PoisonError::into_inner).connected = false;
        return false;
    };
    // Each JSON assignment precedes the next decode. A bad state document leaves
    // newly published indicators and the previous state visible to its independently gated getters.
    documents.lock().unwrap_or_else(PoisonError::into_inner).indicators = Some(indicators);
    let Ok(state) = loads_bytes(&s.body) else {
        documents.lock().unwrap_or_else(PoisonError::into_inner).connected = false;
        return false;
    };
    // The state assignment and the connected flag are published together: one step for a getter.
    let mut documents = documents.lock().unwrap_or_else(PoisonError::into_inner);
    documents.state = Some(state);
    documents.connected = true;
    true
}

enum StartupPort {
    Fixed(String),
    Native(NetworkPortsReader),
}

impl StartupPort {
    /// Called once when the worker starts, before its retry loop. No integer conversion occurs.
    fn urls(self) -> Option<(String, String)> {
        let port = match self {
            Self::Fixed(port) => port,
            Self::Native(read) => {
                openrigcue_model::python_repr::str_native(read().get("warthunder")?).ok()?.scalar_string()?
            }
        };
        let base = format!("http://localhost:{port}");
        Some((format!("{base}/indicators"), format!("{base}/state")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocumentField {
    State(&'static str),
    Indicator(&'static str),
}

/// The per-tick memory of `longitudinal_acceleration` (the speed change between two requests).
#[derive(Debug, Clone, Default, PartialEq)]
struct SurgeMemory {
    previous_speed: Option<LegacyValue>,
    previous_change: Option<LegacyValue>,
}

impl SurgeMemory {
    /// The `longitudinal_acceleration` read: 0 on the first call;
    /// then the speed difference since the previous call, or the last non-zero difference while the speed holds.
    fn next(&mut self, speed: f64) -> f64 {
        self.read(LegacyValue::Float(speed)).and_then(|value| value.number()).unwrap_or(0.0)
    }

    fn read(&mut self, speed: LegacyValue) -> Option<LegacyValue> {
        self.read_with(|| Some(speed.clone()))
    }

    fn read_with(&mut self, mut speed: impl FnMut() -> Option<LegacyValue>) -> Option<LegacyValue> {
        let Some(previous) = self.previous_speed.as_ref().filter(|value| !matches!(value, LegacyValue::None)) else {
            self.previous_speed = Some(speed()?);
            return Some(LegacyValue::Int(0));
        };
        let change = difference(&speed()?, previous)?;
        self.previous_speed = Some(speed()?);
        if !native_equal(&change, &LegacyValue::Int(0)) {
            self.previous_change = Some(change.clone());
            return Some(change);
        }
        Some(self.previous_change.clone().unwrap_or(LegacyValue::Int(0)))
    }
}

fn integer(value: &LegacyValue) -> Option<i64> {
    match value {
        LegacyValue::Int(n) => Some(*n),
        LegacyValue::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn bounded_integer(value: i128) -> LegacyValue {
    i64::try_from(value).map_or_else(|_| LegacyValue::Float(value as f64), LegacyValue::Int)
}

fn difference(left: &LegacyValue, right: &LegacyValue) -> Option<LegacyValue> {
    if let (Some(left), Some(right)) = (integer(left), integer(right)) {
        Some(bounded_integer(i128::from(left) - i128::from(right)))
    } else {
        Some(LegacyValue::Float(left.number()? - right.number()?))
    }
}

fn multiply(value: &LegacyValue, factor: i64) -> Option<LegacyValue> {
    if let Some(integer) = integer(value) {
        return Some(bounded_integer(i128::from(integer) * i128::from(factor)));
    }
    Some(match value {
        LegacyValue::Float(value) => LegacyValue::Float(value * factor as f64),
        LegacyValue::Str(text) => LegacyValue::Str(text.repeat(factor.max(0) as usize)),
        LegacyValue::List(values) => {
            LegacyValue::List((0..factor.max(0)).flat_map(|_| values.iter().cloned()).collect())
        }
        _ => return None,
    })
}

fn attitude(value: &LegacyValue) -> Option<LegacyValue> {
    let value = multiply(value, -1)?;
    let number = value.number()?;
    if number > 90.0 {
        difference(&LegacyValue::Int(180), &value)
    } else if number < -90.0 {
        difference(&LegacyValue::Int(-180), &value)
    } else {
        Some(value)
    }
}

/// Roll in a balanced turn, from turn rate (rad/s) and true airspeed (km/h): atan(v·ω / g), right wing down positive.
fn estimated_roll(turn: f64, tas_kmh: f64) -> f64 {
    (tas_kmh / 3.6 * turn / 9.81).atan().to_degrees()
}

/// Pitch as climb angle plus the share of angle of attack that lies in the vertical plane, nose up positive.
fn estimated_pitch(vy: f64, tas_kmh: f64, aoa: f64, roll: f64) -> f64 {
    let tas = tas_kmh / 3.6;
    let climb = if tas > 1.0 { (vy / tas).clamp(-1.0, 1.0).asin().to_degrees() } else { 0.0 };
    fold_roll(climb + aoa * roll.to_radians().cos())
}

fn rounded_text(value: &Json) -> Option<LegacyValue> {
    let text = match value {
        Json::Int(value) => value.to_string(),
        Json::Bool(value) => i64::from(*value).to_string(),
        Json::Float(value) => crate::udp_racing::int_text(int_of_round6(*value)?)?,
        _ => return None,
    };
    Some(LegacyValue::Str(text))
}

/// The War Thunder listener; the poll thread runs from construction
/// until the source is dropped.
pub struct WarThunder {
    documents: Arc<Mutex<Documents>>,
    surge: Mutex<SurgeMemory>,
    rates: AngularRates,
    stop: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
}

impl WarThunder {
    pub fn new(port: u16) -> Self {
        Self::with_http(HttpClient::new(REQUEST_TIMEOUT), port)
    }

    pub fn with_http(http: impl HttpGet + 'static, port: u16) -> Self {
        Self::with_startup(http, StartupPort::Fixed(port.to_string()))
    }

    /// Keep the settings the worker read at entry, independently of dispatcher progress.
    pub fn with_live_network_ports(reader: NetworkPortsReader) -> Self {
        Self::with_startup(HttpClient::new(REQUEST_TIMEOUT), StartupPort::Native(reader))
    }

    fn with_startup(http: impl HttpGet + 'static, startup: StartupPort) -> Self {
        let documents = Arc::new(Mutex::new(Documents::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let poller = {
            let (documents, stop) = (Arc::clone(&documents), Arc::clone(&stop));
            let mut http = http;
            thread::Builder::new()
                .name("warthunder_main_loop".into())
                .spawn(move || {
                    let Some((indicators_url, state_url)) = startup.urls() else { return };
                    while !stop.load(Ordering::Relaxed) {
                        let connected = poll_once(&mut http, &indicators_url, &state_url, &documents);
                        thread::sleep(if connected { CONNECTED_PAUSE } else { DISCONNECTED_PAUSE });
                    }
                })
                .ok()
        };
        WarThunder { documents, surge: Mutex::default(), rates: AngularRates::default(), stop, poller }
    }

    fn snapshot(&self) -> Documents {
        self.documents.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Every channel read; each reads 0 on any failure, and every
    /// channel reads 0 while there is no state document or its `valid` entry is `false`.
    fn write_channels(&mut self, documents: &Documents, t: &mut Telemetry) {
        clear_listener_channels(t);
        self.rates = AngularRates::default();
        let (Some(state), Some(indicators)) = (&documents.state, &documents.indicators) else { return };
        if !matches!(state, Json::Object(_)) || matches!(state.get("valid"), None | Some(Json::Bool(false))) {
            return;
        }
        let number = |doc: &Json, key: &str| doc.get(key).and_then(Json::number);
        let raw = |doc: &Json, key: &str| doc.get(key).and_then(Json::channel_value).unwrap_or(0.0);
        let horizon = |key: &str| number(indicators, key).map(|a| fold_roll(-a));
        let tas = number(state, "TAS, km/h");
        t.speed = number(indicators, "speed").and_then(int_of_round6).unwrap_or(0.0);
        t.rpm = number(indicators, "rpm").and_then(int_of_round6).unwrap_or(0.0);
        t.yaw = raw(indicators, "compass");
        t.lateral_acceleration = raw(state, "AoA, deg");
        t.vertical_acceleration = number(state, "Ny").map_or(0.0, |ny| ny - 1.0);
        t.max_rpm = 20000.0;
        // Planes without an artificial horizon send no attitude: estimate it from the flight data.
        t.roll = horizon("aviahorizon_roll")
            .or_else(|| Some(estimated_roll(number(indicators, "turn")?, tas?)))
            .unwrap_or(0.0);
        t.pitch = horizon("aviahorizon_pitch")
            .or_else(|| {
                let aoa = number(state, "AoA, deg").unwrap_or(0.0);
                Some(estimated_pitch(number(state, "Vy, m/s")?, tas?, aoa, t.roll))
            })
            .unwrap_or(0.0);
        t.longitudinal_acceleration = number(indicators, "speed")
            .map_or(0.0, |speed| self.surge.get_mut().unwrap_or_else(PoisonError::into_inner).next(speed));
        // Anything but a string cannot be upper-cased, which reads 0 (no name).
        t.vehicle = match indicators.get("type") {
            Some(Json::Str(kind)) => kind.to_uppercase(),
            _ => String::new(),
        };
        self.rates = AngularRates {
            yaw: number(indicators, "turn").map_or(0.0, |turn| turn * 10.0),
            pitch: raw(state, "elevator, %"),
            roll: raw(state, "Wx, deg/s"),
        };
    }

    fn native_with(&self, name: &str, mut read: impl FnMut(DocumentField) -> Option<Json>) -> NativeRead {
        use LegacyValue::{Float, Int, Str};
        let mut answer = || -> Option<LegacyValue> {
            // The gate closes only for the literal false; numeric zero is allowed.
            if matches!(read(DocumentField::State("valid"))?, Json::Bool(false)) {
                return None;
            }
            match name {
                "speed" => rounded_text(&read(DocumentField::Indicator("speed"))?),
                "rpm" => rounded_text(&read(DocumentField::Indicator("rpm"))?),
                "max_rpm" => Some(Str("20000".into())),
                "car_name" => match read(DocumentField::Indicator("type"))? {
                    Json::Str(kind) => Some(Str(kind.to_uppercase())),
                    _ => None,
                },
                "yaw" => Some(read(DocumentField::Indicator("compass"))?.native()),
                "yaw_rate" => multiply(&read(DocumentField::Indicator("turn"))?.native(), 10),
                "pitch_rate" => Some(read(DocumentField::State("elevator, %"))?.native()),
                "roll_rate" => Some(read(DocumentField::State("Wx, deg/s"))?.native()),
                "lateral_acceleration" => Some(read(DocumentField::State("AoA, deg"))?.native()),
                "vertical_acceleration" => difference(&read(DocumentField::State("Ny"))?.native(), &Int(1)),
                "roll" => match read(DocumentField::Indicator("aviahorizon_roll")) {
                    Some(value) => attitude(&value.native()),
                    None => Some(Float(estimated_roll(
                        read(DocumentField::Indicator("turn"))?.number()?,
                        read(DocumentField::State("TAS, km/h"))?.number()?,
                    ))),
                },
                "pitch" => match read(DocumentField::Indicator("aviahorizon_pitch")) {
                    Some(value) => attitude(&value.native()),
                    None => {
                        let tas = read(DocumentField::State("TAS, km/h"))?.number()?;
                        let turn = read(DocumentField::Indicator("turn")).and_then(|turn| turn.number());
                        let roll = turn.map_or(0.0, |turn| estimated_roll(turn, tas));
                        let aoa = read(DocumentField::State("AoA, deg")).and_then(|aoa| aoa.number()).unwrap_or(0.0);
                        Some(Float(estimated_pitch(read(DocumentField::State("Vy, m/s"))?.number()?, tas, aoa, roll)))
                    }
                },
                "longitudinal_acceleration" => self
                    .surge
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .read_with(|| read(DocumentField::Indicator("speed")).map(|value| value.native())),
                _ => Some(Int(0)),
            }
        };
        NativeRead::Value(answer().unwrap_or(Int(0)))
    }
}

impl Source for WarThunder {
    fn id(&self) -> &'static str {
        "warthunder"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        match self.read_native(name) {
            NativeRead::Value(value) => Some(value),
            _ => None,
        }
    }

    /// A channel read is atomic with respect to the poll thread: it cannot replace a document in the
    /// middle of it, so the documents stay held for the whole call.
    fn read_native(&self, name: &str) -> NativeRead {
        let docs = self.documents.lock().unwrap_or_else(PoisonError::into_inner);
        self.native_with(name, |field| match field {
            DocumentField::State(key) => docs.state.as_ref()?.get(key).cloned(),
            DocumentField::Indicator(key) => docs.indicators.as_ref()?.get(key).cloned(),
        })
    }

    /// The liveness test: the poll thread's `connected` flag.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        Ok(self.documents.lock().unwrap_or_else(PoisonError::into_inner).connected)
    }

    /// Receives (the `connected` flag) and writes the channels from the latest documents.
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        let documents = self.snapshot();
        self.write_channels(&documents, t);
        Ok(documents.connected)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(self.documents.lock().unwrap_or_else(PoisonError::into_inner).connected)
    }
}

impl FlightSource for WarThunder {
    fn angular_rates(&self) -> AngularRates {
        self.rates
    }
}

impl Drop for WarThunder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(poller) = self.poller.take() {
            let _ = poller.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_memory::http::testing::ScriptedHttp;

    const IND: &str = "http://localhost:8111/indicators";
    const ST: &str = "http://localhost:8111/state";

    #[test]
    fn poll_requires_both_documents() {
        let docs = Mutex::new(Documents::default());
        let mut http = ScriptedHttp::default();
        http.reply(IND, 200, r#"{"speed": 1}"#);
        http.reply(ST, 500, r#"{}"#);
        assert!(!poll_once(&mut http, IND, ST, &docs));
        http.reply(IND, 200, r#"{"speed": 1}"#);
        http.reply(ST, 200, r#"{"valid": true}"#);
        assert!(poll_once(&mut http, IND, ST, &docs));
        http.reply(IND, 200, "oops");
        http.reply(ST, 200, r#"{"valid": true}"#);
        assert!(!poll_once(&mut http, IND, ST, &docs));
        assert!(docs.lock().unwrap().indicators.is_some());
    }

    fn documents(indicators: &str, state: &str) -> Documents {
        Documents {
            indicators: Some(super::super::python::json::loads(indicators).unwrap()),
            state: Some(super::super::python::json::loads(state).unwrap()),
            connected: true,
        }
    }

    fn source() -> WarThunder {
        WarThunder {
            documents: Arc::default(),
            surge: Mutex::default(),
            rates: AngularRates::default(),
            stop: Arc::new(AtomicBool::new(true)),
            poller: None,
        }
    }

    /// Channel mapping and the gate on a false `valid`.
    #[test]
    fn get_channel_mapping() {
        let mut s = source();
        let docs = documents(
            r#"{"speed": 99.9999996, "rpm": 2400.4, "compass": 271.5, "turn": 1.5, "type": "spitfire_mk1",
                "aviahorizon_roll": -100.0, "aviahorizon_pitch": 10.0}"#,
            r#"{"valid": true, "AoA, deg": 2.5, "Wx, deg/s": -4.0, "elevator, %": 30, "Ny": 1.25}"#,
        );
        let mut t = Telemetry::off();
        s.write_channels(&docs, &mut t);
        assert_eq!((t.speed, t.rpm, t.yaw, t.max_rpm), (100.0, 2400.0, 271.5, 20000.0));
        assert_eq!((t.lateral_acceleration, t.vertical_acceleration), (2.5, 0.25));
        assert_eq!((t.roll, t.pitch), (80.0, -10.0));
        assert_eq!(t.longitudinal_acceleration, 0.0);
        assert_eq!(t.vehicle, "SPITFIRE_MK1");
        assert_eq!(s.angular_rates(), AngularRates { yaw: 15.0, pitch: 30.0, roll: -4.0 });

        let invalid = documents(r#"{"speed": 50}"#, r#"{"valid": false}"#);
        s.write_channels(&invalid, &mut t);
        assert_eq!((t.speed, t.max_rpm), (0.0, 0.0));
        // Only the literal false closes the gate: 0 does not.
        let zero_valid = documents(r#"{"speed": 50}"#, r#"{"valid": 0}"#);
        s.write_channels(&zero_valid, &mut t);
        assert_eq!(t.speed, 50.0);
    }

    /// A plane without an artificial horizon (the I-153P sends only `bank`, the slip needle): roll comes
    /// from the turn rate, pitch from the climb angle, in both the frame and the channel reads.
    #[test]
    fn attitude_without_a_horizon_is_estimated() {
        let native = |s: &WarThunder, name| match s.read_native(name) {
            NativeRead::Value(value) => value.number().unwrap(),
            other => panic!("{name}: {other:?}"),
        };
        for (turn, roll) in [(0.3, 68.575), (-0.3, -68.575)] {
            let mut s = source();
            let docs = documents(
                &format!(r#"{{"speed": 83, "turn": {turn}, "bank": 8.0, "type": "i-153p"}}"#),
                r#"{"valid": true, "TAS, km/h": 300, "Vy, m/s": 10.0, "AoA, deg": 2.0, "Ny": 1.5}"#,
            );
            let mut t = Telemetry::off();
            s.write_channels(&docs, &mut t);
            assert!((t.roll - roll).abs() < 0.01, "roll {}", t.roll);
            assert!((t.pitch - 7.623).abs() < 0.01, "pitch {}", t.pitch);
            *s.documents.lock().unwrap() = docs;
            assert!((native(&s, "roll") - t.roll).abs() < 1e-9);
            assert!((native(&s, "pitch") - t.pitch).abs() < 1e-9);
        }
    }
}
