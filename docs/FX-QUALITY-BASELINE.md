# Beat FX quality baseline and benchmark

Every Beat FX kind is measured on each test run, and the build fails if one of them sounds worse than the committed baseline. The test is in `app/src/fx/fx_quality.rs`; the baseline is `app/src/fx/fx_quality_baseline.json`.

The broader [FX and playback sound report](FX-SOUND-REPORT.md) adds impulse, sweep, noise and click-track renders, bypass and parameter-change clicks, overs, decay and tail times, high rates, CPU per buffer and the deck and recorder measurements of #123, in the Linux CI job.

## What is measured

Each of the 36 kinds is driven through `Rack::process` on deck 0 at 48 kHz with a 440 Hz sine at −12 dBFS, as the interface routes it: on the live path with the depth limit at 100% (new settings start at 25%, #107). It runs in the audio callback's floating-point mode, with denormals flushed. All metrics come from the left channel.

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

## Checking that an optimisation keeps the sound

`fx_digest_report` (ignored) prints one `FXDIGEST` line per Beat FX kind at 64- and
512-frame calls (100 ms off, 1.5 s ON at LEVEL 0.55, the knobs and LEVEL moved, OFF) and one
per Color FX kind across both sides of the knob, each a digest of every output bit. Run it on
two builds and compare the lines: equal digests mean bit-identical output. `cfx_bench`
(ignored) times the eleven Color FX kinds as `fx_ab_bench` times the Beat FX (`CFXB` lines).

### Band split, echo writes and shifter reads ([#297](https://github.com/fantuz/recordbox/issues/297))

A profile of `fx_ab_bench` under Callgrind put rekordbox's three-band split (`Bands3`, 16
double-precision filter sections a frame, in front of most single-mode effects) at 17 % of the
instructions it ran, ahead of any effect's own core. It now runs the left and right sections in
lockstep, the same arithmetic per side in the same order, so the compiler can do both sides
in one vector operation. The echo cores write their frame without the slice loop
(`DLine::write1`), and the pitch shifter masks its read index (its line is a power of two)
instead of a signed remainder. All 83 digests above matched before and after.

`fx_ab_bench` at 48 kHz, 512-frame calls, while playing, in the test build (opt-level 2) on a
shared 2-core Linux VM, median of three runs alternating the two builds, ns per stereo frame:

| Effect | Before | After |
|---|---:|---:|
| UP ECHO / DOWN ECHO | 81.4 / 80.8 | 65.5 / 67.8 |
| PITCH ECHO | 133.2 | 114.4 |
| PITCH / ROBOT | 133.5 / 156.4 | 117.5 / 144.2 |
| BPF ECHO | 127.4 | 110.8 |
| ROLL / REV ROLL | 101.3 / 102.8 | 88.9 / 89.7 |
| HELIX | 108.1 | 95.4 |
| LOW CUT ECHO / PING PONG | 94.2 / 96.5 | 84.1 / 88.7 |
| SPIRAL DOWN | 265.2 | 239.6 |
| All 36 kinds, summed | 4,244 | 4,007 |

The REVERB family, FILTER, FLANGER, PHASER, ENIGMA JET and the plain delays moved by less
than 5 %, within the noise of these runs. Color FX PITCH went from 40.6 to 33.4 ns; the other
Color FX did not change beyond the noise. The test build does not vectorise the band split
fully: an isolated copy of its section code took 36–42 ns a frame before and 21–22 ns after
at opt-level 3 (release), and about 36 ns either way at opt-level 2.

## Comparing with another tree

`fx_quality.rs` relies on two hooks in `fx.rs`: `ab_shipped_fp`, the callback's floating-point mode, and `ab_shipped_unit`, which applies what the interface does to every unit. The same file therefore compiles unchanged in another tree of the same rack, given that tree's own hooks. #154 used it this way to compare against adamsardo/recordbox.

### ROLL history and playback (#173)

The ROLL, REV ROLL and SLIP ROLL writer copies consecutive stereo frames up
to the next wrap or validity boundary. It writes silence for expired history.
The reader normalizes a late restart once and steps in either direction
without dividing on every frame. Both modes use the same path.

Run `cargo test --locked --manifest-path app/Cargo.toml --bin recordbox fx_roll:: -- --test-threads=1`.
The scalar reference covers empty, partial and full history, negative starts,
multiple wraps and the exact stereo bits. The reader test checks both
directions through a moving fade at 44.1, 48, 96 and 192 kHz.

A local Windows x64 comparison compiled the original module at `95b3cd2a`
and the new one together with Rust 1.100.0 MSVC, optimization level 3.
All 180 renders of 131,072 stereo frames matched bit for bit. The matrix
used those four rates, 17/64/256/511/2048-frame blocks, all three modes
and swing of −3.3, 0 and +4.1 ms, with repeated starts and time changes.
At 48 kHz, 256 frames and −3.3 ms swing, one warm-up pair and nine timed
pairs in alternating order gave the following core times in ns per stereo
frame. These timings include copying the output but exclude setup, the
rest of the rack and the audio driver.

| Effect | Previous median (range) | Updated median (range) |
|---|---:|---:|
| ROLL | 16.06 (15.03–17.91) | 10.27 (8.85–16.01) |
| REV ROLL | 14.74 (14.51–20.37) | 8.52 (8.13–12.02) |
| SLIP ROLL | 12.24 (11.95–16.24) | 5.39 (4.71–9.13) |

### HELIX at higher speeds

The default live read widens the linear interpolation triangle with speed.
It averages up to 32 frames within the playing loop, including across its
seam. The width stops growing at 16× to bound work in the audio callback.
Faster changes can still alias. Recorded timing, gain and the transition
into the next loop follow the original core.

Run `cargo test --locked --manifest-path app/Cargo.toml --bin recordbox helix_ -- --test-threads=1 --nocapture`.
The tone test measures 256 frames of steady recapture, away from the seam.
The left input would play at three quarters of the sample rate, folding
back to one quarter. The right plays at one sixteenth. The test requires
at least 15 dB less foldback and under 0.15 dB of change on the lower tone.
These limits describe those tones only. Frequencies nearer the cutoff
can lose more treble. A separate test checks the live and reference routes.

Local Windows x64 results with Rust 1.100.0 MSVC at optimization level 3
matched across 44.1, 48, 96 and 192 kHz to the precision shown.

| Speed | Foldback change vs parity | Lower tone change |
|---|---:|---:|
| 2× | −16.69 dB | −0.08 dB |
| 2.5× | −18.26 dB | −0.09 dB |
| 4× | −19.89 dB | −0.10 dB |
| 8× | −20.66 dB | −0.11 dB |
| 16× | −20.85 dB | −0.11 dB |

An isolated comparison with the core at `95b3cd2a` covered 196,608 stereo
frames per case. All 160 parity renders matched bit for bit, using the four
rates and five block sizes above, with 0.5×, 1×, 1.125× and the five faster
ratios in the table. The improved reads also matched at 0.5× and 1×.

The extra reads cost CPU. At 48 kHz with 256-frame blocks, recording a
160 ms loop and holding it at 16× cost a median 112 ns per frame in the
live core (102–163) and 41 ns in parity (34–51). At 2× the figures were
58 ns (48–72) and 50 ns (38–56). These are nine alternating pairs after
one warm-up pair. No audio device or external recording was involved.
