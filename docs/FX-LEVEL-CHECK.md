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
