//! Bounded, read-only PRO DJ LINK decoding shared by the follower and replay tool.
//! Wire evidence: https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html

pub(crate) const MAGIC: &[u8; 10] = b"Qspt1WmJOL";
pub(crate) const ANNOUNCE_LEN: usize = 0x36;
pub(crate) const BEAT_LEN: usize = 0x60;
pub(crate) const POSITION_LEN: usize = 0x3c;
pub(crate) const UNITY_PITCH: u32 = 0x10_0000;

#[derive(Debug, PartialEq)]
pub(crate) enum Event<'a> {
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

pub(crate) fn decode(port: u16, payload: &[u8]) -> Option<Event<'_>> {
    if !payload.starts_with(MAGIC) {
        return None;
    }
    match (port, *payload.get(0x0a)?, payload.len()) {
        (50000, 0x06, ANNOUNCE_LEN) => {
            // The CDJ-3000X broadcasts 01 03, older players use 01 02.
            // See KA_CDJ1/2 in github.com/key2/libdjlink/blob/main/tests/test_wire.c.
            // This is a peer observation only, never a source of tempo.
            if payload[0x0b] != 0
                || payload[0x20] != 1
                || !matches!(payload[0x21], 2 | 3)
                || payload[0x22..0x24] != [0, ANNOUNCE_LEN as u8]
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
                    u32::from_be_bytes(payload[0x24..0x28].try_into().ok()?),
                    pitch,
                ),
                next_bar_ms: tempo_adjusted_delay(
                    u32::from_be_bytes(payload[0x2c..0x30].try_into().ok()?),
                    pitch,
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
