# A safe delay core for Beat FX

A panic or non-finite effect output quarantines the affected bus. It runs
dry while the other buses keep playing. After about one second the UI
prepares fresh Beat, Pad, Color and Release FX state for the affected buses
outside the audio lock. It replaces only their DSP. Healthy tails and the
shared callback clock continue. A failed preparation, busy rack or a new
fault during preparation leaves quarantine in place. Three failed or
successful rebuilds within one minute exhaust the automatic attempts. A
persistent fault then requires **Reset FX rack** in Preferences → Controller
→ Effect. Manual reset and recovery from a callback-wide panic replace the
whole rack.

Each MERGE unit processes both a deck and the master. A deck fault
immediately suspends the corresponding MERGE unit, including its master
half, even if reassigned before repair. A master fault suspends both units.
Repairs retain the loaded samples, UI commands and drop counters. The old
histories are discarded after releasing the lock.

## Feedback checks

SPIRAL, SPACE, DUB ECHO, JET, ENIGMA JET, MOBIUS and the MERGE pitch echoes now check samples inside their delay paths. Invalid inputs or history taps contribute silence. SPACE checks both inputs before the shared mono sum. A new MERGE pitch release invalidates the old delay history at the write cursor and never reads an unwritten frame.

At 48 and 96 kHz the Echo regression compares NaN and both infinities with
silence on the same feedback frame. The next clean impulse must retain its
timing and decay. Run the serial application tests with
`RECORDBOX_FX_RENDER_REPORT_DIR` set to keep the following evidence.

- `fx::bus_recovery::tests` checks an unaffected echo against a separate
  clean rack, sample for sample, while another deck loses its old tail and
  accepts a new impulse. It also covers busy and obsolete publications,
  storage accounting and zero heap calls during publication and rendering.
- `mfx::tests::damaged_merge_unit_stays_silent` checks reassignment during a
  fault. `fx_health::tests` covers repeated failure and manual reset.
- On Linux x86-64 and ARM64, `fx-reverb-tail.json` records CPU model, build
  mode and raw times for one guarded REVERB bus at 48 kHz and 512 frames.
  Each run primes 40 buffers of 440 Hz audio, then times 800 silent buffers
  as the tail decays. Flushing starts off, runs on twice, then ends off.
  Compare per-frame medians and p99 on the same machine. The measurement
  excludes the device, other decks and scheduling guarantees. The separate
  `fx_ab_bench` checks flushed silence against active playback.

## Independently authored option

Start with one stereo feedback echo, not a replacement for the full rack. Use a bounded ring allocated before opening the stream. Verify delay time, rate and feedback targets before using them, and substitute silence for a non-finite input or stored tap. Check the feedback result before storing it. Keep the dry signal and channel positions independent. At steady settings, a clean impulse must produce repeats with the expected delay and decay. For time changes, crossfade old and new reads instead of sliding directly through the buffer. Reset or replace the history outside the callback on an output-rate change. Keep the rack guard as a second line of defense.

A standalone integer-tap prototype verified exact four-second repeats and stereo gain through three turns at 44.1, 48, 96 and 192 kHz. A second test verified that invalid history in one channel does not spoil the other channel and a fresh impulse can produce clean repeats. This is feasibility evidence only: the prototype does not implement fractional taps, tempo changes or the FX rack, and is not shipped.

## Archived fractional-delay experiment (#329)

The [standalone prototype](../experiments/delay-safety/README.md) is preserved
from [8bf4e0ee](https://github.com/fantuz/recordbox/tree/8bf4e0eef636c45933805f8b654f9069b303418f/experiments/delay-safety).
It adds fractional stereo taps and a five-millisecond crossfade. During a
transition the engine keeps the latest pending delay time. It bounds feedback
and stored history and clears invalid samples per channel.

Rust 1.100.0 on Windows x64 MSVC passed seven optimized tests with warnings
denied. They cover repeat timing, fractional taps, retargeting, invalid
samples and recovery, and ring reset at multiple rates. The optional
microbenchmark was skipped in this run. The prototype is outside the Cargo
workspace and the live mixer. Callback deadlines, physical playback and
the behavior alongside other FX remain unevaluated.

## Licensed options examined

- [FunDSP at 5595840](https://github.com/SamiPerttu/fundsp/tree/559584043aa3369e92d5aad12a5e3b003cfacfd5) is Rust and dual-licensed MIT or Apache-2.0. Its [tap implementations](https://github.com/SamiPerttu/fundsp/blob/559584043aa3369e92d5aad12a5e3b003cfacfd5/src/delay.rs) provide interpolated reads. Their sample-rate setup resizes/clears the ring, and their sample loop writes inputs directly. A Recordbox adapter would need to configure and allocate off-thread and validate both audio and delay modulation before calling into it.
- [DaisySP's MIT-licensed DelayLine](https://github.com/daisyaudio/DaisySP/blob/master/Source/Utility/delayline.h) is a small fixed-capacity C++ line with interpolated reads. It also stores samples directly and does not provide feedback validation by itself. Consider it only if a C++ dependency or an attributed port is already warranted; the bound and sanitization still belong to the host.

Prefer the standalone Rust design for the first evaluation. These libraries are candidates for delay storage/interpolation, not drop-in substitutes for Beat FX's routing, tempo quantization or sonic behavior. No third-party code was added.

## Acceptance before selecting a replacement

Keep tests for a bad input, a bad stored tap, non-finite delay/feedback controls, recovery of the next clean impulse, and unaffected stereo channels. Also verify fractional and four-second taps, rate changes, quick tempo reversals, disable/re-enable, long tails and bounded feedback. Compare four busy decks at 48 and 192 kHz with the same settings, reporting allocated memory, p95/p99 callback time and missed deadlines. Four seconds of stereo f32 at 192 kHz alone needs about 5.9 MiB per line before padding. Do not add a runtime dependency or replace the current echo until it meets those checks.

See the [independent FX roadmap](FX-INTEROPERABILITY-ROADMAP.md) for the opt-in
app adapter and its performance, listening and interoperability gates.
