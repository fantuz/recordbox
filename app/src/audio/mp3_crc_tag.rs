//! MP3 tag frames that symphonia 0.5 decoded as audio.
//!
//! An encoder with error protection on (LAME's `-p`) writes its Xing/Info or VBRI tag frame
//! with a CRC. The tag itself sits where it would without the CRC. symphonia 0.5.5 looked for
//! it two bytes later, found none and decoded the frame as audio: 1,152 near-silent frames (576
//! at 24 kHz and below) at the start of the track. symphonia 0.6 recognises the tag and skips
//! the frame, which would move everything after it, and the grids, cues and analyses placed on
//! 0.5.5's samples, earlier by one frame. `read_as_audio` finds such a frame so the decoder can
//! decode it as before.
//!
//! Only the frame that starts the stream is covered: 0.6 also drops CRC-protected tag frames in
//! the middle of a stream (joined files), which 0.5.5 decoded.

use std::io::{Read, Seek, SeekFrom};

/// symphonia's probe gives up after 1 MiB of bytes it does not recognise.
const PROBE_DEPTH: u64 = 1 << 20;

/// The longest Layer III frame (320 kbit/s at 32 kHz, or 160 kbit/s at 8 kHz, padded).
const MAX_FRAME: usize = 1441;

/// Length in bytes of the Layer III frame whose header starts `f`.
fn layer3_len(f: &[u8]) -> Option<usize> {
    const MPEG1: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const MPEG2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let &[0xFF, b1, b2, _, ..] = f else {
        return None;
    };
    let version = (b1 >> 3) & 3;
    if b1 & 0xE0 != 0xE0 || version == 1 || (b1 >> 1) & 3 != 1 {
        return None;
    }
    let (index, rate_index) = (usize::from(b2 >> 4), usize::from((b2 >> 2) & 3));
    if index == 0 || index == 15 || rate_index == 3 {
        return None;
    }
    let rate = [
        [11_025, 12_000, 8_000],
        [0, 0, 0],
        [22_050, 24_000, 16_000],
        [44_100, 48_000, 32_000],
    ][usize::from(version)][rate_index];
    let (kbps, scale) = if version == 3 {
        (MPEG1[index], 144_000)
    } else {
        (MPEG2[index], 72_000)
    };
    Some((scale * kbps / rate + u32::from((b2 >> 1) & 1)) as usize)
}

/// Whether `f`, a whole CRC-protected frame, holds a tag that symphonia 0.6 recognises and 0.5.5
/// did not.
fn hidden_from_0_5(f: &[u8]) -> bool {
    if f.len() < 40 || f[1] & 1 != 0 {
        return false;
    }
    let mpeg1 = f[1] & 0x08 != 0;
    let mono = f[3] >> 6 == 3;
    let side = match (mpeg1, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    let zero = |range: std::ops::Range<usize>| f[range].iter().all(|&b| b == 0);
    // The side information after the header and CRC is zero, then the tag follows.
    let info = matches!(&f[4 + side..8 + side], b"Xing" | b"Info") && zero(6..4 + side);
    let vbri = &f[36..40] == b"VBRI" && zero(6..36);
    // 0.5.5 found the tag only when the CRC bytes were zero as well.
    (info || vbri) && f[4..6] != [0, 0]
}

/// The CRC-protected tag frame that ends where `first_packet`, the first packet symphonia 0.6
/// delivered, starts in the file, when symphonia 0.5.5 would have decoded that frame as audio.
pub(super) fn read_as_audio(path: &str, first_packet: &[u8]) -> Option<Vec<u8>> {
    let key = first_packet.get(..first_packet.len().min(64))?;
    if key.len() < 8 {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    // Seek over leading ID3v2 tags (cover art can be large) rather than read them.
    let mut start = 0u64;
    for _ in 0..32 {
        let mut header = [0u8; 10];
        file.seek(SeekFrom::Start(start)).ok()?;
        if file.read_exact(&mut header).is_err() {
            break;
        }
        match crate::analysis::mp3_timebase::id3_span(&header) {
            Some(size) => start += size as u64,
            None => break,
        }
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut window = Vec::new();
    file.take(PROBE_DEPTH + 2 * MAX_FRAME as u64)
        .read_to_end(&mut window)
        .ok()?;
    let at = window.windows(key.len()).position(|w| w == key)?;
    (at.saturating_sub(MAX_FRAME)..at.saturating_sub(40)).find_map(|s| {
        let frame = &window[s..at];
        (layer3_len(frame) == Some(frame.len()) && hidden_from_0_5(frame)).then(|| frame.to_vec())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::decode_positions::{lame_mp3, signal};

    #[test]
    fn finds_only_a_crc_protected_tag_frame_that_0_5_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let pcm = signal(44_100, 2, 44_100);
        let first_audio = |b: &[u8]| {
            let len = layer3_len(b).unwrap();
            b[len..len + 100].to_vec()
        };
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_str().unwrap().to_string()
        };
        // LAME with error protection fills in the tag frame's CRC.
        let crc = lame_mp3(&pcm, 44_100, 2, false, true, true);
        assert_eq!(crc[1] & 1, 0);
        assert_ne!(crc[4..6], [0, 0]);
        let len = layer3_len(&crc).unwrap();
        let path = write("crc.mp3", &crc);
        assert_eq!(
            read_as_audio(&path, &first_audio(&crc)),
            Some(crc[..len].to_vec())
        );
        // Behind an ID3v2 tag too.
        let mut tagged = b"ID3\x03\x00\x00\x00\x00\x01\x00".to_vec();
        tagged.extend_from_slice(&[0; 128]);
        tagged.extend_from_slice(&crc);
        let path = write("id3.mp3", &tagged);
        assert_eq!(
            read_as_audio(&path, &first_audio(&crc)),
            Some(crc[..len].to_vec())
        );
        // A zero CRC field: 0.5 found the tag as well.
        let mut zero = crc.clone();
        zero[4..6].fill(0);
        let path = write("zero.mp3", &zero);
        assert_eq!(read_as_audio(&path, &first_audio(&zero)), None);
        // Without error protection both versions skip the tag frame.
        let plain = lame_mp3(&pcm, 44_100, 2, false, false, true);
        let path = write("plain.mp3", &plain);
        assert_eq!(read_as_audio(&path, &first_audio(&plain)), None);
        // Without a tag the first packet is the first frame: nothing precedes it.
        let untagged = lame_mp3(&pcm, 44_100, 2, false, true, false);
        let path = write("untagged.mp3", &untagged);
        assert_eq!(read_as_audio(&path, &untagged[..100]), None);
    }
}
