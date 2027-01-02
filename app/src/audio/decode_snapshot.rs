//! Decoder snapshot probe for dependency upgrades (`--ignored`).
//!
//! Beatgrids, cues and analysis caches are positions in the decoded PCM, so a decoder upgrade
//! must keep every file's decoded length, start offset and samples. Decode each file in
//! `RECORDBOX_DECODE_SNAPSHOT` (paths separated by `|`, or a directory) through the app's own
//! decode paths and write one line per file and path to `$RECORDBOX_DECODE_SNAPSHOT_OUT/snapshot.tsv`,
//! with the PCM of each decode beside it (`<file>.<path>.f32`, interleaved stereo, native endian).
//! Run it on the old and the new build and compare the two directories.
//!
//! With `RECORDBOX_DECODE_SNAPSHOT_LAME` set to a directory, it first writes LAME-tagged MP3s
//! (including CRC-protected ones) there, since FFmpeg writes its own encoder tag.

use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};

use super::decode_positions::{crc16_lame, lame_mp3};
use super::{decode_reference, decode_with_budget, mp3_timing_class, DecodeLimit, Mp3Timeline};

/// -80 dBFS: quieter samples count as silence when finding where the audio starts.
const SILENCE: f32 = 1e-4;

fn fnv1a(samples: &[f32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for s in samples {
        for b in s.to_bits().to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn paths(spec: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for part in spec.split('|').filter(|s| !s.is_empty()) {
        let p = PathBuf::from(part);
        if p.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&p)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            out.extend(files);
        } else {
            out.push(p);
        }
    }
    out
}

/// 16-bit PCM WAV with a plain 44-byte header (the generator's own masters).
fn read_master(path: &Path) -> (u32, u16, Vec<i16>) {
    let mut b = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .read_to_end(&mut b)
        .unwrap();
    let ch = u16::from_le_bytes([b[22], b[23]]);
    let rate = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
    let pcm = b[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    (rate, ch, pcm)
}

fn write_lame(path: &Path, master: &Path, vbr: bool, crc: bool) {
    let (rate, ch, pcm) = read_master(master);
    std::fs::write(path, lame_mp3(&pcm, rate, ch, vbr, crc, true)).unwrap();
}

fn generate_lame(dir: &Path, masters: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let s44 = masters.join("s44.wav");
    let m44 = masters.join("m44.wav");
    let s22 = masters.join("s22.wav");
    write_lame(&dir.join("mp3_lame_cbr256.mp3"), &s44, false, false);
    write_lame(&dir.join("mp3_lame_vbr.mp3"), &s44, true, false);
    write_lame(&dir.join("mp3_lame_mono.mp3"), &m44, false, false);
    write_lame(&dir.join("mp3_lame_22k.mp3"), &s22, false, false);
    write_lame(&dir.join("mp3_lame_crc_cbr.mp3"), &s44, false, true);
    write_lame(&dir.join("mp3_lame_crc_vbr.mp3"), &s44, true, true);
    // A CRC-protected tag frame whose CRC field is filled in (LAME leaves it zero).
    let mut b = std::fs::read(dir.join("mp3_lame_crc_cbr.mp3")).unwrap();
    assert_eq!(b[1] & 1, 0, "protected frame");
    b[4] = 0x5A;
    b[5] = 0xA5;
    std::fs::write(dir.join("mp3_lame_crc_filled.mp3"), &b).unwrap();
    // A LAME tag whose own CRC is written as zero.
    let mut b = std::fs::read(dir.join("mp3_lame_cbr256.mp3")).unwrap();
    let side = 32;
    let tag = 4 + side;
    assert!(&b[tag..tag + 4] == b"Info" || &b[tag..tag + 4] == b"Xing");
    // MPEG-1 stereo: the Xing tag (120 bytes with TOC and quality) at 36, the 36-byte LAME
    // extension after it, ending with the CRC of the frame's first 190 bytes.
    let crc_at = tag + 120 + 34;
    assert_eq!(
        u16::from_be_bytes([b[crc_at], b[crc_at + 1]]),
        crc16_lame(&b[..190])
    );
    b[crc_at] = 0;
    b[crc_at + 1] = 0;
    std::fs::write(dir.join("mp3_lame_tagcrc0.mp3"), &b).unwrap();
    // The same file labelled as an FFmpeg encode (gapless trimming in the legacy clock).
    let mut b = std::fs::read(dir.join("mp3_lame_cbr256.mp3")).unwrap();
    let limit = 4000.min(b.len());
    for i in 0..limit - 4 {
        if &b[i..i + 4] == b"LAME" {
            b[i..i + 4].copy_from_slice(b"Lavc");
        }
    }
    let crc = crc16_lame(&b[..190]);
    b[190..192].copy_from_slice(&crc.to_be_bytes());
    std::fs::write(dir.join("mp3_lavc_tagged.mp3"), &b).unwrap();
}

#[test]
#[ignore]
fn decode_snapshot() {
    let Ok(out) = std::env::var("RECORDBOX_DECODE_SNAPSHOT_OUT") else {
        return;
    };
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out).unwrap();
    if let Ok(lame) = std::env::var("RECORDBOX_DECODE_SNAPSHOT_LAME") {
        let masters = std::env::var("RECORDBOX_DECODE_SNAPSHOT_MASTERS").unwrap();
        generate_lame(Path::new(&lame), Path::new(&masters));
    }
    let spec = std::env::var("RECORDBOX_DECODE_SNAPSHOT").unwrap_or_default();
    let mut tsv = String::from(
        "file\tpath\tresult\tsr\tframes\traw_frames\tdamaged\ttruncated\tfirst_sound\tfnv\textra\n",
    );
    for p in paths(&spec) {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let path = p.to_str().unwrap();
        let modes: [(&str, Mp3Timeline, DecodeLimit); 5] = [
            ("legacy", Mp3Timeline::Legacy, DecodeLimit::Whole),
            ("rekordbox", Mp3Timeline::Rekordbox, DecodeLimit::Whole),
            ("prefix2s", Mp3Timeline::Legacy, DecodeLimit::Prefix(2)),
            ("optional", Mp3Timeline::Legacy, DecodeLimit::Optional(600)),
            (
                "analysis",
                Mp3Timeline::Legacy,
                DecodeLimit::Analysis(1 << 32),
            ),
        ];
        for (mode, timeline, limit) in modes {
            let extra = match mode {
                "legacy" | "rekordbox" if super::is_mp3(path) => {
                    match decode_reference(path, timeline) {
                        Ok((_, skip, lead)) => {
                            format!("class={:?} skip={skip} lead={lead}", mp3_timing_class(path))
                        }
                        Err(e) => format!("reference error: {e}"),
                    }
                }
                _ => String::new(),
            };
            match decode_with_budget(path, timeline, || false, limit) {
                Ok(d) => {
                    let first = d
                        .samples
                        .chunks_exact(2)
                        .position(|f| f[0].abs() > SILENCE || f[1].abs() > SILENCE)
                        .map_or(-1, |i| i as i64);
                    let _ = writeln!(
                        tsv,
                        "{name}\t{mode}\tok\t{}\t{}\t{}\t{}\t{}\t{first}\t{:016x}\t{extra}",
                        d.sr,
                        d.frames(),
                        d.raw_frames,
                        d.damaged,
                        d.truncated,
                        fnv1a(&d.samples)
                    );
                    let mut f =
                        std::fs::File::create(out.join(format!("{name}.{mode}.f32"))).unwrap();
                    let bytes: Vec<u8> = d.samples.iter().flat_map(|s| s.to_ne_bytes()).collect();
                    f.write_all(&bytes).unwrap();
                }
                Err(e) => {
                    let msg = e.to_string().replace(['\t', '\n'], " ");
                    let _ = writeln!(tsv, "{name}\t{mode}\terr: {msg}\t\t\t\t\t\t\t\t{extra}");
                }
            }
        }
        let probe = crate::stem_export::probe_source(path, 0)
            .map_or("none".to_string(), |i| format!("{i:?}"));
        let _ = writeln!(tsv, "{name}\tprobe_source\t{probe}\t\t\t\t\t\t\t\t");
    }
    std::fs::write(out.join("snapshot.tsv"), tsv).unwrap();
}
