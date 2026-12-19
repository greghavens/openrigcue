//! Behaviour tests of the iRacing listener.

use super::memory::test_map::MapBuilder;
use super::*;
use crate::shared_memory::block_reader::fake::FakeBlocks;
use crate::udp_racing::unhandled::ends_dispatcher;

/// A simulator status probe with a fixed answer.
struct FakeSim(bool);

impl SimStatus for FakeSim {
    fn is_running(&mut self) -> Result<bool, Raised> {
        Ok(self.0)
    }
}

/// A data-valid event with scripted outcomes; counts the waits.
#[derive(Default)]
struct FakeEvent {
    /// `None`: OpenEventW fails; `Some(signalled)`: the event opens and the 32 ms wait returns `signalled`.
    startup: Option<bool>,
    waits: usize,
    forgets: usize,
    timeout: bool,
    after_wait: Option<Box<dyn FnMut() + Send>>,
}

impl FakeEvent {
    fn signalling() -> Self {
        FakeEvent { startup: Some(true), ..Self::default() }
    }
}

impl DataValidEvent for FakeEvent {
    fn open_and_wait(&mut self) -> bool {
        self.startup == Some(true)
    }

    fn wait(&mut self) -> bool {
        self.waits += 1;
        if let Some(after) = &mut self.after_wait {
            after();
        }
        !self.timeout
    }
    fn forget(&mut self) {
        self.forgets += 1;
    }
}

type TestIracing = Iracing<FakeBlocks, FakeSim, FakeEvent>;

fn simulator(sim: bool, event: FakeEvent) -> Simulator<FakeSim, FakeEvent> {
    Simulator { status: FakeSim(sim), data_valid: event }
}

const SESSION: &str = "---\nWeekendInfo:\n TrackDisplayShortName: Okayama\n\nDriverInfo:\n DriverCarIdx: 3\n DriverCarSLBlinkRPM: 7400.000\n Drivers:\n - CarIdx: 0\n   CarScreenName: Pace Car\n - CarIdx: 3\n   UserName: A. Driver\n   CarScreenName: Mazda MX-5 Cup\n\n";

/// A connected session in the car, driving.
fn driving() -> MapBuilder {
    let mut map = MapBuilder::new(3);
    map.boolean("IsReplayPlaying", false)
        .boolean("IsOnTrackCar", true)
        .int("SessionNum", 0)
        .float("Speed", 30.0)
        .float("RPM", 5500.0)
        .int("Gear", 4)
        .float("SteeringWheelAngle", 0.5)
        .float("LatAccel", 3.0)
        .float("LongAccel", -2.0)
        .float("VertAccel", 9.8)
        .float("VelocityX", 29.5)
        .float("VelocityY", 1.5)
        .float("VelocityZ", 0.25)
        .float("Yaw", 1.0)
        .float("Pitch", 0.1)
        .float("Roll", -0.2)
        .float("YawRate", 0.3)
        .float("LFshockDefl", 0.05)
        .float("RRshockDefl", 0.07)
        .float("LFshockVel", 0.1)
        .float("TireLF_RumblePitch", 33.0)
        .float("TireRF_RumblePitch", 0.0)
        .float("TireLR_RumblePitch", 0.0)
        .float("TireRR_RumblePitch", 0.0)
        .bits("SessionFlags", 0x0000_0004)
        .int("CarLeftRight", 4)
        .boolean("BrakeABSactive", true)
        .float("OilPress", 4.5)
        .float("ManifoldPress", 1.25)
        .float("OilTemp", 98.0)
        .int("Lap", 7)
        .float("LapDistPct", 0.5)
        .float("FuelLevelPct", 0.75)
        .float("Throttle", 1.0)
        .float("Brake", 0.0)
        .float("Clutch", 0.0)
        .float("LFtempCM", 80.0)
        .float("LFtempCR", 78.0)
        .float("LFtempCL", 82.0)
        .float("RRwearM", 0.9)
        .float("RRwearR", 0.95)
        .float("RRwearL", 0.85)
        .session(SESSION);
    map
}

fn listener(map: &MapBuilder, sim: bool) -> TestIracing {
    let pages = FakeBlocks::default();
    pages.set(MEMORY, map.build());
    Iracing::with_parts(pages, simulator(sim, FakeEvent::signalling()), IracingOptions::default())
}

fn connected(map: &MapBuilder) -> TestIracing {
    let mut iracing = listener(map, true);
    assert!(iracing.is_running().unwrap());
    iracing
}

fn poll(iracing: &mut TestIracing) -> Telemetry {
    let mut t = Telemetry::off();
    assert!(iracing.poll(&mut t).unwrap());
    t
}

/// Liveness: start-up needs the simulator status page and a header with version >= 1 and buffers.
#[test]
fn check_status_startup() {
    let map = driving();
    assert!(!listener(&map, false).is_running().unwrap());
    assert!(listener(&map, true).is_running().unwrap());
    let mut no_buffers = driving();
    no_buffers.header_field(32, 0);
    assert!(!listener(&no_buffers, true).is_running().unwrap());
    let mut version_zero = driving();
    version_zero.header_field(0, 0);
    assert!(!listener(&version_zero, true).is_running().unwrap());
    // A genuine mapping creation/access failure fails start-up and the liveness test, which
    // ends the dispatcher's loop.
    let denied = FakeBlocks::default();
    denied.fail_open(MEMORY.name, Some(std::io::ErrorKind::PermissionDenied));
    let error = Iracing::with_parts(denied, simulator(true, FakeEvent::signalling()), IracingOptions::default())
        .is_running()
        .unwrap_err();
    assert!(ends_dispatcher(&error));
}

/// The receive step waits once on the data-valid event before reading;
/// the liveness test while connected does not wait again.
#[test]
fn receive_data_waits_for_the_event() {
    let mut iracing = connected(&driving());
    assert!(iracing.is_running().unwrap());
    assert_eq!(iracing.simulator.data_valid.waits, 0);
    poll(&mut iracing);
    assert_eq!(iracing.simulator.data_valid.waits, 1);
}

/// Channels: before and after the engine-off test, with their signs and conversions.
#[test]
fn get_channel_mapping() {
    let mut iracing = connected(&driving());
    let t = poll(&mut iracing);
    assert_eq!(t.speed, 30.0);
    assert_eq!(t.gear, 4.0);
    assert_eq!(t.max_rpm, 7400.0);
    assert_eq!(t.vehicle, "Mazda MX-5 Cup");
    assert_eq!(t.steering_wheel_angle, 3.0); // dams_front_tl_mode 0: LatAccel
    assert_eq!(t.rpm, 5500.0);
    assert_eq!(t.lateral_velocity, -1.5);
    assert_eq!(t.longitudinal_velocity, 29.5);
    assert_eq!(t.vertical_velocity, 29.5); // VelocityX
    assert_eq!(t.vertical_acceleration, f64::from(9.8f32) - 9.8);
    assert_eq!(t.lateral_acceleration, 3.0);
    assert_eq!(t.longitudinal_acceleration, -2.0);
    assert_eq!(t.yaw, -rad_to_deg(1.0));
    assert_eq!(t.pitch, -rad_to_deg(f64::from(0.1f32)));
    assert_eq!(t.roll, rad_to_deg(f64::from(-0.2f32)));
    assert_eq!(iracing.motion_rates().yaw_rate, Some(f64::from(0.3f32)));
    assert_eq!(t.location, "Okayama");
    assert_eq!(t.flag, 1.0);
    assert_eq!(t.raw_flag, 4.0);
    assert_eq!((t.spotter_left, t.spotter_right), (1.0, 1.0));
    assert_eq!(t.abs_lock, 1.0);
    assert_eq!(t.oil_pressure, 450.0);
    assert_eq!(t.turbo_boost_pressure, 125.0);
    assert_eq!(t.oil_temperature, 98.0);
    assert_eq!(t.lap, 7.0);
    assert_eq!(t.lap_dist_percent, 0.5);
    assert_eq!(t.fuel_level, 0.75);
    assert_eq!(t.water_temperature, 0.0);
    assert_eq!(t.tyre_pressure_lf, 0.0);
    assert_eq!(t.rumble_pitch_lf, 33.0);
}
