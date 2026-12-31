# FX and playback sound report

One report measures how every Beat FX and the deck and recorder paths sound, from synthetic
signals, on every CI run. It answers [#182](https://github.com/fantuz/recordbox/issues/182)
(an FX render job, a benchmark and a baseline) and
[#123](https://github.com/fantuz/recordbox/issues/123) (deck resampling, key lock, recorder
dither and high rates). The comparison with rekordbox 7.3.0, which needs the maintainer's PC,
is in [FX-AB-REKORDBOX.md](FX-AB-REKORDBOX.md).

It sits beside two existing checks: the [Beat FX quality baseline](FX-QUALITY-BASELINE.md)
(one 440 Hz tone, clicks by second difference, block-size dependence, in every test run) and
the [offline render](FX-OFFLINE-RENDER.md) (seven kinds at three rates and two block sizes).

## What is measured

**Beat FX** (`app/src/fx/fx_sound_report.rs`). Each of the 36 kinds runs on deck 0 through a
rack prepared as the interface prepares it (`lock_prepared_at`), on the live path, with
denormals flushed as in the audio callback. LEVEL 0.55, 120 BPM, default beat value and
knobs, quantize off, single mode where the kind has it, 256-frame blocks.

| Measurement | Signals and rates | Figures |
|---|---|---|
| Signal renders | A band-limited impulse (-6 dBFS peak, the same continuous-time signal at every rate), a 20 Hz to 20 kHz log sweep (-12 dBFS), pink noise (about -26 dBFS RMS) and a click track at 120 BPM, at 48 kHz. 250 ms of silence first, with the effect already ON. | Peak (dBFS), RMS (dBFS), integrated loudness (LUFS, the recorder's EBU R128 meter) and overs (samples above full scale). |
| Decay | The impulse, with the effect left ON for 5 s. | The time until the output stays 40 dB below its loudest 10 ms window. "≥" marks a decay longer than the render. |
| Tail after OFF | The sweep, noise and click track, switched OFF on the sample where the signal ends, then 3 s of silence. | The time until the output stays 40 dB below its level in the last 500 ms before OFF (the [#156](https://github.com/fantuz/recordbox/issues/156) question). |
| High rates | The impulse and the sweep at 96 and 192 kHz. | The same figures; the summary shows the sweep's loudness against 48 kHz and the decay at each rate. |
| Clicks | A 440 Hz sine at -12 dBFS: switch-on, a LEVEL step 0.55 to 0.85, a beat-value step, a knob-1 step (single mode only), bypass (the deck unassigned with the effect ON), its end, and switch-off. Each event has 3 s to itself, its **transition window**: the longest RELEASE FX at 120 BPM (BACK SPIN's 4 beats, 2 s; VINYL BRAKE 3/4 beat, ECHO 1 beat) and a 1 s margin, so the end of a release, a repeat of a click or a cut tail falls inside it. 500 ms of the effect's steady sound follow, which are the **settled** window after this event and the **before** window of the next. 25 s per kind. | Over each of the three windows: the largest step between adjacent samples, in dB relative to the clean carrier's largest step (0 dB: nothing stands out), which grows with the level; and the **step crest**, each step against the RMS of the steps within 2.5 ms on either side, the largest of these, which doesn't. A clean sine reads about 3 dB at any level, a hard cut about 23 dB whether the signal was loud or quiet, and a steady zipper about 15 dB in every window. A level that doubles over 10 ms hardly moves it (`sound_measure::step_crest_db`). |
| CPU | Pink noise with the effect ON, 512-frame buffers, at 48 and 192 kHz. | Median, p99 and maximum time of `Rack::process` per buffer, in µs and as a share of the buffer period. |

**Playback and recorder** (`app/src/audio/playback_sound_report.rs`).

| Measurement | How | Figures |
|---|---|---|
| Deck resampling | `render_deck` with the sinc tables prepared as for live playback, key lock off at tempo -50, -16, -6, 0, +6, +16 and +50 %: 44.1, 48 and 96 kHz files on a 48 kHz output, and 44.1 kHz files on 96 and 192 kHz outputs. A 997 Hz tone and a high tone (16 kHz, or 30 kHz in 96 kHz files) at -6 dBFS. 997 Hz, not 1 kHz, so the tone's period is no whole number of samples. | THD+N (everything but the tone, relative to it), the tone's gain, and the strongest predicted spur: the high tone's first image `(file rate - tone) × tempo` folded at the output rate, or its alias when the pitched tone is above the output's Nyquist. |
| Key lock | Master Tempo on, 48 kHz file and output, 997 Hz: tempo -50 to +50 %, and key shifts of -12, -1, +1 and +12 semitones. | THD+N over one second, and over 100 ms windows the median, the worst and the spread of the tone's level. Over a whole second the fit counts the splices' phase jumps as noise, so a figure near 0 dB means the phase wanders, not that the tone is gone; the windows show what happens within a run of grains. |
| Recorder conversion | 997 Hz at 44.1 kHz through the WAV writer’s seeded `Pcm16::convert`. Each tone starts with a new writer state. The shipped series is `recorder_pcm16`. The older `recorder_to_i16` series tracks the plain rounding helper. The reference conversions are plain rounding and TPDF dither at 16 and 24 bits, plus JUCE’s 24-bit conversion. Tones at -60 dBFS, about one LSB and below one LSB, and silence. | The error's DC offset (LSB), the error's RMS (the noise floor, dBFS), the harmonics in the output and the tone's gain. |
| Recorder resampler | `recorder::Resampler` from 48, 96 and 192 kHz devices into the 44.1 kHz file. | 997 Hz THD+N, 18 and 20 kHz retention, and the alias of an ultrasonic tone (23 kHz from 48 kHz, 30 kHz from 96 and 192 kHz). |

## Deck regression checks

The tests in `audio::resample_tests` complement the report for #123. The
48 kHz key lock check uses a 997 Hz tone at ±6, ±16 and ±50% with identical
channels and again with opposite polarity. Every 100 ms window must keep
the level within 0.1 dB and the residual below −40 dB relative to the tone.
A separate 96 to 48 kHz check sweeps 30 to 42 kHz and limits the folded
signal to −85 dB relative to the input.

WSOLA filters the alignment signal before decimation, selects the stronger
mid or side signal for both channels, and refines the lag to a fraction of
a frame. This keeps the two channels together even when the mono sum vanishes.
Where that search would cost more than it does at 48 kHz (a 96 or 192 kHz
output, or a file above 48 kHz) it runs coarse first ([#317](https://github.com/fantuz/recordbox/issues/317)):
the best lag on a grid of c frames, scored over a template point every 2c
frames low-passed to match and keeping two grid lags clear of each end, then
every lag within c of it at full resolution, then the parabola. Outputs at
44.1 and 48 kHz with files up to 48 kHz keep the full search and the same
output. `keylock_grain_search_work_stays_at_the_48khz_cost_at_higher_rates`
counts the multiply-adds per grain at seven rate pairs and allows 1.6 times
the 48 kHz search (it was up to 14.6 times, at 192 kHz).
`keylock_tones_stay_clean_at_96_and_192khz` requires THD+N below −75 dB at
997 Hz for 96 kHz files on 96 kHz, 44.1 kHz files on 192 kHz and 192 kHz files
on 192 kHz, at ±6 and ±16 %, and at 4993 Hz below −60 dB (−40 dB for the
44.1 kHz file, whose 4993 Hz at ±16 % reads −43 dB before and after). Before,
the 44.1 kHz file on 192 kHz read −51 dB at 997 Hz and −34 to −45 dB at
4993 Hz at ±6 %: the full search's best lag sometimes sat at an end of its
range, a fraction of a frame off the peak. It now reads −84 and −52 dB. At
96 and 192 kHz the whole-second figures moved from −79 to −97 dB to −69 to
−100 dB, the worst 100 ms windows by at most 5.2 dB (−92.8 dB or lower at
997 Hz); 48 kHz is unchanged.
`keylock_grain_joins_hold_phase_at_96_and_192khz` repeats the opposite-polarity
check at those rates, and `keylock_joins_on_music_match_the_full_search_at_high_rates`
compares how well each grain continues the last on a synthetic chord, bass
and hi-hat with the full search at 44.1 and 48 kHz.
The checks measure synthetic signals. They do not assess drum transients by
ear or establish parity with a recording from rekordbox.

## Recording and sampler regression checks

- **Recording peaks ([#120](https://github.com/fantuz/recordbox/issues/120)).**
  The REC tap protects both sources at the device rate. Conversion to 44.1 kHz
  can create new peaks, so the writer applies linked stereo gain after conversion
  and before dither. One envelope covers the entire take, including the last
  buffered samples. `recorder_writer_links_stereo_peaks_reconstructed_by_src`
  sends a 96 kHz square with a quieter, inverted right channel through the WAV
  recorder. It checks that the converter alone produces overs, the encoder sees
  none and the file preserves the channel ratio within rounding and dither
  error. This measures sample peaks. It makes no analog true-peak guarantee.
- **Recording timing ([#123](https://github.com/fantuz/recordbox/issues/123)).**
  At 32 kHz the file clock steps through 441 fractional positions. Selecting
  the preceding row from a 256-phase table creates a periodic timing error.
  The converter interpolates adjacent rows for ratios above that cap. Common
  48, 96 and 192 kHz inputs keep their exact 147 phases.
  `recorder_src_preserves_fractional_timing_with_a_bounded_table` subtracts
  a 13 kHz sine/cosine pair at the file clock from conversions of the same
  signal at 32, 47.999 and 64 kHz. The maximum stereo error away from the
  padded ends must stay below 0.00005 of full scale.
- **Sampler levels ([#122](https://github.com/fantuz/recordbox/issues/122)).**
  Direct pads and effect returns use the same 5 ms ramps for GAIN, volume and
  headphone level. `sampler_sends_ramp_for_five_ms_on_direct_and_fx_paths`
  checks adjacent samples, exact endpoints and matching output at 48, 96 and
  192 kHz with callback sizes of 1, 37 and up to 1024 frames. The headphones-only
  route cuts master output immediately. Scripted silence cuts both sends,
  including effect tails. Deck SILENT remains an immediate safety gate to keep
  excluded audio out of the mix and recording.

## rekordbox parity as a dimension

The report renders every Beat FX twice with the live `rekordbox_parity` preference
([#180](https://github.com/fantuz/recordbox/issues/180)) off and on. The first run uses
Recordbox’s default transitions. The second uses the rekordbox settings implemented
in `LiveSound`. This comparison measures two Recordbox modes. Comparing either one
with rekordbox itself requires [a recording from rekordbox](FX-AB-REKORDBOX.md).

Each mode has its own signal, event and CPU rows. The gate compares the signal and
event rows for each mode with the same mode in the committed baseline. When the
baseline has only the earlier off mode, the first combined run lists the on mode
as new. Review that run and regenerate the baseline to cover both modes.

## Reference for the new echo decay and release tails

The [Linux run for #258](https://github.com/fantuz/recordbox/actions/runs/50577673626/job/156063662858)
established separate references for parity off and on. The previous reference
covered only parity off. Its [review](https://github.com/fantuz/recordbox/pull/258#issuecomment-7880712148)
recorded 48 improvements and 35 accepted differences.

- ECHO and PING PONG reached +1.69 dBFS inside the rack. The repeats can build up
  when LEVEL sets the blend independently of feedback. The output limiters handle
  those peaks. A separate eight-second test allows up to +3.65 dBFS inside the
  rack and requires zero samples above full scale after the limiter.
- Of 33 higher step crests in UP ECHO, DOWN ECHO, CRUSH ECHO and ENIGMA JET,
  23 occurred during sustained sound. The remaining ten transitions were at
  most 1.20 dB above the adjacent sound. The new reference keeps these longer
  tails and changed attacks. Comparing each window against its own history
  still uses the same 1.5 dB tolerance.

The sample counts are measured before output limiting. The listening checks
for gain changes on a second deck and for effects downstream of the echo are
separate from this report.

## Rows that stand out without a click at the change

The 2026-12-20 reference had a few parameter-step rows above the 3 dB that
`fx_transition_tests` allows. These were fixed for
[#173](https://github.com/fantuz/recordbox/issues/173) with rekordbox parity off and
have tests there: REVERB's ROOM SIZE knob (+12.7 dB), REVERB UP's and REVERB DOWN's LEVEL
(+8.4, +3.5), and the end of a bypass for PHASER and FILTER (+7.2, +3.3). Two others are no
click at the change:

- LPF ECHO's knob with parity off (+6.3 dB) predates the per-sample ECHO MIX ramp; it now
  reads +0.1 dB. With parity on it keeps rekordbox's step.
- REV ROLL's beat value and DUTY (+5.1 and +4.0 dB, both parity modes). The new beat
  value makes a two-beat roll whose sound has a seam (9.2 dB) once a second, at +0.5, +1.5
  and +2.5 s after the change; both 500 ms texture windows miss it, and the DUTY step
  falls 38 frames before the next one. The change itself reads 0.3 dB above the texture
  before it. The seam comes with REV ROLL's roll at that length and is left as it is.

## Where it runs and what fails

The **FX sound report** step in the Linux CI job runs both ignored tests, writes
`fx-sound.json` and `playback-sound.json` to `reports/fx-sound/`, and runs
`packaging/fx_sound_report.py`. That puts the summary in the job summary, writes
`sound-report.json` (both reports and the gate result) and uploads everything with the other
reports.

The step runs last in the job, after Clippy, so a failing gate skips no other check. It
**fails** on a regression in clicks or overs against `packaging/fx_sound_baseline.json`:

- an event whose step crest rose more than 1.5 dB in any of its three windows: its
  transition, the steady window before it or the one after it. The crest doesn't move with
  the level, so louder echo repeats (#180's decay change) are no click, while a hard cut of a
  loud wet signal is one, and so is a steady zipper whose neighbours rise with it. A silent
  window counts as a clean sine (3 dB);
- a render with more samples above full scale than the baseline, at any peak: the gate runs
  on one pinned runner and toolchain, so the count is exact;
- a kind, signal or event that is in the baseline but no longer measured;
- a report section (fx or playback, or one of their tables) that the baseline lacks or holds
  as null, so nothing would gate it.

Every step move over 1.5 dB (the largest step over the transition, before or settled) is
listed as a change, and so are other figures that move beyond their tolerance: peak, RMS and
loudness ±1 dB, decay and tail ±20 % (at least 50 ms), THD+N, spurs and harmonics ±3 dB, gains
±0.5 dB, the conversion's DC ±0.05 LSB. Gated figures that improved by more than the tolerance
(a crest down 1.5 dB, fewer overs) are listed under **improved**, as a reminder to lock them in:
until the baseline is regenerated, a fixed click could come back unnoticed. CPU times are
reported and never compared.

The summary's **worst transient** is the event whose transition stands out most above the
effect's own texture, in step crest: before it for switch-off and bypass, after it for
switch-on and bypass end, and the spikier of the two for parameter steps.

To run it locally (about a minute in a test build):

```bash
RECORDBOX_FX_RENDER_REPORT_DIR=$PWD/reports/fx-sound cargo test --manifest-path app/Cargo.toml --locked --bin recordbox -- --ignored --exact --nocapture --test-threads=1 fx::fx_sound_report::fx_sound_report audio::playback_sound_report::playback_sound_report
python packaging/fx_sound_report.py --fx reports/fx-sound/fx-sound.json --playback reports/fx-sound/playback-sound.json --baseline packaging/fx_sound_baseline.json --markdown reports/fx-sound/summary.md
```

## Changing the baseline

When a change is meant to alter how an effect or the playback path sounds, regenerate the
baseline from the new reports and commit it with the change, so the review shows each figure
move:

```bash
python packaging/fx_sound_report.py --fx reports/fx-sound/fx-sound.json --playback reports/fx-sound/playback-sound.json --write-baseline packaging/fx_sound_baseline.json
```

`--write-baseline` first compares the new figures with the baseline it replaces (or with
`--baseline`, if given):

- it prints every regression it would bless and **writes nothing** unless
  `--accept-regressions` is given. Say in the PR which regressions were accepted and why. An
  old baseline that can't be compared (another schema, unreadable) also needs the flag;
- it prints every improvement it locks in (`TIGHTENED`) and every listed change (`CHANGED`),
  so the review sees what moved;
- a section the given reports don't cover (`--fx` alone) is kept from the old baseline, and a
  section the old baseline lacked is added.

Generate the baseline from the CI artifact, since CI's runner is the one it is compared on:
download the run's `checks-<sha>` artifact (`gh run download <run id> -n checks-<sha>`) and
pass its `fx-sound/sound-report.json` with
`--report sound-report.json --write-baseline packaging/fx_sound_baseline.json`. The gate writes
that file even when the baseline is unusable. The artifact's `fx-sound/fx-sound.json` and
`fx-sound/playback-sound.json` work too, with `--fx` and `--playback`.

Where the artifact can't be fetched, use the job log: the step also prints `sound-report.json`
there, gzipped and base64-encoded between `FXSOUND-REPORT-BEGIN` and `FXSOUND-REPORT-END`.
Save the "Tests and lint report" job's log (`gh api repos/<owner>/<repo>/actions/jobs/<job
id>/logs > job.log`, or `gh run view <run id> --log --job <job id> > job.log`) and pass it in
place of the JSON: `--report job.log --write-baseline packaging/fx_sound_baseline.json`.

## Determinism

- **Sound figures** come from fixed signals, seeded noise, fixed event positions on block
  boundaries and the callback's floating-point mode. They are identical from run to run on one
  platform and toolchain. Another libm (macOS, Windows) or compiler can move the last bits of
  `sin`, `exp` and `tan`, which the tolerances absorb. The gate runs on Linux only.
- **Overs** are counts, so a sample on the threshold could flip between platforms. The gate
  runs on one pinned runner and toolchain, where they don't, so any increase fails.
- **CPU times** are not deterministic: shared runners, a debug test build (opt-level 2),
  frequency scaling and other jobs move them. They are never gated. Compare release builds on
  one machine for decisions ([PLAYBACK-PERFORMANCE.md](PLAYBACK-PERFORMANCE.md)).
- **Not covered:** the complete audio callback (decks, mixer, limiter together), Sound Color
  FX, PAD FX and MERGE FX, block sizes other than 256, real devices and listening.
