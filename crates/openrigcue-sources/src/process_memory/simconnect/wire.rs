//! SimConnect TCP framing and the messages the listeners use.
//!
//! Client → simulator: a header of four `u32` (size, protocol, `code | 0xF0000000`, counter) and the body. Simulator →
//! client: a header of three `u32` (size, protocol, code) and a body decoded member by member. All little-endian; strings are
//! fixed-size, NUL-padded, Latin-1.

use openrigcue_model::native_value::py_float_repr;
use openrigcue_model::python_repr::repr_str;

use crate::printed::bytes_repr;

/// `SIMCONNECT_DATATYPE` values used by the listeners' data definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    Float32 = 3,
    String32 = 6,
    String256 = 9,
}

impl DataType {
    /// Bytes one value of this type occupies in a data block.
    pub fn size(self) -> usize {
        match self {
            DataType::Float32 => 4,
            DataType::String32 => 32,
            DataType::String256 => 256,
        }
    }
}

/// `SIMCONNECT_PERIOD_SIM_FRAME` and `SIMCONNECT_DATA_REQUEST_FLAG_CHANGED`.
pub const PERIOD_SIM_FRAME: u32 = 3;
pub const FLAG_CHANGED: u32 = 1;
/// `SIMCONNECT_OBJECT_ID_USER`.
pub const OBJECT_ID_USER: u32 = 0;
/// `datumID` of an untagged definition entry.
pub const UNUSED_DATUM_ID: u32 = 0xFFFF_FFFF;

/// The client messages the listeners send.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientMessage {
    Open {
        app_name: &'static str,
        sim_id: &'static str,
        version: [u32; 2],
        build: [u32; 2],
    },
    MapClientEventToSimEvent {
        event_id: u32,
        event_name: &'static str,
    },
    AddClientEventToNotificationGroup {
        group_id: u32,
        event_id: u32,
        maskable: u32,
    },
    SetNotificationGroupPriority {
        group_id: u32,
        priority: u32,
    },
    AddToDataDefinition {
        definition_id: u32,
        datum_name: &'static str,
        units_name: &'static str,
        data_type: DataType,
        epsilon: f32,
        datum_id: u32,
    },
    RequestDataOnSimObject {
        request_id: u32,
        definition_id: u32,
        object_id: u32,
        period: u32,
        flags: u32,
        origin: u32,
        interval: u32,
        limit: u32,
    },
    SubscribeToSystemEvent {
        client_event_id: u32,
        event_name: &'static str,
    },
    RequestSystemState {
        request_id: u32,
        state_name: &'static str,
    },
}

impl ClientMessage {
    /// The message code.
    fn code(&self) -> u32 {
        match self {
            ClientMessage::Open { .. } => 1,
            ClientMessage::MapClientEventToSimEvent { .. } => 4,
            ClientMessage::AddClientEventToNotificationGroup { .. } => 7,
            ClientMessage::SetNotificationGroupPriority { .. } => 9,
            ClientMessage::AddToDataDefinition { .. } => 12,
            ClientMessage::RequestDataOnSimObject { .. } => 14,
            ClientMessage::SubscribeToSystemEvent { .. } => 23,
            ClientMessage::RequestSystemState { .. } => 53,
        }
    }

    /// Encodes a client message.
    pub fn encode(&self, protocol: u32, counter: u32) -> Vec<u8> {
        let mut body = Vec::new();
        let put =
            |body: &mut Vec<u8>, values: &[u32]| values.iter().for_each(|v| body.extend_from_slice(&v.to_le_bytes()));
        match *self {
            ClientMessage::Open { app_name, sim_id, version, build } => {
                put_text(&mut body, app_name, 256);
                put(&mut body, &[0]);
                body.push(0);
                put_text(&mut body, sim_id, 3);
                put(&mut body, &version);
                put(&mut body, &build);
            }
            ClientMessage::MapClientEventToSimEvent { event_id, event_name } => {
                put(&mut body, &[event_id]);
                put_text(&mut body, event_name, 256);
            }
            ClientMessage::AddClientEventToNotificationGroup { group_id, event_id, maskable } => {
                put(&mut body, &[group_id, event_id, maskable]);
            }
            ClientMessage::SetNotificationGroupPriority { group_id, priority } => put(&mut body, &[group_id, priority]),
            ClientMessage::AddToDataDefinition {
                definition_id,
                datum_name,
                units_name,
                data_type,
                epsilon,
                datum_id,
            } => {
                put(&mut body, &[definition_id]);
                put_text(&mut body, datum_name, 256);
                put_text(&mut body, units_name, 256);
                put(&mut body, &[data_type as u32]);
                body.extend_from_slice(&epsilon.to_le_bytes());
                put(&mut body, &[datum_id]);
            }
            ClientMessage::RequestDataOnSimObject {
                request_id,
                definition_id,
                object_id,
                period,
                flags,
                origin,
                interval,
                limit,
            } => {
                put(&mut body, &[request_id, definition_id, object_id, period, flags, origin, interval, limit]);
            }
            ClientMessage::SubscribeToSystemEvent { client_event_id, event_name } => {
                put(&mut body, &[client_event_id]);
                put_text(&mut body, event_name, 256);
            }
            ClientMessage::RequestSystemState { request_id, state_name } => {
                put(&mut body, &[request_id]);
                put_text(&mut body, state_name, 256);
            }
        }
        let size = u32::try_from(16 + body.len()).unwrap_or(u32::MAX);
        let mut out = Vec::with_capacity(16 + body.len());
        for word in [size, protocol, self.code() | 0xF000_0000, counter] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&body);
        out
    }
}

/// Latin-1, NUL-padded to `len` (the names used here are ASCII and shorter than their field).
fn put_text(body: &mut Vec<u8>, text: &str, len: usize) {
    let mut bytes: Vec<u8> = text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).take(len).collect();
    bytes.resize(len, 0);
    body.extend_from_slice(&bytes);
}

/// The simulator messages the listeners understand.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    Open {
        app_name: String,
    },
    Event {
        group_id: u32,
        event_id: u32,
        data: i32,
    },
    /// `SSimObjectData` (code 8): the requested data block.
    SimObjectData {
        request_id: u32,
        define_id: u32,
        data: Vec<u8>,
    },
    SystemState {
        request_id: u32,
        integer: u32,
        string: String,
    },
    /// A message class the listeners have no handler for (exception, quit, object data by type,
    /// joystick device info); `repr` is the message's printed member list.
    Unhandled {
        repr: String,
    },
}

/// A buffer the parser rejects; the text is the printed error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    /// No server message class has this code.
    #[error("('s', {0})")]
    UnknownCode(u32),
    /// A failed size check, or a class without members whose message has bytes left.
    #[error("{0}")]
    Layout(String),
    /// The message does not encode back to its bytes.
    #[error("ENCODING FAILURE")]
    NotCanonical,
}

/// One member of a server message layout.
#[derive(Debug, Clone, Copy)]
enum Member {
    U32,
    I32,
    F32,
    Text(usize),
    /// An array of `n` `u32`.
    U32s(usize),
    /// An array of joystick device records: the count is the preceding member.
    Joysticks,
    /// The rest of the message: whatever the header size leaves.
    Remaining,
}

/// The members of one server class, by name.
type Members = &'static [(&'static str, Member)];

/// Class name and members of a server message code.
fn layout(code: u32) -> Option<(&'static str, Members)> {
    use Member::*;
    const OBJECT_DATA: Members = &[
        ("requestID", U32),
        ("objectID", U32),
        ("definitionID", U32),
        ("flags", U32),
        ("entryNumber", U32),
        ("outOf", U32),
        ("defineCount", U32),
        ("data", Remaining),
    ];
    Some(match code {
        1 => ("SException", &[("exception", U32), ("sendID", U32), ("index", U32)]),
        2 => (
            "SOpen",
            &[
                ("appName", Text(256)),
                ("appVer", U32s(2)),
                ("appBuild", U32s(2)),
                ("scVer", U32s(2)),
                ("scBuild", U32s(2)),
                ("_ignore", U32),
                ("_ignore2", U32),
            ],
        ),
        3 => ("SQuit", &[]),
        4 => ("SEvent", &[("groupID", U32), ("eventID", U32), ("data", I32), ("flags", U32)]),
        8 => ("SSimObjectData", OBJECT_DATA),
        9 => ("SSimObjectDataByType", OBJECT_DATA),
        15 => {
            ("SSystemState", &[("requestID", U32), ("dataInteger", U32), ("dataFloat", F32), ("dataString", Text(260))])
        }
        64 => ("SJoystickDeviceInfo", &[("requestID", U32), ("count", U32), ("joysticks", Joysticks)]),
        _ => return None,
    })
}

/// A decoded member value.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    Word(u32),
    Int(i32),
    /// The bits of a float member.
    Float(u32),
    Text(String),
    Words(Vec<u32>),
    /// Name and number of each joystick device record.
    Joysticks(Vec<(String, u32)>),
    /// The rest of the message: empty until the header size leaves bytes for it, then those bytes.
    Remaining(Option<Vec<u8>>),
}

impl Value {
    /// The printed form of the value.
    fn repr(&self) -> String {
        match self {
            Value::Word(word) => word.to_string(),
            Value::Int(int) => int.to_string(),
            Value::Float(bits) => py_float_repr(f64::from(f32::from_bits(*bits))),
            Value::Text(text) => repr_str(text),
            Value::Words(words) => {
                format!("[{}]", words.iter().map(u32::to_string).collect::<Vec<_>>().join(", "))
            }
            Value::Joysticks(entries) => {
                let entries: Vec<String> = entries
                    .iter()
                    .map(|(name, number)| format!("<JoystickDeviceInfo: name: {}, number: {number}>", repr_str(name)))
                    .collect();
                format!("[{}]", entries.join(", "))
            }
            Value::Remaining(None) => "b''".into(),
            Value::Remaining(Some(bytes)) => format!("bytearray({})", bytes_repr(bytes)),
        }
    }
}

/// The printed form of a message: `<SEvent: groupID: 1, eventID: 2, data: 3, flags: 4>`.
fn struct_repr(class: &str, members: Members, values: &[Value]) -> String {
    let items: Vec<String> =
        members.iter().zip(values).map(|((name, _), value)| format!("{name}: {}", value.repr())).collect();
    format!("<{class}: {}>", items.join(", "))
}

/// Size of the server header (three `u32`).
const SERVER_HEADER: usize = 12;

/// Parses one server message and checks that it encodes back to the same bytes: `Ok(None)` until a
/// whole message is buffered, then the message and the bytes it used. An error carries the printed text of the
/// failure.
///
/// Members are read against the whole buffer (the bound is the buffer length, not the header size, so a message
/// whose header size is shorter than its layout reads into the next message and then fails its size check).
pub fn decode_server(buffer: &[u8]) -> Result<Option<(ServerMessage, usize)>, WireError> {
    if buffer.len() < SERVER_HEADER {
        return Ok(None);
    }
    let word = |at: usize| u32::from_le_bytes([buffer[at], buffer[at + 1], buffer[at + 2], buffer[at + 3]]);
    let (size, raw_code) = (word(0) as usize, word(8));
    if buffer.len() < size {
        return Ok(None);
    }
    let code = raw_code & 0x0FFF_FFFF;
    let (class, members) = layout(code).ok_or(WireError::UnknownCode(code))?;
    let mut offset = SERVER_HEADER;
    let mut values = Vec::with_capacity(members.len());
    // The message as it encodes back to bytes.
    let mut encoded = buffer[..8].to_vec();
    encoded.extend_from_slice(&code.to_le_bytes());
    let mut joystick_count = 0usize;
    for (_, member) in members {
        let need = match *member {
            Member::U32 | Member::I32 | Member::F32 => 4,
            Member::Text(len) => len,
            Member::U32s(n) => 4 * n,
            Member::Joysticks => joystick_count.saturating_mul(132),
            Member::Remaining => 0,
        };
        // The member must fit in the buffer; this failure has no text.
        let field =
            offset.checked_add(need).and_then(|end| buffer.get(offset..end)).ok_or(WireError::Layout(String::new()))?;
        match *member {
            Member::U32 => {
                joystick_count = word(offset) as usize;
                values.push(Value::Word(word(offset)));
                encoded.extend_from_slice(field);
            }
            Member::I32 => {
                values.push(Value::Int(word(offset) as i32));
                encoded.extend_from_slice(field);
            }
            Member::F32 => {
                let bits = word(offset);
                values.push(Value::Float(bits));
                // The float is widened to a double and narrowed back: every value comes back as it was except a
                // signalling NaN, which the two conversions return quiet.
                let repacked = if f32::from_bits(bits).is_nan() { bits | 0x0040_0000 } else { bits };
                encoded.extend_from_slice(&repacked.to_le_bytes());
            }
            Member::Text(_) => values.push(Value::Text(text(field, &mut encoded))),
            Member::U32s(_) => {
                let words = field.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
                values.push(Value::Words(words));
                encoded.extend_from_slice(field);
            }
            Member::Joysticks => {
                let entries = field
                    .as_chunks::<132>()
                    .0
                    .iter()
                    .map(|entry| {
                        let name = text(&entry[..128], &mut encoded);
                        encoded.extend_from_slice(&entry[128..]);
                        (name, u32::from_le_bytes([entry[128], entry[129], entry[130], entry[131]]))
                    })
                    .collect();
                values.push(Value::Joysticks(entries));
            }
            Member::Remaining => values.push(Value::Remaining(None)),
        }
        offset += need;
    }
    let consumed = offset - SERVER_HEADER;
    // The members must not use more than the header size; the failure text lists the sizes and the message.
    let Some(remaining) = size.checked_sub(offset) else {
        let missing = offset - size;
        let message = struct_repr(class, members, &values);
        return Err(WireError::Layout(format!("(-{missing}, {message}, {size}, {SERVER_HEADER}, {consumed})")));
    };
    if remaining > 0 {
        if members.is_empty() {
            // A class without members has no last member.
            return Err(WireError::Layout("list index out of range".into()));
        }
        if let Some(Value::Remaining(data)) = values.last_mut() {
            *data = Some(buffer[offset..size].to_vec());
            encoded.extend_from_slice(&buffer[offset..size]);
        } else {
            let message = struct_repr(class, members, &values);
            return Err(WireError::Layout(format!(
                "{remaining} bytes remain for {message}, expected a Remaining parameter"
            )));
        }
    }
    let raw = &buffer[..size];
    if encoded != raw {
        // The message, its raw bytes and its re-encoded bytes are logged.
        tracing::info!("MSG: {}", struct_repr(class, members, &values));
        tracing::info!("RAW: bytearray({})", bytes_repr(raw));
        tracing::info!("ENC: {}", bytes_repr(&encoded));
        return Err(WireError::NotCanonical);
    }
    Ok(Some((assemble(code, struct_repr(class, members, &values), values), size)))
}

/// A fixed string field: the Latin-1 text up to the first NUL. `encoded` receives the field as
/// that text encodes back (every byte after the text is NUL).
fn text(field: &[u8], encoded: &mut Vec<u8>) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    encoded.extend_from_slice(&field[..end]);
    encoded.resize(encoded.len() + field.len() - end, 0);
    field[..end].iter().map(|&b| char::from(b)).collect()
}

fn assemble(code: u32, repr: String, values: Vec<Value>) -> ServerMessage {
    let mut values = values.into_iter();
    let mut word = || match values.next() {
        Some(Value::Word(word)) => word,
        Some(Value::Int(int)) => int as u32,
        _ => 0,
    };
    match code {
        4 => ServerMessage::Event { group_id: word(), event_id: word(), data: word() as i32 },
        8 => {
            let (request_id, _, define_id) = (word(), word(), word());
            let data = match values.last() {
                Some(Value::Remaining(Some(data))) => data,
                _ => Vec::new(),
            };
            ServerMessage::SimObjectData { request_id, define_id, data }
        }
        15 => {
            let (request_id, integer) = (word(), word());
            let string = match values.nth(1) {
                Some(Value::Text(text)) => text,
                _ => String::new(),
            };
            ServerMessage::SystemState { request_id, integer, string }
        }
        2 => match values.next() {
            Some(Value::Text(app_name)) => ServerMessage::Open { app_name },
            _ => ServerMessage::Open { app_name: String::new() },
        },
        _ => ServerMessage::Unhandled { repr },
    }
}

#[cfg(test)]
pub(crate) mod tests {

    /// A server message as the simulator frames it.
    pub(crate) fn server_frame(code: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for word in [12 + body.len() as u32, 4, code] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(body);
        out
    }
}
