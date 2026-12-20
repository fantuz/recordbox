# rekordbox-db-helper

`rekordbox-db-helper` is an independent command-line companion to recordbox. It checks, measures and compacts AlphaTheta rekordbox 6/7's `master.db`. Close rekordbox and its agent before making changes. Keep a separate backup.

**Check the version before running `optimize`.** The standalone helper built from the 0.11.0 source defaulted to `flags`, which slowed Cloud Library Sync in a real application test. Even its `vacuum` profile removed existing statistics. Use the read-only checks on that version. In the updated helper, `help` says the default preserves planner statistics. Compaction will preserve statistics left by an earlier experiment too. It cannot undo that experiment.

Sources are in [`tools/rekordbox-db-helper`](../tools/rekordbox-db-helper). Background and measurements are in #197 and #198.

## Where to get it

From 0.11.4, the standard Windows x64, macOS and Linux x64 Recordbox archives carry a self-contained `rekordbox-db-helper` folder: the helper, the libraries it needs on Windows, this guide, `START-HERE.txt`, the stand-in queries and, on Windows and macOS, the script that schedules the targeted-statistics check.

| Archive | Folder |
| --- | --- |
| Windows x64 ZIP and Windows Arm64 ZIP (from 0.11.7) | `extras\rekordbox-db-helper` |
| macOS ZIP | `Recordbox.app/Contents/Resources/extras/rekordbox-db-helper` |
| Linux x64 archive | `extras/rekordbox-db-helper` |

From 0.11.4 each release also lists the folder on its own, as `rekordbox-db-helper-VERSION-macos-arm64.zip`, `-macos-x86_64.zip`, `-windows-x86_64.zip` and `-linux-x86_64.zip`, covered by the release's `SHA256SUMS`. From 0.11.7 the [release downloads](https://github.com/fantuz/recordbox/releases/latest) also include `rekordbox-db-helper-VERSION-windows-arm64.zip`. Copy the folder anywhere to use it independently of Recordbox. The [db-helper workflow](../.github/workflows/db-helper.yml) builds the same folder as `rekordbox-db-helper-PLATFORM-ARCH.zip` for every change to the helper, including Apple Silicon and Windows x64 builds from pull requests.

The optional CUDA 12 builds use the standalone Windows or Linux x64 helper ZIP. The helper has no GPU dependency, so these downloads can share the same kit without duplicating the helper and its libraries in each CUDA package.

On hosted macOS runners the helper workflow installs the packaged LaunchAgent under a disposable home. It verifies the first run and a manual start both reject an explicitly missing library, checks status and removes the agent. A host without a GUI login reports a skipped qualification. This checks scheduling and error handling only. A real library and Cloud Library Sync timing still need a separate trial.

The Windows Arm64 package job also builds a native helper with Arm64 OpenSSL. It checks the extracted standalone kit and the copy in the app archive with only system directories on PATH. Release verification compares the standalone kit with the embedded copy starting with 0.11.7. The 0.11.6 release has four helper ZIPs and omits the Windows Arm64 kit.

## What one library contained

`master.db` is an SQLCipher 4 database that rekordbox keeps in WAL mode. A 39,278-track library had the following characteristics.

- The 47 tables had 334 indexes. About 55 indexes covered flag columns such as `rb_local_deleted`, `rb_data_status` or `rb_local_data_status`. In this sample `rb_local_deleted` was 0 on every track.
- The original file had no `sqlite_stat1` table. In a stand-in query with `WHERE ContentID = ? AND rb_local_deleted = 0` on `contentFile`, the planner chose the flag index and scanned 176,828 rows per lookup.
- **Free space.** The live `master.db` was 22 MB larger than its compacted form.

## What `optimize` changes

The default `vacuum` profile runs `VACUUM` and checkpoints the working copy. It preserves existing planner statistics and leaves them absent when they were absent. Try `rekordbox-db-helper optimize "/path/to/master.db" --dry-run` to see how much space compaction could recover. A smaller file does not guarantee faster startup or sync.

Three experimental profiles require an explicit option and print a warning. Test `flags` and `full` only on disposable copies. `targeted` was measured on a live rekordbox 7.3.0 library (see [Measured in rekordbox 7.3.0](#measured-in-rekordbox-730)); keep its backup all the same. All three run `ANALYZE`, drop `sqlite_stat4` histograms and compact the file. They replace existing statistics and can change query plans for every program that reads the database.

- `--profile targeted` keeps `sqlite_stat1` rows for five indexes only: `content_cue_rb_local_deleted`, `content_file_rb_local_deleted`, the composite `contentFile` flag index, `djmd_content__u_u_i_d` and `djmd_content_rb_local_deleted`. The flag rows record about 100 rows per value rather than the half of the table that `ANALYZE` measures, so the flags rank just behind any index without statistics (SQLite assumes 10). It refuses a library that lacks any of the five. Every other index keeps SQLite's default estimates. Add `--if-needed` to change nothing when the five rows are already in place; see [Keeping the targeted rows](#keeping-the-targeted-rows).
- `--profile flags` keeps `sqlite_stat1` estimates for low-selectivity indexes with roughly 20 or fewer distinct values in the leading column.
- `--profile full` retains all `sqlite_stat1` estimates.

### Safety

The helper checks the working copy before replacing the live file.

1. Refuse while `rekordbox`, `rekordboxAgent` or `recordbox` is running, or while `master.db-wal`, `-shm` or `-journal` exists (rekordbox has not finished writing).
2. Copy `master.db` to a temporary folder beside the original and verify that both files have the same hash.
3. Stop if the copy fails `quick_check`.
4. Optimize the copy and run `integrity_check` and `cipher_integrity_check`. Check that the content digest, encryption settings, salt and journal mode are unchanged. The digest covers user tables and schema, plus planner statistics tables for `vacuum`.
5. Verify the backup's hash and save it as `<database filename>.before-optimize-YYYYMMDD-HHMMSS` without overwriting any existing backup.
6. Check once more that `master.db` is byte-identical to the original and that no library process or sidecar is present.
7. Rename the optimized copy into place and verify its hash. A mismatch could mean that another program has already changed the file. The helper stops and reports the path to the backup. Keep both files until you know which changes to preserve.

`--dry-run` stops after step 4 and discards the temporary copy.

To undo, close rekordbox, preserve a copy of your current library and run `rekordbox-db-helper restore "/path/to/master.db" --from "/path/to/backup"`. The helper checks the staged backup for the rekordbox track table, database integrity and encryption integrity. It refuses if either file has a WAL, SHM or journal sidecar or changes during staging. Check that you chose the right library. Restoring loses any edits made after the backup.

## Keeping the targeted rows

The `targeted` rows stay in the library through normal rekordbox sessions, so they need applying once per computer. They are replaced if something runs `ANALYZE` on the library, if the helper's `flags` or `full` profile runs, or possibly when a rekordbox update rewrites the file. `status` shows a `targeted rows` line that says `in place` or `not in place`.

`optimize --profile targeted --if-needed` checks a private snapshot first. When the five rows are in place it prints `already in place`, makes no backup and exits successfully; otherwise it optimizes as usual. That makes it safe to run on a schedule:

- **rekordbox open:** while `rekordbox`, `rekordboxAgent` or `recordbox` runs, `--if-needed` prints `Skipped: ... running`, reads nothing (not even the snapshot) and exits successfully, so a scheduled run never competes with a set. The next run checks again. Without `--if-needed`, `optimize` refuses with an error instead.
- **Backups:** one timestamped backup is written only when the rows were actually re-applied. `--keep-backups N` reserves the new rollback copy even if the clock changed. It keeps up to N − 1 more backups by timestamp and removes older files matching the same database name and timestamp pattern. For example, `copy.db` uses `copy.db.before-optimize-<UTC time>` and has its own retention count. Rename any backup you want to keep outside that pattern.
- **Incomplete statistics** stop the operation on the working copy. If a target table is empty, SQLite may omit its statistics. The helper then leaves the original file and all existing backups in place.
- **Other profiles:** `--if-needed` works with `--profile targeted` only.

### Run it once

To apply or check the rows by hand, close rekordbox and run the same command the schedule uses. On Windows, from the extracted folder:

```powershell
.\rekordbox-db-helper.exe optimize --profile targeted --if-needed --keep-backups 3
```

On macOS:

```sh
./rekordbox-db-helper optimize --profile targeted --if-needed --keep-backups 3
```

It prints `already in place` when there is nothing to do. Otherwise it optimizes, prints the new backup and shows the undo command. Add `--dry-run` to verify the change on a copy without replacing anything.

To start the installed task with its saved library and backup count, use `.\schedule-windows.ps1 -RunNow` or `./schedule-macos.sh run`. Both commands fail if the task cannot start. For a direct run without a task, specify the library explicitly, for example `.\schedule-windows.ps1 -RunNow -Library ".\copy\master.db" -KeepBackups 2` or `./schedule-macos.sh run "./copy/master.db" --dry-run`. On macOS, `run --dry-run` checks the usual library directly. Installed settings only apply to scheduled runs and manual starts of that task.

To run it once at a set time instead, for example tonight after a gig, register a one-time Windows task:

```powershell
$exe = "$env:LOCALAPPDATA\Programs\rekordbox-db-helper\rekordbox-db-helper.exe"   # or the extracted folder
Register-ScheduledTask -TaskName "rekordbox statistics check (once)" `
  -Action (New-ScheduledTaskAction -Execute $exe -Argument "optimize --profile targeted --if-needed --keep-backups 3") `
  -Trigger (New-ScheduledTaskTrigger -Once -At "23:30")
```

Remove it afterwards with `Unregister-ScheduledTask "rekordbox statistics check (once)"`. On macOS, `echo '<path>/rekordbox-db-helper optimize --profile targeted --if-needed' | at 23:30` works if `atrun` is enabled; otherwise run it by hand.

### On a schedule

Run as the user who owns the library. A weekly run, plus one at logon, is enough. Both scripts save a relative library path as an absolute path when you install the schedule.

### Windows: `schedule-windows.ps1`

From the extracted `rekordbox-db-helper` folder, as yourself (no administrator rights needed):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\schedule-windows.ps1 -Install
```

`-Install` copies the folder to `%LOCALAPPDATA%\Programs\rekordbox-db-helper` and registers the task `rekordbox statistics check` for your account. It runs weekly (Sunday 09:00) and 2 minutes after logon, and keeps up to 3 backups. Change those with `-Day Friday -At 18:30`, `-KeepBackups 2` or `-NoLogonRun`, and give `-Library "D:\path\master.db"` for a library outside the usual folder. Each run is added to `schedule.log` in the install folder.

`-Status` shows the task's last and next run, the helper's `status` and the end of the log. Specify `-Library` to check a different library. `-Uninstall` removes the task and the installed copy and leaves library backups alone.

### macOS: `schedule-macos.sh`

**Installation starts the first check immediately and may change the library.** From the extracted folder (or from `Recordbox.app/Contents/Resources/extras/rekordbox-db-helper`) run

```sh
./schedule-macos.sh install
```

`install` copies the helper to `~/Library/Application Support/rekordbox-db-helper`, removes the download quarantine from that copy and loads the launchd agent `org.recordbox.rekordbox-db-helper` for your account. It runs again at login and weekly (Sunday 09:00), keeps 3 backups and logs to `~/Library/Logs/rekordbox-db-helper.log`. Use `--weekday 0-6` (0 is Sunday), `--hour 0-23`, `--keep-backups N` or `--library PATH` to change those settings. `status` and `uninstall` work like their Windows counterparts.

### Without the scripts

Any scheduler can run the same command as the person who owns the library:

```
rekordbox-db-helper optimize --profile targeted --if-needed --keep-backups 3
```

## Measured effect

### Cloud Library Sync in rekordbox 7.3.0

The [real application comparison](https://github.com/fantuz/recordbox/issues/197#issuecomment-7599069240) measured one Windows library before and after applying `flags`. The heavy background reader was `rekordboxAgent`. With sync paused, the idle application made no database reads during a 115-second observation.

| Metric | Original | After `flags` |
| --- | ---: | ---: |
| Pages read per sync pass | 48,530 | 136,960 |
| Duration per sync pass | 1.6–1.9 s | 4.4–4.7 s |
| Pages read by rekordbox at startup | 37,490 | 47,772 |

These results contradict the early impression of faster operation. The [follow-up investigation](https://github.com/fantuz/recordbox/issues/217) measured the compaction-only default and the `targeted` profile on 16 December 2026; see [Measured in rekordbox 7.3.0](#measured-in-rekordbox-730).

### rekordboxAgent's own queries on SQLite 3.33

rekordboxAgent 3.3.0 ships its SQL as compiled JavaScript in `resources/app.asar` and bundles SQLite 3.33.0 (`@journeyapps/sqlcipher` 5.3.1). On 16 December 2026 its queries ran against a copy of a 39,280-track library in SQLCipher 4.4.1, which carries the same SQLite 3.33.0. Times include about 0.27 s to open and decrypt the copy.

| Query | No statistics | `targeted` rows | `flags` rule (176 rows) |
| --- | ---: | ---: | ---: |
| Cues whose track is gone (`contentCue` joined to `djmdContent` on `UUID`) | about 24 min (100 cues: 9.3 s) | 0.72 s | 0.70 s |
| Files of deleted tracks (`contentFile` joined to `djmdContent`) | 0.63 s | 0.57 s | 0.62 s |
| Download poll on `contentFile` and `imageFile`, album duplicates, sync chunk, counts | 0.26–0.31 s | same plans | album and censor plans change |

Without statistics, SQLite 3.33 joins each cue to `djmdContent` through `djmd_content_rb_local_deleted`, which walks every active track per cue. The `targeted` rows make it use the `UUID` index.

The agent's ORM also checks `contentFile` for files whose hash or size is dirty (`rb_local_deleted = 0 AND rb_file_hash_dirty = 1`, and the same for `rb_file_size_dirty`). Without statistics both walk `content_file_rb_local_deleted` over the whole table, about 295 ms each; with the `targeted` rows they use the dirty-flag indexes and take under 1 ms.

**Regression check.** 203 queries ran on copies with no statistics, with the five rows as `ANALYZE` writes them, and with the tuned rows: every SQL string in the agent, the per-table queries it builds at run time for 47 tables, its ORM-style dirty and status checks, and 21 stand-ins for rekordbox's browsing (`queries/rekordbox-like.sql` and single-track lookups). They ran in SQLite 3.33.0 and in SQLite 3.45.3 (SQLCipher 4.6.0), the version `rekordbox.exe` loads from `sqlite3.dll`. All variants returned the same rows. With the `ANALYZE` values, a same-value check on `contentFile.UUID` became 4.6–7.4 times slower; with the tuned values it is 8–11% slower. A join of all `contentFile` rows to the collection is 20–26% slower with either set. Every other query kept its time or got faster.

### Measured in rekordbox 7.3.0

One Windows library with Cloud Library Sync on, idle for 5 minutes after start, sampled with process I/O counters (16 December 2026):

| File | rekordboxAgent reads | rekordbox reads, first 60 s |
| --- | ---: | ---: |
| Original | 1,542 MB | 155.7 MB |
| Compacted (default profile) | 1,523 MB | 144.3 MB |
| Compacted plus the five rows as `ANALYZE` writes them | 22 MB | 148.2 MB |
| Compacted plus the `targeted` rows | 22 MB | 148.3 MB |

The agent's CPU time over the 5 minutes fell from 19.0 s (compacted) to 11.5 s with the `targeted` rows. Rekordbox kept the rows through a full session and closed the library cleanly.

A Windows Performance Recorder trace mapped with `pagemap` showed where the agent's reads went. Without the rows it read one pass of about 34,950 pages every 30 seconds, almost all `contentFile` through `content_file_rb_local_deleted`. With the rows it read 171 pages, all in its first 40 seconds.

### Synthetic queries

These are stand-in queries shaped after the schema (in [`queries/rekordbox-like.sql`](../tools/rekordbox-db-helper/queries/rekordbox-like.sql)); rekordbox's own SQL isn't visible. Each figure is the median of 3 runs on a fresh connection, on a 39,278-track library.

| Query | Original | `flags` profile |
| --- | ---: | ---: |
| Cue, file and mixer lookups for 2,000 tracks | 14,213 ms | **67 ms** |
| Search (title or artist) | 196 ms | **168 ms** |
| Collection view with joined names | 320 ms | **287 ms** |
| Tracks of one file type | 110 ms | **95 ms** |
| Artist browser with counts | 202 ms | 493 ms |
| Genre browser with counts | 159 ms | 181 ms |
| Whole-collection `contentFile` join | 716 ms | 901 ms |

The stand-in queries did not predict the slowdown in the real application. The `flags` run took 30 s and reduced the file from 330.5 to 309.4 MiB.

## Commands

```
rekordbox-db-helper status    [MASTER_DB]
rekordbox-db-helper check     [MASTER_DB] [--full]
rekordbox-db-helper optimize  [MASTER_DB] [--profile vacuum|targeted|flags|full] [--dry-run]
                              [--if-needed] [--keep-backups N]
rekordbox-db-helper restore   [MASTER_DB] --from BACKUP
rekordbox-db-helper bench     --queries FILE [--reps N] DB...
rekordbox-db-helper plans     --queries FILE DB
rekordbox-db-helper pagemap   --trace PROCMON.csv DB
rekordbox-db-helper locations [MASTER_DB] [--remap FROM=TO]... [--out FILE.csv]
```

`MASTER_DB` defaults to `%APPDATA%\Pioneer\rekordbox\master.db` on Windows and `~/Library/Pioneer/rekordbox/master.db` on macOS.

**Read-only commands:** `status`, `check` and `locations` work on a private snapshot in the temp folder, so they never lock or touch the library. Recordbox's own [library health panel](LIBRARY-HEALTH.md) shows the same kind of facts and a location audit, also from a snapshot. `bench`, `plans` and `pagemap` open the files you give them immutable; pass copies, not the live library while rekordbox runs.

- **`status`:**
  - database and WAL bytes from the verified copy before SQLite folds committed WAL frames into it. A missing WAL differs from an empty file.
  - active track count, tables, indexes, free pages, journal mode and encryption settings.
  - the read-only result of `PRAGMA default_cache_size`. Unsupported builds return no row. Zero indicates no hint reported. A nonzero result can reflect the SQLite build default. This does not establish which cache size AlphaTheta uses. The helper never sets this pragma.
  - separate row counts for `sqlite_stat1` and `sqlite_stat4`, distinguishing absent and empty tables, and how many flag indexes have statistics.
  - whether the `targeted` rows are in place.
- **`check`:** runs `quick_check`. Add `--full` for `integrity_check` plus `cipher_integrity_check`.
- **`bench` / `plans`:** time or explain a file of `-- name` + SQL statements on one or more copies.
- **`locations`** reports every active collection entry without relocating files or changing the library. `--out FILE.csv` creates a new report and refuses to overwrite an existing file. Repeated `--remap FROM=TO` options match whole directory prefixes in order, ignoring ASCII case and normalizing slashes. The first existing file wins. The report checks paths only and does not verify audio identity.
  - **cloud:** a rekordbox cloud copy, which streams but can't be analysed until downloaded;
  - **present:** the file is on this computer;
  - **missing, copy found:** missing at its path, but found after a `--remap`, for example `--remap "D:/=C:/Users/me/Music/old-drive/"`;
  - **missing.**

### Seeing which tables rekordbox reads

SQLite has no external query log, and rekordbox's SQL can't be captured from outside without instrumenting rekordbox itself. What can be recorded is *which pages* it reads:

1. Run [Process Monitor](https://learn.microsoft.com/sysinternals/downloads/procmon) with a filter of *Path contains `Pioneer\rekordbox\master.db`*.
2. Do one action in rekordbox, for example open a playlist or right-click a selection.
3. Save the trace as CSV (*File > Save*, CSV format).
4. With rekordbox closed, copy `master.db`, then run `rekordbox-db-helper pagemap --trace trace.csv copy-of-master.db`.

`pagemap` attributes main-file reads to tables and indexes using SQLite's `dbstat`. Include the `Result` column to discard unsuccessful reads automatically. If that column is missing, filter the trace to successful reads before export. WAL reads and unknown pages are counted separately. A page trace alone cannot identify the SQL or prove which query plan changed.

The #197 study used Windows Performance Recorder with File I/O tracing. For a repeat test, compare matched library copies on one machine. Record startup reads and the time and page count of several idle sync passes. Repeat with sync paused. Map each trace against its own database revision. Convert the file events to CSV with `Operation` (`ReadFile`), `Path` and `Detail` (for example `"Offset: 0, Length: 4096"`) before calling `pagemap`. Raw ETL files cannot be read directly. Share only aggregate figures.

## Limits

- **rekordbox's own queries aren't visible.** The measurements above use stand-in queries; footprints from `pagemap` are how rekordbox's real behaviour gets checked.
- **Statistics are a snapshot.** Imports and updates may change data distribution. The default leaves all existing estimates as they are.
- **Concurrent writes can invalidate a snapshot.** The helper compares both database and WAL bytes around the copy and rejects detected changes. For consistent results, close the library and its agent first.
- **rekordbox may change its schema in updates.** Keep the backups until you're satisfied, and report anything unusual in #197.
