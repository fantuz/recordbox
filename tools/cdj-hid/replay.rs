//! Offline original CDJ-2000 control report inspector. No USB stack or deck access.
use std::io::{self, BufRead, Read, Write};

const HEADER: &str = "recordbox-cdj2000-input-v1 08e4:014a";
const LIMIT: u64 = 270_000;
const MAX_REPORTS: usize = 128;

#[derive(Clone, Copy)]
enum Boundary {
    Payload,
    ZeroPrefixed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Sample {
    play: bool,
    cue: bool,
    touch: bool,
    jog_bytes: [u8; 2],
}

fn inspect(input: &[u8], boundary: Boundary) -> Option<Sample> {
    // The caller chooses framing explicitly. Never infer it from the first byte:
    // a quiet, unprefixed control report can also begin with zero.
    let bytes: &[u8; 20] = match (boundary, input) {
        (Boundary::Payload, bytes) => bytes.try_into().ok()?,
        (Boundary::ZeroPrefixed, [0, bytes @ ..]) => bytes.try_into().ok()?,
        _ => return None,
    };
    Some(Sample {
        play: bytes[0] & 0x80 != 0,
        cue: bytes[0] & 0x40 != 0,
        touch: bytes[7] & 0x20 != 0,
        jog_bytes: [bytes[14], bytes[15]],
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid original CDJ-2000 trace",
    )
}

fn replay(source: impl Read, mut output: impl Write, boundary: Boundary) -> io::Result<()> {
    let mut text = Vec::new();
    source.take(LIMIT + 1).read_to_end(&mut text)?;
    if text.len() as u64 > LIMIT || !text.ends_with(b"\n") {
        return Err(invalid());
    }
    let mut lines = text.lines();
    if lines.next().transpose()?.as_deref() != Some(HEADER) {
        return Err(invalid());
    }
    let mut last_time = 0;
    let mut last_sample = None;
    for (n, line) in lines.enumerate() {
        let line = line?;
        let (ms, hex) = line.split_once(' ').ok_or_else(invalid)?;
        if n >= MAX_REPORTS
            || ms.is_empty()
            || ms.len() > 4
            || !ms.bytes().all(|x| x.is_ascii_digit())
            || hex.len() > 2048
            || hex.is_empty()
            || hex.len() % 2 != 0
            || !hex
                .bytes()
                .all(|x| x.is_ascii_digit() || (b'a'..=b'f').contains(&x))
        {
            return Err(invalid());
        }
        let ms = ms.parse::<u32>().map_err(|_| invalid())?;
        if ms < last_time || ms >= 5_000 {
            return Err(invalid());
        }
        last_time = ms;
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("checked hex"))
            .collect();
        let Some(sample) = inspect(&bytes, boundary) else {
            writeln!(
                output,
                "{ms} ignored (length/prefix does not match selected framing)"
            )?;
            last_sample = None;
            continue;
        };
        if last_sample != Some(sample) {
            let state = if last_sample.is_some() {
                "change"
            } else {
                "baseline"
            };
            writeln!(
                output,
                "{ms} {state} play={} cue={} touch={} jog_raw={:02x}{:02x}",
                sample.play, sample.cue, sample.touch, sample.jog_bytes[0], sample.jog_bytes[1]
            )?;
        }
        last_sample = Some(sample);
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let boundary = match args.as_slice() {
        [flag] if flag == "--payload" => Boundary::Payload,
        [flag] if flag == "--zero-prefix" => Boundary::ZeroPrefixed,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "choose --payload or --zero-prefix explicitly; read probe trace from stdin",
            ))
        }
    };
    replay(io::stdin().lock(), io::stdout().lock(), boundary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_expected_model_layout_fields() {
        let mut packet = [0x00; 20];
        packet[0] = 0xc1;
        packet[7] = 0x20;
        packet[14..16].copy_from_slice(&[0x13, 0x54]);
        assert_eq!(
            inspect(&packet, Boundary::Payload),
            Some(Sample {
                play: true,
                cue: true,
                touch: true,
                jog_bytes: [0x13, 0x54],
            })
        );
        assert_eq!(inspect(&packet, Boundary::ZeroPrefixed), None);
        let mut framed = [0; 21];
        framed[1..].copy_from_slice(&packet);
        assert_eq!(
            inspect(&framed, Boundary::ZeroPrefixed),
            inspect(&packet, Boundary::Payload)
        );
        assert_eq!(inspect(&framed, Boundary::Payload), None);
        framed[0] = 1;
        assert_eq!(inspect(&framed, Boundary::ZeroPrefixed), None);
        assert_eq!(inspect(&packet[..18], Boundary::Payload), None);
    }

    #[test]
    fn repeated_reports_are_suppressed_and_wrong_shape_resets_baseline() {
        let off = "00".repeat(20);
        let play = format!("80{}", "00".repeat(19));
        let trace = format!("{HEADER}\n0 {off}\n5 {play}\n6 {play}\n7 00\n8 {off}\n");
        let mut out = Vec::new();
        replay(trace.as_bytes(), &mut out, Boundary::Payload).unwrap();
        let output = String::from_utf8(out).unwrap();
        assert_eq!(output.lines().count(), 4);
        assert!(output.contains("5 change play=true"));
        assert!(output.contains("7 ignored"));
        assert!(output.contains("8 baseline play=false"));
    }

    #[test]
    fn rejects_wrong_identity_or_malformed_trace() {
        for trace in [
            "recordbox-cdj2000-input-v1 08e4:0162\n".to_owned(),
            format!("{HEADER}\n0 abç\n"),
            format!("{HEADER}\n10 00\n9 00\n"),
            format!("{HEADER}\n5000 00\n"),
            format!("{HEADER}\n+0 00\n"),
            format!("{HEADER}\n0 00"),
            format!("{HEADER}\n{}", "1 00\n".repeat(129)),
        ] {
            assert!(replay(trace.as_bytes(), Vec::new(), Boundary::Payload).is_err());
        }
    }
}
