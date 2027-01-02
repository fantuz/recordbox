//! Decoded positions pinned across decoder upgrades.
//!
//! Beatgrids, cues, loops and analysis caches are sample positions in the decoded audio. These
//! tests pin how many frames each decode path yields and where the audio starts for MP3 (both
//! clocks, gapless trimming, untagged files, CRC-protected frames and damaged frames) and how PCM
//! is scaled and downmixed, and where Ogg Vorbis starts, at the values symphonia 0.5.5 produced. A decoder upgrade that moves
//! any of them fails here instead of shifting users' grids.

use super::{decode_with_budget, DecodeLimit, Mp3Timeline};

/// Integer-only test signal (identical on every platform): silence for a quarter second, then
/// a quiet triangle with a loud square burst every half second, and a last burst 50 ms before
/// the end.
pub(super) fn signal(rate: u32, ch: u16, frames: usize) -> Vec<i16> {
    let rate = rate as usize;
    let onset = rate / 4;
    let last = frames - rate / 20;
    let square = |k: usize| {
        if (k / 50).is_multiple_of(2) {
            29_000
        } else {
            -29_000
        }
    };
    let mut out = Vec::with_capacity(frames * ch as usize);
    for i in 0..frames {
        let mut v = 0i32;
        if i >= onset {
            let p = (i % 200) as i32;
            v = if p < 100 {
                p * 32 - 1600
            } else {
                (200 - p) * 32 - 1600
            };
            let k = (i - onset) % (rate / 2);
            if k < 2000 {
                v += square(k);
            }
            if (last..last + 1000).contains(&i) {
                v += square(i - last);
            }
        }
        for c in 0..ch {
            let scaled = v * (4 - i32::from(c % 2)) / 4;
            out.push(scaled.clamp(-32_767, 32_767) as i16);
        }
    }
    out
}

/// An MP3 from the bundled LAME, with its Xing/Info and LAME tag unless `tag` is false, and
/// CRC-protected frames when `crc` is set.
pub(super) fn lame_mp3(
    pcm: &[i16],
    rate: u32,
    ch: u16,
    vbr: bool,
    crc: bool,
    tag: bool,
) -> Vec<u8> {
    use mp3lame_encoder::{
        Bitrate, Builder, FlushGap, InterleavedPcm, Mode, MonoPcm, Quality, VbrMode,
    };
    let mut b = Builder::new().unwrap();
    b.set_num_channels(ch as u8).unwrap();
    b.set_sample_rate(rate).unwrap();
    b.set_output_sample_rate(std::num::NonZeroU32::new(rate))
        .unwrap();
    b.set_mode(if ch == 1 {
        Mode::Mono
    } else {
        Mode::JointStereo
    })
    .unwrap();
    b.set_quality(Quality::NearBest).unwrap();
    if vbr {
        b.set_vbr_mode(VbrMode::Mtrh).unwrap();
        b.set_vbr_quality(Quality::SecondBest).unwrap();
    } else {
        b.set_vbr_mode(VbrMode::Off).unwrap();
        b.set_brate(if rate < 32_000 {
            Bitrate::Kbps64
        } else {
            Bitrate::Kbps256
        })
        .unwrap();
    }
    b.set_to_write_vbr_tag(tag).unwrap();
    if crc {
        // SAFETY: the builder owns a live LAME handle; this sets a flag before it is built.
        unsafe {
            mp3lame_encoder::ffi::lame_set_error_protection(b.as_ptr(), 1);
        }
    }
    let mut enc = b.build().unwrap();
    let mut out = Vec::new();
    // The encoder writes into the vector's spare capacity (LAME's worst case per call).
    for chunk in pcm.chunks(4096 * ch as usize) {
        out.reserve(chunk.len() * 5 / 4 + 7200);
        if ch == 1 {
            enc.encode_to_vec(MonoPcm(chunk), &mut out).unwrap();
        } else {
            enc.encode_to_vec(InterleavedPcm(chunk), &mut out).unwrap();
        }
    }
    out.reserve(7200);
    enc.flush_to_vec::<FlushGap>(&mut out).unwrap();
    if tag {
        let mut t = Vec::with_capacity(enc.lame_tag_size().max(1));
        enc.lame_tag_encode_to_vec(&mut t).unwrap();
        out[..t.len()].copy_from_slice(&t);
    }
    out
}

/// CRC-16 (ANSI polynomial, reflected, initial 0) as the LAME tag uses it.
pub(super) fn crc16_lame(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Byte offsets of the MPEG audio frames (no ID3 tag in these files).
fn frame_offsets(b: &[u8]) -> Vec<usize> {
    const BR1: [usize; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const BR2: [usize; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let mut at = 0;
    let mut out = Vec::new();
    while at + 4 <= b.len() && b[at] == 0xFF && b[at + 1] & 0xE0 == 0xE0 {
        let mpeg1 = b[at + 1] & 0x08 != 0;
        let rate = [[22_050, 24_000, 16_000], [44_100, 48_000, 32_000]][usize::from(mpeg1)]
            [usize::from((b[at + 2] >> 2) & 3)];
        let kbps = if mpeg1 { BR1 } else { BR2 }[usize::from(b[at + 2] >> 4)];
        let pad = usize::from((b[at + 2] >> 1) & 1);
        let len = if mpeg1 { 144 } else { 72 } * kbps * 1000 / rate + pad;
        out.push(at);
        at += len;
    }
    out
}

/// Make the frame at `at` undecodable but keep it a valid frame for the demuxer: main data
/// starts in this frame, the first granule's scale factors are longer than its part 2/3
/// length, and everything else is silence.
fn break_frame(b: &mut [u8], at: usize) {
    let mpeg1 = b[at + 1] & 0x08 != 0;
    assert!(mpeg1, "MPEG-1 only");
    let mono = b[at + 3] >> 6 == 3;
    let side = if mono { 17 } else { 32 };
    let start = at + if b[at + 1] & 1 == 0 { 6 } else { 4 };
    b[start..start + side].fill(0);
    // main_data_begin (9) + private bits (5 mono, 3 stereo) + scfsi (4 per channel), then the
    // first granule channel: part2_3_length (12), big_values (9), global_gain (8) and
    // scalefac_compress (4), which 15 makes 74 bits of scale factors.
    let bit = 9 + if mono { 5 + 4 } else { 3 + 8 } + 12 + 9 + 8;
    for k in 0..4 {
        let i = bit + k;
        b[start + i / 8] |= 0x80 >> (i % 8);
    }
}

struct Run {
    frames: usize,
    raw: usize,
    damaged: usize,
    onset: usize,
}

fn run(path: &str, timeline: Mp3Timeline, limit: DecodeLimit) -> Run {
    let d = decode_with_budget(path, timeline, || false, limit).unwrap();
    let onset = d
        .samples
        .chunks_exact(2)
        .position(|f| f[0].abs() > 0.1 || f[1].abs() > 0.1)
        .unwrap();
    Run {
        frames: d.frames(),
        raw: d.raw_frames,
        damaged: d.damaged,
        onset,
    }
}

#[test]
fn mp3_decoded_positions_stay_where_symphonia_0_5_5_put_them() {
    let dir = tempfile::tempdir().unwrap();
    let frames = 44_100 * 3 + 1234;
    let stereo = signal(44_100, 2, frames);
    let mono = signal(44_100, 1, frames);
    let half = signal(22_050, 2, frames / 2);
    let cbr = lame_mp3(&stereo, 44_100, 2, false, false, true);
    let crc = lame_mp3(&stereo, 44_100, 2, false, true, true);
    let mut files: Vec<(&str, Vec<u8>)> = vec![
        ("lame_cbr", cbr.clone()),
        ("lame_vbr", lame_mp3(&stereo, 44_100, 2, true, false, true)),
        ("lame_mono", lame_mp3(&mono, 44_100, 1, false, false, true)),
        ("lame_22k", lame_mp3(&half, 22_050, 2, false, false, true)),
        (
            "untagged",
            lame_mp3(&stereo, 44_100, 2, false, false, false),
        ),
        ("crc", crc.clone()),
        ("crc_vbr", lame_mp3(&stereo, 44_100, 2, true, true, true)),
    ];
    // A CRC-protected tag frame whose CRC field is filled in (LAME leaves it zero).
    let mut b = crc.clone();
    b[4..6].copy_from_slice(&[0x5A, 0xA5]);
    files.push(("crc_filled", b));
    // The LAME tag's own CRC written as zero.
    let tag_crc = 36 + 120 + 34;
    assert_eq!(
        u16::from_be_bytes([cbr[tag_crc], cbr[tag_crc + 1]]),
        crc16_lame(&cbr[..tag_crc])
    );
    let mut b = cbr.clone();
    b[tag_crc..tag_crc + 2].fill(0);
    files.push(("tag_crc0", b));
    // The same encode labelled as FFmpeg's: the legacy clock trims delay and padding.
    let mut lavc = cbr.clone();
    for i in 0..4000 {
        if &lavc[i..i + 4] == b"LAME" {
            lavc[i..i + 4].copy_from_slice(b"Lavc");
        }
    }
    let sum = crc16_lame(&lavc[..tag_crc]);
    lavc[tag_crc..tag_crc + 2].copy_from_slice(&sum.to_be_bytes());
    files.push(("lavc", lavc.clone()));
    // Damaged frames decode as silence of the packet's length: the first audio frame (inside
    // the encoder delay), one in the middle, and the first frame of the gapless file.
    let offsets = frame_offsets(&cbr);
    let mut b = cbr.clone();
    break_frame(&mut b, offsets[1]);
    break_frame(&mut b, offsets[offsets.len() / 2]);
    files.push(("damaged", b));
    let mut b = lavc.clone();
    break_frame(&mut b, offsets[1]);
    files.push(("damaged_lavc", b));
    let offsets = frame_offsets(&crc);
    let mut b = crc.clone();
    break_frame(&mut b, offsets[offsets.len() / 2]);
    files.push(("damaged_crc", b));

    // (name, legacy frames, raw frames, damaged, onset; rekordbox frames, onset; 1 s prefix frames)
    // The source has 133,534 frames and its first burst at frame 11,025. LAME's tag frame and
    // encoder delay (1,105 frames) and padding stay in the legacy clock, the rekordbox clock
    // adds a leading Info frame, untagged files lose their first 1,152 frames, the FFmpeg-labelled
    // file is trimmed to the source exactly, and symphonia 0.5.5 decoded the CRC-protected tag
    // frame as audio.
    let expected: &[(&str, [usize; 7])] = &[
        ("lame_cbr", [134784, 134784, 0, 12130, 135936, 13282, 44100]),
        ("lame_vbr", [134784, 134784, 0, 12130, 135936, 13282, 44100]),
        (
            "lame_mono",
            [134784, 134784, 0, 12130, 135936, 13282, 44100],
        ),
        ("lame_22k", [67968, 67968, 0, 6617, 68544, 7193, 22050]),
        ("untagged", [133632, 134784, 0, 10978, 134784, 12130, 44100]),
        ("crc", [135936, 135936, 0, 13282, 137088, 14434, 44100]),
        ("crc_vbr", [135936, 135936, 0, 13282, 137088, 14434, 44100]),
        (
            "crc_filled",
            [135936, 135936, 0, 13282, 137088, 14434, 44100],
        ),
        ("tag_crc0", [134784, 134784, 0, 12130, 135936, 13282, 44100]),
        ("lavc", [133534, 134784, 0, 11025, 135936, 13282, 44100]),
        ("damaged", [134784, 134784, 2, 12130, 135936, 13282, 44100]),
        (
            "damaged_lavc",
            [133534, 134784, 1, 11025, 135936, 13282, 44100],
        ),
        (
            "damaged_crc",
            [135936, 135936, 1, 13282, 137088, 14434, 44100],
        ),
    ];
    let mut actual = String::new();
    let mut ok = true;
    for (name, bytes) in &files {
        let path = dir.path().join(format!("{name}.mp3"));
        std::fs::write(&path, bytes).unwrap();
        let path = path.to_str().unwrap();
        let legacy = run(path, Mp3Timeline::Legacy, DecodeLimit::Whole);
        let rb = run(path, Mp3Timeline::Rekordbox, DecodeLimit::Whole);
        let prefix = run(path, Mp3Timeline::Legacy, DecodeLimit::Prefix(1));
        assert_eq!(rb.damaged, legacy.damaged, "{name}");
        let got = [
            legacy.frames,
            legacy.raw,
            legacy.damaged,
            legacy.onset,
            rb.frames,
            rb.onset,
            prefix.frames,
        ];
        actual += &format!("        (\"{name}\", {got:?}),\n");
        let want = expected.iter().find(|(n, _)| n == name).map(|(_, w)| *w);
        // Frame counts are exact; an onset may move by a few samples where a platform's LAME
        // rounds differently, never by a packet or an encoder delay.
        let matches = want.is_some_and(|w| {
            [0, 1, 2, 4, 6].iter().all(|&i| w[i] == got[i])
                && [3, 5].iter().all(|&i| w[i].abs_diff(got[i]) <= 4)
        });
        ok &= matches;
    }
    assert!(ok, "decoded positions changed; now:\n{actual}");
}

fn wav(channels: u16, bits: u16, float: bool, rate: u32, data: &[u8]) -> Vec<u8> {
    let block = channels * bits / 8;
    let mut b = b"RIFF".to_vec();
    b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&(if float { 3u16 } else { 1 }).to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    b.extend_from_slice(&block.to_le_bytes());
    b.extend_from_slice(&bits.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    b
}

fn aiff(channels: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    let frames = data.len() as u32 / u32::from(channels * bits / 8);
    let mut comm = channels.to_be_bytes().to_vec();
    comm.extend_from_slice(&frames.to_be_bytes());
    comm.extend_from_slice(&bits.to_be_bytes());
    // 44.1 kHz as an 80-bit extended float.
    comm.extend_from_slice(&[0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]);
    let mut body = b"AIFF".to_vec();
    body.extend_from_slice(b"COMM");
    body.extend_from_slice(&(comm.len() as u32).to_be_bytes());
    body.extend_from_slice(&comm);
    body.extend_from_slice(b"SSND");
    body.extend_from_slice(&(8 + data.len() as u32).to_be_bytes());
    body.extend_from_slice(&[0; 8]);
    body.extend_from_slice(data);
    let mut b = b"FORM".to_vec();
    b.extend_from_slice(&(body.len() as u32).to_be_bytes());
    b.extend(body);
    b
}

#[test]
fn pcm_scaling_and_downmix_stay_as_in_symphonia_0_5_5() {
    let dir = tempfile::tempdir().unwrap();
    let decode = |name: &str, bytes: Vec<u8>| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        super::decode_file(path.to_str().unwrap())
            .unwrap()
            .samples
            .clone()
    };
    // 16-bit, both byte orders: full scale is 32768.
    let s16: [i16; 8] = [0, 16_384, -16_384, 32_767, -32_768, 1, -1, 12_345];
    let want: Vec<f32> = s16.iter().map(|&v| f32::from(v) / 32_768.0).collect();
    let le: Vec<u8> = s16.iter().flat_map(|v| v.to_le_bytes()).collect();
    let be: Vec<u8> = s16.iter().flat_map(|v| v.to_be_bytes()).collect();
    assert_eq!(decode("s16.wav", wav(2, 16, false, 44_100, &le)), want);
    assert_eq!(decode("s16.aiff", aiff(2, 16, &be)), want);
    // 24-bit: full scale is 2^23.
    let s24: [i32; 6] = [0, 4_194_304, -4_194_304, 8_388_607, -8_388_608, 1];
    let want: Vec<f32> = s24.iter().map(|&v| v as f32 / 8_388_608.0).collect();
    let le: Vec<u8> = s24
        .iter()
        .flat_map(|v| v.to_le_bytes()[..3].to_vec())
        .collect();
    let be: Vec<u8> = s24
        .iter()
        .flat_map(|v| v.to_be_bytes()[1..].to_vec())
        .collect();
    assert_eq!(decode("s24.wav", wav(2, 24, false, 44_100, &le)), want);
    assert_eq!(decode("s24.aiff", aiff(2, 24, &be)), want);
    // Unsigned 8-bit: 128 is silence.
    let u8s: [u8; 4] = [128, 192, 64, 255];
    let want: Vec<f32> = u8s
        .iter()
        .map(|&v| (f32::from(v) - 128.0) / 128.0)
        .collect();
    assert_eq!(decode("u8.wav", wav(2, 8, false, 44_100, &u8s)), want);
    // 32-bit float passes through, bounded to +-4 and with non-finite samples silenced.
    let f: [f32; 6] = [0.25, -0.5, 5.0, -7.0, f32::NAN, 1.0];
    let le: Vec<u8> = f.iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(
        decode("f32.wav", wav(2, 32, true, 44_100, &le)),
        vec![0.25, -0.5, 4.0, -4.0, 0.0, 1.0]
    );
    // Six channels without a channel mask are laid out FL FR FC LFE RL RR, and the downmix
    // keeps centre and surrounds at -3 dB and leaves out the LFE, in WAV and in AIFF (where
    // newer symphonia calls more than three channels "discrete").
    let six: [i16; 6] = [3200, 6400, 9600, 12_800, 1600, 1920];
    let g = std::f32::consts::FRAC_1_SQRT_2;
    let weights = [
        (1.0, 0.0),
        (0.0, 1.0),
        (g, g),
        (0.0, 0.0),
        (g, 0.0),
        (0.0, g),
    ];
    let (mut l, mut r) = (0f32, 0f32);
    for (&v, (wl, wr)) in six.iter().zip(weights) {
        let v = f32::from(v) / 32_768.0;
        l += v * wl;
        r += v * wr;
    }
    let le: Vec<u8> = six.iter().flat_map(|v| v.to_le_bytes()).collect();
    let be: Vec<u8> = six.iter().flat_map(|v| v.to_be_bytes()).collect();
    assert_eq!(
        decode("six.wav", wav(6, 16, false, 44_100, &le)),
        vec![l, r]
    );
    assert_eq!(decode("six.aiff", aiff(6, 16, &be)), vec![l, r]);
    // Three AIFF channels are FL FR FC.
    let three: [i16; 3] = [3200, 6400, 9600];
    let c = f32::from(three[2]) / 32_768.0;
    let (l, r) = (
        f32::from(three[0]) / 32_768.0 + c * g,
        f32::from(three[1]) / 32_768.0 + c * g,
    );
    let be: Vec<u8> = three.iter().flat_map(|v| v.to_be_bytes()).collect();
    assert_eq!(decode("three.aiff", aiff(3, 16, &be)), vec![l, r]);
}

#[test]
fn vorbis_starts_where_symphonia_0_5_5_started_it() {
    // A 441 Hz square wave at half scale from 0.1 s (frame 4,410) to 0.5 s, mono 44.1 kHz,
    // encoded by FFmpeg 6.1 with libvorbis at quality 0.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("square.ogg");
    std::fs::write(&path, include_bytes!("testdata/square-441hz-mono.ogg")).unwrap();
    let path = path.to_str().unwrap();
    for timeline in [Mp3Timeline::Legacy, Mp3Timeline::Rekordbox] {
        let got = run(path, timeline, DecodeLimit::Whole);
        assert_eq!((got.frames, got.raw, got.damaged), (22_144, 22_144, 0));
        assert!(got.onset.abs_diff(4409) <= 4, "onset {}", got.onset);
    }
    assert_eq!(
        run(path, Mp3Timeline::Legacy, DecodeLimit::Prefix(1)).frames,
        22_144
    );
}
