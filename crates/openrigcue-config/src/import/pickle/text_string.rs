use super::PickleError;

pub(super) fn quoted_ascii(line: &[u8]) -> Result<String, PickleError> {
    if line.len() < 2 || !matches!(line[0], b'\'' | b'"') || line.last() != Some(&line[0]) {
        return Err(PickleError::Constructor {
            class: "UnpicklingError",
            message: "the STRING opcode argument must be quoted".into(),
        });
    }
    let bytes = &line[1..line.len() - 1];
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if byte != b'\\' {
            decoded.push(byte);
            continue;
        }
        let start = index - 1;
        let Some(&escaped) = bytes.get(index) else {
            return Err(PickleError::Constructor { class: "ValueError", message: "Trailing \\ in string".into() });
        };
        index += 1;
        let byte = match escaped {
            b'\\' | b'\'' | b'"' => escaped,
            b'a' => 7,
            b'b' => 8,
            b't' => 9,
            b'n' => 10,
            b'v' => 11,
            b'f' => 12,
            b'r' => 13,
            b'0'..=b'7' => {
                let mut value = u16::from(escaped - b'0');
                for _ in 0..2 {
                    if let Some(&next @ b'0'..=b'7') = bytes.get(index) {
                        value = (value << 3) | u16::from(next - b'0');
                        index += 1;
                    } else {
                        break;
                    }
                }
                value as u8
            }
            b'x' => {
                let digits = bytes.get(index..index + 2).and_then(|digits| {
                    Some(char::from(digits[0]).to_digit(16)? * 16 + char::from(digits[1]).to_digit(16)?)
                });
                let Some(value) = digits else {
                    return Err(PickleError::Constructor {
                        class: "ValueError",
                        message: format!("invalid \\x escape at position {start}"),
                    });
                };
                index += 2;
                value as u8
            }
            _ => {
                decoded.push(b'\\');
                escaped
            }
        };
        decoded.push(byte);
    }
    if let Some(index) = decoded.iter().position(|byte| !byte.is_ascii()) {
        return Err(PickleError::Constructor {
            class: "UnicodeDecodeError",
            message: format!(
                "'ascii' codec can't decode byte 0x{:02x} in position {index}: ordinal not in range(128)",
                decoded[index]
            ),
        });
    }
    Ok(String::from_utf8(decoded).expect("ASCII decoded bytes"))
}

pub(super) fn raw_unicode_value(bytes: &[u8]) -> Result<super::LegacyValue, PickleError> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if byte != b'\\' || index == bytes.len() {
            result.push(u32::from(byte));
            continue;
        }
        let start = index - 1;
        let escape = bytes[index];
        index += 1;
        let count = match escape {
            b'u' => 4,
            b'U' => 8,
            _ => {
                result.push(u32::from('\\'));
                result.push(u32::from(escape));
                continue;
            }
        };
        let mut codepoint = 0;
        let reason = if escape == b'u' { "truncated \\uXXXX escape" } else { "truncated \\UXXXXXXXX escape" };
        for _ in 0..count {
            let digit = bytes.get(index).and_then(|byte| char::from(*byte).to_digit(16));
            let Some(digit) = digit else {
                return Err(codec_error(bytes, start, index, reason));
            };
            codepoint = (codepoint << 4) | digit;
            index += 1;
        }
        if codepoint > 0x10ffff {
            return Err(codec_error(bytes, start, index, "\\Uxxxxxxxx out of range"));
        }
        result.push(codepoint);
    }
    Ok(super::LegacyValue::from_python_string(
        super::PythonString::from_codepoints(result).expect("validated codepoints"),
    ))
}

fn codec_error(bytes: &[u8], start: usize, end: usize, reason: &str) -> PickleError {
    let location = if end == start + 1 {
        format!("byte 0x{:02x} in position {start}", bytes[start])
    } else {
        format!("bytes in position {start}-{}", end - 1)
    };
    PickleError::Constructor {
        class: "UnicodeDecodeError",
        message: format!("'rawunicodeescape' codec can't decode {location}: {reason}"),
    }
}
