//! Read-only DVS input calibration from a user-supplied, stationary stereo PCM WAV.
//! This is a generic signal check. It does not decode a timecode format or drive decks.
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_SECONDS: u32 = 5;
const MAX_CHUNKS: usize = 128;

#[derive(Debug)]
struct Signal {
    rate: u32,
    truncated: bool,
    frames: Vec<[i16; 2]>,
}

#[derive(Debug)]
struct Levels {
    rate: u32,
    frames: usize,
    truncated: bool,
    rms: [f64; 2],
    peak: [f64; 2],
    dc: [f64; 2],
    rail: [usize; 2],
    hz: [f64; 2],
    correlation: Option<f64>,
    quadrature_persistence: Option<f64>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn u16le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn u32le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_wav(mut file: impl Read + Seek) -> io::Result<Signal> {
    let actual_size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err(invalid("Expected a little-endian RIFF/WAVE recording."));
    }
    let end = 8 + u64::from(u32le(&header[4..]));
    if !(12..=actual_size).contains(&end) {
        return Err(invalid("The WAV container is truncated."));
    }
    let mut rate = None;
    for _ in 0..MAX_CHUNKS {
        let mut chunk = [0; 8];
        let offset = file.stream_position()?;
        if end - offset < 8 {
            break;
        }
        file.read_exact(&mut chunk)?;
        let size = u32le(&chunk[4..]);
        let next = offset + 8 + u64::from(size) + u64::from(size % 2);
        if next > end {
            return Err(invalid("A WAV chunk exceeds its container."));
        }
        match &chunk[..4] {
            b"fmt " => {
                if rate.is_some() || size < 16 {
                    return Err(invalid("Invalid or repeated WAV format header."));
                }
                let mut fmt = [0; 16];
                file.read_exact(&mut fmt)?;
                if u16le(&fmt[2..]) != 2 {
                    return Err(invalid(
                        "Expected two distinct channels; save as stereo, not mono.",
                    ));
                }
                let hz = u32le(&fmt[4..]);
                if u16le(&fmt) != 1 || u16le(&fmt[12..]) != 4 || u16le(&fmt[14..]) != 16 {
                    return Err(invalid("Save as uncompressed stereo 16-bit PCM WAV."));
                }
                if !(8_000..=192_000).contains(&hz) || u32le(&fmt[8..]) != 4 * hz {
                    return Err(invalid(
                        "Invalid WAV sample rate or byte rate (expected 8–192 kHz).",
                    ));
                }
                rate = Some(hz);
            }
            b"data" => {
                let rate = rate.ok_or(invalid("Missing WAV format header before audio data."))?;
                if size % 4 != 0 {
                    return Err(invalid("WAV data does not contain whole stereo frames."));
                }
                let total = size / 4;
                if total < rate / 2 {
                    return Err(invalid(
                        "Record at least half a second of steady control signal.",
                    ));
                }
                let count = total.min(rate * MAX_SECONDS) as usize;
                let mut samples = vec![0; count * 4];
                file.read_exact(&mut samples)?;
                let frames = samples
                    .chunks_exact(4)
                    .map(|p| [u16le(p) as i16, u16le(&p[2..]) as i16])
                    .collect();
                return Ok(Signal {
                    rate,
                    truncated: total > count as u32,
                    frames,
                });
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(next))?;
    }
    Err(invalid("No WAV audio was found in the first 128 chunks."))
}

fn measure(signal: Signal) -> Levels {
    let frames = signal.frames.len();
    let mut result = Levels {
        rate: signal.rate,
        frames,
        truncated: signal.truncated,
        rms: [0.; 2],
        peak: [0.; 2],
        dc: [0.; 2],
        rail: [0; 2],
        hz: [0.; 2],
        correlation: None,
        quadrature_persistence: None,
    };
    let scale = 32768.;
    let mut sum = [0.; 2];
    for frame in &signal.frames {
        for ch in 0..2 {
            let x = f64::from(frame[ch]) / scale;
            sum[ch] += x;
            result.peak[ch] = result.peak[ch].max(x.abs());
            result.rail[ch] += usize::from(matches!(frame[ch], i16::MIN | i16::MAX));
        }
    }
    for ch in 0..2 {
        result.dc[ch] = sum[ch] / frames as f64;
    }
    let mut energy = [0.; 2];
    let mut crossings = [0; 2];
    // Signed-step consistency distinguishes a coherent spinning XY scope from
    // uncorrelated channels with deceptively low zero-lag correlation.
    let mut turn = 0.;
    let mut abs_turn = 0.;
    let mut cross = 0.;
    let mut previous: Option<[f64; 2]> = None;
    for frame in signal.frames {
        let xy = [
            f64::from(frame[0]) / scale - result.dc[0],
            f64::from(frame[1]) / scale - result.dc[1],
        ];
        for ch in 0..2 {
            energy[ch] += xy[ch] * xy[ch];
        }
        cross += xy[0] * xy[1];
        if let Some(p) = previous {
            for ch in 0..2 {
                crossings[ch] += usize::from(p[ch] <= 0. && xy[ch] > 0.);
            }
            let step = p[0] * xy[1] - p[1] * xy[0];
            turn += step;
            abs_turn += step.abs();
        }
        previous = Some(xy);
    }
    for ch in 0..2 {
        result.rms[ch] = (energy[ch] / frames as f64).sqrt();
        result.hz[ch] = crossings[ch] as f64 * f64::from(signal.rate) / (frames - 1) as f64;
    }
    if result.rms.iter().all(|r| *r >= 0.00316) {
        result.correlation = Some((cross / (energy[0] * energy[1]).sqrt()).clamp(-1., 1.));
        if abs_turn > 0. {
            result.quadrature_persistence = Some((turn / abs_turn).abs().min(1.));
        }
    }
    result
}

fn dbfs(x: f64) -> f64 {
    20. * x.max(0.000001).log10()
}

impl Levels {
    fn notes(&self) -> Vec<&'static str> {
        let mut notes = Vec::new();
        if self.rms.iter().all(|x| *x < 0.00316) {
            notes.push("Both channels are silent or below –50 dBFS RMS. Check the input route, recording level and source.");
        } else if self.rms.iter().any(|x| *x < 0.00316) {
            notes.push("One channel is silent or below –50 dBFS RMS. Check both RCA leads and the selected USB input pair.");
        } else {
            if (dbfs(self.rms[0]) - dbfs(self.rms[1])).abs() > 6. {
                notes.push(
                    "Left and right levels differ by more than 6 dB. Check routing and gain.",
                );
            }
            if self.correlation.is_some_and(|r| r.abs() >= 0.985) {
                notes.push("Channels are nearly identical or inverted. Check for mono, loopback or incorrectly routed input.");
            } else if self.correlation.is_some_and(|r| r.abs() <= 0.35)
                && self.quadrature_persistence.is_some_and(|r| r >= 0.90)
                && self.hz[0].min(self.hz[1]) >= 20.
                && (self.hz[0] - self.hz[1]).abs() <= self.hz[0].max(self.hz[1]) * 0.02
            {
                notes.push("A stable, quadrature-like stereo signal was observed. This does not identify or decode the timecode.");
            } else {
                notes.push("No stable quadrature-like stereo signal was observed. Retake the sample at steady speed, without music or effects.");
            }
        }
        if self.rail.iter().any(|x| *x > 0) {
            notes.push("One or both channels hit a digital rail. Check clipping and lower the recording gain.");
        }
        if self.dc.iter().any(|x| x.abs() >= 0.05) {
            notes.push("A channel has more than 5% DC offset. Check the input chain.");
        }
        notes
    }

    fn report(&self) -> String {
        let seconds = self.frames as f64 / f64::from(self.rate);
        let mut text = format!(
            "DVS audio input check: {seconds:.2} s of stereo PCM at {} Hz.\n",
            self.rate
        );
        if self.truncated {
            text.push_str("Only the first five seconds were checked.\n");
        }
        for (i, name) in ["Left", "Right"].into_iter().enumerate() {
            let _ = writeln!(text, "{name}: RMS {:.1} dBFS, peak {:.1} dBFS, DC {:+.1}%, {} rail hits, {:.0} rising crossings/s",
                dbfs(self.rms[i]), dbfs(self.peak[i]), self.dc[i] * 100., self.rail[i], self.hz[i]);
        }
        if let Some(r) = self.correlation {
            let _ = writeln!(text, "Stereo correlation: {r:+.3}.");
        }
        for note in self.notes() {
            let _ = writeln!(text, "• {note}");
        }
        text.push_str("Diagnostics only. No recording, timecode decoding, deck control or hardware qualification.\n");
        text
    }
}

pub fn inspect(path: &Path) -> io::Result<String> {
    if !path.metadata()?.is_file() {
        return Err(invalid("Select a regular WAV file."));
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Select a regular WAV file."));
    }
    let signal = read_wav(BufReader::new(file))?;
    Ok(measure(signal).report())
}

pub fn cli(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: recordbox --dvs-check FILE.wav",
        )
    };
    let path = args.next().ok_or_else(usage)?;
    if args.next().is_some() {
        return Err(usage());
    }
    print!("{}", inspect(Path::new(&path))?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{PI, TAU};
    use std::io::Cursor;

    fn wav(rate: u32, channels: u16, frames: &[[i16; 2]]) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0I\0fmt \x10\0\0\0".to_vec();
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * u32::from(channels) * 2).to_le_bytes());
        bytes.extend((channels * 2).to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((frames.len() as u32 * u32::from(channels) * 2).to_le_bytes());
        for frame in frames {
            for sample in &frame[..usize::from(channels)] {
                bytes.extend(sample.to_le_bytes());
            }
        }
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    fn tone(rate: u32, amplitude: [f64; 2], offset: [f64; 2], phase: f64) -> Vec<[i16; 2]> {
        (0..rate)
            .map(|i| {
                let t = TAU * f64::from(i) * 1000. / f64::from(rate);
                [
                    (t.sin() * amplitude[0] + offset[0]) as i16,
                    ((t + phase).sin() * amplitude[1] + offset[1]) as i16,
                ]
            })
            .collect()
    }

    fn has(level: &Levels, needle: &str) -> bool {
        level.notes().iter().any(|line| line.contains(needle))
    }
    fn check(bytes: Vec<u8>) -> Levels {
        measure(read_wav(Cursor::new(bytes)).unwrap())
    }

    #[test]
    fn detects_stationary_quadrature_in_both_orientations_and_at_different_rates() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for phase in [-PI / 2., PI / 2.] {
                let level = check(wav(rate, 2, &tone(rate, [10_000.; 2], [0.; 2], phase)));
                assert!(has(&level, "stable, quadrature-like"));
                assert!(level.correlation.unwrap().abs() < 0.01);
                assert!((level.hz[0] - 1000.).abs() < 2.);
                assert!(level.report().contains("No recording, timecode decoding"));
            }
        }
    }

    #[test]
    fn distinguishes_muted_cable_duplicated_or_inverted_mono_and_quiet_pair() {
        let rate = 48_000;
        for phase in [0., PI] {
            let level = check(wav(rate, 2, &tone(rate, [10_000.; 2], [0.; 2], phase)));
            assert!(has(&level, "nearly identical or inverted"));
        }
        assert!(has(
            &check(wav(rate, 2, &tone(rate, [0., 10_000.], [0.; 2], 0.))),
            "One channel"
        ));
        assert!(has(
            &check(wav(rate, 2, &tone(rate, [0.; 2], [0.; 2], 0.))),
            "Both channels"
        ));
    }

    #[test]
    fn flags_imbalance_clipping_and_dc_without_certifying_media() {
        let rate = 48_000;
        let level = check(wav(
            rate,
            2,
            &tone(rate, [40_000., 5_000.], [10_000., 0.], PI / 2.),
        ));
        for expected in ["differ by", "digital rail", "DC offset"] {
            assert!(has(&level, expected));
        }
    }

    #[test]
    fn refuses_unrelated_signals_and_same_carrier_with_variable_phase() {
        let rate = 48_000;
        let mut frames = tone(rate, [10_000.; 2], [0.; 2], 0.);
        for (i, frame) in frames.iter_mut().enumerate() {
            frame[1] = ((TAU * i as f64 * 1300. / f64::from(rate)).sin() * 10_000.) as i16;
        }
        assert!(has(&check(wav(rate, 2, &frames)), "No stable"));
        for (i, frame) in frames.iter_mut().enumerate() {
            let orientation = if i < rate as usize / 2 { 1. } else { -1. };
            frame[1] =
                ((TAU * i as f64 * 1000. / f64::from(rate)).cos() * orientation * 10_000.) as i16;
        }
        assert!(has(&check(wav(rate, 2, &frames)), "No stable"));
    }

    #[test]
    fn rejects_mono_truncated_short_and_non_pcm_wavs() {
        let frames = tone(8_000, [10_000.; 2], [0.; 2], 0.);
        let mut cut = wav(8_000, 2, &frames);
        cut.pop();
        assert!(read_wav(Cursor::new(cut))
            .unwrap_err()
            .to_string()
            .contains("truncated"));
        assert!(read_wav(Cursor::new(wav(8_000, 1, &frames)))
            .unwrap_err()
            .to_string()
            .contains("mono"));
        assert!(read_wav(Cursor::new(wav(8_000, 2, &frames[..80])))
            .unwrap_err()
            .to_string()
            .contains("half a second"));
        let mut float = wav(8_000, 2, &frames);
        float[30] = 3; // IEEE float, with an otherwise unchanged synthetic WAV header.
        assert!(read_wav(Cursor::new(float))
            .unwrap_err()
            .to_string()
            .contains("16-bit PCM"));
    }

    #[test]
    fn caps_reads_and_rejects_too_many_chunks_and_partial_frames() {
        let bytes = wav(8_000, 2, &vec![[0; 2]; 50_000]);
        let checked = check(bytes.clone());
        assert_eq!(checked.frames, 40_000);
        assert!(checked.truncated);
        let mut partial = bytes.clone();
        partial[50..54].copy_from_slice(&199_999u32.to_le_bytes());
        assert!(read_wav(Cursor::new(partial))
            .unwrap_err()
            .to_string()
            .contains("whole stereo frames"));
        let mut chunks = bytes[..12].to_vec();
        for _ in 0..MAX_CHUNKS {
            chunks.extend(b"JUNK\0\0\0\0");
        }
        chunks.extend_from_slice(&bytes[12..]);
        let size = (chunks.len() - 8) as u32;
        chunks[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(read_wav(Cursor::new(chunks))
            .unwrap_err()
            .to_string()
            .contains("128 chunks"));
    }
}
