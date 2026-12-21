//! Compare the shipped reader on the same public catalogues used for write-back.
//! Read pinned files as bytes only. No vendor process or live library is involved.
use super::{
    authenticate, distribution, file_digests, number, open_checked_snapshot, publish, read_library,
    trials::check_stop, SnapshotTimings,
};
use crate::importer::XmlNode;
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{fs, path::Path, time::Instant};

fn tree(nodes: &[XmlNode]) -> Vec<Value> {
    nodes
        .iter()
        .map(|n| json!([n.name, n.folder, n.track_keys, tree(&n.children)]))
        .collect()
}

fn read(db: &Connection, share: &Path, expected: usize) -> Result<(Value, Value)> {
    let start = Instant::now();
    let library = read_library(db, share)?;
    let elapsed = start.elapsed().as_micros();
    // The media paths in a published catalogue need not exist on a runner.
    ensure!(expected > 0 && expected == library.tracks.len() + library.not_local);
    let counts = json!({"read_us":elapsed,"local":library.tracks.len(),
        "unavailable":library.not_local,"playlist_roots":library.playlists.len()});
    let tracks: Vec<_> = library
        .tracks
        .iter()
        .map(|t| (&t.rb_id, &t.fingerprint, t.xt.cues.len()))
        .collect();
    // Keep identifiers and playlist entries in memory only.
    let result = json!([
        tracks,
        tree(&library.playlists),
        tree(&library.histories),
        library.not_local,
        library.tag_categories,
        library.smart_lists
    ]);
    Ok((counts, result))
}

fn measure(directory: &Path, name: &str, share: &Path) -> Result<Value> {
    let source = directory.join(name);
    ensure!(source.symlink_metadata()?.is_file());
    let verify = || -> Result<_> {
        for suffix in ["wal", "journal"] {
            let path = directory.join(format!("{name}-{suffix}"));
            ensure!(
                !path.try_exists()? || path.metadata()?.len() == 0,
                "expected a standalone published test catalogue"
            );
        }
        file_digests(directory, &[name])
    };
    let original = verify()?;
    let mut reference = None;
    let mut defaults = None;
    let mut series = Vec::new();
    let mut times = [Vec::new(), Vec::new()];
    for extra in [false, true, false, true, false, true] {
        check_stop()?;
        let copy = tempfile::tempdir()?;
        let path = copy.path().join("master.db");
        let start = Instant::now();
        let bytes = fs::copy(&source, &path)?;
        let copy_us = start.elapsed().as_micros();
        ensure!(file_digests(copy.path(), &["master.db"])? == original);
        let mut timing = SnapshotTimings::default();
        let db = open_checked_snapshot(&path, true, extra, Some(&mut timing))?;
        ensure!(db.is_readonly("main")?);
        let restored = number(&db, "PRAGMA cache_size")?;
        ensure!(*defaults.get_or_insert(restored) == restored);
        ensure!(timing.effective_cache == Some(if extra { -32768 } else { restored }));
        let total = number(
            &db,
            "SELECT count(*) FROM djmdContent WHERE rb_local_deleted=0 OR rb_local_deleted IS NULL",
        )?;
        check_stop()?;
        let (first, a) = read(&db, share, usize::try_from(total)?)?;
        check_stop()?;
        let (warm, b) = read(&db, share, usize::try_from(total)?)?;
        ensure!(a == b, "warm read changed the catalogue");
        ensure!(
            *reference.get_or_insert(a) == b,
            "trial changed the catalogue"
        );
        authenticate(&db)?;
        db.close().map_err(|(_, err)| err)?;
        ensure!(file_digests(copy.path(), &["master.db"])? == original);
        copy.close()?;
        times[usize::from(extra)].push(timing.integrity.as_micros());
        series.push(json!({"bytes":bytes,"rows":total,"first":first,"warm":warm,
            "copy_us":copy_us,"first_read_us":timing.first_read.as_micros(),
            "integrity_us":timing.integrity.as_micros(),"schema_us":timing.schema.as_micros(),
            "cache_size":timing.effective_cache,"restored_cache_size":restored}));
    }
    ensure!(verify()? == original);
    let [normal, large] = times;
    Ok(json!({"trials":series,"default":distribution(normal),"32_mib":distribution(large)}))
}

#[test]
#[ignore = "requires the two pinned public test catalogues"]
fn public_catalogue_reads() -> Result<()> {
    let root = |key| {
        std::env::var_os(key)
            .map(std::path::PathBuf::from)
            .context("missing fixture root")
    };
    let six = root("RECORDBOX_TEST_PYREKORDBOX")?.join(".testdata/rekordbox 6");
    let seven = root("RECORDBOX_TEST_RBOX")?.join(".testdata/RBv7/demo/rekordbox");
    let v6 = measure(&six, "master_locked.db", &six.join("backup/share"))?;
    let v7 = measure(&seven, "master.db", &seven.join("share"))?;
    check_stop()?;
    publish(
        "public-catalogues",
        json!({"v6":v6,"v7":v7,"sqlite":rusqlite::version()}),
    )
}
