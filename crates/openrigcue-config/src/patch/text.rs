//! Reading and writing game text files in Windows text form.
//!
//! Reading decodes strictly and turns `\r\n` and `\r` into `\n` (universal newlines); writing turns every `\n`
//! into `\r\n` unless the caller asks for `\n` line ends. The default encoding is the Windows ANSI code page,
//! taken as Windows-1252.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Text encodings the patch modules open files with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// The default: the ANSI code page, Windows-1252.
    Ansi,
    /// UTF-8; a byte-order mark is kept as U+FEFF.
    Utf8,
    /// UTF-8 with signature: a leading byte-order mark is dropped.
    Utf8Sig,
    /// UTF-16: byte-order mark detection (little-endian without one), written with a little-endian mark.
    Utf16,
}

/// The decode error of a whole Windows-1252 read, before newline translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiReadDecodeError {
    input: Vec<u8>,
    start: usize,
    path: PathBuf,
}

impl AnsiReadDecodeError {
    /// The first undefined mapping, retaining all bytes consumed by the whole read.
    pub fn from_bytes(input: &[u8], path: &Path) -> Option<Self> {
        let start = input.iter().position(|byte| cp1252_char(*byte).is_none())?;
        Some(Self { input: input.to_vec(), start, path: path.to_owned() })
    }

    pub fn input(&self) -> &[u8] {
        &self.input
    }

    pub fn start(&self) -> usize {
        self.start
    }

    pub fn end(&self) -> usize {
        self.start + 1
    }

    pub fn codec(&self) -> &'static str {
        "charmap"
    }

    pub fn reason(&self) -> &'static str {
        "character maps to <undefined>"
    }

    /// The decode error's message text; the legacy API display is kept separately.
    pub fn native_message(&self) -> String {
        format!(
            "'{}' codec can't decode byte 0x{:02x} in position {}: {}",
            self.codec(),
            self.input[self.start],
            self.start,
            self.reason(),
        )
    }
}

impl std::fmt::Display for AnsiReadDecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} is not valid Ansi text", self.path.display())
    }
}

impl std::error::Error for AnsiReadDecodeError {}

/// The decode error of a whole plain UTF-8 read, before newline translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utf8ReadDecodeError {
    input: Vec<u8>,
    start: usize,
    end: usize,
    reason: &'static str,
    path: PathBuf,
}

impl Utf8ReadDecodeError {
    pub fn from_bytes(input: &[u8], path: &Path) -> Option<Self> {
        let error = std::str::from_utf8(input).err()?;
        let start = error.valid_up_to();
        let end = error.error_len().map_or(input.len(), |length| start + length);
        let reason = if error.error_len().is_none() {
            "unexpected end of data"
        } else if matches!(input[start], 0xc2..=0xf4) {
            "invalid continuation byte"
        } else {
            "invalid start byte"
        };
        Some(Self { input: input.to_vec(), start, end, reason, path: path.to_owned() })
    }

    pub fn input(&self) -> &[u8] {
        &self.input
    }
    pub fn start(&self) -> usize {
        self.start
    }
    pub fn end(&self) -> usize {
        self.end
    }
    pub fn codec(&self) -> &'static str {
        "utf-8"
    }
    pub fn reason(&self) -> &'static str {
        self.reason
    }

    pub fn native_message(&self) -> String {
        if self.end == self.start + 1 {
            format!(
                "'utf-8' codec can't decode byte 0x{:02x} in position {}: {}",
                self.input[self.start], self.start, self.reason
            )
        } else {
            format!("'utf-8' codec can't decode bytes in position {}-{}: {}", self.start, self.end - 1, self.reason)
        }
    }
}

impl std::fmt::Display for Utf8ReadDecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} is not valid Utf8 text", self.path.display())
    }
}

impl std::error::Error for Utf8ReadDecodeError {}

/// Line-ending translation applied on write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Newline {
    /// Default text mode on Windows: `\n` becomes `\r\n`.
    Windows,
    /// `\n` line ends: written as is (no module writes text this way; Project Motor Racing writes
    /// encoded bytes itself).
    #[cfg_attr(not(test), allow(dead_code))]
    Unix,
}

/// Reads a whole text file.
pub fn read_text(path: &Path, encoding: Encoding) -> io::Result<String> {
    decode_text(&fs::read(path)?, path, encoding)
}

/// The text of a file holding `bytes`, read in text mode (`path` names the file in the
/// error).
pub fn decode_text(bytes: &[u8], path: &Path, encoding: Encoding) -> io::Result<String> {
    let text = decode(bytes, encoding).ok_or_else(|| match encoding {
        Encoding::Ansi => io::Error::new(
            io::ErrorKind::InvalidData,
            AnsiReadDecodeError::from_bytes(bytes, path).expect("undefined Windows-1252 mapping"),
        ),
        Encoding::Utf8 => io::Error::new(
            io::ErrorKind::InvalidData,
            Utf8ReadDecodeError::from_bytes(bytes, path).expect("invalid UTF-8"),
        ),
        _ => invalid_data(path, encoding),
    })?;
    Ok(universal_newlines(&text))
}

/// Writes a whole text file.
pub fn write_text(path: &Path, text: &str, encoding: Encoding, newline: Newline) -> io::Result<()> {
    let translated = match newline {
        Newline::Windows => text.replace('\n', "\r\n"),
        Newline::Unix => text.to_owned(),
    };
    let bytes = encode(&translated, encoding).ok_or_else(|| invalid_data(path, encoding))?;
    fs::write(path, bytes)
}

/// Writes a text file chunk by chunk: the file is truncated first; a chunk that cannot be encoded (`None`: a
/// lone surrogate, or a character the encoding lacks) is an error, and the chunks before it stay in the file.
pub fn write_chunks(
    path: &Path,
    chunks: impl IntoIterator<Item = Option<String>>,
    encoding: Encoding,
    newline: Newline,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    if encoding == Encoding::Utf16 {
        bytes.extend_from_slice(&[0xff, 0xfe]);
    }
    let mut failed = false;
    for chunk in chunks {
        let encoded = chunk.and_then(|text| {
            let translated = match newline {
                Newline::Windows => text.replace('\n', "\r\n"),
                Newline::Unix => text,
            };
            encode_without_mark(&translated, encoding)
        });
        match encoded {
            Some(chunk) => bytes.extend(chunk),
            None => {
                failed = true;
                break;
            }
        }
    }
    // The UTF-16 encoder writes its byte-order mark with the first chunk it encodes.
    if encoding == Encoding::Utf16 && bytes.len() == 2 {
        bytes.clear();
    }
    fs::write(path, bytes)?;
    if failed {
        return Err(invalid_data(path, encoding));
    }
    Ok(())
}

/// Splits text into lines that keep their `\n`.
pub fn lines_with_ends(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Whether one character is Unicode whitespace.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Trims Unicode whitespace from both ends.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

fn invalid_data(path: &Path, encoding: Encoding) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{} is not valid {encoding:?} text", path.display()))
}

fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Decodes bytes; `None` when they do not decode.
pub fn decode(bytes: &[u8], encoding: Encoding) -> Option<String> {
    match encoding {
        Encoding::Ansi => bytes.iter().map(|byte| cp1252_char(*byte)).collect(),
        Encoding::Utf8 => String::from_utf8(bytes.to_vec()).ok(),
        Encoding::Utf8Sig => String::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).to_vec()).ok(),
        Encoding::Utf16 => decode_utf16(bytes),
    }
}

fn encode(text: &str, encoding: Encoding) -> Option<Vec<u8>> {
    match encoding {
        Encoding::Utf16 => {
            let mut bytes = vec![0xff, 0xfe];
            bytes.extend(encode_without_mark(text, encoding)?);
            Some(bytes)
        }
        other => encode_without_mark(text, other),
    }
}

fn encode_without_mark(text: &str, encoding: Encoding) -> Option<Vec<u8>> {
    match encoding {
        Encoding::Ansi => text.chars().map(cp1252_byte).collect(),
        Encoding::Utf8 | Encoding::Utf8Sig => Some(text.as_bytes().to_vec()),
        Encoding::Utf16 => Some(text.encode_utf16().flat_map(u16::to_le_bytes).collect()),
    }
}

fn decode_utf16(bytes: &[u8]) -> Option<String> {
    let (big_endian, body) = match bytes {
        [0xfe, 0xff, rest @ ..] => (true, rest),
        [0xff, 0xfe, rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    if body.len() % 2 != 0 {
        return None;
    }
    let units = body.as_chunks::<2>().0.iter().map(|pair| {
        let pair = [pair[0], pair[1]];
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    });
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

/// Windows-1252 bytes 0x80–0x9F; `None` marks the five undefined bytes.
const CP1252_HIGH: [Option<char>; 32] = [
    Some('\u{20ac}'),
    None,
    Some('\u{201a}'),
    Some('\u{0192}'),
    Some('\u{201e}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02c6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017d}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201c}'),
    Some('\u{201d}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02dc}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203a}'),
    Some('\u{0153}'),
    None,
    Some('\u{017e}'),
    Some('\u{0178}'),
];

fn cp1252_char(byte: u8) -> Option<char> {
    match byte {
        0x80..=0x9f => CP1252_HIGH[usize::from(byte - 0x80)],
        _ => Some(char::from(byte)),
    }
}

fn cp1252_byte(c: char) -> Option<u8> {
    let code = u32::from(c);
    if code < 0x80 || (0xa0..=0xff).contains(&code) {
        return u8::try_from(code).ok();
    }
    let index = CP1252_HIGH.iter().position(|mapped| *mapped == Some(c))?;
    u8::try_from(0x80 + index).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text mode: universal newlines on read, CRLF on write, strict code-page decoding.
    #[test]
    fn windows_text_mode_round_trip() {
        let dir = std::env::temp_dir().join(format!("openrigcue-config-b-text-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        fs::write(&path, b"a\r\nb\rc\n\x80\xe9").unwrap();
        assert_eq!(read_text(&path, Encoding::Ansi).unwrap(), "a\nb\nc\n\u{20ac}\u{e9}");
        write_text(&path, "x\ny\n\u{20ac}", Encoding::Ansi, Newline::Windows).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"x\r\ny\r\n\x80");
        write_text(&path, "x\n", Encoding::Utf8, Newline::Unix).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"x\n");
        fs::write(&path, b"\x81").unwrap();
        assert!(read_text(&path, Encoding::Ansi).is_err());
        assert!(write_text(&path, "\u{3042}", Encoding::Ansi, Newline::Windows).is_err());
    }
}
