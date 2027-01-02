//! Audio decoding (symphonia) and the preview player (cpal).

pub(crate) mod aiff;
pub(crate) mod buffer_check;
mod control_lock;
pub(crate) use control_lock::lock_for_control;
#[cfg(test)]
mod decode_positions;
#[cfg(test)]
mod decode_snapshot;
#[cfg(any(windows, test))]
pub(crate) mod exclusive;
mod flac_tail;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_reopen;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_reserve;
pub(crate) mod live_fx_controls;
pub(crate) mod mixer_route;
mod mp3_crc_tag;
pub(crate) mod shared_period;
mod stem_fx;
#[cfg(test)]
mod stem_fx_rack_tests;
mod wav_bounds;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8};
use std::sync::{Arc, OnceLock};
use symphonia::core::audio::{ChannelLabel, Channels, GenericAudioBufferRef, Position};
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_FLAC, CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{AudioCodecId, AudioDecoderOptions};
use symphonia::core::errors::Error as DecodeFailure;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, TimeBase, Timestamp};

/// Decoded audio, interleaved stereo f32.
pub struct Decoded {
    pub sr: u32,
    pub samples: Vec<f32>,
    /// Length in sample frames of the file's full (untrimmed) decode.
    pub raw_frames: usize,
    /// Packets that could not be decoded and were skipped (damaged file).
    pub damaged: usize,
    /// The file ends more than a second before the length its header declares (cut short).
    pub truncated: bool,
}

impl Drop for Decoded {
    fn drop(&mut self) {
        // "Keep loaded tracks in memory" unlocks a deck's samples before they are freed
        // (memory_pin.rs). One atomic load when nothing is locked.
        crate::memory_pin::release(self.samples.as_ptr() as usize);
    }
}

impl Decoded {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.sr.max(1) as f64
    }
    pub fn mono(&self) -> Vec<f32> {
        self.samples
            .chunks_exact(2)
            .map(|c| 0.5 * (c[0] + c[1]))
            .collect()
    }
}

/// One clock per process: a decode worker, a playback deck and a cache lookup
/// must all interpret a sample position the same way.
#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
pub enum Mp3Timeline {
    #[default]
    Legacy,
    Rekordbox,
}

static MP3_TIMELINE: OnceLock<Mp3Timeline> = OnceLock::new();

impl Mp3Timeline {
    pub fn from_args(args: &[String]) -> Result<Self> {
        let mut selected = None;
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            let value = if arg == "--mp3-timeline" {
                args.next().unwrap_or("")
            } else if let Some(value) = arg.strip_prefix("--mp3-timeline=") {
                value
            } else {
                continue;
            };
            anyhow::ensure!(selected.is_none(), "Specify --mp3-timeline only once.");
            selected = Some(match value {
                "legacy" => Self::Legacy,
                "rekordbox" => Self::Rekordbox,
                _ => anyhow::bail!("Expected --mp3-timeline legacy or --mp3-timeline rekordbox."),
            });
        }
        Ok(selected.unwrap_or_default())
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Rekordbox => "rekordbox",
        }
    }

    pub fn initialize(self) {
        MP3_TIMELINE
            .set(self)
            .expect("initialize MP3 timeline only at startup");
    }
}

pub fn mp3_timeline() -> Mp3Timeline {
    MP3_TIMELINE.get().copied().unwrap_or_default()
}

pub fn is_mp3(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Mp3Timing {
    NotMp3,
    Lame,
    Ffmpeg,
    Untagged,
}

/// Samples dropped from the start of MP3s without an encoder tag (one MPEG-1 Layer III frame).
pub const MP3_UNTAGGED_SKIP: usize = 1152;

/// Look at the first MP3 frame for a LAME-style info tag and its encoder name.
pub fn mp3_timing_class(path: &str) -> Mp3Timing {
    use std::io::Read;
    if !is_mp3(path) {
        return Mp3Timing::NotMp3;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return Mp3Timing::NotMp3;
    };
    let mut head = vec![0u8; 10];
    if f.read_exact(&mut head).is_err() {
        return Mp3Timing::Untagged;
    }
    let mut skip = 0u64;
    if &head[..3] == b"ID3" {
        skip = 10
            + (((head[6] as u64 & 0x7f) << 21)
                | ((head[7] as u64 & 0x7f) << 14)
                | ((head[8] as u64 & 0x7f) << 7)
                | (head[9] as u64 & 0x7f));
        if head[5] & 0x10 != 0 {
            skip += 10;
        }
    }
    use std::io::Seek;
    if f.seek(std::io::SeekFrom::Start(skip)).is_err() {
        return Mp3Timing::Untagged;
    }
    let mut buf = vec![0u8; 8192];
    let n = f.read(&mut buf).unwrap_or(0);
    let buf = &buf[..n];
    // first frame sync
    let Some(sync) = buf
        .windows(2)
        .position(|w| w[0] == 0xff && (w[1] & 0xe0) == 0xe0)
    else {
        return Mp3Timing::Untagged;
    };
    let frame = &buf[sync..(sync + 2000).min(buf.len())];
    let has = |pat: &[u8]| frame.windows(pat.len()).any(|w| w == pat);
    if !(has(b"Xing") || has(b"Info")) {
        return Mp3Timing::Untagged;
    }
    if has(b"LAME") || has(b"GOGO") {
        Mp3Timing::Lame
    } else if has(b"Lavc") || has(b"Lavf") {
        Mp3Timing::Ffmpeg
    } else {
        Mp3Timing::Untagged
    }
}

/// Decode a whole file. The source file is only read.
pub fn decode_file(path: &str) -> Result<Decoded> {
    decode_until(path, || false)
}

pub fn decode_until(path: &str, cancelled: impl Fn() -> bool) -> Result<Decoded> {
    decode_with_timeline(path, mp3_timeline(), cancelled)
}

/// Decode a deck track within `reserved_bytes` (the memory admitted for it) and `ceiling`
/// (Preferences > Audio > Memory, "Longest track a deck may load"; `memory_budget::deck_ceiling`).
pub(crate) fn decode_for_deck(
    path: &str,
    reserved_bytes: usize,
    ceiling: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Decoded> {
    decode_with_budget(
        path,
        mp3_timeline(),
        cancelled,
        DecodeLimit::Deck {
            room: reserved_bytes,
            ceiling,
            declared: None,
        },
    )
}

fn decode_with_timeline(
    path: &str,
    timeline: Mp3Timeline,
    cancelled: impl Fn() -> bool,
) -> Result<Decoded> {
    decode_with_budget(path, timeline, cancelled, DecodeLimit::Whole)
}

/// Oracle diagnostics only. Report leading samples skipped and inserted
/// separately. raw_frames also includes encoder padding in gapless mode.
#[cfg(test)]
pub(crate) fn decode_reference(
    path: &str,
    timeline: Mp3Timeline,
) -> Result<(Decoded, usize, usize)> {
    let dec = decode_with_timeline(path, timeline, || false)?;
    let removed = dec.raw_frames.saturating_sub(dec.frames());
    let (skip, lead) = match timeline {
        Mp3Timeline::Rekordbox => (0, crate::analysis::mp3_timebase::lead_frames(path)),
        Mp3Timeline::Legacy if removed > 0 && mp3_timing_class(path) == Mp3Timing::Ffmpeg => {
            // Separate the delay from the trailing padding in this same
            // decoder's header. Neither is reapplied to the decoded samples.
            let stream =
                MediaSourceStream::new(Box::new(std::fs::File::open(path)?), Default::default());
            let mut hint = Hint::new();
            hint.with_extension("mp3");
            let probe = symphonia::default::get_probe().probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )?;
            let track = probe
                .default_track(TrackType::Audio)
                .ok_or_else(|| anyhow!("missing MP3 track"))?;
            (track.delay.unwrap_or(0) as usize, 0)
        }
        Mp3Timeline::Legacy => (removed, 0),
    };
    Ok((dec, skip, lead))
}

/// Read a bounded prefix for an effect sample. Stop at a packet boundary, retaining
/// the requested audible frames, up to the shared PCM safety limit.
pub fn decode_prefix(path: &str, seconds: usize) -> Result<Decoded> {
    decode_with_budget(path, mp3_timeline(), || false, DecodeLimit::Prefix(seconds))
}

/// Optional whole-track analysis must skip over-budget files, never infer phrases
/// for a truncated prefix. The duration header is only an early-out.
pub fn decode_bounded(path: &str, seconds: usize, cancelled: impl Fn() -> bool) -> Result<Decoded> {
    decode_with_budget(
        path,
        mp3_timeline(),
        cancelled,
        DecodeLimit::Optional(seconds),
    )
}

/// Keep a batch track inside its analysis working-set reservation, including tracks
/// with absent or incorrect duration tags. All frames must fit for it to be analysed.
pub(crate) fn decode_for_analysis(
    path: &str,
    bytes: u64,
    cancelled: impl Fn() -> bool,
) -> Result<Decoded> {
    decode_with_budget(
        path,
        mp3_timeline(),
        cancelled,
        DecodeLimit::Analysis(bytes),
    )
}

#[test]
fn oversized_track_packet_is_rejected_before_reserving_pcm() {
    let mut samples = Vec::new();
    let max = DecodeLimit::Whole.frames(192_000, 0);
    assert_eq!(max, 134_217_728);
    let error = DecodeLimit::Whole
        .packet(&mut samples, 192_000, 0, max + 1)
        .unwrap_err();
    assert!(error.to_string().contains("1 GiB decoded PCM limit"));
    assert_eq!(samples.capacity(), 0);
}

#[test]
fn a_deck_load_over_the_memory_left_names_the_sizes() {
    let reserved = 300 * 1024 * 1024;
    let limit = DecodeLimit::Deck {
        room: reserved,
        ceiling: WHOLE_PCM_BYTES,
        declared: None,
    };
    let mut samples = Vec::new();
    let error = limit
        .packet(&mut samples, 48_000, 0, limit.frames(48_000, 0) + 1)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("needs more than 300 MiB of decoded audio"),
        "{error}"
    );
    assert!(
        error.contains("300 MiB is available for loading a deck now"),
        "{error}"
    );
    // A WAV header gives the exact size before decoding.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    crate::demo::write_wav(&path, 48_000, &vec![0.1; 48_000 * 2 * 3]).unwrap();
    let error = decode_for_deck(path.to_str().unwrap(), 48_000 * 8, WHOLE_PCM_BYTES, || {
        false
    })
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("needs 2 MiB of decoded audio"), "{error}");
    assert!(error.contains("1 MiB is available"), "{error}");
}

#[test]
fn a_track_over_the_deck_limit_names_its_size_and_the_setting() {
    const MIB: usize = 1024 * 1024;
    // A WAV header gives the exact size: 3 s at 48 kHz is 1.1 MiB, over a 1 MiB limit with
    // plenty of memory free.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    crate::demo::write_wav(&path, 48_000, &vec![0.1; 48_000 * 2 * 3]).unwrap();
    let path = path.to_str().unwrap();
    let error = decode_for_deck(path, 64 * MIB, MIB, || false)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("This track needs 2 MiB of decoded audio"),
        "{error}"
    );
    assert!(
        error.contains("more than the 1 MiB a deck may load"),
        "{error}"
    );
    assert!(
        error.contains("Longest track a deck may load"),
        "names the setting: {error}"
    );
    assert!(
        !error.contains("available"),
        "not a memory refusal: {error}"
    );
    // Raised, the same track loads: the limit is read for each load.
    let loaded = decode_for_deck(path, 64 * MIB, 2 * MIB, || false).unwrap();
    assert_eq!(loaded.frames(), 3 * 48_000);
    // Formats without an exact header stop at the limit while decoding; the declared length
    // gives an estimate, else only a lower bound.
    let mut samples = Vec::new();
    let limit = DecodeLimit::Deck {
        room: 64 * MIB,
        ceiling: MIB,
        declared: Some(5 * MIB as u64 / 2),
    };
    let error = limit
        .packet(&mut samples, 48_000, 0, limit.frames(48_000, 0) + 1)
        .unwrap_err()
        .to_string();
    assert!(error.contains("needs about 3 MiB"), "{error}");
    assert!(error.contains("Longest track a deck may load"), "{error}");
    let limit = DecodeLimit::Deck {
        room: 64 * MIB,
        ceiling: MIB,
        declared: None,
    };
    let error = limit
        .packet(&mut samples, 48_000, 0, limit.frames(48_000, 0) + 1)
        .unwrap_err()
        .to_string();
    assert!(error.contains("needs more than 1 MiB"), "{error}");
    assert_eq!(samples.capacity(), 0, "refused before reserving");
    // The default limit keeps 0.11.10's figure in the message.
    let limit = DecodeLimit::Deck {
        room: usize::MAX,
        ceiling: WHOLE_PCM_BYTES,
        declared: None,
    };
    let error = limit
        .packet(&mut samples, 192_000, 0, limit.frames(192_000, 0) + 1)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("more than the 1024 MiB a deck may load"),
        "{error}"
    );
    // The declared length only words the message: 10 minutes at 48 kHz, and a damaged header
    // declaring u64::MAX frames saturates instead of overflowing on the load worker.
    let tb = TimeBase::try_new(1, 48_000);
    assert_eq!(
        declared_deck_bytes(600 * 48_000, tb, 48_000),
        600 * 48_000 * 8
    );
    assert_eq!(
        declared_deck_bytes(600 * 48_000, None, 48_000),
        600 * 48_000 * 8
    );
    assert_eq!(declared_deck_bytes(u64::MAX, tb, 48_000), u64::MAX);
}

#[derive(Clone, Copy)]
enum DecodeLimit {
    Whole,
    /// A deck load: `room` is the memory admitted for it, `ceiling` the longest track a deck may
    /// load, `declared` the decoded size the container's declared length implies, if any.
    Deck {
        room: usize,
        ceiling: usize,
        declared: Option<u64>,
    },
    Prefix(usize),
    Optional(usize),
    Analysis(u64),
}

/// One whole-track load may retain at most 1 GiB of interleaved stereo f32 PCM.
pub(crate) const WHOLE_PCM_BYTES: usize = 1024 * 1024 * 1024;
const WHOLE_PCM_FRAMES: usize = WHOLE_PCM_BYTES / (2 * std::mem::size_of::<f32>());
const WHOLE_PCM_LIMIT_ERROR: &str =
    "Track exceeds the 1 GiB decoded PCM limit; split it into shorter files before loading";
/// A deck load that does not fit the memory promised to it (`memory_budget::Admission`),
/// with the sizes: exact when a fixed-width header gives the length, else a lower bound.
fn deck_limit_error(reserved: usize, needed: Option<u64>) -> anyhow::Error {
    use crate::memory_budget::size;
    let have = size(reserved as u64);
    let needs = needed.map_or_else(|| format!("more than {have}"), size);
    anyhow!("This track needs {needs} of decoded audio, and {have} is available for loading a deck now. Free memory or finish another deck load, then try again.")
}

/// The decoded size a container's declared length implies, for a refusal's message only. A
/// damaged header can declare any length: the size saturates rather than overflow.
fn declared_deck_bytes(frames: u64, time_base: Option<TimeBase>, sr: u32) -> u64 {
    let seconds = declared_seconds(frames, time_base, sr);
    ((seconds * f64::from(sr)) as u64).saturating_mul(2 * std::mem::size_of::<f32>() as u64)
}

/// A declared length in seconds: in the track's time base, else in sample frames. Computed as
/// symphonia 0.5's `TimeBase::calc_time` did (0.6 rounds to whole nanoseconds).
fn declared_seconds(length: u64, time_base: Option<TimeBase>, sr: u32) -> f64 {
    let Some(tb) = time_base else {
        return length as f64 / f64::from(sr.max(1));
    };
    let (numer, denom) = (u128::from(tb.numer.get()), u128::from(tb.denom.get()));
    let dividend = u128::from(length) * numer;
    if dividend < (1 << 52) {
        dividend as f64 / denom as f64
    } else {
        let quotient = dividend / denom;
        (quotient as f64) + (dividend - quotient * denom) as f64 / denom as f64
    }
}

/// The length a track declares, as symphonia 0.5 reported it (`CodecParameters::n_frames`): in
/// the track's time base, and for MPEG audio including the encoder delay and padding unless the
/// decoder trims them (symphonia 0.6 always leaves them out).
pub(crate) fn declared_length(track: &Track, trimmed: bool) -> Option<u64> {
    let length = track.duration.map(|d| d.get()).or(track.num_frames)?;
    let mpeg = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .is_some_and(|p| matches!(p.codec, CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3));
    Some(if mpeg && !trimmed {
        length
            .saturating_add(u64::from(track.delay.unwrap_or(0)))
            .saturating_add(u64::from(track.padding.unwrap_or(0)))
    } else {
        length
    })
}

/// How many frames a packet that fails to decode stands for: the silence that keeps everything
/// after it in place. symphonia 0.5 gave this as the packet's duration: after the MP3 reader's
/// gapless trim when that was on, and otherwise untrimmed except for the start of an Ogg stream
/// (no output until the decoder has a previous block). 0.6 gives the valid duration and the
/// frames to trim separately, except that its MPEG audio reader leaves the trimmed frames in the
/// duration too, so an MPEG frame's length comes from its header.
fn damaged_packet_frames(packet: &Packet, codec: AudioCodecId, trimmed: bool) -> u64 {
    let (start, end) = (packet.trim_start.get(), packet.trim_end.get());
    match codec {
        CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3 => {
            let block = mpeg_frame_samples(&packet.data).unwrap_or(packet.dur.get());
            if trimmed {
                block.saturating_sub(start).saturating_sub(end)
            } else {
                block
            }
        }
        _ if trimmed => packet.dur.get(),
        _ => packet.dur.get().saturating_add(end),
    }
}

/// Samples per channel in the MPEG audio frame whose header starts `frame`.
fn mpeg_frame_samples(frame: &[u8]) -> Option<u64> {
    let &[0xFF, b1, ..] = frame else {
        return None;
    };
    if b1 & 0xE0 != 0xE0 {
        return None;
    }
    // Layer (3 = I, 2 = II, 1 = III) and version (3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5).
    match ((b1 >> 1) & 3, (b1 >> 3) & 3) {
        (3, 0 | 2 | 3) => Some(384),
        (2, 0 | 2 | 3) => Some(1152),
        (1, 3) => Some(1152),
        (1, 0 | 2) => Some(576),
        _ => None,
    }
}

/// A deck load longer than "Longest track a deck may load" allows, with the track's size:
/// exact from a fixed-width header, else estimated from the declared length, else a lower bound.
fn deck_ceiling_error(ceiling: usize, exact: Option<u64>, declared: Option<u64>) -> anyhow::Error {
    use crate::memory_budget::size;
    let limit = size(ceiling as u64);
    let needs = match (exact, declared) {
        (Some(bytes), _) => size(bytes),
        (None, Some(bytes)) if bytes > ceiling as u64 => format!("about {}", size(bytes)),
        _ => format!("more than {limit}"),
    };
    anyhow!("This track needs {needs} of decoded audio, more than the {limit} a deck may load. Choose a longer \"Longest track a deck may load\" in Preferences > Audio > Memory, or split the track into shorter files.")
}

impl DecodeLimit {
    fn frames(self, sr: u32, trim: usize) -> usize {
        match self {
            Self::Whole => WHOLE_PCM_FRAMES,
            Self::Deck { room, ceiling, .. } => {
                room.min(ceiling) / (2 * std::mem::size_of::<f32>())
            }
            Self::Prefix(seconds) | Self::Optional(seconds) => {
                // 256 MiB stereo PCM, even for unusually high source sample rates.
                seconds.saturating_mul(sr as usize).min(32 * 1024 * 1024) + trim
            }
            Self::Analysis(bytes) => crate::analysis::frames_in_budget(bytes, sr),
        }
    }

    fn packet(self, out: &mut Vec<f32>, sr: u32, trim: usize, frames: usize) -> Result<usize> {
        if matches!(self, Self::Analysis(_)) {
            anyhow::ensure!(sr >= 10, "invalid audio sample rate for analysis");
        }
        let limit = self.frames(sr, trim);
        let used = out.len() / 2;
        let room = limit.saturating_sub(used);
        if used > limit || frames > room {
            match self {
                Self::Analysis(_) => return Err(crate::analysis::AnalysisMemoryLimit.into()),
                Self::Prefix(_) => {}
                Self::Whole => anyhow::bail!(WHOLE_PCM_LIMIT_ERROR),
                Self::Deck {
                    room,
                    ceiling,
                    declared,
                } if room >= ceiling => return Err(deck_ceiling_error(ceiling, None, declared)),
                Self::Deck { room, .. } => return Err(deck_limit_error(room, None)),
                Self::Optional(_) => anyhow::bail!("audio exceeds the optional decode limit"),
            }
        }
        let frames = frames.min(room);
        if (used + frames) * 2 > out.capacity() {
            // Grow fallibly in moderate chunks. A bad duration tag must never
            // cause a whole album's PCM to be committed before the first packet.
            let additional = (used / 2).max(65_536);
            let capacity = (used + frames)
                .max(used.saturating_add(additional))
                .min(limit);
            out.try_reserve_exact(capacity * 2 - out.len())?;
        }
        if matches!(self, Self::Deck { .. }) {
            // The deck's admission promised its estimate; what is reserved and written now
            // counts in the OS figure instead (memory_budget.rs).
            let sample = std::mem::size_of::<f32>();
            crate::memory_budget::note_allocated(
                (out.capacity() * sample) as u64,
                ((used + frames) * 2 * sample) as u64,
            );
        }
        Ok(frames)
    }
}

fn decode_with_budget(
    path: &str,
    timeline: Mp3Timeline,
    cancelled: impl Fn() -> bool,
    limit: DecodeLimit,
) -> Result<Decoded> {
    // The decks' interpolation tables (a no-op once built), on the decoding worker: deck
    // loads, sampler pads and analysis all come through here, never the audio thread.
    crate::sinc::warm();
    if cancelled() {
        anyhow::bail!("stopped");
    }
    let mut file = std::fs::File::open(path)?;
    let aiff = aiff::frame_bounds(&mut file)?;
    // Save the background worker from decoding up to the cap for fixed-width
    // files whose payload is already known to exceed it. Tags and container
    // duration estimates are deliberately not used to reject a deck load.
    if matches!(limit, DecodeLimit::Whole | DecodeLimit::Deck { .. }) {
        let exact_frames = match aiff {
            Some(bounds) => Some(bounds.frames as u64),
            None => wav_bounds::frame_count(&mut file)?,
        };
        let allowed = limit.frames(0, 0);
        if let Some(frames) = exact_frames.filter(|&frames| frames > allowed as u64) {
            let bytes = frames.saturating_mul(2 * std::mem::size_of::<f32>() as u64);
            match limit {
                DecodeLimit::Deck { room, ceiling, .. } if room >= ceiling => {
                    return Err(deck_ceiling_error(ceiling, Some(bytes), None))
                }
                DecodeLimit::Deck { room, .. } => return Err(deck_limit_error(room, Some(bytes))),
                _ => anyhow::bail!(WHOLE_PCM_LIMIT_ERROR),
            }
        }
    }
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
    {
        hint.with_extension(ext);
    }
    // Earlier recordbox collections used an encoder-name heuristic. The optional
    // Rekordbox clock keeps decoder delay and counts a matching leading Info frame.
    let (gapless, trim_untagged, lead) = if aiff.is_some() {
        (false, false, 0)
    } else {
        match timeline {
            Mp3Timeline::Legacy => {
                let class = mp3_timing_class(path);
                (class == Mp3Timing::Ffmpeg, class == Mp3Timing::Untagged, 0)
            }
            Mp3Timeline::Rekordbox => (
                false,
                false,
                crate::analysis::mp3_timebase::lead_frames(path),
            ),
        }
    };
    let mut format = symphonia::default::get_probe().probe(
        &hint,
        mss,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format
        .first_track_known_codec(TrackType::Audio)
        .ok_or_else(|| anyhow!("no audio track"))?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| anyhow!("no audio track"))?
        .clone();
    let track_id = track.id;
    let mut sr = params.sample_rate.unwrap_or(44100);
    // A CRC-protected tag frame that symphonia 0.5 decoded as audio (`mp3_crc_tag`) is decoded
    // again, before the first packet, so everything after it keeps its position. 0.5 then knew
    // no encoder delay or padding, so gapless decoding had nothing to trim.
    let mut first = Some(format.next_packet());
    let tag_frame = match &first {
        Some(Ok(Some(packet)))
            if packet.track_id == track_id
                && matches!(params.codec, CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3) =>
        {
            mp3_crc_tag::read_as_audio(path, &packet.data)
        }
        _ => None,
    };
    let gapless = gapless && tag_frame.is_none();
    let mut pending = tag_frame.map(|frame| {
        let frames = mpeg_frame_samples(&frame).unwrap_or(1152);
        Packet::new(track_id, Timestamp::ZERO, Duration::from(frames), frame)
    });
    if let DecodeLimit::Deck { room, ceiling, .. } = limit {
        if lead > limit.frames(sr, 0) {
            return Err(if room >= ceiling {
                deck_ceiling_error(ceiling, None, None)
            } else {
                deck_limit_error(room, None)
            });
        }
    }
    let mut out = vec![0.0; lead * 2];
    let declared_frames = aiff
        .map(|b| b.frames as u64)
        .or(declared_length(&track, gapless));
    let time_base = track.time_base;
    // A deck refusal at the limit names the size the declared length implies.
    let limit = match limit {
        DecodeLimit::Deck { room, ceiling, .. } => DecodeLimit::Deck {
            room,
            ceiling,
            declared: declared_frames.map(|n| declared_deck_bytes(n, time_base, sr)),
        },
        other => other,
    };
    let trim = if trim_untagged { MP3_UNTAGGED_SKIP } else { 0 };
    if let DecodeLimit::Optional(seconds) | DecodeLimit::Prefix(seconds) = limit {
        anyhow::ensure!(seconds > 0, "zero audio decode limit");
        if matches!(limit, DecodeLimit::Optional(_)) {
            if let (Some(n), Some(tb)) = (declared_frames, time_base) {
                let max_secs = limit.frames(sr, trim) as f64 / sr.max(1) as f64;
                anyhow::ensure!(
                    declared_seconds(n, Some(tb), sr) <= max_secs + 1.0,
                    "audio exceeds the optional decode limit"
                );
            }
        }
    }
    // symphonia 0.6 trims encoder delay and padding in the decoder, by default; 0.5's reader did
    // it only for the gapless MP3 clock above.
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(gapless))?;
    let mut sbuf: Vec<f32> = Vec::new();
    let mut damaged = 0usize;
    // symphonia 0.5's Vorbis decoder returned no audio for the first packet, which only primes
    // the overlap; 0.6 returns half a block of it, which only its gapless trim drops.
    let mut priming = params.codec == CODEC_ID_VORBIS && !gapless;
    loop {
        if cancelled() {
            anyhow::bail!("stopped");
        }
        if matches!(limit, DecodeLimit::Prefix(_)) && out.len() / 2 >= limit.frames(sr, trim) {
            break;
        }
        let audio_remaining = aiff.map_or(usize::MAX, |b| b.frames.saturating_sub(out.len() / 2));
        if audio_remaining == 0 {
            break;
        }
        // The end of the stream, or an I/O error there (symphonia 0.6 reports a FLAC stream that
        // ends short of its declared length that way; the tail recovery below handles it).
        let next = match pending.take() {
            Some(packet) => Ok(Some(packet)),
            None => first.take().unwrap_or_else(|| format.next_packet()),
        };
        let packet = match next {
            Ok(Some(p)) => p,
            Ok(None) | Err(DecodeFailure::IoError(_)) | Err(DecodeFailure::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(DecodeFailure::DecodeError(_)) => {
                // Silence for the packet's length, so everything after stays where it belongs.
                damaged += 1;
                let n = damaged_packet_frames(&packet, params.codec, gapless);
                let n = (n.min(1 << 20) as usize).min(audio_remaining);
                let n = limit.packet(&mut out, sr, trim, n)?;
                out.resize(out.len() + n * 2, 0.0);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        sr = decoded.spec().rate();
        if std::mem::take(&mut priming) {
            continue;
        }
        append_decoded(&mut out, &mut sbuf, decoded, audio_remaining, limit, trim)?;
    }
    // Symphonia can miss a short FLAC frame when trailing metadata follows it.
    if params.codec == CODEC_ID_FLAC && !matches!(limit, DecodeLimit::Prefix(_)) {
        if let Some(total) = track.num_frames {
            let have = (out.len() / 2 - lead) as u64;
            let checkpoint = out.len();
            let recovered = flac_tail::decode_tail(
                format.into_inner(),
                decoder.as_mut(),
                track_id,
                have,
                total,
                &cancelled,
                |decoded| append_decoded(&mut out, &mut sbuf, decoded, usize::MAX, limit, trim),
            )?;
            if !recovered {
                out.truncate(checkpoint);
            }
        }
    }
    let decoded_frames = out.len() / 2 - lead;
    // Compared in seconds: some containers (MP4) count the declared length in their own time
    // units rather than sample frames.
    let declared_secs = declared_frames.map(|n| declared_seconds(n, time_base, sr));
    let truncated = declared_secs
        .map(|d| decoded_frames as f64 / sr.max(1) as f64 + 1.0 < d)
        .unwrap_or(false);
    // Duration tags can overstate the length (e.g. VBR MP3). Normal playback
    // and batch analysis use the actual decoded audio and retain this flag.
    if matches!(limit, DecodeLimit::Optional(_)) && truncated {
        anyhow::bail!("incomplete audio for whole-track analysis");
    }
    let mut raw_frames = decoded_frames + lead;
    if gapless {
        raw_frames += track.delay.unwrap_or(0) as usize + track.padding.unwrap_or(0) as usize;
    }
    if trim_untagged {
        let drop = (MP3_UNTAGGED_SKIP * 2).min(out.len());
        out.drain(..drop);
    }
    if decoded_frames == 0 || out.is_empty() {
        return Err(anyhow!("no audio decoded"));
    }
    // A deck keeps its audio for the whole set. The decode grows in steps of up to half the
    // audio so far; give that slack back rather than keep it committed (#110).
    if matches!(limit, DecodeLimit::Whole | DecodeLimit::Deck { .. }) {
        out.shrink_to_fit();
    }
    Ok(Decoded {
        sr,
        samples: out,
        raw_frames,
        damaged,
        truncated,
    })
}

/// Where the output's soft knee starts: -0.45 dBFS. Samples below it pass unchanged.
const SOFT_KNEE: f32 = 0.95;

/// The last stage before a device (master and headphones, every mode): unchanged up to
/// `SOFT_KNEE`, then a smooth curve that approaches full scale instead of cutting at it, so
/// an over is rounded rather than squared off (#120). Continuous with slope 1 at the knee,
/// monotonic, and never beyond +-1.0. Not a limiter: it doesn't lower the level around a
/// peak, so loud mixes still need the Performance limiter or lower gain.
#[inline]
fn soft_limit(sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= SOFT_KNEE {
        return sample;
    }
    let room = 1.0 - SOFT_KNEE;
    (SOFT_KNEE + room * ((magnitude - SOFT_KNEE) / room).tanh()).copysign(sample)
}

// A damaged float packet or a non-finite separation sample must not poison
// filter and delay history. Turn bad samples into silence, not a full-scale spike.
#[inline]
fn finite_or_silence(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

#[inline]
fn decoded_sample(sample: f32) -> f32 {
    // Keep 12 dB of float PCM headroom; bound corrupt but finite values before DSP.
    finite_or_silence(sample).clamp(-4.0, 4.0)
}

fn append_decoded(
    out: &mut Vec<f32>,
    sbuf: &mut Vec<f32>,
    decoded: GenericAudioBufferRef<'_>,
    audio_remaining: usize,
    limit: DecodeLimit,
    trim: usize,
) -> Result<()> {
    let rate = decoded.spec().rate();
    let ch = decoded.spec().channels().count();
    anyhow::ensure!(
        ch != 0
            && ch == decoded.num_planes()
            && decoded.capacity().saturating_mul(ch) <= 8 * 1024 * 1024,
        "audio packet exceeds the decode limit"
    );
    let frames = limit.packet(out, rate, trim, decoded.frames().min(audio_remaining))?;
    // Reused between packets; grows only for a larger packet.
    decoded.copy_to_vec_interleaved::<f32>(sbuf);
    let s = &sbuf[..frames * ch];
    if ch == 1 {
        for &v in s {
            let v = decoded_sample(v);
            out.push(v);
            out.push(v);
        }
    } else if ch == 2 {
        out.extend(s.iter().copied().map(decoded_sample));
    } else {
        // More than two channels: a standard stereo downmix by channel position (centre and
        // surrounds at -3 dB, LFE left out) instead of keeping only the first two.
        let w = downmix_weights(decoded.spec().channels());
        for f in s.chunks_exact(ch) {
            let (mut l, mut r) = (0f32, 0f32);
            for (&v, (wl, wr)) in f.iter().zip(&w) {
                let v = decoded_sample(v);
                l += v * wl;
                r += v * wr;
            }
            out.push(l);
            out.push(r);
        }
    }
    Ok(())
}

/// Left and right weights for each channel, in the order the channels are interleaved.
fn downmix_weights(channels: &Channels) -> Vec<(f32, f32)> {
    let g = std::f32::consts::FRAC_1_SQRT_2;
    let other = (0.5 * g, 0.5 * g);
    let weight = |c: Position| {
        if c == Position::FRONT_LEFT {
            (1.0, 0.0)
        } else if c == Position::FRONT_RIGHT {
            (0.0, 1.0)
        } else if c == Position::FRONT_CENTER {
            (g, g)
        } else if c == Position::LFE1 || c == Position::LFE2 {
            (0.0, 0.0)
        } else if c == Position::REAR_LEFT
            || c == Position::SIDE_LEFT
            || c == Position::FRONT_LEFT_CENTER
        {
            (g, 0.0)
        } else if c == Position::REAR_RIGHT
            || c == Position::SIDE_RIGHT
            || c == Position::FRONT_RIGHT_CENTER
        {
            (0.0, g)
        } else {
            other
        }
    };
    match channels {
        Channels::Positioned(positions) => positions.iter().map(weight).collect(),
        // symphonia 0.5 read a bare channel count as the first standard positions (FL FR FC LFE
        // RL RR ...); 0.6 calls AIFF files with more than three channels discrete.
        Channels::Discrete(n) => match Position::from_count(u32::from(*n)) {
            Some(positions) => positions.iter().map(weight).collect(),
            None => vec![other; usize::from(*n)],
        },
        Channels::Custom(labels) => labels
            .iter()
            .map(|label| match label {
                ChannelLabel::Positioned(p) => weight(*p),
                _ => other,
            })
            .collect(),
        _ => vec![other; channels.count()],
    }
}

#[cfg(test)]
mod mp3_timeline_tests {
    use super::*;

    #[test]
    fn legacy_remains_default_and_invalid_or_repeated_clocks_are_rejected() {
        let parse = |args: &[&str]| {
            Mp3Timeline::from_args(&args.iter().copied().map(String::from).collect::<Vec<_>>())
        };
        assert_eq!(parse(&[]).unwrap(), Mp3Timeline::Legacy);
        assert_eq!(
            parse(&["--mp3-timeline", "legacy"]).unwrap(),
            Mp3Timeline::Legacy
        );
        assert_eq!(
            parse(&["--disable-load", "--mp3-timeline=rekordbox"]).unwrap(),
            Mp3Timeline::Rekordbox
        );
        assert!(parse(&["--mp3-timeline"]).is_err());
        assert!(parse(&["--mp3-timeline", "other"]).is_err());
        assert!(parse(&["--mp3-timeline=rekordbox", "--mp3-timeline=legacy"]).is_err());
    }

    #[test]
    fn float_wav_decode_silences_invalid_samples_and_preserves_headroom() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = [
            f32::NAN,
            0.125f32,
            f32::INFINITY,
            -1.5,
            f32::NEG_INFINITY,
            f32::MAX,
            -f32::MAX,
            0.25,
        ];
        let bytes = (input.len() * std::mem::size_of::<f32>()) as u32;
        let mut wav = Vec::from(&b"RIFF"[..]);
        wav.extend_from_slice(&(bytes + 36).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        // IEEE float, two channels, at 48 kHz.
        for value in [16u32, 0x0002_0003, 48_000, 48_000 * 8, 0x0020_0008] {
            wav.extend_from_slice(&value.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&bytes.to_le_bytes());
        for v in input {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        let path = dir.path().join("nonfinite.wav");
        std::fs::write(&path, wav)?;
        let decoded = decode_file(path.to_str().unwrap())?;
        assert_eq!(decoded.sr, 48_000);
        assert_eq!(
            decoded.samples,
            [0.0, 0.125, 0.0, -1.5, 0.0, 4.0, -4.0, 0.25]
        );
        Ok(())
    }

    #[test]
    fn optional_decodes_respect_time_and_pcm_budgets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("two_seconds.wav");
        let sr = 8_000u32;
        let frames = sr * 2;
        let bytes = frames * 2;
        let mut wav = Vec::from(&b"RIFF"[..]);
        wav.extend_from_slice(&(bytes + 36).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for value in [16u32, 0x00010001, sr, sr * 2, 0x00100002] {
            wav.extend_from_slice(&value.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&bytes.to_le_bytes());
        for i in 0..frames {
            wav.extend_from_slice(&(i as i16).to_le_bytes());
        }
        std::fs::write(&path, wav)?;
        let path = path.to_str().unwrap();
        let one = decode_prefix(path, 1)?;
        let two = decode_bounded(path, 2, || false)?;
        assert_eq!(one.frames(), sr as usize);
        assert_eq!(two.frames(), frames as usize);
        assert_eq!(one.samples, two.samples[..one.samples.len()]);
        assert!(decode_bounded(path, 1, || false).is_err());
        let polls = std::cell::Cell::new(0);
        assert!(decode_bounded(path, 2, || {
            polls.set(polls.get() + 1);
            polls.get() == 3
        })
        .is_err());
        // The output budget also applies when the container omits its duration.
        let limit = DecodeLimit::Optional(1);
        let mut out = vec![0.0; sr as usize * 2 - 2];
        assert!(limit.packet(&mut out, sr, 0, 2).is_err());
        assert_eq!(DecodeLimit::Prefix(1).packet(&mut out, sr, 0, 2)?, 1);
        assert_eq!(limit.frames(u32::MAX, 0), 32 * 1024 * 1024);
        Ok(())
    }

    #[test]
    fn batch_decode_uses_actual_frames_and_never_truncates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("four_seconds.wav");
        let rate = 8_000;
        crate::demo::write_wav(&path, rate, &vec![0.25; rate as usize * 4 * 2])?;
        let path = path.to_str().unwrap();
        let budget = crate::analysis::estimated_working_bytes(4.0, rate);
        let all = decode_for_analysis(path, budget, || false)?;
        assert_eq!(all.samples, decode_file(path)?.samples);
        assert_eq!(all.frames(), 32_000);
        let small = decode_for_analysis(path, budget - 1, || false)
            .err()
            .unwrap();
        assert!(small.is::<crate::analysis::AnalysisMemoryLimit>());
        assert_eq!(
            decode_for_analysis(path, budget, || true)
                .err()
                .unwrap()
                .to_string(),
            "stopped"
        );
        // Simulate an overstated duration. The decoder may stop at its last
        // complete packet; batch and normal decoding must agree on that audio.
        let mut wav = std::fs::read(path)?;
        let declared_bytes = rate * 8 * 4;
        wav[4..8].copy_from_slice(&(36 + declared_bytes).to_le_bytes());
        wav[40..44].copy_from_slice(&declared_bytes.to_le_bytes());
        std::fs::write(path, wav)?;
        let normal = decode_file(path)?;
        let batch = decode_for_analysis(path, budget, || false)?;
        assert!(normal.truncated);
        assert_eq!(batch.truncated, normal.truncated);
        assert_eq!(batch.samples, normal.samples);
        Ok(())
    }

    #[test]
    fn reference_mp3_counts_only_matching_tag_frames_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("clock.mp3");
        let path = path.to_str().unwrap();
        for (rate, size, header) in [(44100, 1044, 0xe0), (48000, 960, 0xe4)] {
            let mut frame = vec![0; size];
            frame[..4].copy_from_slice(&[0xff, 0xfb, header, 0x64]);
            for tag in [b"Info", b"Xing", b"VBRI"] {
                let mut data = frame.repeat(9);
                data[36..40].copy_from_slice(tag);
                if tag == b"VBRI" {
                    data[40..42].copy_from_slice(&1u16.to_be_bytes());
                    data[50..54].copy_from_slice(&8u32.to_be_bytes());
                } else {
                    data[40..44].copy_from_slice(&1u32.to_be_bytes());
                    data[44..48].copy_from_slice(&8u32.to_be_bytes());
                }
                for (mode, expected) in [(0x64, 1152), (0x00, 0)] {
                    data[3] = mode;
                    std::fs::write(path, &data)?;
                    let (decoded, skip, lead) = decode_reference(path, Mp3Timeline::Rekordbox)?;
                    assert_eq!(
                        (decoded.sr, skip, lead),
                        (rate, 0, expected),
                        "{tag:?} {mode}"
                    );
                    assert_eq!(decoded.frames(), 8 * 1152 + expected, "{tag:?} {mode}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn untagged_mp3_keeps_its_first_frame_only_on_the_rekordbox_clock() -> Result<()> {
        // Eight MPEG-1 Layer III frames at 320 kbps, 44.1 kHz, with silent granules.
        let mut frame = vec![0; 1044];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0xe0, 0x64]);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("silent.MP3");
        std::fs::write(&path, frame.repeat(8))?;
        let path = path.to_str().unwrap();
        let (legacy, skip, lead) = decode_reference(path, Mp3Timeline::Legacy)?;
        assert_eq!((skip, lead), (MP3_UNTAGGED_SKIP, 0));
        let (rb, skip, lead) = decode_reference(path, Mp3Timeline::Rekordbox)?;
        assert_eq!((skip, lead), (0, 0));
        assert_eq!(rb.raw_frames, legacy.raw_frames);
        assert_eq!(rb.frames(), legacy.frames() + MP3_UNTAGGED_SKIP);
        assert_eq!(legacy.samples, rb.samples[MP3_UNTAGGED_SKIP * 2..]);
        let polls = std::cell::Cell::new(0);
        assert!(decode_with_timeline(path, Mp3Timeline::Rekordbox, || {
            polls.set(polls.get() + 1);
            polls.get() == 3
        })
        .err()
        .is_some_and(|error| error.to_string() == "stopped"));
        Ok(())
    }
}

/// Shared playback state read by the audio callback.
pub struct PlayState {
    pub audio: Option<Arc<Decoded>>,
    pub pos: f64,
    pub playing: bool,
    pub volume: f32,
    pub gain: f32,
    pub loop_range: Option<(f64, f64)>,
    pub metronome: Option<Arc<Vec<f64>>>,
    pub metronome_vol: f32,
    /// Separated stems of the loaded track (44.1 kHz) and which are audible, in source order
    /// drums, bass, other, vocals. With all on (or no stems) the original mix plays.
    pub stems: Option<Arc<crate::stems::Stems>>,
    pub stem_preview: Option<Arc<crate::stems::Live>>,
    pub stem_on: [bool; 4],
    /// Which audible parts enter this deck's effects, in the same order as stem_on.
    pub stem_fx: [bool; 4],
    /// STEM ISO gain of each source (same order): 0 kills it, 1 leaves it, up to +6 dB
    /// (`stem_iso_gain` turns a knob position into this).
    pub stem_iso: [f32; 4],
    /// Search (scan): 0 = off; otherwise the speed and direction (e.g. 8.0 forward, -8.0
    /// backward). Short grains are played at normal pitch and the position skips between
    /// them, as a CDJ's SEARCH buttons do; it sounds whether or not the deck is playing.
    pub search: f64,
    /// Master mute (the level is kept).
    pub muted: bool,
    /// Playing speed: 1.0 = the track's own tempo (TEMPO − / +, typed BPM, BEAT SYNC).
    pub tempo: f64,
    /// Combined pitch bend added to `tempo`.
    pub bend: f64,
    /// The current button and pointer-platter bend, composed with MIDI under this deck lock.
    pub(crate) ui_bend: f64,
    pub(crate) midi_jog_bend: f64,
    /// Master Tempo (key lock): speed changes leave the pitch alone.
    pub master_tempo: bool,
    /// Key shift in semitones (KEY SYNC, key shift ‹ ›), independent of the tempo.
    pub key_shift: f32,
    /// Crossfader gain of this deck (1.0 outside the two-deck layouts).
    pub fader: f32,
    /// The 3-band isolator is in the signal path (Dual Player), with these band gains
    /// (low, mid, high; 0.0 = killed).
    pub eq_on: bool,
    pub eq_gain: [f32; 3],
    /// The Performance mixer's channel strip (`mixer.rs`). `strip`: 0 = none (the Export
    /// layouts), 1 = equalizer, 2 = isolator. `eq_pos`: LOW / MID / HIGH knobs, 0..1.
    pub strip: u8,
    pub eq_pos: [f32; 3],
    /// TRIM and channel fader gains (1.0 = unity).
    pub trim: f32,
    pub(crate) trim_headroom: f32,
    pub ch_fader: f32,
    /// This rendered block's peak, after EQ and before the fader (L, R).
    pub peak: [f32; 2],
    /// Fade in and out over a few milliseconds at play and pause, and cross-fade over a jump
    /// of the position (a cue, a hot cue, a beat jump, a click on the overview), so that none
    /// of them clicks. The app always sets it; off by default so that tests of the plain
    /// signal path see every sample.
    pub smooth: bool,
    /// Which deck this is (0 = deck 1), for the FX units' assignment.
    pub deck_no: u8,
    /// Sound Color FX on this channel: the effect, its COLOR knob (0.5 = off) and PARAM.
    pub cfx_kind: u8,
    pub cfx_color: f32,
    pub cfx_param: f32,
    /// Headphones CUE: how much of this deck (after its EQ, before its faders) goes to the
    /// headphones output; 0 when CUE is off.
    pub cue_gain: f32,
    /// SLIP: while a loop runs or a hot cue is held (`slip_hold`), the position the track
    /// would have reached keeps moving in the background (`slip_pos`, source frames), and
    /// playback returns to it when the loop ends or the pad is released.
    pub slip: bool,
    pub slip_hold: bool,
    pub slip_pos: Option<f64>,
    pub(crate) held_slip_loop: Option<crate::midi::rx3_controls::HeldSlipLoop>,
    /// Beat times of the loaded track (seconds), for BEAT SYNC.
    pub grid: Option<Arc<Vec<f64>>>,
    /// Each beat's BPM, in step with `grid`, for loop, jump and sync controls applied on the
    /// controller worker (#117). The audio callback never reads it.
    pub grid_bpm: Option<Arc<Vec<f64>>>,
    /// BEAT SYNC: this deck follows the other deck's beat phase while both play.
    pub sync_follow: bool,
    /// Speed correction the audio callback applies to hold the beat phase (BEAT SYNC).
    pub sync_bend: f64,
    /// The deck engine's own state (`deck.rs`): reverse, jog, vinyl ramps, sync rate, routes.
    pub dk: crate::deck::Engine,
    /// The pad modes' engines (slicer, active censor): `pad_audio.rs`.
    pub pads: crate::pad_audio::DeckPads,
    click_phase: usize,
    next_click: usize,
    search_count: usize,
    dsp: Box<DeckDsp>,
}

pub const DEFAULT_VOLUME: f32 = 0.9;

impl PlayState {
    pub(crate) fn set_gate_parity(&mut self, parity: bool) {
        self.dsp.cfx.set_gate_parity(parity);
    }

    /// Normalize before either the main mix or a drum swap can use a gain.
    pub(crate) fn stem_levels(&self) -> [f32; 4] {
        std::array::from_fn(|i| {
            let gain = self.stem_iso[i];
            if !self.stem_on[i] {
                0.0
            } else if gain.is_finite() {
                gain.clamp(0.0, 10.0)
            } else {
                1.0
            }
        })
    }

    /// Retire any buffered FX audio when a track is removed from this deck.
    pub(crate) fn reset_live_pitch(&mut self) {
        self.dsp.live_pitch.reset();
        self.dsp.live_pitch_selected = false;
    }

    /// Mute and solo become available as soon as a playable prefix exists.
    pub fn has_playable_stems(&self) -> bool {
        self.stems.is_some()
            || self
                .stem_preview
                .as_ref()
                .is_some_and(|p| p.ready_frames() >= 4)
    }
}

impl Default for PlayState {
    fn default() -> Self {
        // Tests render decks without a player: build the decks' tables here (off the test's
        // real-time section) so their reads don't depend on which test ran first.
        #[cfg(test)]
        crate::sinc::warm();
        PlayState {
            audio: None,
            pos: 0.0,
            playing: false,
            volume: DEFAULT_VOLUME,
            gain: 1.0,
            loop_range: None,
            metronome: None,
            metronome_vol: 0.5,
            stems: None,
            stem_preview: None,
            stem_on: [true; 4],
            stem_fx: [true; 4],
            stem_iso: [1.0; 4],
            search: 0.0,
            muted: false,
            tempo: 1.0,
            bend: 0.0,
            ui_bend: 0.0,
            midi_jog_bend: 0.0,
            master_tempo: false,
            key_shift: 0.0,
            fader: 1.0,
            eq_on: false,
            eq_gain: [1.0; 3],
            strip: 0,
            eq_pos: [0.5; 3],
            trim: 1.0,
            trim_headroom: 1.0,
            ch_fader: 1.0,
            peak: [0.0; 2],
            smooth: false,
            deck_no: 0,
            cue_gain: 0.0,
            cfx_kind: 0,
            cfx_color: 0.5,
            cfx_param: 0.5,
            slip: false,
            slip_hold: false,
            slip_pos: None,
            held_slip_loop: None,
            grid: None,
            grid_bpm: None,
            sync_follow: false,
            sync_bend: 0.0,
            dk: Default::default(),
            pads: Default::default(),
            click_phase: usize::MAX,
            next_click: 0,
            search_count: 0,
            dsp: Box::new(DeckDsp::new()),
        }
    }
}

pub struct Player {
    /// The active deck's playback state.
    pub state: Arc<Mutex<PlayState>>,
    /// All four decks' playback states by deck number (0 = deck 1); all are mixed to the
    /// output. `state` is the same object as `decks[active]`: it follows the active deck.
    pub decks: [Arc<Mutex<PlayState>>; 4],
    /// Set by the stream when its device stops working (unplugged, switched off).
    pub lost: Arc<std::sync::atomic::AtomicBool>,
    /// Set with `lost` when the device is still there but changed its format under the stream
    /// (a sample-rate change, an ASIO driver reset): the chosen output opens again (#61).
    pub invalidated: Arc<std::sync::atomic::AtomicBool>,
    stream: Option<cpal::Stream>,
    output_enabled: bool,
    buffer_load: Arc<CallbackTiming>,
    output_diagnostics: OutputDiagnostics,
    requested_buffer_frames: Option<u32>,
    output_path: OutputPath,
    /// Linux exclusive mode's card reservation (#296), kept with the stream. Declared after
    /// `stream`, so a dropped player closes the card before it gives the reservation up.
    #[cfg(target_os = "linux")]
    card_hold: Option<linux_reserve::Hold>,
    /// The ALSA PCM the open stream uses, to tell whether its replacement can open beside it.
    #[cfg(target_os = "linux")]
    output_label: Option<String>,
    /// Finds the exclusive twin of an output when exclusive mode is selected (#61).
    #[cfg(any(windows, test))]
    exclusive_twin: Option<ExclusiveTwin>,
    /// Finds the low-latency shared twin of an output when that mode is selected (#297).
    #[cfg(any(windows, test))]
    shared_twin: Option<SharedTwin>,
    idle_since: Option<std::time::Instant>,
    parked: bool,
    pub device_rate: u32,
    pub error: Option<String>,
    /// What `deck_display` last showed of each deck (`DeckDisplay::bits`).
    shown_decks: [AtomicU8; 4],
    /// Last position painted on each deck, for one frame of lock contention.
    shown_waveform_positions: [AtomicU64; 4],
    /// Tests: behave as if a stream renders, so the interface reads what a test's own
    /// render publishes (`render_cue` with this player's activity).
    #[cfg(test)]
    renders_for_test: bool,
}

#[derive(Default)]
struct CallbackTiming {
    // Publish the delivered frame count and its load as one coherent, lock-free sample.
    latest: AtomicU64,
    // Only the stream's output callback writes these bounds.
    frame_bounds: AtomicU64,
    peak: std::sync::atomic::AtomicU32,
    /// The same peak since the guided buffer check last took it (#296).
    window_peak: std::sync::atomic::AtomicU32,
    over_budget: std::sync::atomic::AtomicU64,
    driver_xruns: AtomicU64,
    /// The driver's estimate of the time from a callback to the converter, in microseconds
    /// (0: not reported): CPAL's playback timestamp minus its callback timestamp (#61).
    latency_us: std::sync::atomic::AtomicU32,
    /// What this stream's callback last saw of each deck's transport.
    decks: DeckActivity,
}

/// Each deck's transport as the output callback last rendered it (playing, searching,
/// scratching or a groove render), and when the callback last ran. While the stream runs, the
/// interface reads this instead of taking all four deck locks every frame (#60).
#[derive(Default)]
struct DeckActivity {
    running: [std::sync::atomic::AtomicBool; 4],
    /// Microseconds on `activity_clock_us` when a callback last finished; 0 = never.
    rendered_at_us: AtomicU64,
    /// Each deck's position in seconds (f64 bits) and whether it could take over as the
    /// automatic sync master, as rendered; read by `push_deck_controls` instead of a lock.
    pos_bits: [AtomicU64; 4],
    position_flags: [AtomicU8; 4],
    position_version: [AtomicU64; 4],
    /// When each deck was last published (a deck whose lock timed out is skipped).
    published_at_us: [AtomicU64; 4],
    /// Audio-thread samples are accumulated here, not in the shared deck state.
    peaks: [[AtomicU32; 2]; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DeckPosition {
    seconds: f64,
    follows_playback: bool,
    can_take_over: bool,
    midi_nudge: bool,
}

/// Controller feedback for one deck as an output callback last rendered it (#60). The MIDI
/// feedback paths read this instead of taking the deck lock while the transport runs. The
/// sequence brackets the fields independently of the clock so even two callback
/// publications in the same microsecond cannot produce a mixed reading.
pub struct FeedbackCell {
    /// Address of the deck's `Arc<Decoded>`; 0 when the deck is empty.
    audio: std::sync::atomic::AtomicUsize,
    seconds: AtomicU64,
    tempo: AtomicU64,
    level: std::sync::atomic::AtomicU32,
    flags: std::sync::atomic::AtomicU16,
    version: AtomicU64,
    at_us: AtomicU64,
}

/// One coherent [`FeedbackCell`] reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FeedbackSample {
    pub audio: usize,
    pub seconds: f64,
    pub tempo: f64,
    pub level: f32,
    pub playing: bool,
    pub looping: bool,
    pub slipping: bool,
    pub original_tempo: bool,
    pub reverse: bool,
    pub slip_enabled: bool,
    pub searching: i32,
    pub stem_on: [bool; 4],
    /// An RX3 pad may need the precise loop boundaries or physical owner.
    pub pad_detail: bool,
}

impl FeedbackCell {
    const PLAYING: u16 = 1;
    const LOOPING: u16 = 2;
    const SLIPPING: u16 = 4;
    const ORIGINAL_TEMPO: u16 = 8;
    const REVERSE: u16 = 16;
    const SLIP_ENABLED: u16 = 32;
    const SEARCH_BACK: u16 = 64;
    const SEARCH_FORWARD: u16 = 128;
    const FIRST_STEM: u16 = 256;
    const PAD_DETAIL: u16 = 4096;
    /// A pad held with SLIP on, and STEMS loaded: for painting (`Player::deck_display`).
    const SLIP_HOLD: u16 = 8192;
    const STEMS_READY: u16 = 16384;

    #[allow(clippy::declare_interior_mutable_const)]
    const EMPTY: Self = Self {
        audio: std::sync::atomic::AtomicUsize::new(0),
        seconds: AtomicU64::new(0),
        tempo: AtomicU64::new(1.0f64.to_bits()),
        level: std::sync::atomic::AtomicU32::new(0),
        flags: std::sync::atomic::AtomicU16::new(0),
        version: AtomicU64::new(0),
        at_us: AtomicU64::new(0),
    };

    fn publish(&self, s: &PlayState, at_us: u64) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        let (audio, seconds) = s.audio.as_ref().map_or((0, 0.0), |a| {
            (Arc::as_ptr(a) as usize, s.pos / f64::from(a.sr.max(1)))
        });
        let flags = [
            (s.playing, Self::PLAYING),
            (s.loop_range.is_some(), Self::LOOPING),
            (s.slip && s.slip_pos.is_some(), Self::SLIPPING),
            ((s.tempo - 1.0).abs() < 1e-9, Self::ORIGINAL_TEMPO),
            (s.dk.reverse, Self::REVERSE),
            (s.slip, Self::SLIP_ENABLED),
            (s.search < 0.0, Self::SEARCH_BACK),
            (s.search > 0.0, Self::SEARCH_FORWARD),
            (s.stem_on[0], Self::FIRST_STEM),
            (s.stem_on[1], Self::FIRST_STEM << 1),
            (s.stem_on[2], Self::FIRST_STEM << 2),
            (s.stem_on[3], Self::FIRST_STEM << 3),
            (
                s.dk.arm_loop.is_some() || s.held_slip_loop.is_some(),
                Self::PAD_DETAIL,
            ),
            (s.slip_hold, Self::SLIP_HOLD),
            (s.stems.is_some(), Self::STEMS_READY),
        ]
        .into_iter()
        .fold(0, |bits, (on, bit)| if on { bits | bit } else { bits });
        let version = self.version.load(Relaxed);
        // A retiring stream and its replacement can overlap. Skip a contested
        // update instead of waiting or interleaving two writers.
        if version & 1 != 0
            || self
                .version
                .compare_exchange(
                    version,
                    version.wrapping_add(1),
                    std::sync::atomic::Ordering::Acquire,
                    Relaxed,
                )
                .is_err()
        {
            return;
        }
        std::sync::atomic::fence(Release);
        self.audio.store(audio, Relaxed);
        self.seconds.store(seconds.to_bits(), Relaxed);
        self.tempo.store(s.tempo.to_bits(), Relaxed);
        self.level
            .store(s.peak[0].max(s.peak[1]).to_bits(), Relaxed);
        self.flags.store(flags, Relaxed);
        self.at_us.store(at_us, Relaxed);
        self.version.store(version.wrapping_add(2), Release);
    }

    /// Tempo, position and playback must come from the same deck and period.
    /// A stopped deck may have just been edited, so prefer its current state.
    pub(crate) fn fx_transport(
        &self,
        state: &Mutex<PlayState>,
        audio: &Arc<Decoded>,
    ) -> Option<(f64, f64, bool)> {
        let last = self
            .read(std::time::Duration::from_millis(100))
            .filter(|s| s.audio == Arc::as_ptr(audio) as usize)
            .map(|s| (s.seconds, s.tempo, s.playing));
        if last.is_some_and(|(_, _, playing)| playing) {
            return last;
        }
        let Some(s) = state.try_lock() else {
            return last;
        };
        s.audio
            .as_ref()
            .filter(|a| Arc::ptr_eq(a, audio))
            .map(|a| (s.pos / f64::from(a.sr.max(1)), s.tempo, s.playing))
    }

    /// The last sample, if a callback published it within `within` and no publish overlapped
    /// this read.
    pub fn read(&self, within: std::time::Duration) -> Option<FeedbackSample> {
        self.read_flags(within).map(|(sample, _)| sample)
    }

    /// `read`, with the raw flags beside the sample.
    fn read_flags(&self, within: std::time::Duration) -> Option<(FeedbackSample, u16)> {
        use std::sync::atomic::{
            fence,
            Ordering::{Acquire, Relaxed},
        };
        let before = self.version.load(Acquire);
        let at = self.at_us.load(Relaxed);
        if before & 1 != 0
            || at == 0
            || activity_clock_us().saturating_sub(at) > within.as_micros() as u64
        {
            return None;
        }
        let flags = self.flags.load(Relaxed);
        let sample = FeedbackSample {
            audio: self.audio.load(Relaxed),
            seconds: f64::from_bits(self.seconds.load(Relaxed)),
            tempo: f64::from_bits(self.tempo.load(Relaxed)),
            level: f32::from_bits(self.level.load(Relaxed)),
            playing: flags & Self::PLAYING != 0,
            looping: flags & Self::LOOPING != 0,
            slipping: flags & Self::SLIPPING != 0,
            original_tempo: flags & Self::ORIGINAL_TEMPO != 0,
            reverse: flags & Self::REVERSE != 0,
            slip_enabled: flags & Self::SLIP_ENABLED != 0,
            searching: i32::from(flags & Self::SEARCH_FORWARD != 0)
                - i32::from(flags & Self::SEARCH_BACK != 0),
            stem_on: std::array::from_fn(|i| flags & (Self::FIRST_STEM << i) != 0),
            pad_detail: flags & (Self::LOOPING | Self::PAD_DETAIL) != 0,
        };
        fence(Acquire);
        (self.version.load(Relaxed) == before).then_some((sample, flags))
    }
}

#[cfg(test)]
thread_local! {
    /// Deck locks `Player::deck_display` took on this thread (#60).
    static DISPLAY_DECK_LOCKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What the interface paints of one deck (#60): `Player::deck_display`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DeckDisplay {
    pub playing: bool,
    pub stem_on: [bool; 4],
    pub stems_ready: bool,
    pub slip_enabled: bool,
    pub slip_hold: bool,
}

impl DeckDisplay {
    fn published((sample, flags): (FeedbackSample, u16)) -> DeckDisplay {
        DeckDisplay {
            playing: sample.playing,
            stem_on: sample.stem_on,
            stems_ready: flags & FeedbackCell::STEMS_READY != 0,
            slip_enabled: sample.slip_enabled,
            slip_hold: flags & FeedbackCell::SLIP_HOLD != 0,
        }
    }

    fn of(s: &PlayState) -> DeckDisplay {
        DeckDisplay {
            playing: s.playing,
            stem_on: s.stem_on,
            stems_ready: s.stems.is_some(),
            slip_enabled: s.slip,
            slip_hold: s.slip_hold,
        }
    }

    fn bits(self) -> u8 {
        let flags = [
            self.playing,
            self.stem_on[0],
            self.stem_on[1],
            self.stem_on[2],
            self.stem_on[3],
            self.stems_ready,
            self.slip_enabled,
            self.slip_hold,
        ];
        flags
            .into_iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | (u8::from(on) << i))
    }

    fn from_bits(bits: u8) -> DeckDisplay {
        let on = |i: u8| bits & (1 << i) != 0;
        DeckDisplay {
            playing: on(0),
            stem_on: [on(1), on(2), on(3), on(4)],
            stems_ready: on(5),
            slip_enabled: on(6),
            slip_hold: on(7),
        }
    }
}

/// Each deck's controller feedback as the output callback last rendered it (#60).
pub static DECK_FEEDBACK: [FeedbackCell; 4] = [FeedbackCell::EMPTY; 4];

pub(crate) fn activity_clock_us() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as u64
        + 1
}

impl DeckActivity {
    const FOLLOW: u8 = 1;
    const HANDOVER: u8 = 2;
    const MIDI_NUDGE: u8 = 4;

    fn publish(&self, deck: usize, s: &PlayState) {
        use std::sync::atomic::{
            fence,
            Ordering::{Relaxed, Release},
        };
        let Some(flag) = self.running.get(deck) else {
            return;
        };
        flag.store(deck_running(deck, s), Relaxed);
        let pos = s
            .audio
            .as_ref()
            .map_or(0.0, |audio| s.pos / f64::from(audio.sr.max(1)));
        let follows = s.playing && s.search == 0.0 && s.dk.jog == crate::deck::Jog::None;
        let mut flags = if follows { Self::FOLLOW } else { 0 };
        if follows && !s.dk.reverse {
            flags |= Self::HANDOVER;
        }
        if s.midi_jog_bend != 0.0 {
            flags |= Self::MIDI_NUDGE;
        }
        let now = activity_clock_us();
        // Only this stream's callback writes. The independent sequence (not the clock)
        // lets readers reject a concurrent publication even if timestamps are equal.
        let version = &self.position_version[deck];
        let before = version.load(Relaxed);
        version.store(before.wrapping_add(1), Relaxed);
        fence(Release);
        self.pos_bits[deck].store(pos.to_bits(), Relaxed);
        self.position_flags[deck].store(flags, Relaxed);
        self.published_at_us[deck].store(now, Relaxed);
        version.store(before.wrapping_add(2), Release);
        for (meter, peak) in self.peaks[deck].iter().zip(s.peak) {
            if peak > 0.0 && peak.is_finite() {
                meter.fetch_max(peak.to_bits(), Relaxed);
            }
        }
        DECK_FEEDBACK[deck].publish(s, now);
    }

    /// A recent, coherent display sample. Never retries or takes the deck lock.
    fn position(&self, deck: usize, within: std::time::Duration) -> Option<DeckPosition> {
        use std::sync::atomic::{
            fence,
            Ordering::{Acquire, Relaxed},
        };
        let version = self.position_version.get(deck)?;
        let before = version.load(Acquire);
        if before & 1 != 0 {
            return None;
        }
        let at = self.published_at_us[deck].load(Relaxed);
        let seconds = f64::from_bits(self.pos_bits[deck].load(Relaxed));
        let flags = self.position_flags[deck].load(Relaxed);
        fence(Acquire);
        if version.load(Relaxed) != before
            || at == 0
            || activity_clock_us().saturating_sub(at) > within.as_micros() as u64
        {
            return None;
        }
        Some(DeckPosition {
            seconds,
            follows_playback: flags & Self::FOLLOW != 0,
            can_take_over: flags & Self::HANDOVER != 0,
            midi_nudge: flags & Self::MIDI_NUDGE != 0,
        })
    }

    fn take_peaks(&self, deck: usize) -> [f32; 2] {
        use std::sync::atomic::Ordering::Relaxed;
        self.peaks.get(deck).map_or([0.0; 2], |peaks| {
            std::array::from_fn(|i| f32::from_bits(peaks[i].swap(0, Relaxed)))
        })
    }

    fn rendered(&self) {
        self.rendered_at_us
            .store(activity_clock_us(), std::sync::atomic::Ordering::Release);
    }

    /// Some deck ran in a callback that finished within `within`. `None` when the callback has
    /// not run that recently, so the caller has to look at the decks themselves.
    fn running_recently(&self, within: std::time::Duration) -> Option<bool> {
        let at = self
            .rendered_at_us
            .load(std::sync::atomic::Ordering::Acquire);
        if at == 0 || activity_clock_us().saturating_sub(at) > within.as_micros() as u64 {
            return None;
        }
        Some(
            self.running
                .iter()
                .any(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)),
        )
    }
}

/// A deck whose transport needs the display and the output to keep running.
fn deck_running(index: usize, s: &PlayState) -> bool {
    s.playing || s.search != 0.0 || s.dk.scratch_active() || crate::groove::wants_render(index)
}

impl CallbackTiming {
    fn record(
        &self,
        elapsed: std::time::Duration,
        frames: usize,
        rate: u32,
        latency: Option<std::time::Duration>,
    ) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        if let Some(latency) = latency {
            self.latency_us.store(
                u32::try_from(latency.as_micros()).unwrap_or(u32::MAX),
                Relaxed,
            );
        }
        let Ok(frames) = u32::try_from(frames) else {
            return;
        };
        if frames == 0 {
            return;
        }
        let load = elapsed.as_secs_f64() * f64::from(rate) / f64::from(frames);
        // Nonnegative float bits sort in the same order as their numeric values.
        let percent = ((100.0 * load) as f32).to_bits();
        let bounds = self.frame_bounds.load(Relaxed);
        let (min, max) = ((bounds >> 32) as u32, bounds as u32);
        if min == 0 || frames < min || frames > max {
            let min = if min == 0 { frames } else { min.min(frames) };
            self.frame_bounds
                .store((u64::from(min) << 32) | u64::from(max.max(frames)), Relaxed);
        }
        self.latest
            .store((u64::from(frames) << 32) | u64::from(percent), Release);
        if percent > self.peak.load(Relaxed) {
            self.peak.fetch_max(percent, Relaxed);
        }
        if percent > self.window_peak.load(Relaxed) {
            self.window_peak.fetch_max(percent, Relaxed);
        }
        if load > 1.0 {
            self.over_budget.fetch_add(1, Relaxed);
        }
    }

    fn latest(&self) -> Option<(u32, f32)> {
        let sample = self.latest.load(std::sync::atomic::Ordering::Acquire);
        let frames = (sample >> 32) as u32;
        (frames != 0).then_some((frames, f32::from_bits(sample as u32)))
    }

    fn frame_bounds(&self) -> Option<(u32, u32)> {
        let bounds = self.frame_bounds.load(std::sync::atomic::Ordering::Relaxed);
        (bounds != 0).then_some(((bounds >> 32) as u32, bounds as u32))
    }

    fn latency(&self) -> Option<std::time::Duration> {
        let us = self.latency_us.load(std::sync::atomic::Ordering::Relaxed);
        (us != 0).then(|| std::time::Duration::from_micros(u64::from(us)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutputObservation {
    bounds: Option<(u32, u32)>,
    over_budget: u64,
    xruns: u64,
}

#[derive(Default)]
struct OutputDiagnostics {
    last: Option<(std::time::Instant, OutputObservation)>,
}

impl OutputDiagnostics {
    fn observe(&mut self, now: std::time::Instant, observation: OutputObservation) -> bool {
        if self.last.is_none() && observation.bounds.is_none() && observation.xruns == 0 {
            return false;
        }
        if self.last.is_some_and(|(prior, old)| {
            old == observation
                || now.saturating_duration_since(prior) < std::time::Duration::from_secs(10)
        }) {
            return false;
        }
        self.last = Some((now, observation));
        true
    }
}

#[cfg(test)]
#[test]
fn output_health_reports_first_frames_and_coalesces_xruns() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut diagnostics = OutputDiagnostics::default();
    let waiting = OutputObservation {
        bounds: None,
        over_budget: 0,
        xruns: 0,
    };
    assert!(!diagnostics.observe(now, waiting));
    let started = OutputObservation {
        bounds: Some((256, 256)),
        ..waiting
    };
    assert!(diagnostics.observe(now, started));
    assert!(!diagnostics.observe(now + Duration::from_secs(11), started));
    let xrun = OutputObservation {
        bounds: Some((128, 256)),
        over_budget: 2,
        xruns: 7,
    };
    assert!(!diagnostics.observe(now + Duration::from_secs(1), xrun));
    assert!(diagnostics.observe(now + Duration::from_secs(10), xrun));
    assert!(!diagnostics.observe(now + Duration::from_secs(20), xrun));
    assert!(OutputDiagnostics::default().observe(now, xrun));
}

pub(crate) struct OutputTiming {
    pub(crate) sample_rate_hz: u32,
    pub(crate) requested_frames: Option<u32>,
    pub(crate) callback_frames: Option<u32>,
    pub(crate) callback_frame_bounds: Option<(u32, u32)>,
    pub(crate) load_pct: Option<f32>,
    /// How the output reaches the device (#61), shown on the Audio page.
    pub(crate) path: OutputPath,
    /// The driver's own estimate of output latency, from the callback timestamps.
    pub(crate) latency: Option<std::time::Duration>,
}

/// The label of an exclusive WASAPI output on the Audio page and in the log (#61).
const EXCLUSIVE_HOST: &str = "WASAPI exclusive";

/// What exclusive mode makes of an output (#61): `None` when exclusive mode is off,
/// `Some(Ok(None))` for an output that has no exclusive mode of its own (ASIO, which is
/// exclusive already), `Some(Ok(Some(twin)))` for the device to try first.
type ExclusiveChoice = Option<std::result::Result<Option<cpal::Device>, cpal::Error>>;

#[cfg(any(windows, test))]
type ExclusiveTwin = Arc<dyn Fn(&cpal::Device) -> ExclusiveChoice + Send + Sync>;

#[cfg(windows)]
fn platform_exclusive_twin() -> Option<ExclusiveTwin> {
    Some(Arc::new(|device: &cpal::Device| {
        crate::prefs_ext::exclusive_requested().then(|| {
            exclusive::wasapi::device(device).map(|twin| {
                twin.map(|twin| cpal::Device::from(cpal::platform::CustomDevice::from_device(twin)))
            })
        })
    }))
}

#[cfg(all(test, not(windows)))]
fn platform_exclusive_twin() -> Option<ExclusiveTwin> {
    None
}

/// The label of a low-latency shared WASAPI output on the Audio page and in the log (#297).
const LOW_LATENCY_HOST: &str = "WASAPI low-latency shared";

/// A low-latency shared device to try first, and where its stream leaves the engine period
/// it got (#297). Windows only; tests script one.
#[derive(Clone)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct LowLatencyTwin {
    pub(crate) device: cpal::Device,
    pub(crate) period: shared_period::PeriodSlot,
}

/// What low-latency shared mode makes of an output (#297), shaped as [`ExclusiveChoice`]:
/// `None` when the mode is off, `Some(Ok(None))` for an output of another host (ASIO),
/// `Some(Ok(Some(twin)))` to try first, `Some(Err(reason))` to fall back at once.
type SharedChoice = Option<std::result::Result<Option<LowLatencyTwin>, cpal::Error>>;

#[cfg(any(windows, test))]
type SharedTwin = Arc<dyn Fn(&cpal::Device) -> SharedChoice + Send + Sync>;

#[cfg(windows)]
fn platform_shared_twin() -> Option<SharedTwin> {
    Some(Arc::new(|device: &cpal::Device| {
        crate::prefs_ext::low_latency_requested().map(|rate| {
            exclusive::low_latency::wasapi::device(device, rate).map(|twin| {
                twin.map(|twin| LowLatencyTwin {
                    period: twin.report(),
                    device: cpal::Device::from(cpal::platform::CustomDevice::from_device(twin)),
                })
            })
        })
    }))
}

#[cfg(all(test, not(windows)))]
fn platform_shared_twin() -> Option<SharedTwin> {
    None
}

/// The reason a twin could not even be found, for the log and the Audio page.
fn twin_refusal(error: &cpal::Error) -> String {
    error
        .message()
        .map_or_else(|| error.to_string(), str::to_owned)
}

/// How the open output reaches the device, for the Audio page and the log (#61).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OutputPath {
    /// The audio system: "WASAPI", "WASAPI exclusive", "WASAPI low-latency shared", "ASIO",
    /// "CoreAudio", "ALSA"…
    pub(crate) host: String,
    /// Why exclusive mode was asked for but the output opened in shared mode. The Audio page
    /// shows it on Windows, and under the exclusive-mode switch on Linux.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) exclusive_fallback: Option<String>,
    /// Why low-latency shared mode was asked for but the output opened in standard shared mode
    /// (#297).
    pub(crate) low_latency_fallback: Option<String>,
    /// The engine period a low-latency shared output got, against the one it asked for.
    pub(crate) engine_period: Option<shared_period::EnginePeriod>,
    /// The actual opened route can send or receive the LAN mix's 48 kHz stereo bus.
    pub(crate) lan_stereo: bool,
}

/// Prefix of ASIO drivers' names in the output list and in saved preferences (#61).
#[cfg(all(windows, feature = "asio"))]
const ASIO_PREFIX: &str = "ASIO: ";

/// The hosts whose outputs Preferences > Audio offers, each with the prefix its outputs' names
/// carry: the system's own host, then the ASIO drivers in builds that have ASIO (#61).
fn output_hosts() -> Vec<(cpal::Host, &'static str)> {
    #[allow(unused_mut)]
    let mut hosts = vec![(cpal::default_host(), "")];
    #[cfg(all(windows, feature = "asio"))]
    match cpal::host_from_id(cpal::HostId::Asio) {
        Ok(asio) => hosts.push((asio, ASIO_PREFIX)),
        Err(error) => eprintln!("ASIO is unavailable: {error}"),
    }
    hosts
}

/// The name recordbox shows and saves for an output. CPAL 0.18 replaced `name()`: ALSA keeps
/// its PCM name (the device id), so saved Linux choices still match; the other hosts give the
/// description's name (on Windows the endpoint's friendly name, as before).
pub(crate) fn device_label(device: &cpal::Device) -> Option<String> {
    use cpal::traits::DeviceTrait;
    #[cfg(target_os = "linux")]
    if let Ok(id) = device.id() {
        return Some(id.id().to_string());
    }
    device
        .description()
        .ok()
        .map(|description| description.name().to_string())
}

/// The names of every output the hosts offer, as Preferences > Audio lists and saves them.
/// Blocking: call it from its own thread (see `Player::output_devices_within`).
pub(crate) fn output_device_names() -> Vec<String> {
    use cpal::traits::HostTrait;
    let mut names = Vec::new();
    for (host, prefix) in output_hosts() {
        let Ok(devices) = host.output_devices() else {
            continue;
        };
        names.extend(
            devices
                .filter_map(|device| device_label(&device))
                .map(|name| format!("{prefix}{name}")),
        );
    }
    names
}

/// The output saved under `want`, on whichever host offers it. Blocking, like
/// `output_device_names`.
pub(crate) fn output_device(want: &str) -> Option<cpal::Device> {
    use cpal::traits::HostTrait;
    output_hosts().into_iter().find_map(|(host, prefix)| {
        let name = want.strip_prefix(prefix)?;
        host.output_devices()
            .ok()?
            .find(|device| device_label(device).as_deref() == Some(name))
    })
}

/// Why an output would not open or start, what to do about it (#61), and CPAL's own detail.
pub(crate) fn output_failure(error: cpal::Error) -> anyhow::Error {
    use cpal::ErrorKind as Kind;
    let advice = match error.kind() {
        Kind::DeviceBusy => "The output is in use by another application. Close it, or turn off its exclusive mode, then choose the output again in Preferences > Audio.",
        Kind::DeviceNotAvailable => "The output is not connected. Reconnect it or choose another output in Preferences > Audio.",
        Kind::PermissionDenied => "The system refused access to the output. Check its privacy and permission settings.",
        Kind::UnsupportedConfig => "The output does not accept this sample rate, buffer size or format. Choose another in Preferences > Audio.",
        Kind::HostUnavailable => "The audio system is not running. Start it, then choose the output again in Preferences > Audio.",
        Kind::ResourceExhausted => "The system ran out of audio resources. Close other audio applications and try again.",
        _ => return anyhow!("The output could not be opened: {error}"),
    };
    match error.message() {
        Some(detail) => anyhow!("{advice} ({detail})"),
        None => anyhow!("{advice}"),
    }
}

fn select_output<T>(
    name: Option<&str>,
    find: impl FnOnce(&str) -> Option<T>,
    default: impl FnOnce() -> Option<T>,
) -> Option<T> {
    match name {
        Some(name) => find(name),
        None => default(),
    }
}

#[cfg(test)]
#[test]
fn resume_named_output_does_not_fall_back_to_speakers() {
    // The same selector is used by Player::recovery_device for a parked or
    // lost stream. Exercise both explicit route choices without opening audio.
    let named = Some("selected mixer");
    assert_eq!(
        select_output(
            named,
            |name| {
                assert_eq!(name, "selected mixer");
                None
            },
            || -> Option<&str> {
                panic!("resuming a missing named output must not query the system default")
            }
        ),
        None
    );
    assert_eq!(
        select_output(
            named,
            |name| Some(name.len()),
            || -> Option<usize> {
                panic!("a found named route must not query the system default either")
            }
        ),
        Some("selected mixer".len())
    );
    assert_eq!(
        select_output(
            None,
            |_| -> Option<&str> {
                panic!("an explicitly selected System Default must not query a named route")
            },
            || Some("default")
        ),
        Some("default")
    );
}

#[cfg(test)]
#[test]
fn startup_with_a_saved_device_defers_opening_until_the_selected_route_is_resolved() {
    use std::sync::atomic::Ordering::Acquire;
    let player = Player::with_device(Some("a selected route, not system default"), true);
    assert!(player.stream.is_none());
    assert!(player.lost.load(Acquire));
    assert!(player.invalidated.load(Acquire));
    assert!(player.error.is_none());
    assert!(player.decks.iter().all(|deck| !deck.lock().playing));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn parked_output_queues_a_nonblocking_route_reopen() {
    use std::sync::atomic::Ordering::Acquire;
    let mut player = Player::with_device(Some("a selected route, not system default"), true);
    player
        .lost
        .store(false, std::sync::atomic::Ordering::Relaxed);
    player
        .invalidated
        .store(false, std::sync::atomic::Ordering::Relaxed);
    player.parked = true;
    player.decks[1].lock().playing = true;
    assert_eq!(
        player.service_output(false, true),
        Some(std::time::Duration::ZERO)
    );
    assert!(player.stream.is_none());
    assert!(!player.parked);
    assert!(player.lost.load(Acquire));
    assert!(player.invalidated.load(Acquire));
    assert!(player.decks[1].lock().playing);
}

impl Player {
    /// A headless/offline player has no stream to consume UI publications.
    /// A lost or temporarily parked live device still owns its rack.
    pub(crate) fn apply_offline_fx(&self) {
        if self.output_enabled {
            return;
        }
        let mut rack = crate::fx::RACK.lock();
        crate::fx::live::MAIL.receive(&mut rack);
        if let Some(r) = rack.as_deref_mut() {
            if r.tempo_follows {
                live_fx_controls::CONTROLS.apply(r);
            }
            crate::fx::live::MAIL.report(r);
        }
    }

    #[allow(dead_code)]
    pub fn new() -> Player {
        Self::with_device(None, true)
    }

    /// Open the system default, or send the named device through asynchronous recovery.
    pub fn with_device(device: Option<&str>, output_enabled: bool) -> Player {
        // The decks' interpolation tables, before anything can play.
        crate::sinc::warm();
        let decks: [Arc<Mutex<PlayState>>; 4] = std::array::from_fn(|index| {
            Arc::new(Mutex::new(PlayState {
                deck_no: index as u8,
                ..PlayState::default()
            }))
        });
        let state = decks[0].clone();
        let deferred = output_enabled && device.is_some();
        // Use the off-thread selected-route path at startup too. No prior transport
        // needs to be stopped, so preference recovery may start silently.
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(deferred));
        let invalidated = Arc::new(std::sync::atomic::AtomicBool::new(deferred));
        let mut player = Player {
            state,
            decks,
            lost,
            invalidated,
            stream: None,
            output_enabled,
            buffer_load: Default::default(),
            output_diagnostics: Default::default(),
            requested_buffer_frames: None,
            output_path: OutputPath::default(),
            #[cfg(target_os = "linux")]
            card_hold: None,
            #[cfg(target_os = "linux")]
            output_label: None,
            #[cfg(any(windows, test))]
            exclusive_twin: platform_exclusive_twin(),
            #[cfg(any(windows, test))]
            shared_twin: platform_shared_twin(),
            idle_since: None,
            parked: false,
            device_rate: 44100,
            error: None,
            shown_decks: Default::default(),
            shown_waveform_positions: Default::default(),
            #[cfg(test)]
            renders_for_test: false,
        };
        if !deferred {
            if let Err(e) = player.switch_device(device) {
                player.error = Some(e.to_string());
            }
        }
        player
    }

    /// Names of the output devices this computer offers, with ASIO drivers in builds that have
    /// ASIO (#61). Listing devices can block indefinitely on
    /// some systems (seen with a CoreAudio device on the development Mac), so it runs on its
    /// own thread and gives up after `timeout`: None then.
    pub fn output_devices_within(timeout: std::time::Duration) -> Option<Vec<String>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let names = output_device_names();
            let _ = tx.send(names);
        });
        rx.recv_timeout(timeout).ok()
    }

    /// The named output device, searched on its own thread (see `output_devices_within`).
    pub(crate) fn find_device(want: &str, timeout: std::time::Duration) -> Option<cpal::Device> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let want = want.to_string();
        std::thread::spawn(move || {
            let d = output_device(&want);
            let _ = tx.send(d);
        });
        rx.recv_timeout(timeout).ok().flatten()
    }

    /// Switch to another output device, keeping what is loaded and playing.
    pub fn switch_device(&mut self, device: Option<&str>) -> Result<()> {
        if !self.output_enabled {
            return Ok(());
        }
        let output = select_output(
            device,
            |want| Self::find_device(want, std::time::Duration::from_secs(3)),
            || Self::recovery_device(None),
        ).ok_or_else(|| if device.is_some() {
            anyhow!("Selected audio output is not available; reconnect it or select another explicitly.")
        } else {
            anyhow!("no audio output device")
        })?;
        self.open_resolved_output(output)
    }

    /// Blocking hardware discovery. Never substitute the default for a named route.
    pub(crate) fn recovery_device(device: Option<&str>) -> Option<cpal::Device> {
        use cpal::traits::HostTrait;
        select_output(device, output_device, || {
            cpal::default_host().default_output_device()
        })
    }

    pub(crate) fn open_resolved_output(&mut self, device: cpal::Device) -> Result<()> {
        if !self.output_enabled {
            return Ok(());
        }
        #[cfg(any(windows, test))]
        let twin: ExclusiveChoice = self.exclusive_twin.as_ref().and_then(|find| find(&device));
        #[cfg(not(any(windows, test)))]
        let twin: ExclusiveChoice = None;
        // Exclusive mode wins should both be selected; the Audio page never selects both.
        #[cfg(any(windows, test))]
        let shared_twin: SharedChoice = match twin {
            Some(_) => None,
            None => self.shared_twin.as_ref().and_then(|find| find(&device)),
        };
        #[cfg(not(any(windows, test)))]
        let shared_twin: SharedChoice = None;
        // Linux exclusive mode (#296) reserves the card before anything closes, so a refusal
        // keeps the current output playing.
        #[cfg(target_os = "linux")]
        let mut claim = linux_reserve::Claim::for_output(&device, &mut self.card_hold)?;
        #[cfg(target_os = "linux")]
        let card_exclusive = claim.closes_current();
        #[cfg(not(target_os = "linux"))]
        let card_exclusive = false;
        // ALSA opens a direct card PCM once: its replacement can open only after the current
        // stream let go, so a new buffer size or rate on `hw:` would fail as busy (#296).
        #[cfg(target_os = "linux")]
        let new_label = device_label(&device);
        #[cfg(target_os = "linux")]
        let single_open =
            || linux_reopen::must_close_current(self.output_label.as_deref(), new_label.as_deref());
        #[cfg(not(target_os = "linux"))]
        let single_open = || false;
        // An exclusive stream (WASAPI exclusive, or any ASIO driver) holds the endpoint until it
        // is dropped. Opening the replacement first would fail for both kinds while the old
        // stream kept playing, so release it first whenever the old or the new one is exclusive.
        // A low-latency shared stream holds the engine at its period (#297): released first,
        // its replacement asks for its own period instead of inheriting the old one.
        let asio = |host: &str| host == "ASIO";
        let new_host = cpal::traits::DeviceTrait::id(&device)
            .map(|id| id.host().name())
            .unwrap_or_default();
        let held = |host: &str| host == EXCLUSIVE_HOST || host == LOW_LATENCY_HOST || asio(host);
        // Only a usable low-latency twin holds the engine. When the driver offers no small
        // period (or the output has another host), the standard shared stream opens beside
        // the current one, as without the option.
        let low_latency = matches!(shared_twin, Some(Ok(Some(_))));
        let retired = self.stream.is_some()
            && (held(&self.output_path.host)
                || twin.is_some()
                || low_latency
                || asio(new_host)
                || card_exclusive
                || single_open());
        if retired {
            self.retire_lost_output();
        } else if self.stream.is_some() {
            crate::lan_mix::bridge::detach_current();
        }
        #[cfg(target_os = "linux")]
        claim.current_closed();
        let buffer_load = Arc::default();
        // Callbacks from the previous stream must not mark its replacement lost.
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let invalidated = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let opened = Self::open_stream(
            self.decks.clone(),
            device,
            Arc::clone(&lost),
            Arc::clone(&invalidated),
            Arc::clone(&buffer_load),
            twin,
            shared_twin,
        );
        #[cfg(target_os = "linux")]
        let opened = claim.opened(opened, &mut self.card_hold);
        let (s, rate, requested_buffer_frames, path) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                if retired {
                    // The old stream is gone and nothing replaced it: hand over to the
                    // recovery that reopens the configured route every 2 s, instead of decks
                    // that look as if they play in silence.
                    self.invalidated = Arc::new(std::sync::atomic::AtomicBool::new(true));
                    self.lost = Arc::new(std::sync::atomic::AtomicBool::new(true));
                }
                return Err(error);
            }
        };
        self.buffer_load = buffer_load;
        self.output_diagnostics = OutputDiagnostics::default();
        self.requested_buffer_frames = requested_buffer_frames;
        self.output_path = path;
        #[cfg(target_os = "linux")]
        {
            self.output_label = new_label;
            if let Some(line) = claim.log_line() {
                crate::applog::try_info(line);
            }
            claim.finish(&mut self.output_path, &mut self.card_hold);
        }
        self.lost = lost;
        self.invalidated = invalidated;
        self.stream = Some(s);
        self.parked = false;
        self.idle_since = None;
        self.device_rate = rate;
        self.prepare_censor_history(rate);
        self.error = None;
        crate::prefs_ext::stream_opts_worked();
        Ok(())
    }

    /// Called on the device owner, not in audio. Check and fill one enabled
    /// deck at a time so a rate change never prepares four new rings together.
    fn prepare_censor_history(&self, rate: u32) {
        for deck in &self.decks {
            let needs = {
                let state = deck.lock();
                let censor = &state.pads.censor;
                censor.on && !censor.regions.is_empty() && censor.needs_history(rate)
            };
            if !needs {
                continue;
            }
            if let Some(ring) = crate::pad_audio::CensorAudio::new_ring(rate) {
                let retired = {
                    let mut state = deck.lock();
                    state.pads.censor.replace_history(ring)
                };
                drop(retired);
            }
        }
    }

    /// Retire an invalid stream before retrying, including exclusive-mode streams.
    pub(crate) fn retire_lost_output(&mut self) {
        crate::lan_mix::bridge::detach_current();
        self.stream = None;
        #[cfg(target_os = "linux")]
        linux_reserve::pause(&self.card_hold);
        self.parked = false;
        self.idle_since = None;
        HP_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn lan_mix_ready(&self) -> bool {
        self.stream.is_some()
            && self.output_path.lan_stereo
            && !self.lost.load(std::sync::atomic::Ordering::Acquire)
    }

    /// An explicit LAN start can wake a compatible Linux device parked by idle output.
    pub(crate) fn lan_mix_needs_wakeup(&self) -> bool {
        self.parked && self.output_path.lan_stereo
    }

    /// Change mixer topology only at rest. Retire the previous callback before
    /// starting another (also works for exclusive ASIO devices). Reuse selected
    /// device recovery so a failed open can never leave the old mix playing.
    pub(crate) fn reopen_mixer(&mut self) {
        if !self.output_enabled {
            return;
        }
        self.retire_lost_output();
        for deck in &self.decks {
            let mut s = deck.lock();
            s.dsp.track_level = None;
            s.dsp.cue_level = None;
            s.dsp.att = 0;
            s.dsp.ramp = 0;
            s.dsp.was_playing = false;
        }
        self.invalidated = Arc::new(std::sync::atomic::AtomicBool::new(true));
        self.lost = Arc::new(std::sync::atomic::AtomicBool::new(true));
    }

    /// Whether a deck is playing and which track audio it holds (as an address), so the
    /// interface can tell when a faulted deck was restarted or reloaded (#128).
    pub(crate) fn fault_mark(&self, deck: usize) -> (bool, usize) {
        self.decks.get(deck).map_or((false, 0), |deck| {
            let s = deck.lock();
            (
                s.playing,
                s.audio
                    .as_ref()
                    .map_or(0, |audio| Arc::as_ptr(audio) as usize),
            )
        })
    }

    /// Stop one deck the output callback took out of the mix after repeated panics (#128).
    pub(crate) fn stop_deck_after_fault(&self, deck: usize) {
        if let Some(deck) = self.decks.get(deck) {
            let mut s = deck.lock();
            s.playing = false;
            s.search = 0.0;
            s.dk.jog = crate::deck::Jog::None;
            s.dk.jog_left = None;
            s.dk.warp = None;
            s.dk.arm_loop = None;
            s.slip_hold = false;
            s.slip_pos = None;
        }
    }

    /// Freeze every deck at its last position; discard pending seek/cue motions.
    pub(crate) fn pause_after_output_loss(&self) -> [bool; 4] {
        let mut playing = [false; 4];
        for (was_playing, deck) in playing.iter_mut().zip(&self.decks) {
            let mut s = deck.lock();
            *was_playing = s.playing;
            s.playing = false;
            s.search = 0.0;
            s.dk.jog = crate::deck::Jog::None;
            s.dk.jog_left = None;
            s.dk.warp = None;
            s.dk.arm_loop = None;
            s.dk.slip_return = false;
            s.dk.slip_reverse = false;
            s.slip_hold = false;
            s.slip_pos = None;
            s.held_slip_loop = None;
            s.ui_bend = 0.0;
            s.midi_jog_bend = 0.0;
            s.bend = 0.0;
        }
        playing
    }

    /// A stream renders the decks and publishes what it rendered (`DeckActivity`,
    /// `DECK_FEEDBACK`).
    fn renders(&self) -> bool {
        #[cfg(test)]
        if self.renders_for_test {
            return true;
        }
        self.stream.is_some()
    }

    /// What the interface paints of deck `deck` (play state, STEMS parts, SLIP hold), without
    /// waiting and, while a stream renders, without the deck lock (#60): from the output
    /// callback's last publication (at most one period old while it renders the deck), else
    /// from the deck if it is free, else from the last publication however old. For painting
    /// only: a change made earlier in the same frame can show one period later.
    pub(crate) fn deck_display(&self, deck: usize) -> DeckDisplay {
        use std::sync::atomic::Ordering::Relaxed;
        let (Some(state), Some(last)) = (self.decks.get(deck), self.shown_decks.get(deck)) else {
            return DeckDisplay::default();
        };
        #[cfg(test)]
        let counted = || DISPLAY_DECK_LOCKS.with(|n| n.set(n.get() + 1));
        let shown = 'read: {
            if !self.renders() {
                // Nothing renders these decks, so no callback can find this lock held.
                #[cfg(test)]
                counted();
                break 'read DeckDisplay::of(&state.lock());
            }
            let cell = &DECK_FEEDBACK[deck];
            // A read that overlapped a publication (a few stores) is tried again, as a
            // seqlock reader does; a stale one fails each time, at a cost of about a microsecond.
            for _ in 0..64 {
                if let Some(shown) = cell.read_flags(std::time::Duration::from_millis(100)) {
                    break 'read DeckDisplay::published(shown);
                }
                std::hint::spin_loop();
            }
            #[cfg(test)]
            counted();
            match state.try_lock() {
                Some(s) => DeckDisplay::of(&s),
                // Busy, and nothing recent published: what this deck showed last.
                None => return DeckDisplay::from_bits(last.load(Relaxed)),
            }
        };
        last.store(shown.bits(), Relaxed);
        shown
    }

    /// A deck's position (seconds) and whether it could take over as the automatic master,
    /// from the output callback's last render, without the deck lock (#60). None while no
    /// stream renders or the deck wasn't rendered in the last 100 ms: lock the deck instead.
    pub fn deck_reading(&self, deck: usize) -> Option<(f64, bool)> {
        self.stream.as_ref()?;
        self.buffer_load
            .decks
            .position(deck, std::time::Duration::from_millis(100))
            .map(|pos| (pos.seconds, pos.can_take_over))
    }

    /// For paint only: use the last audio block while playing normally. With a
    /// busy deck, keep its previous position and pause interpolation for this frame.
    pub(crate) fn waveform_position(&self, deck: usize) -> (f64, bool) {
        use std::sync::atomic::Ordering::Relaxed;
        let last = &self.shown_waveform_positions[deck];
        if self.stream.is_some() {
            if let Some(pos) = self
                .buffer_load
                .decks
                .position(deck, std::time::Duration::from_millis(25))
                .filter(|pos| pos.follows_playback)
            {
                // Use the rendered transport position rather than extrapolating
                // the old speed across a live jog nudge.
                last.store(pos.seconds.to_bits(), Relaxed);
                return (pos.seconds, !pos.midi_nudge);
            }
        }
        let Some(state) = self.decks[deck].try_lock() else {
            return (f64::from_bits(last.load(Relaxed)), false);
        };
        let seconds = state
            .audio
            .as_ref()
            .map_or(0.0, |audio| state.pos / f64::from(audio.sr.max(1)));
        last.store(seconds.to_bits(), Relaxed);
        (
            seconds,
            state.playing
                && state.dk.jog == crate::deck::Jog::None
                && state.search == 0.0
                && state.midi_jog_bend == 0.0,
        )
    }

    /// Drain a deck's stereo meter without contending with the audio callback.
    pub(crate) fn take_deck_peak(&self, deck: usize) -> [f32; 2] {
        self.buffer_load.decks.take_peaks(deck)
    }

    pub fn transport_running(&self) -> bool {
        // During playback the callback's own record answers without the deck locks (#60). A
        // stopped or just-started transport is confirmed under the locks, where a timed-out
        // lock in the callback costs nothing audible.
        if self.stream.is_some()
            && self
                .buffer_load
                .decks
                .running_recently(std::time::Duration::from_millis(250))
                == Some(true)
        {
            return true;
        }
        self.decks
            .iter()
            .enumerate()
            .any(|(index, deck)| deck_running(index, &deck.lock()))
    }

    /// Which decks are running, for the app log (#94): from the callback's published flags
    /// while it renders, otherwise from each deck without waiting for its lock.
    pub(crate) fn decks_running(&self) -> [bool; 4] {
        use std::sync::atomic::Ordering::Relaxed;
        if self.stream.is_some()
            && self
                .buffer_load
                .decks
                .running_recently(std::time::Duration::from_millis(250))
                .is_some()
        {
            return std::array::from_fn(|index| {
                self.buffer_load.decks.running[index].load(Relaxed)
            });
        }
        std::array::from_fn(|index| {
            self.decks[index]
                .try_lock()
                .is_some_and(|deck| deck_running(index, &deck))
        })
    }

    /// Linux ALSA plugins can keep servicing a silent stream after the decks stop.
    /// Keep a short cue/resume window before actually releasing the device.
    #[cfg(target_os = "linux")]
    pub fn service_output(
        &mut self,
        keep_ready: bool,
        running: bool,
    ) -> Option<std::time::Duration> {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        use std::time::{Duration, Instant};
        if !self.output_enabled || self.lost.load(Acquire) {
            return None;
        }
        if keep_ready || running {
            self.idle_since = None;
            if self.parked || (running && self.stream.is_none()) {
                // Both named and system-default routes go through the bounded,
                // off-thread finder. The app resolves only the configured route.
                self.parked = false;
                self.invalidated.store(true, Relaxed);
                self.lost.store(true, Release);
                return Some(Duration::ZERO);
            }
            return None;
        }
        self.stream.as_ref()?;
        let since = self.idle_since.get_or_insert_with(Instant::now);
        let remaining = Duration::from_secs(2).saturating_sub(since.elapsed());
        if !remaining.is_zero() {
            return Some(remaining);
        }
        crate::lan_mix::bridge::detach_current();
        self.stream = None;
        #[cfg(target_os = "linux")]
        linux_reserve::pause(&self.card_hold);
        self.parked = true;
        HP_ACTIVE.store(false, Relaxed);
        None
    }

    /// Elapsed time in the most recent output callback as a percentage of its buffer period.
    pub fn buffer_load_percent(&self) -> Option<f32> {
        self.stream.as_ref()?;
        Some(
            self.buffer_load
                .latest()
                .map_or(0.0, |(_, load_pct)| load_pct),
        )
    }

    /// Driver XRUNs and over-budget callbacks since the open output started (#296).
    pub(crate) fn output_counters(&self) -> Option<buffer_check::Counters> {
        use std::sync::atomic::Ordering::Relaxed;
        self.stream.as_ref()?;
        Some(buffer_check::Counters {
            xruns: self.buffer_load.driver_xruns.load(Relaxed),
            over_budget: self.buffer_load.over_budget.load(Relaxed),
        })
    }

    /// A reading for the guided buffer check (#296). Takes the peak callback load since the
    /// previous reading; the peak since the output opened stays as it is.
    pub(crate) fn buffer_check_reading(&self) -> Option<buffer_check::Reading> {
        let counters = self.output_counters()?;
        let peak = self
            .buffer_load
            .window_peak
            .swap(0, std::sync::atomic::Ordering::Relaxed);
        let delivered = self.buffer_load.latest().map(|(frames, _)| frames);
        Some(buffer_check::Reading {
            open_frames: self.requested_buffer_frames,
            counters,
            peak_load_pct: f32::from_bits(peak),
            delivered,
        })
    }

    pub fn buffer_load_history(&self) -> (f32, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            f32::from_bits(self.buffer_load.peak.load(Relaxed)),
            self.buffer_load.over_budget.load(Relaxed),
        )
    }

    /// Hand off aggregate diagnostics from UI context; the callback only updates atomics.
    pub(crate) fn report_output_diagnostics(&mut self, now: std::time::Instant) {
        use std::sync::atomic::Ordering::Relaxed;
        #[cfg(target_os = "linux")]
        if crate::live_env::audio_rt::take_demotion() {
            crate::applog::try_info("Audio thread ran past its realtime CPU limit and now runs at normal priority (SIGXCPU)".into());
        }
        if self.stream.is_none() {
            return;
        }
        let observed = OutputObservation {
            bounds: self.buffer_load.frame_bounds(),
            over_budget: self.buffer_load.over_budget.load(Relaxed),
            xruns: self.buffer_load.driver_xruns.load(Relaxed),
        };
        if self.output_diagnostics.observe(now, observed) {
            let bounds = observed.bounds.map_or_else(
                || "not yet observed".to_owned(),
                |(lo, hi)| {
                    if lo == hi {
                        lo.to_string()
                    } else {
                        format!("{lo}–{hi}")
                    }
                },
            );
            crate::applog::try_info(format!(
                "Audio output timing · delivered frames {bounds} · driver XRUNs {} · over-budget callbacks {}",
                observed.xruns, observed.over_budget,
            ));
        }
    }

    pub(crate) fn output_timing(&self) -> Option<OutputTiming> {
        self.stream.as_ref()?;
        let sample = self.buffer_load.latest();
        Some(OutputTiming {
            sample_rate_hz: self.device_rate,
            requested_frames: self.requested_buffer_frames,
            callback_frames: sample.map(|(frames, _)| frames),
            callback_frame_bounds: sample.and_then(|_| self.buffer_load.frame_bounds()),
            load_pct: sample.map(|(_, load_pct)| load_pct),
            path: self.output_path.clone(),
            latency: sample.and_then(|_| self.buffer_load.latency()),
        })
    }

    /// Start a resolved device. Recovery passes only the real selected route. With exclusive
    /// mode selected, a WASAPI output is first opened exclusively; if the endpoint refuses,
    /// the same output opens in shared mode and the reason is kept for the Audio page (#61).
    /// Low-latency shared mode works the same way, with its own twin (#297).
    #[allow(clippy::too_many_arguments)]
    fn open_stream(
        state: [Arc<Mutex<PlayState>>; 4],
        dev: cpal::Device,
        lost: Arc<std::sync::atomic::AtomicBool>,
        invalidated: Arc<std::sync::atomic::AtomicBool>,
        buffer_load: Arc<CallbackTiming>,
        twin: ExclusiveChoice,
        shared_twin: SharedChoice,
    ) -> Result<(cpal::Stream, u32, Option<u32>, OutputPath)> {
        use cpal::traits::DeviceTrait;
        let host = dev
            .id()
            .ok()
            .map_or("unknown host", |id| id.host().name())
            .to_string();
        let fallback = match twin {
            // Exclusive mode is off, or this output is exclusive by nature (ASIO).
            None | Some(Ok(None)) => None,
            Some(Ok(Some(exclusive))) => match Self::start_stream(
                state.clone(),
                &exclusive,
                lost.clone(),
                invalidated.clone(),
                buffer_load.clone(),
                EXCLUSIVE_HOST,
            ) {
                Ok((stream, rate, requested, lan_stereo)) => {
                    return Ok((
                        stream,
                        rate,
                        requested,
                        OutputPath {
                            host: EXCLUSIVE_HOST.into(),
                            lan_stereo,
                            ..OutputPath::default()
                        },
                    ));
                }
                Err(error) => Some(error.to_string()),
            },
            Some(Err(error)) => Some(output_failure(error).to_string()),
        };
        if let Some(reason) = &fallback {
            crate::applog::try_info(format!(
                "WASAPI exclusive mode unavailable, using shared mode: {reason}"
            ));
        }
        let low_latency_fallback = match shared_twin {
            // Low-latency shared mode is off, or this output belongs to another host (ASIO).
            None | Some(Ok(None)) => None,
            Some(Ok(Some(twin))) => match Self::start_stream(
                state.clone(),
                &twin.device,
                lost.clone(),
                invalidated.clone(),
                buffer_load.clone(),
                LOW_LATENCY_HOST,
            ) {
                Ok((stream, rate, requested, lan_stereo)) => {
                    let engine_period = *twin.period.lock();
                    if let Some(period) = engine_period {
                        crate::applog::try_info(format!(
                            "WASAPI low-latency shared mode: {}",
                            period.describe()
                        ));
                    }
                    return Ok((
                        stream,
                        rate,
                        requested,
                        OutputPath {
                            host: LOW_LATENCY_HOST.into(),
                            engine_period,
                            lan_stereo,
                            ..OutputPath::default()
                        },
                    ));
                }
                Err(error) => Some(error.to_string()),
            },
            Some(Err(error)) => Some(twin_refusal(&error)),
        };
        if let Some(reason) = &low_latency_fallback {
            crate::applog::try_info(format!(
                "WASAPI low-latency shared mode unavailable, using standard shared mode: {reason}"
            ));
        }
        let (stream, rate, requested, lan_stereo) =
            Self::start_stream(state, &dev, lost, invalidated, buffer_load, &host)?;
        Ok((
            stream,
            rate,
            requested,
            OutputPath {
                host,
                exclusive_fallback: fallback,
                low_latency_fallback,
                engine_period: None,
                lan_stereo,
            },
        ))
    }

    fn start_stream(
        state: [Arc<Mutex<PlayState>>; 4],
        dev: &cpal::Device,
        lost: Arc<std::sync::atomic::AtomicBool>,
        invalidated: Arc<std::sync::atomic::AtomicBool>,
        buffer_load: Arc<CallbackTiming>,
        host: &str,
    ) -> Result<(cpal::Stream, u32, Option<u32>, bool)> {
        use cpal::traits::StreamTrait;
        // Sample rate, buffer size and output channel pair from Preferences > Audio.
        let (cfg, config, route) = crate::prefs_ext::stream_config(dev)?;
        let (first_ch, second) = route.pairs();
        let external = matches!(route, mixer_route::OutputRoute::External { .. });
        let requested_buffer_frames = match config.buffer_size {
            cpal::BufferSize::Fixed(frames) => Some(frames),
            cpal::BufferSize::Default => None,
        };
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let lan_stereo = !external && channels >= 2 && rate == crate::lan_mix::bridge::RATE;
        let activity = Arc::clone(&buffer_load);
        let errors = Arc::clone(&buffer_load);
        let record_time = move |start: std::time::Instant,
                                samples: usize,
                                latency: Option<std::time::Duration>| {
            buffer_load.record(start.elapsed(), samples / channels, rate, latency);
        };
        let stereo_samples = conversion_capacity(&config, cfg.buffer_size()) / channels.max(1) * 2;
        let mut pair = vec![0.0; if channels == 2 { 0 } else { stereo_samples }];
        let mut cue = vec![0.0; if second.is_some() { stereo_samples } else { 0 }];
        let mut deck_recovery = StreamDecks::new();
        let mut master_gain = MasterGain::for_stream();
        let mut master_delay =
            (!external).then(|| crate::live_delay::MasterDelay::for_stream(rate));
        let stream_lost = Arc::clone(&lost);
        let fill = move |out: &mut [f32]| {
            if stream_lost.load(std::sync::atomic::Ordering::Acquire) {
                out.fill(0.0);
                return;
            }
            let lan_port = if lan_stereo {
                crate::lan_mix::bridge::try_audio_port()
            } else {
                None
            };
            let lan = lan_port.as_ref().and_then(|port| port.bridge());
            if !route_stereo_output(
                out,
                channels,
                first_ch,
                second,
                &mut pair,
                &mut cue,
                |a, b| {
                    if external {
                        render_external(&state, a, b, rate, &mut deck_recovery, &activity.decks);
                    } else {
                        render_cue_with_lan(
                            &state,
                            a,
                            b,
                            2,
                            rate,
                            &mut deck_recovery,
                            Some(&activity.decks),
                            &mut master_gain,
                            master_delay.as_mut(),
                            lan,
                        );
                    }
                },
            ) {
                OVERSIZED_OUTPUT_BUFFERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let on_error = move |e: cpal::Error| match e.kind() {
            // Keep only the count here: formatting or printing under load can induce more overruns.
            cpal::ErrorKind::Xrun => {
                errors
                    .driver_xruns
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            cpal::ErrorKind::DeviceNotAvailable => {
                lost.store(true, std::sync::atomic::Ordering::Release);
            }
            // The device is still there with another format (a sample-rate change, an ASIO
            // driver reset): the stream has to be built again (#61).
            cpal::ErrorKind::StreamInvalidated => {
                invalidated.store(true, std::sync::atomic::Ordering::Relaxed);
                lost.store(true, std::sync::atomic::Ordering::Release);
            }
            _ => eprintln!("audio error: {e}"),
        };
        let stream = build_output_stream(
            dev,
            &config,
            cfg.sample_format(),
            cfg.buffer_size(),
            fill,
            OutputFaults::master(),
            record_time,
            on_error,
        )?;
        // CPAL 0.18 builds every stream paused, on every host.
        stream.play().map_err(output_failure)?;
        let period = stream
            .buffer_size()
            .ok()
            .filter(|frames| *frames > 0)
            .map_or_else(String::new, |frames| {
                format!(
                    " · period {frames} frames ({:.2} ms)",
                    1000.0 * f64::from(frames) / f64::from(rate.max(1))
                )
            });
        crate::applog::try_info(format!(
            "audio output opened: {} · {host} · {rate} Hz · {channels} ch · {:?} · route {route:?} · buffer {}{period}",
            device_label(dev).unwrap_or_default(),
            cfg.sample_format(),
            requested_buffer_frames.map_or_else(|| "default".to_string(), |frames| format!("{frames} frames")),
        ));
        HP_ACTIVE.store(
            !external && second.is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );
        Ok((stream, rate, requested_buffer_frames, lan_stereo))
    }
}

/// The deck, effect, sampler and recorder buses are stereo on every physical interface.
fn route_stereo_output(
    out: &mut [f32],
    channels: usize,
    first: usize,
    phones: Option<usize>,
    pair: &mut [f32],
    cue: &mut [f32],
    mix: impl FnOnce(&mut [f32], &mut [f32]),
) -> bool {
    if channels == 0 || !out.len().is_multiple_of(channels) || (channels < 4 && phones.is_some()) {
        out.fill(0.0);
        return false;
    }
    if channels == 2 {
        mix(out, &mut []);
        return true;
    }
    let Some(stereo) = (out.len() / channels).checked_mul(2) else {
        out.fill(0.0);
        return false;
    };
    let Some(master) = pair.get_mut(..stereo) else {
        out.fill(0.0);
        return false;
    };
    let hp = match phones {
        Some(hp)
            if channels > 2
                && hp.checked_add(1).is_some_and(|r| r < channels)
                && hp.abs_diff(first) >= 2 =>
        {
            let Some(samples) = cue.get_mut(..stereo) else {
                out.fill(0.0);
                return false;
            };
            Some((hp, samples))
        }
        Some(_) => {
            out.fill(0.0);
            return false;
        }
        None => None,
    };
    if channels == 1 {
        mix(master, &mut []);
        for (sample, lr) in out.iter_mut().zip(master.chunks_exact(2)) {
            *sample = 0.5 * (lr[0] + lr[1]);
        }
        return true;
    }
    if !first.checked_add(1).is_some_and(|r| r < channels) {
        out.fill(0.0);
        return false;
    }
    let (hp_first, hp_mix) = hp.unwrap_or((0, &mut []));
    mix(master, hp_mix);
    for (i, (frame, lr)) in out
        .chunks_exact_mut(channels)
        .zip(master.chunks_exact(2))
        .enumerate()
    {
        frame.fill(0.0);
        frame[first..first + 2].copy_from_slice(lr);
        if phones.is_some() {
            frame[hp_first] = finite_or_silence(hp_mix[i * 2]);
            frame[hp_first + 1] = finite_or_silence(hp_mix[i * 2 + 1]);
        }
    }
    true
}

#[cfg(windows)]
#[derive(Default)]
struct MmcssRegistration {
    attempted: bool,
    // An opaque Win32 token. The callback must be Send before registration,
    // but a live registration belongs to the worker thread that created it.
    registration: Option<(usize, std::thread::ThreadId)>,
}

#[cfg(windows)]
impl MmcssRegistration {
    fn register(&mut self) {
        if self.attempted {
            return;
        }
        self.attempted = true;
        let mut task_index = 0;
        // "Pro Audio" is a built-in ASCII MMCSS task name. A disabled service
        // or unavailable task leaves the callback on its existing schedule.
        let handle = unsafe {
            windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsA(
                c"Pro Audio".as_ptr().cast(),
                &mut task_index,
            )
        };
        if !handle.is_null() {
            self.registration = Some((handle.expose_provenance(), std::thread::current().id()));
        }
    }
}

#[cfg(windows)]
impl Drop for MmcssRegistration {
    fn drop(&mut self) {
        // CPAL's WASAPI worker owns and drops its callback after the stream
        // ends. AvRevert must run on the same thread that registered the task.
        if let Some((handle, owner)) = self.registration {
            if std::thread::current().id() == owner {
                unsafe {
                    windows_sys::Win32::System::Threading::AvRevertMmThreadCharacteristics(
                        std::ptr::with_exposed_provenance_mut(handle),
                    );
                }
            }
        }
    }
}

/// Preview is a separate stream: never quarantine the performance rack for its faults.
#[derive(Clone, Copy)]
pub(crate) struct OutputFaults<'a> {
    panics: &'a AtomicU64,
    bypass: Option<&'a crate::fx_health::FxPanicLatch>,
    /// The performance output asks for realtime scheduling on Linux (#131); the preview
    /// output stays at the driver's own priority.
    realtime: bool,
}

impl OutputFaults<'_> {
    fn master() -> OutputFaults<'static> {
        OutputFaults {
            panics: &AUDIO_PANICS,
            bypass: Some(&FX_BYPASSED),
            realtime: true,
        }
    }
}

impl<'a> OutputFaults<'a> {
    pub(crate) fn preview(panics: &'a AtomicU64) -> Self {
        Self {
            panics,
            bypass: None,
            realtime: false,
        }
    }
}

/// Linux: realtime scheduling for the performance output's callback thread (#131), on the
/// kinds of output CPAL itself would promote.
#[cfg(target_os = "linux")]
fn realtime_for(
    faults: OutputFaults<'_>,
    device: &cpal::Device,
) -> Option<crate::live_env::audio_rt::AudioRealtime> {
    if !faults.realtime {
        return None;
    }
    crate::live_env::audio_rt::AudioRealtime::for_device(device)
}

/// Build a stream from a floating-point mix using the selected device's actual sample format.
pub(crate) fn build_output_stream(
    dev: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    supported_buffer: &cpal::SupportedBufferSize,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
    faults: OutputFaults<'static>,
    record_time: impl Fn(std::time::Instant, usize, Option<std::time::Duration>) + Send + 'static,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream> {
    use cpal::traits::DeviceTrait;
    // The decks' interpolation tables, built here rather than on the first callback.
    crate::sinc::warm();
    #[cfg(windows)]
    let mut mmcss = MmcssRegistration::default();
    let scratch_samples = conversion_capacity(config, supported_buffer);
    Ok(match format {
        cpal::SampleFormat::F32 => {
            #[cfg(target_os = "linux")]
            let mut realtime = realtime_for(faults, dev);
            dev.build_output_stream(
                *config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    #[cfg(windows)]
                    mmcss.register();
                    #[cfg(target_os = "linux")]
                    if let Some(realtime) = realtime.as_mut() {
                        realtime.promote();
                    }
                    let start = std::time::Instant::now();
                    fill_guarded(&mut fill, data, faults);
                    finish_float_output(data);
                    record_time(start, data.len(), output_latency(info));
                },
                on_error,
                None,
            )
            .map_err(output_failure)?
        }
        cpal::SampleFormat::I8 => converted_output::<i8>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::U8 => converted_output::<u8>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::I16 => converted_output::<i16>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::U16 => converted_output::<u16>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::I24 => converted_output::<cpal::I24>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::U24 => converted_output::<cpal::U24>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::I32 => converted_output::<i32>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::U32 => converted_output::<u32>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::I64 => converted_output::<i64>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::U64 => converted_output::<u64>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        cpal::SampleFormat::F64 => converted_output::<f64>(
            dev,
            config,
            scratch_samples,
            fill,
            faults,
            record_time,
            on_error,
        )?,
        other => anyhow::bail!("Unsupported output sample format: {other}"),
    })
}

fn converted_output<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    capacity: usize,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
    faults: OutputFaults<'static>,
    record_time: impl Fn(std::time::Instant, usize, Option<std::time::Duration>) + Send + 'static,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream> {
    use cpal::traits::DeviceTrait;
    let mut scratch = vec![0.0; capacity];
    #[cfg(windows)]
    let mut mmcss = MmcssRegistration::default();
    #[cfg(target_os = "linux")]
    let mut realtime = realtime_for(faults, device);
    Ok(device
        .build_output_stream(
            *config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                #[cfg(windows)]
                mmcss.register();
                #[cfg(target_os = "linux")]
                if let Some(realtime) = realtime.as_mut() {
                    realtime.promote();
                }
                let start = std::time::Instant::now();
                if !render_converted(data, &mut scratch, |samples| {
                    fill_guarded(&mut fill, samples, faults)
                }) {
                    OVERSIZED_OUTPUT_BUFFERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                record_time(start, data.len(), output_latency(info));
            },
            on_error,
            None,
        )
        .map_err(output_failure)?)
}

/// The driver's estimate of how long a callback's first sample takes to reach the converter.
/// Arithmetic only: safe in the callback.
fn output_latency(info: &cpal::OutputCallbackInfo) -> Option<std::time::Duration> {
    let stamp = info.timestamp();
    stamp
        .playback
        .checked_duration_since(stamp.callback)
        .filter(|latency| !latency.is_zero())
}

// Keep working storage off the callback, even for a variable driver period.
const DEFAULT_CONVERSION_SAMPLES: usize = 65_536;
const MAX_CONVERSION_SAMPLES: usize = 1_048_576;
pub(crate) static OVERSIZED_OUTPUT_BUFFERS: AtomicU64 = AtomicU64::new(0);

fn conversion_capacity(
    config: &cpal::StreamConfig,
    supported: &cpal::SupportedBufferSize,
) -> usize {
    let frames = match config.buffer_size {
        cpal::BufferSize::Fixed(n) => n,
        cpal::BufferSize::Default => match *supported {
            cpal::SupportedBufferSize::Range { max, .. } => max,
            cpal::SupportedBufferSize::Unknown => 0,
        },
    };
    (frames as usize)
        .saturating_mul(usize::from(config.channels))
        .clamp(DEFAULT_CONVERSION_SAMPLES, MAX_CONVERSION_SAMPLES)
}

fn render_converted<T: cpal::SizedSample + cpal::FromSample<f32>>(
    output: &mut [T],
    scratch: &mut [f32],
    render: impl FnOnce(&mut [f32]),
) -> bool {
    let Some(samples) = scratch.get_mut(..output.len()) else {
        // A driver may ignore its requested period. Do not split a mixer render
        // or advance playback for audio we cannot deliver. Unsigned PCM silence
        // is the midpoint, not the integer zero.
        output.fill(T::from_sample(0.0));
        return false;
    };
    samples.fill(0.0);
    render(samples);
    convert_output(output, samples);
    true
}

thread_local! {
    static IN_OUTPUT_CALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn in_output_callback() -> bool {
    IN_OUTPUT_CALLBACK
        .try_with(std::cell::Cell::get)
        .unwrap_or(false)
}

/// Scope the lightweight panic hook to actual callback work, even through unwinding.
struct OutputCallbackScope(bool);

impl OutputCallbackScope {
    fn enter() -> Self {
        Self(IN_OUTPUT_CALLBACK.replace(true))
    }
}

impl Drop for OutputCallbackScope {
    fn drop(&mut self) {
        IN_OUTPUT_CALLBACK.set(self.0);
    }
}

/// Run one output callback's `fill` and keep a panic inside it: the buffer is silenced, the
/// panic counted, and the effects rack bypassed only for faults in its own stream. The
/// UI reports the counter later; the real-time panic hook does not print or capture a backtrace.
fn fill_guarded(fill: &mut impl FnMut(&mut [f32]), data: &mut [f32], faults: OutputFaults<'_>) {
    let _callback = OutputCallbackScope::enter();
    // Decaying filter and feedback state must not fall into slow subnormal arithmetic (#121).
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fill(data))).is_err() {
        data.fill(0.0);
        if let Some(bypass) = faults.bypass {
            bypass.record_fault();
        }
        faults
            .panics
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The device stage for a native float stream: the same bound `convert_output` gives every
/// other format (no non-finite samples, overs rounded by the knee), so the master and the
/// headphones never reach a float driver above full scale (#120).
fn finish_float_output(data: &mut [f32]) {
    for sample in data.iter_mut() {
        *sample = soft_limit(finite_or_silence(*sample));
    }
}

fn convert_output<T: cpal::SizedSample + cpal::FromSample<f32>>(out: &mut [T], input: &[f32]) {
    for (dst, &sample) in out.iter_mut().zip(input) {
        // Float devices also expect normalized PCM. Keep internal mixing headroom,
        // but do not send overs or non-finite samples to any physical output.
        *dst = T::from_sample(soft_limit(finite_or_silence(sample)));
    }
}

/// Catmull-Rom interpolation between y1 (t = 0) and y2 (t = 1): what the decks and their
/// separated parts read with before the band-limited kernel (#123), kept as a reference.
#[cfg(test)]
fn cubic(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c = -0.5 * y0 + 0.5 * y2;
    ((a * t + b) * t + c) * t + y1
}

/// How much faster or slower (frames per frame) a deck at the file's own rate and speed may
/// run to settle on a whole frame (see `render_signal`).
const UNIT_GLIDE: f64 = 0.002;

// ---------------------------------------------------------------------- deck DSP

/// The three positions published for the XDJ-RX3 hardware curve switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareCrossfader {
    Through,
    Gradual,
    Sharp,
}

impl HardwareCrossfader {
    pub fn from_switch(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Through),
            64 => Some(Self::Gradual),
            127 => Some(Self::Sharp),
            _ => None,
        }
    }
}

/// Both the immediate MIDI path and the UI mixer apply the same gain law.
pub fn performance_crossfader_gains(pos: f32, curve: Option<HardwareCrossfader>) -> (f32, f32) {
    match curve {
        None => crossfader_gains(pos),
        Some(HardwareCrossfader::Through) => (1.0, 1.0),
        Some(HardwareCrossfader::Gradual) => crate::deck::crossfader_curve(pos, 0),
        Some(HardwareCrossfader::Sharp) => crate::deck::crossfader_curve(pos, 32),
    }
}

pub fn routed_crossfader_gains(
    pos: f32,
    hardware: Option<HardwareCrossfader>,
    bank: u8,
) -> (f32, f32) {
    if hardware.is_some() {
        performance_crossfader_gains(pos, hardware)
    } else {
        crate::deck::crossfader_curve(pos, bank)
    }
}

/// Crossfader law for a position `x` from 0.0 (deck A's end) to 1.0 (deck B's end): both decks
/// at full level in the middle, the far deck falling smoothly (a quarter sine) to silence over
/// its half of the travel. Returns (gain of A, gain of B).
pub fn crossfader_gains(x: f32) -> (f32, f32) {
    let x = x.clamp(0.0, 1.0);
    let g = |d: f32| (std::f32::consts::FRAC_PI_2 * (2.0 * d).clamp(0.0, 1.0)).sin();
    (g(1.0 - x), g(x))
}

/// How far through its beat a deck is at `t` seconds: 0.0 on a beat, 0.5 halfway to the
/// next. Before the first and after the last beat the nearest interval is continued. None
/// without at least two beats.
pub fn beat_phase(beats: &[f64], t: f64) -> Option<f64> {
    if beats.len() < 2 {
        return None;
    }
    let n = beats.len();
    let i = beats.partition_point(|b| *b <= t);
    let (a, len) = if i == 0 {
        (beats[0], beats[1] - beats[0])
    } else if i >= n {
        (beats[n - 1], beats[n - 1] - beats[n - 2])
    } else {
        (beats[i - 1], beats[i] - beats[i - 1])
    };
    if len <= 0.0 {
        return None;
    }
    Some(((t - a) / len).rem_euclid(1.0))
}

/// Where `t` is on the beat grid, in beats from its first beat (whole part = the beat's
/// number, fraction = `beat_phase`). For Beat FX quantize.
pub fn beat_pos(beats: &[f64], t: f64) -> Option<f64> {
    let phase = beat_phase(beats, t)?;
    let i = beats.partition_point(|b| *b <= t);
    Some(if i == 0 {
        ((t - beats[0]) / (beats[1] - beats[0])).floor() + phase
    } else {
        (i - 1) as f64
            + if i >= beats.len() {
                ((t - beats[i - 1]) / (beats[i - 1] - beats[i - 2])).floor()
            } else {
                0.0
            }
            + phase
    })
}

/// Beat phase of the follower minus the master's, wrapped to -0.5..0.5 beats (positive: the
/// follower is ahead).
pub fn phase_error(follower: &[f64], t_f: f64, master: &[f64], t_m: f64) -> Option<f64> {
    let e = beat_phase(follower, t_f)? - beat_phase(master, t_m)?;
    Some((e + 0.5).rem_euclid(1.0) - 0.5)
}

/// Speed correction (fraction of normal speed) that pulls a phase error of `e` beats back to
/// zero: proportional, at most 8 %, nothing inside a 0.3 % dead zone.
pub fn sync_correction(e: f64) -> f64 {
    if e.abs() < 0.003 {
        0.0
    } else {
        (-e).clamp(-0.08, 0.08)
    }
}

/// The speed at which a track of `own_bpm` plays at `master_bpm`. When the tempos are nearer
/// an octave apart the half or double speed is matched instead (a 70 BPM track against 140).
pub fn sync_rate(master_bpm: f64, own_bpm: f64) -> f64 {
    if master_bpm <= 0.0 || own_bpm <= 0.0 {
        return 1.0;
    }
    // (rekordbox's thresholds: half under 2/3 of the master's BPM, double over 1.5 times.)
    master_bpm * crate::deck::sync_rate_auto(master_bpm, own_bpm) / own_bpm
}

/// One second-order filter section for both channels (transposed direct form II).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    /// kind: 0 low-pass, 1 high-pass, 2 all-pass; Butterworth Q.
    fn set(&mut self, kind: u8, f: f32, rate: f32) {
        let w = 2.0 * std::f32::consts::PI * (f / rate).min(0.45);
        let (sn, cs) = w.sin_cos();
        let alpha = sn / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b = match kind {
            0 => [(1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0],
            1 => [(1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0],
            _ => [1.0 - alpha, -2.0 * cs, 1.0 + alpha],
        };
        self.b = [b[0] / a0, b[1] / a0, b[2] / a0];
        self.a = [-2.0 * cs / a0, (1.0 - alpha) / a0];
    }
    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b[0] * x + self.z1[ch];
        self.z1[ch] = self.b[1] * x - self.a[0] * y + self.z2[ch];
        self.z2[ch] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Crossover frequencies of the isolator (Hz): LOW below the first, HIGH above the second.
/// rekordbox's isolator crossovers (`Isolator::applyFilter`, 0x102ab9828 in 7.2.19).
pub const ISO_LOW_HZ: f32 = 284.0;
pub const ISO_HIGH_HZ: f32 = 4649.0;

/// 3-band isolator: fourth-order Linkwitz-Riley crossovers, whose bands add back to the
/// input's level at every frequency (the low band passes an all-pass matching the upper
/// crossover's phase), so with all three bands on it is inaudible and each band can be
/// switched off completely.
#[derive(Clone, Copy, Default)]
pub struct Iso3 {
    rate: u32,
    lp1: [Biquad; 2],
    hp1: [Biquad; 2],
    lp2: [Biquad; 2],
    hp2: [Biquad; 2],
    ap: Biquad,
    /// Band gains in use (moving toward the deck's `eq_gain`).
    g: [f32; 3],
}

impl Iso3 {
    pub fn new() -> Iso3 {
        Iso3 {
            g: [1.0; 3],
            ..Default::default()
        }
    }
    fn prepare(&mut self, rate: u32) {
        if self.rate == rate {
            return;
        }
        *self = Iso3 {
            rate,
            g: self.g,
            ..Default::default()
        };
        let r = rate as f32;
        for k in 0..2 {
            self.lp1[k].set(0, ISO_LOW_HZ, r);
            self.hp1[k].set(1, ISO_LOW_HZ, r);
            self.lp2[k].set(0, ISO_HIGH_HZ, r);
            self.hp2[k].set(1, ISO_HIGH_HZ, r);
        }
        self.ap.set(2, ISO_HIGH_HZ, r);
    }
    /// One sample of channel `ch` with the band gains `g`.
    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let low = self.lp1[0].run(ch, x);
        let low = self.lp1[1].run(ch, low);
        let rest = self.hp1[0].run(ch, x);
        let rest = self.hp1[1].run(ch, rest);
        let mid = self.lp2[0].run(ch, rest);
        let mid = self.lp2[1].run(ch, mid);
        let high = self.hp2[0].run(ch, rest);
        let high = self.hp2[1].run(ch, high);
        self.g[0] * self.ap.run(ch, low) + self.g[1] * mid + self.g[2] * high
    }
    /// A mono signal through the isolator at fixed band gains (tests and offline use).
    #[allow(dead_code)]
    pub fn process(rate: u32, gains: [f32; 3], x: &[f32]) -> Vec<f32> {
        let mut iso = Iso3::new();
        iso.prepare(rate);
        iso.g = gains;
        x.iter().map(|v| iso.run(0, *v)).collect()
    }
}

/// The loaded audio as the callback reads it: the original mix and, once the track is
/// separated, its parts, each with the gain in force for the frame being rendered.
///
/// As rekordbox 7.2.19 mixes them (`StretchableAudioSource::read`, 0x10287fa18): while no
/// part is muted or moved off unity, only the original file plays (bit for bit); otherwise
/// the original fades out and the audible parts fade in. The instruments part is what is
/// left of the mix after the other parts, so all parts together are always the mix.
struct Src<'a> {
    audio: &'a Decoded,
    frames: usize,
    stems: Option<&'a crate::stems::Stems>,
    preview: Option<(&'a crate::stems::Live, usize)>,
    /// Gains for this frame: the original, then drums, bass, other, vocals.
    g: std::cell::Cell<[f32; 5]>,
    stem_ratio: f64,
    /// The output's rate (the band-limited read picks a shorter kernel when every image is
    /// ultrasonic, `sinc::read`).
    out_rate: u32,
}

impl Src<'_> {
    /// Left and right at source frame `p` (fractional), read at `rate` source frames per
    /// output frame (which sets the band-limiting filter's cutoff, `sinc::read`).
    #[inline]
    fn at(&self, p: f64, rate: f64) -> (f32, f32) {
        self.read::<false>(p, rate, [0.0; 4]).0
    }

    /// Full deck and its dry contribution, interpolated at the same position.
    /// The normal player and sampler never request the second signal.
    // Inline so non-split readers can discard the additional return value.
    #[inline(always)]
    fn read<const SPLIT: bool>(
        &self,
        p: f64,
        rate: f64,
        bypass: [f32; 4],
    ) -> ((f32, f32), [f32; 2]) {
        let p = p.max(0.0);
        // Band-limited (windowed-sinc) interpolation whose cutoff follows the read rate, so a
        // file at another rate, a tempo or a key change leaves no images or aliases (#123).
        // Whole frames at the file's own rate are the samples themselves.
        let (ol, or) = crate::sinc::read(&self.audio.samples, self.frames, p, rate, self.out_rate);
        let g = self.g.get();
        let original = g == [1.0, 0.0, 0.0, 0.0, 0.0];
        if !SPLIT && original {
            return ((ol, or), [0.0; 2]);
        }
        // Never send an unfinished part of a progressive separation into a
        // selective effect. A seek may jump beyond the ready prefix mid-block.
        let unavailable = ((ol, or), [ol, or]);
        let sp = p * self.stem_ratio;
        let (len, ready) = match (self.stems, self.preview) {
            (Some(st), _) => (st.len, st.len),
            (None, Some((live, ready))) => (live.len(), ready),
            _ => return ((ol * g[0], or * g[0]), [ol * g[0], or * g[0]]),
        };
        if len < 2 {
            return unavailable;
        }
        let sp = sp.min((len - 1) as f64);
        // The parts are read exactly as the original is, with the same band-limited kernel at
        // the parts' own rate (#123). A cubic here disagreed with the original's kernel at every
        // fractional read, and the instruments (the mix less the other parts) kept the
        // difference: treble of a muted part leaked back at another output rate or a tempo.
        let kernel = crate::sinc::Read::new(len, sp, rate * self.stem_ratio, self.out_rate);
        let (first, last) = kernel.span();
        if last >= ready {
            // A seek, loop or jog can immediately reach an unfinished portion of the track.
            return unavailable;
        }
        let pair = |src: usize| -> Option<(f32, f32)> {
            let (l, r) = (2 * src, 2 * src + 1);
            if let Some(st) = self.stems {
                return Some(kernel.planes(
                    &st.data[l * len..(l + 1) * len],
                    &st.data[r * len..(r + 1) * len],
                ));
            }
            let live = self.preview?.0;
            if let (Some(sl), Some(sr)) = (
                live.plane_span(l, first, last + 1),
                live.plane_span(r, first, last + 1),
            ) {
                return Some(kernel.planes_from(first, sl, sr));
            }
            // Reading across the boundary between two finished slabs, frame by frame. Every
            // frame below `ready` is published.
            let whole = std::cell::Cell::new(true);
            let at = kernel.frames(|k| match (live.sample(l, k), live.sample(r, k)) {
                (Some(a), Some(b)) => (a, b),
                _ => {
                    whole.set(false);
                    (0.0, 0.0)
                }
            });
            whole.get().then_some(at)
        };
        // Isolate a bad separation sample before deriving the instruments
        // residual. Even a muted part would otherwise contribute 0 * NaN.
        let part =
            |src: usize| pair(src).map(|(l, r)| (finite_or_silence(l), finite_or_silence(r)));
        let (Some(d), Some(b), Some(v)) = (part(0), part(1), part(3)) else {
            return unavailable;
        };
        // Instruments: the mix less drums, bass and vocals.
        let o = (ol - d.0 - b.0 - v.0, or - d.1 - b.1 - v.1);
        let mixed = if SPLIT && original {
            (ol, or)
        } else {
            (
                g[0] * ol + g[1] * d.0 + g[2] * b.0 + g[3] * o.0 + g[4] * v.0,
                g[0] * or + g[1] * d.1 + g[2] * b.1 + g[3] * o.1 + g[4] * v.1,
            )
        };
        let dry = if SPLIT {
            // Gain from both sides of the original-to-stems crossfade.
            let [gd, gb, go, gv] = std::array::from_fn(|i| bypass[i] * (g[0] + g[i + 1]));
            [
                gd * d.0 + gb * b.0 + go * o.0 + gv * v.0,
                gd * d.1 + gb * b.1 + go * o.1 + gv * v.1,
            ]
        } else {
            [0.0; 2]
        };
        if ready < len {
            // Blend into the original over the 3.3 ms before reads reach the end of a growing
            // prefix, so the parts have faded out where the kernel's reach first needs an
            // unfinished frame.
            let edge = (ready - 1 - (last - sp as usize)) as f64;
            let wet = ((edge - sp)
                / (STEM_RAMP_SECS as f64 * crate::stems::htdemucs::SAMPLE_RATE as f64))
                .clamp(0.0, 1.0) as f32;
            (
                (ol + wet * (mixed.0 - ol), or + wet * (mixed.1 - or)),
                [ol + wet * (dry[0] - ol), or + wet * (dry[1] - or)],
            )
        } else {
            (mixed, dry)
        }
    }
    /// Low-pass both channels before subsampling for the alignment search. A triangle
    /// (two boxcars) has its first null at the search sample rate. Only the similarity
    /// measure uses this filter, never the signal sent to the mixer.
    #[inline]
    fn alignment(&self, i: isize, width: isize) -> (f32, f32) {
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for q in (1 - width)..width {
            let k = (i + q).clamp(0, self.frames as isize - 1) as usize * 2;
            let weight = (width - q.abs()) as f32;
            l += self.audio.samples[k] * weight;
            r += self.audio.samples[k + 1] * weight;
        }
        let scale = 1.0 / (width * width) as f32;
        ((l + r) * scale, (l - r) * scale)
    }
}

const ST_WIN: usize = 16384;
const ST_TMPL: usize = 1024;

#[cfg(test)]
thread_local! {
    /// Multiply-adds the grain searches made on this thread: filter taps and template points
    /// scored (#317 bounds the work per grain).
    static PICK_WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[inline]
fn pick_work(n: usize) {
    PICK_WORK.with(|w| w.set(w.get() + n as u64));
}

#[cfg(not(test))]
#[inline(always)]
fn pick_work(_: usize) {}

/// The 48 kHz grain search's work in multiply-adds: every other lag of +/-12 ms (577 lags)
/// over a 240-point template (#317).
const FULL_SEARCH_WORK: usize = 577 * 240;

/// The source frames a grain search's template spans (its last point's offset).
fn off_last(off: &[u32]) -> usize {
    off.last().map_or(0, |&o| o as usize)
}

/// The coarse lag grid (frames) for a search of +/-`delta` frames over an `m`-point template
/// spanning `cover` frames, or None when the full search costs no more than the 48 kHz one
/// (44.1 and 48 kHz outputs with files up to 48 kHz: the search they always had). The grid is
/// the finest whose coarse search, every `c` frames over a point every `2c`, stays within that
/// work.
fn coarse_step(delta: usize, m: usize, cover: usize) -> Option<usize> {
    if (delta + 1) * m <= FULL_SEARCH_WORK {
        return None;
    }
    let mut c = 2;
    while (2 * delta / c + 1) * (cover / (2 * c) + 1) > FULL_SEARCH_WORK {
        c += 1;
    }
    Some(c)
}

/// Reads a sampler clip: plainly, or through the time stretcher when its pitch is held (MT)
/// while its speed follows the sampler's BPM.
pub struct ClipReader {
    st: Stretch,
}

impl ClipReader {
    pub fn new() -> ClipReader {
        // Tests read clips without a player or an output stream: build the decks' tables
        // here so their reads don't depend on which test ran first.
        #[cfg(test)]
        crate::sinc::warm();
        ClipReader { st: Stretch::new() }
    }
    pub fn reset(&mut self) {
        self.st.active = false;
    }
    /// Left and right at source frame `pos`. `step`: source frames the position moves per
    /// output frame; `pitch_step`: source frames per output frame the sound is read at.
    #[inline]
    pub fn frame(
        &mut self,
        audio: &Decoded,
        pos: f64,
        step: f64,
        pitch_step: f64,
        hop: usize,
        out_rate: u32,
    ) -> (f32, f32) {
        let src = Src {
            audio,
            frames: audio.frames(),
            stems: None,
            preview: None,
            g: std::cell::Cell::new([1.0, 0.0, 0.0, 0.0, 0.0]),
            stem_ratio: 1.0,
            out_rate,
        };
        if (step - pitch_step).abs() > 1e-9 {
            // A grain reads on at the pitch's rate while the position moves at `step`, so its
            // sound falls behind (or runs ahead) by up to hop x (step - pitch) frames before
            // the next grain starts. Starting each grain half of that ahead keeps a beat of a
            // tempo-synced loop within half a grain's drift of its place instead of always late.
            let lead = 0.5 * hop as f64 * (step - pitch_step);
            // A loop's wrap (the position goes back by more than a grain) starts a new grain
            // at once: fading into it would soften the first beat of every pass.
            if self.st.active && pos + lead < self.st.expect - hop as f64 {
                self.st.active = false;
            }
            let out = self.st.frame(&src, pos + lead, pitch_step, hop);
            // Where the next frame is expected: without this every frame looked like a seek
            // and the stretcher never got past the first sample of a grain.
            self.st.expect = pos + lead + step;
            out
        } else {
            self.st.active = false;
            src.at(pos, step)
        }
    }
}

/// The sampler deck joins the mix after the decks (before the master's effects and limiter).
/// With `rack`, and the sampler assigned to a Beat FX unit or CFX set to act on it, its mix
/// goes through them before the sampler's master and headphones sends.
fn mix_sampler(
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    rack: Option<&mut crate::fx::Rack>,
    wait: &mut std::time::Duration,
) {
    if channels != 2 {
        return;
    }
    if let Some(mut g) = lock_for_audio(&crate::sampler::SAMPLER, &SAMPLER_LOCK_TIMEOUTS, wait) {
        if let Some(e) = g.as_deref_mut() {
            let fx = rack.filter(|r| r.sampler_in_use());
            e.direct = fx.is_none();
            e.process(out, cue, rate);
            // What the pads show, for the interface to read without this lock (#60).
            crate::sampler::DISPLAY.publish(e);
            if let Some(rack) = fx {
                let buf = e.mix_mut(out.len() / 2);
                crate::fx_health::RACK_HEALTH.process_bus(crate::fx::SAMPLER, buf, |samples| {
                    rack.process(crate::fx::SAMPLER, samples, rate);
                });
                e.mix_sends(out, cue, rate);
            }
        }
    }
    test_panic_point(SOURCE_SAMPLER);
}

/// The sampler deck is the sync master: BEAT SYNC followers hold their beats on its clock.
pub static SAMPLER_MASTER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Time stretcher (WSOLA: waveform-similarity overlap-add). The output is made of 40 ms
/// grains of the source, read at the wanted pitch and cross-faded every 20 ms; each new grain
/// starts where the play position says, moved by up to ±12 ms to the place where it best
/// continues the grain before it, so periodic material stays in phase across the joins. The
/// play position itself advances at exactly the wanted speed. It reads the source directly
/// (nothing is queued, no latency) and its buffers are allocated once, off the audio thread.
struct Stretch {
    active: bool,
    /// Source frame where the grain fading in began, and the one fading out.
    cur: f64,
    prev: f64,
    /// The two grains are the same stretch of audio (nothing to cross-fade).
    same: bool,
    /// Output frames into the current hop, and the hop length.
    n: usize,
    hop: usize,
    /// Source frames per output frame the grains are read at.
    ps: f64,
    /// The play position after the last frame, to notice seeks and loop jumps.
    expect: f64,
    win: Vec<f32>,
    tmpl: Vec<f32>,
    off: Vec<u32>,
}

impl Stretch {
    fn new() -> Stretch {
        Stretch {
            active: false,
            cur: 0.0,
            prev: 0.0,
            same: true,
            n: 0,
            hop: 882,
            ps: 1.0,
            expect: 0.0,
            win: vec![0.0; ST_WIN],
            tmpl: vec![0.0; ST_TMPL],
            off: vec![0; ST_TMPL],
        }
    }

    /// Where the next grain starts: near `nominal`, at the offset (within ±12 ms) whose audio
    /// best matches what follows the current grain (`natural`).
    fn pick(&mut self, src: &Src, nominal: f64, natural: f64) -> f64 {
        if (nominal - natural).abs() < 1e-6 {
            return natural;
        }
        let sr = src.audio.sr as f64;
        let mut dec = 4usize;
        while self.hop / dec > ST_TMPL {
            dec *= 2;
        }
        let d = self.ps * dec as f64;
        let mut m = (self.hop / dec).max(1);
        let delta = ((0.012 * sr) as usize).clamp(8, ST_WIN / 4);
        while m > 8 && 2 * delta + (m as f64 * d) as usize + 4 > ST_WIN {
            m /= 2;
        }
        let span = 2 * delta + ((m - 1) as f64 * d).round() as usize + 2;
        if span > ST_WIN {
            return nominal;
        }
        // Use the stronger of mid and side for one common stereo lag. A mono
        // sum alone can lose the entire signal. Reuse the candidate scratch
        // until we know which projection to search.
        let width = d.round().clamp(1.0, 16.0) as isize;
        let (mut mid, mut side) = (0.0f32, 0.0f32);
        for j in 0..m {
            self.off[j] = (j as f64 * d).round() as u32;
            let (a, b) = src.alignment(natural.floor() as isize + self.off[j] as isize, width);
            self.tmpl[j] = a;
            self.win[j] = b;
            mid += a * a;
            side += b * b;
        }
        if mid.max(side) < 1e-9 {
            return nominal;
        }
        if side > mid {
            self.tmpl[..m].copy_from_slice(&self.win[..m]);
        }
        // Match both windows at identical whole-frame offsets, carrying the
        // outgoing grain's fractional position across the join.
        let fraction = natural - natural.floor();
        let base = (nominal - fraction).round() as isize - delta as isize;
        // #317: scoring every other lag over the whole template costs (delta + 1) x m
        // multiply-adds, which grows with the file's rate times the output's: 16 times the
        // 48 kHz search at 192 kHz, a whole 512-frame period in one callback. Above the 48 kHz
        // search's work the search is coarse first (`pick_coarse`); below it, as it was.
        let cover = off_last(&self.off[..m]);
        if let Some(c) = coarse_step(delta, m, cover) {
            return self.pick_coarse(src, (nominal, natural, base), (delta, m, d), side > mid, c);
        }
        for (i, w) in self.win[..span].iter_mut().enumerate() {
            let (a, b) = src.alignment(base + i as isize, width);
            *w = if side > mid { b } else { a };
        }
        pick_work((m + span) * (2 * width as usize - 1));
        let (tmpl, off, win) = (&self.tmpl[..m], &self.off[..m], &self.win[..span]);
        let score = |k: usize| -> f32 {
            pick_work(m);
            let (mut c, mut e) = (0.0f32, 0.0f32);
            for j in 0..m {
                let v = win[k + off[j] as usize];
                c += tmpl[j] * v;
                e += v * v;
            }
            c / (e + 1e-9).sqrt()
        };
        let (mut best, mut best_k) = (f32::MIN, delta);
        let mut k = 0;
        while k <= 2 * delta {
            let sc = score(k);
            if sc > best {
                best = sc;
                best_k = k;
            }
            k += 2;
        }
        for k in [best_k.saturating_sub(1), (best_k + 1).min(2 * delta)] {
            let sc = score(k);
            if sc > best {
                best = sc;
                best_k = k;
            }
        }
        let start = (base + best_k as isize) as f64 + fraction;
        if start == natural {
            return natural;
        }
        // Refine the correlation peak below one frame. Using the transport's
        // fractional position here would introduce a fresh phase step every hop.
        let mut lag = 0.0;
        if best_k > 0 && best_k < 2 * delta {
            let (lo, hi) = (score(best_k - 1), score(best_k + 1));
            let curvature = (best - lo) + (best - hi);
            if curvature > 0.0 {
                lag = (0.5 * (hi - lo) / curvature).clamp(-0.5, 0.5) as f64;
            }
        }
        (start + lag).clamp(nominal - delta as f64, nominal + delta as f64)
    }

    /// `pick` above the 48 kHz search's work (#317): the best lag on a coarse grid of `c`
    /// frames (`coarse_lag`), then every lag within `c` of it scored over the template of
    /// `pick`, and the parabola. `self.tmpl` and `self.off` hold that template (projection
    /// `side`), `base` is the window's first frame (lag 0), lags run to 2 x `delta`. Kept out
    /// of line so the 44.1 and 48 kHz search compiles as it did.
    #[inline(never)]
    fn pick_coarse(
        &mut self,
        src: &Src,
        (nominal, natural, base): (f64, f64, isize),
        (delta, m, d): (usize, usize, f64),
        side: bool,
        c: usize,
    ) -> f64 {
        let lags = 2 * delta;
        let at = natural.floor() as isize;
        let cover = off_last(&self.off[..m]);
        let k = self.coarse_lag(src, base, at, lags, cover, c, side);
        let (lo, hi) = (k.saturating_sub(c), (k + c).min(lags));
        // Around the coarse lag the template's own points need no wide filter: the lag grid is
        // one frame, so no peak falls between two lags (and a narrow filter keeps the treble
        // that places the peak). The template again, through the narrower filter, if needed.
        let wide = d.round().clamp(1.0, 16.0) as isize;
        let width = wide.min(4);
        if width != wide {
            for j in 0..m {
                let (a, b) = src.alignment(at + self.off[j] as isize, width);
                self.tmpl[j] = if side { b } else { a };
            }
        }
        // The window covers the lags searched and a neighbour either side (for the parabola).
        let wlo = lo.saturating_sub(1);
        let wspan = (hi + 1).min(lags) - wlo + cover + 1;
        for (i, w) in self.win[..wspan].iter_mut().enumerate() {
            let (a, b) = src.alignment(base + (wlo + i) as isize, width);
            *w = if side { b } else { a };
        }
        pick_work((m + wspan) * (2 * width as usize - 1));
        let (tmpl, off, win) = (&self.tmpl[..m], &self.off[..m], &self.win[..wspan]);
        let score = |k: usize| -> f32 {
            pick_work(m);
            let k = k - wlo;
            let (mut c, mut e) = (0.0f32, 0.0f32);
            for j in 0..m {
                let v = win[k + off[j] as usize];
                c += tmpl[j] * v;
                e += v * v;
            }
            c / (e + 1e-9).sqrt()
        };
        let (mut best, mut best_k) = (f32::MIN, lo);
        for k in lo..=hi {
            let sc = score(k);
            if sc > best {
                best = sc;
                best_k = k;
            }
        }
        let fraction = natural - natural.floor();
        let start = (base + best_k as isize) as f64 + fraction;
        if start == natural {
            return natural;
        }
        let mut lag = 0.0;
        if best_k > 0 && best_k < lags {
            let (lo, hi) = (score(best_k - 1), score(best_k + 1));
            let curvature = (best - lo) + (best - hi);
            if curvature > 0.0 {
                lag = (0.5 * (hi - lo) / curvature).clamp(-0.5, 0.5) as f64;
            }
        }
        (start + lag).clamp(nominal - delta as f64, nominal + delta as f64)
    }

    /// The best of the lags `0, c, 2c .. lags` (frames after `base`), scored over a template
    /// of the grain's continuation at `at` with a point every `2c` frames, low-passed to match
    /// (#317). Both use the tail of the window scratch and its start.
    #[allow(clippy::too_many_arguments)]
    fn coarse_lag(
        &mut self,
        src: &Src,
        base: isize,
        at: isize,
        lags: usize,
        cover: usize,
        c: usize,
        side: bool,
    ) -> usize {
        let stride = 2 * c;
        let width = stride.min(16) as isize;
        let points = cover / stride + 1;
        let count = lags / c + 1;
        let len = count + 2 * (points - 1);
        if len + points > ST_WIN {
            return lags / 2;
        }
        let (win, tmpl) = self.win.split_at_mut(ST_WIN - points);
        for (j, t) in tmpl.iter_mut().enumerate() {
            let (a, b) = src.alignment(at + (j * stride) as isize, width);
            *t = if side { b } else { a };
        }
        for (i, w) in win[..len].iter_mut().enumerate() {
            let (a, b) = src.alignment(base + (i * c) as isize, width);
            *w = if side { b } else { a };
        }
        // Not the two grid lags nearest each end: the fine search around the winner then
        // stays inside the range with a lag either side for the parabola. A winner at an end
        // stood for a peak just beyond it, and the fine search stopped at the end, a fraction of
        // a frame off the peak, grain after grain (a pure tone's phase then wandered).
        let (first, last) = if count >= 5 {
            (2, count - 3)
        } else {
            (0, count - 1)
        };
        pick_work((points + len) * (2 * width as usize - 1) + (last + 1 - first) * points);
        let (mut best, mut best_i) = (f32::MIN, count / 2);
        for i in first..=last {
            let (mut corr, mut e) = (0.0f32, 0.0f32);
            for (j, t) in tmpl.iter().enumerate() {
                let v = win[i + 2 * j];
                corr += t * v;
                e += v * v;
            }
            let sc = corr / (e + 1e-9).sqrt();
            if sc > best {
                best = sc;
                best_i = i;
            }
        }
        best_i * c
    }

    /// One output frame with the play position at source frame `pos`, read at `ps` source
    /// frames per output frame (the pitch); `hop` output frames per grain step.
    #[inline]
    fn frame(&mut self, src: &Src, pos: f64, ps: f64, hop: usize) -> (f32, f32) {
        self.read::<false>(src, pos, ps, hop, [0.0; 4]).0
    }

    #[inline]
    fn read<const SPLIT: bool>(
        &mut self,
        src: &Src,
        pos: f64,
        ps: f64,
        hop: usize,
        bypass: [f32; 4],
    ) -> ((f32, f32), [f32; 2]) {
        let h = hop as f64;
        if !self.active || self.hop != hop {
            // Start: both grains are the audio from here on.
            self.active = true;
            self.hop = hop;
            self.ps = ps;
            self.cur = pos;
            self.prev = pos - h * ps;
            self.same = true;
            self.n = 0;
        } else if (pos - self.expect).abs() > 0.5 {
            // The position was moved (seek, loop, hot cue): fade from what was sounding into
            // the new place.
            self.prev = self.cur + (self.n as f64 - h) * self.ps;
            self.ps = ps;
            self.cur = pos;
            self.same = false;
            self.n = 0;
        } else if self.n >= hop {
            let natural = self.cur + h * self.ps;
            self.prev = self.cur;
            self.cur = if (ps - self.ps).abs() < 1e-12 && ps > 0.0 {
                self.pick(src, pos, natural)
            } else {
                pos
            };
            // The grain fading out keeps the pitch it was started with.
            self.prev += h * (self.ps - ps);
            self.ps = ps;
            self.same = (self.cur - natural).abs() < 1e-6;
            self.n = 0;
        }
        let n = self.n as f64;
        self.n += 1;
        let (i, dry_in) = src.read::<SPLIT>(self.cur + n * self.ps, self.ps, bypass);
        if self.same {
            return (i, dry_in);
        }
        let (o, dry_out) = src.read::<SPLIT>(self.prev + (h + n) * self.ps, self.ps, bypass);
        let w = 0.5 - 0.5 * (std::f32::consts::PI * ((n as f32 + 0.5) / h as f32)).cos();
        (
            (o.0 + (i.0 - o.0) * w, o.1 + (i.1 - o.1) * w),
            std::array::from_fn(|ch| dry_out[ch] + (dry_in[ch] - dry_out[ch]) * w),
        )
    }
}

/// Per-deck signal processing state owned by the audio callback.
struct DeckDsp {
    st: Stretch,
    parts: stem_fx::Route,
    eq: Iso3,
    /// Crossfader gain in use (moving toward the deck's `fader`).
    fader: f32,
    /// Gains in use for the original and the four parts (moving toward their targets).
    stem_g: [f32; 5],
    /// The Performance mixer's equalizer, and its TRIM x channel fader gains in use.
    eq3: crate::mixer::Eq3,
    trim: f32,
    ch_fader: f32,
    /// Dry track and pre-fader CUE gain transitions, initialized on first render.
    track_level: Option<crate::deck::Ramp>,
    cue_level: Option<crate::deck::Ramp>,
    /// Where the position was going to be at the next frame (a difference means a jump).
    expect: f64,
    /// The source frame that sounds. It is the deck's position, except while the sound of
    /// the place a jump left fades out (`pending`): then it runs on and the position waits.
    snd: f64,
    pending: bool,
    /// Speed in use (1.0 = the track's own speed, negative backwards), and the vinyl ramp
    /// running: 0 none, 1 start, 2 stop.
    vel: f64,
    ramp: u8,
    /// Position on the transport fade, from silence to fade_top.
    att: u8,
    fade_top: u8,
    /// Output frames since a loop wrap or a quantized jump (for its fade in).
    since: u8,
    was_playing: bool,
    was_jog: crate::deck::Jog,
    /// Crossfader gain (2 ms ramp) and crossfader assign (3.3 ms out, then in).
    xfade: crate::deck::Ramp,
    assign: crate::deck::Ramp,
    route: u8,
    cfx: crate::cfx::Cfx,
    live_pitch: crate::live_pitch::LivePitch,
    live_pitch_selected: bool,
}

impl DeckDsp {
    fn new() -> DeckDsp {
        DeckDsp {
            st: Stretch::new(),
            parts: stem_fx::Route::new(),
            eq: Iso3::new(),
            fader: 1.0,
            stem_g: [1.0, 0.0, 0.0, 0.0, 0.0],
            eq3: crate::mixer::Eq3::new(),
            trim: 1.0,
            ch_fader: 1.0,
            track_level: None,
            cue_level: None,
            expect: 0.0,
            snd: 0.0,
            pending: false,
            vel: 0.0,
            ramp: 0,
            att: 0,
            fade_top: (crate::deck::FADE_N - 1) as u8,
            since: u8::MAX,
            was_playing: false,
            was_jog: crate::deck::Jog::None,
            xfade: crate::deck::Ramp::at(1.0),
            assign: crate::deck::Ramp::at(1.0),
            route: 255,
            cfx: crate::cfx::Cfx::new(),
            live_pitch: crate::live_pitch::LivePitch::new(),
            live_pitch_selected: false,
        }
    }

    /// Preserve both settled unity and a partially completed seek/loop envelope
    /// if the output stream restarts at a different sample rate.
    fn set_fade_rate(&mut self, rate: u32) {
        let top = (recovery_frames(rate) - 1) as u8;
        if top != self.fade_top {
            let old = usize::from(self.fade_top);
            let rescale =
                |i: u8| ((usize::from(i).min(old) * usize::from(top) + old / 2) / old) as u8;
            self.att = rescale(self.att);
            self.since = rescale(self.since);
            self.fade_top = top;
        }
    }
}

/// Failed first attempts and timed-out acquisitions, respectively. A callback
/// can miss several deck locks and still render other decks into the same buffer.
pub static AUDIO_CONTENDED: AtomicU64 = AtomicU64::new(0);
pub static AUDIO_DROPPED: AtomicU64 = AtomicU64::new(0);
pub static SAMPLER_LOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
pub static DECK_LOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
pub static RACK_LOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
pub(crate) static GROOVE_LOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
pub(crate) static EDIT_LOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
/// Output callbacks that panicked. Each such buffer was silenced instead of unwinding into
/// the driver's callback, which aborts the app on macOS and ends the WASAPI thread on Windows.
pub static AUDIO_PANICS: AtomicU64 = AtomicU64::new(0);
/// Bypass the effects rack after a master output callback panic until an
/// explicit fresh-rack rebuild acknowledges that exact fault generation.
pub(crate) static FX_BYPASSED: crate::fx_health::FxPanicLatch =
    crate::fx_health::FxPanicLatch::new();

/// Panics contained inside one source of the mix (a deck, the sampler, MIX POINT LINK, the EDIT
/// audition or the recorder's tap): only that source lost its buffer; the rest of the mix and
/// the effects kept playing (#128).
pub static SOURCE_PANICS: AtomicU64 = AtomicU64::new(0);
/// Sources the callback stopped rendering after `SOURCE_PANIC_LIMIT` panics in a row
/// (bits 0..=3: decks, `SOURCE_SAMPLER`, `SOURCE_MPL`, `SOURCE_EDIT`, `SOURCE_REC`). The interface
/// stops the source, tells the DJ, and clears the bit so the next start tries again.
pub(crate) static SOURCE_FAULTS: AtomicU8 = AtomicU8::new(0);
pub(crate) const SOURCE_SAMPLER: u8 = 4;
pub(crate) const SOURCE_MPL: u8 = 5;
/// The EDIT audition, mixed after the master effects.
pub(crate) const SOURCE_EDIT: u8 = 6;
/// The recorder's tap. A panic there must not silence the master: the recording stops instead.
pub(crate) const SOURCE_REC: u8 = 7;
/// A source that panics in this many consecutive callbacks is taken out of the mix. A panic
/// that repeats on every buffer must not keep costing the other sources (or the CPU) forever.
const SOURCE_PANIC_LIMIT: u16 = 8;
/// The one exception to the callback's no-heap rule: unwinding one caught panic boxes its
/// payload (and its formatted message) and frees it again. At most this many heap calls per
/// panic, at most `SOURCE_PANIC_LIMIT` panics per source until the DJ restarts it.
#[cfg(test)]
const UNWIND_HEAP_CALLS: usize = 8;

fn source_faulted(source: u8) -> bool {
    SOURCE_FAULTS.load(std::sync::atomic::Ordering::Acquire) & (1 << source) != 0
}

/// Run one source's render and keep a panic inside it. No allocation on the normal path;
/// the panic itself is reported by the counters, not by the (real-time silent) panic hook.
#[inline]
fn contained(render: impl FnOnce()) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(render)).is_ok()
}

/// The first `len` samples of an isolation buffer, cleared; None if the buffer is too short.
#[inline]
fn isolated(buf: &mut [f32], len: usize) -> Option<&mut [f32]> {
    let part = buf.get_mut(..len)?;
    part.fill(0.0);
    Some(part)
}

#[inline]
fn add_into(mix: &mut [f32], part: &[f32]) {
    for (m, p) in mix.iter_mut().zip(part) {
        *m += *p;
    }
}

/// Count a contained panic and take the source out of the mix after repeated ones.
fn note_source(panics: &mut u16, source: u8, ok: bool) {
    if ok {
        *panics = 0;
        return;
    }
    SOURCE_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *panics = panics.saturating_add(1);
    if *panics >= SOURCE_PANIC_LIMIT {
        *panics = 0;
        SOURCE_FAULTS.fetch_or(1 << source, std::sync::atomic::Ordering::Release);
    }
}

/// Inject a panic into one source's render (tests only): bits 0..=3 decks, 4 the sampler,
/// 5 MIX POINT LINK, 6 EDIT, 7 the recorder's tap.
#[cfg(test)]
pub(crate) static TEST_PANIC_SOURCES: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
fn test_panic_point(source: u8) {
    if TEST_PANIC_SOURCES.load(std::sync::atomic::Ordering::Relaxed) & (1 << source) != 0 {
        panic!("injected panic in audio source {source}");
    }
}

#[cfg(not(test))]
#[inline(always)]
fn test_panic_point(_source: u8) {}

/// Inject a MIX POINT LINK SILENT mask (tests only): bit 8 set means "use bits 0..=3".
#[cfg(test)]
pub(crate) static TEST_MPL_MASK: std::sync::atomic::AtomicU16 =
    std::sync::atomic::AtomicU16::new(0);

/// MIX POINT LINK's per-buffer step: which decks are SILENT on Master and REC.
#[inline]
fn mpl_pre_render(guards: &mut [Option<parking_lot::MutexGuard<'_, PlayState>>; 4]) -> u8 {
    #[cfg(test)]
    {
        let injected = TEST_MPL_MASK.load(std::sync::atomic::Ordering::Relaxed);
        if injected & 0x100 != 0 {
            test_panic_point(SOURCE_MPL);
            return injected as u8;
        }
    }
    crate::mpl::pre_render(guards)
}

/// MIX POINT LINK's SILENT mask for this buffer, contained. A panic (and the take-out that
/// follows repeated ones) keeps the last good mask, so a linked deck's Master and REC gate
/// stays closed until the interface has cancelled the link (review of #258).
fn mpl_silent_mask(
    guards: &mut [Option<parking_lot::MutexGuard<'_, PlayState>>; 4],
    panics: &mut u16,
    last: &mut u8,
) -> u8 {
    if source_faulted(SOURCE_MPL) {
        if MPL_CANCELLED_AFTER_FAULT.load(std::sync::atomic::Ordering::Acquire) {
            // The link is gone: forget its mask, or a later panic would bring it back.
            *last = 0;
        }
        return *last;
    }
    let mut silent = 0;
    let ok = contained(|| silent = mpl_pre_render(guards));
    note_source(panics, SOURCE_MPL, ok);
    if ok {
        *last = silent;
    }
    *last
}

/// The interface has cancelled MIX POINT LINK after the callback took it out of the mix,
/// so the SILENT mask held since the fault may be released (decks behave as after any
/// cancelled link).
pub(crate) static MPL_CANCELLED_AFTER_FAULT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// What the interface does about sources the callback took out of the mix (#128): stop
/// each one once and tell the DJ, then keep it out until the DJ makes it fresh (a new load,
/// a restart, a new link), so a fault that persists cannot loop.
#[derive(Default)]
pub(crate) struct SourceFaultPolicy {
    handled: u8,
}

/// One interface step: sources to stop (and report) now, and fault bits to clear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceFaultStep {
    pub(crate) stop: u8,
    pub(crate) clear: u8,
}

impl SourceFaultPolicy {
    /// `faults`: SOURCE_FAULTS now. `fresh(source)`: the DJ loaded, restarted or relinked
    /// that source since it was stopped.
    pub(crate) fn step(&mut self, faults: u8, fresh: impl Fn(u8) -> bool) -> SourceFaultStep {
        // A bit cleared elsewhere (a stream rebuilt) is forgotten here too.
        self.handled &= faults;
        let stop = faults & !self.handled;
        let mut clear = 0;
        for source in 0..8u8 {
            let bit = 1u8 << source;
            if self.handled & bit != 0 && fresh(source) {
                clear |= bit;
            }
        }
        self.handled = (self.handled | stop) & !clear;
        SourceFaultStep { stop, clear }
    }
}

/// What one output stream keeps for its sources between callbacks: each deck's recovery
/// fade and panic count, and preallocated isolation buffers. A source renders into these
/// first, so a panic halfway through leaves nothing of it in the shared mix (#128).
struct StreamDecks {
    recovery: [DeckRecovery; 4],
    out: Vec<f32>,
    cue: Vec<f32>,
    sampler_panics: u16,
    mpl_panics: u16,
    edit_panics: u16,
    rec_panics: u16,
    /// MIX POINT LINK's last good SILENT mask, kept while it panics or is out of the mix so
    /// a linked deck's gate stays closed until the interface has cancelled the link.
    mpl_silent: u8,
}

impl StreamDecks {
    /// Allocates; call when the stream is built, never in the callback.
    pub(crate) fn new() -> Self {
        Self {
            recovery: [DeckRecovery::default(); 4],
            out: vec![0.0; crate::fx::SCRATCH_SAMPLES],
            cue: vec![0.0; crate::fx::SCRATCH_SAMPLES],
            sampler_panics: 0,
            mpl_panics: 0,
            edit_panics: 0,
            rec_panics: 0,
            mpl_silent: 0,
        }
    }
}

impl std::ops::Deref for StreamDecks {
    type Target = [DeckRecovery; 4];
    fn deref(&self) -> &Self::Target {
        &self.recovery
    }
}

impl std::ops::DerefMut for StreamDecks {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.recovery
    }
}

// Retain short retries on brief UI holds. Multiple contended deck/rack/sampler locks
// share at most half of this output period; each successful immediate lock is free.
fn audio_wait_budget(frames: usize, rate: u32) -> std::time::Duration {
    std::time::Duration::from_nanos(
        (frames as u64).saturating_mul(500_000_000) / u64::from(rate.max(1)),
    )
}

pub(crate) fn lock_for_audio<'a, T>(
    m: &'a Mutex<T>,
    site_timeouts: &AtomicU64,
    remaining: &mut std::time::Duration,
) -> Option<parking_lot::MutexGuard<'a, T>> {
    use std::sync::atomic::Ordering::Relaxed;
    if let Some(g) = m.try_lock() {
        return Some(g);
    }
    AUDIO_CONTENDED.fetch_add(1, Relaxed);
    let limit = (*remaining).min(std::time::Duration::from_micros(250));
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        for _ in 0..64 {
            std::hint::spin_loop();
        }
        if let Some(g) = m.try_lock() {
            *remaining = remaining.saturating_sub(start.elapsed());
            return Some(g);
        }
    }
    *remaining = remaining.saturating_sub(start.elapsed());
    AUDIO_DROPPED.fetch_add(1, Relaxed);
    site_timeouts.fetch_add(1, Relaxed);
    None
}

// About 1 ms of re-entry smoothing, with fixed, bounded callback scratch at rates through 192 kHz.
const MAX_RECOVERY_FRAMES: usize = 192;

fn recovery_frames(rate: u32) -> usize {
    ((rate as usize).saturating_add(500) / 1_000).clamp(2, MAX_RECOVERY_FRAMES)
}

fn recovery_gain(step: usize, total: usize) -> f32 {
    // A raised-cosine fade, with exact silent and unity endpoints.
    if step == 0 {
        return 0.0;
    }
    if step >= total - 1 {
        return 1.0;
    }
    if total == crate::deck::FADE_N {
        return crate::deck::fade_curve(step);
    }
    0.5 + 0.5
        * (std::f32::consts::PI * step as f32 / (total - 1) as f32 - std::f32::consts::FRAC_PI_2)
            .sin()
}

/// Per-output-stream recovery from a skipped deck. Independent of the deck's transport fades.
#[derive(Clone, Copy, Default)]
struct DeckRecovery {
    remaining: usize,
    total: usize,
    /// Consecutive callbacks in which this deck's render panicked (#128).
    panics: u16,
}

impl DeckRecovery {
    fn lock<'a>(
        &mut self,
        deck: &'a Mutex<PlayState>,
        wait: &mut std::time::Duration,
        has_frames: bool,
        rate: u32,
    ) -> Option<parking_lot::MutexGuard<'a, PlayState>> {
        let guard = lock_for_audio(deck, &DECK_LOCK_TIMEOUTS, wait);
        if guard.is_none() && has_frames {
            self.miss(rate);
        }
        guard
    }

    fn miss(&mut self, rate: u32) {
        self.total = recovery_frames(rate);
        self.remaining = self.total;
    }

    fn render(
        &mut self,
        deck: &mut PlayState,
        out: &mut [f32],
        cue: &mut [f32],
        channels: usize,
        rate: u32,
        render: &mut DeckRoute<'_>,
    ) {
        self.render_to::<false>(deck, out, cue, channels, rate, render);
    }

    fn render_to<const DIRECT: bool>(
        &mut self,
        deck: &mut PlayState,
        out: &mut [f32],
        cue: &mut [f32],
        channels: usize,
        rate: u32,
        render: &mut DeckRoute<'_>,
    ) {
        if self.remaining != 0 {
            if channels == 2 && deck.audio.is_some() && !deck_at_rest(render.index, deck) {
                self.render_recovery::<DIRECT>(deck, out, cue, rate, render);
                test_panic_point(render.index as u8);
                return;
            }
            self.remaining = 0;
        }
        render_deck_cue_on::<DIRECT>(deck, out, cue, channels, rate, render);
        // (After the deck has written its output: the worst case for containment.)
        test_panic_point(render.index as u8);
    }

    #[cold]
    fn render_recovery<const DIRECT: bool>(
        &mut self,
        deck: &mut PlayState,
        out: &mut [f32],
        cue: &mut [f32],
        rate: u32,
        render: &mut DeckRoute<'_>,
    ) {
        // Keep the prefix already mixed by other decks. Render this deck once with its full
        // block size, then smooth only its contribution before the mixer applies Beat FX.
        let frames = self.remaining.min(out.len() / 2);
        let samples = frames * 2;
        let has_cue = cue.len() >= out.len();
        let mut previous = [0.0; MAX_RECOVERY_FRAMES * 2];
        let mut previous_cue = [0.0; MAX_RECOVERY_FRAMES * 2];
        previous[..samples].copy_from_slice(&out[..samples]);
        if has_cue {
            previous_cue[..samples].copy_from_slice(&cue[..samples]);
        }
        render_deck_cue_on::<DIRECT>(deck, out, cue, 2, rate, render);

        let start = self.total - self.remaining;
        for frame in 0..frames {
            let gain = recovery_gain(start + frame, self.total);
            if gain == 1.0 {
                continue;
            }
            for i in frame * 2..frame * 2 + 2 {
                out[i] = previous[i] + (out[i] - previous[i]) * gain;
                if let Some(dry) = render.dry.as_deref_mut() {
                    dry[i] *= gain;
                }
                if has_cue {
                    cue[i] = previous_cue[i] + (cue[i] - previous_cue[i]) * gain;
                }
            }
        }
        self.remaining -= frames;
    }
}

/// The audio callback mix without headphones, used by the offline playback tests. Each
/// call starts from fresh per-stream state and allocates nothing: without isolation
/// buffers the sources render straight into the mix, as before containment (the fault
/// tests use `render_cue` with `StreamDecks::new()`).
#[cfg(test)]
fn render(states: &[Arc<Mutex<PlayState>>], out: &mut [f32], channels: usize, rate: u32) {
    let mut stream = StreamDecks {
        recovery: [DeckRecovery::default(); 4],
        out: Vec::new(),
        cue: Vec::new(),
        sampler_panics: 0,
        mpl_panics: 0,
        edit_panics: 0,
        rec_panics: 0,
        mpl_silent: 0,
    };
    render_cue(
        states,
        out,
        &mut [],
        channels,
        rate,
        &mut stream,
        None,
        &mut MasterGain::default(),
        None,
    )
}

/// The deck BEAT SYNC followers hold their phase to (0 = deck 1).
pub static MASTER_DECK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The master share of the headphones output (MIX and LEVEL; f32 bits).
pub static HP_MASTER_GAIN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The open output stream has a headphones pair.
pub static HP_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// BEAT SYNC: the follower plays at the master's tempo (set by the interface), and here its
/// beats are put on the master's: when they are more than 0.01 beat apart the deck jumps the
/// shortest way (rekordbox's `shouldJumpForSyncBeat` / `jumpToSyncBeat`; jumps under 10
/// frames are left). Not while it is bent, scratched, reversed, looping or mid-fade.
fn sync_hold(f: &mut PlayState, master: &[f64], t_m: f64, rate: u32) {
    if f.dk.jog != crate::deck::Jog::None
        || f.dk.reverse
        || f.bend != 0.0
        || f.dk.bend_acc != 0.0
        || f.dk.bend_slope != 0.0
        || f.loop_range.is_some()
    {
        return;
    }
    if f.smooth && (f.dsp.pending || f.dsp.ramp != 0 || f.dsp.att < f.dsp.fade_top) {
        return;
    }
    let (Some(gf), Some(af)) = (f.grid.clone(), f.audio.clone()) else {
        return;
    };
    let sr = af.sr as f64;
    let t_f = f.pos / sr;
    let (Some(pf), Some(pm)) = (beat_pos(&gf, t_f), beat_pos(master, t_m)) else {
        return;
    };
    let r = if f.dk.sync_rate > 0.0 {
        f.dk.sync_rate
    } else {
        1.0
    };
    let e = crate::deck::sync_phase_error(pf, pm, r);
    if e.abs() <= 0.01 {
        return;
    }
    let i = gf.partition_point(|b| *b <= t_f).clamp(1, gf.len() - 1);
    let len = (gf[i] - gf[i - 1]) * sr;
    let jump = -e * r.min(1.0) * len;
    if jump.abs() < 10.0 {
        return;
    }
    // Advance the target by the old-position frames still to be rendered.
    let lead = if f.smooth {
        (recovery_frames(rate) - 2) as f64
            * (sr / rate as f64)
            * (f.tempo + f.sync_bend).clamp(0.0, 2.0)
    } else {
        0.0
    };
    f.pos = (f.pos + jump + lead).clamp(0.0, af.frames().saturating_sub(2) as f64);
}

/// The audible master gain belongs to the stream, not to whichever deck lock was acquired.
/// Retain the last target if no deck supplied a fresh value in this callback.
#[derive(Default)]
struct MasterGain {
    current: Option<f64>,
    target: f64,
    step: f64,
    remaining: u32,
    rate: u32,
    phones: Option<crate::deck::Ramp>,
    /// The master peak limiter, in the signal path in every mode (#120). It belongs to the
    /// stream, so a reopened output starts with a fresh envelope.
    master_limiter: crate::mixer::MasterLimiter,
    /// The output stream's master looks ahead 1 ms unless rekordbox parity is on
    /// (`LIMITER_PARITY`). Offline renders and the tests' default keep rekordbox's law, with
    /// no delay.
    look_ahead: bool,
    /// The headphone bus sums cued decks and the master: it can exceed full scale on its own.
    phones_limiter: crate::mixer::Limiter,
}

impl MasterGain {
    /// The master section of a live output stream: the limiter looks ahead (#120).
    fn for_stream() -> MasterGain {
        MasterGain {
            look_ahead: true,
            ..MasterGain::default()
        }
    }

    fn apply(&mut self, out: &mut [f32], channels: usize, rate: u32, gain: Option<f32>) {
        let gain = gain.filter(|v| v.is_finite()).map(f64::from);
        if let Some(target) = gain.or(self.current.map(|_| self.target)) {
            if let Some(current) = self.current {
                if target != self.target || (rate != self.rate && self.remaining > 0) {
                    // Five milliseconds rounded to whole output frames; independent of block size.
                    self.remaining = (rate.saturating_add(100) / 200).max(1);
                    self.step = (target - current) / f64::from(self.remaining);
                }
            } else {
                // The first known level already applies. Do not fade from an arbitrary gain.
                self.current = Some(target);
            }
            self.target = target;
            self.rate = rate;
        }
        let Some(mut current) = self.current else {
            return;
        };
        if self.remaining == 0 {
            if current != 1.0 {
                for sample in out {
                    *sample *= current as f32;
                }
            }
            return;
        }
        for frame in out.chunks_mut(channels.max(1)) {
            if self.remaining != 0 {
                self.remaining -= 1;
                current = if self.remaining == 0 {
                    self.target
                } else {
                    current + self.step
                };
            }
            let gain = current as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
        self.current = Some(current);
    }

    /// The end of every period: the master limiter, the recorder's post-master tap and the
    /// headphones.
    ///
    /// Every mode limits the master (#120). Below full scale the limiter leaves the mix
    /// untouched; an over is turned down instead of reaching the device knee, which would
    /// square it off. On a live stream it looks 1 ms ahead, so the gain is already down when
    /// an over arrives, unless rekordbox parity asks for rekordbox's law. The post-master tap
    /// records what leaves, delay included. In the headphones the master joins the cued
    /// decks, which take the master limiter's delay first, so a deck heard both ways stays
    /// sample-aligned (no comb filtering) and the headphones stay aligned with the master;
    /// the sum then has its own limiter.
    fn finish(
        &mut self,
        out: &mut [f32],
        cue: &mut [f32],
        channels: usize,
        rate: u32,
        hp_master: f32,
        post_master: impl FnOnce(&mut [f32]),
    ) {
        let look_ahead =
            self.look_ahead && !LIMITER_PARITY.load(std::sync::atomic::Ordering::Relaxed);
        self.master_limiter.process(out, channels, rate, look_ahead);
        post_master(out);
        if channels == 2 && cue.len() >= out.len() {
            self.master_limiter.delay_cue(&mut cue[..out.len()]);
        } else {
            self.master_limiter.delay_cue(&mut []);
        }
        self.add_headphone_master(out, cue, channels, rate, hp_master);
        self.limit_headphones(cue, channels, rate);
    }

    /// The headphone bus's limiter, rekordbox's law (#120): a sum of loud cued decks is
    /// turned down rather than squared off at the device. It adds no delay, so the
    /// headphones stay aligned with the master.
    fn limit_headphones(&mut self, cue: &mut [f32], channels: usize, rate: u32) {
        if channels == 2 && !cue.is_empty() {
            self.phones_limiter.process(cue, 2, rate, true);
        }
    }

    fn add_headphone_master(
        &mut self,
        mix: &[f32],
        cue: &mut [f32],
        channels: usize,
        rate: u32,
        target: f32,
    ) {
        if channels != 2 || cue.is_empty() || cue.len() < mix.len() {
            self.phones = None;
            return;
        }
        let target = finite_or_silence(target).max(0.0);
        let ramp = self
            .phones
            .get_or_insert_with(|| crate::deck::Ramp::at(target));
        ramp.set(target, (rate.saturating_add(100) / 200).max(1) as f32);
        if ramp.idle() {
            if ramp.cur > 0.0 {
                for (dst, src) in cue.iter_mut().zip(mix) {
                    *dst += *src * ramp.cur;
                }
            }
            return;
        }
        for (dst, src) in cue.chunks_exact_mut(2).zip(mix.chunks_exact(2)) {
            let gain = ramp.next();
            dst[0] += src[0] * gain;
            dst[1] += src[1] * gain;
        }
    }
}

fn tap_before_master(
    out: &mut [f32],
    channels: usize,
    rate: u32,
    target: Option<f32>,
    gain: &mut MasterGain,
    tap: impl FnOnce(&mut [f32]),
) {
    tap(out);
    gain.apply(out, channels, rate, target);
}

#[cfg(test)]
mod master_gain_tests {
    use super::*;

    #[test]
    fn headphones_master_mix_ramps_over_five_ms_without_changing_the_master_or_cue() {
        for rate in [44_100_u32, 96_000, 192_000] {
            let frames = ((rate + 100) / 200) as usize;
            let master = vec![0.5; frames * 2];
            let mut levels = MasterGain::default();
            let mut first = [0.125; 2];
            levels.add_headphone_master(&master[..2], &mut first, 2, rate, 0.0);
            assert_eq!(first, [0.125; 2]);
            let mut cue = vec![0.125; frames * 2];
            let ((), events) = crate::rt_guard::forbid_alloc(|| {
                for (input, output) in master.chunks(34).zip(cue.chunks_mut(34)) {
                    levels.add_headphone_master(input, output, 2, rate, 1.0);
                }
            });
            assert_eq!(events, 0);
            assert!(cue[0] > 0.125 && cue[0] < 0.13);
            assert!(cue.chunks_exact(2).all(|pair| pair[0] == pair[1]));
            assert!(cue.windows(2).all(|samples| samples[0] <= samples[1]));
            assert_eq!(cue[cue.len() - 1], 0.625);
            assert!(master.iter().all(|&sample| sample == 0.5));
        }
    }

    #[test]
    fn master_fade_is_partition_independent_and_preserves_the_recorder_tap() {
        for rate in [44_100_u32, 48_000, 96_000, 192_000] {
            let n = ((rate + 100) / 200) as usize;
            let mut once = MasterGain::default();
            let mut split = MasterGain::default();
            for gain in [&mut once, &mut split] {
                let mut first = [1.0, -1.0];
                gain.apply(&mut first, 2, rate, Some(0.75));
                assert_eq!(
                    first,
                    [0.75, -0.75],
                    "honor the first known level immediately"
                );
            }
            let mut whole = vec![0.5; 2 * (n + 11)];
            let mut parts = whole.clone();
            tap_before_master(&mut whole, 2, rate, Some(0.0), &mut once, |mix| {
                assert!(
                    mix.iter().all(|&sample| sample == 0.5),
                    "REC remains pre-master"
                );
            });
            for (i, block) in parts.chunks_mut(74).enumerate() {
                // Some callbacks have no deck lock: they must not retarget to unity.
                let target = if i % 2 == 0 { Some(0.0) } else { None };
                split.apply(block, 2, rate, target);
            }
            assert_eq!(parts, whole);
            assert!(whole[0] < 0.375 && whole[0] > 0.37);
            assert!(whole.chunks_exact(2).all(|fr| fr[0] == fr[1]));
            assert!(
                whole[2 * (n - 2)] > 0.0
                    && whole[2 * (n - 1)..].iter().all(|&sample| sample == 0.0)
            );

            let mut unmuted = vec![1.0; n];
            once.apply(&mut unmuted, 1, rate, Some(0.4));
            assert!(unmuted[0] > 0.0 && unmuted[0] < 0.01);
            assert_eq!(unmuted[n - 1], 0.4);
        }
    }

    #[test]
    fn the_look_ahead_keeps_master_headphones_and_the_post_master_tap_sample_aligned() {
        // #120: the master is delayed 1 ms by its limiter. The cued decks must take the same
        // delay before the master joins them in the headphones, or a deck heard both ways
        // would comb-filter. Clicks every 1000 frames on the master and on the cue bus.
        for rate in [44_100_u32, 48_000, 96_000, 192_000] {
            let n = 6000;
            let click = |i: usize| if i % 1000 == 500 { 0.4 } else { 0.0 };
            let mut out: Vec<f32> = (0..n).flat_map(|i| [click(i), click(i)]).collect();
            let mut cue = out.clone();
            let mut recorded = Vec::new();
            let mut gain = MasterGain::for_stream();
            for (o, c) in out.chunks_mut(2 * 300).zip(cue.chunks_mut(2 * 300)) {
                gain.finish(o, c, 2, rate, 1.0, |tap| recorded.extend_from_slice(tap));
            }
            let d = gain.master_limiter.latency();
            if !LIMITER_PARITY.load(std::sync::atomic::Ordering::Relaxed) {
                assert_eq!(d, crate::mixer::look_ahead_frames(rate));
            }
            let at = |s: &[f32]| {
                s.chunks(2)
                    .enumerate()
                    .filter(|(_, f)| f[0] != 0.0)
                    .map(|(i, f)| (i, f[0]))
                    .collect::<Vec<_>>()
            };
            let master = at(&out);
            assert_eq!(
                master,
                (0..6)
                    .map(|k| (k * 1000 + 500 + d, 0.4))
                    .collect::<Vec<_>>(),
                "{rate} Hz master"
            );
            // Each click once, at the master's frame, cue and master summed.
            assert_eq!(
                at(&cue),
                master.iter().map(|&(i, _)| (i, 0.8)).collect::<Vec<_>>(),
                "{rate} Hz headphones"
            );
            assert_eq!(
                recorded, out,
                "{rate} Hz: the post-master tap records the master as it leaves"
            );
        }
    }

    #[test]
    fn master_fade_retargets_from_the_last_audible_level() {
        let mut gain = MasterGain::default();
        gain.apply(&mut [1.0], 1, 48_000, Some(1.0));
        let mut down = [1.0; 60];
        gain.apply(&mut down, 1, 48_000, Some(0.0));
        assert_eq!(down[59], 0.75);
        let mut reverse = [1.0; 240];
        gain.apply(&mut reverse, 1, 48_000, Some(0.9));
        assert!(reverse[0] > down[59] && reverse[0] - down[59] < 0.001);
        assert_eq!(reverse[239], 0.9);
    }
}

/// Both mixer modes compare the followers with one snapshot of the master.
fn sync_decks(
    guards: &mut [Option<parking_lot::MutexGuard<'_, PlayState>>],
    master: usize,
    rate: u32,
) {
    let m = guards.get(master).and_then(|g| g.as_deref()).map(|m| {
        (
            m.playing && m.dk.jog == crate::deck::Jog::None && !m.dk.reverse,
            m.search,
            m.grid.clone(),
            m.audio.as_ref().map(|a| a.sr),
            m.pos,
        )
    });
    for (i, g) in guards.iter_mut().enumerate() {
        if let Some(f) = g.as_deref_mut() {
            f.sync_bend = 0.0;
            if i == master {
                continue;
            }
            if let Some((true, search, Some(gm), Some(sr), pos)) = m.clone() {
                if f.sync_follow && f.playing && f.search == 0.0 && search == 0.0 {
                    sync_hold(f, &gm, pos / sr as f64, rate);
                }
            }
        }
    }
}

/// Two independent deck feeds, in a single hardware clock domain. A lock miss
/// silences only that deck. No sampler, editor, rack, recorder or master bus.
fn render_external(
    states: &[Arc<Mutex<PlayState>>; 4],
    a: &mut [f32],
    b: &mut [f32],
    rate: u32,
    stream: &mut StreamDecks,
    activity: &DeckActivity,
) {
    let StreamDecks {
        recovery,
        mpl_panics,
        mpl_silent,
        ..
    } = stream;
    a.fill(0.0);
    b.fill(0.0);
    if a.len() != b.len() || !a.len().is_multiple_of(2) {
        return;
    }
    for (left, right) in a
        .chunks_mut(crate::fx::SCRATCH_SAMPLES)
        .zip(b.chunks_mut(crate::fx::SCRATCH_SAMPLES))
    {
        let mut wait = audio_wait_budget(left.len() / 2, rate);
        let mut guards = [
            recovery[0].lock(&states[0], &mut wait, true, rate),
            recovery[1].lock(&states[1], &mut wait, true, rate),
            None,
            None,
        ];
        let silent = mpl_silent_mask(&mut guards, mpl_panics, mpl_silent);
        sync_decks(
            &mut guards[..2],
            MASTER_DECK.load(std::sync::atomic::Ordering::Relaxed) as usize,
            rate,
        );
        for (index, (guard, out)) in guards.into_iter().zip([left, right]).enumerate() {
            let Some(mut s) = guard else { continue };
            if source_faulted(index as u8) {
                continue;
            }
            let mut route = DeckRoute {
                dry: None,
                index,
                silent: silent & (1 << index) != 0,
                wait: &mut wait,
            };
            // Each deck has its own output pair here, so a panic loses only that pair.
            let ok = contained(|| {
                recovery[index].render_to::<true>(&mut s, out, &mut [], 2, rate, &mut route)
            });
            if !ok {
                out.fill(0.0);
                recovery[index].miss(rate);
            }
            note_source(&mut recovery[index].panics, index as u8, ok);
            activity.publish(index, &s);
        }
        activity.rendered();
    }
}

/// Fill the master and optional stereo headphone buses. The headphone bus combines cued
/// decks before their faders with the master mix, as the MIX knob balances them.
#[cfg(test)]
fn render_cue(
    states: &[Arc<Mutex<PlayState>>],
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    recovery: &mut StreamDecks,
    activity: Option<&DeckActivity>,
    master_gain: &mut MasterGain,
    master_delay: Option<&mut crate::live_delay::MasterDelay>,
) {
    render_cue_with_lan(
        states,
        out,
        cue,
        channels,
        rate,
        recovery,
        activity,
        master_gain,
        master_delay,
        None,
    );
}

fn render_cue_with_lan(
    states: &[Arc<Mutex<PlayState>>],
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    recovery: &mut StreamDecks,
    activity: Option<&DeckActivity>,
    master_gain: &mut MasterGain,
    master_delay: Option<&mut crate::live_delay::MasterDelay>,
    lan: Option<&crate::lan_mix::bridge::AudioBridge>,
) {
    if channels != 2 || out.len() <= crate::fx::SCRATCH_SAMPLES {
        render_cue_period(
            states,
            out,
            cue,
            channels,
            rate,
            recovery,
            activity,
            master_gain,
            master_delay,
            lan,
        );
        return;
    }
    let mut master_delay = master_delay;
    let mut cue = if cue.len() < out.len() {
        cue.fill(0.0);
        &mut [][..]
    } else {
        cue
    };
    for block in out.chunks_mut(crate::fx::SCRATCH_SAMPLES) {
        let n = cue.len().min(block.len());
        let (headphones, rest) = cue.split_at_mut(n);
        cue = rest;
        render_cue_period(
            states,
            block,
            headphones,
            channels,
            rate,
            recovery,
            activity,
            master_gain,
            master_delay.as_deref_mut(),
            lan,
        );
    }
    cue.fill(0.0);
}

/// Render one stereo scratch-sized period (or the unsplit non-stereo path).
fn render_cue_period(
    states: &[Arc<Mutex<PlayState>>],
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    stream: &mut StreamDecks,
    activity: Option<&DeckActivity>,
    master_gain: &mut MasterGain,
    master_delay: Option<&mut crate::live_delay::MasterDelay>,
    lan: Option<&crate::lan_mix::bridge::AudioBridge>,
) {
    let StreamDecks {
        recovery,
        out: iso_out,
        cue: iso_cue,
        sampler_panics,
        mpl_panics,
        edit_panics,
        rec_panics,
        mpl_silent,
    } = stream;
    for v in cue.iter_mut() {
        *v = 0.0;
    }
    for v in out.iter_mut() {
        *v = 0.0;
    }
    // Up to four decks. BEAT SYNC: every follower is held on the master deck's beat phase,
    // read here where all positions belong to the same instant.
    let mut guards: [Option<parking_lot::MutexGuard<'_, PlayState>>; 4] = [None, None, None, None];
    let mut wait = audio_wait_budget(out.len() / channels.max(1), rate);
    for ((g, st), recovery) in guards
        .iter_mut()
        .zip(states.iter())
        .zip(recovery.iter_mut())
    {
        *g = recovery.lock(st, &mut wait, !out.is_empty(), rate);
    }
    // Lift the common master control before Mix Point Link applies its per-deck
    // SILENT region. The muted part of a linked deck must also be silent on REC.
    let master_target = guards.iter().flatten().find_map(|deck| {
        if deck.muted {
            Some(0.0)
        } else {
            deck.volume.is_finite().then_some(deck.volume)
        }
    });
    let mut rec_lift = crate::recorder::lift_master(&mut guards);
    // MIX POINT LINK: a linked deck starts here, on the block its start position falls in.
    let silent_decks = mpl_silent_mask(&mut guards, mpl_panics, mpl_silent);
    let master = MASTER_DECK.load(std::sync::atomic::Ordering::Relaxed) as usize;
    if master < states.len() {
        sync_decks(&mut guards, master, rate);
    }
    // The sampler deck in the sync: as the master, every BEAT SYNC follower is held on its
    // beat clock; with its own BPM SYNC on, it is told where the master deck is in its beat.
    {
        use std::sync::atomic::Ordering::Relaxed;
        let mut phase = f64::NAN;
        if SAMPLER_MASTER.load(Relaxed) {
            let c = f64::from_bits(crate::sampler::CLOCK_BITS.load(Relaxed)).rem_euclid(1.0);
            for f in guards.iter_mut().filter_map(|g| g.as_deref_mut()) {
                f.sync_bend = 0.0;
                if f.sync_follow && f.playing && f.search == 0.0 {
                    if let (Some(gf), Some(af)) = (&f.grid, &f.audio) {
                        if let Some(p) = beat_phase(gf, f.pos / af.sr as f64) {
                            f.sync_bend = sync_correction(crate::sampler::phase_diff(p, c));
                        }
                    }
                }
            }
        } else if let Some(m) = guards.get(master).and_then(|g| g.as_deref()) {
            if let (true, true, Some(gm), Some(am)) =
                (m.playing, m.search == 0.0, &m.grid, &m.audio)
            {
                phase = beat_phase(gm, m.pos / am.sr as f64).unwrap_or(f64::NAN);
            }
        }
        crate::sampler::FOLLOW_PHASE.store(phase.to_bits(), Relaxed);
    }
    // With Beat FX in use each deck is rendered on its own, sent through the FX units
    // assigned to it (after its faders, as in rekordbox), then mixed; the master's effects
    // take the mix. Otherwise the decks go straight into the output.
    // Only explicit fault repair can take the running rack from this stream.
    // A busy UI mailbox delays edits, never a render of the last wet state.
    let mut rack = lock_for_audio(&crate::fx::RACK, &RACK_LOCK_TIMEOUTS, &mut wait);
    if let Some(live) = rack.as_deref_mut() {
        crate::fx::live::MAIL.receive(live);
    }
    if let Some(r) = rack.as_deref_mut().and_then(|r| r.as_deref_mut()) {
        if r.tempo_follows {
            live_fx_controls::CONTROLS.apply(r);
        }
        r.begin_period(out.len() / channels.max(1), rate);
    }
    let delay_route = master_delay.as_ref().filter(|d| d.wants_route()).map(|_| {
        crate::live_delay::Route::select(
            channels == 2,
            rack.is_some(),
            rack.as_deref()
                .and_then(Option::as_deref)
                .is_some_and(crate::fx::Rack::active),
            FX_BYPASSED.load(std::sync::atomic::Ordering::Relaxed)
                || crate::fx_health::RACK_HEALTH.quarantined() & (1 << crate::fx::MASTER) != 0,
        )
    });
    let mut active_rack = rack
        .as_deref_mut()
        .and_then(|r| r.as_deref_mut())
        .filter(|r| {
            r.active() && channels == 2 && !FX_BYPASSED.load(std::sync::atomic::Ordering::Relaxed)
        });
    if let Some(rack) = active_rack.as_deref_mut() {
        rack.beat = [None; crate::fx::CHANNELS];
        rack.follow_published_tempo();
    }
    for (index, guard) in guards.into_iter().enumerate() {
        let Some(mut s) = guard else { continue };
        // Out of the mix after repeated panics, until the interface has stopped it (#128).
        if source_faulted(index as u8) {
            continue;
        }
        let silent = silent_decks & (1 << index) != 0;
        let mut bypass;
        let mut route = DeckRoute {
            dry: None,
            index,
            silent,
            wait: &mut wait,
        };
        // The deck's headphone send is isolated like its output: only a deck that
        // finished its render reaches the shared buses.
        let mut deck_cue = isolated(iso_cue, cue.len());
        if let Some(rack) = active_rack.as_deref_mut() {
            // The fixed mixer slot owns the bus. UI metadata can lag or be unpublished
            // on hidden decks, which must never advance another deck's FX history.
            let i = index;
            let mut buf = std::mem::take(&mut rack.scratch[i]);
            buf[..out.len()].iter_mut().for_each(|v| *v = 0.0);
            // Beat FX quantize: where the deck is on its grid as this buffer starts.
            if let (true, Some(g), Some(a)) = (s.playing && s.search == 0.0, &s.grid, &s.audio) {
                rack.beat[i] = beat_pos(g, s.pos / a.sr as f64);
                if i == MASTER_DECK.load(std::sync::atomic::Ordering::Relaxed) as usize {
                    rack.beat[crate::fx::MASTER] = rack.beat[i];
                }
            }
            // Each deck is finished before the next one starts. Borrow a second
            // slot only for selective FX. Clear it even for a stopped or short deck.
            let split = s.split_rack();
            if split {
                bypass = std::mem::take(&mut rack.scratch[i ^ 1]);
                bypass[..out.len()].fill(0.0);
                route.dry = Some(&mut bypass[..out.len()]);
            } else {
                bypass = Vec::new();
            }
            let ok = {
                let cue_dst: &mut [f32] = match deck_cue.as_deref_mut() {
                    Some(c) => c,
                    None => &mut *cue,
                };
                contained(|| {
                    recovery[index].render(
                        &mut s,
                        &mut buf[..out.len()],
                        cue_dst,
                        channels,
                        rate,
                        &mut route,
                    )
                })
            };
            if ok {
                if let Some(c) = deck_cue {
                    add_into(cue, c);
                }
            } else {
                // Nothing this deck wrote reaches its effects or the mix. Its bus still runs
                // (on silence), so effect tails from before the fault ring out.
                buf[..out.len()].fill(0.0);
                if split {
                    bypass[..out.len()].fill(0.0);
                }
                if deck_cue.is_none() {
                    cue.fill(0.0);
                }
                recovery[index].miss(rate);
            }
            note_source(&mut recovery[index].panics, index as u8, ok);
            rec_lift.restore_deck(index, &mut s);
            if let Some(activity) = activity {
                activity.publish(index, &s);
            }
            drop(s);
            rack.process_guarded(i, &mut buf[..out.len()], rate);
            // Recombine after Pad / Beat FX, before the master bus and REC.
            // Neither dry audio nor a decaying effect may escape a silent route.
            if split {
                if !silent {
                    for ((o, wet), dry) in out.iter_mut().zip(&buf).zip(&bypass) {
                        *o += *wet + *dry;
                    }
                }
                rack.scratch[i ^ 1] = bypass;
            } else if !silent {
                for (o, v) in out.iter_mut().zip(&buf) {
                    *o += *v;
                }
            }
            rack.scratch[i] = buf;
        } else {
            let mut deck_out = isolated(iso_out, out.len());
            let ok = {
                let out_dst: &mut [f32] = match deck_out.as_deref_mut() {
                    Some(o) => o,
                    None => &mut *out,
                };
                let cue_dst: &mut [f32] = match deck_cue.as_deref_mut() {
                    Some(c) => c,
                    None => &mut *cue,
                };
                contained(|| {
                    recovery[index].render(&mut s, out_dst, cue_dst, channels, rate, &mut route)
                })
            };
            if ok {
                if let Some(o) = deck_out {
                    add_into(out, o);
                }
                if let Some(c) = deck_cue {
                    add_into(cue, c);
                }
            } else {
                // Without isolation buffers (an oversized, non-stereo period) the partial
                // mix can't be separated, so this one buffer is lost for every deck.
                if deck_out.is_none() {
                    out.fill(0.0);
                }
                if deck_cue.is_none() {
                    cue.fill(0.0);
                }
                recovery[index].miss(rate);
            }
            note_source(&mut recovery[index].panics, index as u8, ok);
            rec_lift.restore_deck(index, &mut s);
            if let Some(activity) = activity {
                activity.publish(index, &s);
            }
        }
    }
    if let Some(activity) = activity {
        activity.rendered();
    }
    // Decks are unlocked before the sampler and master FX, which use only the mixed signals.
    if !source_faulted(SOURCE_SAMPLER) {
        let mut sampler_out = isolated(iso_out, out.len());
        let mut sampler_cue = isolated(iso_cue, cue.len());
        let ok = {
            let out_dst: &mut [f32] = match sampler_out.as_deref_mut() {
                Some(o) => o,
                None => &mut *out,
            };
            let cue_dst: &mut [f32] = match sampler_cue.as_deref_mut() {
                Some(c) => c,
                None => &mut *cue,
            };
            contained(|| {
                mix_sampler(
                    out_dst,
                    cue_dst,
                    channels,
                    rate,
                    active_rack.as_deref_mut(),
                    &mut wait,
                )
            })
        };
        if ok {
            if let Some(o) = sampler_out {
                add_into(out, o);
            }
            if let Some(c) = sampler_cue {
                add_into(cue, c);
            }
        } else {
            if sampler_out.is_none() {
                out.fill(0.0);
            }
            if sampler_cue.is_none() {
                cue.fill(0.0);
            }
        }
        note_source(sampler_panics, SOURCE_SAMPLER, ok);
    }
    let master_fx_faults = if let Some(rack) = active_rack {
        rack.process_guarded(crate::fx::MASTER, out, rate)
    } else {
        0
    };
    if let Some(r) = rack.as_deref().and_then(|r| r.as_deref()) {
        crate::fx::live::MAIL.report(r);
    }
    drop(rack);
    // The independent preview treats the main mix, before REC and master gain/limiter.
    // It never alters cue-only audio, editor audition, or any legacy FX slot.
    if let Some((effect, route)) = master_delay.zip(delay_route) {
        effect.apply(route, rate, out);
    }
    // EDIT can spend only what the earlier sources left in the shared budget. It renders into
    // the isolation buffer first, so a panic halfway through leaves nothing of it in the mix.
    if !source_faulted(SOURCE_EDIT) {
        let mut edit_out = isolated(iso_out, out.len());
        let ok = {
            let dst: &mut [f32] = match edit_out.as_deref_mut() {
                Some(o) => o,
                None => &mut *out,
            };
            contained(|| {
                test_panic_point(SOURCE_EDIT);
                crate::edit_audio::mix(dst, channels, rate, &mut wait);
            })
        };
        if ok {
            if let Some(o) = edit_out {
                add_into(out, o);
            }
        } else if edit_out.is_none() {
            out.fill(0.0);
        }
        note_source(edit_panics, SOURCE_EDIT, ok);
    }
    if let Some(lan) = lan {
        lan.mix_received(out);
    }
    // Keep invalid FX or auxiliary results out of the recorder and limiter.
    let master_faults = master_fx_faults + crate::fx_health::sanitize(out);
    if master_faults != 0 {
        MASTER_NONFINITE_SAMPLES.fetch_add(master_faults, std::sync::atomic::Ordering::Relaxed);
    }
    // The master section (Performance mixer): measure the pre-limiter level so overload is visible.
    use std::sync::atomic::Ordering::Relaxed;
    // Sample the REC source once per block. The stream owns the master
    // gain ramp, so the recorder must never multiply the bus again.
    rec_lift.gain = 1.0;
    tap_before_master(out, channels, rate, master_target, master_gain, |mix| {
        if !rec_lift.post_master() {
            rec_tap_contained(mix, channels, rate, rec_lift, rec_panics);
        }
    });
    for (c, m) in MASTER_PEAK.iter().enumerate().take(channels.min(2)) {
        let p = out
            .iter()
            .skip(c)
            .step_by(channels.max(1))
            .fold(0.0f32, |a, v| a.max(v.abs()));
        if p > f32::from_bits(m.load(Relaxed)) {
            m.store(p.to_bits(), Relaxed);
        }
    }
    let hp_master = f32::from_bits(HP_MASTER_GAIN.load(Relaxed));
    master_gain.finish(out, cue, channels, rate, hp_master, |out| {
        if let Some(lan) = lan {
            lan.tap_guest(out);
        }
        if rec_lift.post_master() {
            rec_tap_contained(out, channels, rate, rec_lift, rec_panics);
        }
    });
}

#[cfg(test)]
mod lan_mix_render_tests {
    use super::*;
    use crate::lan_mix::{bridge::AudioBridge, Role};

    const FRAMES: usize = 240;
    const RATE: u32 = crate::lan_mix::bridge::RATE;

    fn render_test_period(lan: Option<&AudioBridge>) -> ([f32; FRAMES * 2], [f32; FRAMES * 2]) {
        let audio = Arc::new(Decoded {
            sr: RATE,
            samples: [0.25, -0.25].repeat(FRAMES * 4),
            raw_frames: FRAMES * 4,
            damaged: 0,
            truncated: false,
        });
        let decks = [Arc::new(Mutex::new(PlayState {
            audio: Some(audio),
            playing: true,
            volume: 1.0,
            strip: 1,
            ch_fader: 0.25,
            cue_gain: 1.0,
            ..PlayState::default()
        }))];
        let mut recovery = StreamDecks::new();
        let mut gain = MasterGain::for_stream();
        let mut master = [0.0; FRAMES * 2];
        let mut cue = [0.0; FRAMES * 2];
        render_cue(
            &decks,
            &mut master,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
        let ((), allocations) = crate::rt_guard::forbid_alloc(|| {
            render_cue_with_lan(
                &decks,
                &mut master,
                &mut cue,
                2,
                RATE,
                &mut recovery,
                None,
                &mut gain,
                None,
                lan,
            );
        });
        assert_eq!(allocations, 0);
        (master, cue)
    }

    #[test]
    fn lan_audio_changes_the_host_master_and_leaves_local_cue_bit_for_bit() {
        let saved = HP_MASTER_GAIN.swap(0, std::sync::atomic::Ordering::Relaxed);
        let host = AudioBridge::new(Role::Host);
        assert!(host.push_received(&[0.25; FRAMES * 2 * 3]));
        let (master, cue) = render_test_period(None);
        let (host_master, host_cue) = render_test_period(Some(&host));
        HP_MASTER_GAIN.store(saved, std::sync::atomic::Ordering::Relaxed);
        assert!(cue.iter().any(|sample| *sample != 0.0));
        assert_ne!(master, host_master);
        assert_eq!(host_cue, cue);
    }

    #[test]
    fn lan_guest_captures_post_master_audio_without_the_headphone_bus() {
        let saved = HP_MASTER_GAIN.swap(0, std::sync::atomic::Ordering::Relaxed);
        let guest = AudioBridge::new(Role::Guest);
        guest.set_transmit(true);
        let (master, cue) = render_test_period(Some(&guest));
        HP_MASTER_GAIN.store(saved, std::sync::atomic::Ordering::Relaxed);
        let mut sent = [0.0; FRAMES * 2];
        assert_eq!(guest.pop_sent(&mut sent), sent.len());
        assert_eq!(sent, master);
        assert!(cue.iter().any(|sample| *sample != 0.0));
        assert_ne!(sent, cue);
    }
}

/// The recorder's tap, contained like a source: a panic there loses that block of the
/// recording, never the master. After repeated panics the tap is taken out and the interface
/// stops the recording, keeping what was written so far (#128).
fn rec_tap_contained(
    mix: &mut [f32],
    channels: usize,
    rate: u32,
    lift: crate::recorder::MasterLift,
    panics: &mut u16,
) {
    if source_faulted(SOURCE_REC) {
        return;
    }
    let ok = contained(|| {
        test_panic_point(SOURCE_REC);
        crate::recorder::tap(mix, channels, rate, lift);
    });
    note_source(panics, SOURCE_REC, ok);
}

/// rekordbox parity (Preferences → Controller → Effect) for the master limiter: on, it keeps
/// rekordbox's law with no delay; off, a live output's master looks 1 ms ahead (#120).
pub static LIMITER_PARITY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Number of non-finite master-bus samples replaced before the recorder and limiter.
pub(crate) static MASTER_NONFINITE_SAMPLES: AtomicU64 = AtomicU64::new(0);

/// Highest pre-limiter master level since the meter last read it (L, R; f32 bits).
pub static MASTER_PEAK: [std::sync::atomic::AtomicU32; 2] = [
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
];

/// Read and clear the master meter's peaks.
pub fn take_master_peak() -> [f32; 2] {
    use std::sync::atomic::Ordering::Relaxed;
    [
        f32::from_bits(MASTER_PEAK[0].swap(0, Relaxed)),
        f32::from_bits(MASTER_PEAK[1].swap(0, Relaxed)),
    ]
}

/// Time a part takes to fade fully in or out when it is muted or unmuted.
pub const STEM_RAMP_SECS: f32 = 0.0033;

/// STEM ISO: the gain for a knob position (0 = fully left, 0.5 = centre, 1 = fully right), as
/// rekordbox 7.2.19's 256-step curve (`partIsoCurve`, read at `round(value * 255)`): kill at
/// the left end with a soft toe, a straight line up to unity, a flat zone around the centre
/// (steps 124 to 131, so a centred knob leaves the original playing), then a straight line
/// up to +6 dB.
pub fn stem_iso_gain(value: f32) -> f32 {
    let i = (value.clamp(0.0, 1.0) * 255.0).round() as i32;
    match i {
        0..=9 => 0.0006 * (i * i) as f32,
        10 => 0.0591,
        11 => 0.0691,
        12 => 0.0791,
        13 => 0.0895,
        14..=123 => 1.0 - (124 - i) as f32 / 122.0,
        124..=131 => 1.0,
        132..=252 => 1.0 + (i - 131) as f32 * (0.9952623 / 122.0),
        _ => 1.9952623,
    }
}

/// Frames per search grain at the device rate (60 ms).
fn search_grain(rate: u32) -> usize {
    (rate as usize * 60 / 1000).max(1)
}

/// A zero-target one-pole gain can get stuck at a subnormal value indefinitely. Clear
/// only that tail, keeping all normal values and nonzero targets unchanged. Doing this
/// once per buffer adds no checks to the sample loop and bounds the tail to one buffer.
#[inline]
fn clear_zero_gain_tail(gain: &mut f32, target: f32) {
    if target == 0.0 && gain.is_subnormal() {
        *gain = target;
    }
}

/// One physical mixer slot and its slice of the shared callback lock budget.
struct DeckRoute<'a> {
    /// Preallocated bypass for the post-fader deck effects, when requested.
    dry: Option<&'a mut [f32]>,
    index: usize,
    silent: bool,
    wait: &'a mut std::time::Duration,
}

/// Add one standalone deck's audio to `out` and advance its position (test harness).
#[cfg(test)]
pub fn render_deck(s: &mut PlayState, out: &mut [f32], channels: usize, rate: u32) {
    render_deck_cue(s, out, &mut [], channels, rate)
}

#[inline]
fn deck_at_rest(index: usize, s: &PlayState) -> bool {
    !s.playing
        && s.search == 0.0
        && !s.dk.scratch_active()
        // The last counted move may have ended on the previous period's last
        // sample. A paused deck still has to finish its short release fade.
        && (!s.smooth || (s.dsp.att == 0 && s.dsp.ramp == 0))
        && !crate::groove::wants_render(index)
}

#[cfg(test)]
fn render_deck_cue(
    s: &mut PlayState,
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
) {
    let mut wait = audio_wait_budget(out.len() / channels.max(1), rate);
    let mut route = DeckRoute {
        dry: None,
        silent: false,
        index: usize::from(s.deck_no).min(3),
        wait: &mut wait,
    };
    render_deck_cue_on::<false>(s, out, cue, channels, rate, &mut route);
}

#[cfg(test)]
#[test]
fn mix_point_silent_route_keeps_master_and_recording_silent() {
    let mut deck = PlayState::default();
    deck.audio = Some(std::sync::Arc::new(Decoded {
        sr: 48_000,
        samples: vec![0.25; 4096],
        raw_frames: 2048,
        damaged: 0,
        truncated: false,
    }));
    deck.playing = true;
    deck.strip = 1;
    deck.cue_gain = 0.5;
    let mut wait = std::time::Duration::ZERO;
    let mut route = DeckRoute {
        dry: None,
        index: 1,
        silent: true,
        wait: &mut wait,
    };
    let mut master = [0.0f32; 128];
    let mut cue = [0.0f32; 128];
    render_deck_cue_on::<false>(&mut deck, &mut master, &mut cue, 2, 48_000, &mut route);
    let mut rec = [f32::NAN; 128];
    let mut gain = MasterGain::default();
    tap_before_master(&mut master, 2, 48_000, Some(1.0), &mut gain, |mix| {
        rec.copy_from_slice(mix);
    });
    assert_eq!(master, [0.0; 128]);
    assert_eq!(rec, [0.0; 128]);
    assert!(
        cue.iter().any(|sample| *sample > 0.0),
        "SILENT must not mute pre-fader CUE"
    );
    assert!(deck.pos > 0.0 && !deck.muted);
    route.silent = false;
    render_deck_cue_on::<false>(&mut deck, &mut master, &mut [], 2, 48_000, &mut route);
    assert!(master.iter().any(|v| *v > 0.0));
}

/// Add deck audio and its pre-fader CUE feed using the caller's fixed slot (not UI metadata).
fn render_deck_cue_on<const DIRECT: bool>(
    s: &mut PlayState,
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    route: &mut DeckRoute<'_>,
) {
    if !DIRECT && s.selective_fx() {
        render_signal::<false, true>(s, out, cue, channels, rate, route);
    } else {
        s.dsp.parts.clear();
        render_signal::<DIRECT, false>(s, out, cue, channels, rate, route);
    }
}

// Specialize once per block. The ordinary and direct-output builds have no
// per-frame part-routing branches, extra interpolation or second EQ pass.
fn render_signal<const DIRECT: bool, const SPLIT: bool>(
    s: &mut PlayState,
    out: &mut [f32],
    cue: &mut [f32],
    channels: usize,
    rate: u32,
    route: &mut DeckRoute<'_>,
) {
    use crate::deck::{Jog, BEND_LIMIT};
    s.peak = [0.0; 2];
    let censor = s.pads.prepare_censor(s.dk.reverse, rate);
    let searching = s.search != 0.0;
    let smooth = s.smooth;
    let jog = s.dk.jog;
    s.dsp.set_fade_rate(rate);
    let top = s.dsp.fade_top;
    let fade_curve = |i| recovery_gain(i, usize::from(top) + 1);
    // Nothing sounds and nothing moves: the deck rests where it is.
    if deck_at_rest(route.index, s) {
        // (It keeps a fractional position, so rim and jog moves keep their fractions; at the
        // file's own rate it glides onto a whole frame once it plays, see "move on".)
        if s.dsp.live_pitch_selected {
            s.reset_live_pitch();
        }
        s.search_count = 0;
        s.dsp.track_level = None;
        s.dsp.cue_level = None;
        s.dsp.st.active = false;
        s.dsp.expect = s.pos;
        s.dsp.snd = s.pos;
        s.dsp.pending = false;
        s.dsp.vel = 0.0;
        s.dsp.ramp = 0;
        s.dsp.att = 0;
        s.dsp.was_playing = false;
        s.dsp.parts.clear();
        s.dsp.was_jog = jog;
        s.dk.vel = 0.0;
        if !s.slip {
            s.slip_pos = None;
        }
        return;
    }
    let Some(audio) = s.audio.clone() else { return };
    let step = audio.sr as f64 / rate as f64;
    let frames = audio.frames();
    let last = frames.saturating_sub(2) as f64;
    let muted = s.muted || route.silent;
    let gain_frames = (rate.saturating_add(100) / 200).max(1) as f32;
    let source_gain = if DIRECT { 1.0 } else { s.volume * s.gain };
    let track_target = finite_or_silence(source_gain * if searching { 0.7 } else { 1.0 });
    s.dsp
        .track_level
        .get_or_insert_with(|| crate::deck::Ramp::at(track_target))
        .set(track_target, gain_frames);
    let click_len = (rate as f64 * 0.03) as usize;
    let bypass_target = s.stem_fx.map(|enabled| if enabled { 0.0 } else { 1.0 });
    if SPLIT {
        s.dsp.parts.begin(bypass_target, s.dsp.was_playing);
    }
    let stems = s.stems.clone();
    let live = s.stem_preview.clone();
    let preview = live.as_deref().map(|p| (p, p.ready_frames()));
    let stem_ratio = crate::stems::htdemucs::SAMPLE_RATE as f64 / audio.sr.max(1) as f64;
    let preview_here = preview.is_some_and(|(p, ready)| {
        ready >= 4 && (ready == p.len() || s.pos.max(0.0) * stem_ratio + 2.0 < ready as f64)
    });
    // Where the gains of the original and the parts are heading. The parts are used only
    // while one of them is muted or off unity; until then the original plays untouched.
    // A non-finite target would poison the ramp itself, keeping the whole deck
    // silent even after the next valid controller value.
    let levels = s.stem_levels();
    let use_parts = (stems.is_some() || preview_here) && levels != [1.0; 4];
    let mut stem_target = [if use_parts { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0, 0.0];
    if use_parts {
        stem_target[1..].copy_from_slice(&levels);
    }
    if stems.is_none() && !preview_here {
        s.dsp.stem_g = [1.0, 0.0, 0.0, 0.0, 0.0];
    }
    // A full on/off change takes 3.3 ms (rekordbox's `udsp::GainController`: 145.53 frames
    // at 44.1 kHz), at a constant slope, so smaller moves are proportionally quicker.
    let stem_k = 1.0 / (STEM_RAMP_SECS * rate as f32);
    let src = Src {
        audio: &audio,
        frames,
        stems: stems.as_deref(),
        preview,
        g: std::cell::Cell::new(s.dsp.stem_g),
        stem_ratio,
        out_rate: rate,
    };
    let metro = if DIRECT || searching {
        None
    } else {
        s.metronome.clone()
    };
    // Search grains: 60 ms, or the length the deck asks for (rekordbox's scan: 133 ms).
    let grain = if s.dk.scan_grain > 0.0 {
        ((s.dk.scan_grain * rate as f64) as usize).max(1)
    } else {
        search_grain(rate)
    };
    let n_out = out.len() / channels.max(1);
    // Bend slope (rekordbox's `BendTaskOnPreRender`): the bend grows by the slope for every
    // millisecond, up to +-0.42.
    if s.dk.bend_slope != 0.0 {
        s.dk.bend_acc = (s.dk.bend_acc + s.dk.bend_slope * n_out as f64 * 1000.0 / rate as f64)
            .clamp(-BEND_LIMIT, BEND_LIMIT);
    }
    // Speed and pitch for this buffer. The base tempo is limited to -100 .. +100 % as in
    // rekordbox's engine (speed 0 .. 2). The pitch follows the speed unless Master Tempo
    // holds it; the key shift is on top of either.
    let speed = if searching {
        1.0
    } else {
        (s.tempo + s.bend + s.dk.bend_acc + s.sync_bend).clamp(0.0, 2.0)
    };
    let dir = if s.dk.reverse { -1.0 } else { 1.0 };
    let pitch = if searching {
        1.0
    } else {
        (if s.master_tempo { 1.0 } else { speed }) * 2f64.powf(s.key_shift as f64 / 12.0)
    };
    let stretch = (pitch - speed).abs() > 1e-9;
    let hop = ((rate as usize) / 50).clamp(64, 4096);
    let fader_k = (1.0 / (0.005 * rate as f32)).min(1.0);
    // The channel strip: none (Export), the equalizer (1: DJM-900NXS2 type, 3: DJM-900NXS
    // type), or the isolator (rekordbox's band gains: kill at the left end, flat at the
    // centre, +6 dB at the right, the same curve as STEM ISO).
    // A change of type fades the old one out and the new one in, 3.3 ms each (`EqIso`); the
    // DJM-900NXS type follows its knobs in filter steps (deck.rs).
    let want_strip = s.strip;
    let eq_pos = s.eq_pos.map(|v| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.5
        }
    });
    let eq_gain = s.eq_gain.map(|v| if v.is_finite() { v } else { 1.0 });
    // Repair the persistent mix state at block boundaries; valid gains take the
    // same per-sample ramp. Do not feed a bad control packet into it.
    for state in [&mut s.dsp.trim, &mut s.dsp.ch_fader, &mut s.dsp.fader] {
        if !state.is_finite() {
            *state = 1.0;
        }
    }
    for gain in &mut s.dsp.eq.g {
        if !gain.is_finite() {
            *gain = 1.0;
        }
    }
    let trim = if s.trim.is_finite() {
        s.trim
    } else {
        s.dsp.trim
    };
    let ch_fader = if s.ch_fader.is_finite() {
        s.ch_fader
    } else {
        s.dsp.ch_fader
    };
    let fader = if s.fader.is_finite() {
        s.fader
    } else {
        s.dsp.fader
    };
    let mut strip = if DIRECT {
        0
    } else {
        s.dk.eqsw.begin(want_strip, rate)
    };
    let mut eq_on = !DIRECT && (s.eq_on || strip == 2);
    if eq_on {
        s.dsp.eq.prepare(rate);
        if SPLIT {
            s.dsp.parts.eq.prepare(rate);
        }
    }
    if strip != 3 {
        s.dk.nxs.ready = false;
    }
    // A long device period can exceed the full EQ sweep time. Update at most
    // 64 frames at once, keeping the same knob law as short device periods.
    const EQ_QUANTUM: usize = 64;
    let mut next_eq = 0;
    let iso_of = |strip: u8, pos: [f32; 3], gain: [f32; 3]| {
        if strip == 2 {
            [
                stem_iso_gain(pos[0]),
                stem_iso_gain(pos[1]),
                stem_iso_gain(pos[2]),
            ]
        } else {
            gain
        }
    };
    let mut iso_gain = iso_of(strip, eq_pos, eq_gain);
    let mut peak = [0.0f32; 2];
    let cfx_on = strip != 0;
    // Stored Color FX kind 4 is the live deck PITCH choice. Its renderer is
    // independent of the other Color FX engines and does not affect master or pads.
    // NOISE can generate sound with no input. Use the effect's own return
    // to center when the last selected part is switched off.
    let color = if SPLIT && s.stem_fx == [false; 4] {
        0.5
    } else {
        s.cfx_color
    };
    let live_pitch = cfx_on && s.cfx_kind == 4;
    if s.dsp.live_pitch_selected && !live_pitch {
        s.reset_live_pitch();
        s.dsp.cfx.invalidate_selection();
    }
    s.dsp.live_pitch_selected = live_pitch;
    if !stretch {
        s.dsp.st.active = false;
    }
    // Crossfader: the gain of the side the deck is assigned to moves in a 2 ms ramp; a new
    // assignment fades the old side out over 3.3 ms, then the new one in (rekordbox's
    // `CrossFaderVolumeControl` and `CrossFaderAssign`).
    let route_on = !DIRECT && s.dk.route != 255;
    if route_on {
        let n33 = (0.0033 * rate as f32).round().max(1.0);
        let side = |r: u8| match r {
            1 => s.dk.xf[0],
            2 => s.dk.xf[1],
            _ => 1.0,
        };
        let d = &mut s.dsp;
        if d.route == 255 {
            d.route = s.dk.route;
            d.assign = crate::deck::Ramp::at(1.0);
            d.xfade = crate::deck::Ramp::at(side(d.route));
        }
        if d.route != s.dk.route && d.assign.idle() {
            if d.assign.cur > 0.0 {
                d.assign.set(0.0, n33);
            } else {
                d.route = s.dk.route;
                d.xfade = crate::deck::Ramp::at(side(d.route));
                d.assign.set(1.0, n33);
            }
        }
        d.xfade
            .set(side(d.route), (0.002 * rate as f32).round().max(1.0));
    }
    // Vinyl start and stop: the speed changes in a straight line, taking the set time for a
    // full speed's worth (rekordbox's `VinylSpeedAdjustor`). Which ramp runs is decided where
    // play, pause and the jog change.
    let (k_start, k_stop) = if smooth {
        (
            1000.0 / (s.dk.start_ms.max(0.1) as f64 * rate as f64),
            1000.0 / (s.dk.stop_ms.max(0.1) as f64 * rate as f64),
        )
    } else {
        (f64::INFINITY, f64::INFINITY)
    };
    {
        let d = &mut s.dsp;
        if !smooth || searching {
            d.ramp = 0;
        } else if jog != d.was_jog {
            d.ramp = match jog {
                // A touch brakes the platter to a stop; letting go starts it again.
                Jog::Touch => 2,
                Jog::Speed(_) => d.ramp,
                Jog::None => s.playing as u8,
            };
        } else if s.playing != d.was_playing && jog == Jog::None {
            // With Master Tempo and less than two blocks of stop ramp, pause only fades.
            let short = d.vel.abs() / k_stop < 2.0 * 256.0 * rate as f64 / 44100.0;
            d.ramp = if s.playing {
                1
            } else if s.master_tempo && short {
                0
            } else {
                2
            };
        }
        // A real movement of the platter ends a ramp.
        if matches!(jog, Jog::Speed(v) if v.abs() >= 0.05) {
            d.ramp = 0;
        }
        d.was_jog = jog;
        d.was_playing = s.playing;
    }
    // SLIP: the background position starts when a loop begins, a pad is held, the deck is
    // reversed or scratched, and playback comes back to it when that ends. (Slip reverse
    // does the same without the SLIP button.)
    let slip_action = s.loop_range.is_some() || s.slip_hold || s.dk.reverse || jog != Jog::None;
    let forced_slip = (s.dk.reverse && s.dk.slip_reverse) || s.slip_loop_held();
    if s.playing && ((s.slip && slip_action) || forced_slip) {
        if s.slip_pos.is_none() {
            s.slip_pos = Some(s.pos);
        }
    } else if let Some(b) = s.slip_pos.take() {
        if (s.slip || s.dk.slip_return) && s.playing {
            // (The deck fades out before it moves: it lands where the track is by then.)
            let lead = if smooth {
                f64::from(s.dsp.att.saturating_sub(1)) * step * speed
            } else {
                0.0
            };
            s.pos = (b + lead).clamp(0.0, last);
        }
    }
    s.dk.slip_return = forced_slip;
    // A position that is not where the last buffer left it has been moved. As in rekordbox
    // (`doFadeOutAndMovePlayingPos`), what was sounding fades out first (about 1 ms, raised
    // cosine), then the deck moves and fades in.
    if (s.pos - s.dsp.expect).abs() > 2.0 * step.max(1.0) {
        if smooth && s.dsp.att > 0 {
            s.dsp.pending = true;
        } else {
            // (A move with no fade lands on a whole frame at the file's own rate too.)
            if step == 1.0 {
                s.pos = s.pos.round();
            }
            s.dsp.snd = s.pos;
            s.dsp.pending = false;
        }
    } else if !s.dsp.pending {
        s.dsp.snd = s.pos;
    }
    let target = if searching {
        1.0
    } else {
        match jog {
            Jog::Speed(v) => v,
            Jog::Touch => 0.0,
            Jog::None => {
                if s.playing {
                    dir * speed
                } else {
                    0.0
                }
            }
        }
    };
    // The loop as whole source frames, so that every pass is the same samples. Its wrap is
    // smoothed (fade out before, fade in after) unless the loop is 2 ms or shorter.
    let mut lp = s
        .loop_range
        .map(|(a, b)| ((a * audio.sr as f64).round(), (b * audio.sr as f64).round()))
        .filter(|(a, b)| b > a);
    let mut lp_smooth = smooth
        && lp
            .map(|(a, b)| (b - a) / audio.sr as f64 > crate::deck::LOOP_SMOOTH_SECS)
            .unwrap_or(false);
    let have_cue = !cue.is_empty() && cue.len() / 2 >= out.len() / channels.max(1);
    if have_cue {
        let cue_target = finite_or_silence(s.cue_gain * s.gain).max(0.0);
        s.dsp
            .cue_level
            .get_or_insert_with(|| crate::deck::Ramp::at(cue_target))
            .set(cue_target, gain_frames);
    } else {
        s.dsp.cue_level = None;
    }
    // Groove Circuit: this deck's DRUM SWAP slots (and its drums under DRUM RELEASE FX).
    let gc = crate::groove::deck_block(
        route.index,
        s,
        &audio,
        speed,
        &mut stem_target,
        out.len() / channels.max(1),
        rate,
        route.wait,
    );
    let counted = !searching && matches!(jog, Jog::Speed(_)) && s.dk.jog_left.is_some();
    for (fi, f) in out.chunks_mut(channels).enumerate() {
        let d = &mut s.dsp;
        let cue_gain = d.cue_level.as_mut().map_or(0.0, |ramp| ramp.next());
        let track_gain = d.track_level.as_mut().map_or(0.0, |ramp| ramp.next());
        let held = counted && (target == 0.0 || s.dk.jog_left == Some(0.0));
        let target = if held { 0.0 } else { target };
        // ---- speed
        match d.ramp {
            1 => {
                let diff = target - d.vel;
                if diff.abs() <= k_start {
                    d.vel = target;
                    d.ramp = 0;
                } else {
                    d.vel += k_start * diff.signum();
                }
            }
            2 => {
                if d.vel.abs() <= k_stop {
                    d.vel = 0.0;
                    d.ramp = 0;
                    d.att = 0;
                } else {
                    d.vel -= k_stop * d.vel.signum();
                }
            }
            // (After pause without a ramp the sound runs on for the length of the fade.)
            _ => {
                if target != 0.0 || d.att == 0 || !smooth || matches!(jog, Jog::Speed(_)) {
                    d.vel = target;
                }
            }
        }
        // ---- level
        let run = searching
            || matches!(jog, Jog::Speed(_))
            || (s.playing && jog == Jog::None)
            || d.ramp != 0;
        // Exhausted MIDI counts stop the playhead immediately. Fade the
        // stationary sample to zero over the existing ~1 ms envelope. A
        // new turn or release reverses that envelope from its current gain.
        let want = !d.pending && run && !held;
        if !smooth {
            d.att = top;
        } else if want {
            if d.att < top {
                d.att += 1;
            }
        } else if d.att > 0 {
            d.att -= 1;
        }
        if d.att == 0 && d.pending {
            // Faded out: now the deck moves. At the file's own rate it lands on a whole frame,
            // so unit-speed playback reads samples directly (`sinc::read`'s exact path).
            d.pending = false;
            if step == 1.0 {
                s.pos = s.pos.round();
            }
            d.snd = s.pos;
            d.st.active = false;
        }
        if d.att == 0 && !(run && !d.pending) && d.ramp == 0 {
            d.vel = 0.0;
            d.expect = s.pos;
            break;
        }
        let g_stop = if d.ramp == 2 {
            fade_curve((d.vel.abs() / k_stop) as usize)
        } else {
            1.0
        };
        // ---- position rules (for the deck's own sound, not for one that is fading out)
        let mut dip = 1.0f32;
        if !d.pending {
            if searching {
                // After each grain the position skips so that, overall, it moves at `search`
                // times normal speed (backward for negative values).
                s.search_count += 1;
                if s.search_count >= grain {
                    s.search_count = 0;
                    d.snd = (d.snd + (s.search - 1.0) * grain as f64 * step).clamp(0.0, last);
                }
            } else {
                // SLICER: its roll, return and loop-mode jumps (pad_audio.rs), de-clicked
                // like a loop's wrap.
                if s.pads.position(&mut d.snd, step * d.vel) && smooth {
                    d.since = 0;
                }
                if smooth && s.pads.slicer.on {
                    if let Some(dist) = s.pads.slicer.frames_to_jump(d.snd, step * d.vel) {
                        if dist < top as f64 {
                            dip = dip.min(fade_curve(dist as usize));
                        }
                    }
                }
                // A quantized jump waiting for its place (sample exact, like a loop's wrap).
                if let Some((exit, enter)) = s.dk.warp {
                    if (d.vel > 0.0 && d.snd >= exit) || (d.vel < 0.0 && d.snd <= exit) {
                        d.snd = (enter + (d.snd - exit)).clamp(0.0, last);
                        s.dk.warp = None;
                        // (An auto beat loop entered on its lattice starts now; deck.rs.)
                        if let Some((a, b)) = s.dk.arm_loop.take() {
                            s.loop_range = Some((a, b));
                            lp = Some((
                                (a * audio.sr as f64).round(),
                                (b * audio.sr as f64).round(),
                            ))
                            .filter(|(a, b)| b > a);
                            lp_smooth = smooth && (b - a) > crate::deck::LOOP_SMOOTH_SECS;
                        }
                        if smooth {
                            d.since = 0;
                        }
                    } else if smooth && d.vel != 0.0 {
                        let dist = (exit - d.snd) / (step * d.vel);
                        if dist >= 0.0 && dist < top as f64 {
                            dip = fade_curve(dist as usize);
                        }
                    }
                }
                if let Some((a, b)) = lp {
                    let len = b - a;
                    if d.vel >= 0.0 && d.snd >= b {
                        d.snd = a + (d.snd - b) % len;
                        if lp_smooth {
                            d.since = 0;
                        }
                    } else if d.vel < 0.0 && d.snd < a {
                        d.snd = b - (a - d.snd) % len;
                        if lp_smooth {
                            d.since = 0;
                        }
                    } else if lp_smooth && d.vel != 0.0 {
                        let dist =
                            if d.vel > 0.0 { b - d.snd } else { d.snd - a } / (step * d.vel.abs());
                        if dist < top as f64 {
                            dip = dip.min(fade_curve(dist.max(0.0) as usize));
                        }
                    }
                }
            }
            if d.since < top {
                dip = dip.min(fade_curve(d.since as usize));
                d.since += 1;
            }
        }
        // ---- the ends of the track
        let p = d.snd;
        if (p as usize + 1 >= frames && d.vel >= 0.0) || (p <= 0.0 && d.vel < 0.0) {
            if d.pending {
                d.pending = false;
                d.snd = s.pos;
                d.att = 0;
                continue;
            }
            if jog == Jog::None || searching {
                if p > 0.0 || !searching {
                    s.playing = false;
                }
                s.pos = if p <= 0.0 {
                    0.0
                } else {
                    frames.saturating_sub(1) as f64
                };
                d.snd = s.pos;
                d.expect = s.pos;
                d.vel = 0.0;
                d.ramp = 0;
                d.att = 0;
                break;
            }
            // (Scratched against an end: the platter turns, the sound stays at the end.)
            d.snd = p.clamp(0.0, last);
        }
        let p = d.snd;
        if d.stem_g != stem_target {
            for (g, t) in d.stem_g.iter_mut().zip(stem_target) {
                *g += (t - *g).clamp(-stem_k, stem_k);
            }
            src.g.set(d.stem_g);
        }
        // Key lock only while the deck plays at its own speed: ramps, scratching and a sound
        // that is fading out are plain resampling (rekordbox's `updateTimeStretchMode`).
        let plain = !stretch
            || d.pending
            || d.ramp != 0
            || jog != Jog::None
            || searching
            || d.vel != dir * speed;
        let bypass = if SPLIT {
            d.parts.advance(bypass_target, stem_k)
        } else {
            [0.0; 4]
        };
        let ((mut l, mut r), mut dry) = if plain {
            d.st.active = false;
            if held && (!smooth || d.att == 0) {
                // Once the fade ends, never sustain a DC offset.
                ((0.0, 0.0), [0.0; 2])
            } else {
                src.read::<SPLIT>(p, step * d.vel, bypass)
            }
        } else {
            d.st.read::<SPLIT>(&src, p, pitch * step * dir, hop, bypass)
        };
        // The settled attenuator is unity. Skip the trigonometric curve on ordinary
        // playback, while still applying seek/loop dips and a moving stop ramp.
        if smooth && (d.att < top || dip != 1.0 || g_stop != 1.0) {
            // Raised cosine over about 1 ms, retaining the 44-step shape at 44.1 kHz.
            let g = fade_curve(d.att as usize) * dip * g_stop;
            l *= g;
            r *= g;
            if SPLIT {
                dry = dry.map(|x| x * g);
            }
        }
        // (Groove Circuit's slots after the deck's own fades: a slot also sounds while the
        // deck stands.)
        if let Some(g) = gc.as_ref() {
            let (gl, gr) = g.at(fi);
            l += gl;
            r += gr;
            if SPLIT {
                dry[0] += gl * bypass[0];
                dry[1] += gr * bypass[0];
            }
        }
        // Stem and Groove sources do not necessarily originate in the file decoder.
        // Catch bad samples before writing them into the deck's persistent DSP state.
        l = finite_or_silence(l);
        r = finite_or_silence(r);
        if SPLIT {
            dry = dry.map(finite_or_silence);
        }
        if eq_on {
            for k in 0..3 {
                d.eq.g[k] += (iso_gain[k] - d.eq.g[k]) * fader_k;
            }
            l = d.eq.run(0, l);
            r = d.eq.run(1, r);
            if SPLIT {
                d.parts.eq.g = d.eq.g;
                dry = [d.parts.eq.run(0, dry[0]), d.parts.eq.run(1, dry[1])];
            }
        }
        let monitor_strip = strip != 0;
        if monitor_strip {
            d.trim += (trim - d.trim) * fader_k;
            l *= d.trim;
            r *= d.trim;
            if SPLIT {
                dry = dry.map(|x| x * d.trim);
            }
            if strip == 1 || strip == 3 {
                if fi >= next_eq {
                    let count = n_out.saturating_sub(fi).min(EQ_QUANTUM);
                    let knobs = if strip == 3 {
                        s.dk.nxs.advance(eq_pos, count, rate)
                    } else {
                        eq_pos
                    };
                    d.eq3.nxs = strip == 3;
                    d.eq3.prepare(rate, knobs, count);
                    if SPLIT {
                        d.parts.eq3.match_response(&d.eq3);
                    }
                    next_eq = fi + count;
                }
                l = d.eq3.run(0, l);
                r = d.eq3.run(1, r);
                if SPLIT {
                    dry = [d.parts.eq3.run(0, dry[0]), d.parts.eq3.run(1, dry[1])];
                }
            }
            let (eg, switched) = s.dk.eqsw.next(want_strip, rate);
            if let Some(m) = switched {
                // The new type starts from a clean state (`initialize`).
                strip = m;
                eq_on = s.eq_on || strip == 2;
                d.eq = Iso3::new();
                d.eq.prepare(rate);
                d.eq3 = crate::mixer::Eq3::new();
                if SPLIT {
                    d.parts.eq = Iso3::new();
                    d.parts.eq.prepare(rate);
                    d.parts.eq3 = crate::mixer::Eq3::new();
                }
                s.dk.nxs.ready = false;
                next_eq = fi + 1;
                iso_gain = iso_of(strip, eq_pos, eq_gain);
            }
            l *= eg;
            r *= eg;
            if SPLIT {
                dry = dry.map(|x| finite_or_silence(x * eg));
                l -= dry[0];
                r -= dry[1];
            }
            // Sound Color FX: after the EQ, before the meter, the CUE feed and the faders.
            if live_pitch {
                [l, r] = d.live_pitch.process([l, r], color, s.cfx_param, rate);
            } else if cfx_on {
                let mut fr = [l, r];
                d.cfx
                    .process_live(s.cfx_kind, color, s.cfx_param, &mut fr, rate);
                [l, r] = fr;
            }
            // Both meter and pre-fader CUE hear the whole deck after Color FX.
            if SPLIT {
                l += dry[0];
                r += dry[1];
            }
        }
        // ACT. CENSR is a whole-deck edit. Monitor the same result in CUE,
        // the channel meter and direct output, before faders and Beat FX.
        s.pads.sound(censor, p, &mut l, &mut r, rate);
        if monitor_strip {
            // The level meter's tap: after the EQ, before the faders (with the track's gain).
            peak[0] = peak[0].max((l * s.gain).abs());
            peak[1] = peak[1].max((r * s.gain).abs());
            // The headphones CUE feed is taken at the same point.
            if cue_gain > 0.0 {
                cue[fi * 2] += l * cue_gain;
                cue[fi * 2 + 1] += r * cue_gain;
            }
        }
        let level = if DIRECT {
            peak[0] = peak[0].max(l.abs());
            peak[1] = peak[1].max(r.abs());
            track_gain
        } else {
            d.ch_fader += (ch_fader - d.ch_fader) * fader_k;
            let xf = if route_on {
                d.xfade.next() * d.assign.next()
            } else {
                d.fader += (fader - d.fader) * fader_k;
                d.fader
            };
            track_gain * xf * d.ch_fader
        };
        // The safety gate is immediate even when an ordinary track level is ramping.
        let vol = if muted { 0.0 } else { level };
        let mut click = 0.0f32;
        if let Some(beats) = metro.as_ref() {
            // The beat list can be replaced by a shorter one (another track, a grid edit).
            if s.next_click > beats.len() {
                s.next_click = 0;
            }
            let t = p / audio.sr as f64;
            while s.next_click < beats.len() && beats[s.next_click] < t - 0.05 {
                s.next_click += 1;
            }
            if s.next_click > 0 && beats[s.next_click - 1] > t {
                s.next_click = 0;
            }
            if s.next_click < beats.len() && t >= beats[s.next_click] {
                s.click_phase = 0;
                s.next_click += 1;
            }
            if s.click_phase < click_len {
                let env = 1.0 - s.click_phase as f32 / click_len as f32;
                click = (s.click_phase as f32 * 2.0 * std::f32::consts::PI * 1500.0 / rate as f32)
                    .sin()
                    * env
                    * s.metronome_vol
                    * if muted { 0.0 } else { 1.0 };
                s.click_phase += 1;
            }
        }
        if SPLIT {
            if let Some(buf) = route.dry.as_deref_mut() {
                buf[fi * 2] = dry[0] * vol;
                buf[fi * 2 + 1] = dry[1] * vol;
                l -= dry[0];
                r -= dry[1];
            }
        }
        if channels >= 2 {
            f[0] += l * vol + click;
            f[1] += r * vol + click;
        } else {
            f[0] += 0.5 * (l + r) * vol + click;
        }
        // ---- move on
        let mut advance = step * d.vel;
        if step == 1.0
            && d.vel.abs() == 1.0
            && d.ramp == 0
            && jog == Jog::None
            && !searching
            && !counted
        {
            // At the file's own rate and speed, glide onto a whole frame (at most 0.2 % fast
            // or slow, at most 250 frames) after a paused move, a start ramp, a bend or a loop
            // wrap left the position between frames: from then on the deck reads samples directly
            // (`sinc::read`'s exact path) instead of through the kernel.
            let off = d.snd - d.snd.round();
            if off != 0.0 {
                advance -= off.clamp(-UNIT_GLIDE, UNIT_GLIDE);
            }
        }
        if counted {
            // The final output frame may cover a fraction of a source frame.
            let left = s.dk.jog_left.as_mut().unwrap();
            advance = advance.clamp(left.min(0.0), left.max(0.0));
            *left -= advance;
            if left.abs() < 1e-9 {
                *left = 0.0;
                s.dk.jog = Jog::Speed(0.0);
                // A release before the next callback must not carry this
                // velocity into a paused deck's fade and overshoot its mark.
                d.vel = 0.0;
            }
        }
        d.snd += advance;
        if jog != Jog::None {
            d.snd = d.snd.clamp(0.0, last);
        }
        d.st.expect = d.snd;
        if !d.pending {
            s.pos = d.snd;
        }
        d.expect = s.pos;
        if s.playing {
            if let Some(b) = s.slip_pos.as_mut() {
                *b += step * speed;
            }
        }
    }
    s.dk.vel = s.dsp.vel;
    s.peak = peak;
    clear_zero_gain_tail(&mut s.dsp.ch_fader, s.ch_fader);
    clear_zero_gain_tail(&mut s.dsp.fader, s.fader);
    if strip != 0 {
        clear_zero_gain_tail(&mut s.dsp.trim, s.trim);
    }
    if eq_on {
        for (gain, target) in s.dsp.eq.g.iter_mut().zip(iso_gain) {
            clear_zero_gain_tail(gain, target);
        }
    }
}

/// Metronome click level for the three volume steps of the GRID panel (1 = quiet … 3 = loud).
pub fn metronome_level(step: u8) -> f32 {
    match step {
        0 | 1 => 0.2,
        2 => 0.45,
        _ => 0.9,
    }
}

pub fn has_audio_extension(p: &std::path::Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("mp3" | "m4a" | "aac" | "mp4" | "wav" | "aif" | "aiff" | "flac" | "alac" | "ogg")
    )
}

#[cfg(test)]
mod gapless_probe {
    #[test]
    #[ignore]
    fn trim_amounts() {
        use symphonia::core::codecs::audio::AudioDecoderOptions;
        use symphonia::core::formats::{FormatOptions, TrackType};
        for p in std::env::var("PREPDECK_AUDIO")
            .unwrap_or_default()
            .split('|')
            .filter(|s| !s.is_empty())
        {
            let mut n = [0usize; 2];
            for (k, g) in [false, true].iter().enumerate() {
                let file = std::fs::File::open(p).unwrap();
                let mss =
                    symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
                let mut hint = symphonia::core::formats::probe::Hint::new();
                hint.with_extension("mp3");
                let mut f = symphonia::default::get_probe()
                    .probe(&hint, mss, FormatOptions::default(), Default::default())
                    .unwrap();
                let tr = f.default_track(TrackType::Audio).unwrap().clone();
                if k == 1 {
                    eprintln!("delay {:?} padding {:?}", tr.delay, tr.padding);
                }
                let params = tr.codec_params.as_ref().and_then(|p| p.audio()).unwrap();
                let mut dec = symphonia::default::get_codecs()
                    .make_audio_decoder(params, &AudioDecoderOptions::default().gapless(*g))
                    .unwrap();
                while let Ok(Some(pk)) = f.next_packet() {
                    if let Ok(b) = dec.decode(&pk) {
                        n[k] += b.frames();
                    }
                }
            }
            eprintln!(
                "raw {} gapless {} diff {} :: {}",
                n[0],
                n[1],
                n[0] as i64 - n[1] as i64,
                p.rsplit('/').next().unwrap()
            );
        }
    }
}

#[cfg(test)]
mod device_probe {
    #[test]
    #[ignore]
    fn lists_output_devices() {
        let t = std::time::Instant::now();
        let d = super::Player::output_devices_within(std::time::Duration::from_secs(5));
        eprintln!("devices after {:?}: {d:?}", t.elapsed());
    }
}

#[cfg(test)]
mod damaged_probe {
    /// Decode a file given in PREPDECK_DAMAGED and report skipped packets. --ignored.
    #[test]
    #[ignore]
    fn reports_damaged_packets() {
        let Ok(p) = std::env::var("PREPDECK_DAMAGED") else {
            return;
        };
        let d = super::decode_file(&p).unwrap();
        println!(
            "damaged packets: {}, truncated {}, duration {:.1}s",
            d.damaged,
            d.truncated,
            d.duration()
        );
        let (l, r) = d.samples.chunks_exact(2).fold((0f32, 0f32), |a, f| {
            (a.0.max(f[0].abs()), a.1.max(f[1].abs()))
        });
        println!("peak left {l:.3}, right {r:.3}");
    }
}

#[cfg(test)]
mod interp_tests {
    #[test]
    fn cubic_is_exact_at_frames_and_better_than_linear() {
        assert_eq!(super::cubic(0.1, 0.2, 0.7, 0.4, 0.0), 0.2);
        assert!((super::cubic(0.1, 0.2, 0.7, 0.4, 1.0) - 0.7).abs() < 1e-6);
        // A 10 kHz sine sampled at 44.1 kHz, read halfway between samples.
        let f = |n: f64| (2.0 * std::f64::consts::PI * 10_000.0 * n / 44_100.0).sin() as f32;
        let (mut e_lin, mut e_cub) = (0f32, 0f32);
        for k in 1..400 {
            let n = k as f64;
            let truth = f(n + 0.5);
            e_lin += (0.5 * (f(n) + f(n + 1.0)) - truth).abs();
            e_cub += (super::cubic(f(n - 1.0), f(n), f(n + 1.0), f(n + 2.0), 0.5) - truth).abs();
        }
        assert!(e_cub < e_lin * 0.6, "cubic {e_cub} vs linear {e_lin}");
    }
}

#[cfg(test)]
#[path = "audio/resample_tests.rs"]
mod resample_tests;

#[cfg(test)]
#[path = "audio/fx_latency_bench.rs"]
mod fx_latency_bench;

#[cfg(test)]
#[path = "audio/stems_playback_soak.rs"]
mod stems_playback_soak;

#[cfg(test)]
#[path = "audio/playback_quality.rs"]
mod playback_quality;

#[cfg(test)]
#[path = "audio/playback_sound_report.rs"]
mod playback_sound_report;

#[cfg(test)]
#[path = "audio/realtime_tests.rs"]
mod realtime_tests;

#[cfg(test)]
#[path = "audio/fault_tests.rs"]
mod fault_tests;

#[cfg(test)]
mod deck_mix_tests {
    use super::*;

    #[test]
    fn callback_meter_keeps_peak_and_over_budget_count_after_a_fast_block() {
        use std::sync::atomic::Ordering::Relaxed;
        use std::time::Duration;
        let t = CallbackTiming::default();
        assert_eq!(t.latest(), None);
        assert_eq!(t.frame_bounds(), None);
        for ms in [4, 10, 12] {
            t.record(Duration::from_millis(ms), 480, 48_000, None);
        }
        assert_eq!(t.latest(), Some((480, 120.0)));
        assert_eq!(t.frame_bounds(), Some((480, 480)));
        t.record(Duration::from_micros(1_250), 240, 48_000, None);
        t.record(Duration::from_secs(2), 0, 48_000, None);
        assert_eq!(t.latest(), Some((240, 25.0)));
        assert_eq!(t.frame_bounds(), Some((240, 480)));
        assert_eq!(f32::from_bits(t.peak.load(Relaxed)), 120.0);
        assert_eq!(t.over_budget.load(Relaxed), 1);
        t.record(Duration::from_millis(1), 960, 48_000, None);
        assert_eq!(t.frame_bounds(), Some((240, 960)));
    }

    #[test]
    fn callback_meter_keeps_the_drivers_latest_latency_estimate() {
        use std::time::Duration;
        let t = CallbackTiming::default();
        assert_eq!(t.latency(), None);
        t.record(
            Duration::from_millis(1),
            480,
            48_000,
            Some(Duration::from_micros(12_500)),
        );
        assert_eq!(t.latency(), Some(Duration::from_micros(12_500)));
        // A callback without an estimate keeps the last one; a newer estimate replaces it.
        t.record(Duration::from_millis(1), 480, 48_000, None);
        assert_eq!(t.latency(), Some(Duration::from_micros(12_500)));
        t.record(
            Duration::from_millis(1),
            480,
            48_000,
            Some(Duration::from_micros(3_000)),
        );
        assert_eq!(t.latency(), Some(Duration::from_micros(3_000)));
        let ((), heap_calls) = crate::rt_guard::forbid_alloc(|| {
            t.record(
                Duration::from_millis(1),
                480,
                48_000,
                Some(Duration::from_millis(5)),
            )
        });
        assert_eq!(heap_calls, 0);
    }

    #[test]
    fn audio_lock_counts_only_timed_out_acquisitions_at_the_selected_site() {
        use std::sync::atomic::Ordering::Relaxed;
        let state = Mutex::new(());
        let first_site = AtomicU64::new(0);
        let second_site = AtomicU64::new(0);
        let mut wait = audio_wait_budget(16, 48_000);
        assert_eq!(wait.as_nanos(), 166_666);
        let held = lock_for_audio(&state, &first_site, &mut wait).unwrap();
        assert!(lock_for_audio(&state, &second_site, &mut wait).is_none());
        assert!(wait.is_zero());
        let uncontended = Mutex::new(());
        assert!(lock_for_audio(&uncontended, &first_site, &mut wait).is_some());
        drop(held);
        assert!(lock_for_audio(&state, &second_site, &mut wait).is_some());
        assert_eq!(first_site.load(Relaxed), 0);
        assert_eq!(second_site.load(Relaxed), 1);
    }

    #[test]
    fn stereo_fx_bus_routes_default_alternate_and_headphone_pairs_and_mono() {
        let mut pair = [0.0; 10];
        let mut cue = [0.0; 10];
        for (channels, first, phones, frame) in [
            (2, 0, None, vec![0.25, 0.75]),
            (4, 0, None, vec![0.25, 0.75, 0.0, 0.0]),
            (4, 2, None, vec![0.0, 0.0, 0.25, 0.75]),
            (6, 2, Some(0), vec![-0.25, 1.5, 0.25, 0.75, 0.0, 0.0]),
            (1, 0, None, vec![0.5]),
        ] {
            let mut output = vec![9.0; channels * 5];
            route_stereo_output(
                &mut output,
                channels,
                first,
                phones,
                &mut pair,
                &mut cue,
                |master, hp| {
                    assert_eq!(
                        master.len(),
                        10,
                        "the mix, sampler and FX must always render stereo"
                    );
                    for frame in master.chunks_exact_mut(2) {
                        frame.copy_from_slice(&[0.25, 0.75]);
                    }
                    assert_eq!(hp.len(), if phones.is_some() { 10 } else { 0 });
                    for frame in hp.chunks_exact_mut(2) {
                        frame.copy_from_slice(&[-0.25, 1.5]);
                    }
                },
            );
            for actual in output.chunks_exact(channels) {
                assert_eq!(actual, frame);
            }
        }
    }

    #[test]
    fn multichannel_route_does_not_allocate_or_render_past_its_buffers() {
        let mut pair = [0.0; 16];
        let mut cue = [0.0; 16];
        let mut valid = [9.0; 32];
        let mut too_long = [9.0; 36];
        let ((ready, refused), heap) = crate::rt_guard::forbid_alloc(|| {
            let ready = route_stereo_output(
                &mut valid,
                4,
                2,
                Some(0),
                &mut pair,
                &mut cue,
                |master, hp| {
                    master.fill(0.5);
                    hp.fill(0.25);
                },
            );
            let refused =
                !route_stereo_output(&mut too_long, 4, 2, Some(0), &mut pair, &mut cue, |_, _| {
                    panic!("the mixer must not advance for an undeliverable callback");
                });
            (ready, refused)
        });
        assert_eq!((ready, refused, heap), (true, true, 0));
        assert!(valid
            .chunks_exact(4)
            .all(|frame| frame == [0.25, 0.25, 0.5, 0.5]));
        assert_eq!(too_long, [0.0; 36]);
        valid.fill(9.0);
        assert!(!route_stereo_output(
            &mut valid,
            4,
            3,
            None,
            &mut pair,
            &mut [],
            |_, _| {
                panic!("an invalid channel must not render");
            }
        ));
        assert_eq!(valid, [0.0; 32]);
    }

    #[test]
    fn two_deck_output_never_folds_down_or_reuses_an_invalid_stereo_pair() {
        for (channels, a, b) in [(1, 0, 2), (2, 0, 2), (4, 0, 0), (4, 0, 1), (4, 2, 4)] {
            let mut output = [1.0; 8];
            assert!(!route_stereo_output(
                &mut output,
                channels,
                a,
                Some(b),
                &mut [0.0; 16],
                &mut [0.0; 16],
                |_, _| panic!("invalid routing must not advance the decks")
            ));
            assert_eq!(output, [0.0; 8]);
        }
    }

    #[test]
    fn nonfinite_headphones_are_silent_before_their_existing_clip_stage() {
        let mut out = [0.0_f32; 4];
        route_stereo_output(
            &mut out,
            4,
            0,
            Some(2),
            &mut [0.0; 2],
            &mut [0.0; 2],
            |master, hp| {
                master.copy_from_slice(&[0.5, 0.25]);
                hp.copy_from_slice(&[f32::INFINITY, f32::NAN]);
            },
        );
        assert_eq!(out, [0.5, 0.25, 0.0, 0.0]);
    }

    #[test]
    fn native_device_conversion_bounds_float_and_integer_output_and_mutes_nonfinite() {
        // (Below the soft knee samples pass unchanged; far overs reach full scale.)
        let input = [
            -4.0,
            -2.0,
            0.0,
            0.5,
            2.0,
            4.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut signed = [0i16; 9];
        let mut unsigned = [0u16; 9];
        let mut float = [0f64; 9];
        convert_output(&mut signed, &input);
        convert_output(&mut unsigned, &input);
        convert_output(&mut float, &input);
        assert_eq!(
            signed,
            [i16::MIN, i16::MIN, 0, 16_384, i16::MAX, i16::MAX, 0, 0, 0]
        );
        assert_eq!(
            unsigned,
            [
                0,
                0,
                32_768,
                49_152,
                u16::MAX,
                u16::MAX,
                32_768,
                32_768,
                32_768
            ]
        );
        assert_eq!(float, [-1.0, -1.0, 0.0, 0.5, 1.0, 1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn native_float_streams_get_the_same_device_stage_as_converted_ones() {
        let input = [
            -4.0f32,
            -2.0,
            0.0,
            0.5,
            0.9,
            1.2,
            2.0,
            4.0,
            f32::NAN,
            f32::INFINITY,
        ];
        let mut float = input;
        finish_float_output(&mut float);
        let mut converted = [0f32; 10];
        convert_output(&mut converted, &input);
        assert_eq!(
            float, converted,
            "native f32 and converted formats share one bound"
        );
        assert!(float.iter().all(|v| v.abs() <= 1.0));
        assert_eq!(&float[2..5], &[0.0, 0.5, 0.9], "unchanged below the knee");
        assert_eq!(&float[8..], &[0.0, 0.0]);
    }

    #[test]
    fn the_output_knee_rounds_overs_without_touching_the_signal_below_it() {
        // Unchanged up to -0.45 dBFS.
        for x in [0.0f32, 0.1, -0.5, 0.9, -0.95, SOFT_KNEE] {
            assert_eq!(soft_limit(x), x);
        }
        // Continuous, monotonic, odd and never beyond full scale.
        let mut last = soft_limit(-8.0);
        for i in -8000..=8000 {
            let x = i as f32 / 1000.0;
            let y = soft_limit(x);
            assert!(
                y.abs() <= 1.0 && y >= last && (y + soft_limit(-x)).abs() < 1e-6,
                "{x} {y}"
            );
            assert!((y - last).abs() <= 0.0011, "no step at {x}");
            last = y;
        }
        // Slope 1 at the knee: just above it the curve still follows the input.
        let just = SOFT_KNEE + 0.001;
        assert!((soft_limit(just) - just).abs() < 1e-4);
        // A 0 dBFS sample is rounded slightly, a +6 dB over lands at full scale.
        assert!(soft_limit(1.0) > 0.985 && soft_limit(1.0) < 1.0);
        assert_eq!(soft_limit(2.0), 1.0);
    }

    #[test]
    fn nonfinite_source_frame_does_not_poison_the_live_deck() {
        let mut s = playing(0.25);
        s.strip = 1;
        s.cfx_color = 0.3;
        let mut audio = vec![0.25; 512];
        audio[12] = f32::NAN;
        audio[13] = f32::INFINITY;
        s.audio = Some(Arc::new(Decoded {
            sr: 44100,
            samples: audio,
            raw_frames: 256,
            damaged: 0,
            truncated: false,
        }));
        let mut out = [0.0; 256];
        render_deck(&mut s, &mut out, 2, 44100);
        assert!(out.iter().all(|sample| sample.is_finite()));
        assert!(
            out[128..].iter().any(|sample| sample.abs() > 0.01),
            "the deck must still sound after the bad frame"
        );
    }

    fn dc(level: f32, frames: usize) -> Arc<Decoded> {
        Arc::new(Decoded {
            sr: 44100,
            samples: vec![level; frames * 2],
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        })
    }
    fn playing(level: f32) -> PlayState {
        PlayState {
            audio: Some(dc(level, 44100)),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn external_mixer_isolates_deck_pairs_without_software_mixing_or_allocations() {
        let decks = std::array::from_fn(|i| {
            let frame = [[0.125, -0.25], [-0.375, 0.5], [0.75, 0.75], [0.875, 0.875]][i];
            let mut s = PlayState {
                audio: Some(Arc::new(Decoded {
                    sr: 44100,
                    samples: frame.repeat(4096),
                    raw_frames: 4096,
                    damaged: 0,
                    truncated: false,
                })),
                playing: true,
                volume: 0.0,
                gain: 0.0,
                strip: 2,
                eq_on: true,
                eq_gain: [0.0; 3],
                trim: 0.0,
                fader: 0.0,
                ch_fader: 0.0,
                cue_gain: 1.0,
                cfx_color: 1.0,
                ..Default::default()
            };
            s.dk.route = 1;
            s.dk.xf = [0.0; 2];
            Arc::new(Mutex::new(s))
        });
        let mut recovery = StreamDecks::new();
        let activity = DeckActivity::default();
        let (mut a, mut b) = ([0.0; 512], [0.0; 512]);
        render_external(&decks, &mut a, &mut b, 44100, &mut recovery, &activity);
        let mut output = [9.0; 256 * 6];
        let (sent, heap) = crate::rt_guard::forbid_alloc(|| {
            route_stereo_output(
                &mut output,
                6,
                4,
                Some(0),
                &mut a,
                &mut b,
                |first, second| {
                    render_external(&decks, first, second, 44100, &mut recovery, &activity);
                },
            )
        });
        assert!(sent);
        assert_eq!(heap, 0);
        assert!(output
            .chunks_exact(6)
            .all(|f| f == [-0.375, 0.5, 0.0, 0.0, 0.125, -0.25]));
        assert_eq!(
            decks.each_ref().map(|d| d.lock().pos),
            [512.0, 512.0, 0.0, 0.0]
        );
        decks[0].lock().muted = true;
        render_external(&decks, &mut a, &mut b, 44100, &mut recovery, &activity);
        assert_eq!(a, [0.0; 512]);
        assert!(b.chunks_exact(2).all(|f| f == [-0.375, 0.5]));
        let _busy = decks[1].lock();
        render_external(&decks, &mut a, &mut b, 44100, &mut recovery, &activity);
        assert_eq!(b, [0.0; 512]);
    }

    #[test]
    fn playback_disabled_never_opens_an_output() {
        let mut player = super::Player::with_device(None, false);
        assert!(player.buffer_load_percent().is_none());
        player.switch_device(None).unwrap();
        #[cfg(target_os = "linux")]
        assert!(player.service_output(true, true).is_none());
        assert!(player.stream.is_none());
        assert!(player.buffer_load_percent().is_none());
        assert!(player.output_timing().is_none());
    }

    #[test]
    fn two_decks_are_summed_and_a_paused_deck_is_silent() {
        let (mut a, mut b) = (playing(0.25), playing(0.5));
        let mut out = vec![0.0f32; 512];
        render_deck(&mut a, &mut out, 2, 44100);
        render_deck(&mut b, &mut out, 2, 44100);
        assert!(
            out.iter().all(|v| (*v - 0.75).abs() < 1e-5),
            "{:?}",
            &out[..4]
        );
        assert_eq!(a.pos, 256.0);
        assert_eq!(b.pos, 256.0);
        // Deck B paused: only deck A sounds, and B's position stays.
        b.playing = false;
        let mut out = vec![0.0f32; 512];
        render_deck(&mut a, &mut out, 2, 44100);
        render_deck(&mut b, &mut out, 2, 44100);
        assert!(out.iter().all(|v| (*v - 0.25).abs() < 1e-5));
        assert_eq!(b.pos, 256.0);
        // Mute silences a deck but it keeps moving.
        a.muted = true;
        let mut out = vec![0.0f32; 512];
        render_deck(&mut a, &mut out, 2, 44100);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(a.pos, 768.0);
    }

    #[test]
    fn missed_deck_lock_fades_only_that_deck_across_short_blocks() {
        use crate::deck::{fade_curve, FADE_N};

        const FRAMES: usize = 16;
        let first = Mutex::new(playing(0.25));
        let second = Mutex::new(playing(0.5));
        let mut recovery = [DeckRecovery::default(); 2];
        let mut wait = std::time::Duration::ZERO;

        let held = second.lock();
        let mut out = [0.0; FRAMES * 2];
        let mut deck = recovery[0].lock(&first, &mut wait, true, 44_100).unwrap();
        recovery[0].render(
            &mut deck,
            &mut out,
            &mut [],
            2,
            44100,
            &mut DeckRoute {
                dry: None,
                silent: false,
                index: 0,
                wait: &mut Default::default(),
            },
        );
        assert!(recovery[1].lock(&second, &mut wait, true, 44_100).is_none());
        assert_eq!(out, [0.25; FRAMES * 2]);
        assert_eq!(held.pos, 0.0);
        assert_eq!(recovery[0].remaining, 0);
        assert_eq!(recovery[1].remaining, FADE_N);
        drop(held);

        const RECOVERY_BLOCKS: usize = FADE_N.div_ceil(FRAMES);
        for block in 0..=RECOVERY_BLOCKS {
            out.fill(0.0);
            recovery[0].render(
                &mut deck,
                &mut out,
                &mut [],
                2,
                44100,
                &mut DeckRoute {
                    dry: None,
                    silent: false,
                    index: 0,
                    wait: &mut Default::default(),
                },
            );
            let mut recovered = recovery[1].lock(&second, &mut wait, true, 44_100).unwrap();
            recovery[1].render(
                &mut recovered,
                &mut out,
                &mut [],
                2,
                44100,
                &mut DeckRoute {
                    dry: None,
                    silent: false,
                    index: 1,
                    wait: &mut Default::default(),
                },
            );
            for (frame, pair) in out.chunks_exact(2).enumerate() {
                let gain = fade_curve(block * FRAMES + frame);
                let expected = 0.25 + 0.5 * gain;
                assert_eq!(pair, [expected; 2]);
            }
            assert_eq!(
                recovery[1].remaining,
                FADE_N.saturating_sub((block + 1) * FRAMES)
            );
        }
        assert_eq!(deck.pos, ((RECOVERY_BLOCKS + 2) * FRAMES) as f64);
        assert_eq!(second.lock().pos, ((RECOVERY_BLOCKS + 1) * FRAMES) as f64);
    }

    #[test]
    fn recovering_deck_fades_its_own_headphone_signal_and_clears_at_rest() {
        use crate::deck::{fade_curve, FADE_N};

        const SAMPLES: usize = (FADE_N + 4) * 2;
        let cued = || PlayState {
            strip: 1,
            cue_gain: 0.5,
            ..playing(0.5)
        };
        let mut deck = cued();
        let mut plain = [0.25; SAMPLES];
        let mut plain_cue = [0.125; SAMPLES];
        render_deck_cue(&mut cued(), &mut plain, &mut plain_cue, 2, 44100);
        assert!(plain_cue[0] > 0.125);

        let mut recovery = DeckRecovery::default();
        let mut out = [0.25; SAMPLES];
        let mut cue = [0.125; SAMPLES];
        recovery.miss(44_100);
        recovery.render(
            &mut deck,
            &mut out,
            &mut cue,
            2,
            44100,
            &mut DeckRoute {
                dry: None,
                silent: false,
                index: 0,
                wait: &mut Default::default(),
            },
        );
        for i in 0..SAMPLES {
            let gain = fade_curve(i / 2);
            assert_eq!(out[i], 0.25 + (plain[i] - 0.25) * gain);
            assert_eq!(cue[i], 0.125 + (plain_cue[i] - 0.125) * gain);
        }
        assert_eq!(deck.pos, (FADE_N + 4) as f64);
        assert_eq!(recovery.remaining, 0);

        recovery.miss(44_100);
        deck.playing = false;
        recovery.render(
            &mut deck,
            &mut out,
            &mut cue,
            2,
            44100,
            &mut DeckRoute {
                dry: None,
                silent: false,
                index: 0,
                wait: &mut Default::default(),
            },
        );
        assert_eq!(recovery.remaining, 0);
    }

    #[test]
    fn deck_lock_recovery_fade_duration_tracks_device_rate_without_heap_traffic() {
        use crate::rt_guard::forbid_alloc;

        const BLOCK: usize = 64;
        for (rate, expected_frames) in [(44_100, 44), (48_000, 48), (96_000, 96), (192_000, 192)] {
            let lock = Mutex::new(playing(0.5));
            let held = lock.lock();
            let mut recovery = DeckRecovery::default();
            let mut wait = std::time::Duration::ZERO;
            assert!(recovery.lock(&lock, &mut wait, true, rate).is_none());
            drop(held);
            let mut deck = lock.lock();
            let mut first_unity = None;
            let mut last = 0.25;
            for block in 0..(expected_frames / BLOCK + 1) {
                // Pre-filled mix represents another deck that must not be faded.
                let mut out = [0.25; BLOCK * 2];
                let (_, allocations) = forbid_alloc(|| {
                    recovery.render(
                        &mut deck,
                        &mut out,
                        &mut [],
                        2,
                        rate,
                        &mut DeckRoute {
                            dry: None,
                            silent: false,
                            index: 0,
                            wait: &mut wait,
                        },
                    );
                });
                assert_eq!(allocations, 0, "{rate} Hz");
                if block == 0 {
                    assert_eq!(&out[..2], &[0.25; 2], "{rate} Hz");
                }
                for (frame, pair) in out.chunks_exact(2).enumerate() {
                    assert_eq!(pair[0], pair[1], "{rate} Hz");
                    assert!(pair[0] >= last - 1e-6, "{rate} Hz: {pair:?} < {last}");
                    last = pair[0];
                    if (pair[0] - 0.75).abs() < 1e-6 {
                        first_unity.get_or_insert(block * BLOCK + frame);
                    }
                }
            }
            assert_eq!(first_unity, Some(expected_frames - 1), "{rate} Hz");
            assert_eq!(recovery.remaining, 0, "{rate} Hz");
        }
    }

    #[test]
    fn search_moves_at_its_speed_in_both_directions_even_when_paused() {
        let mut s = PlayState {
            audio: Some(dc(0.5, 44100 * 60)),
            volume: 1.0,
            ..Default::default()
        };
        s.pos = 44100.0 * 30.0;
        s.search = 8.0;
        let mut out = vec![0.0f32; 44100 * 2];
        render_deck(&mut s, &mut out, 2, 44100);
        // One second of output: about eight seconds of track, and it is audible.
        let moved = (s.pos - 44100.0 * 30.0) / 44100.0;
        assert!((moved - 8.0).abs() < 0.5, "{moved}");
        assert!(out.iter().any(|v| *v > 0.1));
        s.search = -8.0;
        let from = s.pos;
        let mut out = vec![0.0f32; 44100 * 2];
        render_deck(&mut s, &mut out, 2, 44100);
        let moved = (s.pos - from) / 44100.0;
        assert!((moved + 8.0).abs() < 0.5, "{moved}");
        // Search off and not playing: silent, position kept.
        s.search = 0.0;
        let from = s.pos;
        let mut out = vec![0.0f32; 512];
        render_deck(&mut s, &mut out, 2, 44100);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(s.pos, from);
    }

    #[test]
    fn metronome_has_three_rising_levels() {
        assert!(metronome_level(1) < metronome_level(2) && metronome_level(2) < metronome_level(3));
        let mut s = playing(0.0);
        s.metronome = Some(Arc::new(vec![0.0]));
        let peak = |s: &mut PlayState, step: u8| {
            s.pos = 0.0;
            s.next_click = 0;
            s.click_phase = usize::MAX;
            s.metronome_vol = metronome_level(step);
            let mut out = vec![0.0f32; 2048];
            render_deck(s, &mut out, 2, 44100);
            out.iter().fold(0f32, |m, v| m.max(v.abs()))
        };
        let (p1, p2, p3) = (peak(&mut s, 1), peak(&mut s, 2), peak(&mut s, 3));
        assert!(
            p1 > 0.05 && p2 > p1 * 1.5 && p3 > p2 * 1.5,
            "{p1} {p2} {p3}"
        );
    }
}

#[cfg(test)]
mod dsp_tests {
    use super::*;

    fn tone(freq: f64, secs: f64, amp: impl Fn(f64) -> f32) -> Arc<Decoded> {
        let sr = 44100u32;
        let n = (secs * sr as f64) as usize;
        let mut samples = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f64 / sr as f64;
            let v = (2.0 * std::f64::consts::PI * freq * t).sin() as f32 * amp(t);
            samples.push(v);
            samples.push(v);
        }
        Arc::new(Decoded {
            sr,
            samples,
            raw_frames: n,
            damaged: 0,
            truncated: false,
        })
    }

    fn deck(a: Arc<Decoded>) -> PlayState {
        PlayState {
            audio: Some(a),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            ..Default::default()
        }
    }

    /// Render `secs` of output in device-sized buffers; left channel.
    fn run(s: &mut PlayState, secs: f64) -> Vec<f32> {
        let mut all = vec![];
        let mut buf = vec![0.0f32; 1024];
        let total = (secs * 44100.0) as usize;
        while all.len() < total {
            let n = (total - all.len()).min(512);
            buf[..n * 2].iter_mut().for_each(|v| *v = 0.0);
            render_deck(s, &mut buf[..n * 2], 2, 44100);
            all.extend(buf[..n * 2].chunks(2).map(|f| f[0]));
        }
        all
    }

    /// Frequency of a steady tone from its upward zero crossings (first to last).
    fn freq_of(x: &[f32]) -> f64 {
        let mut first = None;
        let mut last = 0.0f64;
        let mut count = 0usize;
        for i in 1..x.len() {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let t = (i - 1) as f64 + (-x[i - 1] / (x[i] - x[i - 1])) as f64;
                if first.is_none() {
                    first = Some(t);
                } else {
                    count += 1;
                }
                last = t;
            }
        }
        count as f64 / ((last - first.unwrap_or(0.0)) / 44100.0)
    }

    fn cents(f: f64, reference: f64) -> f64 {
        1200.0 * (f / reference).log2()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn tempo_without_master_tempo_changes_speed_and_pitch_together() {
        let mut s = deck(tone(440.0, 12.0, |_| 0.5));
        s.tempo = 1.1;
        let out = run(&mut s, 4.0);
        assert!((s.pos - 4.0 * 44100.0 * 1.1).abs() < 1.0, "{}", s.pos);
        assert!(
            cents(freq_of(&out[4410..]), 484.0).abs() < 2.0,
            "{}",
            freq_of(&out[4410..])
        );
    }

    #[test]
    fn master_tempo_keeps_the_pitch_within_a_few_cents_and_the_tempo_exact() {
        for (tempo, f) in [
            (1.16, 440.0),
            (0.84, 440.0),
            (1.06, 110.0),
            (0.92, 2000.0),
            (1.03, 55.0),
        ] {
            let mut s = deck(tone(f, 14.0, |_| 0.5));
            s.tempo = tempo;
            s.master_tempo = true;
            let out = run(&mut s, 5.0);
            // The position moved at exactly the tempo…
            assert!(
                (s.pos - 5.0 * 44100.0 * tempo).abs() < 1.0,
                "tempo {tempo}: {}",
                s.pos
            );
            // …the pitch stayed…
            let c = cents(freq_of(&out[8820..]), f);
            assert!(c.abs() < 3.0, "tempo {tempo}, {f} Hz: {c} cents");
            // …and the level did too (no holes or doubling at the joins).
            let lv = rms(&out[8820..]) / (0.5 * std::f32::consts::FRAC_1_SQRT_2);
            assert!((lv - 1.0).abs() < 0.03, "tempo {tempo}, {f} Hz: level {lv}");
        }
    }

    #[test]
    fn master_tempo_output_follows_the_source_position() {
        // The tone gets louder at 4.0 s of the track; at 125 % that is heard after 3.2 s.
        let mut s = deck(tone(330.0, 12.0, |t| if t < 4.0 { 0.2 } else { 0.8 }));
        s.tempo = 1.25;
        s.master_tempo = true;
        let out = run(&mut s, 5.0);
        let at = |t: f64| rms(&out[(t * 44100.0) as usize..((t + 0.02) * 44100.0) as usize]);
        assert!(at(3.15) < 0.2, "{}", at(3.15));
        assert!(at(3.25) > 0.5, "{}", at(3.25));
    }

    #[test]
    fn key_shift_moves_the_pitch_by_semitones_at_the_same_speed() {
        for semis in [3.0f32, -2.0, 12.0, -5.0] {
            let mut s = deck(tone(440.0, 10.0, |_| 0.5));
            s.key_shift = semis;
            let out = run(&mut s, 4.0);
            assert!((s.pos - 4.0 * 44100.0).abs() < 1.0);
            let want = 440.0 * 2f64.powf(semis as f64 / 12.0);
            let c = cents(freq_of(&out[8820..]), want);
            assert!(c.abs() < 3.0, "{semis} semitones: {c} cents");
        }
        // With a tempo change and Master Tempo off the shift is on top of the tempo's pitch.
        let mut s = deck(tone(440.0, 10.0, |_| 0.5));
        s.key_shift = 2.0;
        s.tempo = 1.05;
        let out = run(&mut s, 4.0);
        let want = 440.0 * 1.05 * 2f64.powf(2.0 / 12.0);
        assert!(cents(freq_of(&out[8820..]), want).abs() < 3.0);
        assert!((s.pos - 4.0 * 44100.0 * 1.05).abs() < 1.0);
    }

    #[test]
    fn a_seek_while_stretching_lands_on_the_new_position() {
        let mut s = deck(tone(440.0, 20.0, |t| if t < 10.0 { 0.2 } else { 0.8 }));
        s.tempo = 0.9;
        s.master_tempo = true;
        run(&mut s, 1.0);
        s.pos = 12.0 * 44100.0;
        let out = run(&mut s, 0.5);
        assert!(rms(&out[4410..]) > 0.5);
        assert!((s.pos - (12.0 + 0.45) * 44100.0).abs() < 2.0);
    }

    #[test]
    fn pitch_bend_adds_to_the_tempo_while_it_is_held() {
        let mut s = deck(tone(440.0, 10.0, |_| 0.5));
        s.tempo = 1.02;
        s.bend = 0.04;
        run(&mut s, 1.0);
        assert!((s.pos - 44100.0 * 1.06).abs() < 1.0);
        s.bend = 0.0;
        let from = s.pos;
        run(&mut s, 1.0);
        assert!((s.pos - from - 44100.0 * 1.02).abs() < 1.0);
    }

    #[test]
    fn crossfader_law() {
        // Middle: both decks at full level. Ends: one deck only.
        assert_eq!(crossfader_gains(0.5), (1.0, 1.0));
        let (a, b) = crossfader_gains(0.0);
        assert!(a == 1.0 && b == 0.0);
        let (a, b) = crossfader_gains(1.0);
        assert!(a.abs() < 1e-6 && b == 1.0);
        // Deck B fades in over the first half and deck A out over the second, without steps.
        let mut prev = crossfader_gains(0.0);
        for i in 1..=100 {
            let g = crossfader_gains(i as f32 / 100.0);
            assert!(g.0 <= prev.0 + 1e-6 && g.1 >= prev.1 - 1e-6);
            assert!((g.0 - prev.0).abs() < 0.04 && (g.1 - prev.1).abs() < 0.04);
            prev = g;
        }
        assert!((crossfader_gains(0.75).0 - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
        // Symmetric.
        assert!((crossfader_gains(0.3).1 - crossfader_gains(0.7).0).abs() < 1e-6);
    }

    #[test]
    fn crossfader_gain_reaches_the_output_smoothly() {
        let dc = Arc::new(Decoded {
            sr: 44100,
            samples: vec![0.5; 44100 * 2],
            raw_frames: 44100,
            damaged: 0,
            truncated: false,
        });
        let mut s = deck(dc);
        s.fader = 0.0;
        let out = run(&mut s, 0.2);
        // No step at the start, silent once the fade is through.
        assert!(out.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
        assert!(out[4410..].iter().all(|v| v.abs() < 1e-4));
    }

    #[test]
    fn isolator_band_gains() {
        let sine = |f: f64| -> Vec<f32> {
            (0..44100)
                .map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / 44100.0).sin() as f32)
                .collect()
        };
        let level = |g: [f32; 3], f: f64| -> f32 {
            rms(&Iso3::process(44100, g, &sine(f))[22050..]) / std::f32::consts::FRAC_1_SQRT_2
        };
        let db = |x: f32| 20.0 * x.max(1e-9).log10();
        // All bands on: the level is unchanged everywhere, the crossovers included.
        for f in [30.0, 60.0, 284.0, 700.0, 1000.0, 4649.0, 8000.0, 15000.0] {
            assert!(
                db(level([1.0; 3], f)).abs() < 0.1,
                "{f} Hz: {} dB",
                db(level([1.0; 3], f))
            );
        }
        // LOW off: bass gone, mids and highs untouched; -6 dB at the crossover.
        assert!(db(level([0.0, 1.0, 1.0], 60.0)) < -45.0);
        assert!(db(level([0.0, 1.0, 1.0], 1000.0)).abs() < 0.2);
        assert!(db(level([0.0, 1.0, 1.0], 8000.0)).abs() < 0.1);
        assert!((db(level([0.0, 1.0, 1.0], ISO_LOW_HZ as f64)) + 6.0).abs() < 0.3);
        // MID off: only the band between the crossovers goes.
        assert!(db(level([1.0, 0.0, 1.0], 800.0)) < -18.0);
        assert!(db(level([1.0, 0.0, 1.0], 40.0)).abs() < 0.2);
        assert!(db(level([1.0, 0.0, 1.0], 12000.0)).abs() < 0.2);
        // HIGH off.
        assert!(db(level([1.0, 1.0, 0.0], 18000.0)) < -40.0);
        assert!(db(level([1.0, 1.0, 0.0], 100.0)).abs() < 0.1);
        // Everything off is silence.
        assert!(db(level([0.0; 3], 1000.0)) < -100.0);
    }

    #[test]
    fn isolator_in_the_deck_follows_the_kill_switches() {
        let mut s = deck(tone(60.0, 10.0, |_| 0.5));
        s.eq_on = true;
        let on = rms(&run(&mut s, 1.0)[22050..]);
        s.eq_gain = [0.0, 1.0, 1.0];
        let off = rms(&run(&mut s, 1.0)[22050..]);
        assert!(
            (on - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01,
            "{on}"
        );
        assert!(off < 0.002, "{off}");
    }

    #[test]
    fn sync_phase_maths() {
        let grid = |first: f64, bpm: f64, n: usize| -> Vec<f64> {
            (0..n).map(|i| first + i as f64 * 60.0 / bpm).collect()
        };
        let a = grid(0.5, 120.0, 400);
        assert!((beat_phase(&a, 0.5).unwrap()).abs() < 1e-9);
        assert!((beat_phase(&a, 0.75).unwrap() - 0.5).abs() < 1e-9);
        // Before the first and after the last beat the grid is continued.
        assert!((beat_phase(&a, 0.125).unwrap() - 0.25).abs() < 1e-9);
        assert!((beat_phase(&a, 0.5 + 400.0 * 0.5 + 0.1).unwrap() - 0.2).abs() < 1e-6);
        assert_eq!(beat_phase(&[1.0], 1.0), None);
        // A 128 BPM track against it: on its beat while the master is a quarter beat in.
        let b = grid(0.2, 128.0, 400);
        let e = phase_error(&b, b[10], &a, a[7] + 0.125).unwrap();
        assert!((e + 0.25).abs() < 1e-9, "{e}");
        // Errors wrap to the nearest beat.
        let e = phase_error(&b, b[10] + 0.9 * 60.0 / 128.0, &a, a[7]).unwrap();
        assert!((e + 0.1).abs() < 1e-9, "{e}");
        // Ahead: slow down; behind: speed up; tiny errors are left alone; bounded.
        assert!(sync_correction(0.1) < 0.0 && sync_correction(-0.1) > 0.0);
        assert_eq!(sync_correction(0.001), 0.0);
        assert_eq!(sync_correction(0.5), -0.08);
        // Tempo match, with the octave rule.
        assert!((sync_rate(128.0, 120.0) - 128.0 / 120.0).abs() < 1e-12);
        assert!((sync_rate(140.0, 70.0) - 1.0).abs() < 1e-12);
        assert!((sync_rate(87.0, 174.0) - 1.0).abs() < 1e-12);
        assert_eq!(sync_rate(0.0, 120.0), 1.0);
    }

    #[test]
    fn beat_sync_pulls_the_follower_onto_the_masters_beats() {
        // Master at 120 BPM, follower a 126 BPM track played at 120/126 and started 80 ms late.
        let grid = |first: f64, bpm: f64| -> Arc<Vec<f64>> {
            Arc::new((0..600).map(|i| first + i as f64 * 60.0 / bpm).collect())
        };
        let silence = || {
            Arc::new(Decoded {
                sr: 44100,
                samples: vec![0.0; 44100 * 2 * 60],
                raw_frames: 44100 * 60,
                damaged: 0,
                truncated: false,
            })
        };
        let m = Arc::new(Mutex::new(PlayState {
            grid: Some(grid(0.0, 120.0)),
            ..deck(silence())
        }));
        let f = Arc::new(Mutex::new(PlayState {
            grid: Some(grid(0.3, 126.0)),
            tempo: 120.0 / 126.0,
            sync_follow: true,
            master_tempo: true,
            ..deck(silence())
        }));
        f.lock().pos = (0.3 + 0.08) * 44100.0;
        let states = [m.clone(), f.clone()];
        let mut buf = vec![0.0f32; 1024];
        for _ in 0..(10 * 44100 / 512) {
            render(&states, &mut buf, 2, 44100);
        }
        let (pm, pf) = (m.lock().pos / 44100.0, f.lock().pos / 44100.0);
        let e = phase_error(
            f.lock().grid.as_ref().unwrap(),
            pf,
            m.lock().grid.as_ref().unwrap(),
            pm,
        )
        .unwrap();
        assert!(e.abs() < 0.01, "phase error after 10 s: {e} beats");
        // Without BEAT SYNC the offset stays.
        f.lock().sync_follow = false;
        f.lock().pos += 0.1 * 44100.0;
        for _ in 0..(2 * 44100 / 512) {
            render(&states, &mut buf, 2, 44100);
        }
        let (pm, pf) = (m.lock().pos / 44100.0, f.lock().pos / 44100.0);
        let e = phase_error(
            f.lock().grid.as_ref().unwrap(),
            pf,
            m.lock().grid.as_ref().unwrap(),
            pm,
        )
        .unwrap();
        assert!(e.abs() > 0.15, "{e}");
    }

    #[test]
    fn beat_sync_jumps_when_more_than_a_hundredth_of_a_beat_off() {
        // Both at 120 BPM (22050 frames a beat). `off`: how far the follower starts ahead.
        let grid = || -> Arc<Vec<f64>> { Arc::new((0..600).map(|i| i as f64 * 0.5).collect()) };
        let silence = || {
            Arc::new(Decoded {
                sr: 44100,
                samples: vec![0.0; 44100 * 2 * 30],
                raw_frames: 44100 * 30,
                damaged: 0,
                truncated: false,
            })
        };
        let error_after = |off_beats: f64, rate: f64, smooth: bool| -> f64 {
            let m = Arc::new(Mutex::new(PlayState {
                grid: Some(grid()),
                smooth,
                ..deck(silence())
            }));
            let f = Arc::new(Mutex::new(PlayState {
                grid: Some(grid()),
                sync_follow: true,
                smooth,
                tempo: rate,
                ..deck(silence())
            }));
            f.lock().dk.sync_rate = rate;
            let states = [m.clone(), f.clone()];
            let mut buf = vec![0.0f32; 512];
            // Both start together, the follower off the beat.
            m.lock().pos = 22050.0;
            f.lock().pos = 22050.0 * rate + off_beats * 22050.0;
            for _ in 0..40 {
                render(&states, &mut buf, 2, 44100);
            }
            let (pm, pf) = (m.lock().pos / 22050.0, f.lock().pos / 22050.0);
            crate::deck::sync_phase_error(pf, pm, rate)
        };
        for smooth in [false, true] {
            // Under the threshold the deck is left where it is.
            assert!(
                (error_after(0.009, 1.0, smooth) - 0.009).abs() < 1e-3,
                "{}",
                error_after(0.009, 1.0, smooth)
            );
            assert!((error_after(-0.008, 1.0, smooth) + 0.008).abs() < 1e-3);
            // Over it, it jumps onto the beat (the shortest way, either direction).
            assert!(
                error_after(0.02, 1.0, smooth).abs() < 2e-3,
                "{}",
                error_after(0.02, 1.0, smooth)
            );
            assert!(error_after(-0.3, 1.0, smooth).abs() < 2e-3);
            assert!(error_after(0.45, 1.0, smooth).abs() < 2e-3);
        }
        // At double rate every second beat of the follower falls on a master beat.
        assert!(error_after(0.2, 2.0, false).abs() < 2e-3);
    }
}

#[cfg(test)]
mod stem_mix_tests {
    use super::*;

    #[test]
    fn external_mixer_keeps_selected_stems_on_their_own_deck() {
        let (mut s, _, parts) = deck();
        s.stem_on = [true, false, false, false];
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        *decks[1].lock() = s;
        let (mut a, mut b) = ([9.0; 2048], [9.0; 2048]);
        render_external(
            &decks,
            &mut a,
            &mut b,
            44100,
            &mut StreamDecks::new(),
            &DeckActivity::default(),
        );
        assert_eq!(a, [0.0; 2048]);
        for i in 256..1024 {
            assert_eq!(&b[2 * i..2 * i + 2], &[parts[0][i]; 2]);
        }
    }

    #[test]
    fn progressive_stems_play_only_the_published_prefix() {
        let (mut player, original, parts) = deck();
        let completed = player.stems.take().unwrap();
        let preview = crate::stems::Live::test_prefix(completed.len, &completed.data, 16384);
        player.stem_preview = Some(preview.clone());
        assert!(player.has_playable_stems());
        let src = Src {
            audio: player.audio.as_ref().unwrap(),
            frames: original.len(),
            stems: None,
            preview: Some((&preview, preview.ready_frames())),
            g: std::cell::Cell::new([0.0, 1.0, 0.0, 0.0, 0.0]),
            stem_ratio: 1.0,
            out_rate: 44_100,
        };
        for frame in [1000, 8191, 8192, 12000] {
            assert_eq!(
                src.at(frame as f64, 1.0),
                (parts[0][frame], parts[0][frame])
            );
        }
        // Forward seek past the completed prefix and a read whose kernel reaches its end.
        for frame in [16383, 20000] {
            assert_eq!(
                src.at(frame as f64, 1.0),
                (original[frame], original[frame])
            );
        }
        player.stem_preview = None;
        assert!(!player.has_playable_stems());
    }

    /// A track whose parts are known: original = drums + bass + other + vocals, where the
    /// stored "other" is deliberately wrong (the instruments are taken as the residual).
    pub(super) fn deck() -> (PlayState, Vec<f32>, [Vec<f32>; 4]) {
        let n = 44100;
        let tone = |f: f32, a: f32| -> Vec<f32> {
            (0..n)
                .map(|i| (i as f32 * f * std::f32::consts::TAU / 44100.0).sin() * a)
                .collect()
        };
        let parts = [
            tone(60.0, 0.2),
            tone(110.0, 0.15),
            tone(440.0, 0.1),
            tone(880.0, 0.12),
        ];
        let mix: Vec<f32> = (0..n).map(|i| parts.iter().map(|p| p[i]).sum()).collect();
        let mut data = Vec::new();
        for (k, p) in parts.iter().enumerate() {
            let stored: Vec<f32> = if k == 2 {
                p.iter().map(|x| x * 0.5).collect()
            } else {
                p.clone()
            };
            data.extend_from_slice(&stored);
            data.extend_from_slice(&stored);
        }
        let audio = Decoded {
            sr: 44100,
            samples: mix.iter().flat_map(|x| [*x, *x]).collect(),
            raw_frames: n,
            damaged: 0,
            truncated: false,
        };
        let s = PlayState {
            audio: Some(Arc::new(audio)),
            stems: Some(Arc::new(crate::stems::Stems { len: n, data })),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            ..Default::default()
        };
        (s, mix, parts)
    }

    fn run(s: &mut PlayState, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * 2];
        render_deck(s, &mut out, 2, 44100);
        out.chunks(2).map(|c| c[0]).collect()
    }

    #[test]
    fn corrupt_muted_stem_cannot_silence_the_selected_part() {
        let (mut s, _, parts) = deck();
        let stems = Arc::get_mut(s.stems.as_mut().unwrap()).unwrap();
        // A non-finite left bass sample while soloing drums.
        stems.data[2 * stems.len + 512] = f32::NAN;
        s.stem_on = [true, false, false, false];
        let mut out = vec![0.0; 2048];
        render_deck(&mut s, &mut out, 2, 44_100);
        for i in 510..515 {
            assert_eq!(out[2 * i], parts[0][i]);
            assert_eq!(out[2 * i + 1], parts[0][i]);
        }
    }

    #[test]
    fn invalid_stem_iso_cannot_latch_a_silent_deck() {
        let (mut s, mix, parts) = deck();
        s.stem_iso = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0];
        assert_eq!(run(&mut s, 256), mix[..256]);
        s.stem_on[3] = false;
        let muted = run(&mut s, 512);
        assert!(muted[200..].iter().enumerate().all(|(i, sample)| {
            let n = i + 456;
            (sample - (mix[n] - parts[3][n])).abs() < 1e-4
        }));
        s.stem_iso.fill(1.0);
        s.stem_on.fill(true);
        let restored = run(&mut s, 512);
        assert_eq!(restored[200..], mix[968..1280]);
    }

    #[test]
    fn all_parts_on_is_the_original_bit_for_bit() {
        let (mut s, mix, _) = deck();
        let out = run(&mut s, 4000);
        assert!(out.iter().zip(&mix).all(|(a, b)| a == b));
    }

    #[test]
    fn a_muted_part_fades_out_over_3_3_ms_and_the_rest_is_the_mix_without_it() {
        let (mut s, mix, parts) = deck();
        run(&mut s, 1000);
        s.stem_on[3] = false; // vocals
        let out = run(&mut s, 1000);
        // No jump at the switch: the first frame is still (almost) the whole mix.
        assert!(
            (out[0] - mix[1000]).abs() < 0.01,
            "{} vs {}",
            out[0],
            mix[1000]
        );
        // Half way through the fade about half of the vocal is left.
        let half = 1000 + 73;
        let left = (out[73] - (mix[half] - parts[3][half])) / parts[3][half];
        assert!((left - 0.5).abs() < 0.08, "{left}");
        // After 146 frames (3.3 ms) it is the mix less the vocals, exactly as rekordbox sums it.
        for i in 150..1000 {
            let want = mix[1000 + i] - parts[3][1000 + i];
            assert!(
                (out[i] - want).abs() < 1e-4,
                "frame {i}: {} vs {want}",
                out[i]
            );
        }
        // Back on: the original returns, bit for bit once the fade is over.
        s.stem_on[3] = true;
        let out = run(&mut s, 1000);
        assert!(out[200..].iter().zip(&mix[2200..]).all(|(a, b)| a == b));
    }

    /// A track at `file_rate` whose only treble (15 kHz) is in the vocal part, and a 1 kHz
    /// tone in the instruments, played at +3 % on a 48 kHz output with the vocals muted.
    /// Returns the output's left channel after the mute's fade.
    fn muted_vocal_at_tempo(file_rate: u32) -> Vec<f64> {
        use std::f64::consts::TAU;
        crate::sinc::warm();
        let secs = 2.0;
        let tone = |hz: f64, amp: f64, rate: u32| -> Vec<f32> {
            (0..(secs * f64::from(rate)) as usize)
                .map(|i| (amp * (TAU * hz * i as f64 / f64::from(rate)).sin()) as f32)
                .collect()
        };
        // The file: instruments (1 kHz) plus vocals (15 kHz).
        let (inst, vocal) = (
            tone(1000.0, 0.3, file_rate),
            tone(15_000.0, 0.25, file_rate),
        );
        let mix: Vec<f32> = inst
            .iter()
            .zip(&vocal)
            .flat_map(|(a, b)| [a + b, a + b])
            .collect();
        // The parts at the separation's own rate; drums and bass silent, and the stored
        // instruments unused (they are the residual).
        let sr = crate::stems::htdemucs::SAMPLE_RATE;
        let len = (secs * f64::from(sr)) as usize;
        let v44 = tone(15_000.0, 0.25, sr);
        let mut data = vec![0.0f32; 8 * len];
        data[6 * len..7 * len].copy_from_slice(&v44);
        data[7 * len..8 * len].copy_from_slice(&v44);
        let frames = mix.len() / 2;
        let audio = Decoded {
            sr: file_rate,
            samples: mix,
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        };
        let mut s = PlayState {
            audio: Some(Arc::new(audio)),
            stems: Some(Arc::new(crate::stems::Stems { len, data })),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            tempo: 1.03,
            ..Default::default()
        };
        s.stem_on[3] = false;
        let mut out = vec![0.0f32; 9600 * 2];
        render_deck(&mut s, &mut out, 2, 48_000);
        let mut out = vec![0.0f32; 48_000 * 2];
        render_deck(&mut s, &mut out, 2, 48_000);
        out.chunks(2).map(|c| f64::from(c[0])).collect()
    }

    #[test]
    fn a_muted_part_leaves_no_treble_at_fractional_reads() {
        // #123: the parts were read with a 4-point cubic while the original used the
        // band-limited kernel, so the instruments (original less the parts) kept whatever
        // the two interpolations disagreed on: treble of a muted part leaked back.
        use crate::sinc::measure::{db, fit, tone_level};
        let mut report = Vec::new();
        for file_rate in [44_100, 48_000] {
            let x = muted_vocal_at_tempo(file_rate);
            let leak = db(tone_level(&x, 48_000.0, 15_000.0 * 1.03) / 0.25);
            let kept = db(fit(&x, 48_000.0, 1000.0 * 1.03).0 / 0.3);
            report.push(format!("{file_rate} Hz deck: muted vocal's 15 kHz at {leak:.1} dB, instruments at {kept:.3} dB"));
            assert!(leak < -60.0 && kept.abs() < 0.05, "{}", report.join("; "));
        }
        eprintln!("{}", report.join("; "));
    }

    #[test]
    fn instruments_are_what_is_left_of_the_mix() {
        let (mut s, mix, parts) = deck();
        s.stem_on = [false, false, true, false];
        let out = run(&mut s, 2000);
        // The stored "other" is half level; the residual is the true instruments part.
        for i in 300..2000 {
            assert!((out[i] - parts[2][i]).abs() < 1e-4, "frame {i}");
        }
        let _ = mix;
    }

    #[test]
    fn stem_iso_curve_and_gain() {
        assert_eq!(stem_iso_gain(0.0), 0.0);
        assert_eq!(stem_iso_gain(0.5), 1.0);
        assert!((stem_iso_gain(1.0) - 1.9952623).abs() < 1e-6);
        assert!((stem_iso_gain(64.0 / 255.0) - 0.5082).abs() < 1e-4);
        assert!((stem_iso_gain(16.0 / 255.0) - 0.1148).abs() < 1e-4);
        assert!((stem_iso_gain(132.0 / 255.0) - 1.0081578).abs() < 1e-5);
        assert!((stem_iso_gain(9.0 / 255.0) - 0.0486).abs() < 1e-6);
        // Drums at +6 dB: the mix plus one more helping of drums.
        let (mut s, mix, parts) = deck();
        s.stem_iso[0] = stem_iso_gain(1.0);
        let out = run(&mut s, 2000);
        for i in 300..2000 {
            assert!((out[i] - (mix[i] + 0.9952623 * parts[0][i])).abs() < 1e-4);
        }
    }
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    fn deck() -> PlayState {
        let n = 44100;
        let x: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (i as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin() * 0.5;
                [v, v]
            })
            .collect();
        PlayState {
            audio: Some(Arc::new(Decoded {
                sr: 44100,
                samples: x,
                raw_frames: n,
                damaged: 0,
                truncated: false,
            })),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            ..Default::default()
        }
    }

    fn rms(s: &mut PlayState) -> f32 {
        let mut out = vec![0.0f32; 8192];
        render_deck(s, &mut out, 2, 44100);
        let mut out = vec![0.0f32; 8192];
        render_deck(s, &mut out, 2, 44100);
        (out.iter().map(|v| v * v).sum::<f32>() / out.len() as f32).sqrt()
    }

    #[test]
    fn long_callbacks_sweep_eq_as_gradually_as_64_frame_callbacks() {
        for strip in [1, 3] {
            let sweep = |chunk: usize| {
                let mut s = PlayState { strip, ..deck() };
                render_deck(&mut s, &mut [0.0; 256], 2, 44_100);
                s.eq_pos = [0.0, 1.0, 0.25];
                let mut out = vec![0.0; 2048];
                let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                    for period in out.chunks_mut(chunk * 2) {
                        render_deck(&mut s, period, 2, 44_100);
                    }
                });
                assert_eq!(heap, 0);
                assert!(out.iter().any(|v| v.abs() > 0.1));
                out
            };
            assert_eq!(sweep(1024), sweep(64));
        }
    }

    #[test]
    fn performance_strip_applies_trim_fader_and_feeds_the_meter_before_the_fader() {
        // No strip (Export): the track as it is, and no meter reading.
        let mut s = deck();
        let plain = rms(&mut s);
        assert_eq!(s.peak, [0.0; 2]);
        // Strip with everything at unity and a flat EQ: the same level; the meter reads the peak.
        let mut s = PlayState { strip: 1, ..deck() };
        assert!((rms(&mut s) / plain - 1.0).abs() < 1e-3);
        assert!((s.peak[0] - 0.5).abs() < 0.01);
        // Fader at -12 dB: the output falls, the meter (before the fader) does not.
        let mut s = PlayState {
            strip: 1,
            ch_fader: crate::mixer::channel_fader_gain(0.5, 1),
            ..deck()
        };
        let half = rms(&mut s);
        assert!(
            (20.0 * (half / plain).log10() + 12.0).abs() < 0.3,
            "{}",
            20.0 * (half / plain).log10()
        );
        assert!((s.peak[0] - 0.5).abs() < 0.01);
        // Trim fully right: +8.8 dB on both.
        let mut s = PlayState {
            strip: 1,
            trim: crate::mixer::trim_gain(1.0),
            ..deck()
        };
        assert!((20.0 * (rms(&mut s) / plain).log10() - 8.79).abs() < 0.1);
        // Isolator with MID at the left end: a 440 Hz tone (between the crossovers) falls to
        // what the LOW band still passes of it (about -16 dB, 0.6 octave above 284 Hz).
        let mut s = PlayState {
            strip: 2,
            eq_pos: [0.5, 0.0, 0.5],
            ..deck()
        };
        assert!(20.0 * (rms(&mut s) / plain).log10() < -12.0);
        // ...and with LOW at the left end too it is gone.
        let mut s = PlayState {
            strip: 2,
            eq_pos: [0.0, 0.0, 0.5],
            ..deck()
        };
        assert!(20.0 * (rms(&mut s) / plain).log10() < -45.0);
        // Equalizer with LOW at the left end: 440 Hz is barely touched (the cut shelf lies
        // below 250 Hz), where the isolator's LOW takes 16 dB off it.
        let mut s = PlayState {
            strip: 1,
            eq_pos: [0.0, 0.5, 0.5],
            ..deck()
        };
        let d = 20.0 * (rms(&mut s) / plain).log10();
        assert!(d < -0.3 && d > -3.0, "{d}");
    }
}

#[cfg(test)]
mod smooth_tests {
    use super::*;

    fn deck() -> PlayState {
        let n = 44100 * 4;
        // A ramp, so that a sample's value tells its position.
        let x: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = 0.2 + 0.6 * i as f32 / n as f32;
                [v, v]
            })
            .collect();
        PlayState {
            audio: Some(Arc::new(Decoded {
                sr: 44100,
                samples: x,
                raw_frames: n,
                damaged: 0,
                truncated: false,
            })),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            smooth: true,
            ..Default::default()
        }
    }

    fn run(s: &mut PlayState, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * 2];
        render_deck(s, &mut out, 2, 44100);
        out.chunks(2).map(|c| c[0]).collect()
    }

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    fn settle_at_play_speed(s: &mut PlayState) {
        s.dsp.att = (crate::deck::FADE_N - 1) as u8;
        s.dsp.vel = 1.0;
        s.dsp.was_playing = true;
    }

    #[test]
    fn seek_and_quantized_jump_fades_follow_the_device_rate() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut s = deck();
            let audio = Arc::get_mut(s.audio.as_mut().unwrap()).unwrap();
            audio.sr = rate;
            audio.samples.fill(0.5);
            settle_at_play_speed(&mut s);
            let frames = (rate as usize + 500) / 1000;
            render_deck(&mut s, &mut [0.0; 128], 2, rate);
            s.pos += 10_000.0;
            let mut seek = vec![0.0; 4 * frames];
            render_deck(&mut s, &mut seek, 2, rate);
            let zero = frames - 2;
            assert_eq!(seek[2 * zero], 0.0);
            assert!(seek[2 * (zero / 2)] > 0.2);
            assert!(seek[2 * (zero + frames / 2)] > 0.2);
            assert_eq!(seek[seek.len() - 2], 0.5);

            let mut jump = vec![0.0; 4 * frames];
            s.dk.warp = Some((s.pos + frames as f64, 30_000.0));
            render_deck(&mut s, &mut jump, 2, rate);
            for i in 0..frames {
                let gain = 0.5 * recovery_gain(i, frames);
                assert_eq!(jump[2 * (frames + i)], gain);
                assert_eq!(jump[2 * (frames - i)], gain);
            }
            assert_eq!(s.pos, 30_000.0 + frames as f64);
        }
    }

    #[test]
    fn settled_play_fade_preserves_every_output_sample() {
        for rate in [22050, 44100, 48000, 96000] {
            for channels in [1, 2, 4] {
                let (mut smooth, mut plain) = (deck(), deck());
                settle_at_play_speed(&mut smooth);
                plain.smooth = false;
                for frames in [1, 33, 512, 1025] {
                    let (mut a, mut b) =
                        (vec![0.0; frames * channels], vec![0.0; frames * channels]);
                    render_deck(&mut smooth, &mut a, channels, rate);
                    render_deck(&mut plain, &mut b, channels, rate);
                    assert!(
                        a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()),
                        "rate {rate}, channels {channels}, frames {frames}"
                    );
                    assert_eq!(smooth.pos, plain.pos);
                    assert_eq!(smooth.dsp.att as usize, recovery_frames(rate) - 1);
                }
            }
        }
    }

    #[test]
    fn gain_cleanup_preserves_normal_values_and_nonzero_targets() {
        for target in [0.0f32, -0.0] {
            for bits in [1u32, 0x007f_ffff, 0x8000_0001, 0x807f_ffff] {
                let mut gain = f32::from_bits(bits);
                clear_zero_gain_tail(&mut gain, target);
                assert_eq!(gain.to_bits(), target.to_bits());
            }
            for bits in [
                0u32,
                0x8000_0000,
                f32::MIN_POSITIVE.to_bits(),
                (-f32::MIN_POSITIVE).to_bits(),
                1.0f32.to_bits(),
                f32::INFINITY.to_bits(),
                f32::NEG_INFINITY.to_bits(),
                0x7fc0_0123,
            ] {
                let mut gain = f32::from_bits(bits);
                clear_zero_gain_tail(&mut gain, target);
                assert_eq!(gain.to_bits(), bits);
            }
        }
        for target in [
            f32::from_bits(1),
            -f32::from_bits(1),
            f32::MIN_POSITIVE,
            1.0,
            f32::INFINITY,
            f32::NAN,
        ] {
            let mut gain = f32::from_bits(0x007f_ffff);
            clear_zero_gain_tail(&mut gain, target);
            assert_eq!(gain.to_bits(), 0x007f_ffff);
        }
    }

    #[test]
    fn normal_fader_response_matches_the_original_envelope() {
        // Keep the pre-cleanup one-pole envelope as an independent output expectation.
        // This includes a zero target, but remains far above underflow for this interval.
        for channel in [false, true] {
            for target in [0.0, -0.0, 0.1, 0.7, 1.0] {
                let mut s = deck();
                settle_at_play_speed(&mut s);
                if channel {
                    s.ch_fader = target;
                } else {
                    s.fader = target;
                }
                let audio = s.audio.clone().unwrap();
                let (mut gain, mut frame) = (1.0f32, 0usize);
                let k = 1.0 / (0.005 * 44100.0f32);
                for frames in [1, 7, 64, 512] {
                    let mut out = vec![0.0f32; frames * 2];
                    render_deck(&mut s, &mut out, 2, 44100);
                    for stereo in out.chunks_exact(2) {
                        gain += (target - gain) * k;
                        for ch in 0..2 {
                            assert_eq!(
                                stereo[ch].to_bits(),
                                (audio.samples[frame * 2 + ch] * gain).to_bits()
                            );
                        }
                        frame += 1;
                    }
                    let rendered = if channel { s.dsp.ch_fader } else { s.dsp.fader };
                    assert_eq!(rendered.to_bits(), gain.to_bits());
                }
            }
        }
    }

    #[test]
    fn zero_gain_tails_settle_silently_and_controls_recover() {
        for rate in [44100u32, 48000, 96000] {
            for control in 0..5 {
                let mut s = deck();
                match control {
                    0 => s.ch_fader = 0.0,
                    1 => s.fader = 0.0,
                    2 => {
                        s.strip = 1;
                        s.trim = 0.0;
                    }
                    3 => {
                        s.eq_on = true;
                        s.eq_gain = [0.0; 3];
                    }
                    _ => {
                        s.strip = 2;
                        s.eq_pos = [0.0; 3];
                    }
                }
                let mut out = [0.0f32; 1024];
                for _ in 0..(rate as usize * 2).div_ceil(512) {
                    out.fill(0.0);
                    render_deck(&mut s, &mut out, 2, rate);
                }
                let gains: &[f32] = match control {
                    0 => std::slice::from_ref(&s.dsp.ch_fader),
                    1 => std::slice::from_ref(&s.dsp.fader),
                    2 => std::slice::from_ref(&s.dsp.trim),
                    _ => &s.dsp.eq.g,
                };
                assert!(
                    gains.iter().all(|g| g.to_bits() == 0),
                    "rate {rate}, control {control}, {gains:?}"
                );
                let pos = s.pos;
                out.fill(0.0);
                render_deck(&mut s, &mut out, 2, rate);
                assert!(s.playing && s.pos > pos);
                assert!(out.iter().all(|v| *v == 0.0));
                match control {
                    0 => s.ch_fader = 1.0,
                    1 => s.fader = 1.0,
                    2 => s.trim = 1.0,
                    3 => s.eq_gain = [1.0; 3],
                    _ => s.eq_pos = [0.5; 3],
                }
                out.fill(0.0);
                render_deck(&mut s, &mut out, 2, rate);
                assert!(out.iter().all(|v| v.is_finite()) && out.iter().any(|v| v.abs() > 0.01));
            }
        }
    }

    /// Run with a clocked ALSA output (a PulseAudio null sink is sufficient).
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a working Linux audio output"]
    fn linux_output_parks_only_after_idle_and_resumes_the_same_deck() {
        use std::time::{Duration, Instant};
        let mut player = Player::new();
        assert!(player.stream.is_some(), "{:?}", player.error);
        let audio = Arc::new(Decoded {
            sr: 44100,
            samples: vec![0.2; 44100 * 2 * 4],
            raw_frames: 44100 * 4,
            damaged: 0,
            truncated: false,
        });
        player.decks[1].lock().audio = Some(audio.clone());
        player.decks[1].lock().pos = 4410.0;
        let keep = player.service_output(false, false).unwrap();
        assert!(keep > Duration::ZERO);
        player.idle_since = Some(Instant::now() - Duration::from_secs(3));
        assert!(player.service_output(false, false).is_none());
        assert!(player.parked && player.stream.is_none());
        assert_eq!(player.decks[1].lock().pos, 4410.0);
        player.decks[1].lock().playing = true;
        let running = player.transport_running();
        assert!(running);
        assert_eq!(player.service_output(false, running), Some(Duration::ZERO));
        assert!(player.stream.is_none() && !player.parked);
        player
            .open_resolved_output(Player::recovery_device(None).unwrap())
            .unwrap();
        assert!(player.stream.is_some());
        let until = Instant::now() + Duration::from_secs(3);
        while player.decks[1].lock().pos == 4410.0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut deck = player.decks[1].lock();
        assert!(Arc::ptr_eq(deck.audio.as_ref().unwrap(), &audio));
        assert!(deck.pos > 4410.0);
        deck.playing = false;
        deck.search = 1.0;
        drop(deck);
        assert!(player.transport_running());
        player.decks[1].lock().search = 0.0;
        player.idle_since = Some(Instant::now() - Duration::from_secs(3));
        assert!(player.service_output(true, false).is_none());
        assert!(player.stream.is_some() && !player.parked);
    }

    /// Opt-in CPU report using the actual callback, synthetic audio and no device.
    /// `cargo test --release cpu_playback_cost -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn cpu_playback_cost() {
        use std::hint::black_box;
        // The first three cases reproduce one deck with default playback controls,
        // including a common 44.1 kHz file on a 48 kHz Linux output.
        for (label, source_rate, rate, decks, smooth, strip, kind, color) in [
            ("default-44k", 44100u32, 44100u32, 1, true, 0, 0, 0.5),
            ("default-44k-to-48k", 44100, 48000, 1, true, 0, 0, 0.5),
            ("default-48k", 48000, 48000, 1, true, 0, 0, 0.5),
            ("plain-control", 48000, 48000, 1, false, 0, 0, 0.5),
            ("two-decks", 44100, 48000, 2, true, 0, 0, 0.5),
            ("four-decks", 44100, 48000, 4, true, 0, 0, 0.5),
            ("filter", 48000, 48000, 1, true, 1, 0, 0.17),
            ("gate-left", 48000, 48000, 1, true, 1, 8, 0.17),
            ("gate-right", 48000, 48000, 1, true, 1, 8, 0.83),
        ] {
            let n = source_rate as usize * 21;
            let samples = (0..n)
                .flat_map(|i| {
                    let v =
                        (i as f32 * 330.0 * std::f32::consts::TAU / source_rate as f32).sin() * 0.3;
                    [v, v * 0.8]
                })
                .collect();
            let audio = Arc::new(Decoded {
                sr: source_rate,
                samples,
                raw_frames: n,
                damaged: 0,
                truncated: false,
            });
            let mut elapsed = Vec::new();
            let mut checksum = 0.0f64;
            for _ in 0..5 {
                let states: Vec<_> = (0..decks)
                    .map(|deck_no| {
                        Arc::new(Mutex::new(PlayState {
                            audio: Some(audio.clone()),
                            playing: true,
                            volume: 1.0,
                            gain: 1.0,
                            smooth,
                            strip,
                            cfx_kind: kind,
                            cfx_color: color,
                            cfx_param: 0.63,
                            deck_no,
                            ..Default::default()
                        }))
                    })
                    .collect();
                let mut out = [0.0f32; 1024];
                // Settle the play fade, knob glide and filter coefficients before timing.
                for _ in 0..16 {
                    render(black_box(&states), black_box(&mut out), 2, rate);
                }
                let start = std::time::Instant::now();
                let blocks = rate as usize * 20 / 512;
                for _ in 0..blocks {
                    render(black_box(&states), black_box(&mut out), 2, rate);
                }
                elapsed.push(start.elapsed().as_secs_f64());
                checksum += out.iter().map(|v| *v as f64).sum::<f64>();
            }
            elapsed.sort_by(f64::total_cmp);
            println!("cpu playback: {label}, source_rate {source_rate}, rate {rate}, decks {decks}, frames 512, median_seconds {:.9}, checksum {:.12}", elapsed[2], checksum);
        }
    }

    /// Actual callback cost after a zero fader has had time to decay below normal f32.
    /// The same benchmark runs before and after gain cleanup; the gain bits show whether
    /// the old subnormal plateau or an exact zero was timed.
    /// `cargo test --release cpu_zero_gain_cost -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn cpu_zero_gain_cost() {
        use std::hint::black_box;
        let source_rate = 44100u32;
        let n = source_rate as usize * 23;
        let samples = (0..n)
            .flat_map(|i| {
                let v = (i as f32 * 330.0 * std::f32::consts::TAU / source_rate as f32).sin() * 0.3;
                [v, v * 0.8]
            })
            .collect();
        let audio = Arc::new(Decoded {
            sr: source_rate,
            samples,
            raw_frames: n,
            damaged: 0,
            truncated: false,
        });
        for rate in [44100u32, 48000] {
            for (label, ch_fader, fader) in [
                ("unity", 1.0, 1.0),
                ("channel-zero", 0.0, 1.0),
                ("cross-zero", 1.0, 0.0),
            ] {
                let mut elapsed = Vec::new();
                let mut checksum = 0.0f64;
                let mut gain_bits = (0, 0);
                for _ in 0..5 {
                    let states: [Arc<Mutex<PlayState>>; 4] = std::array::from_fn(|deck_no| {
                        Arc::new(Mutex::new(if deck_no == 0 {
                            PlayState {
                                audio: Some(audio.clone()),
                                playing: true,
                                volume: 1.0,
                                gain: 1.0,
                                smooth: true,
                                ch_fader,
                                fader,
                                ..Default::default()
                            }
                        } else {
                            PlayState {
                                deck_no: deck_no as u8,
                                ..Default::default()
                            }
                        }))
                    });
                    let mut out = [0.0f32; 1024];
                    // Two seconds settle even the old one-pole subnormal plateau. The source
                    // lasts 23 seconds so it keeps playing throughout the 20 timed seconds.
                    for _ in 0..(rate as usize * 2).div_ceil(512) {
                        render(black_box(&states), black_box(&mut out), 2, rate);
                    }
                    let start_pos = {
                        let s = states[0].lock();
                        gain_bits = (s.dsp.ch_fader.to_bits(), s.dsp.fader.to_bits());
                        if ch_fader == 0.0 {
                            assert!(s.dsp.ch_fader.abs() < f32::MIN_POSITIVE);
                        }
                        if fader == 0.0 {
                            assert!(s.dsp.fader.abs() < f32::MIN_POSITIVE);
                        }
                        s.pos
                    };
                    let blocks = rate as usize * 20 / 512;
                    let start = std::time::Instant::now();
                    for _ in 0..blocks {
                        render(black_box(&states), black_box(&mut out), 2, rate);
                    }
                    elapsed.push(start.elapsed().as_secs_f64());
                    black_box(&out);
                    checksum += out.iter().map(|v| *v as f64).sum::<f64>();
                    let s = states[0].lock();
                    assert!(s.playing && s.pos > start_pos + source_rate as f64 * 19.0);
                }
                elapsed.sort_by(f64::total_cmp);
                println!("cpu zero gain: {label}, source_rate {source_rate}, rate {rate}, frames 512, median_seconds {:.9}, gain_bits {gain_bits:?}, checksum {:.12}", elapsed[2], checksum);
            }
        }
    }

    #[test]
    fn play_pause_and_jumps_do_not_step() {
        let mut s = deck();
        // Play: the level rises over rekordbox's 44-step fade instead of starting at 0.2.
        let a = run(&mut s, 1000);
        assert!(a[0].abs() < 0.01 && (a[999] - 0.2).abs() < 0.01);
        assert!(max_step(&a) < 0.01);
        // A jump of two seconds (0.3 in level): what sounded fades out (the old place runs
        // on meanwhile), then the deck moves and fades in. No step; silent in between.
        s.pos += 88200.0;
        let b = run(&mut s, 1000);
        assert!(max_step(&b) < 0.02, "{}", max_step(&b));
        assert!((b[999] - 0.5).abs() < 0.02);
        assert!(b[10] > 0.15 && b[10] < 0.21 && b[42] == 0.0 && b[90] > 0.49);
        // Pause: the vinyl stop ramp (1 ms at the default setting) and the fade; the deck
        // comes to rest within that millisecond.
        s.playing = false;
        let pos = s.pos;
        let c = run(&mut s, 1000);
        assert!(
            max_step(&c) < 0.03 && c[999] == 0.0 && c[0] > 0.4,
            "{}",
            max_step(&c)
        );
        assert!(s.pos >= pos && s.pos - pos < 45.0, "{}", s.pos - pos);
        // A loop wrap is at the same sample with and without smoothing; smoothed (loops
        // over 2 ms) it dips to silence around the wrap instead of stepping.
        let mut s = deck();
        run(&mut s, 1000);
        s.loop_range = Some((0.0, 1500.0 / 44100.0));
        let d = run(&mut s, 1000);
        assert!(max_step(&d) < 0.01, "{}", max_step(&d));
        let mut h = PlayState {
            smooth: false,
            ..deck()
        };
        run(&mut h, 1000);
        h.loop_range = Some((0.0, 1500.0 / 44100.0));
        let e = run(&mut h, 1000);
        assert!(max_step(&e) > 0.005);
        // (The smoothed deck is the 1 ms start ramp behind: half of 44 frames.)
        assert!((h.pos - s.pos - 21.5).abs() < 1.0, "{}", h.pos - s.pos);
        assert!(d.iter().skip(100).any(|v| *v < 0.001));
    }

    #[test]
    fn slip_returns_to_where_the_track_would_be() {
        let mut s = PlayState {
            slip: true,
            ..deck()
        };
        run(&mut s, 2000);
        let at = s.pos;
        // A loop of 500 frames for 3000 frames, then out of it.
        s.loop_range = Some((2000.0 / 44100.0, 2500.0 / 44100.0));
        run(&mut s, 3000);
        assert!(s.pos < 2501.0 && s.slip_pos.is_some());
        s.loop_range = None;
        run(&mut s, 100);
        assert!((s.pos - (at + 3100.0)).abs() < 1.5, "{}", s.pos);
        assert!(s.slip_pos.is_none());
        // Without SLIP the loop's end is where playback goes on.
        let mut s = deck();
        run(&mut s, 2000);
        s.loop_range = Some((2000.0 / 44100.0, 2500.0 / 44100.0));
        run(&mut s, 3000);
        s.loop_range = None;
        run(&mut s, 100);
        assert!(s.pos < 2700.0);
        // A held hot cue with SLIP: back to the background position on release.
        let mut s = PlayState {
            slip: true,
            ..deck()
        };
        run(&mut s, 2000);
        let at = s.pos;
        s.slip_pos = Some(s.pos);
        s.slip_hold = true;
        s.pos = 40000.0;
        run(&mut s, 1000);
        // (The pad's place is reached after the 1 ms fade out.)
        assert!((s.pos - 40958.0).abs() < 1.5, "{}", s.pos);
        s.slip_hold = false;
        run(&mut s, 100);
        assert!((s.pos - (at + 1100.0)).abs() < 1.5, "{}", s.pos);
    }
}

#[cfg(test)]
mod cue_tests {
    use super::*;

    #[test]
    fn cue_and_track_gain_ramp_while_playing() {
        for rate in [44_100, 48_000, 96_000] {
            let frames = ((rate + 100) / 200) as usize;
            let n = frames * 4;
            let mut deck = PlayState {
                audio: Some(Arc::new(Decoded {
                    sr: rate,
                    samples: vec![0.25; 2 * n],
                    raw_frames: n,
                    damaged: 0,
                    truncated: false,
                })),
                playing: true,
                strip: 1,
                volume: 1.0,
                ..Default::default()
            };
            let mut out = [0.0; 8];
            let mut cue = [0.0; 8];
            render_deck_cue(&mut deck, &mut out, &mut cue, 2, rate);
            assert_eq!(cue, [0.0; 8]);
            deck.cue_gain = 1.0;
            deck.gain = 0.5;
            let mut master = vec![0.0; frames * 2];
            let mut phones = vec![0.0; frames * 2];
            render_deck_cue(&mut deck, &mut master[..14], &mut phones[..14], 2, rate);
            render_deck_cue(&mut deck, &mut master[14..], &mut phones[14..], 2, rate);
            assert!(master[0] > 0.24 && master[0] < 0.25);
            assert!(phones[0] > 0.0 && phones[0] < 0.005);
            assert!((master[master.len() - 1] - 0.125).abs() < 0.002);
            assert!((phones[phones.len() - 1] - 0.125).abs() < 0.002);
        }
    }

    #[test]
    fn a_cued_deck_reaches_the_headphones_before_its_fader() {
        let n = 44100;
        let x: Vec<f32> = (0..n).flat_map(|_| [0.25f32, 0.25]).collect();
        let deck = || PlayState {
            audio: Some(Arc::new(Decoded {
                sr: 44100,
                samples: x.clone(),
                raw_frames: n,
                damaged: 0,
                truncated: false,
            })),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            strip: 1,
            ..Default::default()
        };
        // Fader down, CUE on: silent on the master, present in the headphones.
        let mut s = PlayState {
            ch_fader: 0.0,
            cue_gain: 0.5,
            ..deck()
        };
        s.dsp.ch_fader = 0.0;
        let mut out = vec![0.0f32; 2048];
        let mut cue = vec![0.0f32; 2048];
        render_deck_cue(&mut s, &mut out, &mut cue, 2, 44100);
        assert!(out.iter().all(|v| v.abs() < 1e-6));
        assert!((cue[2000] - 0.125).abs() < 0.01, "{}", cue[2000]);
        // CUE off: nothing in the headphones. Outside Performance (no strip): nothing either.
        let mut s = deck();
        let mut cue = vec![0.0f32; 2048];
        render_deck_cue(&mut s, &mut vec![0.0f32; 2048], &mut cue, 2, 44100);
        assert!(cue.iter().all(|v| *v == 0.0));
        let mut s = PlayState {
            strip: 0,
            cue_gain: 1.0,
            ..deck()
        };
        let mut cue = vec![0.0f32; 2048];
        render_deck_cue(&mut s, &mut vec![0.0f32; 2048], &mut cue, 2, 44100);
        assert!(cue.iter().all(|v| *v == 0.0));
    }
}

#[cfg(test)]
mod beat_pos_tests {
    #[test]
    fn beat_pos_counts_beats_from_the_grids_first_beat() {
        let grid: Vec<f64> = (0..8).map(|i| 1.0 + i as f64 * 0.5).collect();
        let at = |t: f64| super::beat_pos(&grid, t).unwrap();
        assert!(
            (at(1.0) - 0.0).abs() < 1e-9
                && (at(1.25) - 0.5).abs() < 1e-9
                && (at(3.125) - 4.25).abs() < 1e-9
        );
        // Before the first beat and after the last the grid carries on at its end spacing.
        assert!((at(0.75) + 0.5).abs() < 1e-9, "{}", at(0.75));
        assert!((at(5.25) - 8.5).abs() < 1e-9, "{}", at(5.25));
        assert!(super::beat_pos(&[1.0], 2.0).is_none());
    }
    #[test]
    fn the_sampler_stretcher_keeps_the_pitch_and_runs_its_grains() {
        // A 441 Hz tone read at 0.8 of its speed with the pitch kept: one second of output
        // still crosses zero about 882 times (not 706, as plain slow playback would).
        let sr = 44100usize;
        let x: Vec<f32> = (0..sr * 3)
            .flat_map(|i| {
                let v = (i as f32 * 441.0 * std::f32::consts::TAU / sr as f32).sin() * 0.5;
                [v, v]
            })
            .collect();
        let audio = super::Decoded {
            sr: sr as u32,
            samples: x,
            raw_frames: sr * 3,
            damaged: 0,
            truncated: false,
        };
        let mut r = super::ClipReader::new();
        let (mut pos, mut last, mut crossings) = (1000.0f64, 0.0f32, 0);
        for _ in 0..sr {
            let (l, _) = r.frame(&audio, pos, 0.8, 1.0, 882, 44_100);
            if (l >= 0.0) != (last >= 0.0) {
                crossings += 1;
            }
            last = l;
            pos += 0.8;
        }
        assert!(
            (860..=905).contains(&crossings),
            "zero crossings in a second: {crossings}"
        );
    }
}

#[cfg(test)]
mod live_pitch_routing_tests {
    use super::*;

    #[test]
    fn live_deck_pitch_is_dry_at_centre_and_shifts_when_selected() {
        let rate = 48_000;
        let frames = rate as usize * 3;
        let pcm = (0..frames)
            .flat_map(|i| {
                let v = 0.2 * (i as f32 * std::f32::consts::TAU * 440.0 / rate as f32).sin();
                [v, v]
            })
            .collect();
        let audio = Arc::new(Decoded {
            sr: rate,
            samples: pcm,
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        });
        let deck = |cfx_kind, cfx_color| PlayState {
            audio: Some(Arc::clone(&audio)),
            playing: true,
            volume: 1.0,
            // PARAM at its centre: a 12-semitone range, so COLOR's end is an octave (#180).
            strip: 1,
            cfx_kind,
            cfx_color,
            cfx_param: 0.5,
            ..Default::default()
        };
        let mut centred = deck(4, 0.5);
        let mut reference = deck(0, 0.5);
        let mut shifted = deck(4, 1.0);
        let mut last = 0.0;
        let mut crossings = 0;
        for block in 0..96 {
            let (mut a, mut b, mut c) = ([0.0; 1024], [0.0; 1024], [0.0; 1024]);
            render_deck_cue(&mut centred, &mut a, &mut [], 2, rate);
            render_deck_cue(&mut reference, &mut b, &mut [], 2, rate);
            render_deck_cue(&mut shifted, &mut c, &mut [], 2, rate);
            assert_eq!(
                a, b,
                "the dry pitch centre must preserve the same deck signal"
            );
            if block >= 48 {
                for lr in c.chunks_exact(2) {
                    assert!(lr.iter().all(|s| s.is_finite()));
                    if last <= 0.0 && lr[0] > 0.0 {
                        crossings += 1;
                    }
                    last = lr[0];
                }
            }
        }
        assert!(
            (420..480).contains(&crossings),
            "left-channel octave-up crossings: {crossings}"
        );
    }
}

#[cfg(test)]
mod callback_guard_tests {
    use super::{fill_guarded, OutputFaults};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    #[test]
    fn a_panicking_callback_is_silenced_counted_and_bypasses_effects() {
        let (panics, bypass) = (AtomicU64::new(0), crate::fx_health::FxPanicLatch::new());
        let faults = OutputFaults {
            panics: &panics,
            bypass: Some(&bypass),
            realtime: false,
        };
        let mut ok = |out: &mut [f32]| out.fill(0.5);
        let mut data = [0.0f32; 8];
        fill_guarded(&mut ok, &mut data, faults);
        assert_eq!(
            (data, panics.load(Relaxed), bypass.load(Relaxed)),
            ([0.5; 8], 0, false)
        );

        assert!(!super::in_output_callback());
        let mut failing = |out: &mut [f32]| {
            assert!(super::in_output_callback());
            out.fill(0.9);
            panic!("effect failure inside the output callback");
        };
        fill_guarded(&mut failing, &mut data, faults);
        assert_eq!(
            (data, panics.load(Relaxed), bypass.load(Relaxed)),
            ([0.0; 8], 1, true)
        );
        assert!(!super::in_output_callback());
    }

    #[test]
    fn converted_callback_handles_variable_and_oversized_buffers_without_allocations() {
        use super::{
            conversion_capacity, render_converted, DEFAULT_CONVERSION_SAMPLES,
            MAX_CONVERSION_SAMPLES,
        };
        let config = cpal::StreamConfig {
            channels: 8,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        };
        assert_eq!(
            conversion_capacity(&config, &cpal::SupportedBufferSize::Unknown),
            DEFAULT_CONVERSION_SAMPLES
        );
        let supported = cpal::SupportedBufferSize::Range {
            min: 512,
            max: u32::MAX,
        };
        assert_eq!(
            conversion_capacity(&config, &supported),
            MAX_CONVERSION_SAMPLES
        );
        let fixed = cpal::StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(16_384),
            ..config
        };
        assert_eq!(conversion_capacity(&fixed, &supported), 131_072);

        let mut scratch = [1.; 16];
        let mut large = [0u16; 17];
        let mut short = [0u16; 8];
        let mut entered = 0;
        let ((), heap) = crate::rt_guard::forbid_alloc(|| {
            assert!(!render_converted(&mut large, &mut scratch, |_| entered += 1));
            assert!(render_converted(&mut short, &mut scratch, |samples| {
                entered += 1;
                samples[0] = 0.5;
            }));
        });
        assert_eq!((heap, entered), (0, 1));
        assert_eq!(large, [32768; 17]);
        assert!(short[0] > 32768);
        assert_eq!(short[1..], [32768; 7]);
    }

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn the_output_callback_runs_with_denormals_flushed() {
        // Decaying FX tails cost about ten times as much CPU in subnormal arithmetic (#121,
        // measured in #154); every output callback must keep running in flush-to-zero mode.
        let panics = AtomicU64::new(0);
        let mut seen = f32::NAN;
        let mut data = [0.0f32; 4];
        fill_guarded(
            &mut |_: &mut [f32]| {
                seen = std::hint::black_box(f32::MIN_POSITIVE) * std::hint::black_box(0.25);
            },
            &mut data,
            OutputFaults::preview(&panics),
        );
        assert_eq!(
            seen, 0.0,
            "a subnormal result survived inside the output callback"
        );
        assert_ne!(
            std::hint::black_box(f32::MIN_POSITIVE) * std::hint::black_box(0.25),
            0.0,
            "the mode leaked out of the callback"
        );
    }

    #[test]
    fn a_panicking_preview_never_touches_master_fault_state() {
        let before = (
            super::AUDIO_PANICS.load(Relaxed),
            super::FX_BYPASSED.load(Relaxed),
        );
        let preview_panics = AtomicU64::new(0);
        let mut data = [0.9; 8];
        fill_guarded(
            &mut |_| panic!("preview failure"),
            &mut data,
            OutputFaults::preview(&preview_panics),
        );
        assert_eq!((data, preview_panics.load(Relaxed)), ([0.0; 8], 1));
        assert_eq!(
            (
                super::AUDIO_PANICS.load(Relaxed),
                super::FX_BYPASSED.load(Relaxed)
            ),
            before
        );
    }

    #[test]
    fn output_loss_pauses_all_decks_and_clears_pending_motion_without_seeking() {
        let player = super::Player::with_device(None, false);
        for (i, deck) in player.decks.iter().enumerate() {
            let mut deck = deck.lock();
            deck.pos = (i as f64 + 1.0) * 256.0;
            deck.playing = i != 1;
            deck.search = 4.0;
            deck.dk.warp = Some((3000.0, 2205.0));
            deck.dk.jog = crate::deck::Jog::Speed(0.8);
        }
        assert_eq!(player.pause_after_output_loss(), [true, false, true, true]);
        assert_eq!(player.pause_after_output_loss(), [false; 4]);
        for (i, deck) in player.decks.iter().enumerate() {
            let deck = deck.lock();
            assert_eq!(deck.pos, (i as f64 + 1.0) * 256.0);
            assert!(!deck.playing && deck.search == 0.0 && deck.dk.warp.is_none());
            assert_eq!(deck.dk.jog, crate::deck::Jog::None);
        }
    }
}

#[cfg(test)]
mod deck_activity_tests {
    use super::*;

    #[test]
    fn the_callbacks_transport_record_answers_only_while_it_is_recent() {
        let activity = DeckActivity::default();
        let recent = std::time::Duration::from_millis(250);
        assert_eq!(
            activity.running_recently(recent),
            None,
            "no callback has run"
        );
        let mut deck = PlayState::default();
        activity.publish(2, &deck);
        activity.rendered();
        assert_eq!(activity.running_recently(recent), Some(false));
        deck.playing = true;
        activity.publish(2, &deck);
        assert_eq!(activity.running_recently(recent), Some(true));
        deck.playing = false;
        deck.search = 2.0;
        activity.publish(2, &deck);
        assert_eq!(
            activity.running_recently(recent),
            Some(true),
            "searching keeps the transport running"
        );
        // A deck index outside the four is ignored rather than written out of bounds.
        activity.publish(7, &deck);
        assert_eq!(activity.position(7, recent), None);
    }

    #[test]
    fn the_callbacks_deck_reading_follows_position_and_handover() {
        let activity = DeckActivity::default();
        let recent = std::time::Duration::from_millis(100);
        assert_eq!(activity.position(1, recent), None, "never rendered");
        let mut deck = PlayState::default();
        activity.publish(1, &deck);
        assert_eq!(
            activity.position(1, recent),
            Some(DeckPosition {
                seconds: 0.0,
                follows_playback: false,
                can_take_over: false,
                midi_nudge: false
            }),
            "no audio: position 0"
        );
        deck.audio = Some(Arc::new(Decoded {
            sr: 48_000,
            samples: Vec::new(),
            raw_frames: 0,
            damaged: 0,
            truncated: false,
        }));
        deck.pos = 96_000.0;
        deck.playing = true;
        activity.publish(1, &deck);
        assert_eq!(
            activity.position(1, recent),
            Some(DeckPosition {
                seconds: 2.0,
                follows_playback: true,
                can_take_over: true,
                midi_nudge: false
            })
        );
        deck.dk.reverse = true;
        activity.publish(1, &deck);
        assert_eq!(
            activity.position(1, recent),
            Some(DeckPosition {
                seconds: 2.0,
                follows_playback: true,
                can_take_over: false,
                midi_nudge: false
            }),
            "reverse can't take over"
        );
        deck.midi_jog_bend = -0.02;
        activity.publish(1, &deck);
        let nudge = activity.position(1, recent).unwrap();
        assert!(nudge.midi_nudge && nudge.follows_playback && !nudge.can_take_over);
        assert_eq!(
            activity.position(0, recent),
            None,
            "other decks keep their own record"
        );
    }

    #[test]
    fn waveform_observations_reject_in_progress_and_stale_positions() {
        use std::sync::atomic::Ordering::Relaxed;
        use std::time::Duration;
        let activity = DeckActivity::default();
        let mut deck = PlayState::default();
        deck.playing = true;
        deck.search = 1.0;
        activity.publish(1, &deck);
        assert!(
            !activity
                .position(1, Duration::from_secs(1))
                .unwrap()
                .follows_playback
        );
        deck.search = 0.0;
        deck.dk.jog = crate::deck::Jog::Touch;
        activity.publish(1, &deck);
        assert!(
            !activity
                .position(1, Duration::from_secs(1))
                .unwrap()
                .follows_playback
        );
        let even = activity.position_version[1].load(Relaxed);
        activity.position_version[1].store(even + 1, Relaxed);
        assert_eq!(activity.position(1, Duration::from_secs(1)), None);
        activity.position_version[1].store(even + 2, Relaxed);
        activity.published_at_us[1].store(0, Relaxed);
        assert_eq!(activity.position(1, Duration::from_secs(1)), None);
    }

    #[test]
    fn stereo_deck_meter_accumulates_blocks_and_drains_while_the_deck_is_locked() {
        let activity = DeckActivity::default();
        let deck = Mutex::new(PlayState::default());
        let mut held = deck.lock();
        held.peak = [0.5, 0.125];
        activity.publish(2, &held);
        held.peak = [0.25, 0.75];
        activity.publish(2, &held);
        assert_eq!(activity.take_peaks(2), [0.5, 0.75]);
        assert_eq!(activity.take_peaks(2), [0.0; 2]);
        assert_eq!(activity.take_peaks(1), [0.0; 2]);
        held.peak = [f32::NAN, f32::INFINITY];
        activity.publish(2, &held);
        assert_eq!(activity.take_peaks(2), [0.0; 2]);

        // render_deck_cue clears the last block even on a silent early return.
        let mut out = [0.0; 32];
        render_deck_cue(&mut held, &mut out, &mut [], 2, 48_000);
        assert_eq!(held.peak, [0.0; 2]);
        held.peak = [0.2, 0.3];
        activity.publish(2, &held);
        assert_eq!(activity.take_peaks(2), [0.2, 0.3]);
    }

    #[test]
    fn feedback_uses_a_sequence_even_for_equal_timestamps() {
        use std::sync::atomic::Ordering::Relaxed;
        let cell = FeedbackCell::EMPTY;
        let now = activity_clock_us();
        let recent = std::time::Duration::from_secs(1);
        let mut deck = PlayState {
            tempo: 1.0,
            ..PlayState::default()
        };
        cell.publish(&deck, now);
        let first = cell.version.load(Relaxed);
        deck.tempo = 1.25;
        cell.publish(&deck, now);
        let next = cell.version.load(Relaxed);
        assert_ne!(first, next);
        assert_eq!(cell.read(recent).unwrap().tempo, 1.25);
        cell.version.store(next + 1, Relaxed);
        deck.tempo = 0.75;
        cell.publish(&deck, now);
        assert!(cell.read(recent).is_none());
        assert_eq!(cell.tempo.load(Relaxed), 1.25f64.to_bits());
    }

    #[test]
    fn fx_transport_never_waits_or_reuses_a_different_track() {
        let cell = FeedbackCell::EMPTY;
        let decoded = || {
            Arc::new(Decoded {
                sr: 48_000,
                samples: Vec::new(),
                raw_frames: 0,
                damaged: 0,
                truncated: false,
            })
        };
        let current = decoded();
        let replacement = decoded();
        let state = Mutex::new(PlayState::default());
        {
            let mut held = state.lock();
            held.audio = Some(current.clone());
            held.pos = 12_000.0;
            held.tempo = 1.125;
            held.playing = true;
            assert_eq!(cell.fx_transport(&state, &current), None);
            cell.publish(&held, activity_clock_us());
            assert_eq!(
                cell.fx_transport(&state, &current),
                Some((0.25, 1.125, true))
            );
            assert_eq!(cell.fx_transport(&state, &replacement), None);
            cell.at_us.store(0, std::sync::atomic::Ordering::Release);
            assert_eq!(cell.fx_transport(&state, &current), None);
            held.audio = Some(replacement.clone());
            held.playing = false;
            cell.publish(&held, activity_clock_us());
            held.pos = 36_000.0;
            held.tempo = 0.875;
        }
        assert_eq!(cell.fx_transport(&state, &current), None);
        assert_eq!(
            cell.fx_transport(&state, &replacement),
            Some((0.75, 0.875, false))
        );
    }

    #[test]
    fn controller_feedback_is_published_without_the_deck_lock() {
        let cell = FeedbackCell::EMPTY;
        let recent = std::time::Duration::from_millis(100);
        assert_eq!(cell.read(recent), None, "never published");
        let mut deck = PlayState::default();
        cell.publish(&deck, activity_clock_us());
        let empty = cell.read(recent).unwrap();
        assert_eq!((empty.audio, empty.playing), (0, false));
        let audio = Arc::new(Decoded {
            sr: 44_100,
            samples: vec![0.0; 2 * 44_100],
            raw_frames: 44_100,
            damaged: 0,
            truncated: false,
        });
        deck.audio = Some(audio.clone());
        deck.pos = 22_050.0;
        deck.playing = true;
        deck.tempo = 1.0;
        deck.peak = [0.25, 0.5];
        deck.loop_range = Some((0.0, 1.0));
        deck.dk.reverse = true;
        deck.search = -2.0;
        deck.slip = true;
        deck.stem_on = [false, true, false, true];
        cell.publish(&deck, activity_clock_us());
        let sample = cell.read(recent).unwrap();
        assert_eq!(sample.audio, Arc::as_ptr(&audio) as usize);
        assert_eq!((sample.seconds, sample.level), (0.5, 0.5));
        assert!(
            sample.playing
                && sample.looping
                && sample.original_tempo
                && sample.reverse
                && !sample.slipping
        );
        assert!(sample.slip_enabled && sample.pad_detail);
        assert_eq!((sample.searching, sample.stem_on), (-1, deck.stem_on));
        deck.loop_range = None;
        deck.search = 1.0;
        deck.stem_on = [true, false, true, false];
        cell.publish(&deck, activity_clock_us());
        let sample = cell.read(recent).unwrap();
        assert!(!sample.pad_detail);
        assert_eq!((sample.searching, sample.stem_on), (1, deck.stem_on));
        deck.dk.arm_loop = Some((0.5, 0.75));
        cell.publish(&deck, activity_clock_us());
        assert!(cell.read(recent).unwrap().pad_detail);
        // A sample older than the window is not used.
        cell.publish(&deck, 1);
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert_eq!(cell.read(std::time::Duration::from_millis(1)), None);
    }
}

#[cfg(test)]
mod output_error_tests {
    use super::output_failure;

    #[test]
    fn a_busy_output_names_the_cause_and_keeps_the_detail() {
        let message = output_failure(cpal::Error::with_message(
            cpal::ErrorKind::DeviceBusy,
            "AUDCLNT_E_DEVICE_IN_USE",
        ))
        .to_string();
        assert!(
            message.starts_with("The output is in use by another application."),
            "{message}"
        );
        assert!(message.ends_with(" (AUDCLNT_E_DEVICE_IN_USE)"), "{message}");
    }

    #[test]
    fn a_missing_output_points_to_preferences() {
        let message =
            output_failure(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable)).to_string();
        assert_eq!(message, "The output is not connected. Reconnect it or choose another output in Preferences > Audio.");
    }

    #[test]
    fn other_failures_keep_what_cpal_said() {
        let message = output_failure(cpal::Error::with_message(
            cpal::ErrorKind::BackendError,
            "code 0x88890004",
        ))
        .to_string();
        assert_eq!(message, "The output could not be opened: code 0x88890004");
        let bare = output_failure(cpal::Error::new(cpal::ErrorKind::Other)).to_string();
        assert_eq!(bare, "The output could not be opened: An error occurred.");
    }
}

/// The render path touches no new memory pages once playback runs (#110).
#[cfg(all(test, target_os = "linux"))]
#[path = "audio/prefault_tests.rs"]
mod prefault_tests;

#[cfg(test)]
#[path = "audio/display_lock_tests.rs"]
mod display_lock_tests;
