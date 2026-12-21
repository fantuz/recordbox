# Measuring the desktop database reader

Use the ignored native tests for [#187](https://github.com/fantuz/recordbox/issues/187),
[#197](https://github.com/fantuz/recordbox/issues/197) and
[#198](https://github.com/fantuz/recordbox/issues/198). They create encrypted test
libraries in temporary directories. They accept no library path. Use the
[desktop timing guide](LIBRARY-SYNC.md#measuring-desktop-library-performance)
for a separate investigation with a representative offline backup.

## Running on a native worker

After the standard `packaging/native_checks.py build` job step, run the shared
trial and any additional probe listed for the host. The wrapper requires
exactly one passing test per exact selector.

```sh
# Linux, Windows x64 and both macOS architectures
python packaging/native_checks.py test rbimport::connection_bench::trials::
python packaging/native_checks.py test --ignored --exact --nocapture rbimport::connection_bench::cross_platform_snapshot_trials
# Linux
python packaging/native_checks.py test --ignored --exact --nocapture rbimport::connection_bench::encrypted_size_matrix
# Windows x64
python packaging/native_checks.py test --ignored --exact --nocapture rbimport::connection_bench::windows_overlap_readers
```

Set `RECORDBOX_SQL_REPORT_DIR` to an absolute directory for JSON files. Without
it the test prints JSON. Use a fresh report directory per job. Cancelling the job
discards the trial. Start again with the same build to regenerate the baseline.
Keep the revision, OS and runner class with each report. These measurements
include warm OS file caches and runner scheduling noise.

The size and overlap probes import 10,000 tracks, 20,000 cues and a reverse-ordered
10,000-entry playlist. In both workloads, one small audio file stands in for
all media. A committed playlist
rename exists only in the WAL. The test checks every ID, title, cue time and
playlist position, verifies the rename and compares the source database, WAL
and shared memory file byte for byte by digest. Reports omit paths, keys,
digests, raw logs and user data.

All three reports include `ui_lock`. A second writer holds a transaction on a
disposable Recordbox catalog. The UI write must return `SQLITE_BUSY` with
zero wait configured, restore the prior timeout, and allow a successful retry
once the writer commits. Check both rows survive. Compare the measured
refusal, retry work and commit times separately.

## Cross-platform snapshot trials

`snapshot-trials.json` uses only the published [row counts from the Windows
inventory](https://github.com/fantuz/recordbox/issues/197#issuecomment-7592421913).
It generates 39,278 tracks with zero, two or three cues each (65,254 total),
176,828 file rows, a reversed collection playlist and a 128-track playlist.
The schema, skew, file flags and WAL contents are artificial. The test
measures Recordbox's importer, including media lookups. It cannot measure
AlphaTheta's app, its agent or the speed of a particular disk.

* Each run checks the engine, schema, page counts, cache settings and import
  results. Six fresh copies exercise default → 32 MiB → default and then
  32 MiB → default → 32 MiB. The larger setting applies only to integrity
  validation. Compare `validation_us`, then inspect `trials` for first and warm
  reads, cache bytes, hits and misses. Peak resident memory (working set on
  Windows) is cumulative for the process and includes fixture generation.
* An extra interrupted cursor exercises cleanup before the first candidate
  retry. It contributes no timing. Retry requires matching main and WAL
  bytes, the same engine and restored connection settings. Missing or
  changed bytes invalidate the checkpoint. A fresh copy always gets full
  validation. To stop the test between phases, create an empty `STOP` file
  in the absolute report directory. No new result is published on this
  exit. Restart in a fresh directory to generate a new baseline. The
  checkpoint lives only for the duration of the test.
* Four independent copies compare no treatment, `ANALYZE`, `VACUUM` and both.
  Each starts with the same temporary table created and dropped to free pages.
  Check `maintenance` for timings, free space, statistics and import plans
  after reopen. The two dirty-flag lookups, forced broad and selective
  controls and a complete file-to-track join check result equality, query
  plans and VM work. The forced plans are test controls. None of these
  cases applies the helper's targeted statistics profile.

### First cross-platform results

In [the first native run](https://github.com/fantuz/recordbox/actions/runs/50684530630)
at [c3240ed](https://github.com/fantuz/recordbox/commit/c3240ed3c60934dabd29ef260adb7606381c0f99),
all four workers interrupted a running query and completed a clean retry.
The table gives median milliseconds over three fresh connections per
setting. The larger cache applies only during the integrity check.
Each import starts after restoring the original cache.

| Runner | Integrity, default | Integrity, 32 MiB | First import, default | First import, 32 MiB trial |
| --- | ---: | ---: | ---: | ---: |
| Linux x64 | 1,045 | 248 | 570 | 569 |
| Windows x64 | 1,220 | 298 | 4,300 | 4,293 |
| Apple Silicon | 1,119 | 375 | 1,271 | 1,339 |
| Intel Mac | 1,277 | 401 | 1,622 | 1,626 |

The validation phase improved on all four runners. The subsequent reads
show no consistent improvement. Three samples per setting cannot establish
a reliable tail latency or a memory budget. In the separate Windows overlap
trial, the single, serial and overlapping imports logged zero VirtualLock
failures. Process peaks were about 45, 45 and 67 MiB respectively.

The four generated file-maintenance trials returned the same results.
On every platform, planner statistics reduced the dirty-hash lookup from
884,503 to 1,248 virtual-machine steps and the file join from 2,121,950
to 1,650,304 steps. Compaction alone removed 750 free pages and left
both step counts unchanged. These are specific queries on generated data.
The measurements do not justify applying statistics to a live library
or predicting desktop startup times.

### Published catalogue checks

The Linux test job also reads six disposable copies each of the pinned
[public v6](https://github.com/dylanljones/pyrekordbox/tree/50b4604d98dfd52740aa9e76d80c3a32dfa451ba/.testdata)
and [public v7](https://github.com/dylanljones/rbox/tree/9677e21448fe3a8462111b7df099b5608efcba90/.testdata)
catalogues. It verifies the bytes before and after, compares collection
accounting, track fingerprints, cue counts, ordered playlists and histories
across fresh and warm reads, and authenticates each copy. The report in
`library/public-catalogues.json` lists missing media separately. The
recorded paths usually do not exist on the runner. This is a debug-build
compatibility check on small published databases. Use the generated release
workloads for scale and an offline test profile for representative timings.

## Linux size and planner comparisons

`encrypted-size-matrix.json` records SQLite source ID, SQLCipher version,
effective options, page and byte counts, and the following measurements.

* **50, 200 and 500 decimal MB** use a separate payload table to vary the
  validation workload while keeping the imported rows constant. The report
  separates copy, first encrypted read, full integrity check, schema, SQLCipher
  page authentication and quick check. Authentication scans the main file.
  The full SQLite check and import also see the matching WAL.
* **Validation cache** alternates default and 32 MiB on six fresh 50 MB copies,
  giving both A-B-A and B-A-B orders. Every copy gets full validation. The
  candidate connection must restore its prior cache setting.
* **Import cache** uses fresh read-only handles on the same validated copy.
  For each size, compare default, 16, 32 and 64 MiB, then default again.
  Each setting has three fresh and three warm reads. Check actual cache
  bytes and hits/misses alongside elapsed time. Linux peak RSS is cumulative
  for the process. A cache suggestion does not limit total memory.
* **Open modes** time seven opens through first-row retrieval for each of two
  independent new databases with randomly generated test inputs. One uses
  a passphrase and the other uses SQLCipher's raw key input. Results cannot
  establish compatibility of a converted database. No keys are retained.
* **File changes** compare four disposable 50 MB copies, each with one eighth
  of the unrelated payload rows removed to provide free pages. Compare the
  untreated control, `ANALYZE`, `VACUUM` and both. After checkpoint and reopen,
  each copy must preserve the application schema, WAL mode, page size and
  imported results and pass both integrity checks. Inspect the collection,
  cue, playlist and membership plans alongside reader timings.
* **Planner controls** compare the same ordered cue results with the planner
  free to choose and with explicit broad and selective indexes. VM steps and
  sorts expose excessive work even when no full-table scan is reported.
  The test also bounds work for an ordered playlist lookup. Plan text is
  diagnostic and can change across SQLite builds.

Times use microseconds. The p50 and p95 fields use nearest ranks. With these
small samples p95 is the observed maximum. Compare repeated runs before
drawing conclusions.

## Windows reader overlap

`windows-overlap-readers.json` compares one read, two serial reads and two
concurrent reads. Each case runs in its own process with the native reader,
fresh validated snapshots and unchanged working-set policy. The process peak
includes fixture creation. Elapsed time covers the reader jobs. SQLCipher INFO
logging is isolated to the child. A missing log-sink confirmation yields
`null` warning counts. `VirtualLock` error 1453 concerns pinned memory.
SQLite writer contention is measured independently in `ui_lock`.

## Evidence from an offline test profile

Keep field data off CI. Use an authorized, consistent offline backup on
local storage and disposable test profiles. Keep the reference and its
matching WAL untouched. Record OS, storage class, build, source sizes,
page counts and peak memory locally for each series. Verify identical
source bytes and imported results independently. Discard any series with
an interrupted run or missing observation.

For [the #187 import comparison](https://github.com/fantuz/recordbox/issues/187#issuecomment-7570219725),
enable `PREPDECK_DESKTOP_DB_TIMINGS=1` in a separate Recordbox test profile.
Start fresh processes for the six imports in the order above. Set
`PREPDECK_IMPORT_INTEGRITY_CACHE_MIB=32` only on the three candidate runs.
Unset both variables when finished. Check that all six timings were saved.
Export just these rows as a UTF-8 JSON array from **Recordbox's test
`library.db`** with a read-only SQLite viewer.

```sql
SELECT operation, item_count, elapsed_us, sqlite_version, phases_json
FROM (SELECT id, operation, item_count, elapsed_us, sqlite_version, phases_json
      FROM desktop_db_timings WHERE operation='import_read'
      ORDER BY id DESC LIMIT 6)
ORDER BY id;
```

Run `python packaging/compare_sqlite_trials.py --imports reads.json` to
check cache order, track count and SQLite version and summarize each
phase in microseconds. The tool cannot verify the source's identity,
detect a missing run replaced by an older row or attest to a speedup.

For #197 use `python packaging/compare_sqlite_trials.py --desktop-template`
to print a blank JSON worksheet. Use a separate test machine or isolated
profile for AlphaTheta. Start each variant from the same verified copy.
Record the time in whole milliseconds until the collection appears, to
open the same large playlist and to run the same search. Confirm both
integrity checks, a test edit surviving reopen and a verified USB export
for every variant. Preserve the backup. Only on an existing test sync
account, confirm sync works and repeat each set of three timings with
sync paused through the supported control. Put these in `paused_ms`
using the same three timing keys and restore sync afterward. Without
sync, set `sync_used` to `false` and leave `sync_ok`, `paused_ms` and
`sync_restored` null. Run
`python packaging/compare_sqlite_trials.py --desktop observations.json`
on the completed worksheet. Negative time differences indicate faster
observed actions. The checker summarizes operator reports only. It has
no database, device or account integration.

### What is already known

The [Windows baseline](https://github.com/fantuz/recordbox/issues/197#issuecomment-7598239921)
and [full-statistics experiment](https://github.com/fantuz/recordbox/issues/197#issuecomment-7599069240)
show why faster point lookups alone can be misleading. The [targeted
comparison](https://github.com/fantuz/recordbox/issues/197#issuecomment-7779819503)
measured much lower five-minute agent read volume on one Windows library.
[#217](https://github.com/fantuz/recordbox/issues/217) tracks that regression.
[#237](https://github.com/fantuz/recordbox/pull/237) shipped the optional
targeted helper. [#238](https://github.com/fantuz/recordbox/issues/238)
tracks replication on macOS and a second Windows PC. These observations
leave the six-read representative import series and the four-way desktop
timings, edit, USB and applicable sync checks unverified.

## Decision

Retain the shipped defaults and full validation. These measurements can catch
incorrect imports, stale settings and planner regressions. They cannot certify
AlphaTheta startup, cloud sync, export or real-world performance. A faster
point lookup alone is insufficient evidence for a library-wide change. Require
repeatable results on representative backups across operating systems and
a measured memory budget before proposing a new default. No optimization,
immutable open, key cache or persistent connection profile is enabled here.
