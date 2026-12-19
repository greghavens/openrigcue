//! Fernbus Simulator, The Bus, Tourist Bus Simulator: the game's telemetry web interface
//! `http://localhost:<port>/Vehicles/Current` (listener key `bussim`).

use std::time::Duration;

use openrigcue_model::{native_value::LegacyValue, Telemetry};

use super::http::{HttpClient, HttpGet};
use super::python::json::{loads_bytes, Json};
use crate::udp_flight::{clear_listener_channels, AngularRates, FlightSource};
use crate::{Source, SourceError};

/// `NETWORK_PORT/bussim` default.
pub const DEFAULT_PORT: u16 = 37337;
/// Timeout of one GET request.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(100);

/// The bus simulator listener.
pub struct BusSim<H: HttpGet = HttpClient> {
    http: H,
    url: String,
    latest: Option<Json>,
    connected: bool,
}

impl BusSim<HttpClient> {
    pub fn new(port: u16) -> Self {
        Self::with_http(HttpClient::new(REQUEST_TIMEOUT), port)
    }

    /// The URL uses the configured `NETWORK_PORT/bussim` text as it is, without converting it to an integer.
    pub fn from_port_text(port: String) -> Self {
        Self::with_http_port_text(HttpClient::new(REQUEST_TIMEOUT), port)
    }
}

impl<H: HttpGet> BusSim<H> {
    pub fn with_http(http: H, port: u16) -> Self {
        Self::with_http_port_text(http, port.to_string())
    }

    pub fn with_http_port_text(http: H, port: String) -> Self {
        BusSim { http, url: format!("http://localhost:{port}/Vehicles/Current"), latest: None, connected: false }
    }

    /// A channel read: every answer comes from the last JSON document and any failure reads 0.
    fn write_channels(document: &Json, t: &mut Telemetry) {
        let previous_vehicle = t.vehicle.clone();
        clear_listener_channels(t);
        let get = |path: &[&str]| path.iter().try_fold(document, |node, key| node.get(key));
        let int_or_zero = |key: &str| get(&[key]).and_then(Json::python_int).unwrap_or(0.0);
        let raw_or_zero = |path: &[&str]| get(path).and_then(Json::channel_value).unwrap_or(0.0);
        let suspension = |wheel: usize| {
            document
                .get("Wheels")
                .and_then(|wheels| wheels.index(wheel))
                .and_then(|w| w.get("CurrentSuspension"))
                .and_then(Json::number)
                .map_or(0.0, |travel| travel / 1000.0)
        };
        // Speed in the game's unit (km/h), not converted.
        t.speed = int_or_zero("Speed");
        t.rpm = int_or_zero("RPM");
        t.max_rpm = int_or_zero("MaxRPM");
        t.yaw = raw_or_zero(&["Rotation", "Yaw"]);
        t.roll = raw_or_zero(&["Rotation", "Roll"]);
        t.pitch = raw_or_zero(&["Rotation", "Pitch"]);
        t.gear = raw_or_zero(&["Gearbox", "CurrentGear"]);
        // Wheel order of the listener: 0 lf, 1 lr, 2 rf, 3 rr.
        t.suspension_travel_lf = suspension(0);
        t.suspension_travel_lr = suspension(1);
        t.suspension_travel_rf = suspension(2);
        t.suspension_travel_rr = suspension(3);
        t.steering_wheel_angle = raw_or_zero(&["Steering"]);
        t.vehicle = match document.get("ActorName") {
            Some(Json::Str(name)) => name.clone(),
            // A non-string name is not a usable vehicle id.
            Some(_) => previous_vehicle,
            None => String::new(),
        };
    }
}

impl<H: HttpGet> Source for BusSim<H> {
    fn id(&self) -> &'static str {
        "bussim"
    }

    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        use LegacyValue::{Float, Int};
        let Some(document) = self.latest.as_ref().filter(|_| self.connected) else { return Some(Int(0)) };
        let get = |path: &[&str]| path.iter().try_fold(document, |node, key| node.get(key));
        let answer = match name {
            "speed" | "rpm" | "max_rpm" => {
                let key = match name {
                    "speed" => "Speed",
                    "rpm" => "RPM",
                    _ => "MaxRPM",
                };
                get(&[key]).and_then(Json::native_integer)
            }
            "yaw" | "roll" | "pitch" => {
                let key = match name {
                    "yaw" => "Yaw",
                    "roll" => "Roll",
                    _ => "Pitch",
                };
                get(&["Rotation", key]).map(Json::native)
            }
            "gear" => get(&["Gearbox", "CurrentGear"]).map(Json::native),
            "steering_wheel_angle" => get(&["Steering"]).map(Json::native),
            "car_name" => get(&["ActorName"]).map(Json::native),
            "suspension_travel_lf" | "suspension_travel_lr" | "suspension_travel_rf" | "suspension_travel_rr" => {
                let i = match name {
                    "suspension_travel_lf" => 0,
                    "suspension_travel_lr" => 1,
                    "suspension_travel_rf" => 2,
                    _ => 3,
                };
                document
                    .get("Wheels")
                    .and_then(|wheels| wheels.index(i))
                    .and_then(|wheel| wheel.get("CurrentSuspension"))
                    .and_then(Json::number)
                    .map(|travel| Float(travel / 1000.0))
            }
            _ => None,
        };
        Some(answer.unwrap_or(Int(0)))
    }

    /// The liveness test: one GET per call (any status code), JSON body, connected when the
    /// document has an `ActorName` entry. A failed request keeps the previous document.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        let document = self.http.get(&self.url, &[]).ok().and_then(|reply| loads_bytes(&reply.body).ok());
        let Some(document) = document else {
            self.connected = false;
            return Ok(false);
        };
        self.connected = document.get("ActorName").is_some();
        self.latest = Some(document);
        Ok(self.connected)
    }

    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        Ok(true)
    }

    /// Numeric compatibility view (all 0 unless connected).
    fn poll(&mut self, t: &mut Telemetry) -> Result<bool, SourceError> {
        match (&self.latest, self.connected) {
            (Some(document), true) => Self::write_channels(document, t),
            _ => clear_listener_channels(t),
        }
        Ok(true)
    }
}

impl<H: HttpGet> FlightSource for BusSim<H> {
    fn angular_rates(&self) -> AngularRates {
        AngularRates::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_memory::http::testing::ScriptedHttp;

    const URL: &str = "http://localhost:37337/Vehicles/Current";

    fn source() -> (BusSim<ScriptedHttp>, ScriptedHttp) {
        let http = ScriptedHttp::default();
        (BusSim::with_http(http.clone(), DEFAULT_PORT), http)
    }

    /// Channels: integer Speed/RPM/MaxRPM, raw rotation/gear/steering, /1000 suspension in the
    /// listener's wheel order, name from ActorName, 0 for missing values.
    #[test]
    fn get_channel_mapping() {
        let (mut s, http) = source();
        http.reply(
            URL,
            200,
            r#"{"ActorName": "MAN Lion's Coach", "Speed": 54.9, "RPM": 1500.7, "MaxRPM": 2400,
                "Rotation": {"Pitch": 1.5, "Roll": -2.0, "Yaw": 180.0}, "Gearbox": {"CurrentGear": 3},
                "Steering": -0.25,
                "Wheels": [{"CurrentSuspension": 100}, {"CurrentSuspension": 200},
                           {"CurrentSuspension": 300}, {"CurrentSuspension": 400}]}"#,
        );
        assert!(s.is_running().unwrap());
        let mut t = Telemetry::off();
        assert!(s.poll(&mut t).unwrap());
        assert_eq!((t.speed, t.rpm, t.max_rpm), (54.0, 1500.0, 2400.0));
        assert_eq!((t.pitch, t.roll, t.yaw, t.gear), (1.5, -2.0, 180.0, 3.0));
        assert_eq!(t.steering_wheel_angle, -0.25);
        assert_eq!(
            (t.suspension_travel_lf, t.suspension_travel_lr, t.suspension_travel_rf, t.suspension_travel_rr),
            (0.1, 0.2, 0.3, 0.4)
        );
        assert_eq!(t.vehicle, "MAN Lion's Coach");

        http.reply(URL, 200, r#"{"ActorName": "X", "Speed": "fast"}"#);
        assert!(s.is_running().unwrap());
        s.poll(&mut t).unwrap();
        assert_eq!((t.speed, t.rpm, t.suspension_travel_lf), (0.0, 0.0, 0.0));
    }
}
