//! Prove a frame count for classic, fixed-width RIFF/WAVE without trusting duration tags.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// Not a format validator: unsupported or inconsistent layouts go to the ordinary
/// decoder. Never read the payload, and restore position on this same file handle.
pub(super) fn frame_count(file: &mut File) -> io::Result<Option<u64>> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(None);
    }
    let result = inspect(file, meta.len());
    file.rewind()?;
    match result {
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        other => other,
    }
}

fn inspect(file: &mut File, file_end: u64) -> io::Result<Option<u64>> {
    let mut riff = [0; 12];
    file.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Ok(None);
    }
    let end = 8 + u64::from(le32(&riff[4..8]));
    if end > file_end {
        return Ok(None);
    }
    let mut pos = 12u64;
    let mut frame_bytes = None;
    // Seek across large metadata but bound work on malformed chunk chains.
    for _ in 0..256 {
        if pos + 8 > end {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(pos))?;
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let count = u64::from(le32(&chunk[4..]));
        let data_end = pos + 8 + count;
        if data_end > end {
            return Ok(None);
        }
        pos = data_end + count % 2;
        match &chunk[..4] {
            b"fmt " => {
                if count < 16 || frame_bytes.is_some() {
                    return Ok(None);
                }
                let mut fmt = [0; 16];
                file.read_exact(&mut fmt)?;
                let encoding = le16(&fmt[..2]);
                let channels = le16(&fmt[2..4]);
                let bits = le16(&fmt[14..]);
                let sample_rate = le32(&fmt[4..8]);
                if !matches!((encoding, bits), (1, 8 | 16 | 24 | 32) | (3, 32 | 64))
                    || !(1..=8).contains(&channels)
                    || sample_rate == 0
                {
                    return Ok(None);
                }
                let stride = u64::from(channels) * u64::from(bits / 8);
                // Require all header fields to agree with the physical frame size.
                if u64::from(le16(&fmt[12..14])) != stride
                    || u64::from(le32(&fmt[8..12])) != stride * u64::from(sample_rate)
                {
                    return Ok(None);
                }
                frame_bytes = Some(stride);
            }
            b"data" => {
                return Ok(frame_bytes
                    .filter(|stride| count % stride == 0)
                    .map(|stride| count / stride))
            }
            _ => {}
        }
    }
    Ok(None)
}

fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{decode_file, decode_prefix, decode_until, WHOLE_PCM_FRAMES};
    use std::{cell::Cell, io::Write};

    fn header(frames: u32) -> Vec<u8> {
        // Mono 8-bit, at 8 kHz. Include an odd-sized metadata chunk before data;
        // physical data length is one byte per frame, retained PCM is eight.
        let mut out = b"RIFF".to_vec();
        let padding = frames % 2;
        out.extend((46 + frames + padding).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend([1, 0, 1, 0]);
        out.extend(8000u32.to_le_bytes());
        out.extend(8000u32.to_le_bytes());
        out.extend([1, 0, 8, 0]);
        out.extend(b"JUNK");
        out.extend(1u32.to_le_bytes());
        out.extend([0, 0]);
        out.extend(b"data");
        out.extend(frames.to_le_bytes());
        assert_eq!(out.len(), 54);
        out
    }

    #[test]
    fn verified_oversized_pcm_wav_is_refused_before_packet_decode_but_prefix_works() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("sparse.wav");
        let requested = WHOLE_PCM_FRAMES as u32 + 1;
        let mut file = File::create(&wav).unwrap();
        file.write_all(&header(requested)).unwrap();
        file.set_len(54 + u64::from(requested + requested % 2))
            .unwrap();
        drop(file);
        let mut handle = File::open(&wav).unwrap();
        assert_eq!(
            frame_count(&mut handle).unwrap(),
            Some(u64::from(requested))
        );
        assert_eq!(handle.stream_position().unwrap(), 0);
        let cancelled_checks = Cell::new(0);
        let path = wav.to_str().unwrap();
        let failure = decode_until(path, || {
            let n = cancelled_checks.get();
            cancelled_checks.set(n + 1);
            n != 0 // Never take a decoder packet in this whole-track regression.
        });
        assert!(failure
            .err()
            .unwrap()
            .to_string()
            .contains("1 GiB decoded PCM limit"));
        assert_eq!(cancelled_checks.get(), 1);
        assert_eq!(decode_prefix(path, 1).unwrap().frames(), 8000);
    }

    #[test]
    fn oversized_wav_claim_without_payload_is_not_a_memory_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overstated.wav");
        let mut bytes = header(WHOLE_PCM_FRAMES as u32 + 1);
        bytes.resize(bytes.len() + 4096, 0);
        std::fs::write(&path, bytes).unwrap();
        let decoded = decode_file(path.to_str().unwrap()).unwrap();
        assert_eq!(decoded.frames(), 4096);
        assert!(decoded.truncated);
    }

    #[test]
    fn exact_pcm_header_requires_a_physical_and_consistent_data_chunk() {
        let dir = tempfile::tempdir().unwrap();
        for (case, mutation, size) in [
            ("exact", None, 54 + 4),
            ("absent_payload", None, 54),
            ("inconsistent_stride", Some((32, 2)), 54 + 4),
            ("compressed_encoding", Some((20, 2)), 54 + 4),
            ("unrecognized_container", Some((0, b'R' ^ 1)), 54 + 4),
        ] {
            let path = dir.path().join(case);
            let mut data = header(4);
            if let Some((at, value)) = mutation {
                data[at] = value;
            }
            data.resize(size, 0);
            std::fs::write(&path, data).unwrap();
            let mut file = File::open(path).unwrap();
            assert_eq!(
                frame_count(&mut file).unwrap(),
                (case == "exact").then_some(4),
                "{case}"
            );
            assert_eq!(file.stream_position().unwrap(), 0);
        }
    }
}
