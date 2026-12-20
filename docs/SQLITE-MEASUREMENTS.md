# Measuring the desktop database reader

Use the ignored native tests for [#187](https://github.com/fantuz/recordbox/issues/187),
[#197](https://github.com/fantuz/recordbox/issues/197) and
[#198](https://github.com/fantuz/recordbox/issues/198). They create encrypted test
libraries in temporary directories. They accept no library path. Use the
[desktop timing guide](LIBRARY-SYNC.md#measuring-desktop-library-performance)
for a separate investigation with a representative offline backup.

## Running on a native worker

After the standard `packaging/native_checks.py build` job step, run one selector
per platform. The wrapper requires exactly one passing test per selector.

```sh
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

Each test imports 10,000 tracks, 20,000 cues and a reverse-ordered 10,000-entry
playlist. One small audio file stands in for all media. A committed playlist
rename exists only in the WAL. The test checks every ID, title, cue time and
playlist position, verifies the rename and compares the source database, WAL
and shared memory file byte for byte by digest. Reports omit paths, keys,
digests, raw logs and user data.

Both reports include `ui_lock`. A second writer holds a transaction on a
disposable Recordbox catalog. The UI write must return `SQLITE_BUSY` with
zero wait configured, restore the prior timeout, and allow a successful retry
once the writer commits. Check both rows survive. Compare the measured
refusal, retry work and commit times separately.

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

## Decision

Retain the shipped defaults and full validation. These measurements can catch
incorrect imports, stale settings and planner regressions. They cannot certify
AlphaTheta startup, cloud sync, export or real-world performance. A faster
point lookup alone is insufficient evidence for a library-wide change. Require
repeatable results on representative backups across operating systems and
a measured memory budget before proposing a new default. No optimization,
immutable open, key cache or persistent connection profile is enabled here.
