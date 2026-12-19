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
| Signal renders | A band-limited impulse (-6 dBFS peak, the same continuous-time signal at every rate), a 20 Hz to 20 kHz log sweep (-12 dBFS), pink noise (about -21 dBFS RMS) and a click track at 120 BPM, at 48 kHz. 250 ms of silence first, with the effect already ON. | Peak (dBFS), RMS (dBFS), integrated loudness (LUFS, the recorder's EBU R128 meter) and overs (samples above full scale). |
| Decay | The impulse, with the effect left ON for 5 s. | The time until the output stays 40 dB below its loudest 10 ms window. "≥" marks a decay longer than the render. |
| Tail after OFF | The sweep, noise and click track, switched OFF on the sample where the signal ends, then 3 s of silence. | The time until the output stays 40 dB below its level in the last 500 ms before OFF (the [#156](https://github.com/fantuz/recordbox/issues/156) question). |
| High rates | The impulse and the sweep at 96 and 192 kHz. | The same figures; the summary shows the sweep's loudness against 48 kHz and the decay at each rate. |
| Clicks | A 440 Hz sine at -12 dBFS: switch-on, a LEVEL step 0.55 to 0.85, a beat-value step, a knob-1 step (single mode only), bypass (the deck unassigned with the effect ON), its end, and switch-off. | The largest step between adjacent samples in the 30 ms after the event, in dB relative to the clean carrier's largest step (0 dB: nothing stands out). The same figure 30 ms before and 300 ms after is in the JSON for context. |
| CPU | Pink noise with the effect ON, 512-frame buffers, at 48 and 192 kHz. | Median, p99 and maximum time of `Rack::process` per buffer, in µs and as a share of the buffer period. |

**Playback and recorder** (`app/src/audio/playback_sound_report.rs`).

| Measurement | How | Figures |
|---|---|---|
| Deck resampling | `render_deck` with key lock off at tempo -50, -16, -6, 0, +6, +16 and +50 %: 44.1, 48 and 96 kHz files on a 48 kHz output, and 44.1 kHz files on 96 and 192 kHz outputs. A 997 Hz tone and a high tone (16 kHz, or 30 kHz in 96 kHz files) at -6 dBFS. 997 Hz, not 1 kHz, so the tone's period is no whole number of samples. | THD+N (everything but the tone, relative to it), the tone's gain, and the strongest predicted spur: the high tone's first image `(file rate - tone) × tempo` folded at the output rate, or its alias when the pitched tone is above the output's Nyquist. |
| Key lock | Master Tempo on, 48 kHz file and output, 997 Hz: tempo -50 to +50 %, and key shifts of -12, -1, +1 and +12 semitones. | THD+N over one second, and over 100 ms windows the median, the worst and the spread of the tone's level. Over a whole second the fit counts the splices' phase jumps as noise, so a figure near 0 dB means the phase wanders, not that the tone is gone; the windows show what happens within a run of grains. |
| Recorder conversion | 997 Hz at 44.1 kHz through `recorder::to_i16`, and through reference conversions the recorder does not offer: round to nearest and TPDF dither at 16 and 24 bits, and JUCE's 24-bit conversion. Tones at -60 dBFS, about one LSB and below one LSB, and silence. | The error's DC offset (LSB), the error's RMS (the noise floor, dBFS), the harmonics in the output and the tone's gain. |
| Recorder resampler | `recorder::Resampler` from 48, 96 and 192 kHz devices into the 44.1 kHz file. | 997 Hz THD+N, 18 and 20 kHz retention, and the alias of an ultrasonic tone (23 kHz from 48 kHz, 30 kHz from 96 and 192 kHz). |

## rekordbox parity as a dimension

Every FX render and event carries a `parity` field, and the summary adds a Parity column when
more than one setting was rendered. The settings come from `PARITY` in
`fx_sound_report.rs`. A tree without the "rekordbox parity" preference
([#180](https://github.com/fantuz/recordbox/issues/180)) renders only its default, "off"
(recordbox's improved transitions), and the report says the switch is absent. Where
`fx::LiveSound` exists, set:

```rust
fn parity_off(u: &mut UnitParams) { u.live_sound.rekordbox_parity = false; }
fn parity_on(u: &mut UnitParams) { u.live_sound.rekordbox_parity = true; }
const PARITY: [Parity; 2] = [Parity { label: "off", apply: parity_off }, Parity { label: "on", apply: parity_on }];
const PARITY_SWITCH: bool = true;
```

then regenerate the baseline. Until the baseline has "on" entries, the gate notes them and
does not fail on them. This was checked on the `fx/defects` branch (`788b3ec`) with these
lines: 576 signal renders and 504 events in 48 s, a Parity column in every table, and the
gate comparing "off" with this baseline and noting "on".

## Where it runs and what fails

The **FX sound report** step in the Linux CI job runs both ignored tests, writes
`fx-sound.json` and `playback-sound.json` to `reports/fx-sound/`, and runs
`packaging/fx_sound_report.py`. That puts the summary in the job summary, writes
`sound-report.json` (both reports and the gate result) and uploads everything with the other
reports.

The step **fails** on a regression in clicks or overs against
`packaging/fx_sound_baseline.json`:

- an event's step more than 1.5 dB above the baseline that also stands out 1.5 dB further above
  the steady steps around it (the 30 ms before and 300 ms after) than in the baseline, and above
  them at all. A step that grows only because the effect got louder, such as echo repeats under
  #180's decay change, is a level change and is listed, not failed;
- a render with more samples above full scale than the baseline and a peak more than 0.1 dB
  higher;
- a kind, signal or event that is in the baseline but no longer measured.

Other figures that move beyond their tolerance are listed, not failed: peak, RMS and loudness
±1 dB, decay and tail ±20 % (at least 50 ms), THD+N, spurs and harmonics ±3 dB, gains ±0.5 dB,
the conversion's DC ±0.05 LSB. CPU times are reported and never compared.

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

The gate notes clicks that improved by more than 3 dB, as a reminder to tighten it. Prefer
generating the baseline from the CI artifact, since CI's runner is the one it is compared on:
download `reports/fx-sound/sound-report.json` from the run's `checks-<sha>` artifact and pass
it with `--report sound-report.json --write-baseline packaging/fx_sound_baseline.json`.

## Determinism

- **Sound figures** come from fixed signals, seeded noise, fixed event positions on block
  boundaries and the callback's floating-point mode. They are identical from run to run on one
  platform and toolchain. Another libm (macOS, Windows) or compiler can move the last bits of
  `sin`, `exp` and `tan`, which the tolerances absorb. The gate runs on Linux only.
- **Overs** are counts, so a sample on the threshold could flip between platforms; the gate
  therefore also needs the peak to rise.
- **CPU times** are not deterministic: shared runners, a debug test build (opt-level 2),
  frequency scaling and other jobs move them. They are never gated. Compare release builds on
  one machine for decisions ([PLAYBACK-PERFORMANCE.md](PLAYBACK-PERFORMANCE.md)).
- **Not covered:** the complete audio callback (decks, mixer, limiter together), Sound Color
  FX, PAD FX and MERGE FX, block sizes other than 256, real devices and listening.
