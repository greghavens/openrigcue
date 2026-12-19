//! Finding, powering and homing Dyadic SCN6 servo controllers over TMBS.
//!
//! The two Dyadic drivers and the traction-loss part of the three PRS200 Dyadic drivers
//! run the same scan over the actuator records: the steps and their order are the same,
//! the diagnostics are not. The standalone drivers log every step; the
//! PRS200 drivers print the power-on, setup and homing steps and log the rest. [`ScanModule`] selects the
//! driver whose text and routing a call uses.

use std::collections::BTreeMap;
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use tracing::{debug, error};

use super::tmbs::{convert_sn, Command, ParseError, Register, TmbsLink, WRITE_TIMEOUT};
use crate::discovery::{ListPortInfo, PortInfo};
use crate::motion::clock::Clock;
use crate::motion::{python, python_print, MotionError, MotionHost, PyFrame};
use crate::serial::{ClosedLink, OpenOptions};

/// Axis number of every controller.
pub const AXIS: u8 = 0;
/// Model codes at or above this (`0x3037FE80`) are accepted ("correct model").
pub const MODEL_CODE_MIN: i64 = 0x3037_FE80;
/// Baud rates tried on each port, in order.
pub const BAUD_RATES: [u32; 2] = [9600, 115_200];
/// Iterations of the power-on poll (no pause between polls).
const POWER_ON_POLLS: usize = 50;
/// Iterations of the homing poll.
const HOMING_POLLS: usize = 50;
/// Pause between homing polls.
const HOMING_PAUSE: Duration = Duration::from_secs(1);
/// The USB identity the scans require in a port's `hwid` text.
const FT232R: &str = "0403:6001";

/// The driver whose connect is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanModule {
    /// The Dyadic driver.
    Dyadic,
    /// The previous-generation Dyadic driver.
    DyadicPrevious,
    /// The PRS200 Dyadic driver.
    Prs200,
    /// The PRS200 Dyadic SV driver.
    Prs200Sv,
    /// The PRS200 Dyadic driver with traction loss and surge.
    Prs200TlSurge,
}

/// The frame lines of the steps of a driver's connect whose errors leave it.
struct ConnectLines {
    /// The "trying to connect" message built from the port, its description and its hardware id (PRS200 drivers).
    hwid_concat: u32,
    /// The test for `0403:6001` in the hardware id.
    hwid_contains: u32,
    /// The ALRM flags read.
    alarm: u32,
    /// Movement cancellation, alarm reset, alarm check, servo off: four consecutive lines from here.
    alarm_reset: u32,
    /// Servo on.
    servo_on: u32,
    /// The serial number read.
    serial: u32,
    /// The homing pattern read (standalone drivers).
    homing_pattern: u32,
    /// The homing movement of an actuator's interface.
    move_org: u32,
    /// The opening of the protocol on a port.
    instance: u32,
    /// The disconnect after a failed open, which fails while no interface was ever
    /// opened.
    unbound_disconnect: u32,
    /// The model code read.
    model_code: u32,
    /// The "Main power ON" flag read of the power-on poll (standalone drivers).
    power_poll: u32,
    /// The "Homing completion status" flag read of the homing poll (the drivers
    /// that log it).
    homing_poll: u32,
}

impl ScanModule {
    /// The two standalone Dyadic drivers: every step is a logger call, and the homing pattern is read.
    fn standalone(self) -> bool {
        matches!(self, ScanModule::Dyadic | ScanModule::DyadicPrevious)
    }

    /// The file name in the frames of the driver's errors.
    pub fn file(self) -> &'static str {
        match self {
            ScanModule::Dyadic => "backend/controllers/dyadic.py",
            ScanModule::DyadicPrevious => "backend/controllers/dyadic_previous.py",
            ScanModule::Prs200 => "backend/controllers/prs200_dyadic.py",
            ScanModule::Prs200Sv => "backend/controllers/prs200_dyadic_sv.py",
            ScanModule::Prs200TlSurge => "backend/controllers/prs200_dyadic_tl_surge.py",
        }
    }

    /// The frame of the driver's connect at `line`.
    pub fn connect_frame(self, line: u32) -> PyFrame {
        PyFrame::new(self.file(), "connect", line)
    }

    /// The frame lines of each driver's connect.
    fn lines(self) -> ConnectLines {
        match self {
            ScanModule::Dyadic => ConnectLines {
                hwid_concat: 0,
                hwid_contains: 83,
                alarm: 137,
                alarm_reset: 139,
                servo_on: 145,
                serial: 170,
                homing_pattern: 173,
                move_org: 195,
                instance: 90,
                unbound_disconnect: 95,
                model_code: 105,
                power_poll: 149,
                homing_poll: 202,
            },
            ScanModule::DyadicPrevious => ConnectLines {
                hwid_concat: 0,
                hwid_contains: 88,
                alarm: 142,
                alarm_reset: 144,
                servo_on: 150,
                serial: 175,
                homing_pattern: 178,
                move_org: 200,
                instance: 95,
                unbound_disconnect: 100,
                model_code: 110,
                power_poll: 154,
                homing_poll: 207,
            },
            ScanModule::Prs200 | ScanModule::Prs200Sv => ConnectLines {
                hwid_concat: 140,
                hwid_contains: 143,
                alarm: 195,
                alarm_reset: 197,
                servo_on: 203,
                serial: 229,
                homing_pattern: 0,
                move_org: 241,
                instance: 147,
                unbound_disconnect: 152,
                model_code: 162,
                // The PRS200 drivers print the power-on and homing poll failures.
                power_poll: 0,
                homing_poll: 0,
            },
            ScanModule::Prs200TlSurge => ConnectLines {
                hwid_concat: 144,
                hwid_contains: 147,
                alarm: 199,
                alarm_reset: 201,
                servo_on: 207,
                serial: 233,
                homing_pattern: 0,
                move_org: 246,
                instance: 151,
                unbound_disconnect: 156,
                model_code: 166,
                power_poll: 0,
                homing_poll: 253,
            },
        }
    }

    /// A power-on or setup step: printed by the PRS200 drivers, logged at debug level by the
    /// standalone ones.
    fn step(self, message: &str) {
        if self.standalone() {
            debug!("{message}");
        } else {
            python_print(&[message]);
        }
    }
}

/// One actuator record. A connect creates it empty; the scan assigns its fields one
/// at a time, so a scan that fails leaves the fields assigned so far.
pub struct ActuatorRecord {
    /// The interface: `None` until a scan stores a protocol link. A stored link stays here after its
    /// port was closed.
    pub interface: Option<TmbsLink>,
    /// The port, `''` until the scan completes this record.
    pub com_port: String,
    /// The serial number text.
    pub sn: String,
    /// The axis number as text, once an interface is stored.
    pub axis: String,
    /// Speed and acceleration, `-1` until the first velocity write.
    pub speed: i64,
    pub accel: i64,
    /// The homing pattern, which only the standalone Dyadic drivers read.
    pub homing_pattern: Option<i64>,
}

impl Default for ActuatorRecord {
    /// The empty record: no interface, empty texts, speed and acceleration `-1`.
    fn default() -> Self {
        ActuatorRecord {
            interface: None,
            com_port: String::new(),
            sn: String::new(),
            axis: String::new(),
            speed: -1,
            accel: -1,
            homing_pattern: None,
        }
    }
}

impl std::fmt::Debug for ActuatorRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActuatorRecord")
            .field("interface", &self.interface.as_ref().map(TmbsLink::port))
            .field("com_port", &self.com_port)
            .field("sn", &self.sn)
            .field("axis", &self.axis)
            .field("homing_pattern", &self.homing_pattern)
            .finish()
    }
}

impl ActuatorRecord {
    /// The record's interface for the operation `method`: a record no scan filled holds none, which is an error.
    pub fn link(&mut self, method: &str) -> Result<&mut TmbsLink, MotionError> {
        self.interface.as_mut().ok_or_else(|| none_attribute(method))
    }

    /// Disconnects the stored link: its port is closed, the record keeps the link.
    fn close(&mut self) {
        if let Some(link) = &mut self.interface {
            let name = link.port().to_string();
            *link = TmbsLink::new(Box::new(ClosedLink::new(&name)));
        }
    }

    /// The record as the scans print or log it. They do so right after resetting the records, so `'new_speed'`
    /// and `'new_accel'`, which only the frame path assigns, are still `None`.
    fn python_repr(&self) -> String {
        let interface = match &self.interface {
            // The interface prints as an object with its address in sixteen upper-case hexadecimal
            // digits. The object here is this record's link.
            Some(link) => {
                format!("<backend.controllers.pytbmscom.TMBSCOMProtocol object at 0x{:016X}>", link.object_address())
            }
            None => "None".to_string(),
        };
        let mut text = format!(
            "{{'interface': {interface}, 'com_port': {}, 'sn': {}, 'axis': {}, 'speed': {}, 'accel': {}, \
             'new_speed': None, 'new_accel': None",
            python::str_repr(&self.com_port),
            python::str_repr(&self.sn),
            python::str_repr(&self.axis),
            self.speed,
            self.accel,
        );
        if let Some(pattern) = self.homing_pattern {
            text.push_str(&format!(", 'homing_pattern': {pattern}"));
        }
        text.push('}');
        text
    }
}

/// The attribute error of an operation on a record without an interface.
fn none_attribute(method: &str) -> MotionError {
    MotionError::Native(format!("AttributeError: 'NoneType' object has no attribute '{method}'"))
}

/// The error of a reply that is not hexadecimal where nothing handles it: a value error, with
/// the protocol frames it passed. A value that does not fit an `i64`
/// keeps its own text.
pub(crate) fn uncaught(error: ParseError) -> MotionError {
    if error.is_value_error() {
        MotionError::Native(format!("ValueError: {error}")).in_frames(error.frames().iter().copied())
    } else {
        MotionError::Protocol(error.to_string())
    }
}

/// The actuator records as text: `{0: {…}, 1: {…}}`.
pub fn actuators_repr(records: &[ActuatorRecord]) -> String {
    let items: Vec<String> =
        records.iter().enumerate().map(|(key, record)| format!("{key}: {}", record.python_repr())).collect();
    format!("{{{}}}", items.join(", "))
}

/// The motion ports as text: integer keys, quoted port names.
pub fn ports_repr(ports: &BTreeMap<usize, String>) -> String {
    let items: Vec<String> = ports.iter().map(|(key, port)| format!("{key}: {}", python::str_repr(port))).collect();
    format!("{{{}}}", items.join(", "))
}

/// What the current interface of a connect refers to.
enum Interface {
    /// None opened yet: using it is an error.
    Unbound,
    /// An object no record holds; every path that leaves it here has already disconnected it.
    Detached,
    /// The object the record of this key holds.
    Record(usize),
}

/// The scan loop of the connects: assign an SCN6 to each record whose `com_port` is empty.
///
/// The records are visited in order (outer loop); each one tries
/// every listed port at both baud rates, skipping a port already in use and a port whose `hwid` lacks
/// `0403:6001`. The search does not stop at a match: each later identification replaces the record's
/// interface (the object it replaces is dropped, which closes its port), so a record ends with the last
/// matching port, and the port it gave up is free again for the following records.
///
/// A port that cannot be opened disconnects the current interface, which is still
/// the one of the previous attempt (an error, handled and logged, when there is none yet). If
/// that interface is the one a record holds, the record keeps it with its port closed.
///
/// Only the errors of the model-code read and test are handled. An error of a later step (the ALRM flags read,
/// the alarm commands, servo on, the serial number and homing pattern reads: a reply that is not hexadecimal)
/// ends the connect as the returned error; the record keeps the fields assigned before it.
pub fn scan_records(
    host: &mut dyn MotionHost,
    records: &mut [ActuatorRecord],
    module: ScanModule,
) -> Result<(), MotionError> {
    if module.standalone() {
        debug!("list serial ports");
    }
    // The listed ports, each with its name, description and hardware id.
    let ports: Vec<(PortInfo, ListPortInfo)> = host
        .serial_ports_checked()?
        .into_iter()
        .map(|port| {
            let details = host.port_details(&port);
            (port, details)
        })
        .collect();
    if module == ScanModule::Prs200TlSurge {
        // A copy of the actuator records is printed.
        python_print(&["temp_dict", &actuators_repr(records)]);
    }
    let mut used: BTreeMap<usize, String> = BTreeMap::new();
    let mut interface = Interface::Unbound;
    for key in 0..records.len() {
        if module.standalone() {
            debug!("Trying to find com_port of controller {key}");
        }
        if !records[key].com_port.is_empty() {
            continue;
        }
        if module.standalone() {
            debug!("Com port is empty, will look for serial ports");
        }
        for (port, details) in &ports {
            for baud in BAUD_RATES {
                let path = port.path.as_str();
                if module.standalone() {
                    let held: Vec<String> = used.values().map(|port| python::str_repr(port)).collect();
                    debug!(
                        "Trying to instance {path} baud_rate: {baud} {} {} dict_values([{}])",
                        details.description,
                        details.hwid_text(),
                        held.join(", ")
                    );
                } else {
                    // The "trying to connect" message with the port, its description and its hardware id.
                    let hwid = details.hwid.as_deref().ok_or_else(|| {
                        MotionError::Native("TypeError: can only concatenate str (not \"NoneType\") to str".into())
                            .in_frame(module.connect_frame(module.lines().hwid_concat))
                    })?;
                    debug!("trying to connect to {path} {} {hwid}", details.description);
                }
                if used.values().any(|held| held == path) {
                    continue;
                }
                if module.standalone() {
                    debug!("{path} is not being used by another controller");
                }
                let ftdi = details.hwid_contains(FT232R).map_err(|message| {
                    MotionError::Native(format!("TypeError: {message}"))
                        .in_frame(module.connect_frame(module.lines().hwid_contains))
                })?;
                if !ftdi {
                    continue;
                }
                if module.standalone() {
                    debug!("The address is valid");
                }
                debug!("Trying to instance {path} baud_rate: {baud}");
                let options = OpenOptions { baud_rate: baud, write_timeout: Some(WRITE_TIMEOUT) };
                let mut link = match host.open_serial(path, &options) {
                    Ok(link) => TmbsLink::new(link),
                    Err(e) => {
                        open_failed(module, e, &interface, records);
                        continue;
                    }
                };
                interface = Interface::Detached;
                if module.standalone() {
                    debug!("Time to check the protocol");
                }
                if !correct_model(&mut link, host.clock(), module) {
                    // The interface is disconnected: dropping the link closes the port.
                    continue;
                }
                power_on(&mut link, host.clock(), module)?;
                module.step("set iterface");
                // The object the record held until now is dropped here (its port closes).
                records[key].interface = Some(link);
                interface = Interface::Record(key);
                module.step("set port no");
                used.insert(key, path.to_string());
                module.step("set default axis");
                records[key].axis = AXIS.to_string();
                module.step("set sn");
                let lines = module.lines();
                let serial =
                    records[key].link("readSerialNumber")?.read_register(AXIS, Register::SerialNumber, host.clock());
                let serial = serial.map_err(|e| uncaught(e).in_frame(module.connect_frame(lines.serial)))?;
                records[key].sn = convert_sn(serial);
                if module.standalone() {
                    debug!("read homing pattern");
                    let pattern = records[key].link("readHomingPattern")?.read_register(
                        AXIS,
                        Register::HomingPattern,
                        host.clock(),
                    );
                    let pattern =
                        pattern.map_err(|e| uncaught(e).in_frame(module.connect_frame(lines.homing_pattern)))?;
                    records[key].homing_pattern = Some(pattern);
                    debug!("homing pattern: {pattern}");
                }
                module.step("set comport");
                records[key].com_port = path.to_string();
                if module.standalone() {
                    // The records and the "done with" line are logged at debug level.
                    debug!("{}", actuators_repr(records));
                    debug!("done with {path}");
                } else {
                    python_print(&[&actuators_repr(records)]);
                    python_print(&["done with", path]);
                }
            }
        }
    }
    Ok(())
}

/// Handles a port that did not open: log it, then disconnect the current interface, whose own
/// error is handled too.
fn open_failed(
    module: ScanModule,
    failure: crate::serial::LinkError,
    interface: &Interface,
    records: &mut [ActuatorRecord],
) {
    use crate::motion::driver_support::{exception_record, unbound_interface};
    let detail = python::link_error_str(&failure);
    let lines = module.lines();
    let opened = crate::motion::tmbs::open_exception(failure, module.connect_frame(lines.instance));
    match module {
        // The error is logged with its text as an argument. The
        // message has no placeholder for its argument, so no record is written; the failed
        // formatting is reported on standard error, chained to the open failure being handled.
        ScanModule::Dyadic => crate::motion::driver_support::connect_logging_argument_error(
            "Error while instancing the serial port, will disconnect",
            &[detail],
            &opened,
        ),
        // The error is logged with its text appended to the message: the
        // record carries the open failure's traceback.
        ScanModule::DyadicPrevious => error!(
            "{}",
            exception_record(
                &format!("Error while instancing the serial port, will disconnect {detail}"),
                &opened,
                None
            )
        ),
        // The error is logged as an invalid serial port, with its text.
        ScanModule::Prs200 | ScanModule::Prs200Sv | ScanModule::Prs200TlSurge => {
            error!("{}", exception_record(&format!("invalid serial port {detail}"), &opened, None));
        }
    }
    // The disconnect runs while the open failure is being handled, so its error
    // is chained to that failure.
    let unbound = || unbound_interface(module.connect_frame(lines.unbound_disconnect));
    match interface {
        Interface::Record(key) => records[*key].close(),
        Interface::Detached => {}
        Interface::Unbound if module == ScanModule::DyadicPrevious => {
            // The disconnect error is logged with its text, that of an interface never opened.
            error!(
                "{}",
                exception_record(
                    "error while disconnecting local variable 'interface' referenced before assignment",
                    &unbound(),
                    Some(&opened)
                )
            );
        }
        // The disconnect error is logged without its text.
        Interface::Unbound => error!("{}", exception_record("error while disconnecting", &unbound(), Some(&opened))),
    }
}

/// The model code check: the read, its log line, the zero test and the threshold test; errors are handled here.
/// `false` when the port is not an SCN6; the caller then disconnects the interface and moves on.
fn correct_model(link: &mut TmbsLink, clock: &mut dyn Clock, module: ScanModule) -> bool {
    let model_code = match link.read_register(AXIS, Register::ModelCode, clock) {
        Ok(model_code) => model_code,
        Err(e) => {
            // The error is logged ("error while reading model code not dyadic") with the
            // traceback of the read.
            let raised = uncaught(e).in_frame(module.connect_frame(module.lines().model_code));
            error!(
                "{}",
                crate::motion::driver_support::exception_record(
                    "error while reading model code not dyadic",
                    &raised,
                    None
                )
            );
            return false;
        }
    };
    if module.standalone() {
        debug!("model_code: {model_code}");
    } else {
        debug!("model_code {model_code}");
    }
    if model_code == 0 {
        debug!("error while reading model code not dyadic");
        return false;
    }
    if model_code < MODEL_CODE_MIN {
        return false;
    }
    debug!("correct model");
    true
}

/// Alarm reset, servo on and the power-on poll (the steps between the model code check and the record
/// assignments). A reply that is not hexadecimal is an error here.
fn power_on(link: &mut TmbsLink, clock: &mut dyn Clock, module: ScanModule) -> Result<(), MotionError> {
    let lines = module.lines();
    let raised_at = |line: u32| move |e: ParseError| uncaught(e).in_frame(module.connect_frame(line));
    if link.read_register(AXIS, Register::Alarm, clock).map_err(raised_at(lines.alarm))? != 0 {
        debug!("there is an alarm, trying to reset");
        let commands =
            [Command::CancelMovement, Command::StatusCheck, Command::InternalStatusReset, Command::Servo(false)];
        for (line, command) in (lines.alarm_reset..).zip(commands) {
            link.action(AXIS, &command, clock).map_err(raised_at(line))?;
        }
    }
    debug!("{}", if module.standalone() { "sending set_son" } else { "set_son" });
    link.action(AXIS, &Command::Servo(true), clock).map_err(raised_at(lines.servo_on))?;
    // Fifty polls of the "Main power ON" flag without a pause; a poll's error is handled.
    for _ in 0..POWER_ON_POLLS {
        let poll = module.connect_frame(lines.power_poll);
        match status_flag(Some(&mut *link), clock, |flags| flags.main_power_on, poll) {
            Ok(true) => {
                module.step("done");
                break;
            }
            Ok(false) => module.step("turning on"),
            // The error is logged ("error while powering on") with its text.
            Err(raised) if module.standalone() => error!(
                "{}",
                crate::motion::driver_support::exception_record(
                    &format!("error while powering on {}", raised.python_str()),
                    &raised,
                    None
                )
            ),
            Err(raised) => python_print(&["error while powering on", &raised.python_str()]),
        }
    }
    module.step("seton is done");
    Ok(())
}

/// The STAT flag `<flag>` read at `frame`, or the error of that read:
/// a missing interface (an attribute error), an unanswered read (a type error)
/// or a reply that is not hexadecimal (a value error with the protocol's frames).
fn status_flag(
    link: Option<&mut TmbsLink>,
    clock: &mut dyn Clock,
    flag: impl FnOnce(super::tmbs::StatFlags) -> bool,
    frame: PyFrame,
) -> Result<bool, MotionError> {
    let raised = |text: &str| MotionError::Native(text.into()).in_frame(frame);
    let link = link.ok_or_else(|| raised("AttributeError: 'NoneType' object has no attribute 'readSTATflags'"))?;
    match link.read_status(AXIS, clock) {
        Ok(Some(flags)) => Ok(flag(flags)),
        Ok(None) => Err(raised("TypeError: 'int' object is not subscriptable")),
        Err(e) => Err(uncaught(e).in_frame(frame)),
    }
}

/// The homing movement of an actuator. The error of its reply is not handled: a reply that
/// is not hexadecimal ends the connect, as does a record without an interface.
pub fn move_org(
    record: &mut ActuatorRecord,
    mode: &str,
    clock: &mut dyn Clock,
    module: ScanModule,
) -> Result<(), MotionError> {
    let frame = module.connect_frame(module.lines().move_org);
    record
        .link("move_org")
        .map_err(|e| e.in_frame(frame))?
        .action(AXIS, &Command::Homing(mode.to_string()), clock)
        .map(|_| ())
        .map_err(|e| uncaught(e).in_frame(frame))
}

/// The homing poll of one actuator: the "Homing completion status" flag up to 50 times, 1 s
/// apart; running out of polls is not an error.
///
/// - PRS200 and PRS200 SV: `homing` is printed while it runs, `done` when complete, which stops the poll;
///   an error prints `error while homing` with its text and stops.
/// - PRS200 with traction loss and surge: the same steps as log lines (`homing <key>`,
///   `homing completed<key>`, and `error while homing <text>` as an error record).
/// - The standalone Dyadic drivers: the same log lines, but an error waits 1 s and polls again.
///
/// The line before the poll (`homing`, printed or logged with the key) belongs to it as well.
pub fn wait_for_homing(record: &mut ActuatorRecord, key: usize, clock: &mut dyn Clock, module: ScanModule) {
    let prints = matches!(module, ScanModule::Prs200 | ScanModule::Prs200Sv);
    let running = || {
        if prints {
            python_print(&["homing"]);
        } else {
            debug!("homing {key}");
        }
    };
    running();
    for _ in 0..HOMING_POLLS {
        let poll = module.connect_frame(module.lines().homing_poll);
        match status_flag(record.interface.as_mut(), clock, |flags| flags.homing_complete, poll) {
            Ok(true) => {
                if prints {
                    python_print(&["done"]);
                } else {
                    debug!("homing completed{key}");
                }
                return;
            }
            Ok(false) => {
                running();
                clock.sleep(HOMING_PAUSE);
            }
            Err(raised) => {
                let detail = raised.python_str();
                if prints {
                    python_print(&["error while homing", &detail]);
                } else {
                    // The error is logged ("error while homing") with its text.
                    error!(
                        "{}",
                        crate::motion::driver_support::exception_record(
                            &format!("error while homing {detail}"),
                            &raised,
                            None
                        )
                    );
                }
                if module.standalone() {
                    clock.sleep(HOMING_PAUSE);
                } else {
                    return;
                }
            }
        }
    }
}

/// `n` as text of at least two digits, the homing mode the Dyadic driver sends.
pub fn zfill2(n: i64) -> String {
    // Only a single non-negative digit is shorter than two characters.
    format!("{n:02}")
}

/// The key of the axis-assignment entry for this axis and serial number: the axis assignment maps
/// an assignment-option index (as text) to `"<axis>,<serial>"`.
///
/// An entry without a comma (the dialog's `'None'` for an option without an
/// actuator) ends the lookup with `-1` when it is reached before a match. The entries are visited in key order, the
/// order in which the dialog writes its options.
pub fn assigned_key<'a>(
    assignment: &'a std::collections::BTreeMap<String, String>,
    axis: &str,
    serial: &str,
) -> Option<&'a str> {
    for (key, value) in assignment {
        let mut parts = value.split(',');
        let (a, s) = (parts.next()?, parts.next()?);
        if a == axis && s == serial {
            return Some(key.as_str());
        }
    }
    None
}

/// The integer key of the assignment entry for this axis, `-1` without one.
pub fn assigned_id(
    assignment: &std::collections::BTreeMap<String, String>,
    axis: &str,
    serial: &str,
) -> Result<LegacyValue, MotionError> {
    match assigned_key(assignment, axis, serial) {
        // The key as an integer, at any width.
        Some(key) => crate::motion::native::to_int(&LegacyValue::Str(key.to_owned())),
        None => Ok(LegacyValue::Int(-1)),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A scripted SCN6 controller behind a FakeHost port.

    use super::super::tmbs::testing::{reply, request};
    use super::super::tmbs::{Command, Register};
    use crate::motion::testing::Device;

    /// Replies of a powered, homed SCN6 with serial number `sn` and homing pattern `pattern`.
    pub fn scn6_device(sn: u32, pattern: u32) -> Device {
        let read = |r: Register| request(&Command::Read(r));
        let replies: Vec<(Vec<u8>, Vec<u8>)> = vec![
            (read(Register::ModelCode), reply('0', "R4808976450")),
            (read(Register::Alarm), reply('0', "OK00000000")),
            (read(Register::Status), reply('0', "R40000000B")),
            (read(Register::SerialNumber), reply('0', &format!("R4{sn:08X}"))),
            (read(Register::HomingPattern), reply('0', &format!("R4{pattern:08X}"))),
            (request(&Command::Servo(true)), reply('0', "Q10B000000")),
            (request(&Command::Homing(format!("{pattern:02}"))), reply('0', "O10B000000")),
            (request(&Command::Homing("07".into())), reply('0', "O10B000000")),
        ];
        Device { replies, ..Device::default() }
    }

    /// Adds a velocity reply for `speed`/`accel` to a device.
    pub fn with_velocity(mut device: Device, speed: i64, accel: i64) -> Device {
        device.replies.push((request(&Command::Velocity { speed, accel }), reply('0', "V10B000000")));
        device
    }
}

#[cfg(test)]
mod tests {
    use super::testing::scn6_device;
    use super::*;
    use crate::motion::driver_support::testing::ftdi_port;
    use crate::motion::testing::{Device, FakeHost};

    fn host(devices: &[(&str, Device)]) -> FakeHost {
        let mut host = FakeHost::default();
        for (path, device) in devices {
            host.ports.push(ftdi_port(path));
            host = host.device(path, device.clone());
        }
        host
    }

    fn records(count: usize) -> Vec<ActuatorRecord> {
        (0..count).map(|_| ActuatorRecord::default()).collect()
    }

    fn scan(host: &mut FakeHost, slots: usize, module: ScanModule) -> Vec<ActuatorRecord> {
        let mut records = records(slots);
        scan_records(host, &mut records, module).unwrap();
        records
    }

    #[test]
    fn scan_reads_model_code_powers_on_and_fills_the_record() {
        // Dyadic: a model code >= 0x3037FE80 (808976000) → servo on, poll 'Main power ON', then the
        // record fields in order, the homing pattern included.
        let mut h = host(&[("/dev/ttyUSB3", scn6_device(0x00ABCDEF, 7))]);
        let found = scan(&mut h, 1, ScanModule::Dyadic);
        assert_eq!(found[0].sn, "00ABCDEF");
        assert_eq!(found[0].axis, "0");
        assert_eq!(found[0].com_port, "/dev/ttyUSB3");
        assert_eq!(found[0].homing_pattern, Some(7));
        assert_eq!(h.log("/dev/ttyUSB3").opens[0].baud_rate, 9600);
        // The PRS200 drivers do not read the homing pattern.
        let mut h = host(&[("/dev/ttyUSB3", scn6_device(0x00ABCDEF, 7))]);
        let found = scan(&mut h, 1, ScanModule::Prs200);
        assert_eq!(found[0].homing_pattern, None);
        let pattern = super::super::tmbs::testing::request(&Command::Read(Register::HomingPattern));
        assert!(!h.log("/dev/ttyUSB3").written().contains(&pattern));
    }

    #[test]
    fn scan_rejects_silent_ports_and_low_model_codes() {
        // The model code is 0 without a reply ('not dyadic'); a code below the threshold is dropped.
        let mut h = host(&[("/dev/ttyUSB3", Device::default())]);
        assert!(scan(&mut h, 1, ScanModule::Dyadic)[0].interface.is_none());
        let mut low = scn6_device(1, 7);
        low.replies[0].1 = super::super::tmbs::testing::reply('0', "R4000000010");
        let mut h = host(&[("/dev/ttyUSB3", low)]);
        let found = scan(&mut h, 1, ScanModule::Dyadic);
        assert!(found[0].interface.is_none());
        assert_eq!(found[0].com_port, "");
    }
}
