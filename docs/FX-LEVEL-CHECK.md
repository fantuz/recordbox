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

The [Windows recorded music comparison](FX-MUSIC.md) repeats the test
against the tagged 0.11.2 mixer on two credited recordings and checks the
aligned WAVs from each build.

## Reproduce the live level matrix

The device-free `beat_fx_live_level_matrix` test renders the first bar of the
built-in Night Drive demo through the Performance mixer. It starts with
100 ms of bypass, switches on the effect, then captures one second at the
recorder ring and at the stereo output after the master limiter. Trim, deck
faders and recording gain stay at unity. Source gain is 0.25 and master
volume is 0.75. The headphone cue must match bypass sample for sample.

Set `RECORDBOX_FX_RENDER_REPORT_DIR` to an absolute directory, run the test,
then run `python packaging/check_fx_level_takes.py <directory>`. The report
`beat-fx-levels.json` includes ten 100 ms RMS changes per take, the first
changed frame, peak levels and the settled RMS change over 700–1000 ms.
It compares 15 individual effects and a two-slot Echo plus Reverb chain
at 25%, 50% and 75% on Deck 1, Deck 2 and Master at 44.1, 48 and 96 kHz.
The 48 kHz Echo and chain cases repeat at 128 and 512 frames. A separate
stereo kick and chord test peaks at 0.99 before the stacked effects.

The WAV files are aligned PCM16 copies of both taps for Master at 48 kHz,
512 frames. The checker runs the same comparison as above and writes
`beat-fx-levels.csv`. It rejects missing takes and any 100 ms window whose
PCM delta differs from the float measurement by more than 0.05 dB. The
test verifies unity dry gain before the 125 ms Echo repeat, then checks
that a repeat becomes audible. The transitions in the Spiral and Reverb
families can deliberately attenuate dry sound. These results cannot identify
the original listener's effect or measure a physical audio output.

On the fixed demo passage the first 100 ms must stay within 0.75 dB below
bypass and the last 300 ms within 0.5 dB below bypass on both taps. At
75% SPIRAL DOWN and REVERB DOWN deliberately reduce the dry signal above
centre (`rmx_spiral_law` and `down_dry`). Both windows have a separate
−3.5 dB lower bound for those two cases. These regression limits apply to
the fixture. The mixer adds no automatic gain and still permits deliberate
cuts on other effects.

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
settled depth and the measured RMS ratio at each position. A test-only
meter records the live difference from dry before the final blend in
`pre_blend_delta_rms`. The ratio of the output difference to this input
(`blend_rms_ratio`) must be within 0.001 of 0.0625, 0.25 and 1.0 respectively.
The test also limits the blend change to 0.0064 per sample during rapid
7-bit turns.

The separate `preset_rms_ratio` compares live and preset differences from
dry wherever the reference is audible. That comparison includes changes
in the sound of the effect itself. For example, REVERB DOWN interpolates
its reads on the default live path and uses whole frames on the 48 kHz
preset path. A 25% live blend can therefore exceed 25% of the preset
difference. The feedback field is the rack's common
loop target. Some cores have their own feedback. A quarter blend at centre
does not establish a quarter of the perceived loudness or prove that every
modulation is click-free. Repeat the listening check on the actual X1.
