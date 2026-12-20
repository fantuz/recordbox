//! Command line for `rekordbox-db-helper`. See `docs/REKORDBOX-DB-HELPER.md`.

use rekordbox_db_helper as h;
use std::io::Write;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
rekordbox-db-helper: inspect, verify and optimize rekordbox's master.db without changing its tables

USAGE:
  rekordbox-db-helper status    [MASTER_DB]
  rekordbox-db-helper check     [MASTER_DB] [--full]
  rekordbox-db-helper optimize  [MASTER_DB] [--profile vacuum|targeted|flags|full] [--dry-run]
                                [--if-needed] [--keep-backups N]
  rekordbox-db-helper restore   [MASTER_DB] --from BACKUP
  rekordbox-db-helper bench     --queries FILE [--reps N] DB...
  rekordbox-db-helper plans     --queries FILE DB
  rekordbox-db-helper pagemap   --trace PROCMON.csv DB
  rekordbox-db-helper locations [MASTER_DB] [--remap FROM=TO]... [--out FILE.csv]

MASTER_DB defaults to rekordbox's usual location for this user.
status, check, locations, bench, plans and pagemap never write to the library.
optimize and restore refuse while rekordbox, rekordboxAgent or recordbox are running.
The default vacuum profile preserves planner statistics. Experimental --profile targeted
writes statistics for five indexes only; with --if-needed it changes nothing when those
rows are already in place, and skips without reading anything while rekordbox runs,
so it can run on a schedule. --keep-backups N keeps the new rollback copy and
up to N - 1 earlier backups for this filename.
Experimental --profile flags and
--profile full replace more statistics and slowed Cloud Library Sync and startup in a
measured test.
";

struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(cmd: &str, raw: &[String]) -> h::Result<Args> {
        let mut positional = vec![];
        let mut flags = vec![];
        let mut i = 0;
        while i < raw.len() {
            let a = &raw[i];
            if let Some(name) = a.strip_prefix("--") {
                let takes_value = matches!(
                    name,
                    "profile"
                        | "from"
                        | "queries"
                        | "reps"
                        | "trace"
                        | "remap"
                        | "out"
                        | "keep-backups"
                );
                let valid = matches!(
                    (cmd, name),
                    ("check", "full")
                        | (
                            "optimize",
                            "dry-run" | "profile" | "if-needed" | "keep-backups"
                        )
                        | ("restore", "from")
                        | ("bench" | "plans", "queries")
                        | ("bench", "reps")
                        | ("pagemap", "trace")
                        | ("locations", "remap" | "out")
                );
                if !valid || (name != "remap" && flags.iter().any(|(n, _)| n == name)) {
                    return Err(format!("unknown or repeated option --{name} for {cmd}").into());
                }
                if takes_value {
                    let value = raw
                        .get(i + 1)
                        .filter(|s| !s.is_empty() && !s.starts_with("--"))
                        .ok_or_else(|| format!("--{name} requires a value"))?;
                    flags.push((name.to_string(), Some(value.clone())));
                    i += 1;
                } else {
                    flags.push((name.to_string(), None));
                }
            } else {
                positional.push(a.clone());
            }
            i += 1;
        }
        if !matches!(cmd, "bench" | "plans") && positional.len() > 1 {
            return Err("give only one database path".into());
        }
        Ok(Args { positional, flags })
    }
    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }
    fn values(&self, name: &str) -> Vec<&str> {
        self.flags
            .iter()
            .filter(|(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
            .collect()
    }
    fn master_db(&self) -> h::Result<PathBuf> {
        match self.positional.first() {
            Some(p) => Ok(PathBuf::from(p)),
            None => h::default_master_db()
                .filter(|p| p.exists())
                .ok_or_else(|| "give the path to master.db".into()),
        }
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
}

fn status(db: &Path) -> h::Result<()> {
    let dir = tempfile::tempdir()?;
    let snapshot = h::snapshot_with_sizes(db, dir.path())?;
    let copy = snapshot.path;
    // The copy is private, so it can be opened read-write just to ask for the journal mode
    // (an immutable connection always reports "delete").
    let journal: String = h::open_rw(&copy)?.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    let c = h::open_immutable(&copy)?;
    let mut inv = h::inventory(&c)?;
    inv.journal_mode = journal;
    let flags = h::unselective_indexes(&c)?;
    let flags_with_stats = flags
        .iter()
        .filter(|(t, i, ..)| {
            c.query_row(
                "SELECT count(*) FROM sqlite_stat1 WHERE tbl = ?1 AND idx = ?2",
                [t, i],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
                > 0
        })
        .count();
    println!(
        "file            {} ({} bytes, {})",
        db.display(),
        snapshot.main_bytes,
        mib(snapshot.main_bytes)
    );
    match snapshot.wal_bytes {
        Some(n) => println!("WAL             {n} bytes ({})", mib(n)),
        None => println!("WAL             absent"),
    }
    println!("tracks          {}", inv.tracks);
    println!("tables/indexes  {} / {}", inv.tables, inv.indexes);
    println!(
        "pages           {} x {} bytes, {} free",
        inv.page_count, inv.page_size, inv.freelist
    );
    println!("journal         {}", inv.journal_mode);
    match inv.default_cache_size {
        None => println!("cache hint      unsupported (default_cache_size)"),
        Some(0) => println!("cache hint      0 (no hint reported)"),
        Some(n) => println!("cache hint      {n} (default_cache_size, may reflect build default)"),
    }
    println!(
        "encryption      page {} / kdf_iter {} / {} / {}",
        inv.cipher.page_size, inv.cipher.kdf_iter, inv.cipher.hmac, inv.cipher.kdf
    );
    println!(
        "statistics      {}",
        if inv.stats_tables.is_empty() {
            "none".to_string()
        } else {
            inv.stats_tables.join(", ")
        }
    );
    for (name, count) in [
        ("sqlite_stat1", inv.stat1_rows),
        ("sqlite_stat4", inv.stat4_rows),
    ] {
        if count < 0 {
            println!("{name:<16}absent");
        } else {
            println!("{name:<16}{count} rows");
        }
    }
    println!(
        "targeted rows   {}",
        if !h::missing_targeted_indexes(&c)?.is_empty() {
            "not applicable (indexes missing)"
        } else if h::targeted_statistics_in_place(&c)? {
            "in place"
        } else {
            "not in place"
        }
    );
    println!(
        "flag indexes    {} unselective, {} described by statistics",
        flags.len(),
        flags_with_stats
    );
    println!("Default optimize compacts the file and preserves planner statistics.");
    println!("Experimental targeted, flags and full profiles replace statistics; flags and full slowed Cloud Library Sync and startup in a measured test.");
    Ok(())
}

fn check(db: &Path, full: bool) -> h::Result<()> {
    let dir = tempfile::tempdir()?;
    let copy = h::snapshot(db, dir.path())?;
    let c = h::open_immutable(&copy)?;
    let ck = h::checks(&c, full)?;
    println!(
        "{} in {} ms: {}",
        if full {
            "integrity_check + cipher_integrity_check"
        } else {
            "quick_check"
        },
        ck.millis,
        if ck.ok() { "ok" } else { "PROBLEMS FOUND" }
    );
    for l in ck
        .integrity
        .iter()
        .chain(&ck.cipher_integrity)
        .filter(|l| *l != "ok")
        .take(20)
    {
        println!("  {l}");
    }
    if ck.ok() {
        Ok(())
    } else {
        Err("checks failed".into())
    }
}

fn run(raw: Vec<String>) -> h::Result<()> {
    let Some(cmd) = raw.first() else {
        print!("{USAGE}");
        return Ok(());
    };
    let a = Args::parse(cmd, &raw[1..])?;
    match cmd.as_str() {
        "status" => status(&a.master_db()?),
        "check" => check(&a.master_db()?, a.has("full")),
        "optimize" => {
            let profile = match a.value("profile") {
                Some(p) => {
                    h::Profile::parse(p).ok_or("--profile is vacuum, targeted, flags or full")?
                }
                None => h::Profile::default(),
            };
            let keep_backups = match a.value("keep-backups") {
                Some(n) => Some(
                    n.parse::<usize>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or("--keep-backups needs a whole number of at least 1")?,
                ),
                None => None,
            };
            let db = a.master_db()?;
            if a.has("if-needed") {
                if profile != h::Profile::Targeted {
                    return Err("--if-needed works with --profile targeted only".into());
                }
                // A scheduled run must not compete with a DJ set: with rekordbox (or its
                // agent, or recordbox) open, skip before even copying the library.
                let running = h::library_programs_running()?;
                if !running.is_empty() {
                    println!(
                        "Skipped: {} running. Nothing was read or changed; the next run checks again.",
                        running.join(", ")
                    );
                    return Ok(());
                }
                // A private snapshot, so this check is safe while rekordbox runs.
                let dir = tempfile::tempdir()?;
                let copy = h::snapshot(&db, dir.path())?;
                if h::targeted_statistics_in_place(&h::open_immutable(&copy)?)? {
                    println!(
                        "The targeted statistics are already in place in {}. Nothing was changed.",
                        db.display()
                    );
                    return Ok(());
                }
            }
            if profile == h::Profile::VacuumOnly {
                println!("Compaction only. Existing planner statistics are preserved.");
            } else if profile == h::Profile::Targeted {
                eprintln!("WARNING: Experimental profile replaces planner statistics with rows for five indexes. Measured on rekordbox 7.3.0 only. Keep the backup.");
            } else {
                eprintln!("WARNING: Experimental profile replaces planner statistics and can slow Cloud Library Sync and startup. Test on a copy.");
            }
            let opts = h::Options {
                profile: Some(profile),
                dry_run: a.has("dry-run"),
                skip_process_check: false,
            };
            println!(
                "Optimizing {} (this reads the whole file several times)...",
                db.display()
            );
            let r = h::optimize(&db, &opts)?;
            println!("content digest      {} (unchanged)", &r.digest[..16]);
            println!(
                "size                {} -> {}",
                mib(r.before_bytes),
                mib(r.after_bytes)
            );
            if r.stat1_rows < 0 {
                println!("statistics          no sqlite_stat1 table");
            } else {
                println!("statistics rows     {}", r.stat1_rows);
            }
            println!("integrity checks    ok ({} ms)", r.integrity_millis);
            match (&r.backup, r.replaced) {
                (Some(b), true) => {
                    println!("backup              {}", b.display());
                    println!(
                        "\nDone. To undo: rekordbox-db-helper restore \"{}\" --from \"{}\"",
                        db.display(),
                        b.display()
                    );
                    if let Some(keep) = keep_backups {
                        for old in h::prune_optimize_backups(&db, b, keep)? {
                            println!("removed old backup  {}", old.display());
                        }
                    }
                }
                _ => println!("\nDry run: verified, nothing was replaced."),
            }
            Ok(())
        }
        "restore" => {
            let db = a.master_db()?;
            let from = a.value("from").ok_or("--from BACKUP is required")?;
            let sha = h::restore(&db, Path::new(from), &h::Options::default())?;
            println!(
                "Restored {} from {} (sha256 {})",
                db.display(),
                from,
                &sha[..16]
            );
            Ok(())
        }
        "bench" | "plans" => {
            let qfile = a.value("queries").ok_or("--queries FILE is required")?;
            let queries = h::parse_queries(&std::fs::read_to_string(qfile)?);
            if a.positional.is_empty() {
                return Err("give one or more database copies".into());
            }
            for db in &a.positional {
                println!("== {db}");
                if cmd == "plans" {
                    let c = h::open_immutable(Path::new(db))?;
                    for (name, sql) in &queries {
                        println!("{name}: {}", h::query_plan(&c, sql)?);
                    }
                } else {
                    let reps = a
                        .value("reps")
                        .unwrap_or("5")
                        .parse::<std::num::NonZeroUsize>()?
                        .get();
                    for (name, ms, rows) in h::bench(Path::new(db), &queries, reps)? {
                        println!("{name:48} {ms:>10.1} ms  {rows:>7} rows");
                    }
                }
            }
            Ok(())
        }
        "pagemap" => {
            let trace = std::fs::read_to_string(
                a.value("trace").ok_or("--trace PROCMON.csv is required")?,
            )?;
            let db = a
                .positional
                .first()
                .ok_or("give the copy of master.db the trace was taken on")?;
            let pm = h::pagemap(Path::new(db), &trace)?;
            println!(
                "{} reads of master.db, {} of master.db-wal, {} pages outside the copy",
                pm.main_reads, pm.wal_reads, pm.unknown_pages
            );
            for (name, pages) in pm.objects.iter().take(40) {
                println!("{pages:>9}  {name}");
            }
            Ok(())
        }
        "locations" => {
            let db = a.master_db()?;
            let remaps = a
                .values("remap")
                .iter()
                .map(|r| {
                    r.split_once('=')
                        .filter(|(f, t)| !f.is_empty() && !t.is_empty())
                        .map(|(f, t)| (f.to_string(), t.to_string()))
                        .ok_or("--remap requires nonempty FROM=TO")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let dir = tempfile::tempdir()?;
            let copy = h::snapshot(&db, dir.path())?;
            let rows = h::locations(&copy, &remaps)?;
            let mut counts = std::collections::BTreeMap::new();
            let mut csv = String::from("ID,Title,Artist,Path,Status,Found at\n");
            for (id, t, ar, p, loc) in &rows {
                let (status, at) = match loc {
                    h::Location::Cloud => ("cloud", String::new()),
                    h::Location::Present => ("present", String::new()),
                    h::Location::FoundAt(x) => ("missing, copy found", x.clone()),
                    h::Location::Missing => ("missing", String::new()),
                };
                *counts.entry(status).or_insert(0) += 1;
                csv.push_str(
                    &[id, t, ar, p, &status.to_string(), &at]
                        .map(|s| h::csv_escape(s))
                        .join(","),
                );
                csv.push('\n');
            }
            for (k, v) in &counts {
                println!("{v:>8}  {k}");
            }
            if let Some(out) = a.value("out") {
                // Even a typo such as --out master.db must leave the library intact.
                let name = out.to_ascii_lowercase();
                if ["-wal", "-shm", "-journal"]
                    .into_iter()
                    .any(|suffix| name.ends_with(suffix))
                {
                    return Err("choose a report name other than a database sidecar".into());
                }
                let mut file = std::fs::File::create_new(out)?;
                write!(file, "\u{feff}{csv}")?;
                println!("written to {out}");
            }
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other}\n\n{USAGE}").into()),
    }
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(raw) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
