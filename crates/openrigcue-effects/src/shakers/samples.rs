//! Shaker samples: the folder/number scheme, the built-in sounds (the default,
//! [`SampleSource::BuiltIn`]) and, as an option, importing the user's SRS sound files from their
//! installation or installer ([`SampleSource::SrsImport`]).

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use super::native_mono::Format as NativeFormat;
use super::nsis::{NsisArchive, NsisError};
use super::synth::synthesize;

mod vorbis_window;

/// A sub-folder of a `sounds` directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleFolder {
    Suspension,
    Transmission,
    Afterburner,
    CannonFiring,
    MissileFiring,
    Canopy,
    LandingGear,
    Turbulence,
}

impl SampleFolder {
    pub fn dir_name(self) -> &'static str {
        match self {
            SampleFolder::Suspension => "suspension",
            SampleFolder::Transmission => "transmission",
            SampleFolder::Afterburner => "afterburner",
            SampleFolder::CannonFiring => "cannon_firing",
            SampleFolder::MissileFiring => "missile_firing",
            SampleFolder::Canopy => "canopy",
            SampleFolder::LandingGear => "landing_gear",
            SampleFolder::Turbulence => "turbulence",
        }
    }
}

/// `sounds/<folder>/<index>.ogg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SampleKey {
    pub folder: SampleFolder,
    pub index: u8,
}

impl SampleKey {
    pub const fn new(folder: SampleFolder, index: u8) -> SampleKey {
        SampleKey { folder, index }
    }

    /// Every sample the shaker engine can play.
    pub const PLAYED: [SampleKey; 14] = [
        SampleKey::new(SampleFolder::Suspension, 0),
        SampleKey::new(SampleFolder::Suspension, 1),
        SampleKey::new(SampleFolder::Suspension, 2),
        SampleKey::new(SampleFolder::Suspension, 3),
        SampleKey::new(SampleFolder::Suspension, 4),
        SampleKey::new(SampleFolder::Suspension, 5),
        SampleKey::new(SampleFolder::Suspension, 6),
        SampleKey::new(SampleFolder::Transmission, 1),
        SampleKey::new(SampleFolder::Afterburner, 0),
        SampleKey::new(SampleFolder::CannonFiring, 0),
        SampleKey::new(SampleFolder::MissileFiring, 0),
        SampleKey::new(SampleFolder::Canopy, 0),
        SampleKey::new(SampleFolder::LandingGear, 0),
        SampleKey::new(SampleFolder::Turbulence, 0),
    ];

    /// Path below the `sounds` directory (`file_extension` is `.ogg`).
    pub fn relative_path(self) -> String {
        format!("{}/{}.ogg", self.folder.dir_name(), self.index)
    }
}

/// Decoded PCM.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub rate: u32,
    pub channels: u16,
    /// Interleaved, nominally -1..1. Six-channel data is in speaker order
    /// (FL, FR, C, LFE, RL, RR, as [`super::layout::Speaker::ALL`]), the order of WAV files.
    /// Eight-channel data additionally follows WAVE order: FL, FR, C, LFE, BL, BR, SL, SR.
    pub data: Vec<f32>,
}

/// For each speaker of [`super::layout::Speaker::ALL`], its channel in a six-channel Vorbis
/// stream, whose order is FL, C, FR, RL, RR, LFE (Vorbis I specification, section 4.3.9).
const VORBIS_51_CHANNEL_OF_SPEAKER: [usize; 6] = [0, 2, 1, 5, 3, 4];
/// The eight-channel permutation from Vorbis order to WAVE order.
const VORBIS_71_CHANNEL_OF_SPEAKER: [usize; 8] = [0, 2, 1, 7, 5, 6, 3, 4];

/// Reorder the six/eight-channel Vorbis layouts into speaker order.
fn vorbis_to_speaker_order(channels: u16, data: Vec<f32>) -> Vec<f32> {
    match channels {
        6 => data.as_chunks::<6>().0.iter().flat_map(|frame| VORBIS_51_CHANNEL_OF_SPEAKER.map(|c| frame[c])).collect(),
        8 => data.as_chunks::<8>().0.iter().flat_map(|frame| VORBIS_71_CHANNEL_OF_SPEAKER.map(|c| frame[c])).collect(),
        _ => data,
    }
}

impl Sample {
    pub fn frames(&self) -> usize {
        self.data.len() / usize::from(self.channels.max(1))
    }
}

#[derive(Debug, Error)]
pub enum SampleError {
    #[error("cannot read {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("installer: {0}")]
    Installer(#[from] NsisError),
    #[error("Ogg Vorbis decoding failed: {0}")]
    Vorbis(String),
    #[error("WAV decoding failed: {0}")]
    Wav(String),
    #[error("{0} has no audio")]
    Empty(String),
}

/// Where a sample of the bank came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleOrigin {
    Imported,
    Synthesized,
}

/// Which sounds the shakers play.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SampleSource {
    /// OpenRigCue's built-in sounds ([`super::synth`]), the default.
    #[default]
    BuiltIn,
    /// The user's own SRS recordings, read from an SRS install directory, its `sounds`
    /// directory or the SRS installer; a sample that cannot be read keeps its built-in sound.
    SrsImport(PathBuf),
}

/// The samples the mixer plays.
#[derive(Debug, Clone)]
pub struct SampleBank {
    samples: HashMap<SampleKey, (Arc<Sample>, SampleOrigin)>,
    source_formats: HashMap<SampleKey, NativeFormat>,
    /// A stream shorter than its advertised length keeps that length but has a shorter loop region.
    loop_frames: HashMap<SampleKey, usize>,
    /// A Sound loop starting after frame 0 (a WAV smpl loop).
    loop_starts: HashMap<SampleKey, usize>,
}

impl SampleBank {
    /// The built-in samples only.
    pub fn synthesized() -> SampleBank {
        let samples = SampleKey::PLAYED
            .into_iter()
            .filter_map(|k| synthesize(k).map(|s| (k, (Arc::new(s), SampleOrigin::Synthesized))))
            .collect();
        SampleBank { samples, source_formats: HashMap::new(), loop_frames: HashMap::new(), loop_starts: HashMap::new() }
    }

    /// The bank for `source`. An import that cannot open its path at all gives the built-in
    /// bank; the list says what was not imported and why (`None`: the whole source).
    pub fn load(source: &SampleSource) -> (SampleBank, Vec<(Option<SampleKey>, SampleError)>) {
        match source {
            SampleSource::BuiltIn => (SampleBank::synthesized(), Vec::new()),
            SampleSource::SrsImport(path) => match SampleBank::import(path) {
                Ok((bank, failures)) => (bank, failures.into_iter().map(|(k, e)| (Some(k), e)).collect()),
                Err(e) => (SampleBank::synthesized(), vec![(None, e)]),
            },
        }
    }

    /// Import the user's SRS samples from `path`: an SRS install directory (holding `sounds/`), its
    /// `sounds` directory, or the SRS installer executable. Samples that cannot be found or
    /// decoded keep their built-in replacement; the error list says why.
    pub fn import(path: &Path) -> Result<(SampleBank, Vec<(SampleKey, SampleError)>), SampleError> {
        let source = Source::open(path)?;
        let mut bank = SampleBank::synthesized();
        let mut failures = Vec::new();
        for key in SampleKey::PLAYED {
            match source.read(key).and_then(|bytes| {
                let format = source_format(&bytes);
                decode_with_region(&bytes, &key.relative_path())
                    .map(|(sample, loop_frames, loop_start)| (sample, format, loop_frames, loop_start))
            }) {
                Ok((sample, format, loop_frames, loop_start)) => {
                    if let Some(frames) = loop_frames {
                        bank.loop_frames.insert(key, frames);
                    }
                    if loop_start != 0 {
                        bank.loop_starts.insert(key, loop_start);
                    }
                    if let Some(format) = format {
                        bank.source_formats.insert(key, format);
                    }
                    bank.samples.insert(key, (Arc::new(sample), SampleOrigin::Imported));
                }
                Err(e) => failures.push((key, e)),
            }
        }
        Ok((bank, failures))
    }

    pub fn get(&self, key: SampleKey) -> Option<Arc<Sample>> {
        self.samples.get(&key).map(|(s, _)| Arc::clone(s))
    }

    pub(super) fn source_format(&self, key: SampleKey) -> Option<NativeFormat> {
        self.source_formats.get(&key).copied()
    }

    pub(super) fn loop_frames(&self, key: SampleKey) -> Option<usize> {
        self.loop_frames.get(&key).copied()
    }

    pub(super) fn loop_start(&self, key: SampleKey) -> usize {
        self.loop_starts.get(&key).copied().unwrap_or(0)
    }

    pub fn origin(&self, key: SampleKey) -> Option<SampleOrigin> {
        self.samples.get(&key).map(|(_, o)| *o)
    }
}

impl Default for SampleBank {
    /// The built-in sounds.
    fn default() -> SampleBank {
        SampleBank::synthesized()
    }
}

/// Where imported samples are read from.
pub(super) enum Source {
    Sounds(PathBuf),
    /// The installer, opened once.
    Installer(NsisArchive),
}

impl Source {
    /// `path`: the installer, an install directory holding `sounds/`, or the `sounds` directory.
    pub(super) fn open(path: &Path) -> Result<Source, SampleError> {
        if path.is_file() {
            let bytes = std::fs::read(path).map_err(|e| SampleError::Io(path.to_path_buf(), e))?;
            return Ok(Source::Installer(NsisArchive::open(bytes)?));
        }
        let nested = path.join("sounds");
        Ok(Source::Sounds(if nested.is_dir() { nested } else { path.to_path_buf() }))
    }

    fn read(&self, key: SampleKey) -> Result<Vec<u8>, SampleError> {
        self.read_file(&[key.folder.dir_name(), &format!("{}.ogg", key.index)])
    }

    /// The file at `parts` below the `sounds` directory (e.g. `["engine", "Vehicles.bank"]`).
    pub(super) fn read_file(&self, parts: &[&str]) -> Result<Vec<u8>, SampleError> {
        match self {
            Source::Sounds(dir) => {
                let file = parts.iter().fold(dir.clone(), |p, part| p.join(part));
                std::fs::read(&file).map_err(|e| SampleError::Io(file, e))
            }
            Source::Installer(archive) => Ok(archive.read(&format!("sounds/{}", parts.join("/")))?),
        }
    }
}

/// The sample format a file had, kept for the resampler kernels.
/// Ogg decodes to PCM16. Integer PCM8/24/32 use the generic kernel;
/// PCM16 and float32 use their CPU-specific kernels.
fn source_format(bytes: &[u8]) -> Option<NativeFormat> {
    if bytes.starts_with(b"OggS") {
        return Some(NativeFormat::Pcm16);
    }
    // The format the chunk walk settles on (the last "fmt " chunk read).
    let (_, canonical) = fmod_wav(bytes).ok()?.normalized(bytes);
    let reader = hound::WavReader::new(Cursor::new(canonical)).ok()?;
    match (reader.spec().sample_format, reader.spec().bits_per_sample) {
        (hound::SampleFormat::Int, 16) => Some(NativeFormat::Pcm16),
        (hound::SampleFormat::Int, 8 | 24 | 32) => Some(NativeFormat::GenericInteger),
        (hound::SampleFormat::Float, 32) => Some(NativeFormat::Float),
        _ => None,
    }
}

/// Decode an Ogg Vorbis or RIFF WAV file.
pub fn decode(bytes: &[u8], name: &str) -> Result<Sample, SampleError> {
    decode_with_loop(bytes, name).map(|(sample, _)| sample)
}

fn decode_with_loop(bytes: &[u8], name: &str) -> Result<(Sample, Option<usize>), SampleError> {
    decode_with_region(bytes, name).map(|(sample, loop_end, _)| (sample, loop_end))
}

/// The decoded Sound with its loop end (when it is not the Sound's end) and its loop start.
fn decode_with_region(bytes: &[u8], name: &str) -> Result<(Sample, Option<usize>, usize), SampleError> {
    let (sample, loop_end, loop_start) = if bytes.starts_with(b"OggS") {
        let (sample, loop_end) = decode_vorbis(bytes)?;
        (sample, loop_end, 0)
    } else {
        decode_wav(bytes)?
    };
    if sample.data.is_empty() {
        return Err(SampleError::Empty(name.to_string()));
    }
    Ok((sample, loop_end, loop_start))
}

fn decode_vorbis(bytes: &[u8]) -> Result<(Sample, Option<usize>), SampleError> {
    let err = |e: lewton::VorbisError| SampleError::Vorbis(e.to_string());
    // Obtain the packet reader without depending on a second Ogg version.
    // Decode packets directly: the high-level reader mis-trims one-page
    // streams and the first audio page of a chained stream.
    let mut packets = lewton::inside_ogg::OggStreamReader::new_native(Cursor::new(bytes)).map_err(err)?.into_inner();
    packets.seek_bytes(std::io::SeekFrom::Start(0)).map_err(|e| SampleError::Vorbis(e.to_string()))?;
    let ((mut ident, _, mut setup), mut serial) = lewton::inside_ogg::read_headers_native(&mut packets).map_err(err)?;
    vorbis_window::configure(&mut ident);
    let channels = u16::from(ident.audio_channels);
    let rate = ident.audio_sample_rate;
    let mut window = lewton::audio::PreviousWindowRight::new();
    let mut data = Vec::new();
    let mut chunks = Vec::new();
    let mut mixed_channels = false;
    let mut advertised = 0u32;
    let mut link_granule = 0u64;
    let mut link_start = None;
    let mut position = VorbisPosition::default();
    while let Some(packet) = packets.read_packet().map_err(|e| SampleError::Vorbis(e.to_string()))? {
        if packet.stream_serial() != serial {
            if !packet.first_in_stream() {
                continue;
            }
            advertised = advertised.wrapping_add(link_granule.saturating_sub(link_start.unwrap_or(0)) as u32);
            link_granule = 0;
            link_start = None;
            ident = lewton::header::read_header_ident(&packet.data).map_err(|e| SampleError::Vorbis(e.to_string()))?;
            mixed_channels |= u16::from(ident.audio_channels) != channels;
            vorbis_window::configure(&mut ident);
            let comment = packets.read_packet_expected().map_err(|e| SampleError::Vorbis(e.to_string()))?;
            lewton::header::read_header_comment(&comment.data).map_err(|e| SampleError::Vorbis(e.to_string()))?;
            let setup_packet = packets.read_packet_expected().map_err(|e| SampleError::Vorbis(e.to_string()))?;
            setup = lewton::header::read_header_setup_native(
                &setup_packet.data,
                ident.audio_channels,
                (ident.blocksize_0, ident.blocksize_1),
            )
            .map_err(|e| SampleError::Vorbis(e.to_string()))?;
            serial = packet.stream_serial();
            position = VorbisPosition::default();
            window = lewton::audio::PreviousWindowRight::new();
            continue;
        }
        if packet.discontinuity() {
            // The granule estimate is forgotten when packet numbers
            // skip. Keep the overlap samples; they still join the next block.
            position = VorbisPosition { discontinuous: true, ..Default::default() };
        }
        if lewton::audio::native_synthesis_rejects(&setup, &packet.data) {
            // A packet that is not audio, or is a bad packet, is dropped and
            // the next one is read. Its packet number is consumed, so the next block
            // is out of sequence and loses its granule count; the overlap
            // stays. The page's granule still bounds the advertised total, and
            // the initial offset counts no block for the dropped packet.
            position.granule = None;
            position.discontinuous = true;
            if packet.last_in_page() && packet.absgp_page() != u64::MAX {
                link_granule = packet.absgp_page();
                link_start.get_or_insert(link_granule.saturating_sub(position.decoded));
            }
            continue;
        }
        let decoded = lewton::audio::read_audio_packet_generic::<lewton::samples::InterleavedSamples<f32>>(
            &ident,
            &setup,
            &packet.data,
            &mut window,
        )
        .map_err(|e| SampleError::Vorbis(e.to_string()))?;
        // Ogg samples are converted to signed PCM16 with
        // round-to-nearest/even; Lewton's i16 API truncates.
        let start = data.len();
        data.extend(decoded.samples.into_iter().map(vorbis_pcm16));
        position.reconcile(
            &mut data,
            start,
            usize::from(ident.audio_channels),
            packet.last_in_page().then_some(packet.absgp_page()),
            packet.last_in_stream(),
        );
        if packet.last_in_page() && packet.absgp_page() != u64::MAX {
            link_granule = packet.absgp_page();
            link_start.get_or_insert(link_granule.saturating_sub(position.decoded));
        }
        chunks.push((usize::from(ident.audio_channels), start..data.len()));
    }
    advertised = advertised.wrapping_add(link_granule.saturating_sub(link_start.unwrap_or(0)) as u32);
    // The sound's length is the stream's advertised total, and it is loaded with
    // one read: a read shorter
    // than that keeps the advertised length (cleared tail) and moves the
    // default loop end to the frames read; a longer stream is read only up
    // to it. A stream whose decoded audio matches its granules is unchanged.
    if advertised == 0 {
        // Opening sums every link's advertised total into 32 bits and
        // refuses a zero length as a format error.
        return Err(SampleError::Vorbis("stream length (ov_pcm_total) is zero: FMOD_ERR_FORMAT".into()));
    }
    let decoded_frames = data.len() / usize::from(channels.max(1));
    if mixed_channels || advertised as usize != decoded_frames {
        return mixed_vorbis_chain(channels, rate, advertised, &data, &chunks);
    }
    Ok((Sample { rate, channels, data: vorbis_to_speaker_order(channels, data) }, None))
}

/// The first link's format is kept through a chain. Each read consumes whole
/// current-link frames, but reports only whole first-link frames to its caller.
/// Loading stops at the advertised capacity.
fn mixed_vorbis_chain(
    channels: u16,
    rate: u32,
    frames: u32,
    decoded: &[f32],
    chunks: &[(usize, std::ops::Range<usize>)],
) -> Result<(Sample, Option<usize>), SampleError> {
    let width = usize::from(channels);
    let length =
        (frames as usize).checked_mul(width).ok_or_else(|| SampleError::Vorbis("sample length overflow".into()))?;
    let capacity = length.checked_add(width).ok_or_else(|| SampleError::Vorbis("sample length overflow".into()))?;
    let mut data = Vec::new();
    data.try_reserve_exact(capacity).map_err(|e| SampleError::Vorbis(e.to_string()))?;
    // The allocation clears the advertised PCM area and the padding frame.
    data.resize(capacity, 0.0);
    let mut written = 0;
    for (current, range) in chunks {
        let chunk = &decoded[range.clone()];
        let mut offset = 0;
        while offset < chunk.len() && written < length {
            let count = ((length - written) / current).min((chunk.len() - offset) / current) * current;
            if count == 0 {
                // The read is invalid here: an invalid-parameter error,
                // and loading the sound fails.
                return Err(SampleError::Vorbis("chained stream frame exceeds remaining sample capacity".into()));
            }
            data[written..written + count].copy_from_slice(&chunk[offset..offset + count]);
            let order: &[usize] = match width {
                6 => &VORBIS_51_CHANNEL_OF_SPEAKER,
                8 => &VORBIS_71_CHANNEL_OF_SPEAKER,
                _ => &[],
            };
            // The channel permutation covers ceil(returned_bytes / first_frame_bytes)
            // frames, including the last partial frame in its cleared buffer.
            if !order.is_empty() {
                for start in (written..written + count).step_by(width) {
                    let mut frame = [0.0; 8];
                    frame[..width].copy_from_slice(&data[start..start + width]);
                    for (index, &source) in order.iter().enumerate() {
                        data[start + index] = frame[source];
                    }
                }
            }
            offset += count;
            let returned = count / width * width;
            written += returned;
            if returned == 0 {
                // The codec has consumed this chunk; its caller retries at the
                // same output address for the next available decoded packet.
                break;
            }
        }
    }
    if written == 0 {
        return Err(SampleError::Vorbis("stream preload read no complete output frame".into()));
    }
    data.truncate(length);
    // A short successful preload changes Sound's default loop end, while its
    // public length and one-shot silent tail retain the advertised frame count.
    let loop_frames = (written < length).then_some(written / width);
    Ok((Sample { rate, channels, data }, loop_frames))
}

#[derive(Default)]
struct VorbisPosition {
    decoded: u64,
    granule: Option<u64>,
    /// The first known post-hole position establishes a new baseline. There is
    /// no count before that packet from which to infer padding.
    discontinuous: bool,
}

impl VorbisPosition {
    fn reconcile(&mut self, data: &mut Vec<f32>, start: usize, channels: usize, granule: Option<u64>, eos: bool) {
        let frames = (data.len() - start) / channels;
        self.decoded = self.decoded.saturating_add(frames as u64);
        let had_granule = self.granule.is_some();
        if let Some(position) = &mut self.granule {
            *position = position.saturating_add(frames as u64);
        }
        let Some(granule) = granule.filter(|value| *value != u64::MAX) else { return };
        let expected = self.granule.unwrap_or(self.decoded);
        // The first known position is reconciled at the front
        // of a non-EOS block, and the end padding at the back of an EOS block.
        // Only the current block is still buffered; prior returned audio stays.
        if expected > granule && (!had_granule || eos) && !self.discontinuous {
            let trim = (expected - granule).min(frames as u64) as usize * channels;
            if eos {
                data.truncate(data.len() - trim);
            } else {
                data.drain(start..start + trim);
            }
        }
        self.granule = Some(granule);
        self.discontinuous = false;
    }
}

fn vorbis_pcm16(sample: f32) -> f32 {
    let scaled = sample * 32768.0;
    // CVTSD2SI produces its indefinite i32 on NaN or overflow, before
    // the codec clamps that integer to signed16. Normal audio is finite.
    let integer =
        if !(-2_147_483_648.0..2_147_483_648.0).contains(&scaled) { i32::MIN } else { scaled.round_ties_even() as i32 };
    integer.clamp(-32768, 32767) as f32 / 32768.0
}

/// The chunks taken from a RIFF file:
/// "RIFF"/"WAVE" first; chunk headers from offset 12, each chunk advancing
/// 8 + size plus one pad byte after an odd size, until the offset relative to "WAVE" reaches the
/// RIFF size or a header read runs out of file (which ends the walk normally). Every "fmt "
/// chunk replaces the format; the first "data" chunk fixes the data offset and its length, which
/// is cut to the bytes the file holds when the 32-bit sum of length and offset exceeds the file
/// size.
struct FmodWav<'a> {
    fmt: &'a [u8],
    data_offset: usize,
    data_length: u32,
    /// The loop start and end from the last "smpl" chunk whose 60-byte read is complete
    /// and whose cSampleLoops is not zero: dwStart and dwEnd of its first loop.
    sample_loop: Option<(u32, u32)>,
}

fn fmod_wav(bytes: &[u8]) -> Result<FmodWav<'_>, SampleError> {
    let bad = |what: &str| SampleError::Wav(what.to_owned());
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|v| u32::from_le_bytes(v.try_into().expect("four bytes")));
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(bad("no RIFF/WAVE header"));
    }
    let riff_size = u32_at(4).expect("header checked");
    let file_size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    let (mut fmt, mut data, mut sample_loop) = (None, None, None);
    let mut relative: u32 = 4;
    loop {
        let at = relative as usize + 8;
        let (Some(id), Some(size)) = (bytes.get(at..at + 4), u32_at(at + 4)) else { break };
        let body = at + 8;
        match id {
            // The new format buffer replaces the old one before it is read; a short read
            // (FILE_EOF) keeps what arrived and ends the walk.
            b"fmt " => {
                let end = body.saturating_add(size as usize);
                fmt = Some(&bytes[body.min(bytes.len())..end.min(bytes.len())]);
                if end > bytes.len() {
                    break;
                }
            }
            b"data" if data.is_none() => {
                let offset = body as u32;
                let length =
                    if size.wrapping_add(offset) > file_size { file_size.saturating_sub(offset) } else { size };
                data = Some((body, length));
            }
            // Sixty bytes are read whatever the chunk size says; a short read keeps the old loop.
            b"smpl" if bytes.len() >= body + 60 && u32_at(body + 28) != Some(0) => {
                sample_loop = Some((u32_at(body + 44).expect("in file"), u32_at(body + 48).expect("in file")));
            }
            _ => {}
        }
        relative = relative.wrapping_add(8).wrapping_add(size);
        if size & 1 == 1 {
            relative = relative.wrapping_add(1);
        }
        if relative >= riff_size || relative == 0 {
            break;
        }
    }
    let fmt = fmt.ok_or_else(|| bad("missing fmt chunk"))?;
    let (data_offset, data_length) = data.ok_or_else(|| bad("missing data chunk"))?;
    Ok(FmodWav { fmt, data_offset, data_length, sample_loop })
}

impl FmodWav<'_> {
    fn field(&self, at: usize) -> usize {
        self.fmt.get(at..at + 2).map_or(0, |v| usize::from(u16::from_le_bytes([v[0], v[1]])))
    }

    /// The advertised length in whole frames
    /// (`bytes * 8 / wBitsPerSample / nChannels`, 64-bit floor divisions), and
    /// a canonical file holding the whole frames present.
    fn normalized(&self, bytes: &[u8]) -> (usize, Vec<u8>) {
        let (channels, bits) = (self.field(2).max(1), self.field(14).max(1));
        let advertised = (u64::from(self.data_length) * 8 / bits as u64 / channels as u64) as usize;
        let frame = channels * bits.div_ceil(8);
        let present = bytes.len().saturating_sub(self.data_offset).min(self.data_length as usize) / frame * frame;
        let mut out = Vec::with_capacity(28 + self.fmt.len() + present);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((20 + self.fmt.len() + present) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&(self.fmt.len() as u32).to_le_bytes());
        out.extend_from_slice(self.fmt);
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(present as u32).to_le_bytes());
        out.extend_from_slice(&bytes[self.data_offset..self.data_offset + present]);
        (advertised, out)
    }
}

/// WAV import: the data length (see [`fmod_wav`]) in whole frames is the sound's
/// length; the one load read takes the frames the file holds, keeps a
/// cleared tail and moves the default loop end after a short read, and fails as a bad file
/// when it reads nothing.
fn decode_wav(bytes: &[u8]) -> Result<(Sample, Option<usize>, usize), SampleError> {
    let err = |e: hound::Error| SampleError::Wav(e.to_string());
    let wav = fmod_wav(bytes)?;
    let sample_loop = wav.sample_loop;
    let (advertised, canonical) = wav.normalized(bytes);
    let reader = hound::WavReader::new(Cursor::new(canonical)).map_err(err)?;
    let spec = reader.spec();
    let mut data = match spec.sample_format {
        hound::SampleFormat::Float => reader.into_samples::<f32>().collect::<Result<Vec<_>, _>>().map_err(err)?,
        hound::SampleFormat::Int => {
            let scale = 2f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .into_samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?
        }
    };
    let channels = usize::from(spec.channels.max(1));
    let read = data.len() / channels;
    if read == 0 && advertised > 0 {
        return Err(SampleError::Wav("preload read no frame: FMOD_ERR_FILE_BAD".into()));
    }
    let (start, mut end) = sound_loop_points(sample_loop, advertised);
    if advertised > read {
        let length = advertised
            .checked_mul(channels)
            .ok_or_else(|| SampleError::Wav("sample length overflow: FMOD_ERR_MEMORY".into()))?;
        // The cleared tail. A zeroed allocation leaves untouched pages unmapped, so an
        // advertised length far beyond the file costs only the frames actually present.
        let mut probe: Vec<f32> = Vec::new();
        probe.try_reserve_exact(length).map_err(|_| SampleError::Wav("FMOD_ERR_MEMORY".into()))?;
        drop(probe);
        let mut full = vec![0.0f32; length];
        full[..data.len()].copy_from_slice(&data);
        data = full;
        // The loop end moves only while the loop is still the whole sound.
        if start == 0 && end == advertised {
            end = read;
        }
    }
    let loop_end = (start != 0 || end != advertised).then_some(end);
    Ok((Sample { rate: spec.sample_rate, channels: spec.channels, data }, loop_end, start))
}

/// The sound's loop region `[start, end)` in frames. A smpl loop is used
/// only when its end lies after its start; the loop then
/// takes a start inside the sound or 0, clamps the end to the
/// last frame (an end of 0 also meaning the last frame); a start not before the
/// end is refused, keeping the whole sound.
fn sound_loop_points(sample_loop: Option<(u32, u32)>, length: usize) -> (usize, usize) {
    let whole = (0, length);
    let Some((start, end)) = sample_loop.filter(|(start, end)| end > start) else { return whole };
    let (start, end) = (start as usize, end as usize);
    let last = length.saturating_sub(1);
    let start = if start < length { start } else { 0 };
    let end = match if end < length { end } else { last } {
        0 => last,
        end => end,
    };
    if start >= end {
        return whole;
    }
    (start, end + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(channels: u16, samples: &[i16]) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for &s in samples {
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
        cursor.into_inner()
    }

    #[test]
    fn decodes_wav() {
        let s = decode(&wav_bytes(2, &[16384, -16384, 0, 0]), "t.wav").unwrap();
        assert_eq!((s.rate, s.channels, s.frames()), (44_100, 2, 2));
        assert_eq!(s.data[0], 0.5);
        assert_eq!(s.data[1], -0.5);
    }

    #[test]
    fn vorbis_51_reaches_speaker_order() {
        // Fixture made with ffmpeg/libvorbis: 0.2 s of 100 Hz with peak 0.02 on FL, 0.04 FR,
        // 0.08 C, 0.16 LFE, 0.32 RL, 0.64 RR, stored in Vorbis order (FL, C, FR, RL, RR, LFE).
        // Each level doubles the previous one, so a swapped channel lands far outside its band;
        // the LFE decodes about 2.6 dB above its input (ffmpeg's decoder reads the same).
        let s = decode(include_bytes!("testdata/layout_51.ogg"), "layout_51.ogg").unwrap();
        assert_eq!((s.rate, s.channels), (44_100, 6));
        let expected = [0.02, 0.04, 0.08, 0.16, 0.32, 0.64];
        for (speaker, want) in expected.into_iter().enumerate() {
            let peak = f64::from(s.data.as_chunks::<6>().0.iter().map(|f| f[speaker].abs()).fold(0.0f32, f32::max));
            assert!(peak > want * 0.85 && peak < want * 1.45, "speaker {speaker}: peak {peak}, want {want}");
        }
    }

    #[test]
    fn import_from_directory_falls_back_per_file() {
        let dir = std::env::temp_dir().join(format!("openrigcue-shakers-import-{}", std::process::id()));
        let susp = dir.join("sounds").join("suspension");
        std::fs::create_dir_all(&susp).unwrap();
        // A WAV file under the .ogg name: the decoder goes by content.
        std::fs::write(susp.join("3.ogg"), wav_bytes(6, &[1000; 60])).unwrap();
        let (bank, failures) = SampleBank::import(&dir).unwrap();
        let key = SampleKey::new(SampleFolder::Suspension, 3);
        assert_eq!(bank.origin(key), Some(SampleOrigin::Imported));
        assert_eq!(bank.get(key).unwrap().channels, 6);
        assert_eq!(bank.origin(SampleKey::new(SampleFolder::Suspension, 4)), Some(SampleOrigin::Synthesized));
        assert_eq!(failures.len(), SampleKey::PLAYED.len() - 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
