//! The HUD driver against a fake BLE stack: no adapter, bus or radio is touched.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use openrigcue_model::Telemetry;

use super::*;

/// The fake HUD and radio, shared by the fake central and its connections.
#[derive(Default)]
struct Bench {
    devices: Vec<Advertiser>,
    discover_error: Option<BleError>,
    services: Vec<Service>,
    revision: Vec<u8>,
    connected: bool,
    /// Response writes that fail before the next one succeeds.
    failing_writes: usize,
    /// The HUD answers every chunk with a notification.
    notify_on_write: bool,
    pending_notification: bool,
    /// The HUD drops each link after this many telemetry lines.
    lines_before_drop: Option<usize>,
    /// Telemetry lines on the current link.
    link_lines: usize,
    lines: Vec<String>,
    chunks: Vec<usize>,
    events: Vec<String>,
}

type SharedBench = Arc<Mutex<Bench>>;

struct FakeCentral(SharedBench);

struct FakeLink(SharedBench);

impl Central for FakeCentral {
    fn discover(&mut self) -> Result<Vec<Advertiser>, BleError> {
        let mut b = self.0.lock().unwrap();
        b.events.push("discover".into());
        match b.discover_error.clone() {
            Some(error) => Err(error),
            None => Ok(b.devices.clone()),
        }
    }

    fn connect(&mut self, address: &str) -> Result<Box<dyn Peripheral>, BleError> {
        let mut b = self.0.lock().unwrap();
        b.events.push(format!("connect {address}"));
        b.connected = true;
        b.link_lines = 0;
        Ok(Box::new(FakeLink(Arc::clone(&self.0))))
    }
}

impl Peripheral for FakeLink {
    fn services(&mut self) -> Result<Vec<Service>, BleError> {
        Ok(self.0.lock().unwrap().services.clone())
    }

    fn read(&mut self, uuid: &str) -> Result<Vec<u8>, BleError> {
        let mut b = self.0.lock().unwrap();
        b.events.push(format!("read {uuid}"));
        Ok(b.revision.clone())
    }

    fn write(&mut self, characteristic: &Characteristic, data: &[u8], with_response: bool) -> Result<(), BleError> {
        let mut b = self.0.lock().unwrap();
        if with_response {
            assert_eq!(characteristic.uuid, FIRMWARE_FILE_CHARACTERISTIC);
            if b.failing_writes > 0 {
                b.failing_writes -= 1;
                b.events.push("chunk failed".into());
                return Err(BleError("write failed".into()));
            }
            b.chunks.push(data.len());
            b.pending_notification = b.notify_on_write;
        } else {
            assert_eq!(characteristic.uuid, SENDER_CHARACTERISTIC);
            b.lines.push(String::from_utf8(data.to_vec()).unwrap());
            b.link_lines += 1;
            if b.lines_before_drop == Some(b.link_lines) {
                b.connected = false;
            }
        }
        Ok(())
    }

    fn start_notify(&mut self, characteristic: &Characteristic) -> Result<(), BleError> {
        self.0.lock().unwrap().events.push(format!("notify {}", characteristic.uuid));
        Ok(())
    }

    fn take_notification(&mut self) -> bool {
        std::mem::take(&mut self.0.lock().unwrap().pending_notification)
    }

    fn is_connected(&mut self) -> bool {
        self.0.lock().unwrap().connected
    }

    fn disconnect(&mut self) -> Result<(), BleError> {
        let mut b = self.0.lock().unwrap();
        b.events.push("disconnect".into());
        b.connected = false;
        Ok(())
    }
}

/// What the service exposes to the driver, changed by `on_sleep` between telemetry lines.
#[derive(Clone)]
struct HostState {
    rate: u32,
    model: String,
    switch: bool,
    game: String,
    telemetry: Telemetry,
}

/// What a wait does to the host state; `false` stops the service.
type SleepHook = Box<dyn FnMut(&mut HostState, usize) -> bool + Send>;

struct FakeHost {
    state: Mutex<HostState>,
    firmware: Option<Vec<u8>>,
    statuses: Mutex<Vec<HudStatus>>,
    sleeps: Mutex<Vec<Duration>>,
    /// Called at every wait with the state and the wait number.
    on_sleep: Mutex<SleepHook>,
}

impl FakeHost {
    fn new() -> FakeHost {
        FakeHost {
            state: Mutex::new(HostState {
                rate: 5,
                model: "H".into(),
                switch: true,
                game: "none".into(),
                telemetry: Telemetry::off(),
            }),
            firmware: None,
            statuses: Mutex::new(Vec::new()),
            sleeps: Mutex::new(Vec::new()),
            on_sleep: Mutex::new(Box::new(|_, _| true)),
        }
    }

    fn on_sleep(self, f: impl FnMut(&mut HostState, usize) -> bool + Send + 'static) -> FakeHost {
        *self.on_sleep.lock().unwrap() = Box::new(f);
        self
    }

    fn statuses(&self) -> Vec<String> {
        self.statuses.lock().unwrap().iter().map(HudStatus::text).collect()
    }
}

impl HudHost for FakeHost {
    fn refresh_rate(&self) -> u32 {
        self.state.lock().unwrap().rate
    }
    fn model(&self) -> String {
        self.state.lock().unwrap().model.clone()
    }
    fn hud_switch(&self) -> bool {
        self.state.lock().unwrap().switch
    }
    fn game_running(&self) -> String {
        self.state.lock().unwrap().game.clone()
    }
    fn telemetry(&self) -> Telemetry {
        self.state.lock().unwrap().telemetry.clone()
    }
    fn set_status(&self, status: HudStatus) {
        self.statuses.lock().unwrap().push(status);
    }
    fn translate(&self, text: &str) -> String {
        text.to_owned()
    }
    fn firmware_image(&self) -> std::io::Result<Vec<u8>> {
        self.firmware.clone().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn sleep(&self, duration: Duration) -> bool {
        let n = {
            let mut sleeps = self.sleeps.lock().unwrap();
            sleeps.push(duration);
            sleeps.len()
        };
        let mut state = self.state.lock().unwrap();
        (self.on_sleep.lock().unwrap())(&mut state, n)
    }
}

fn hud_service(with_file: bool) -> Service {
    let mut characteristics = vec![
        Characteristic { uuid: RECEIVER_CHARACTERISTIC.into(), handle: "c0".into() },
        Characteristic { uuid: SENDER_CHARACTERISTIC.into(), handle: "c1".into() },
    ];
    if with_file {
        characteristics.push(Characteristic { uuid: FIRMWARE_FILE_CHARACTERISTIC.into(), handle: "c2".into() });
    }
    Service { uuid: HUD_SERVICE.into(), characteristics }
}

fn hud_bench(names: &[&str], revision: &str) -> SharedBench {
    Arc::new(Mutex::new(Bench {
        devices: names
            .iter()
            .enumerate()
            .map(|(i, n)| Advertiser { address: format!("AA:{i:02}"), name: Some((*n).into()) })
            .collect(),
        services: vec![
            Service { uuid: "00001800-0000-1000-8000-00805f9b34fb".into(), characteristics: vec![] },
            hud_service(true),
        ],
        revision: revision.as_bytes().to_vec(),
        notify_on_write: true,
        lines_before_drop: Some(3),
        ..Bench::default()
    }))
}

/// Up-to-date HUD: services listed, revision read (last character dropped), 'Connected', one line per
/// `1 / refresh_rate` s written without response while connected, then 'Not Connected'.
#[test]
fn up_to_date_hud_streams_telemetry() {
    let bench = hud_bench(&["obd2hud-1234"], "1.0.0\0");
    let host = FakeHost::new().on_sleep(|s, n| {
        s.telemetry.rpm = 1000.0 * n as f64;
        true
    });
    scan(&mut FakeCentral(Arc::clone(&bench)), &host).unwrap();
    let b = bench.lock().unwrap();
    assert_eq!(b.lines, ["0~0~0~1000~0~0~0~0~0", "0~0~0~2000~0~0~0~0~0", "0~0~0~3000~0~0~0~0~0"]);
    assert_eq!(
        b.events,
        ["discover", "connect AA:00", &format!("read {FIRMWARE_REVISION_CHARACTERISTIC}"), "disconnect"]
    );
    assert!(b.chunks.is_empty());
    assert_eq!(host.statuses(), ["Connected", "Not Connected"]);
    assert_eq!(*host.sleeps.lock().unwrap(), vec![Duration::from_millis(200); 3]);
}

/// A different revision flashes `firmware.bin` in 512-byte chunks written with response, one notification
/// per chunk, the status showing the percentage before each chunk; then the HUD is disconnected and the scan
/// returns without trying further devices.
#[test]
fn outdated_firmware_is_flashed_then_the_scan_ends() {
    let bench = hud_bench(&["OBD2HUD-A", "OBD2HUD-B"], "0.9.0\0");
    let mut host = FakeHost::new();
    host.firmware = Some(vec![7; 1300]);
    scan(&mut FakeCentral(Arc::clone(&bench)), &host).unwrap();
    let b = bench.lock().unwrap();
    assert_eq!(b.chunks, [512, 512, 276]);
    assert!(b.lines.is_empty());
    assert_eq!(
        b.events,
        [
            "discover".to_owned(),
            "connect AA:00".into(),
            format!("read {FIRMWARE_REVISION_CHARACTERISTIC}"),
            format!("notify {FIRMWARE_FILE_CHARACTERISTIC}"),
            "disconnect".into(),
            "disconnect".into(),
        ]
    );
    assert_eq!(
        host.statuses(),
        [
            "Installing new firmware - progress: 0%",
            "Installing new firmware - progress: 39%",
            "Installing new firmware - progress: 78%",
            "Not Connected"
        ]
    );
    assert!(host.sleeps.lock().unwrap().is_empty(), "notifications arrive at once: no wait");
}
