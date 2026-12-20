# Beat FX quality baseline and benchmark

Every Beat FX kind is measured on each test run, and the build fails if one of them sounds worse than the committed baseline. The test is in `app/src/fx/fx_quality.rs`; the baseline is `app/src/fx/fx_quality_baseline.json`.

The broader [FX and playback sound report](FX-SOUND-REPORT.md) adds impulse, sweep, noise and click-track renders, bypass and parameter-change clicks, overs, decay and tail times, high rates, CPU per buffer and the deck and recorder measurements of #123, in the Linux CI job.

## What is measured

Each of the 36 kinds is driven through `Rack::process` on deck 0 at 48 kHz with a 440 Hz sine at −12 dBFS, as the interface routes it: on the live path with the default depth limit. It runs in the audio callback's floating-point mode, with denormals flushed. All metrics come from the left channel.

| Metric | How | Guard |
|---|---|---|
| Clicks at ON, at a LEVEL step (0.55 → 0.85) and at OFF | The largest second difference of the output in the 30 ms after the event, in dB relative to the dry tone's. About 0 dB means nothing stands out; a hard step reads +40 dB or more. | Fails if more than 1.5 dB above the baseline |
| Wet level | RMS of (output − dry) over the last second of a 2.5 s ON stretch, relative to the dry tone | Fails if it moves by more than 1 dB |
| Tail | Wet RMS in the 300 ms after OFF, relative to the ON wet level | Fails if more than 3 dB below the baseline, which means the tail was cut |
| Block-size dependence | The largest difference between 64- and 512-frame renders of the same second | Fails above 1.5 × the baseline + 0.001 |
| Finite output | Every sample | Always required |

The tolerances allow for small differences in `sin`, `exp` and `tan` between Linux, macOS and Windows, and between debug and release builds.

## Where it runs

- **`fx_quality_matches_the_committed_baseline`:** in the full Linux suite and in the native FX regression batch on every package target (macOS, Linux and Windows). It renders about 200 seconds of audio and takes about 1.5 s.
- **`the_quality_guard_flags_clicks_cut_tails_level_and_block_changes`:** checks the guard itself.
- **`audio::tests::the_output_callback_runs_with_denormals_flushed`:** fails if the output callback stops flushing denormals. Without the flush, decaying tails make an effect left on over silence cost about ten times as much CPU (measured in #154).
- **The `fx_ab_bench` step in the Linux CI job:** an ignored test. It adds CPU cost per kind while playing, on silence with the effect still on, and after OFF, and fails if silence costs more than 4 × playing for any kind. Its table is in the job summary and in `reports/fx-bench/`. CI timings come from a debug test build on a shared runner, so treat them as indicative.

For release-build numbers on your own machine, run:

```bash
cargo test --release --manifest-path app/Cargo.toml --bin recordbox fx::fx_quality::fx_ab_bench -- --ignored --exact --nocapture --test-threads=1
```

## Changing the baseline

When a change is meant to alter how an effect sounds (for example, fixing a click in #235), regenerate the baseline:

```bash
RECORDBOX_FX_BASELINE_WRITE=$PWD/app/src/fx/fx_quality_baseline.json cargo test --manifest-path app/Cargo.toml --bin recordbox fx_quality_matches -- --nocapture
```

Commit the new file with the change, so the review shows each effect's numbers move. The test also prints a note whenever a click improves by more than 3 dB, as a reminder to tighten the baseline.

## Comparing with another tree

`fx_quality.rs` relies on two hooks in `fx.rs`: `ab_shipped_fp`, the callback's floating-point mode, and `ab_shipped_unit`, which applies what the interface does to every unit. The same file therefore compiles unchanged in another tree of the same rack, given that tree's own hooks. #154 used it this way to compare against adamsardo/recordbox.
