# Offline Beat FX signal checks

Run from the repository root:

```sh
RECORDBOX_FX_RENDER_REPORT_DIR="$PWD/reports/fx-render" \
  cargo test --locked --manifest-path app/Cargo.toml --bin recordbox \
  fx_render -- --test-threads=1
```

The test exercises the production Performance Beat FX rack on Deck 1 with a dry
control, Echo, Reverb Up, Trans, Flanger, Filter, Phaser and Reverb. It uses synthesized stereo impulse,
440 Hz sine, log sweep and seeded pink noise at 48, 96 and 192 kHz, in 64- and
512-frame blocks. The signal is followed by an equal silent interval to observe
what happens after OFF. The OFF command lands on the same sample for both block
sizes.

The version-1 JSON reports 192 renders and their 96 block comparisons. It
contains peak, RMS, residual RMS relative to dry, post-OFF tail RMS, the
same-channel residual step at OFF and the largest such step anywhere, plus
maximum and RMS differences between block sizes. Amplitudes are normalized;
no timing, real-world loudness or listening grade is inferred from them. Eight
short stereo float WAVs at 48 kHz contain the impulse/control pairings. Set an
output directory to write the artifacts; the test runs without exporting by
default.

The regression gates reject nonfinite samples, runaways, missing effect
engagement, a changed dry control, chunk-dependent fixed-time Echo, wrong first
Echo timing or dry gain, missing Echo/Reverb tails, and a sustained Trans tail after an isolated impulse. The remaining continuity and block-difference metrics are diagnostic:
a large step can be the source impulse, not a click, and Reverb Up is not
currently guaranteed sample-identical across block sizes. These tests do not
cover every effect, route or controller. The separate ignored
`performance_fx_callback_latency` test measures the simulated callback on the
machine that runs it; shared runner timings are not used as a release threshold.
Its bypassed case switches an effect off after a burst, requires the tail to keep
ringing, renders silence until it has rung out (printing how long that took), and
only then requires the callback to skip the FX rack and match the dry render. In
0.11.14 it failed: it still expected the OFF to cut the tail, which the rack has
not done since 0.10.10 ([#317](https://github.com/fantuz/recordbox/issues/317)).
The render tests and that benchmark run with denormals flushed to zero, the same
floating-point mode the audio callback uses (`rt_fp::DenormalsFlushed`).

To include every Beat FX type in the timing report, run

```sh
RECORDBOX_FX_BENCH_ALL=1 cargo test --release --locked --manifest-path app/Cargo.toml \
  --bin recordbox performance_fx_callback_latency -- --ignored --nocapture --test-threads=1
```

Every Beat FX kind, with gated clicks and overs, is covered by the
[FX and playback sound report](FX-SOUND-REPORT.md); its rekordbox comparison is
[FX-AB-REKORDBOX.md](FX-AB-REKORDBOX.md).

The separate `playback_quality` tests measure generated tones through the deck
resampler and key lock. Run with `--nocapture` to see the measured tone amplitude
and residual RMS. These checks do not compare the sound with rekordbox.

## Muted reverse echo timing

Run this separately to measure the work saved inside the reverse core.

```sh
RECORDBOX_FX_RENDER_REPORT_DIR="$PWD/reports/fx-render" \
  cargo test --release --locked --manifest-path app/Cargo.toml --bin recordbox \
  muted_reverse_latency_report -- --test-threads=1
```

`fx-reverse.json` compares the full and muted paths for ECHO and PITCH
ECHO at 48 kHz in 256-frame calls. Each pair runs with identical input,
playing through the same sequence of restarts, with feedback at zero
and at 0.7. Rows with `retime` set alternate the two delay times between
22/36 ms and 38/24 ms every four calls. Other rows hold 22/36 ms
throughout. The report gives the median nanoseconds per stereo frame
across seven alternating runs after warmup. Shared-runner numbers are
diagnostic. A negative saving means the muted run took longer.

The performance shortcut applies only when REV stays closed for the
rest of the call. At zero feedback ECHO can skip the reads and PITCH ECHO
can skip interpolation. With feedback, both still compute the repeats
needed on wake. The related `muted_reverse_` tests compare the samples
after reactivation with the continuously rendered core.

## Stereo click measurements

`fx_render_stereo_transition_peaks` exports `fx-transitions-v1.json`. At
48 kHz, a continuous 440 Hz tone plays through the live rack at LEVEL 0.55
for 2.5 seconds, then 0.85 for 500 ms. Each 30 ms measurement includes
the two samples preceding the event when computing second differences.
This catches a discontinuity on the first processed sample in either
channel. The reference is the peak second difference of the same dry
channel, measured over the first 100 ms. Each HELIX and REVERB case records
the actual `live_sound` preferences. The transition checks use the default
interpolated REVERB path with rekordbox parity off.

For 64-, 257- and 512-frame calls, HELIX must stay within +6 dB of that
reference at the LEVEL change and at OFF. REVERB has the same limit at
OFF and must preserve the return. Its wet RMS in the first 300 ms after
OFF must exceed the wet RMS in the second before the LEVEL change by
7.2 dB on this fixture. The same stereo click test covers the first two
Master Release ECHO repeats at 48, 96 and 192 kHz.

## Master Release Echo

The application test suite also runs `fx_render_master_release_echo_seams`.
The command above selects all three offline render tests. It exercises the
dedicated held Master Release ECHO path, not the regular deck Beat FX echo.
A stereo ramp creates a deliberate hard loop edge, and the press and release
are deliberately not aligned with the tested block sizes. Six cases at 48,
96 and 192 kHz verify unchanged dry samples before the press, an unchanged
capture period, exact repeat timing and decay, bounded sample steps at both
repeats and after releasing the button, and bit-identical output for 64-
and 512-frame blocks.

When exporting artifacts, this test writes an additional
`fx-release-render-v1.json` and one short 48 kHz IEEE float WAV. The original
`fx-render-v1.json` schema and file are unchanged. These are synthetic
signal checks, not hardware results, listening scores or a vendor comparison.

## Audio-owned Echo handoff test

```sh
cargo test --manifest-path app/Cargo.toml --locked beat_fx_handoff -- --test-threads=1
```

The test-only renderer uses the existing prepared Echo DSP in an isolated
rack. It checks the wet signal while the control side is stalled, snapshots
that coalesce knob changes, and bounded, ordered control edges. Under
overflow it reconciles persistent controls and disarms a held control
rather than replaying an old press. This is an offline check of one effect,
not a change to the live rack, its routing, pad/merge/release controls,
or an end-to-end measurement on a Windows audio device.
