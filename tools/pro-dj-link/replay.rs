//! Opt-in offline replay of selected PRO DJ LINK packet formats.
//! Layout evidence: Deep Symmetry's public packet-capture analysis (see README).

use std::io::{self, BufRead, Read, Write};

const MAGIC: &[u8; 10] = b"Qspt1WmJOL";
const ANNOUNCE_LEN: usize = 0x36;
const BEAT_LEN: usize = 0x60;
const POSITION_LEN: usize = 0x3c;
const MAX_LINE: usize = 256;
const UNITY_PITCH: u32 = 0x10_0000;

#[derive(Debug, PartialEq)]
enum Event<'a> {
    Peer {
        name: &'a str,
        number: u8,
    },
    Beat {
        name: &'a str,
        number: u8,
        index: u8,
        track_bpm: f64,
        effective_bpm: f64,
        next_beat_ms: Option<f64>,
        next_bar_ms: Option<f64>,
    },
    Position {
        name: &'a str,
        number: u8,
        length_s: u32,
        playhead_ms: u32,
        pitch_percent: f64,
        effective_bpm: Option<f64>,
    },
}

fn device_name(bytes: &[u8]) -> Option<&str> {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = &bytes[..end];
    if bytes[end..].iter().any(|b| *b != 0) || !text.iter().all(|b| (b' '..=b'~').contains(b)) {
        return None;
    }
    let text = std::str::from_utf8(text).ok()?.trim();
    (!text.is_empty()).then_some(text)
}

fn tempo_adjusted_delay(normal_ms: u32, pitch: u32) -> Option<f64> {
    if normal_ms == u32::MAX || pitch == 0 {
        return None;
    }
    Some(f64::from(normal_ms) * f64::from(UNITY_PITCH) / f64::from(pitch))
}

fn decode(port: u16, payload: &[u8]) -> Option<Event<'_>> {
    if !payload.starts_with(MAGIC) {
        return None;
    }
    match (port, *payload.get(0x0a)?, payload.len()) {
        (50000, 0x06, ANNOUNCE_LEN) => {
            if payload[0x0b] != 0
                || payload[0x20..0x24] != [1, 2, 0, ANNOUNCE_LEN as u8]
                || payload[0x24] == 0
            {
                return None;
            }
            Some(Event::Peer {
                name: device_name(&payload[0x0c..0x20])?,
                number: payload[0x24],
            })
        }
        (50001, 0x28, BEAT_LEN) => {
            let number = payload[0x21];
            let index = payload[0x5c];
            if payload[0x1f..0x21] != [1, 0]
                || payload[0x22..0x24] != [0, (BEAT_LEN - 0x24) as u8]
                || number == 0
                || number != payload[0x5f]
                || !(1..=4).contains(&index)
            {
                return None;
            }
            let tempo = u16::from_be_bytes(payload[0x5a..0x5c].try_into().ok()?);
            let pitch = u32::from_be_bytes(payload[0x54..0x58].try_into().ok()?);
            if matches!(tempo, 0 | u16::MAX) || pitch > 2 * UNITY_PITCH {
                return None;
            }
            let track_bpm = f64::from(tempo) / 100.0;
            Some(Event::Beat {
                name: device_name(&payload[0x0b..0x1f])?,
                number,
                index,
                track_bpm,
                effective_bpm: track_bpm * f64::from(pitch) / f64::from(UNITY_PITCH),
                next_beat_ms: tempo_adjusted_delay(
                    u32::from_be_bytes(payload[0x24..0x28].try_into().ok()?), pitch,
                ),
                next_bar_ms: tempo_adjusted_delay(
                    u32::from_be_bytes(payload[0x2c..0x30].try_into().ok()?), pitch,
                ),
            })
        }
        (50001, 0x0b, POSITION_LEN) => {
            let number = payload[0x21];
            if payload[0x1f..0x21] != [2, 0]
                || payload[0x22..0x24] != [0, (POSITION_LEN - 0x24) as u8]
                || number == 0
            {
                return None;
            }
            let length_s = u32::from_be_bytes(payload[0x24..0x28].try_into().ok()?);
            let playhead_ms = u32::from_be_bytes(payload[0x28..0x2c].try_into().ok()?);
            // The documented length is rounded down to seconds, not rounded to nearest.
            if u64::from(playhead_ms) >= (u64::from(length_s) + 1) * 1000 {
                return None;
            }
            let pitch = i32::from_be_bytes(payload[0x2c..0x30].try_into().ok()?);
            let bpm = u32::from_be_bytes(payload[0x38..0x3c].try_into().ok()?);
            Some(Event::Position {
                name: device_name(&payload[0x0b..0x1f])?,
                number,
                length_s,
                playhead_ms,
                pitch_percent: f64::from(pitch) / 100.0,
                effective_bpm: (!matches!(bpm, 0 | u32::MAX)).then(|| f64::from(bpm) / 10.0),
            })
        }
        _ => None,
    }
}

fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_line<'a>(line: &[u8], payload: &'a mut [u8; BEAT_LEN]) -> Option<(u16, &'a [u8])> {
    let line = std::str::from_utf8(line).ok()?;
    let mut fields = line.split_ascii_whitespace();
    let port = fields.next()?.parse().ok()?;
    let hex = fields.next()?.as_bytes();
    if fields.next().is_some() || hex.len() > 2 * BEAT_LEN || hex.len() % 2 != 0 {
        return None;
    }
    for (pair, slot) in hex.chunks_exact(2).zip(payload.iter_mut()) {
        *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some((port, &payload[..hex.len() / 2]))
}

fn write_value(out: &mut impl Write, value: Option<f64>) -> io::Result<()> {
    match value {
        Some(value) => write!(out, "\t{value:.2}"),
        None => write!(out, "\t-"),
    }
}

fn replay(mut input: impl BufRead, mut out: impl Write, details: bool) -> io::Result<()> {
    let mut line = Vec::with_capacity(MAX_LINE + 1);
    let mut payload = [0; BEAT_LEN];
    let mut line_no = 0u64;
    loop {
        line.clear();
        if (&mut input)
            .take((MAX_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        line_no += 1;
        let error = |reason| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {line_no}: {reason}"),
            )
        };
        if line.len() > MAX_LINE {
            return Err(error("replay record exceeds 256 bytes"));
        }
        let (port, payload) = parse_line(&line, &mut payload)
            .ok_or_else(|| error("expected UDP destination port and contiguous hex payload"))?;
        match decode(port, payload) {
            Some(Event::Peer { name, number }) => writeln!(out, "peer\t{number}\t{name}")?,
            Some(Event::Beat {
                name,
                number,
                index,
                track_bpm,
                effective_bpm,
                next_beat_ms,
                next_bar_ms,
            }) => {
                write!(out, "beat\t{number}\t{name}\t{index}\t{track_bpm:.2}\t{effective_bpm:.2}")?;
                if details {
                    write_value(&mut out, next_beat_ms)?;
                    write_value(&mut out, next_bar_ms)?;
                }
                writeln!(out)?;
            }
            Some(Event::Position { name, number, length_s, playhead_ms, pitch_percent, effective_bpm }) if details => {
                write!(out, "position\t{number}\t{name}\t{length_s}\t{playhead_ms}\t{pitch_percent:+.2}")?;
                write_value(&mut out, effective_bpm)?;
                writeln!(out)?;
            }
            Some(Event::Position { .. }) | None => {}
        }
    }
}

fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let details = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("--replay-stdin") if args.next().is_none() => false,
        Some("--details-stdin") if args.next().is_none() => true,
        _ => {
            eprintln!("Usage: pro-dj-link-replay [--replay-stdin | --details-stdin] < replay.txt");
            return std::process::ExitCode::from(2);
        }
    };
    if let Err(error) = replay(io::stdin().lock(), io::stdout().lock(), details) {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announcement() -> [u8; ANNOUNCE_LEN] {
        let mut p = [0; ANNOUNCE_LEN];
        p[..10].copy_from_slice(MAGIC);
        p[0x0a] = 6;
        p[0x0c..0x14].copy_from_slice(b"TEST-CDJ");
        p[0x20..0x24].copy_from_slice(&[1, 2, 0, ANNOUNCE_LEN as u8]);
        p[0x24] = 6;
        p[0x35] = 1;
        p
    }

    fn beat() -> [u8; BEAT_LEN] {
        let mut p = [0; BEAT_LEN];
        p[..10].copy_from_slice(MAGIC);
        p[0x0a] = 0x28;
        p[0x0b..0x13].copy_from_slice(b"TEST-CDJ");
        p[0x1f] = 1;
        p[0x21] = 6;
        p[0x23] = 0x3c;
        p[0x54..0x58].copy_from_slice(&(UNITY_PITCH + UNITY_PITCH / 8).to_be_bytes());
        p[0x5a..0x5c].copy_from_slice(&12_800u16.to_be_bytes());
        p[0x5c] = 3;
        p[0x5f] = 6;
        p
    }

    fn row(port: u16, bytes: &[u8]) -> String {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!("{port} {hex}\n")
    }

    #[test]
    fn offline_replay_decodes_peer_and_pitch_adjusted_beat() {
        let mut out = Vec::new();
        let input = row(50000, &announcement()) + &row(50001, &beat());
        replay(input.as_bytes(), &mut out, false).unwrap();
        assert_eq!(
            out,
            b"peer\t6\tTEST-CDJ\nbeat\t6\tTEST-CDJ\t3\t128.00\t144.00\n"
        );
    }

    fn position() -> [u8; POSITION_LEN] {
        let mut p = [0; POSITION_LEN];
        p[..MAGIC.len()].copy_from_slice(MAGIC);
        p[0x0a] = 0x0b;
        p[0x0b..0x17].copy_from_slice(b"TEST-CDJ3000");
        p[0x1f..0x24].copy_from_slice(&[2, 0, 3, 0, (POSITION_LEN - 0x24) as u8]);
        p[0x24..0x28].copy_from_slice(&197u32.to_be_bytes());
        p[0x28..0x2c].copy_from_slice(&197_421u32.to_be_bytes());
        p[0x2c..0x30].copy_from_slice(&(-326i32).to_be_bytes());
        p[0x38..0x3c].copy_from_slice(&1202u32.to_be_bytes());
        p
    }

    #[test]
    fn detail_mode_reports_adjusted_timing_and_absolute_position() {
        let mut b = beat();
        b[0x24..0x28].copy_from_slice(&450u32.to_be_bytes());
        b[0x2c..0x30].copy_from_slice(&u32::MAX.to_be_bytes());
        let input = row(50001, &b) + &row(50001, &position());
        let mut out = Vec::new();
        replay(input.as_bytes(), &mut out, true).unwrap();
        assert_eq!(out, b"beat\t6\tTEST-CDJ\t3\t128.00\t144.00\t400.00\t-\nposition\t3\tTEST-CDJ3000\t197\t197421\t-3.26\t120.20\n");
        let mut legacy = Vec::new();
        replay(input.as_bytes(), &mut legacy, false).unwrap();
        assert_eq!(legacy, b"beat\t6\tTEST-CDJ\t3\t128.00\t144.00\n");
    }

    #[test]
    fn distinguishes_stopped_timing_and_unknown_position_tempo() {
        let mut b = beat();
        b[0x54..0x58].fill(0);
        let Some(Event::Beat { next_beat_ms, next_bar_ms, .. }) = decode(50001, &b) else {
            panic!("stopped pitch can still be represented");
        };
        assert_eq!((next_beat_ms, next_bar_ms), (None, None));
        let mut p = position();
        p[0x38..0x3c].fill(0xff);
        assert!(matches!(decode(50001, &p), Some(Event::Position { effective_bpm: None, .. })));
    }

    #[test]
    fn position_rejects_wrong_envelope_and_out_of_track_playhead() {
        let p = position();
        for n in 0..p.len() {
            assert_eq!(decode(50001, &p[..n]), None);
        }
        assert_eq!(decode(50000, &p), None);
        for (offset, value) in [(0x1f, 1), (0x20, 1), (0x21, 0), (0x23, 0)] {
            let mut bad = p;
            bad[offset] = value;
            assert_eq!(decode(50001, &bad), None);
        }
        let mut bad = p;
        bad[0x28..0x2c].copy_from_slice(&198_000u32.to_be_bytes());
        assert_eq!(decode(50001, &bad), None);
    }

    #[test]
    fn strict_port_type_magic_and_size() {
        let p = beat();
        for n in 0..p.len() {
            assert_eq!(decode(50001, &p[..n]), None);
        }
        let mut longer = p.to_vec();
        longer.push(0);
        assert_eq!(decode(50001, &longer), None);
        assert_eq!(decode(50000, &p), None);
        assert_eq!(decode(50002, &announcement()), None);
        for (offset, value) in [(0, 0), (10, 0x2a), (0x23, 0), (0x5f, 5)] {
            let mut bad = p;
            bad[offset] = value;
            assert_eq!(decode(50001, &bad), None);
        }
    }

    #[test]
    fn rejects_invalid_names_and_numeric_fields() {
        for (offset, value) in [(0x0d, 27), (0x15, b'A'), (0x54, 1), (0x5c, 5)] {
            let mut p = beat();
            p[offset] = value;
            assert_eq!(decode(50001, &p), None);
        }
        let mut p = beat();
        p[0x5a..0x5c].fill(0xff);
        assert_eq!(decode(50001, &p), None);
        let mut p = announcement();
        p[0x24] = 0;
        assert_eq!(decode(50000, &p), None);
    }

    #[test]
    fn invalid_input_is_bounded_and_unsupported_packet_ignored() {
        for input in [
            &b"50000 GG\n"[..],
            &b"50000 A\n"[..],
            &b"1 23 45\n"[..],
            &[b'x'; 4096],
        ] {
            assert_eq!(
                replay(input, io::sink(), false).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut out = Vec::new();
        replay(row(50002, &beat()).as_bytes(), &mut out, false).unwrap();
        assert!(out.is_empty());
    }
}
