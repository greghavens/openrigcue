//! The stored-value lookups of the joystick mapping pass.
//! In particular, an unassigned joystick is None, and errors in unused fields must not end the thread.

use std::collections::BTreeMap;

use openrigcue_config::import::value::{Key, LegacyValue as Value};

use super::{AxisMode, ControllerState, Deflections, InputKind, JoystickAssignment, JoystickControl};
use crate::udp_flight::python::{parse_int_text_checked, IntTextError, PyInt};

fn field<'a>(entry: &'a Value, key: &str) -> Result<&'a Value, String> {
    let object = entry.as_dict().ok_or_else(|| format!("TypeError: joystick entry cannot be indexed by {key:?}"))?;
    object.get(key).ok_or_else(|| format!("KeyError: {key:?}"))
}

fn index(value: &Value) -> Result<Option<u32>, String> {
    match value {
        Value::Bool(value) => Ok(Some(u32::from(*value))),
        Value::Int(value) => Ok(u32::try_from(*value).ok()),
        Value::Float(value) => {
            if value.is_nan() {
                return Err("ValueError: cannot convert float NaN to integer".into());
            }
            if value.is_infinite() {
                return Err("OverflowError: cannot convert float infinity to integer".into());
            }
            let value = value.trunc();
            Ok((value >= 0.0 && value <= f64::from(u32::MAX)).then_some(value as u32))
        }
        Value::Str(value) => match parse_int_text_checked(value) {
            Ok(PyInt::Small(value)) => Ok(u32::try_from(value).ok()),
            Ok(PyInt::Large) => Ok(None),
            Err(IntTextError::Invalid) => Err(format!("ValueError: invalid literal for int(): {value:?}")),
            Err(error @ IntTextError::DigitLimit(_)) => Err(format!("ValueError: {error}")),
        },
        Value::Bytes(value) => {
            if !value.is_ascii() {
                return Err(format!("ValueError: invalid literal for int(): {value:?}"));
            }
            index(&Value::Str(String::from_utf8(value.clone()).expect("ASCII bytes")))
        }
        _ => Err("TypeError: int() argument must be a string, a bytes-like object or a real number".into()),
    }
}

pub(super) fn apply(
    name: &str,
    profile: Option<&Value>,
    pass: &BTreeMap<String, ControllerState>,
    deflections: &mut Deflections,
) -> Result<(), String> {
    let profile = profile.ok_or_else(|| format!("KeyError: {name:?}"))?;
    let entries =
        profile.as_dict().ok_or_else(|| "AttributeError: joystick profile has no attribute 'items'".to_owned())?;
    for (key, entry) in entries.iter() {
        let control = match key {
            Key::Str(key) => JoystickControl::from_profile_key(key),
            Key::Int(_) | Key::Bool(_) | Key::Float(_) | Key::None | Key::Extra(_) => None,
        };
        for (device, state) in pass {
            if field(entry, "joystick")?.as_str() != Some(device) {
                continue;
            }
            // Button events come before the axes. The trigger is converted inside each of these
            // loops, so a connected controller with no entries has not yet used trigger at all.
            for (&button, &pressed) in &state.button_events {
                if index(field(entry, "trigger")?)? == Some(button) {
                    let kind = field(entry, "type")?;
                    if kind.as_str() == Some("button") {
                        if let Some(control) = control {
                            deflections.apply_button(control, pressed);
                        }
                    }
                }
            }
            for (&axis, &value) in &state.axes {
                if index(field(entry, "trigger")?)? != Some(axis) {
                    continue;
                }
                let mode = field(entry, "mode")?;
                let (mode, kind, invert) = if mode.as_str() == Some("Single Axis") {
                    (AxisMode::Single, InputKind::Other, field(entry, "invert_axis").is_ok_and(Value::is_truthy))
                } else if mode.as_str() == Some("Dual Axis") {
                    let kind = field(entry, "type")?.as_str().map_or(InputKind::Other, InputKind::from_stored);
                    (AxisMode::Dual, kind, false)
                } else {
                    continue;
                };
                if let Some(control) = control {
                    deflections.apply_axis(
                        &JoystickAssignment { control, device: device.clone(), kind, index: axis, mode, invert },
                        value,
                    );
                }
            }
        }
    }
    Ok(())
}
