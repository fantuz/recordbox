//! A classic USB DAT/EXT pair can carry the finite beats, including microseconds.
//! Unknown revisions retain the existing DAT tempo-segment import and raw companions.

use super::{parse_ppth, pqt2_matches, pqtz_entries, FRACTIONAL_PQT2};
use crate::model::{BeatGrid, GridAnchor};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

// At 120 BPM this covers more than nine hours. Longer grids retain DAT import.
const MAX_RECORDS: usize = u16::MAX as usize;

/// Read only the media path and one grid section. Waveforms can dwarf the grid.
fn member(mut file: impl Read + Seek, tag: &[u8; 4], limit: usize) -> Option<(String, Vec<u8>)> {
    let len = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut header = [0; 12];
    file.read_exact(&mut header).ok()?;
    let number = |v: &[u8]| u64::from(u32::from_be_bytes(v.try_into().unwrap()));
    if &header[..4] != b"PMAI" || number(&header[4..8]) != 28 || number(&header[8..]) != len {
        return None;
    }
    let (mut media, mut grid) = (None, None);
    let mut offset = 28;
    for _ in 0..1024 {
        if offset == len { break; }
        if offset + 12 > len { return None; }
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut header).ok()?;
        let size = number(&header[8..]);
        if !(12..=size).contains(&number(&header[4..8])) || size > len - offset { return None; }
        let path = &header[..4] == b"PPTH";
        if path || header.starts_with(b"PQT") {
            if path && (media.is_some() || size > 65536) ||
                !path && (&header[..4] != tag || grid.is_some() || size > limit as u64) {
                return None;
            }
            let mut bytes = vec![0; size as usize];
            bytes[..12].copy_from_slice(&header);
            file.read_exact(&mut bytes[12..]).ok()?;
            if path {
                let recorded = parse_ppth(&bytes)?;
                if recorded.is_empty() { return None; }
                media = Some(recorded);
            } else {
                grid = Some(bytes);
            }
        }
        offset += size;
    }
    if offset != len { return None; }
    Some((media?, grid?))
}

/// Only the classic fractional layout has known sub-millisecond units. An
/// edited header-only mirror has no fractions, whichever revision wrote it.
pub(crate) fn read(dat: impl Read + Seek, ext: impl Read + Seek) -> Option<BeatGrid> {
    let (media, dat) = member(dat, b"PQTZ", 24 + MAX_RECORDS * 8)?;
    let (mirror_media, ext) = member(ext, b"PQT2", 56 + MAX_RECORDS * 2)?;
    if super::super::usb::path_key(&media) != super::super::usb::path_key(&mirror_media) ||
        dat.get(12..18)? != [0, 0, 0, 0, 0, 8] ||
        (ext.len() != 56 && ext.get(16..20)? != FRACTIONAL_PQT2.to_be_bytes()) {
        return None;
    }
    // Validate the untouched records before applying the offset. A nudge on
    // the fractional profile changes only those two bytes, leaving EXT intact.
    if !crate::rbimport::valid_pqtz_section(&dat) || !pqt2_matches(&dat, &ext) { return None; }
    let shift = i64::from(i16::from_be_bytes([dat[18], dat[19]]));
    let mut fractions = ext[56..].chunks_exact(2);
    let beats = pqtz_entries(&dat).into_iter().map(|(bar, bpm, ms)| {
        let effective = u32::try_from(i64::from(ms) + shift).ok()?;
        let fraction = fractions.next().map_or(0, |r| u16::from_be_bytes([r[0], r[1]]));
        Some(GridAnchor {
            time: (u64::from(effective) * 1000 + u64::from(fraction)) as f64 / 1e6,
            bpm: f64::from(bpm) / 100.0,
            beat: bar as u8,
        })
    }).collect::<Option<Vec<_>>>()?;
    Some(BeatGrid::from_listed(beats))
}

/// A cached native pair can retain original sections only as long as its actual
/// beat list agrees with the local one. Legacy segment grids keep their DAT check.
pub(crate) fn matches_source(dat: &Path, grid: &BeatGrid) -> bool {
    if !grid.has_listed_beats() {
        return crate::rbimport::read_pqtz_grid(dat).is_some_and(|g| crate::app::grids_match(&g, grid));
    }
    let regular = |p: &Path| {
        if !p.metadata().ok()?.is_file() { return None; }
        std::fs::File::open(p).ok()
    };
    let ext = dat.with_extension("EXT");
    if ext.metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        // A DAT alone can contain a finite list with real gaps. An existing
        // companion still has to pass the usual paired path and fractional checks.
        return crate::rbimport::read_pqtz_grid(dat).is_some_and(|g| crate::app::grids_match(&g, grid));
    }
    regular(dat).zip(regular(&ext))
        .and_then(|(dat, ext)| read(dat, ext)).is_some_and(|g| crate::app::grids_match(&g, grid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Result as IoResult};

    #[test]
    fn shifted_pairs_validate_raw_records_and_preserve_source_phrase_indices() {
        use crate::export::anlz;
        use crate::model::Beat;

        let path = anlz::ppth("/Contents/test.wav");
        for (start, shift, first_us) in [
            (100u32, 414i16, 514_999u64),
            (200, -166, 34_999),
            (166, -166, 999),
            (100, 0, 100_999),
        ] {
            let source: Vec<_> = (0..5).map(|index| Beat {
                index, beat: (index % 4 + 1) as u8, bpm: 120.,
                time: f64::from(start) / 1000. + index as f64 * 0.5,
            }).collect();
            let mut raw = anlz::pqtz(&source);
            let mut mirror = anlz::pqt2(&pqtz_entries(&raw), &[999; 5]);
            mirror[48..52].copy_from_slice(&5u32.to_be_bytes());
            raw[18..20].copy_from_slice(&shift.to_be_bytes());
            let dat = anlz::file(vec![path.clone(), raw.clone()]);
            let ext = anlz::file(vec![path.clone(), mirror]);
            let grid = read(Cursor::new(dat), Cursor::new(&ext)).unwrap();
            let beats = grid.beats(10.);
            assert_eq!(beats.len(), 5);
            assert!(crate::rbimport::pqtz_matches_all_beats(&raw, &beats));
            for (index, beat) in beats.iter().enumerate() {
                assert_eq!((beat.time * 1e6).round() as u64, first_us + index as u64 * 500_000);
            }
            if shift != 0 {
                // A checksum over already shifted times must never license the fractions.
                let wrong = anlz::pqt2(&pqtz_entries(&anlz::pqtz(&beats)), &[999; 5]);
                assert!(!pqt2_matches(&raw, &wrong));
            }
            if start == 100 {
                // -65,001 us cannot be clipped or dropped without moving all PSSI indices.
                raw[18..20].copy_from_slice(&(-166i16).to_be_bytes());
                let preroll = anlz::file(vec![path.clone(), raw]);
                assert!(read(Cursor::new(&preroll), Cursor::new(&ext)).is_none());
                assert!(crate::rbimport::parse_pqtz_grid(&preroll).is_none());
            }
        }
    }

    #[test]
    fn only_reads_the_path_and_grid_and_rejects_ambiguous_members() {
        struct CountingReader<'a>(Cursor<&'a [u8]>, usize);
        impl Read for CountingReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
                let n = self.0.read(buf)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for CountingReader<'_> {
            fn seek(&mut self, pos: SeekFrom) -> IoResult<u64> { self.0.seek(pos) }
        }
        let path = super::super::ppth("/Contents/test.wav");
        let raw = super::super::pqtz(&[crate::model::Beat { index: 0, time: 0.001234, bpm: 123.45, beat: 4 }]);
        let wave = super::super::section(b"PWV5", &[], &vec![0; 2 * 1024 * 1024]);
        let dat = super::super::file(vec![path.clone(), wave, raw.clone()]);
        let mut input = CountingReader(Cursor::new(&dat), 0);
        assert_eq!(member(&mut input, b"PQTZ", 128).unwrap().1, raw);
        assert!(input.1 < 256, "read {} bytes including section headers", input.1);
        assert!(member(Cursor::new(&dat), b"PQTZ", raw.len() - 1).is_none());
        let dup = super::super::file(vec![path, raw.clone(), raw]);
        assert!(member(Cursor::new(dup), b"PQTZ", 128).is_none());
    }
}
