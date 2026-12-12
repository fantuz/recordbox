# rekordbox-db-helper

`rekordbox-db-helper` is a small command-line companion to recordbox. It checks, measures and optimizes AlphaTheta rekordbox 6/7's `master.db` **without changing any of its tables, columns or rows**. It is not affiliated with AlphaTheta: keep the backups it makes, and use it only with rekordbox closed.

Sources are in [`tools/rekordbox-db-helper`](../tools/rekordbox-db-helper). The [db-helper workflow](../.github/workflows/db-helper.yml) tests it and builds downloads for Windows, macOS and Linux. Background and measurements are in #197 and #198.

## Why a library gets slow

`master.db` is an SQLCipher 4 database that rekordbox keeps in WAL mode. Measured on a real library of 39,278 tracks:

- **Tables and indexes:** 47 tables with 334 indexes. About 55 of those indexes cover flag columns such as `rb_local_deleted`, `rb_data_status` or `rb_local_data_status`. On these columns nearly every row has the same value: `rb_local_deleted` was 0 on every track.
- **No planner statistics:** the file has no `sqlite_stat1` table. Without one, SQLite assumes that an equality match on *any* indexed column narrows the result to about ten rows.
- **The two together mislead the planner.** Take `WHERE ContentID = ? AND rb_local_deleted = 0` on `contentFile`, which has separate single-column indexes on both columns. The planner regularly picks the flag index, which reads all 176,828 rows for *every* track it looks up.
- **The live file is never compacted.** rekordbox's own `master.backup.*.db` copies are; the live `master.db` was 22 MB larger than its compacted form.

## What `optimize` changes

The default profile is called `flags`.

1. **`ANALYZE`**, keeping only the `sqlite_stat1` rows for flag indexes: those whose leading column averages at least 1/20 of the table per value, which means at most about 20 distinct values. Real lookup indexes (IDs, UUIDs, artist IDs) keep SQLite's default estimate, exactly as before. The `sqlite_stat4` histograms are dropped, because rekordbox's SQLite build may not use them.
2. **`VACUUM`**, then a WAL checkpoint, so the file is compact and self-contained.

Statistics live in SQLite's own internal table, which every program that opens the file uses, rekordbox included. Nothing else changes: the encryption (key, salt, page size, key-derivation and HMAC settings) is identical, the journal mode stays WAL, and every rekordbox row is byte-for-byte the same.

The other profiles:
- **`full`** keeps statistics for every index.
- **`vacuum`** compacts the file and removes any statistics.

### Safety

The live file is not written until the very last step, and only if every check before it passes:

1. Refuse while `rekordbox`, `rekordboxAgent` or `recordbox` is running, or while `master.db-wal`, `-shm` or `-journal` exists (rekordbox has not finished writing).
2. Copy `master.db` next to itself, and check the copy hashes the same as the original.
3. Run `quick_check` on the original content; a damaged library is never optimized.
4. Optimize the copy, then require all of the following on the result:
   - `integrity_check` passes;
   - `cipher_integrity_check` passes;
   - the logical content digest is identical (every user table's rows plus the schema);
   - the encryption settings and salt are identical;
   - the journal mode is unchanged.
5. Check once more that nothing is running and that `master.db` is still byte-identical to what was copied.
6. Back up the original as `master.db.before-optimize-<UTC time>` and verify the backup's hash. An existing backup is never overwritten.
7. Swap the optimized copy in by renaming it, and verify its hash. If that check fails, the backup is copied back.

`--dry-run` stops after step 4: the library and its folder end up exactly as they were.

To undo, close rekordbox, then run `restore --from <backup>`. It refuses while `master.db-wal` still holds data, because that log belongs to the current file. Restoring loses any edits made in rekordbox after the optimization.

## Measured effect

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

**What this means:**
- **Per-track lookups gain most** (about 200×), and those are the operations behind loading a track, related tracks and suggestions.
- **Three whole-collection aggregates get 20–150% slower**, because the planner now probes the large table from the small one.
- **Overall:** in a first session with rekordbox on the optimized file, it felt generally faster, especially related tracks and suggestions.
- **The file:** it took 30 s and shrank the file from 330.5 to 309.4 MiB. The full integrity check alone takes about 15 s at that size.

## Commands

```
rekordbox-db-helper status    [MASTER_DB]
rekordbox-db-helper check     [MASTER_DB] [--full]
rekordbox-db-helper optimize  [MASTER_DB] [--profile flags|full|vacuum] [--dry-run]
rekordbox-db-helper restore   [MASTER_DB] --from BACKUP
rekordbox-db-helper bench     --queries FILE [--reps N] DB...
rekordbox-db-helper plans     --queries FILE DB
rekordbox-db-helper pagemap   --trace PROCMON.csv DB
rekordbox-db-helper locations [MASTER_DB] [--remap FROM=TO]... [--out FILE.csv]
```

`MASTER_DB` defaults to `%APPDATA%\Pioneer\rekordbox\master.db` on Windows and `~/Library/Pioneer/rekordbox/master.db` on macOS.

**Read-only commands:** `status`, `check` and `locations` work on a private snapshot in the temp folder, so they never lock or touch the library. `bench`, `plans` and `pagemap` open the files you give them immutable; pass copies, not the live library while rekordbox runs.

- **`status`:**
  - size and track count;
  - tables and indexes;
  - free pages and journal mode;
  - encryption settings;
  - whether statistics exist, and how many flag indexes they describe.
- **`check`:** runs `quick_check`. Add `--full` for `integrity_check` plus `cipher_integrity_check`.
- **`bench` / `plans`:** time or explain a file of `-- name` + SQL statements on one or more copies.
- **`locations`:** sorts every collection entry into one of four states. Write the full list with `--out FILE.csv`.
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

Every read is attributed to the table or index owning that page, through SQLite's `dbstat` table. A footprint dominated by a `*_rb_local_deleted` index is the flag-index trap at work. Comparing footprints before and after `optimize` shows which of rekordbox's own queries changed plan.

## Limits

- **rekordbox's own queries aren't visible.** The measurements above use stand-in queries; footprints from `pagemap` are how rekordbox's real behaviour gets checked.
- **Statistics are a snapshot.** The flag columns stay unselective as a library grows, so the statistics stay valid. Run `optimize` again after large imports, or after a rekordbox update (`status` shows whether the statistics survived).
- **rekordbox may change its schema in updates.** Keep the backups until you're satisfied, and report anything unusual in #197.
