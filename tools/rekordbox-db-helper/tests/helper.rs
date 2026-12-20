//! End-to-end checks on a generated, encrypted library shaped like rekordbox's.

use rekordbox_db_helper as h;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};

// The real CLI checks for other library processes, including other helper instances.
static CLI: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A small encrypted WAL-mode library with the flag-index pattern of a real `master.db`:
/// `contentFile` has separate single-column indexes on `ContentID` and on a flag that is
/// the same for every row.
fn fixture(dir: &Path, audio_root: &Path) -> PathBuf {
    let path = dir.join("master.db");
    let c = Connection::open(&path).unwrap();
    c.pragma_update(None, "key", h::MASTER_DB_KEY).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE djmdArtist (ID VARCHAR(255) PRIMARY KEY, Name VARCHAR(255));
         CREATE TABLE djmdContent (ID VARCHAR(255) PRIMARY KEY, FolderPath VARCHAR(255), Title VARCHAR(255),
             ArtistID VARCHAR(255), ServiceID INTEGER DEFAULT 0, rb_local_deleted TINYINT(1) DEFAULT 0);
         CREATE INDEX djmd_content_rb_local_deleted ON djmdContent(rb_local_deleted);
         CREATE INDEX djmd_content__artist_i_d ON djmdContent(ArtistID);
         CREATE TABLE contentFile (ID VARCHAR(255) PRIMARY KEY, ContentID VARCHAR(255), Path VARCHAR(255),
             rb_local_deleted TINYINT(1) DEFAULT 0);
         CREATE INDEX content_file__content_i_d ON contentFile(ContentID);
         CREATE INDEX content_file_rb_local_deleted ON contentFile(rb_local_deleted);",
    )
    .unwrap();
    let tx = c.unchecked_transaction().unwrap();
    for a in 0..200 {
        tx.execute(
            "INSERT INTO djmdArtist VALUES (?1, ?2)",
            (format!("a{a}"), format!("Artist {a}")),
        )
        .unwrap();
    }
    for i in 0..2000 {
        let folder = match i % 4 {
            0 => audio_root
                .join(format!("t{i}.mp3"))
                .to_string_lossy()
                .replace('\\', "/"),
            1 => format!("Q:/old drive/t{i}.mp3"),
            2 => format!("/contents_1/unknownartist/unknownalbum/t{i}.mp3"),
            _ => audio_root
                .join(format!("gone{i}.mp3"))
                .to_string_lossy()
                .replace('\\', "/"),
        };
        let service = if i % 4 == 2 { 2 } else { 0 };
        tx.execute(
            "INSERT INTO djmdContent (ID, FolderPath, Title, ArtistID, ServiceID) VALUES (?1, ?2, ?3, ?4, ?5)",
            (i.to_string(), folder, format!("Track {i}"), format!("a{}", i % 200), service),
        )
        .unwrap();
        for f in 0..4 {
            tx.execute(
                "INSERT INTO contentFile (ID, ContentID, Path) VALUES (?1, ?2, ?3)",
                (
                    format!("{i}-{f}"),
                    i.to_string(),
                    format!("/PIONEER/USBANLZ/{i}/ANLZ000{f}.DAT"),
                ),
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
    // Leave free pages behind, as a long-lived library does.
    c.execute_batch("CREATE TABLE scratch AS SELECT * FROM contentFile; DROP TABLE scratch;")
        .unwrap();
    drop(c);
    for s in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{s}", path.display()));
        if p.exists() {
            fs::remove_file(p).unwrap();
        }
    }
    path
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("rekordbox");
    let audio = tmp.path().join("Music");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&audio).unwrap();
    let db = fixture(&lib, &audio);
    (tmp, db, audio)
}

fn opts() -> h::Options {
    h::Options {
        skip_process_check: true,
        ..Default::default()
    }
}

/// Adds the columns, tables and indexes that `--profile targeted` describes, shaped as in
/// rekordbox 7.3.0: `contentCue.ID` holds the track's `UUID`.
fn add_targeted_schema(db: &Path) {
    let c = Connection::open(db).unwrap();
    c.pragma_update(None, "key", h::MASTER_DB_KEY).unwrap();
    c.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN UUID VARCHAR(255);
         UPDATE djmdContent SET UUID = 'u' || ID;
         CREATE INDEX djmd_content__u_u_i_d ON djmdContent(UUID);
         ALTER TABLE contentFile ADD COLUMN rb_in_progress TINYINT(1) DEFAULT 0;
         ALTER TABLE contentFile ADD COLUMN rb_local_file_status INTEGER DEFAULT 0;
         ALTER TABLE contentFile ADD COLUMN rb_process_type INTEGER DEFAULT 0;
         ALTER TABLE contentFile ADD COLUMN rb_priority INTEGER DEFAULT 0;
         CREATE INDEX content_file_rb_local_deleted_rb_in_progress_rb_local_file_status_rb_process_type_rb_priority
             ON contentFile(rb_local_deleted, rb_in_progress, rb_local_file_status, rb_process_type, rb_priority);
         CREATE TABLE contentCue (ID VARCHAR(255) PRIMARY KEY, ContentID VARCHAR(255),
             rb_local_deleted TINYINT(1) DEFAULT 0);
         CREATE INDEX content_cue_rb_local_deleted ON contentCue(rb_local_deleted);
         INSERT INTO contentCue (ID, ContentID) SELECT 'u' || ID, ID FROM djmdContent;",
    )
    .unwrap();
    drop(c);
    for s in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{s}", db.display()));
        if p.exists() {
            fs::remove_file(p).unwrap();
        }
    }
}

/// rekordboxAgent 3.3.0's check for cues whose track is gone.
const ORPHAN_CUES: &str = "SELECT T3.ContentUUID AS ContentUUID FROM (SELECT T2.ContentUUID AS ContentUUID, \
    C.ID AS ID FROM (SELECT T.ID AS ContentUUID FROM contentCue T WHERE T.rb_local_deleted = false) T2 \
    LEFT OUTER JOIN djmdContent C ON T2.ContentUUID = C.UUID AND C.rb_local_deleted = false) T3 \
    WHERE T3.ID IS NULL";

#[test]
fn targeted_writes_only_its_five_rows_and_joins_cues_by_uuid() {
    let (_tmp, db, _) = setup();
    add_targeted_schema(&db);
    let before_sha = h::sha256_file(&db).unwrap();
    let (digest, cipher) = {
        let c = h::open_immutable(&db).unwrap();
        assert!(h::missing_targeted_indexes(&c).unwrap().is_empty());
        assert!(!h::targeted_statistics_in_place(&c).unwrap());
        // Without statistics the planner joins cues through the flag index, as on 16 December.
        let plan = h::query_plan(&c, ORPHAN_CUES).unwrap();
        assert!(plan.contains("djmd_content_rb_local_deleted"), "{plan}");
        (h::logical_digest(&c).unwrap(), h::cipher_settings(&c))
    };

    let r = h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::Targeted),
            ..opts()
        },
    )
    .unwrap();
    assert!(r.replaced);
    assert_eq!(r.stat1_rows, 5);
    assert_eq!(h::sha256_file(&r.backup.unwrap()).unwrap(), before_sha);

    let c = h::open_immutable(&db).unwrap();
    assert_eq!(h::logical_digest(&c).unwrap(), digest);
    assert_eq!(h::cipher_settings(&c), cipher);
    let mut idx: Vec<String> = c
        .prepare("SELECT idx FROM sqlite_stat1 ORDER BY idx")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    idx.dedup();
    assert_eq!(idx, h::TARGETED_INDEXES);
    let stat = |i: &str| -> String {
        c.query_row("SELECT stat FROM sqlite_stat1 WHERE idx = ?1", [i], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(stat("content_file_rb_local_deleted"), "8000 100");
    assert_eq!(stat("djmd_content_rb_local_deleted"), "2000 100");
    assert_eq!(stat("content_cue_rb_local_deleted"), "2000 100");
    assert_eq!(
        stat("content_file_rb_local_deleted_rb_in_progress_rb_local_file_status_rb_process_type_rb_priority"),
        "8000 100 100 100 100 50"
    );
    assert_eq!(stat("djmd_content__u_u_i_d"), "2000 1");
    let stat4: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stat4, 0);
    assert!(h::targeted_statistics_in_place(&c).unwrap());
    let plan = h::query_plan(&c, ORPHAN_CUES).unwrap();
    assert!(plan.contains("djmd_content__u_u_i_d"), "{plan}");
    let orphans: i64 = c
        .query_row(&format!("SELECT count(*) FROM ({ORPHAN_CUES})"), [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(orphans, 0);
}

#[test]
fn targeted_refuses_incomplete_statistics_without_replacing_or_backing_up() {
    let (_tmp, db, _) = setup();
    add_targeted_schema(&db);
    h::open_rw(&db)
        .unwrap()
        .execute_batch("DELETE FROM contentCue; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let before = h::sha256_file(&db).unwrap();
    let err = h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::Targeted),
            ..opts()
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("five targeted statistics"),
        "{err}"
    );
    assert_eq!(h::sha256_file(&db).unwrap(), before);
    assert_eq!(fs::read_dir(db.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn targeted_rows_are_not_in_place_after_a_full_analyze_or_a_changed_row() {
    let (_tmp, db, _) = setup();
    add_targeted_schema(&db);
    h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::Targeted),
            ..opts()
        },
    )
    .unwrap();
    for (sql, why) in [
        (
            "UPDATE sqlite_stat1 SET stat = '8000 4000' WHERE idx = 'content_file_rb_local_deleted'",
            "ANALYZE's half-table value",
        ),
        (
            "INSERT INTO sqlite_stat1 VALUES ('djmdContent', 'djmd_content_rb_local_deleted', '2000 100')",
            "a duplicate row",
        ),
        ("ANALYZE", "full statistics"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let copy = tmp.path().join("master.db");
        fs::copy(&db, &copy).unwrap();
        let c = h::open_rw(&copy).unwrap();
        c.execute_batch(sql).unwrap();
        assert!(!h::targeted_statistics_in_place(&c).unwrap(), "{why}");
    }
}

#[test]
fn cli_if_needed_changes_nothing_once_the_targeted_rows_are_in_place() {
    let _guard = CLI.lock().unwrap();
    let (_tmp, db, _) = setup();
    add_targeted_schema(&db);
    let bin = env!("CARGO_BIN_EXE_rekordbox-db-helper");
    let run = |args: &[&str]| std::process::Command::new(bin).args(args).output().unwrap();
    let path = db.to_str().unwrap();
    let backups = || {
        fs::read_dir(db.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("master.db.before-optimize-")
            })
            .count()
    };
    let status = |db: &str| String::from_utf8_lossy(&run(&["status", db]).stdout).into_owned();
    assert!(status(path).contains("targeted rows   not in place"));

    let first = run(&["optimize", path, "--profile", "targeted", "--if-needed"]);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(backups(), 1);
    assert!(status(path).contains("targeted rows   in place"));

    let after_first = h::sha256_file(&db).unwrap();
    let second = run(&["optimize", path, "--profile", "targeted", "--if-needed"]);
    assert!(second.status.success(), "{second:?}");
    assert!(String::from_utf8_lossy(&second.stdout).contains("already in place"));
    assert_eq!(backups(), 1);
    assert_eq!(h::sha256_file(&db).unwrap(), after_first);

    for profile in ["vacuum", "flags", "full"] {
        let r = run(&["optimize", path, "--profile", profile, "--if-needed"]);
        assert!(!r.status.success(), "{profile}: {r:?}");
        assert!(String::from_utf8_lossy(&r.stderr).contains("targeted only"));
    }
    assert_eq!(h::sha256_file(&db).unwrap(), after_first);
}

#[test]
fn pruning_keeps_the_newest_optimize_backups_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("master.db");
    fs::write(&live, b"library").unwrap();
    let names = [
        "master.db.before-optimize-20261210-120000",
        "master.db.before-optimize-20261216-040440",
        "master.db.before-optimize-20261216-040440-2",
        "master.db.before-optimize-20261216-090000",
        // Not made by optimize, or renamed: never touched.
        "master.db.before-ab-B-compact-20261216-040440",
        "master.db.before-optimize-20261216-0404",
        "master.db.before-optimize-20261201-000000-keep",
        "master.db.before-optimize-20261201-000000-1",
        "other.db.before-optimize-20261201-000000",
    ];
    for n in names {
        fs::write(tmp.path().join(n), b"x").unwrap();
    }
    fs::create_dir(tmp.path().join("master.db.before-optimize-20261101-000000")).unwrap();

    let fresh = tmp.path().join("master.db.before-optimize-20261216-090000");
    assert!(h::prune_optimize_backups(&live, &fresh, 0).is_err());
    let mut removed: Vec<String> = h::prune_optimize_backups(&live, &fresh, 2)
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    removed.sort();
    assert_eq!(
        removed,
        [
            "master.db.before-optimize-20261210-120000",
            "master.db.before-optimize-20261216-040440",
        ]
    );
    for kept in [
        "master.db",
        "master.db.before-optimize-20261216-040440-2",
        "master.db.before-optimize-20261216-090000",
        "master.db.before-ab-B-compact-20261216-040440",
        "master.db.before-optimize-20261216-0404",
        "master.db.before-optimize-20261201-000000-keep",
        "master.db.before-optimize-20261201-000000-1",
        "other.db.before-optimize-20261201-000000",
        "master.db.before-optimize-20261101-000000",
    ] {
        assert!(tmp.path().join(kept).exists(), "{kept}");
    }
    assert!(h::prune_optimize_backups(&live, &fresh, 2)
        .unwrap()
        .is_empty());
}

#[test]
fn pruning_protects_the_current_rollback_copy_even_after_clock_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("master.db");
    let fresh = tmp.path().join("master.db.before-optimize-20261216-090000");
    let future = tmp.path().join("master.db.before-optimize-20271216-090000");
    fs::write(&live, b"library").unwrap();
    fs::write(&future, b"previous").unwrap();
    assert!(h::prune_optimize_backups(&live, &fresh, 1).is_err());
    assert!(future.exists());
    fs::write(&fresh, b"rollback").unwrap();
    assert_eq!(
        h::prune_optimize_backups(&live, &fresh, 1).unwrap(),
        [future]
    );
    assert_eq!(fs::read(fresh).unwrap(), b"rollback");
}

#[test]
fn optimizing_a_named_backup_never_prunes_it_or_the_original_library_backups() {
    let (_tmp, db, _) = setup();
    let dir = db.parent().unwrap();
    let input = dir.join("master.db.before-optimize-20261201-000000");
    let sibling = dir.join("master.db.before-optimize-20261202-000000");
    fs::copy(&db, &input).unwrap();
    fs::write(&sibling, b"sibling").unwrap();
    let before = h::sha256_file(&db).unwrap();
    let report = h::optimize(&input, &opts()).unwrap();
    let backup = report.backup.unwrap();
    assert!(h::prune_optimize_backups(&input, &backup, 1)
        .unwrap()
        .is_empty());
    assert_eq!(h::sha256_file(&input).unwrap(), report.after_sha256);
    assert_eq!(h::sha256_file(&backup).unwrap(), before);
    assert_eq!(h::sha256_file(&db).unwrap(), before);
    assert_eq!(fs::read(sibling).unwrap(), b"sibling");
}

#[test]
fn cli_keep_backups_prunes_only_after_a_replacement() {
    let _guard = CLI.lock().unwrap();
    let (_tmp, db, _) = setup();
    let dir = db.parent().unwrap().to_path_buf();
    for n in [
        "master.db.before-optimize-20250101-000000",
        "master.db.before-optimize-20250102-000000",
    ] {
        fs::write(dir.join(n), b"old").unwrap();
    }
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rekordbox-db-helper"))
            .arg("optimize")
            .arg(&db)
            .args(args)
            .output()
            .unwrap()
    };
    let backups = || {
        let mut v: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("master.db.before-optimize-"))
            .collect();
        v.sort();
        v
    };
    for bad in ["0", "-1", "two"] {
        assert!(!run(&["--keep-backups", bad]).status.success(), "{bad}");
    }
    let dry = run(&["--dry-run", "--keep-backups", "1"]);
    assert!(dry.status.success(), "{dry:?}");
    assert_eq!(backups().len(), 2);

    let real = run(&["--keep-backups", "2"]);
    assert!(real.status.success(), "{real:?}");
    let left = backups();
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(left[0], "master.db.before-optimize-20250102-000000");
    assert!(String::from_utf8_lossy(&real.stdout).contains("removed old backup"));
}

/// A stand-in process named like rekordbox, so the real process check sees it.
#[cfg(unix)]
#[test]
fn cli_if_needed_skips_without_reading_while_rekordbox_runs() {
    let _guard = CLI.lock().unwrap();
    let (tmp, db, _) = setup();
    add_targeted_schema(&db);
    let fake = tmp.path().join("bin/rekordbox");
    fs::create_dir(fake.parent().unwrap()).unwrap();
    fs::copy("/bin/sleep", &fake).unwrap();
    let mut rekordbox = std::process::Command::new(&fake).arg("30").spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let before = h::sha256_file(&db).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rekordbox-db-helper"))
            .arg("optimize")
            .arg(&db)
            .args(args)
            .output()
            .unwrap()
    };
    let skipped = run(&[
        "--profile",
        "targeted",
        "--if-needed",
        "--keep-backups",
        "1",
    ]);
    let refused = run(&["--profile", "targeted"]);
    rekordbox.kill().unwrap();
    rekordbox.wait().unwrap();
    assert!(skipped.status.success(), "{skipped:?}");
    let stdout = String::from_utf8_lossy(&skipped.stdout);
    assert!(stdout.contains("Skipped: rekordbox running"), "{stdout}");
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("close these first"));
    assert_eq!(h::sha256_file(&db).unwrap(), before);
    let extra: Vec<_> = fs::read_dir(db.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "master.db")
        .collect();
    assert!(extra.is_empty(), "{extra:?}");
}

#[test]
fn targeted_refuses_a_library_without_the_measured_indexes() {
    let (_tmp, db, _) = setup();
    let before_sha = h::sha256_file(&db).unwrap();
    let err = h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::Targeted),
            ..opts()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("lacks") && err.contains("djmd_content__u_u_i_d"),
        "{err}"
    );
    assert_eq!(h::sha256_file(&db).unwrap(), before_sha);
    let leftovers: Vec<_> = fs::read_dir(db.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "master.db")
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn explicit_flags_keeps_content_and_encryption_and_changes_the_fixture_plan() {
    let (_tmp, db, _) = setup();
    let before_sha = h::sha256_file(&db).unwrap();
    let before_salt = h::salt(&db).unwrap();
    let (digest, cipher) = {
        let c = h::open_immutable(&db).unwrap();
        (h::logical_digest(&c).unwrap(), h::cipher_settings(&c))
    };

    let r = h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::Flags),
            ..opts()
        },
    )
    .unwrap();
    assert!(r.replaced);
    assert_eq!(r.before_sha256, before_sha);
    assert!(
        r.after_bytes < r.before_bytes,
        "compaction drops the free pages"
    );

    let backup = r.backup.unwrap();
    assert_eq!(
        h::sha256_file(&backup).unwrap(),
        before_sha,
        "backup is the untouched original"
    );
    assert_eq!(h::salt(&db).unwrap(), before_salt);
    assert!(h::sidecars(&db).is_empty(), "no -wal/-shm left behind");

    let c = h::open_immutable(&db).unwrap();
    assert_eq!(h::logical_digest(&c).unwrap(), digest);
    assert_eq!(h::cipher_settings(&c), cipher);
    let stats: Vec<String> = c
        .prepare("SELECT idx FROM sqlite_stat1 WHERE idx IS NOT NULL ORDER BY idx")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        stats,
        [
            "content_file_rb_local_deleted",
            "djmd_content_rb_local_deleted"
        ],
        "only flag indexes get statistics"
    );
    let stat4: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stat4, 0);

    let plan = h::query_plan(
        &c,
        "SELECT Path FROM contentFile WHERE ContentID = '7' AND rb_local_deleted = 0",
    )
    .unwrap();
    assert!(plan.contains("content_file__content_i_d"), "{plan}");
    drop(c);

    // A WAL-mode library stays WAL-mode.
    let rw = h::open_rw(&db).unwrap();
    let mode: String = rw
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn optimize_refuses_while_rekordbox_has_unfinished_writes() {
    let (_tmp, db, _) = setup();
    let sha = h::sha256_file(&db).unwrap();
    fs::write(format!("{}-wal", db.display()), b"pending").unwrap();
    let err = h::optimize(&db, &opts()).unwrap_err().to_string();
    assert!(err.contains("-wal"), "{err}");
    assert_eq!(h::sha256_file(&db).unwrap(), sha);
    assert!(fs::read_dir(db.parent().unwrap()).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains("rekordbox-db-helper")));
}

#[test]
fn dry_run_verifies_without_touching_the_library() {
    let (_tmp, db, _) = setup();
    let sha = h::sha256_file(&db).unwrap();
    let r = h::optimize(
        &db,
        &h::Options {
            dry_run: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(!r.replaced && r.backup.is_none());
    assert_eq!(h::sha256_file(&db).unwrap(), sha);
    let names: Vec<String> = fs::read_dir(db.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["master.db"]);
}

#[test]
fn default_compaction_leaves_absent_statistics_absent_and_restore_is_exact() {
    let (_tmp, db, _) = setup();
    let original = h::sha256_file(&db).unwrap();
    let salt = h::salt(&db).unwrap();
    let before = h::open_immutable(&db).unwrap();
    let digest = h::logical_digest(&before).unwrap();
    let cipher = h::cipher_settings(&before);
    drop(before);
    let first = h::optimize(&db, &opts()).unwrap();
    assert!(first.after_bytes < first.before_bytes);
    assert_eq!(first.stat1_rows, -1);
    let after = h::open_immutable(&db).unwrap();
    assert_eq!(h::salt(&db).unwrap(), salt);
    assert_eq!(h::cipher_settings(&after), cipher);
    assert_eq!(h::logical_digest(&after).unwrap(), digest);
    assert!(h::inventory(&after).unwrap().stats_tables.is_empty());
    assert!(h::checks(&after, true).unwrap().ok());
    drop(after);
    let sha = h::restore(&db, first.backup.as_ref().unwrap(), &opts()).unwrap();
    assert_eq!(sha, original);
    assert_eq!(h::sha256_file(&db).unwrap(), original);
}

#[test]
fn default_and_explicit_vacuum_preserve_existing_statistics() {
    let (_tmp, db, _) = setup();
    let c = h::open_rw(&db).unwrap();
    c.execute_batch(
        "ANALYZE; UPDATE sqlite_stat1 SET stat='7500 7' WHERE idx='content_file__content_i_d';",
    )
    .unwrap();
    drop(c);
    let initial = h::sha256_file(&db).unwrap();
    let stats = || {
        let c = h::open_immutable(&db).unwrap();
        let tables = h::inventory(&c).unwrap().stats_tables;
        let mut st = c
            .prepare("SELECT tbl,idx,stat FROM sqlite_stat1 ORDER BY tbl,idx")
            .unwrap();
        let vals: Vec<(String, Option<String>, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        (tables, vals)
    };
    let expected = stats();
    assert!(expected.1.iter().any(|r| r.2 == "7500 7"));
    let first = h::optimize(&db, &opts()).unwrap();
    assert_eq!(stats(), expected);
    h::optimize(
        &db,
        &h::Options {
            profile: Some(h::Profile::VacuumOnly),
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(stats(), expected);
    assert_eq!(
        h::restore(&db, first.backup.as_ref().unwrap(), &opts()).unwrap(),
        initial
    );
}

#[test]
fn cli_identifies_default_and_warns_before_experimental_profiles() {
    let _guard = CLI.lock().unwrap();
    let (_tmp, db, _) = setup();
    let original = h::sha256_file(&db).unwrap();
    let run = |options: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rekordbox-db-helper"))
            .arg("optimize")
            .arg(&db)
            .args(options)
            .output()
            .unwrap()
    };
    let result = run(&["--dry-run"]);
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("Compaction only"));
    for profile in ["flags", "full"] {
        let result = run(&["--profile", profile, "--dry-run"]);
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("can slow Cloud Library Sync"));
    }
    // The plain fixture lacks the indexes the targeted profile describes.
    let result = run(&["--profile", "targeted", "--dry-run"]);
    assert!(!result.status.success(), "{result:?}");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("five indexes") && stderr.contains("lacks"),
        "{stderr}"
    );
    for options in [
        &["--dryrun"][..],
        &["--profile"],
        &["--profile", "--dry-run"],
        &["--profile", "flags", "--profile", "vacuum"],
    ] {
        assert!(!run(options).status.success());
    }
    assert_eq!(h::sha256_file(&db).unwrap(), original);
}

#[test]
fn status_reports_verified_wal_cache_and_independent_statistics_without_source_writes() {
    let _guard = CLI.lock().unwrap();
    let (_tmp, db, _) = setup();
    let status = || {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_rekordbox-db-helper"))
            .arg("status")
            .arg(&db)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    let original = h::sha256_file(&db).unwrap();
    let report = status();
    for line in [
        "WAL             absent",
        "sqlite_stat1    absent",
        "sqlite_stat4    absent",
    ] {
        assert!(report.contains(line), "{report}");
    }
    assert_eq!(h::sha256_file(&db).unwrap(), original);
    assert!(h::sidecars(&db).is_empty());

    // Generate a committed, uncheckpointed WAL only on the disposable fixture.
    let src = h::open_rw(&db).unwrap();
    src.execute_batch("PRAGMA wal_autocheckpoint=0; ANALYZE;")
        .unwrap();
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let bytes = fs::metadata(&wal).unwrap().len();
    assert!(bytes > 0);
    let hashes = || (h::sha256_file(&db).unwrap(), h::sha256_file(&wal).unwrap());
    let before = hashes();
    let report = status();
    assert!(
        report.contains(&format!("WAL             {bytes} bytes")),
        "{report}"
    );
    let inv = h::inventory(&src).unwrap();
    let cache = match inv.default_cache_size {
        Some(n) => n.to_string(),
        None => "unsupported".to_owned(),
    };
    assert!(
        report.contains(&format!("cache hint      {cache}")),
        "{report}"
    );
    assert!(inv.stat1_rows > 0);
    for (table, count) in [
        ("sqlite_stat1", inv.stat1_rows),
        ("sqlite_stat4", inv.stat4_rows),
    ] {
        let expected = if inv.stats_tables.iter().any(|t| t == table) {
            let rows: i64 = src
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, rows);
            format!("{rows} rows")
        } else {
            assert_eq!(count, -1);
            "absent".to_owned()
        };
        assert!(
            report.contains(&format!("{table:<16}{expected}")),
            "{report}"
        );
    }
    assert_eq!(hashes(), before);
}

#[test]
fn empty_wal_and_empty_statistics_are_distinct_from_absence() {
    let (tmp, db, _) = setup();
    h::open_rw(&db)
        .unwrap()
        .execute_batch("ANALYZE; DELETE FROM sqlite_stat1;")
        .unwrap();
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    fs::write(&wal, []).unwrap();
    let snap = h::snapshot_with_sizes(&db, &tmp.path().join("copy")).unwrap();
    assert_eq!(snap.wal_bytes, Some(0));
    assert_eq!(snap.main_bytes, fs::metadata(&db).unwrap().len());
    assert_eq!(
        h::inventory(&h::open_immutable(&snap.path).unwrap())
            .unwrap()
            .stat1_rows,
        0
    );
    assert_eq!(fs::metadata(&wal).unwrap().len(), 0);
}

#[test]
fn snapshot_folds_committed_wal_data_and_refuses_stale_sidecars() {
    let (tmp, db, _) = setup();
    let src = h::open_rw(&db).unwrap();
    src.execute_batch(
        "PRAGMA wal_autocheckpoint=0; UPDATE djmdContent SET Title='New title' WHERE ID='42';",
    )
    .unwrap();
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let before = h::sha256_file(&wal).unwrap();
    let dir = tmp.path().join("snapshot");
    let copy = h::snapshot(&db, &dir).unwrap();
    let c = h::open_immutable(&copy).unwrap();
    let title: String = c
        .query_row("SELECT Title FROM djmdContent WHERE ID='42'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(title, "New title");
    assert_eq!(h::sha256_file(&wal).unwrap(), before);
    assert!(h::snapshot(&db, &dir).is_err());
    let stale = tmp.path().join("stale");
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("master.db-wal"), b"old").unwrap();
    assert!(h::snapshot(&db, &stale).is_err());
    assert!(!stale.join("master.db").exists());
}

#[test]
fn restore_rejects_empty_and_unrelated_databases_without_touching_the_library() {
    let (tmp, db, _) = setup();
    let original = h::sha256_file(&db).unwrap();
    let backup = tmp.path().join("wrong.db");
    fs::write(&backup, []).unwrap();
    assert!(h::restore(&db, &backup, &opts()).is_err());
    assert_eq!(h::sha256_file(&db).unwrap(), original);
    {
        let c = h::open_rw(&backup).unwrap();
        c.execute_batch("CREATE TABLE unrelated (ID INTEGER)")
            .unwrap();
        assert!(h::checks(&c, true).unwrap().ok());
    }
    assert!(h::restore(&db, &backup, &opts()).is_err());
    assert!(h::optimize(&backup, &opts()).is_err());
    assert_eq!(h::sha256_file(&db).unwrap(), original);
}

#[test]
fn restore_refuses_over_a_write_ahead_log_with_data() {
    let (_tmp, db, _) = setup();
    let r = h::optimize(&db, &opts()).unwrap();
    let now = h::sha256_file(&db).unwrap();
    fs::write(format!("{}-wal", db.display()), b"frames").unwrap();
    assert!(h::restore(&db, r.backup.as_ref().unwrap(), &opts()).is_err());
    assert_eq!(h::sha256_file(&db).unwrap(), now);
    let wal = format!("{}-wal", db.display());
    assert_eq!(fs::read(&wal).unwrap(), b"frames");
    fs::remove_file(wal).unwrap();
    let backup = r.backup.unwrap();
    fs::write(format!("{}-wal", backup.display()), b"frames").unwrap();
    assert!(h::restore(&db, &backup, &opts()).is_err());
    assert_eq!(h::sha256_file(&db).unwrap(), now);
}

#[test]
fn unselective_indexes_are_found_without_statistics() {
    let (_tmp, db, _) = setup();
    let c = h::open_immutable(&db).unwrap();
    let names: Vec<String> = h::unselective_indexes(&c)
        .unwrap()
        .into_iter()
        .map(|(_, i, ..)| i)
        .collect();
    assert!(names.contains(&"content_file_rb_local_deleted".to_string()));
    assert!(!names.contains(&"content_file__content_i_d".to_string()));
}

#[test]
fn locations_tell_present_cloud_missing_and_remapped_entries_apart() {
    let (tmp, db, audio) = setup();
    for i in (0..2000).step_by(4) {
        fs::write(audio.join(format!("t{i}.mp3")), b"x").unwrap();
    }
    let moved = tmp.path().join("moved");
    fs::create_dir_all(&moved).unwrap();
    for i in (1..2000).step_by(4).take(10) {
        fs::write(moved.join(format!("t{i}.mp3")), b"x").unwrap();
    }
    let remaps = vec![(
        "q:/old drive/".to_string(),
        format!("{}/", moved.to_string_lossy().replace('\\', "/")),
    )];
    let rows = h::locations(&db, &remaps).unwrap();
    let count = |want: fn(&h::Location) -> bool| rows.iter().filter(|r| want(&r.4)).count();
    assert_eq!(count(|l| *l == h::Location::Present), 500);
    assert_eq!(count(|l| *l == h::Location::Cloud), 500);
    assert_eq!(count(|l| matches!(l, h::Location::FoundAt(_))), 10);
    assert_eq!(count(|l| *l == h::Location::Missing), 990);
}

#[test]
fn remaps_match_whole_directories_and_try_multiple_candidates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().replace('\\', "/");
    let remaps = vec![
        ("Q:/Music".into(), format!("{root}/gone")),
        ("q:\\Music\\".into(), root.clone()),
    ];
    fs::write(tmp.path().join("t.mp3"), b"fixture").unwrap();
    assert_eq!(h::remap("Q:/Music2/t.mp3", &remaps), None);
    assert_eq!(h::remap("Q:/Musié/t.mp3", &remaps), None);
    assert_eq!(
        h::locate("Q:/Music/t.mp3", false, &remaps),
        h::Location::FoundAt(format!("{root}/t.mp3"))
    );
    assert_eq!(
        h::locate("Q:/Music/t.mp3", true, &remaps),
        h::Location::Cloud
    );
}

#[test]
fn location_report_never_overwrites_the_input_or_a_previous_report() {
    let _guard = CLI.lock().unwrap();
    let (tmp, db, _) = setup();
    let original = h::sha256_file(&db).unwrap();
    let report = tmp.path().join("audit.csv");
    let run = |out: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rekordbox-db-helper"))
            .arg("locations")
            .arg(&db)
            .arg("--out")
            .arg(out)
            .output()
            .unwrap()
    };
    assert!(!run(&db).status.success());
    assert_eq!(h::sha256_file(&db).unwrap(), original);
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    assert!(!run(&wal).status.success());
    assert!(!wal.exists());
    assert!(run(&report).status.success());
    fs::write(&report, b"keep").unwrap();
    assert!(!run(&report).status.success());
    assert_eq!(fs::read(&report).unwrap(), b"keep");
}

#[test]
fn pagemap_attributes_procmon_reads_to_tables_and_indexes() {
    let (_tmp, db, _) = setup();
    let c = h::open_immutable(&db).unwrap();
    let (page, name): (i64, String) = c
        .query_row(
            "SELECT pageno, name FROM dbstat WHERE name = 'content_file_rb_local_deleted' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    drop(c);
    let off = (page as u64 - 1) * 4096;
    let trace = format!(
        "\u{feff}\"Time of Day\",\"Process Name\",\"PID\",\"Operation\",\"Path\",\"Result\",\"Detail\"\n\
         \"18:01:02.1\",\"rekordbox.exe\",\"42\",\"ReadFile\",\"C:\\Users\\x\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db\",\"SUCCESS\",\"Offset: {}, Length: 4,096, Priority: Normal\"\n\
         \"18:01:02.2\",\"rekordbox.exe\",\"42\",\"ReadFile\",\"C:\\Users\\x\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db-wal\",\"SUCCESS\",\"Offset: 32, Length: 4,120\"\n\
         \"18:01:02.3\",\"rekordbox.exe\",\"42\",\"WriteFile\",\"C:\\Users\\x\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db\",\"SUCCESS\",\"Offset: 0, Length: 4,096\"\n",
        group(off)
    );
    let pm = h::pagemap(&db, &trace).unwrap();
    assert_eq!((pm.main_reads, pm.wal_reads), (1, 1));
    assert_eq!(pm.objects, vec![(name, 1)]);
    let unrelated = "Operation,Path,Result,Detail\n\
        ReadFile,other-master.db,SUCCESS,\"Offset: 0, Length: 4096\"\n\
        ReadFile,master.db,END OF FILE,\"Offset: 0, Length: 4096\"\n\
        ReadFile,master.db,SUCCESS,\"Offset: 0, Length: 0\"";
    assert_eq!(h::pagemap(&db, unrelated).unwrap().main_reads, 0);
    let overflow =
        "Operation,Path,Detail\nReadFile,master.db,\"Offset: 18446744073709551615, Length: 4096\"";
    assert!(h::pagemap(&db, overflow).is_err());
}

/// `1234567` -> `1,234,567`, as Process Monitor writes offsets.
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[test]
fn queries_file_and_csv_helpers_parse_what_they_write() {
    let q = h::parse_queries("-- one\nSELECT 1;\n-- two\nSELECT\n  2;\n");
    assert_eq!(
        q,
        vec![
            ("one".into(), "SELECT 1".into()),
            ("two".into(), "SELECT\n  2".into())
        ]
    );
    assert_eq!(
        h::csv_fields(r#""a, b","c ""q""",d"#),
        ["a, b", "c \"q\"", "d"]
    );
    assert_eq!(
        h::offset_length("Offset: 1,234, Length: 4.096"),
        Some((1234, 4096))
    );
    assert_eq!(
        h::remap(
            "D:/MAX/x.mp3",
            &[("d:/".into(), "C:/Users/u/Music/".into())]
        )
        .as_deref(),
        Some("C:/Users/u/Music/MAX/x.mp3")
    );
    assert_eq!(h::stamp().len(), 15);
}
