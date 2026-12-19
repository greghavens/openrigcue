//! Placing the six speaker buses on an output device's channels, and choosing the device
//! format. The mix is 5.1; openrigcue opens the device with the channel count it is configured
//! for and places the buses in the backend's channel order.

use super::layout::Speaker;

/// The channel order an audio backend expects in interleaved frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelOrder {
    /// ALSA's standard maps, also used by the PulseAudio and PipeWire ALSA plugins:
    /// FL FR RL RR FC LFE (5.1), plus SL SR (7.1).
    Alsa,
    /// WAVE/WASAPI order: FL FR FC LFE BL BR (5.1), plus SL SR (7.1).
    Wave,
}

/// For each device channel, the speaker bus it plays (`None` = silent).
pub type DeviceLayout = Vec<Option<Speaker>>;

/// The speaker buses in their own order, for a six-channel buffer in [`Speaker::ALL`] order.
pub const SPEAKER_ORDER: [Option<Speaker>; 6] = [
    Some(Speaker::FrontLeft),
    Some(Speaker::FrontRight),
    Some(Speaker::Center),
    Some(Speaker::Sub),
    Some(Speaker::RearLeft),
    Some(Speaker::RearRight),
];

/// Device channel counts openrigcue drives, best first: 5.1 (the mix's own layout), 7.1,
/// quad, stereo.
pub const PREFERRED_CHANNELS: [u16; 4] = [6, 8, 4, 2];

/// Where the speaker buses go on a device with `channels` channels in `order`.
///
/// - 6 channels: all six buses.
/// - 8 channels (7.1): the six buses, rear left/right on the back pair, side pair silent.
/// - 4 channels: FL FR RL RR; centre and sub are dropped.
/// - 2 channels: FL FR; the other buses are dropped. The surround check tells users
///   of a stereo device to pick a two-channel profile such as "2 Speakers - Front Left / Right".
///
/// `None` for any other count.
pub fn device_layout(order: ChannelOrder, channels: u16) -> Option<DeviceLayout> {
    use Speaker::*;
    let mut layout = match (channels, order) {
        (2, _) => vec![Some(FrontLeft), Some(FrontRight)],
        (4, _) => vec![Some(FrontLeft), Some(FrontRight), Some(RearLeft), Some(RearRight)],
        (6 | 8, ChannelOrder::Alsa) => {
            vec![Some(FrontLeft), Some(FrontRight), Some(RearLeft), Some(RearRight), Some(Center), Some(Sub)]
        }
        (6 | 8, ChannelOrder::Wave) => SPEAKER_ORDER.to_vec(),
        _ => return None,
    };
    layout.resize(usize::from(channels), None);
    Some(layout)
}

/// Conversion matrix from the completed 5.1 mix into the device format.
/// Rows follow the device's channel order; this is separate from the raw bus map.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputMatrix {
    rows: Vec<[f32; 6]>,
    direct: bool,
    simd: bool,
}

impl OutputMatrix {
    pub fn new(order: ChannelOrder, channels: u16) -> Option<Self> {
        let indices: &[usize] = match (channels, order) {
            (2, _) => &[0, 1],
            (4, _) => &[0, 1, 2, 3],
            (6, ChannelOrder::Alsa) => &[0, 1, 4, 5, 2, 3],
            (8, ChannelOrder::Alsa) => &[0, 1, 6, 7, 2, 3, 4, 5],
            (6, ChannelOrder::Wave) => &[0, 1, 2, 3, 4, 5],
            // The internal 7.1 order places surrounds before backs;
            // the WAVE device order swaps these two pairs.
            (8, ChannelOrder::Wave) => &[0, 1, 2, 3, 6, 7, 4, 5],
            _ => return None,
        };
        Self::with_indices(channels, indices.iter().copied().map(Some))
    }

    /// PulseAudio supplies explicit speaker names, which may be permuted or unknown.
    /// A 5.1 side pair is the surround pair; in 7.1 it is distinct from the back pair.
    pub fn from_positions(positions: &[String]) -> Option<Self> {
        let channels = u16::try_from(positions.len()).ok()?;
        let rear_pair = positions.iter().any(|name| matches!(name.as_str(), "rear-left" | "rear-right"));
        let indices = positions.iter().map(|name| match name.as_str() {
            "front-left" => Some(0),
            "front-right" => Some(1),
            "front-center" if channels >= 6 => Some(2),
            "lfe" if channels >= 6 => Some(3),
            "rear-left" => match channels {
                4 => Some(2),
                6 => Some(4),
                8 => Some(6),
                _ => None,
            },
            "rear-right" => match channels {
                4 => Some(3),
                6 => Some(5),
                8 => Some(7),
                _ => None,
            },
            "side-left" if channels == 8 => Some(4),
            "side-right" if channels == 8 => Some(5),
            "side-left" if !rear_pair && channels == 6 => Some(4),
            "side-right" if !rear_pair && channels == 6 => Some(5),
            "side-left" if !rear_pair && channels == 4 => Some(2),
            "side-right" if !rear_pair && channels == 4 => Some(3),
            _ => None,
        });
        Self::with_indices(channels, indices)
    }

    fn with_indices(channels: u16, indices: impl Iterator<Item = Option<usize>>) -> Option<Self> {
        let center = f32::from_bits(0x3f35_0481); // 0.7071
        let side = f32::from_bits(0x3f61_ff2e); // 0.8828
        let back = f32::from_bits(0x3ef0_7c85); // 0.4697
        let mut rows = vec![[0.0; 6]; usize::from(channels)];
        match channels {
            2 => {
                rows[0] = [1.0, 0.0, center, 0.0, center, 0.0];
                rows[1] = [0.0, 1.0, center, 0.0, 0.0, center];
            }
            4 => {
                rows[0] = [1.0, 0.0, center, 0.0, 0.0, 0.0];
                rows[1] = [0.0, 1.0, center, 0.0, 0.0, 0.0];
                rows[2][4] = 1.0;
                rows[3][5] = 1.0;
            }
            6 => {
                for (index, row) in rows.iter_mut().enumerate() {
                    row[index] = 1.0;
                }
            }
            8 => {
                for (index, row) in rows.iter_mut().take(4).enumerate() {
                    row[index] = 1.0;
                }
                rows[4][4] = side;
                rows[5][5] = side;
                rows[6][4] = back;
                rows[7][5] = back;
            }
            _ => return None,
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        let simd = std::is_x86_feature_detected!("sse3");
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        let simd = false;
        Some(Self {
            rows: indices.map(|index| index.and_then(|index| rows.get(index)).copied().unwrap_or([0.0; 6])).collect(),
            direct: channels == 6,
            simd,
        })
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn write(&self, buses: &[f64; 6], output: &mut [f32]) {
        for (sample, row) in output.iter_mut().zip(&self.rows) {
            if self.direct {
                // Equal layouts: copy the diagonal channels.
                *sample = row.iter().position(|&gain| gain == 1.0).map_or(0.0, |index| buses[index] as f32);
            } else {
                let p: [f32; 6] = std::array::from_fn(|index| buses[index] as f32 * row[index]);
                *sample = if self.simd {
                    // Summation order of the six inputs: the high and low four-lane
                    // vectors, then horizontal pairs, then the cleared output.
                    ((p[0] + p[4]) + (p[1] + p[5])) + (p[2] + p[3]) + 0.0
                } else {
                    p.into_iter().rev().reduce(|sum, value| sum + value).unwrap()
                };
            }
        }
    }
}

/// One output format a device offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOption {
    pub channels: u16,
    pub min_rate: u32,
    pub max_rate: u32,
    /// Preference of the sample format (lower is better); `None` when openrigcue cannot write it.
    pub format_rank: Option<u8>,
}

/// The chosen format: index into the offered options, channel count and sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatChoice {
    pub index: usize,
    pub channels: u16,
    pub rate: u32,
}

/// Pick the device format: `configured` (the channel count the device is configured for, when
/// known) if the device offers it in a usable sample format, else the first channel count of
/// [`PREFERRED_CHANNELS`] it offers; among the options of that count, one that runs at
/// `wanted_rate` if any (best sample format first), else the best sample format at its rate
/// nearest to `wanted_rate`.
pub fn choose_format(options: &[FormatOption], wanted_rate: u32, configured: Option<u16>) -> Option<FormatChoice> {
    let counts = configured.into_iter().filter(|c| device_layout(ChannelOrder::Wave, *c).is_some());
    counts.chain(PREFERRED_CHANNELS).find_map(|channels| {
        let usable = || {
            options
                .iter()
                .enumerate()
                .filter(move |(_, o)| o.channels == channels)
                .filter_map(|(i, o)| o.format_rank.map(|rank| (i, o, rank)))
        };
        let at_rate = usable()
            .filter(|(_, o, _)| (o.min_rate..=o.max_rate).contains(&wanted_rate))
            .min_by_key(|(_, _, rank)| *rank);
        let (index, option, _) = at_rate.or_else(|| usable().min_by_key(|(_, _, rank)| *rank))?;
        Some(FormatChoice { index, channels, rate: wanted_rate.clamp(option.min_rate, option.max_rate) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Speaker::*;

    #[test]
    fn alsa_51_puts_center_and_sub_last() {
        assert_eq!(
            device_layout(ChannelOrder::Alsa, 6).unwrap(),
            [Some(FrontLeft), Some(FrontRight), Some(RearLeft), Some(RearRight), Some(Center), Some(Sub)]
        );
        assert_eq!(device_layout(ChannelOrder::Wave, 6).unwrap(), SPEAKER_ORDER.to_vec());
    }
}
