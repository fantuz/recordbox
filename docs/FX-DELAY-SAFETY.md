# A safe delay core for Beat FX

The rack guard contains a non-finite result, or a panic, after it leaves an effect. It prevents a bad deck bus from corrupting a sum, and keeps that bus dry. About a second later the interface replaces the faulted rack with a freshly prepared one, so no stale delay history returns. A rebuild that cannot be prepared or published counts as an attempt and waits a second before the next, so it is neither retried nor reported on every frame. After three automatic attempts within a minute it stops and leaves the effects bypassed until **Reset FX rack** (Preferences → Controller → Effect), so a persistent fault cannot keep switching the effects on and off.

## Feedback checks

SPIRAL, SPACE, DUB ECHO, JET, ENIGMA JET, MOBIUS and the MERGE pitch echoes now check samples inside their delay paths. Invalid inputs or history taps contribute silence. SPACE checks both inputs before the shared mono sum. A new MERGE pitch release invalidates the old delay history at the write cursor and never reads an unwritten frame.

At 48 and 96 kHz the tests compare NaN and both infinities with silence at the same sample. Check the healthy channel and subsequent repeats together. A finite output alone could hide a muted or missing repeat. Automatic recovery and its limit are tested in `fx_health.rs`. The cost of a reverb tail decaying into silence with and without denormal flushing was measured in #154 (REVERB on silence: 98 ns per frame flushed, 769 unflushed, 48 kHz, 512-frame buffers, Linux x86-64); `fx_ab_bench` guards the flushed figure in CI.

## Independently authored option

Start with one stereo feedback echo, not a replacement for the full rack. Use a bounded ring allocated before opening the stream. Verify delay time, rate and feedback targets before using them, and substitute silence for a non-finite input or stored tap. Check the feedback result before storing it. Keep the dry signal and channel positions independent. At steady settings, a clean impulse must produce repeats with the expected delay and decay. For time changes, crossfade old and new reads instead of sliding directly through the buffer. Reset or replace the history outside the callback on an output-rate change. Keep the rack guard as a second line of defense.

A standalone integer-tap prototype verified exact four-second repeats and stereo gain through three turns at 44.1, 48, 96 and 192 kHz. A second test verified that invalid history in one channel does not spoil the other channel and a fresh impulse can produce clean repeats. This is feasibility evidence only: the prototype does not implement fractional taps, tempo changes or the FX rack, and is not shipped.

## Licensed options examined

- [FunDSP at 5595840](https://github.com/SamiPerttu/fundsp/tree/559584043aa3369e92d5aad12a5e3b003cfacfd5) is Rust and dual-licensed MIT or Apache-2.0. Its [tap implementations](https://github.com/SamiPerttu/fundsp/blob/559584043aa3369e92d5aad12a5e3b003cfacfd5/src/delay.rs) provide interpolated reads. Their sample-rate setup resizes/clears the ring, and their sample loop writes inputs directly. A Recordbox adapter would need to configure and allocate off-thread and validate both audio and delay modulation before calling into it.
- [DaisySP's MIT-licensed DelayLine](https://github.com/daisyaudio/DaisySP/blob/master/Source/Utility/delayline.h) is a small fixed-capacity C++ line with interpolated reads. It also stores samples directly and does not provide feedback validation by itself. Consider it only if a C++ dependency or an attributed port is already warranted; the bound and sanitization still belong to the host.

Prefer the standalone Rust design for the first evaluation. These libraries are candidates for delay storage/interpolation, not drop-in substitutes for Beat FX's routing, tempo quantization or sonic behavior. No third-party code was added.

## Acceptance before selecting a replacement

Keep tests for a bad input, a bad stored tap, non-finite delay/feedback controls, recovery of the next clean impulse, and unaffected stereo channels. Also verify fractional and four-second taps, rate changes, quick tempo reversals, disable/re-enable, long tails and bounded feedback. Compare four busy decks at 48 and 192 kHz with the same settings, reporting allocated memory, p95/p99 callback time and missed deadlines. Four seconds of stereo f32 at 192 kHz alone needs about 5.9 MiB per line before padding. Do not add a runtime dependency or replace the current echo until it meets those checks.

See the [independent FX roadmap](FX-INTEROPERABILITY-ROADMAP.md) for the opt-in
app adapter and its performance, listening and interoperability gates.
