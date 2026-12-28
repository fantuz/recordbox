//! Exercise the classic catalog and its ANLZ references together on pinned public exports.
//! Tests copy only metadata and write exclusively into a temporary device directory.
use super::{anlz, pdb::Database, usb};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Exercise the original containers alongside the independently reconstructed
/// section digests in device_import. Only temporary copies receive header edits.
#[test]
#[ignore = "set RECORDBOX_TEST_ORACLES to the pinned rekordcrate checkout"]
fn public_dat_ext_pairs_survive_header_edits_and_catalogue_reload() -> Result<()> {
    use crate::model::Waveform;

    let root =
        PathBuf::from(std::env::var_os("RECORDBOX_TEST_ORACLES").context("missing fixture root")?)
            .join("data/complete_export/demo_tracks");
    let mut checked = 0;
    for (name, count, number) in [("P016/0000875E", 368, 1), ("P053/0001D21F", 257, 2)] {
        let path = format!("PIONEER/USBANLZ/{name}/ANLZ0000.DAT");
        let original = fs::read(root.join(&path))?;
        let mirror = fs::read(root.join(&path).with_extension("EXT"))?;
        let mut dat = original.clone();
        let offset = dat
            .windows(4)
            .position(|v| v == b"PQTZ")
            .context("missing PQTZ")?;
        let section = |bytes: &[u8], name: &str| {
            anlz::section_list(bytes)
                .into_iter()
                .find(|(tag, _)| tag == name)
                .unwrap()
                .1
        };
        let raw = section(&original, "PQTZ");
        let ext = section(&mirror, "PQT2");
        let rows = anlz::pqtz_entries(&raw);
        let fractions = anlz::pqt2_fractions(&ext);
        assert_eq!(rows.len(), count);
        assert_eq!(fractions.len(), count);
        assert_eq!(&dat[offset..offset + raw.len()], raw.as_slice());
        assert_eq!(&raw[18..20], &[0, 0]);
        let media = format!("Contents/Loopmasters/UnknownAlbum/Demo Track {number}.mp3");
        let mut library = usb::DeviceLibrary::default();
        library.tracks.insert(
            1,
            usb::DevTrack {
                id: 1,
                file_path: format!("/{media}"),
                analyze_path: format!("/{path}"),
                ..Default::default()
            },
        );
        for shift in [0i16, 414, -166, 0] {
            let tmp = tempfile::tempdir()?;
            let device = tmp.path().join("device");
            let file = device.join(&path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::create_dir_all(device.join(&media).parent().unwrap())?;
            fs::write(device.join(&media), b"placeholder")?;
            dat[offset + 18..offset + 20].copy_from_slice(&shift.to_be_bytes());
            fs::write(&file, &dat)?;
            fs::write(file.with_extension("EXT"), &mirror)?;
            let item = super::device_import::import_track(
                &device,
                &library,
                1,
                &tmp.path().join("music"),
                &tmp.path().join("data"),
                &tmp.path().join("art"),
            )?;
            let base = item.anlz_base.context("missing cached analysis")?;
            assert_eq!(fs::read(base.with_extension("DAT"))?, dat);
            assert_eq!(fs::read(base.with_extension("EXT"))?, mirror);
            assert_eq!(fs::read(&file)?, dat);
            assert_eq!(fs::read(file.with_extension("EXT"))?, mirror);
            if shift < 0 {
                // Both first beats are at 25 ms. A partial import would move
                // every PSSI position, even for phrases far into the track.
                assert!(item.grid.is_none());
                continue;
            }
            let path = tmp.path().join("library.db");
            let id = {
                let db = crate::db::Db::open(&path)?;
                let id = db.insert_track(&item.track)?;
                db.save_grid(id, &item.grid.context("missing imported beats")?)?;
                id
            };
            let db = crate::db::Db::open(&path)?;
            let saved = db.grid_checked(id)?.context("missing grid after reopen")?;
            let beats = saved.beats(200.);
            assert_eq!(beats.len(), count);
            assert!(crate::rbimport::pqtz_beat_indices_match(&file, &beats));
            let mut expected = Vec::with_capacity(count);
            for (index, &(bar, tempo, ms)) in rows.iter().enumerate() {
                let effective = ms + shift as u32;
                let us = u64::from(effective) * 1000 + u64::from(fractions[index]);
                let b = &beats[index];
                assert_eq!((b.index, u16::from(b.beat)), (index, bar));
                assert_eq!((b.bpm * 100.).round() as u16, tempo);
                assert_eq!((b.time * 1e6).round() as u64, us, "{name} beat {index}");
                expected.push((bar, tempo, effective));
            }
            let fresh = anlz::build("/copy.mp3", &beats, &Waveform::default(), &[], 0, 44100);
            let exported = section(&fresh.dat, "PQTZ");
            assert_eq!(&exported[18..20], &[0, 0]);
            assert_eq!(anlz::pqtz_entries(&exported), expected);
            assert_eq!(
                section(&fresh.ext, "PQT2"),
                anlz::pqt2(&expected, &fractions)
            );
            if shift == 0 {
                assert_eq!(exported, raw);
                assert_eq!(section(&fresh.ext, "PQT2"), ext);
            }
        }
        assert_eq!(dat, original);
        checked += count;
    }
    assert_eq!(checked, 625);
    eprintln!("Replayed 2 unique public pairs, {checked} rows each pass. +414 ms, preroll refusal and edit-to-zero verified.");
    Ok(())
}

fn files(root: &Path) -> Result<BTreeMap<PathBuf, [u8; 32]>> {
    let mut hashes = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root) {
        let entry = entry?;
        if entry.file_type().is_file() {
            let relative = entry.path().strip_prefix(root)?.to_owned();
            hashes.insert(relative, Sha256::digest(fs::read(entry.path())?).into());
        }
    }
    Ok(hashes)
}

fn track_references(lib: &usb::DeviceLibrary) -> BTreeMap<u32, (&str, &str, &str)> {
    lib.tracks
        .iter()
        .map(|(&id, track)| {
            (
                id,
                (
                    track.title.as_str(),
                    track.file_path.as_str(),
                    track.analyze_path.as_str(),
                ),
            )
        })
        .collect()
}

fn catalog_tables(root: &Path, file: &str) -> Result<BTreeSet<u32>> {
    let db = Database::parse(fs::read(root.join("PIONEER/rekordbox").join(file))?)?;
    Ok(db.tables.iter().map(|table| table.0).collect())
}

fn verify_fixture(
    checkout: &str,
    export: &str,
    tracks: usize,
    cues: usize,
    mixed: bool,
) -> Result<()> {
    let library = PathBuf::from(
        std::env::var_os(checkout)
            .with_context(|| format!("Set {checkout} to the fixture checkout"))?,
    )
    .join(export);
    let pioneer = library.join("PIONEER");
    let before = files(&pioneer)?;
    let device = tempfile::tempdir()?;
    let root = device.path();
    let copy = root.join("PIONEER");
    for relative in before.keys() {
        let target = copy.join(relative);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::copy(pioneer.join(relative), target)?;
    }

    assert_eq!(usb::has_onelibrary(root), mixed);
    assert_eq!(catalog_tables(root, "export.pdb")?, (0..20).collect());
    assert_eq!(catalog_tables(root, "exportExt.pdb")?, (0..9).collect());
    let read = usb::read_device(root)?;
    assert_eq!(read.tracks.len(), tracks);
    let mut beats = Vec::new();
    let mut cue_count = 0;
    for track in read.tracks.values() {
        let base = usb::anlz_base(&track.analyze_path).context("missing device analysis path")?;
        let base = root.join(base.trim_start_matches('/'));
        for extension in ["DAT", "EXT", "2EX"] {
            let bytes = fs::read(base.with_extension(extension))?;
            anlz::validate(&bytes).map_err(anyhow::Error::msg)?;
            let parts = anlz::section_list(&bytes);
            let path = parts
                .iter()
                .find(|(tag, _)| tag == "PPTH")
                .and_then(|(_, p)| anlz::parse_ppth(p));
            assert_eq!(path.as_deref(), Some(track.file_path.as_str()));
        }
        let dat = anlz::read_valid_section_list(&base.with_extension("DAT"));
        let ext = anlz::read_valid_section_list(&base.with_extension("EXT"));
        cue_count += anlz::parse_cues(&ext, &dat).len();
        if let Some((_, beatgrid)) = dat.iter().find(|(tag, _)| tag == "PQTZ") {
            let count = anlz::pqtz_entries(beatgrid).len();
            if count > 0 {
                beats.push(count);
            }
        }
    }
    beats.sort_unstable();
    assert_eq!(beats, [257, 368]);
    assert_eq!(cue_count, cues);

    let (&id, example) = read
        .tracks
        .first_key_value()
        .context("missing fixture track")?;
    let new_rating = (example.rating + 1) % 6;
    usb::change_device(root, |lib| {
        lib.tracks
            .get_mut(&id)
            .context("missing track on review")?
            .rating = new_rating;
        Ok(vec![])
    })?;
    let updated = usb::read_device(root)?;
    assert_eq!(updated.tracks[&id].rating, new_rating);
    assert_eq!(track_references(&updated), track_references(&read));
    let playlists = |lib: &usb::DeviceLibrary| {
        lib.nodes
            .iter()
            .map(|n| (n.id, n.parent, n.entries.clone()))
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(playlists(&read), playlists(&updated));
    assert_eq!(catalog_tables(root, "export.pdb")?, (0..20).collect());
    assert_eq!(catalog_tables(root, "exportExt.pdb")?, (0..9).collect());
    let mut untouched = before.clone();
    let mut after = files(&copy)?;
    for name in ["rekordbox/export.pdb", "rekordbox/exportExt.pdb"] {
        ensure!(
            untouched.remove(Path::new(name)).is_some(),
            "missing original {name}"
        );
        ensure!(
            after.remove(Path::new(name)).is_some(),
            "missing edited {name}"
        );
    }
    assert_eq!(
        after, untouched,
        "USB analysis, OneLibrary and player settings must survive a classic catalog edit"
    );
    assert_eq!(files(&pioneer)?, before);
    Ok(())
}

#[test]
#[ignore = "set RECORDBOX_TEST_PYREKORDBOX to the pinned public fixture checkout"]
fn classic_catalog_and_anlz_remain_linked_after_a_rating_edit() -> Result<()> {
    verify_fixture(
        "RECORDBOX_TEST_PYREKORDBOX",
        ".testdata/export",
        6,
        0,
        false,
    )
}

#[test]
#[ignore = "set RECORDBOX_TEST_RBOX to the pinned public fixture checkout"]
fn mixed_export_keeps_onelibrary_and_shared_anlz_intact() -> Result<()> {
    verify_fixture(
        "RECORDBOX_TEST_RBOX",
        ".testdata/RBv7/demo/export",
        2,
        6,
        true,
    )
}
