//! LED strip segments driven by the Intellibox: rpm and speed bars, flag colours, spotter warnings, with the
//! per-segment blink state, and the colour encoding sent to the strip.

use super::numeric::{map_clamped, DivisionByZero};
use openrigcue_model::{
    native_value::{BigInt, LegacyValue},
    python_compare::native_equal,
    Telemetry,
};

/// Byte order of the strip (`LED.model`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LedByteOrder {
    #[default]
    Rgb,
    Grb,
}

impl LedByteOrder {
    /// The order a model name selects (`RGB` when the setting is missing): `'RGB'` and `'GRB'`;
    /// any other model has no colour word (`None`).
    pub fn from_model(model: &str) -> Option<LedByteOrder> {
        match model {
            "RGB" => Some(LedByteOrder::Rgb),
            "GRB" => Some(LedByteOrder::Grb),
            _ => None,
        }
    }
}

/// The named colours the segment logic uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedColor {
    Black,
    Red,
    Green,
    Blue,
    White,
    Yellow,
    Orange3,
    Gray17,
}

impl NamedColor {
    /// The colour's RGB value.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            NamedColor::Black => [0, 0, 0],
            NamedColor::Red => [255, 0, 0],
            NamedColor::Green => [0, 128, 0],
            NamedColor::Blue => [0, 0, 255],
            NamedColor::White => [255, 255, 255],
            NamedColor::Yellow => [255, 255, 0],
            NamedColor::Orange3 => [205, 133, 0],
            NamedColor::Gray17 => [43, 43, 43],
        }
    }
}

/// The 24-bit colour word sent to the strip: the three bytes (r, g, b), or
/// (g, r, b) for GRB strips, most significant first.
pub fn color_word(rgb: [u8; 3], order: LedByteOrder) -> u32 {
    let [r, g, b] = rgb;
    let (first, second) = match order {
        LedByteOrder::Rgb => (r, g),
        LedByteOrder::Grb => (g, r),
    };
    u32::from(first) << 16 | u32::from(second) << 8 | u32::from(b)
}

/// `LED.segmentN_type` codes (including `SO`, which the segment
/// logic treats like "Always On").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentType {
    /// `R`
    Rpm,
    /// `S`
    Speed,
    /// `F`
    Flag,
    /// `RF`: rpm, flag colours while a flag is out.
    RpmOrFlag,
    /// `SF`
    SpeedOrFlag,
    /// `SR`
    SpotterRight,
    /// `SL`
    SpotterLeft,
    /// `SRF`: spotter right while it is active, flag otherwise.
    SpotterRightOrFlag,
    /// `SLF`
    SpotterLeftOrFlag,
    /// `O`
    Off,
    /// `SO`
    SolidAlwaysOn,
    /// Any other code: no colours are filled in and the Intellibox frame then fails.
    Unknown,
}

impl SegmentType {
    pub fn from_code(code: &str) -> Self {
        match code {
            "R" => SegmentType::Rpm,
            "S" => SegmentType::Speed,
            "F" => SegmentType::Flag,
            "RF" => SegmentType::RpmOrFlag,
            "SF" => SegmentType::SpeedOrFlag,
            "SR" => SegmentType::SpotterRight,
            "SL" => SegmentType::SpotterLeft,
            "SRF" => SegmentType::SpotterRightOrFlag,
            "SLF" => SegmentType::SpotterLeftOrFlag,
            "O" => SegmentType::Off,
            "SO" => SegmentType::SolidAlwaysOn,
            _ => SegmentType::Unknown,
        }
    }
}

/// One `segmentN_*` group of the `LED` config section (positions are the 1-based UI values).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentConfig {
    pub start: i64,
    pub end: i64,
    pub kind: SegmentType,
    /// `segmentN_color`, the "Always On" colour.
    pub always_on: [u8; 3],
}

/// The `LED` config section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LedConfig {
    pub segment_count: i64,
    pub led_count: i64,
    pub brightness: i64,
    /// The order of the named colours (cached at start and when the Hardware page changes the model);
    /// `None` for a model without a colour word.
    pub byte_order: Option<LedByteOrder>,
    /// The order of the "Always On" colour: it is computed on every frame,
    /// so it follows the current `LED.model`; `None` likewise.
    pub always_on_order: Option<LedByteOrder>,
    pub segments: [SegmentConfig; 4],
}

/// Raw required values consumed by the segment logic, before typed defaults. Every count and
/// position is an arbitrary-precision integer; it is narrowed only where the
/// Intellibox packer range-checks it.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeLedSettings {
    pub segment_count: Result<BigInt, NativeLedError>,
    /// Read only after a combined type resolves to the Flag branch.
    pub led_count: Result<BigInt, NativeLedError>,
    /// Required colour and model reads, consumed only by Always On/SO: the colour word
    /// (`None` for a model other than RGB/GRB).
    pub always_on: [Result<ColorValue, NativeLedError>; 4],
    pub segments: [NativeSegmentSettings; 4],
    /// Unconverted values compared to detect a segment change, including hidden segments.
    pub ranges: NativeSegmentRanges,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeSegmentRanges {
    pub values: [Result<LegacyValue, NativeLedError>; 8],
    /// `LED.segmentN_start` / `segmentN_end` as integers, still 1-based.
    pub positions: [Result<BigInt, NativeLedError>; 8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSegmentSettings {
    pub start: Result<BigInt, NativeLedError>,
    pub end: Result<BigInt, NativeLedError>,
    pub kind: Result<SegmentType, NativeLedError>,
}

impl NativeSegmentRanges {
    pub fn from_positions(positions: [i64; 8]) -> Self {
        Self { values: positions.map(|value| Ok(LegacyValue::Int(value))), positions: positions.map(|v| Ok(v.into())) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct NativeLedError {
    pub class: &'static str,
    pub message: String,
}

impl NativeLedError {
    /// A `Class: message` error of the shared raw-value operations.
    pub fn operation(error: String) -> Self {
        let error = super::values::operation(error);
        NativeLedError { class: error.class, message: error.message }
    }
}

/// One colour of a segment: the colour word, or null where there is none
/// (a model other than RGB/GRB). The Intellibox packer then fails on the null.
pub type ColorValue = Option<BigInt>;

/// The sidebar LED switch: compared with 2 and 0, anything else is "auto".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedMode {
    Off,
    Auto,
    AlwaysOn,
}

impl LedMode {
    pub fn from_status(status: i64) -> Self {
        match status {
            2 => LedMode::AlwaysOn,
            0 => LedMode::Off,
            _ => LedMode::Auto,
        }
    }
}

/// Per-frame inputs of the segment logic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LedInputs {
    pub rpm: f64,
    pub max_rpm: f64,
    pub shift_light: bool,
    pub speed_kmh: f64,
    pub max_speed_kmh: f64,
    /// Normalized flag code from telemetry.
    pub flag: f64,
    pub spotter_left: f64,
    pub spotter_right: f64,
    pub mode: LedMode,
    /// The hardware page's tach test is running (it blanks the strip).
    pub tach_test: bool,
}

/// What one segment shows: its range, how many LEDs to light, and the two alternating colours
/// (integers of any width).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SegmentFrame {
    pub start: BigInt,
    pub end: BigInt,
    pub lit: BigInt,
    /// `(even_color, odd_color)`; `None` for an unknown segment type, which has no
    /// colours (reading them is an error).
    pub colors: Option<(ColorValue, ColorValue)>,
}

impl SegmentFrame {
    /// A frame of colour words (the typed carriers of the UI and tests).
    pub fn words(start: i64, end: i64, lit: i64, colors: Option<(u32, u32)>) -> Self {
        SegmentFrame {
            start: start.into(),
            end: end.into(),
            lit: lit.into(),
            colors: colors.map(|(even, odd)| (Some(even.into()), Some(odd.into()))),
        }
    }
}

/// Blink phase of one segment (toggled on every auto frame).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Blink {
    on: bool,
}

/// Why a segment frame could not be computed (the Intellibox cycle is skipped).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LedError {
    #[error(transparent)]
    Native(#[from] NativeLedError),
    #[error("max speed is zero")]
    ZeroMaxSpeed,
    #[error("speed bar is not a finite number")]
    NotFinite,
}

impl From<DivisionByZero> for LedError {
    fn from(_: DivisionByZero) -> Self {
        LedError::ZeroMaxSpeed
    }
}

/// Segment state across frames.
#[derive(Debug, Clone, Default)]
pub struct LedStrip {
    blink: [Blink; 4],
}

/// Colour pair used by the flag segment for a flag code. `is(code)` tests whether the passed
/// value equals the integer code (raw-value equality).
fn flag_colors(is_code: &dyn Fn(i64) -> bool, blink_on: bool) -> (NamedColor, NamedColor) {
    use NamedColor::*;
    let is = |codes: &[i64]| codes.iter().any(|c| is_code(*c));
    let blinking = |lit: NamedColor| if blink_on { (lit, Black) } else { (Black, lit) };
    if is(&[0]) {
        (Black, Black)
    } else if is(&[1]) {
        (Green, Green)
    } else if is(&[2]) {
        (Blue, Blue)
    } else if is(&[3]) {
        (White, White)
    } else if is(&[5]) {
        (Red, Red)
    } else if is(&[6, 36, 21]) {
        (Yellow, Yellow)
    } else if is(&[7]) {
        (Yellow, Black)
    } else if is(&[8]) {
        (White, Gray17)
    } else if is(&[9]) {
        (Orange3, Gray17)
    } else if is(&[10, 30, 35]) {
        (Black, Red)
    } else if is(&[11]) {
        blinking(White)
    } else if is(&[12, 22]) {
        blinking(Green)
    } else if is(&[13, 34]) {
        blinking(Yellow)
    } else if is(&[14, 20]) {
        blinking(Red)
    } else if is(&[15]) {
        (Green, Yellow)
    } else {
        (Black, Black)
    }
}

/// The flag and spotter arguments: the passed telemetry values, compared with integer constants by raw-value
/// equality, or the typed projections.
struct Signals<'a> {
    inputs: &'a LedInputs,
    telemetry: Option<&'a Telemetry>,
}

impl Signals<'_> {
    fn value(&self, key: &str, projection: f64) -> LegacyValue {
        match self.telemetry {
            Some(telemetry) => super::values::channel(telemetry, key, projection),
            None => LegacyValue::Float(projection),
        }
    }
    fn flag_is(&self, code: i64) -> bool {
        native_equal(&self.value("flag", self.inputs.flag), &LegacyValue::Int(code))
    }
    fn active(&self, key: &str, projection: f64) -> bool {
        !native_equal(&self.value(key, projection), &LegacyValue::Int(0))
    }
    fn spotter_left(&self) -> bool {
        self.active("spotter_left", self.inputs.spotter_left)
    }
    fn spotter_right(&self) -> bool {
        self.active("spotter_right", self.inputs.spotter_right)
    }
}

/// Resolve the combined types: `RF`/`SF` show the flag while one is out, `SRF`/`SLF` show the spotter while
/// it is active and the flag otherwise.
fn effective_type(kind: SegmentType, signals: &Signals<'_>) -> SegmentType {
    let flag = || !signals.flag_is(0);
    match kind {
        SegmentType::RpmOrFlag if flag() => SegmentType::Flag,
        SegmentType::RpmOrFlag => SegmentType::Rpm,
        SegmentType::SpeedOrFlag if flag() => SegmentType::Flag,
        SegmentType::SpeedOrFlag => SegmentType::Speed,
        SegmentType::SpotterRightOrFlag if signals.spotter_right() => SegmentType::SpotterRight,
        SegmentType::SpotterLeftOrFlag if signals.spotter_left() => SegmentType::SpotterLeft,
        SegmentType::SpotterRightOrFlag | SegmentType::SpotterLeftOrFlag => SegmentType::Flag,
        other => other,
    }
}

/// The rescale works in doubles: an integer bound beyond binary64 is an overflow error.
fn bound(value: &BigInt) -> Result<f64, NativeLedError> {
    LegacyValue::from_integer(value.clone()).py_as_double().map_err(NativeLedError::operation)
}

/// The rpm bar length: rpm rescaled from `0..max_rpm` to `start..end`, truncated, minus `start`; 0 when
/// any step fails (including a bound beyond a double).
fn rpm_bar(rpm: &LegacyValue, maximum: &LegacyValue, start: &BigInt, end: &BigInt) -> BigInt {
    let integer =
        |value: &LegacyValue| value.py_integer().and_then(|value| LegacyValue::from_integer(value).py_as_double()).ok();
    let bar = (|| {
        let (rpm, maximum) = (integer(rpm)?, integer(maximum)?);
        let (low, high) = (bound(start).ok()?, bound(end).ok()?);
        LegacyValue::Float(map_clamped(rpm, 0.0, maximum, low, high)).py_integer().ok()
    })();
    bar.map_or_else(|| BigInt::from(0), |bar| bar - start)
}

/// The speed bar length: speed rescaled from `0..max_speed` to `start..end`, rounded, minus `start`;
/// a NaN or infinite rescale is an error.
fn speed_bar(speed: f64, maximum: f64, start: &BigInt, end: &BigInt) -> Result<BigInt, LedError> {
    let bar = map_clamped(speed, 0.0, maximum, bound(start)?, bound(end)?);
    if !bar.is_finite() {
        return Err(LedError::NotFinite);
    }
    let rounded = LegacyValue::Float(bar.round_ties_even()).py_integer().map_err(NativeLedError::operation)?;
    Ok(rounded - start)
}

impl LedStrip {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shared-channel calls convert text/bytes to integers inside the RPM branch, where a failure gives 0.
    pub(crate) fn segment_frame_for_telemetry(
        &mut self,
        segment: usize,
        config: &LedConfig,
        inputs: &LedInputs,
        telemetry: &Telemetry,
        native: Option<&NativeLedSettings>,
    ) -> Result<SegmentFrame, LedError> {
        self.segment_frame_impl(segment, config, inputs, Some(telemetry), native)
    }

    /// What segment `segment` (1..=4) shows this frame.
    pub fn segment_frame(
        &mut self,
        segment: usize,
        config: &LedConfig,
        inputs: &LedInputs,
    ) -> Result<SegmentFrame, LedError> {
        self.segment_frame_impl(segment, config, inputs, None, None)
    }

    pub fn segment_frame_native(
        &mut self,
        segment: usize,
        config: &LedConfig,
        inputs: &LedInputs,
        native: &NativeLedSettings,
    ) -> Result<SegmentFrame, LedError> {
        self.segment_frame_impl(segment, config, inputs, None, Some(native))
    }

    fn segment_frame_impl(
        &mut self,
        segment: usize,
        config: &LedConfig,
        inputs: &LedInputs,
        telemetry: Option<&Telemetry>,
        native: Option<&NativeLedSettings>,
    ) -> Result<SegmentFrame, LedError> {
        let segment_config = &config.segments[segment - 1];
        let signals = Signals { inputs, telemetry };
        let word = |c: NamedColor| config.byte_order.map(|order| BigInt::from(color_word(c.rgb(), order)));
        let pair = |even: NamedColor, odd: NamedColor| Some((word(even), word(odd)));
        let always_on = || -> Result<Option<(ColorValue, ColorValue)>, LedError> {
            let color = match native {
                Some(native) => native.always_on[segment - 1].clone()?,
                None => config.always_on_order.map(|order| BigInt::from(color_word(segment_config.always_on, order))),
            };
            Ok(Some((color.clone(), color)))
        };
        let count = match native {
            Some(native) => native.segment_count.clone()?,
            None => config.segment_count.into(),
        };
        if BigInt::from(segment) > count || inputs.tach_test {
            return Ok(SegmentFrame {
                start: 151.into(),
                end: 152.into(),
                lit: 0.into(),
                colors: pair(NamedColor::Black, NamedColor::Black),
            });
        }
        let (start, end, kind) = match native {
            Some(native) => {
                let native = &native.segments[segment - 1];
                (native.start.clone()?, native.end.clone()?, native.kind.clone()?)
            }
            None => (segment_config.start.into(), segment_config.end.into(), segment_config.kind),
        };
        let whole = &end - &start;
        match inputs.mode {
            LedMode::AlwaysOn => {
                return Ok(SegmentFrame { start, end, lit: whole, colors: always_on()? });
            }
            LedMode::Off => {
                return Ok(SegmentFrame { start, end, lit: whole, colors: pair(NamedColor::Black, NamedColor::Black) })
            }
            LedMode::Auto => {}
        }
        let blink_on = self.blink[segment - 1].on;
        let (lit, colors) = match effective_type(kind, &signals) {
            SegmentType::Rpm => {
                let lit = if inputs.shift_light && blink_on {
                    0.into()
                } else {
                    rpm_bar(&signals.value("rpm", inputs.rpm), &signals.value("max_rpm", inputs.max_rpm), &start, &end)
                };
                (lit, pair(NamedColor::Red, NamedColor::Red))
            }
            SegmentType::Speed => {
                let number = |key, fallback| -> Result<f64, LedError> {
                    signals.value(key, fallback).py_as_double().map_err(|e| NativeLedError::operation(e).into())
                };
                let speed = number("speed_kmh", inputs.speed_kmh)?;
                let maximum = number("max_speed_kmh", inputs.max_speed_kmh)?;
                (speed_bar(speed, maximum, &start, &end)?, pair(NamedColor::Blue, NamedColor::Blue))
            }
            SegmentType::Flag => {
                let count = match native {
                    Some(native) => native.led_count.clone()?,
                    None => config.led_count.into(),
                };
                let (even, odd) = flag_colors(&|code| signals.flag_is(code), blink_on);
                (count, pair(even, odd))
            }
            SegmentType::Off => (whole, pair(NamedColor::Black, NamedColor::Black)),
            SegmentType::SolidAlwaysOn => (whole, always_on()?),
            SegmentType::SpotterLeft => {
                let (even, odd) = spotter_colors(signals.spotter_left());
                (whole, pair(even, odd))
            }
            SegmentType::SpotterRight => {
                let (even, odd) = spotter_colors(signals.spotter_right());
                (whole, pair(even, odd))
            }
            _ => (0.into(), None),
        };
        self.blink[segment - 1].on = !blink_on;
        Ok(SegmentFrame { start, end, lit, colors })
    }
}

/// Spotter segment colours: yellow/orange alternating while the spotter is active, dark otherwise.
fn spotter_colors(active: bool) -> (NamedColor, NamedColor) {
    if active {
        (NamedColor::Yellow, NamedColor::Orange3)
    } else {
        (NamedColor::Black, NamedColor::Black)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(even: u32, odd: u32) -> Option<(ColorValue, ColorValue)> {
        Some((Some(even.into()), Some(odd.into())))
    }

    fn segment(kind: SegmentType, start: i64, end: i64) -> SegmentConfig {
        SegmentConfig { start, end, kind, always_on: [255, 0, 0] }
    }

    fn config() -> LedConfig {
        LedConfig {
            segment_count: 3,
            led_count: 150,
            brightness: 100,
            byte_order: Some(LedByteOrder::Rgb),
            always_on_order: Some(LedByteOrder::Rgb),
            segments: [
                segment(SegmentType::Rpm, 1, 50),
                segment(SegmentType::Speed, 51, 100),
                segment(SegmentType::Flag, 101, 125),
                segment(SegmentType::Flag, 126, 150),
            ],
        }
    }

    fn inputs() -> LedInputs {
        LedInputs {
            rpm: 4000.0,
            max_rpm: 8000.0,
            shift_light: false,
            speed_kmh: 75.0,
            max_speed_kmh: 150.0,
            flag: 0.0,
            spotter_left: 0.0,
            spotter_right: 0.0,
            mode: LedMode::Auto,
            tach_test: false,
        }
    }

    #[test]
    fn rpm_and_speed_bars() {
        let mut strip = LedStrip::new();
        let rpm = strip.segment_frame(1, &config(), &inputs()).unwrap();
        // 4000 of 0..8000 in 1..50 is 25.5, truncated to 25; minus 1 = 24
        assert_eq!(rpm, SegmentFrame::words(1, 50, 24, Some((0xFF0000, 0xFF0000))));
        let speed = strip.segment_frame(2, &config(), &inputs()).unwrap();
        // 75 of 0..150 in 51..100 is 75.5, rounded to 76; minus 51
        assert_eq!(speed.lit, BigInt::from(25));
        assert_eq!(speed.colors, words(0x0000FF, 0x0000FF));
        let mut i = inputs();
        i.max_rpm = 0.0;
        assert_eq!(strip.segment_frame(1, &config(), &i).unwrap().lit, BigInt::from(49));
        i.max_speed_kmh = 0.0;
        assert_eq!(strip.segment_frame(2, &config(), &i).unwrap().lit, BigInt::from(49));
    }

    /// The flag table, including the blinking codes and the whole-strip LED count.
    #[test]
    fn flag_colours() {
        let mut strip = LedStrip::new();
        let mut i = inputs();
        let mut colors = |flag: f64, strip: &mut LedStrip| {
            i.flag = flag;
            strip.segment_frame(3, &config(), &i).unwrap()
        };
        let green = colors(1.0, &mut strip);
        assert_eq!(green.lit, BigInt::from(150));
        assert_eq!(green.colors, words(0x008000, 0x008000));
        assert_eq!(colors(36.0, &mut strip).colors, words(0xFFFF00, 0xFFFF00));
        assert_eq!(colors(9.0, &mut strip).colors, words(0xCD8500, 0x2B2B2B));
        assert_eq!(colors(35.0, &mut strip).colors, words(0x000000, 0xFF0000));
        assert_eq!(colors(4.0, &mut strip).colors, words(0, 0));
        // Blinking white: the phase toggles on every auto frame of this segment.
        let mut strip = LedStrip::new();
        assert_eq!(colors(11.0, &mut strip).colors, words(0x000000, 0xFFFFFF));
        assert_eq!(colors(11.0, &mut strip).colors, words(0xFFFFFF, 0x000000));
        assert_eq!(colors(20.0, &mut strip).colors, words(0x000000, 0xFF0000));
        assert_eq!(colors(15.0, &mut strip).colors, words(0x008000, 0xFFFF00));
    }
}
