//! Text and number handling shared by these listeners: lenient JSON decoding, dict-literal parsing, integer
//! text conversion, rounding to 6 decimals and the whitespace class.

pub mod json;
pub mod literal;

/// Whether one character is whitespace: Unicode whitespace plus the ASCII separators U+001C..U+001F.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Integer from text within the i64 value range: surrounding whitespace, a sign, Unicode decimal digits and
/// single underscores between digits are accepted.
pub fn int_from_str(text: &str) -> Option<i64> {
    openrigcue_config::import::value::parse_py_int(text)
}

/// Rounds a float to 6 decimals (exact decimal rounding of the binary value), then
/// truncates toward zero. `None` for NaN and infinities.
pub fn int_of_round6(x: f64) -> Option<f64> {
    if !x.is_finite() {
        return None;
    }
    if x.abs() >= 1e15 {
        return Some(x.trunc());
    }
    let rounded: f64 = format!("{x:.6}").parse().ok()?;
    Some(rounded.trunc())
}
