//! Typed views of [`LegacyValue`] trees through serde.
//!
//! The target type drives the conversion of raw values: booleans
//! accept bools, ints (truthiness of 0/1) and yes/no-style text spellings; integers and floats
//! accept numbers and numeric strings (surrounding whitespace, a sign, and single underscores
//! between digits are accepted).

use num_traits::ToPrimitive;
use serde::de::{self, DeserializeOwned, IntoDeserializer, MapAccess, SeqAccess, Visitor};

use super::value::{py_float_repr, str2bool, Dict, LegacyValue};
use super::ImportWarning;

/// Conversion failure, with the dotted path of the offending value.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{path}: {message}")]
pub struct ConvertError {
    pub path: String,
    pub message: String,
}

impl de::Error for ConvertError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        ConvertError { path: String::new(), message: msg.to_string() }
    }
}

/// Converts a legacy value tree into `T`.
pub fn from_legacy<T: DeserializeOwned>(value: &LegacyValue) -> Result<T, ConvertError> {
    T::deserialize(LegacyDeserializer { value, path: String::new() })
}

thread_local! {static CONVERTING:std::cell::RefCell<std::collections::BTreeSet<usize>>=const{std::cell::RefCell::new(std::collections::BTreeSet::new())};}
fn converting<T>(id: usize, run: impl FnOnce() -> Result<T, ConvertError>) -> Result<T, ConvertError> {
    if !CONVERTING.with(|stack| stack.borrow_mut().insert(id)) {
        return Err(ConvertError {
            path: String::new(),
            message: "RecursionError: maximum recursion depth exceeded while converting a native container".into(),
        });
    }
    let result = run();
    CONVERTING.with(|stack| {
        stack.borrow_mut().remove(&id);
    });
    result
}

/// Converts one section, keeping going when single entries are unusable: an entry that fails to
/// convert is reported and dropped, so that field keeps its default. A missing section yields the
/// defaults (reported).
pub fn convert_lenient<T: DeserializeOwned + Default>(
    section: Option<&Dict>,
    location: &str,
    warnings: &mut Vec<ImportWarning>,
) -> T {
    let Some(section) = section else {
        warnings.push(ImportWarning::new(location, "section missing; defaults used"));
        return T::default();
    };
    let mut working = section.clone();
    loop {
        match from_legacy::<T>(&LegacyValue::Dict(working.clone())) {
            Ok(value) => return value,
            Err(err) => {
                let key = err.path.split(['.', '[']).next().unwrap_or_default().to_owned();
                if key.is_empty() || working.remove(&key).is_none() {
                    warnings.push(ImportWarning::new(location, format!("{}; defaults used", err.message)));
                    return T::default();
                }
                warnings
                    .push(ImportWarning::new(format!("{location}.{key}"), format!("{}; default kept", err.message)));
            }
        }
    }
}

struct LegacyDeserializer<'a> {
    value: &'a LegacyValue,
    path: String,
}

impl<'a> LegacyDeserializer<'a> {
    fn fail(&self, message: impl Into<String>) -> ConvertError {
        ConvertError { path: self.path.clone(), message: message.into() }
    }

    fn mismatch(&self, wanted: &str) -> ConvertError {
        self.fail(format!("expected {wanted}, found {} `{}`", self.value.type_name(), self.value))
    }

    fn child(&self, segment: &str, value: &'a LegacyValue) -> LegacyDeserializer<'a> {
        let path = if self.path.is_empty() { segment.to_owned() } else { format!("{}.{segment}", self.path) };
        LegacyDeserializer { value, path }
    }

    fn as_bool(&self) -> Result<bool, ConvertError> {
        match self.value {
            LegacyValue::Object(object) => {
                LegacyDeserializer { value: &object.resolved(), path: self.path.clone() }.as_bool()
            }
            LegacyValue::Bool(b) => Ok(*b),
            LegacyValue::Int(i) => Ok(*i != 0),
            LegacyValue::BigInt(i) => Ok(i != &0.into()),
            LegacyValue::Float(f) => Ok(*f != 0.0),
            LegacyValue::Str(s) => str2bool(s).ok_or_else(|| self.mismatch("a boolean")),
            _ => Err(self.mismatch("a boolean")),
        }
    }

    fn as_float(&self) -> Result<f64, ConvertError> {
        self.value.py_float().ok_or_else(|| self.mismatch("a number"))
    }

    fn as_text(&self) -> Result<String, ConvertError> {
        self.value.py_str().ok_or_else(|| self.mismatch("a string"))
    }

    fn seq_items(&self) -> Option<&'a [LegacyValue]> {
        match self.value {
            LegacyValue::List(v) | LegacyValue::Tuple(v) | LegacyValue::Set(v) | LegacyValue::FrozenSet(v) => {
                Some(v.as_slice())
            }
            _ => None,
        }
    }
}

macro_rules! int_method {
    ($method:ident, $visit:ident, $ty:ty) => {
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
            let v = self.value.py_integer().map_err(|message| self.fail(message))?;
            let narrowed = <$ty>::try_from(v.clone()).map_err(|_| self.fail(format!("{v} is out of range")))?;
            visitor.$visit(narrowed)
        }
    };
}

impl<'de, 'a> de::Deserializer<'de> for LegacyDeserializer<'a> {
    type Error = ConvertError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        match self.value {
            LegacyValue::Object(object) => converting(object.id(), || {
                LegacyDeserializer { value: &object.resolved(), path: self.path }.deserialize_any(visitor)
            }),
            LegacyValue::None => visitor.visit_unit(),
            LegacyValue::Bool(b) => visitor.visit_bool(*b),
            LegacyValue::Int(i) => visitor.visit_i64(*i),
            LegacyValue::BigInt(i) => {
                if let Some(i) = i.to_i128() {
                    visitor.visit_i128(i)
                } else if let Some(i) = i.to_u128() {
                    visitor.visit_u128(i)
                } else {
                    Err(self.fail("integer is out of range for this typed view"))
                }
            }
            LegacyValue::Float(f) => visitor.visit_f64(*f),
            LegacyValue::Str(s) => visitor.visit_string(s.clone()),
            LegacyValue::Unicode(_) => Err(self.fail("UnicodeEncodeError: surrogates not allowed in a Rust text view")),
            LegacyValue::Bytes(b) | LegacyValue::ByteArray(b) => visitor.visit_byte_buf(b.clone()),
            LegacyValue::MemoryView(_) => Err(self.mismatch("a plain value")),
            LegacyValue::List(_) | LegacyValue::Tuple(_) | LegacyValue::Set(_) | LegacyValue::FrozenSet(_) => {
                self.deserialize_seq(visitor)
            }
            LegacyValue::Dict(_) => self.deserialize_map(visitor),
            LegacyValue::DateTime(_) | LegacyValue::TimeDelta(_) | LegacyValue::Global(_) => {
                Err(self.mismatch("a plain value"))
            }
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_bool(self.as_bool()?)
    }

    int_method!(deserialize_i8, visit_i8, i8);
    int_method!(deserialize_i16, visit_i16, i16);
    int_method!(deserialize_i32, visit_i32, i32);
    int_method!(deserialize_i64, visit_i64, i64);
    int_method!(deserialize_u8, visit_u8, u8);
    int_method!(deserialize_u16, visit_u16, u16);
    int_method!(deserialize_u32, visit_u32, u32);
    int_method!(deserialize_u64, visit_u64, u64);

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_f32(self.as_float()? as f32)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_f64(self.as_float()?)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        self.deserialize_string(visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        self.deserialize_string(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_string(self.as_text()?)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        match self.value {
            LegacyValue::Object(object) => converting(object.id(), || {
                LegacyDeserializer { value: &object.resolved(), path: self.path }.deserialize_bytes(visitor)
            }),
            LegacyValue::Bytes(b) => visitor.visit_byte_buf(b.clone()),
            _ => Err(self.mismatch("bytes")),
        }
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        match self.value {
            LegacyValue::Object(object) => converting(object.id(), || {
                LegacyDeserializer { value: &object.resolved(), path: self.path }.deserialize_option(visitor)
            }),
            LegacyValue::None => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ConvertError> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ConvertError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        if let LegacyValue::Object(object) = self.value {
            return converting(object.id(), || {
                LegacyDeserializer { value: &object.resolved(), path: self.path }.deserialize_seq(visitor)
            });
        }
        match self.seq_items() {
            Some(items) => visitor.visit_seq(LegacySeq { items, index: 0, path: self.path }),
            // The INI reader yields a plain string for a one-element list written without the trailing comma.
            None if matches!(self.value, LegacyValue::Str(_)) => {
                visitor.visit_seq(LegacySeq { items: std::slice::from_ref(self.value), index: 0, path: self.path })
            }
            None => Err(self.mismatch("a list")),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, ConvertError> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, ConvertError> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        match self.value {
            LegacyValue::Object(object) => converting(object.id(), || {
                LegacyDeserializer { value: &object.resolved(), path: self.path }.deserialize_map(visitor)
            }),
            LegacyValue::Dict(dict) => visitor.visit_map(LegacyMap { dict, index: 0, path: self.path }),
            _ => Err(self.mismatch("a dict")),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ConvertError> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ConvertError> {
        let text = self.as_text()?;
        visitor.visit_enum(text.into_deserializer()).map_err(|e: de::value::Error| self.fail(e.to_string()))
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        self.deserialize_string(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ConvertError> {
        visitor.visit_unit()
    }
}

struct LegacySeq<'a> {
    items: &'a [LegacyValue],
    index: usize,
    path: String,
}

impl<'de, 'a> SeqAccess<'de> for LegacySeq<'a> {
    type Error = ConvertError;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, ConvertError> {
        let Some(item) = self.items.get(self.index) else { return Ok(None) };
        let path = format!("{}[{}]", self.path, self.index);
        self.index += 1;
        seed.deserialize(LegacyDeserializer { value: item, path }).map(Some)
    }
}

struct LegacyMap<'a> {
    dict: &'a Dict,
    index: usize,
    path: String,
}

impl<'de, 'a> MapAccess<'de> for LegacyMap<'a> {
    type Error = ConvertError;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, ConvertError> {
        let Some((key, _)) = self.dict.iter().nth(self.index) else { return Ok(None) };
        let text = key.to_text();
        seed.deserialize(text.into_deserializer())
            .map(Some)
            .map_err(|e: de::value::Error| ConvertError { path: self.path.clone(), message: e.to_string() })
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, ConvertError> {
        let (key, value) = self.dict.iter().nth(self.index).expect("next_key_seed returned a key");
        self.index += 1;
        let parent = LegacyDeserializer { value, path: self.path.clone() };
        seed.deserialize(parent.child(&key.to_text(), value))
    }
}

/// JSON with four-space indent and sorted keys (ASCII-escaped, `", "`/`": "` separators),
/// the encoding of `.srs` profile files.
pub fn to_python_json(value: &serde_json::Value) -> String {
    let mut out = String::new();
    write_json(value, 0, &mut out);
    out
}

/// The profile JSON encoding over raw values, including int/float distinctions, NaN/Infinity,
/// tuples written as arrays and errors for pickle kinds JSON cannot hold.
pub fn native_to_python_json(value: &LegacyValue) -> Result<String, ConvertError> {
    let _operation = openrigcue_model::native_object::native_operation();
    let mut out = String::new();
    write_native_json(value, 0, &mut out, &mut std::collections::BTreeSet::new())?;
    Ok(out)
}

fn write_native_json(
    value: &LegacyValue,
    depth: usize,
    out: &mut String,
    seen: &mut std::collections::BTreeSet<usize>,
) -> Result<(), ConvertError> {
    match value {
        LegacyValue::Object(object) => {
            if !seen.insert(object.id()) {
                return Err(ConvertError { path: String::new(), message: "Circular reference detected".into() });
            }
            let result = write_native_json(&object.resolved(), depth, out, seen);
            seen.remove(&object.id());
            result?;
        }
        LegacyValue::None => out.push_str("null"),
        LegacyValue::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        LegacyValue::Int(value) => out.push_str(&value.to_string()),
        LegacyValue::BigInt(value) => {
            let value = value.to_string();
            let digits = value.trim_start_matches('-').len();
            if digits > openrigcue_model::python_numeric::DEFAULT_INT_MAX_STR_DIGITS {
                return Err(ConvertError{path:String::new(),message:"Exceeds the limit (4300 digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit".into()});
            }
            out.push_str(&value);
        }
        LegacyValue::Float(value) => out.push_str(&json_float(*value)),
        LegacyValue::Str(value) => write_json_string(value, out),
        LegacyValue::Unicode(value) => write_python_string(value, out),
        LegacyValue::List(values) | LegacyValue::Tuple(values) => {
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(depth + 1, out);
                write_native_json(value, depth + 1, out, seen)?;
            }
            if !values.is_empty() {
                newline_indent(depth, out);
            }
            out.push(']');
        }
        LegacyValue::Dict(values) => {
            let mut entries: Vec<_> = values.iter().collect();
            openrigcue_model::native_key_sort::sort_by_key(&mut entries, |(key, _)| *key)
                .map_err(|message| ConvertError { path: String::new(), message })?;
            out.push('{');
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(depth + 1, out);
                match key.to_value().resolved() {
                    LegacyValue::Str(value) => write_json_string(&value, out),
                    LegacyValue::Unicode(value) => write_python_string(&value, out),
                    LegacyValue::Int(value) => write_json_string(&value.to_string(), out),
                    LegacyValue::BigInt(value) => write_json_string(
                        &openrigcue_model::python_repr::integer_decimal(&value)
                            .map_err(|message| ConvertError { path: String::new(), message })?,
                        out,
                    ),
                    LegacyValue::Float(value) => write_json_string(&json_float(value), out),
                    LegacyValue::Bool(value) => write_json_string(if value { "true" } else { "false" }, out),
                    LegacyValue::None => write_json_string("null", out),
                    value => {
                        return Err(ConvertError {
                            path: String::new(),
                            message: format!("keys must be str, int, float, bool or None, not {}", value.type_name()),
                        })
                    }
                }
                out.push_str(": ");
                write_native_json(value, depth + 1, out, seen)?;
            }
            if !entries.is_empty() {
                newline_indent(depth, out);
            }
            out.push('}');
        }
        value => {
            return Err(ConvertError {
                path: String::new(),
                message: format!("Object of type {} is not JSON serializable", value.type_name()),
            })
        }
    }
    Ok(())
}

fn write_python_string(value: &super::value::PythonString, out: &mut String) {
    out.push('"');
    for &cp in value.codepoints() {
        if let Some(c) = char::from_u32(cp) {
            let mut encoded = String::new();
            write_json_string(&c.to_string(), &mut encoded);
            out.push_str(&encoded[1..encoded.len() - 1]);
        } else {
            out.push_str(&format!("\\u{cp:04x}"));
        }
    }
    out.push('"');
}

fn write_json(value: &serde_json::Value, depth: usize, out: &mut String) {
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => out.push_str(&i.to_string()),
            (None, Some(u)) => out.push_str(&u.to_string()),
            (None, None) => out.push_str(&json_float(n.as_f64().unwrap_or(f64::NAN))),
        },
        serde_json::Value::String(s) => write_json_string(s, out),
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(depth + 1, out);
                write_json(item, depth + 1, out);
            }
            newline_indent(depth, out);
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(depth + 1, out);
                write_json_string(key, out);
                out.push_str(": ");
                write_json(&map[key.as_str()], depth + 1, out);
            }
            newline_indent(depth, out);
            out.push('}');
        }
    }
}

fn json_float(f: f64) -> String {
    if f.is_nan() {
        "NaN".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        py_float_repr(f)
    }
}

fn newline_indent(depth: usize, out: &mut String) {
    out.push('\n');
    out.push_str(&" ".repeat(depth * 4));
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7f => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
