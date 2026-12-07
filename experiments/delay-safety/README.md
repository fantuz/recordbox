# Independent Delay FX prototype

This experiment is based on published DSP primitives (a circular buffer, two
linearly interpolated read positions and a convex crossfade). No third-party
implementation is included, and no legacy effects source is used. See
[the Delay FX safety comparison](../../docs/FX-DELAY-SAFETY.md) for the
alternatives considered. This branch does not modify the running application or
the Windows hardware-test candidate.

## Behavior and limits

- The wet-only stereo engine supports up to four seconds at configured sample
  rates up to 192 kHz. It allocates its ring once, before audio processing.
- Both delayed reads and feedback writes check samples independently per
  channel. Non-finite and tiny samples are replaced with zero, feedback is
  bounded to ±0.95, and the wet history is bounded to ±4.0 in normalized float
  units. This is internal headroom, not a speaker-level limiter.
- A delay-time change crossfades read taps over five milliseconds; during an
  unfinished fade the latest request is coalesced. Changing sample rate or
  explicitly clearing invalidates stored history without a full buffer sweep.
- Four full-range engines at 192 kHz reserve about 23.4 MiB of sample history
  combined (about 5.9 MiB at 48 kHz). The prototype measured roughly 119 ns for
  one frame across all four while repeatedly retargeting fractional taps in one
  optimized Linux microbenchmark. This is compute throughput, not a device
  callback deadline guarantee or a Windows audio test.

## Reproduce

From the repository root, with a Rust toolchain:

```sh
rustc --edition 2021 --test -D warnings -O experiments/delay-safety/core.rs -o /tmp/recordbox-delay-tests
/tmp/recordbox-delay-tests
/tmp/recordbox-delay-tests --ignored --nocapture
```

The tests cover stereo repeat timing and decay at four rates, fractional taps,
poisoned history and recovery, abrupt retargeting, invalid input/parameters,
and storage invalidation across reset and rate changes.

## Before routing into the app

Use the public mixer boundary to select an independently authored Delay effect;
do not modify or copy the legacy effect core. Verify BPM subdivisions and
time changes from both the UI and MIDI, FX enable/disable and assignment
transitions, wet/dry levels (including 0% and 100%), reset/tail semantics, and
no regression to other effects. Compare real callback deadline misses during
simultaneous four-deck playback at several buffer sizes, then listen to repeats,
tempo sweeps and rapid FX toggles on a physical output. Keep the rack's
existing dry fallback enabled. This experiment does not claim to reproduce the
original effect or fix faults inside the current legacy FX.

