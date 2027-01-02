//! FLAC frames symphonia's demuxer does not deliver.
//!
//! symphonia can drop a FLAC file's last frame when it is shorter than the others: its packet
//! parser does not close the final fragment when bytes follow the last frame. 0.5.5 did, and
//! 0.6.1 still does, then reports an I/O error for a stream that ends short of STREAMINFO's
//! total, which the decode loop takes as the end of the stream. libFLAC,
//! and therefore rekordbox, decodes every frame up to STREAMINFO's total sample count. When the
//! decoder ends short of that total, `decode_tail` finds the frame that starts at the first
//! missing sample near the end of the file and decodes the rest with the track's own decoder.
//!
//! Ported from Adam Sardo's upstream `analysis/rb_reader.rs` (`flac_tail`, `frame_header`) at
//! adamsardo/recordbox `fcffc8d`. The recovery reads a bounded window and delivers complete
//! frames through the caller's normal PCM conversion and budget.

use std::io::{Read, Seek, SeekFrom};
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::checksum::Crc16Ansi;
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::io::Monitor;
use symphonia::core::packet::PacketRef;
use symphonia::core::units::{Duration, Timestamp};

/// How much of the end of the file to search. A frame is at most a few hundred kilobytes even
/// for 32-bit, 8-channel audio with the largest block size.
const TAIL_WINDOW: u64 = 4 << 20;

/// More missing frames than this are not a dropped last frame but a damaged or truncated file,
/// which the caller already reports. (The largest FLAC block is 65,535 samples.)
const MAX_MISSING_FRAMES: u64 = 2 * 65_535;

/// CRC-8 (polynomial 0x07) of a FLAC frame header.
fn crc8(b: &[u8]) -> u8 {
    let mut c = 0u8;
    for &x in b {
        c ^= x;
        for _ in 0..8 {
            c = if c & 0x80 != 0 {
                (c << 1) ^ 0x07
            } else {
                c << 1
            };
        }
    }
    c
}

/// Parses a FLAC frame header at `b[0..]`: (frame or sample number, block size in samples,
/// variable blocking) when the sync code, the coded fields and the header CRC-8 are valid.
fn frame_header(b: &[u8]) -> Option<(u64, u32, bool)> {
    if b.len() < 6 || b[0] != 0xFF || (b[1] & 0xFE) != 0xF8 {
        return None;
    }
    let variable = b[1] & 1 == 1;
    let bs_code = b[2] >> 4;
    let sr_code = b[2] & 0x0F;
    if bs_code == 0
        || sr_code == 0x0F
        || (b[3] >> 4) > 10
        || (b[3] >> 1) & 7 == 3
        || (b[3] >> 1) & 7 == 7
        || b[3] & 1 != 0
    {
        return None;
    }
    // UTF-8-style coded frame or sample number.
    let mut p = 4usize;
    let first = b[p];
    let (mut num, extra) = match first {
        0x00..=0x7F => (first as u64, 0),
        0xC0..=0xDF => ((first & 0x1F) as u64, 1),
        0xE0..=0xEF => ((first & 0x0F) as u64, 2),
        0xF0..=0xF7 => ((first & 0x07) as u64, 3),
        0xF8..=0xFB => ((first & 0x03) as u64, 4),
        0xFC..=0xFD => ((first & 0x01) as u64, 5),
        0xFE => (0, 6),
        _ => return None,
    };
    p += 1;
    for _ in 0..extra {
        let c = *b.get(p)?;
        if c & 0xC0 != 0x80 {
            return None;
        }
        num = (num << 6) | (c & 0x3F) as u64;
        p += 1;
    }
    let block = match bs_code {
        1 => 192,
        2..=5 => 576u32 << (bs_code - 2),
        6 => {
            p += 1;
            *b.get(p - 1)? as u32 + 1
        }
        7 => {
            p += 2;
            u16::from_be_bytes([*b.get(p - 2)?, *b.get(p - 1)?]) as u32 + 1
        }
        _ => 256u32 << (bs_code - 8),
    };
    p += match sr_code {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let crc = *b.get(p)?;
    (crc8(&b[..p]) == crc).then_some((num, block, variable))
}

/// The first sample of the frame whose header is at `b[0..]`. Fixed-blocking frames carry a
/// frame number, which counts blocks of STREAMINFO's maximum block size.
fn first_sample(b: &[u8], fixed_block: Option<u32>) -> Option<(u64, u32)> {
    let (num, block, variable) = frame_header(b)?;
    let first = if variable {
        num
    } else {
        num.checked_mul(u64::from(fixed_block.unwrap_or(block)))?
    };
    Some((first, block))
}

fn is_sync(b: &[u8], i: usize) -> bool {
    i + 1 < b.len() && b[i] == 0xFF && (b[i + 1] & 0xFE) == 0xF8
}

/// The offset in `bytes` of the frame that starts at sample `have`, searched backwards
/// within the bounded window.
fn find_frame(bytes: &[u8], have: u64, fixed_block: Option<u32>) -> Option<usize> {
    if bytes.len() < 6 {
        return None;
    }
    for i in (0..=bytes.len() - 6).rev() {
        if !is_sync(bytes, i) {
            continue;
        }
        if first_sample(&bytes[i..], fixed_block).is_some_and(|(first, _)| first == have) {
            return Some(i);
        }
    }
    None
}

/// Frames from `start` to the end of `bytes`, one after another: (offset, end, first sample,
/// block). Intermediate frames run to the next header that continues the sample count.
fn frames_from(
    bytes: &[u8],
    start: usize,
    have: u64,
    total: u64,
    fixed_block: Option<u32>,
) -> impl Iterator<Item = (usize, usize, u64, u32)> + '_ {
    let (mut pos, mut sample) = (start, have);
    std::iter::from_fn(move || {
        if sample >= total {
            return None;
        }
        let (first, block) = first_sample(bytes.get(pos..)?, fixed_block)?;
        if first != sample {
            return None;
        }
        let next = sample + u64::from(block);
        if next > total {
            return None;
        }
        let end = if next == total {
            bytes.len()
        } else {
            (pos + 2..bytes.len().saturating_sub(5)).find(|&j| {
                is_sync(bytes, j)
                    && first_sample(&bytes[j..], fixed_block).is_some_and(|(f, _)| f == next)
            })?
        };
        let frame = (pos, end, sample, block);
        sample = next;
        pos = end;
        Some(frame)
    })
}

fn read_tail(mut source: impl Read + Seek) -> std::io::Result<Vec<u8>> {
    let len = source.seek(SeekFrom::End(0))?;
    let size = len.min(TAIL_WINDOW);
    source.seek(SeekFrom::Start(len - size))?;
    let mut bytes = vec![0; size as usize];
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// STREAMINFO's maximum block size, from a FLAC track's codec extra data.
fn fixed_block(extra_data: &[u8]) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes([
        *extra_data.get(2)?,
        *extra_data.get(3)?,
    ])))
}

fn frame_crc_matches(bytes: &[u8]) -> bool {
    let mut crc = Crc16Ansi::new(0);
    crc.process_buf_bytes(bytes);
    crc.crc() == 0
}

/// A trailing tag has no FLAC length field. Locate the last possible frame footer within
/// STREAMINFO's size range, using the CRC-16 over the frame and footer.
fn last_frame_size(bytes: &[u8], min_size: usize, max_size: usize) -> Option<usize> {
    let mut crc = Crc16Ansi::new(0);
    let mut last = None;
    for (i, &byte) in bytes.iter().take(max_size).enumerate() {
        crc.process_byte(byte);
        if i + 1 >= min_size && crc.crc() == 0 {
            last = Some(i + 1);
        }
    }
    last
}

/// Appends a complete, contiguous FLAC tail through the caller's PCM conversion.
/// The caller rolls back any appended samples if recovery returns false.
pub(super) fn decode_tail(
    source: impl Read + Seek,
    decoder: &mut dyn AudioDecoder,
    track_id: u32,
    have: u64,
    total: u64,
    cancelled: impl Fn() -> bool,
    mut append: impl FnMut(GenericAudioBufferRef<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    if have >= total || total - have > MAX_MISSING_FRAMES {
        return Ok(false);
    }
    if cancelled() {
        anyhow::bail!("stopped");
    }
    let params = decoder.codec_params();
    let Some(info) = params.extra_data.as_deref().filter(|info| info.len() >= 10) else {
        return Ok(false);
    };
    let Some(max_block) = fixed_block(info).filter(|&block| block >= 16) else {
        return Ok(false);
    };
    let Some(channels) = params.channels.as_ref().map(|ch| ch.count()) else {
        return Ok(false);
    };
    // A zero size means STREAMINFO does not supply that frame size bound.
    let min_size = u32::from_be_bytes([0, info[4], info[5], info[6]]).max(10) as usize;
    let max_size = match u32::from_be_bytes([0, info[7], info[8], info[9]]) {
        0 => TAIL_WINDOW as usize,
        size => size as usize,
    };
    let Ok(bytes) = read_tail(source) else {
        return Ok(false);
    };
    let Some(start) = find_frame(&bytes, have, Some(max_block)) else {
        return Ok(false);
    };
    let mut recovered = have;
    for (pos, end, sample, block) in frames_from(&bytes, start, have, total, Some(max_block)) {
        if cancelled() {
            anyhow::bail!("stopped");
        }
        let assignment = bytes[pos + 3] >> 4;
        let frame_channels = if assignment < 8 {
            usize::from(assignment) + 1
        } else {
            2
        };
        if block > max_block || frame_channels != channels {
            return Ok(false);
        }
        let mut data = &bytes[pos..end];
        let next = sample + u64::from(block);
        if next == total {
            let Some(size) = last_frame_size(data, min_size, max_size) else {
                return Ok(false);
            };
            data = &data[..size];
        } else if data.len() < min_size || data.len() > max_size || !frame_crc_matches(data) {
            return Ok(false);
        }
        let Ok(pts) = Timestamp::try_from(sample) else {
            return Ok(false);
        };
        let packet = PacketRef::new(track_id, pts, Duration::from(block), data);
        match decoder.decode_ref(&packet) {
            Ok(decoded) if decoded.frames() == block as usize => {
                append(decoded)?;
                recovered = next;
            }
            _ => return Ok(false),
        }
    }
    Ok(recovered == total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed-blocking 44.1 kHz frame with one constant 16-bit subframe per channel.
    fn frame(n: u8, frames: u16, samples: &[i16]) -> Vec<u8> {
        let channels = (samples.len() as u8 - 1) << 4;
        let mut bytes = vec![0xFF, 0xF8, 0x79, channels | 0x08, n];
        bytes.extend_from_slice(&(frames - 1).to_be_bytes());
        bytes.push(crc8(&bytes));
        for sample in samples {
            bytes.push(0);
            bytes.extend_from_slice(&sample.to_be_bytes());
        }
        let mut crc = Crc16Ansi::new(0);
        crc.process_buf_bytes(&bytes);
        bytes.extend_from_slice(&crc.crc().to_be_bytes());
        bytes
    }

    fn flac(first: &[i16], last: &[i16]) -> Vec<u8> {
        let frame0 = frame(0, 4096, first);
        let frame1 = frame(1, 1000, last);
        assert_eq!(frame0.len(), frame1.len());
        let mut bytes = b"fLaC\x80\x00\x00\x22".to_vec();
        // STREAMINFO: fixed block size, encoded frame sizes, rate, channels, 16-bit PCM,
        // 5,096 sample frames and no MD5.
        bytes.extend_from_slice(&[
            0x10,
            0,
            0x10,
            0,
            0,
            0,
            frame0.len() as u8,
            0,
            0,
            frame0.len() as u8,
        ]);
        let packed = (44100u64 << 44) | ((first.len() as u64 - 1) << 41) | (15 << 36) | 5096;
        bytes.extend_from_slice(&packed.to_be_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend(frame0);
        bytes.extend(frame1);
        bytes
    }

    #[test]
    fn parses_frame_headers() {
        // Fixed blocking, block size code 0xC (4096), 44.1 kHz (code 9), stereo, 16 bit, frame 5.
        let mut h = vec![0xFF, 0xF8, 0xC9, 0x08, 0x05];
        h.push(crc8(&h));
        assert_eq!(frame_header(&h), Some((5, 4096, false)));
        h[5] ^= 1;
        assert_eq!(frame_header(&h), None);
        // Block size stored in 16 bits (code 7): 3154 samples, two-byte frame number 1470.
        let mut h = vec![0xFF, 0xF8, 0x79, 0x08, 0xD6, 0xBE, 0x0C, 0x51];
        h.push(crc8(&h));
        assert_eq!(frame_header(&h), Some((1470, 3154, false)));
    }

    #[test]
    fn finds_the_missing_last_frame_and_splits_frames_on_the_next_header() {
        // Three full frames followed by a short final frame.
        let mut bytes = vec![];
        let mut starts = vec![];
        for n in 0..4u8 {
            starts.push(bytes.len());
            bytes.extend(frame(n, if n == 3 { 1000 } else { 4096 }, &[34, 17]));
        }
        let fixed = Some(4096);
        let total = 3 * 4096 + 1000;
        // symphonia delivered frames 0..2: the frame at sample 12288 is missing.
        assert_eq!(find_frame(&bytes, 3 * 4096, fixed), Some(starts[3]));
        assert_eq!(
            frames_from(&bytes, starts[3], 3 * 4096, total, fixed).collect::<Vec<_>>(),
            vec![(starts[3], bytes.len(), 3 * 4096, 1000)]
        );
        // Two frames missing: both are returned, each ending at the next header.
        assert_eq!(find_frame(&bytes, 2 * 4096, fixed), Some(starts[2]));
        let two = frames_from(&bytes, starts[2], 2 * 4096, total, fixed).collect::<Vec<_>>();
        assert_eq!(
            two,
            vec![
                (starts[2], starts[3], 2 * 4096, 4096),
                (starts[3], bytes.len(), 3 * 4096, 1000)
            ]
        );
        // A sample that no frame starts at is not found.
        assert_eq!(find_frame(&bytes, 3 * 4096 + 7, fixed), None);
        // Nothing is decoded beyond STREAMINFO's total.
        assert_eq!(
            frames_from(&bytes, starts[2], 2 * 4096, 2 * 4096 + 10, fixed).count(),
            0
        );
    }

    #[test]
    fn reads_the_maximum_block_size_from_streaminfo() {
        assert_eq!(fixed_block(&[0x10, 0x00, 0x10, 0x00, 0, 0]), Some(4096));
        assert_eq!(fixed_block(&[0x10]), None);
    }

    #[test]
    fn recovers_the_short_frame_after_demuxing_stops_at_trailing_metadata() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("tail.flac");
        let file = path.to_str().unwrap();
        for channels in 1..=3 {
            let mut bytes = flac(&[14, 28, 42][..channels], &[1000, -2000, 3000][..channels]);
            let last_crc_byte = bytes.len() - 1;
            std::fs::write(&path, &bytes)?;
            let clean = super::super::decode_file(file)?;
            assert_eq!(clean.frames(), 5096);

            bytes.extend_from_slice(b"TAG");
            bytes.extend_from_slice(&[0; 125]);
            std::fs::write(&path, &bytes)?;
            let demux_only = super::super::decode_prefix(file, 1)?;
            assert_eq!(demux_only.frames(), 4096);
            let repaired = super::super::decode_file(file)?;
            assert_eq!(repaired.samples, clean.samples);

            let budget = crate::analysis::estimated_working_bytes(4500.0 / 44100.0, 44100);
            let error = super::super::decode_for_analysis(file, budget, || false)
                .err()
                .unwrap();
            assert!(error.is::<crate::analysis::AnalysisMemoryLimit>());

            bytes[last_crc_byte] ^= 1;
            std::fs::write(&path, &bytes)?;
            assert_eq!(super::super::decode_file(file)?.samples, demux_only.samples);
        }
        Ok(())
    }
}
