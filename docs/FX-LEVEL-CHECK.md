# Compare an FX level drop

For an audible drop when engaging Beat FX, compare recordings of the same
passage, at the same trim, fader and output rate. Record a bypass take, then
one FX at a time at 25%, 50% and 75%. Note the effect, slot, target deck or
Master, sample rate and buffer size. Keep a separate capture of the actual
output if possible; the internal recording tap cannot see downstream changes.

From the repository root, use aligned 16-bit PCM WAV takes:

```sh
python packaging/compare_fx_levels.py bypass.wav effect-50.wav --window-ms 100
```

The CSV gives dry/wet RMS, wet-minus-dry RMS and sample peaks in dBFS.
Silence produces a blank value, not an arbitrary gain change. It does not
measure perceptual loudness, align tracks, or change gain. If needed, select
known aligned markers with `--dry-start`, `--wet-start` and `--frames`.
Use the first windows to inspect engagement and the later windows for
steady-state behavior. Trans and Filter can deliberately attenuate; a level
difference is not by itself evidence of a defect. See [#148](https://github.com/fantuz/recordbox/issues/148).

## Repeatable Beat FX measurements

The serial CI test `all_beat_fx_depth_positions_and_rapid_turns` writes
`fx-render/fx-depth.json` into the test reports for #107. Use
`RECORDBOX_FX_RENDER_REPORT_DIR` to choose a local report directory. Each of
the 36 effects gets a fresh rack at 25%, 50% and 100% with a 440 Hz stereo
tone at 48 kHz, 512-frame blocks and 2.5 seconds of audio. The reference is
the current unscaled preset path. The live measurement uses the default
100% ceiling. Each live row records both Beat FX sound switches in
`live_sound`. With both off, echo decay is independent of LEVEL and live
delay changes crossfade. These are two routing modes in one build.

Peak and RMS use linear sample units. Delta measures output minus dry,
including intentional cuts and phase cancellation. The test checks the
settled depth at each position. At half depth the RMS difference from dry
may reach at most 25.1% of the unscaled difference for each effect on this
tone. The test also limits the blend change to 0.0064 per
sample during rapid 7-bit turns. The feedback field is the rack's common
loop target. Some cores have their own feedback. A quarter blend at centre
does not establish a quarter of the perceived loudness or prove that every
modulation is click-free. Repeat the listening check on the actual X1.
