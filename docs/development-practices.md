# Recordbox engineering practices

This agreement applies to contributors, maintainers and coding agents. Use it for
planning and review. Record any exception, its reason, the risk and how to verify
the alternative in the PR.

## Project profile

Recordbox is a local DJ library, analysis and performance application. A DJ
must be able to keep playing while the window, analysis queue or export is
busy. Preserve the original audio, rekordbox library and removable media.
Use disposable generated libraries and licensed fixtures for development.

- Follow the [real-time rules](ENGINEERING.md). Prepare buffers, stems and
  DSP state off the callback. Keep heap traffic, blocking, I/O, logging and
  large drops off that path. Smooth parameter changes. Coalesce continuous
  controls only where safe. Preserve press, release, shift and deck ordering
  under a slow UI. Test dry and wet paths, bypass and per-stem FX isolation.
- Protect cue, loop, beatgrid and playlist identity across import, edits,
  reopen and export. Preserve locked and manually adjusted grids. Test
  fractional tempo, quiet intros, rests, tempo changes and offbeat bass.
  Measure timing, extra or missed beats, phase and bar labels separately.
  [Pulse confidence](PULSE-COMPARISON.md) cannot establish the downbeat.
- Use a separate copy for SQLCipher and WAL tests. Verify rollback and
  restore after interruption. For the [database helper](REKORDBOX-DB-HELPER.md)
  compare planner statistics and actual sync workloads before changing
  defaults. A smaller database alone says little about sync time.
- Keep [LINK following](PRO-DJ-LINK-TEMPO.md) opt-in and source-specific.
  Test stale packets, a shared IP with distinct player numbers and device
  loss. Keep tempo following, [USB Link Export](PRO-DJ-LINK-LIBRARY.md),
  USB audio routing and screen transfer as separate capabilities.

## Checks for this project

Install the pinned toolchain and [native dependencies](BUILD-AND-PACKAGING.md).
From the root, select focused checks for the change. Confirm the test filter
actually ran cases. Use the complete serial runner for application validation.

```sh
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox audio::realtime_tests -- --test-threads=1
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox pro_link_follow::tests -- --test-threads=1
python packaging/run_tests.py --output reports
python -m unittest discover -s packaging -p 'test_*.py' -v
bash packaging/build_prolink_companion.sh --print-revision
```

Follow [contributor checks](../CONTRIBUTING.md) for formatting, Clippy,
advisory baselines and optional oracles. Keep the real-time allocation
count at zero. Report ignored tests. When adapting [upstream changes](UPSTREAM-INTEGRATION.md),
compare the full diff against this fork, preserve its local work and record
what was adopted, adapted or deferred and why.

## Evidence and delivery

Compare [playback](PLAYBACK-PERFORMANCE.md) callback time and underruns,
UI frame tails and MIDI latency separately. For [GPU stems](STEMS-BENCHMARKS.md)
hold audio, model digest, sample rate and chunk size fixed. Record selected
provider, fallback, CPU reference error, cold start, sustained speed,
peak memory and audio continuity. Require execution evidence on the named
GPU before claiming acceleration. Software adapters establish a different scope.

Label [player evidence](XDJ-PLAYERS.md) per model, firmware, mode and
operation. A packet replay cannot prove a physical cue output or display.
Before shipping check the pinned Prolink revision and both Windows companion
modes. Keep `VERSION`, the app manifest, lockfile and curated
`docs/releases/<version>.md` aligned. A validated main build can publish
a new version automatically. Verify native archives, the Windows Setup and
macOS disk images, accelerator variants, Homebrew formula revision and both
cask ZIP hashes after publication.

## From a request to a review

1. Check the existing issue, open PRs, local changes and current `main`.
   Name the affected boundary, expected result and recovery plan. Protect
   unfinished edits. Reproduce a defect with the smallest shareable fixture
   and keep a regression that fails on the previous behavior.
2. Use one focused branch and PR per requested change in this repository.
   Keep an integrated request in reviewable commits. Reuse an existing PR
   when asked. Preserve history and never push directly to `main`.
3. Run the focused tests, relevant lint and `git diff --check`. When remote
   work is authorized, commit and push the first coherent tested change
   and open a draft PR. Save the branch, URL and exact head SHA. If blocked,
   retain a local patch or bundle and explain what prevented the push.
   Draft PRs run every CI job except the Apple ones (Linux, Windows x86_64 and
   Windows on Arm); mark the PR ready for review to run the macOS jobs too.
4. Keep related issues current within the agreed scope. Record what is fixed,
   outstanding criteria and a follow-up owner or issue. Close only after
   merge and verified acceptance, with authorization. Keep a partial fix open
   or link the explicitly agreed narrower follow-up.

## Safe changes and useful measurements

- Arrange private reporting with the maintainer. Keep unresolved exploit details,
  reproductions, credentials, private inputs and identifying logs out of
  public reports. Use synthetic or approved fixtures, record provenance
   and review license terms before redistribution. Add a boundary regression
   for security fixes and keep sensitive reproductions private.
- Bound individual inputs and total queued or concurrent work. Reserve
  capacity before allocating. Test the limit and one over, a timeout,
  cancellation and failure. Confirm resources return to baseline, including
  workers, file handles, temporary files and reservations.
- Compare a retained release or commit on the same fixture, toolchain and
  hardware. Record workload, duration, warm-up, median and tail or range,
  failures and correctness alongside speed. Use small local probes and
  reproducible CI runs for broad comparisons. Retain sanitized raw results.
- Keep user-facing defaults, examples, errors, recovery and support claims
  aligned with the behavior. For interface changes check keyboard access,
  narrow layouts and unavailable or stale state.

## Review and release gates

- Use GitHub Actions for the broader matrix. Check that each required job
  covers the current head or its current proposed merge with the target.
  After a branch update, recheck the revision, results and review threads.
  Require passing results before merge. Explain missing, skipped or blocked
  checks. Diagnose failures before retrying only affected jobs. Keep the
  original failure and the retest. Batch related changes before expensive
  platform builds, especially on scarce macOS runners.
- For guidance-only edits, check links, examples, entry points and the PR
  template. The [guidance check](../.github/workflows/practice-links.yml)
  checks those files for structure and local references. Reviewers verify
  the substance. An editorial change grants no new product qualification.
- Review the complete diff against the current base. Resolve unexpected
  deletions, dependency changes and conflicts. Preserve both histories
  when supported. After an authorized merge compare the landed tree and
  intended changes against the reviewed revision and any intervening work.
- Merge, version, tag and publish only within the request and after the
  applicable gates pass. Check automatic release triggers first. Use
  least-privilege jobs and immutable action revisions. Tie verified artifacts
  to the tag commit, check published hashes and install or upgrade on the
  claimed targets. Preserve existing published bytes and report gaps.

## Evidence to leave behind

Record the tested SHA, environment, command or fixture, expected result,
actual result and remaining limits. Distinguish review, automated tests,
replay, packaged execution and real operation. A sustained-load claim
needs a duration, workload and failure criteria. Mark unrun checks
**NOT RUN** with a reason. Link the issue, CI result or sanitized record.

### Example acceptance test

Compare an offbeat-bass fixture and a clean control. List missed and extra beats
separately from wrong bar positions. Include the previous grid and its lock state.
