//! The iRacing telemetry memory map (`irsdk_header`, variable buffers and variable headers).

use std::collections::HashMap;

use super::session_info::SessionRegion;

/// Reads a little-endian `i32` at `offset`, `None` outside the memory.
fn i32_at(memory: &[u8], offset: usize) -> Option<i32> {
    let bytes = memory.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes(bytes.try_into().ok()?))
}

/// A negative offset is resolved as a whole relative to the end of the buffer.
fn unpack_bytes(memory: &[u8], offset: i64, size: usize) -> Option<&[u8]> {
    let offset = if offset < 0 {
        if offset.checked_add(i64::try_from(size).ok()?)? > 0 {
            return None;
        }
        offset.checked_add(i64::try_from(memory.len()).ok()?)?
    } else {
        offset
    };
    let start = usize::try_from(offset).ok()?;
    memory.get(start..start.checked_add(size)?)
}

fn signed_i32_at(memory: &[u8], offset: i64) -> Option<i32> {
    Some(i32::from_le_bytes(unpack_bytes(memory, offset, 4)?.try_into().ok()?))
}

/// Header fields used by the listener.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub(crate) session: SessionRegion,
    pub(crate) num_vars: i32,
    pub(crate) var_header_offset: i32,
}

impl Header {
    /// The header at the start of the map (offsets 0..36).
    pub(crate) fn read(memory: &[u8]) -> Option<Header> {
        let field = |offset| i32_at(memory, offset);
        Some(Header {
            session: SessionRegion { update: field(12)?, len: field(16)?, offset: field(20)? },
            num_vars: field(24)?,
            var_header_offset: field(28)?,
        })
    }
}

/// The "connected" bit of the header's status field.
pub(crate) const STATUS_CONNECTED: i32 = 1;

/// The variable buffers as fixed at start-up (built once from `num_buf`); their
/// `tick_count` and `buf_offset` are read live.
#[derive(Debug, Clone)]
pub(crate) struct Buffers {
    lengths: Vec<i32>,
}

impl Buffers {
    pub(crate) fn from_lengths(lengths: Vec<i32>) -> Self {
        Self { lengths }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.lengths.is_empty()
    }

    pub(crate) fn count(&self) -> usize {
        self.lengths.len()
    }

    pub(crate) fn length(&self, index: usize) -> Option<i32> {
        self.lengths.get(index).copied()
    }

    /// The buffer every variable read uses: the buffers sorted by
    /// `tick_count`, newest first (stable), the second one. Returns that buffer's `buf_offset`; `None` when
    /// there are fewer than two buffers, or a buffer descriptor lies outside the memory.
    pub(crate) fn second_newest_offset(&self, memory: &[u8]) -> Option<i64> {
        Some(i64::from(self.ordered(memory)?.get(1)?.2))
    }

    pub(crate) fn second_newest_index(&self, memory: &[u8]) -> Option<usize> {
        Some(self.ordered(memory)?.get(1)?.0)
    }

    fn ordered(&self, memory: &[u8]) -> Option<Vec<(usize, i32, i32)>> {
        let mut buffers = Vec::with_capacity(self.lengths.len());
        for i in 0..self.lengths.len() {
            let descriptor = 48 + 16 * i;
            buffers.push((i, i32_at(memory, descriptor)?, i32_at(memory, descriptor + 4)?));
        }
        buffers.sort_by_key(|&(_, tick_count, _)| std::cmp::Reverse(tick_count));
        Some(buffers)
    }
}

/// One value of a variable: a character, a boolean, a signed or unsigned 32-bit integer, a float or a double.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scalar {
    /// A character: one byte.
    Char(u8),
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl Scalar {
    /// The value as a number (booleans and integers included); `None` for a character.
    pub(crate) fn number(self) -> Option<f64> {
        match self {
            Scalar::Char(_) => None,
            Scalar::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
            Scalar::Int(i) => Some(i as f64),
            Scalar::Float(f) => Some(f),
        }
    }
}

/// A telemetry variable: a scalar when `count == 1`, otherwise a list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VarValue {
    One(Scalar),
    Many(Vec<Scalar>),
}

/// A variable type, in type-code order: character, boolean, int, unsigned int, float, double.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarType {
    Char,
    Bool,
    Int,
    BitField,
    Float,
    Double,
}

impl VarType {
    const MAP: [VarType; 6] =
        [VarType::Char, VarType::Bool, VarType::Int, VarType::BitField, VarType::Float, VarType::Double];

    /// The type of a type code: 0..=5, or -6..=-1 counted from the end of the list; `None` for any other code.
    fn from_header(kind: i32) -> Option<VarType> {
        let index = if kind < 0 { kind + 6 } else { kind };
        VarType::MAP.get(usize::try_from(index).ok()?).copied()
    }

    /// Bytes per element.
    fn size(self) -> usize {
        match self {
            VarType::Char | VarType::Bool => 1,
            VarType::Int | VarType::BitField | VarType::Float => 4,
            VarType::Double => 8,
        }
    }

    /// One little-endian element of `size()` bytes.
    fn decode(self, b: &[u8]) -> Scalar {
        let word = || [b[0], b[1], b[2], b[3]];
        match self {
            VarType::Char => Scalar::Char(b[0]),
            VarType::Bool => Scalar::Bool(b[0] != 0),
            VarType::Int => Scalar::Int(i64::from(i32::from_le_bytes(word()))),
            VarType::BitField => Scalar::Int(i64::from(u32::from_le_bytes(word()))),
            VarType::Float => Scalar::Float(f64::from(f32::from_le_bytes(word()))),
            VarType::Double => Scalar::Float(f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])),
        }
    }
}

/// Bytes of one variable header.
const VAR_HEADER_LEN: usize = 144;

/// The position of each variable's header by name (a later duplicate name replaces an
/// earlier one). Only the names are cached; `type`, `offset` and `count` are read from the
/// current memory on every lookup.
#[derive(Debug, Default)]
pub(crate) struct Variables {
    header_at: HashMap<String, i64>,
}

impl Variables {
    pub(crate) fn insert_name(&mut self, name: &[u8], at: i64) {
        self.header_at.insert(trim_nuls(name).iter().map(|&b| char::from(b)).collect(), at);
    }

    pub(crate) fn header_position(&self, name: &str) -> Option<i64> {
        self.header_at.get(name).copied()
    }

    pub(crate) fn decode_value(kind: i32, count: i32, data: &[u8]) -> Option<VarValue> {
        let kind = VarType::from_header(kind)?;
        let size = kind.size();
        let expected = size.checked_mul(usize::try_from(count).unwrap_or(0))?;
        if data.len() != expected {
            return None;
        }
        let mut values: Vec<_> = data.chunks_exact(size).map(|bytes| kind.decode(bytes)).collect();
        Some(if count == 1 { VarValue::One(values.remove(0)) } else { VarValue::Many(values) })
    }

    pub(crate) fn reshape(value: VarValue, count: i32) -> Option<VarValue> {
        let mut values = match value {
            VarValue::One(value) => vec![value],
            VarValue::Many(values) => values,
        };
        Some(if count == 1 { VarValue::One(values.drain(..).next()?) } else { VarValue::Many(values) })
    }

    pub(crate) fn value_size(kind: i32, count: i32) -> Option<usize> {
        VarType::from_header(kind)?.size().checked_mul(usize::try_from(count).unwrap_or(0))
    }

    pub(crate) fn absolute_offset(total: usize, offset: i64, size: usize) -> Option<usize> {
        let start = if offset < 0 {
            if offset.checked_add(i64::try_from(size).ok()?)? > 0 {
                return None;
            }
            offset.checked_add(i64::try_from(total).ok()?)?
        } else {
            offset
        };
        let start = usize::try_from(start).ok()?;
        (start.checked_add(size)? <= total).then_some(start)
    }
    /// Builds the name table on first use: the names of the `num_vars` headers of 144 bytes at
    /// `var_header_offset` (the 32-byte field at +16, NULs stripped, decoded as Latin-1). Also returns whether every
    /// name could be read: reading stops at the first name outside the memory, leaving the
    /// names read before it cached.
    pub(crate) fn read(memory: &[u8], header: &Header) -> (Self, bool) {
        let mut header_at = HashMap::new();
        let count = usize::try_from(header.num_vars).unwrap_or(0);
        let base = i64::from(header.var_header_offset);
        for at in (0..count).map(|i| base + VAR_HEADER_LEN as i64 * i as i64) {
            let Some(name) = unpack_bytes(memory, at + 16, 32) else {
                return (Variables { header_at }, false);
            };
            header_at.insert(trim_nuls(name).iter().map(|&b| char::from(b)).collect(), at);
        }
        (Variables { header_at }, true)
    }

    /// Whether `name` is a telemetry variable (otherwise it is looked up in the session info).
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.header_at.contains_key(name)
    }

    /// Reads a variable: the header's current `type`, `count` and `offset`,
    /// then `count` elements of that type in the buffer starting at `buffer_offset`. `None` for
    /// an unknown type code or data outside the memory. A type of -6..=-1 indexes the type list
    /// from its end.
    pub(crate) fn value(&self, memory: &[u8], buffer_offset: i64, name: &str) -> Option<VarValue> {
        self.value_from(memory, memory, buffer_offset, name)
    }

    /// Headers stay live even when the selected buffer returns its frozen bytes.
    pub(crate) fn value_from(&self, memory: &[u8], values: &[u8], buffer_offset: i64, name: &str) -> Option<VarValue> {
        let &at = self.header_at.get(name)?;
        let var_type = VarType::from_header(signed_i32_at(memory, at)?)?;
        let count = signed_i32_at(memory, at + 8)?;
        let offset = signed_i32_at(memory, at + 4)?;
        let size = var_type.size();
        let elements = usize::try_from(count).unwrap_or(0);
        let start = buffer_offset.checked_add(i64::from(offset))?;
        let data = unpack_bytes(values, start, size.checked_mul(elements)?)?;
        let mut scalars: Vec<Scalar> = data.chunks_exact(size).map(|bytes| var_type.decode(bytes)).collect();
        Some(if count == 1 { VarValue::One(scalars.remove(0)) } else { VarValue::Many(scalars) })
    }
}

/// The bytes without leading and trailing NULs.
fn trim_nuls(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|&b| b != 0).map_or(start, |last| last + 1);
    &bytes[start..end]
}

#[cfg(test)]
pub(crate) mod test_map {
    //! A synthetic iRacing memory map for tests.

    /// Variable type codes.
    pub(crate) const BOOL: i32 = 1;
    pub(crate) const INT: i32 = 2;
    pub(crate) const BITFIELD: i32 = 3;
    pub(crate) const FLOAT: i32 = 4;

    /// Builds a memory map with a header, `buffers` variable buffers, variable headers and a session string.
    pub(crate) struct MapBuilder {
        pub(crate) memory: Vec<u8>,
        vars: Vec<(String, i32, i32)>,
        buffers: usize,
    }

    pub(crate) const VAR_HEADERS: usize = 1024;
    pub(crate) const SESSION: usize = 0x10000;
    pub(crate) const BUFFER_BASE: usize = 0x20000;
    pub(crate) const BUFFER_LEN: usize = 0x1000;

    impl MapBuilder {
        pub(crate) fn new(buffers: usize) -> Self {
            let mut memory = vec![0; 0x30000];
            put(&mut memory, 0, 2); // version
            put(&mut memory, 4, 1); // status connected
            put(&mut memory, 8, 60);
            put(&mut memory, 28, VAR_HEADERS as i32);
            put(&mut memory, 32, buffers as i32);
            put(&mut memory, 36, BUFFER_LEN as i32);
            for i in 0..buffers {
                put(&mut memory, 48 + 16 * i, 100 + i as i32); // tick_count
                put(&mut memory, 52 + 16 * i, (BUFFER_BASE + i * BUFFER_LEN) as i32);
            }
            MapBuilder { memory, vars: Vec::new(), buffers }
        }

        /// Declares a variable (once; later calls with the same name keep the first declaration).
        pub(crate) fn var(&mut self, name: &str, kind: i32, count: i32) -> &mut Self {
            if self.vars.iter().any(|(n, _, _)| n == name) {
                return self;
            }
            let offset = 64 * self.vars.len() as i32;
            let at = VAR_HEADERS + 144 * self.vars.len();
            put(&mut self.memory, at, kind);
            put(&mut self.memory, at + 4, offset);
            put(&mut self.memory, at + 8, count);
            self.memory[at + 16..at + 16 + name.len()].copy_from_slice(name.as_bytes());
            self.vars.push((name.to_owned(), kind, offset));
            put(&mut self.memory, 24, self.vars.len() as i32);
            self
        }

        /// Writes the raw little-endian `bytes` of variable `name` (element `index`) into every buffer.
        pub(crate) fn raw(&mut self, name: &str, index: usize, bytes: &[u8]) -> &mut Self {
            let offset = self.vars.iter().find(|(n, _, _)| n == name).expect("declared variable").2;
            for b in 0..self.buffers {
                let at = BUFFER_BASE + b * BUFFER_LEN + offset as usize + index * bytes.len();
                self.memory[at..at + bytes.len()].copy_from_slice(bytes);
            }
            self
        }

        pub(crate) fn float(&mut self, name: &str, value: f32) -> &mut Self {
            self.var(name, FLOAT, 1).raw(name, 0, &value.to_le_bytes())
        }

        pub(crate) fn int(&mut self, name: &str, value: i32) -> &mut Self {
            self.var(name, INT, 1).raw(name, 0, &value.to_le_bytes())
        }

        pub(crate) fn bits(&mut self, name: &str, value: u32) -> &mut Self {
            self.var(name, BITFIELD, 1).raw(name, 0, &value.to_le_bytes())
        }

        pub(crate) fn boolean(&mut self, name: &str, value: bool) -> &mut Self {
            self.var(name, BOOL, 1).raw(name, 0, &[u8::from(value)])
        }

        /// Writes `text` as the session string and bumps `session_info_update`.
        pub(crate) fn session(&mut self, text: &str) -> &mut Self {
            self.memory[SESSION..SESSION + text.len()].copy_from_slice(text.as_bytes());
            put(&mut self.memory, 16, text.len() as i32 + 4);
            put(&mut self.memory, 20, SESSION as i32);
            let update = i32::from_le_bytes(self.memory[12..16].try_into().unwrap()) + 1;
            put(&mut self.memory, 12, update);
            self
        }

        pub(crate) fn header_field(&mut self, offset: usize, value: i32) -> &mut Self {
            put(&mut self.memory, offset, value);
            self
        }

        pub(crate) fn build(&self) -> Vec<u8> {
            self.memory.clone()
        }
    }

    fn put(memory: &mut [u8], offset: usize, value: i32) {
        memory[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}
