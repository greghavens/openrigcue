//! SimTech's typed interface to the shared TMBS serial protocol.
//!
//! Framing, stream reads, register parsing and actions belong to `motion::tmbs`;
//! this adapter adds SimTech's method names, error types and two-flag view.

use crate::motion::clock::Clock;
use crate::motion::python_print;
use crate::motion::tmbs::{self, Command, Register, TmbsLink};
use crate::serial::Link;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatFlags {
    pub main_power_on: bool,
    pub homing_complete: bool,
}

impl StatFlags {
    pub fn from_bits(bits: i64) -> Self {
        tmbs::StatFlags::from_bits(bits).into()
    }
}

impl From<tmbs::StatFlags> for StatFlags {
    fn from(flags: tmbs::StatFlags) -> Self {
        Self { main_power_on: flags.main_power_on, homing_complete: flags.homing_complete }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TmbsError {
    #[error(transparent)]
    Parse(#[from] tmbs::ParseError),
    #[error("{0} - response is not hexadecimal")]
    BadHex(&'static str),
    #[error("position {0} does not fit a signed 32-bit integer")]
    PositionRange(i64),
    /// An error of the call (the formatting of a dynamic value).
    #[error("{0}")]
    Raised(String),
}

/// The TMBS protocol on one serial port.
pub struct TmbsInterface {
    link: TmbsLink,
}

impl TmbsInterface {
    pub fn new(link: Box<dyn Link>) -> Self {
        Self { link: TmbsLink::new(link) }
    }

    pub fn port(&self) -> &str {
        self.link.port()
    }

    fn read_register(&mut self, register: Register, clock: &mut dyn Clock) -> Result<i64, TmbsError> {
        self.link.read_register(0, register, clock).map_err(Into::into)
    }

    pub fn read_model_code(&mut self, clock: &mut dyn Clock) -> Result<i64, TmbsError> {
        self.read_register(Register::ModelCode, clock)
    }

    pub fn read_serial_number(&mut self, clock: &mut dyn Clock) -> Result<i64, TmbsError> {
        self.read_register(Register::SerialNumber, clock)
    }

    pub fn read_homing_pattern(&mut self, clock: &mut dyn Clock) -> Result<i64, TmbsError> {
        self.read_register(Register::HomingPattern, clock)
    }

    pub fn read_alarm_flags(&mut self, clock: &mut dyn Clock) -> Result<i64, TmbsError> {
        self.read_register(Register::Alarm, clock)
    }

    pub fn read_stat_flags(&mut self, clock: &mut dyn Clock) -> Result<Option<StatFlags>, TmbsError> {
        self.link.read_status(0, clock).map(|flags| flags.map(Into::into)).map_err(Into::into)
    }

    fn action(&mut self, command: Command, axis: u32, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.link.action_axis(axis, &command, clock).map_err(Into::into)
    }

    pub fn set_servo_on(&mut self, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::Servo(true), 0, clock)
    }

    pub fn set_servo_off(&mut self, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::Servo(false), 0, clock)
    }

    pub fn check_alarm(&mut self, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::InternalStatusReset, 0, clock)
    }

    pub fn reset_alarm(&mut self, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::StatusCheck, 0, clock)
    }

    pub fn cancel_movement(&mut self, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::CancelMovement, 0, clock)
    }

    pub fn move_org(&mut self, axis: u32, mode: &str, clock: &mut dyn Clock) -> Result<bool, TmbsError> {
        self.action(Command::Homing(mode.into()), axis, clock)
    }

    pub fn write_velocity(
        &mut self,
        axis: u32,
        velocity: i64,
        acceleration: i64,
        clock: &mut dyn Clock,
    ) -> Result<bool, TmbsError> {
        self.action(Command::Velocity { speed: velocity, accel: acceleration }, axis, clock)
    }

    /// Writes the velocity and acceleration of `axis`, each as four or more lower-case hexadecimal digits, from integers of any width.
    pub fn write_velocity_native(
        &mut self,
        axis: u32,
        velocity: &openrigcue_model::native_value::LegacyValue,
        acceleration: &openrigcue_model::native_value::LegacyValue,
        clock: &mut dyn Clock,
    ) -> Result<bool, TmbsError> {
        let hex = |value| crate::motion::native::percent_hex(value, 4).map_err(|e| TmbsError::Raised(e.to_string()));
        let command = Command::VelocityHex { speed: hex(velocity)?, accel: hex(acceleration)? };
        self.action(command, axis, clock)
    }

    pub fn move_absolute(&mut self, axis: u32, position: i64) -> Result<bool, TmbsError> {
        let position = i32::try_from(position).map_err(|_| TmbsError::PositionRange(position))?;
        let sent = self.link.send_text(axis, &Command::MoveAbsolute(position).text());
        if !sent {
            python_print(&["move_abs - failed"]);
        }
        Ok(sent)
    }
}

// Helpers for the driver fixtures, using the same
// command builders rather than a second protocol implementation.
#[cfg(test)]
pub use fixture_names::*;

#[cfg(test)]
mod fixture_names {
    use super::*;
    pub use tmbs::read_register_command;
    pub const MODEL_CODE_REGISTER: &str = Register::ModelCode.address();
    pub const SERIAL_NUMBER_REGISTER: &str = Register::SerialNumber.address();
    pub const HOMING_PATTERN_REGISTER: &str = Register::HomingPattern.address();
    pub const STAT_REGISTER: &str = Register::Status.address();
    pub const ALRM_REGISTER: &str = Register::Alarm.address();
    pub const SERVO_ON: &str = "q1000000000";

    pub fn bcc(text: &[u8]) -> String {
        std::str::from_utf8(&tmbs::bcc(text)).unwrap().to_owned()
    }
    pub fn pack(message: &str, axis: u32) -> Vec<u8> {
        tmbs::pack_axis(axis, message)
    }
    pub fn velocity_command(velocity: i64, acceleration: i64) -> String {
        Command::Velocity { speed: velocity, accel: acceleration }.text()
    }
    pub fn absolute_move_command(position: i64) -> Option<String> {
        i32::try_from(position).ok().map(|position| Command::MoveAbsolute(position).text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Framing and check code of an absolute move of axis 0 to -5000: byte sum 0x300 → BCC "00".
    #[test]
    fn pack_absolute_move() {
        let cmd = absolute_move_command(-5000).unwrap();
        assert_eq!(cmd, "aFFFFEC7800");
        assert_eq!(pack(&cmd, 0), b"\x020aFFFFEC780000\x03");
        assert!(absolute_move_command(1 << 31).is_none());
    }
}
