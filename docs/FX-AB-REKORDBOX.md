# Comparing Recordbox's effects with rekordbox 7.3.0

The [sound report](FX-SOUND-REPORT.md) measures Recordbox alone, in CI. This procedure compares
it with rekordbox 7.3.0 by ear and by measurement, as asked in
[#182](https://github.com/fantuz/recordbox/issues/182). It needs a PC with both applications,
so the maintainer runs it by hand.

These are black-box measurements of the audio each application plays. Nothing of rekordbox is
disassembled or copied, and **no rekordbox recording is committed**: keep the takes on the
capture PC and post only the JSON and Markdown results in #182.

## What you need

- One computer with rekordbox 7.3.0 and the Recordbox build under test, the same audio
  device and driver for both, and a way to record that device's output without resampling:
  - an interface with a loopback input;
  - a virtual audio cable used as both applications' output;
  - WASAPI loopback recording of the output device, with the Windows device format set to
    the session's rate and 24-bit, system sound effects off and the volume at 100 %;
  - or a cable from an output to an input of the same interface.

  Use the same route for every take of both applications.
- A recorder that writes WAV at the session's rate in 24-bit PCM or 32-bit float (Audacity,
  Reaper or similar), with no normalisation or dither.
- Python 3.10 or later; the script needs nothing else.
- A MIDI controller or sequencer mapped to the same controls in both applications if you want
  LEVEL at exactly 50 % (CC value 64). A knob turned fully clockwise gives 100 % without one.

## 1. Make the test track

```bash
python packaging/fx_ab_rekordbox.py signal --out ab --rate 48000
python packaging/fx_ab_rekordbox.py signal --out ab --rate 96000
```

Each run writes `ab/fx-ab-signal-v1-<rate>.wav` (stereo, 24-bit) and its timeline JSON with
the file's SHA-256. Keep the takes under `ab/` as well: Git ignores every `ab/` folder, so
rekordbox recordings can't be staged by accident. The track is 60 s at 120 BPM:

| Time | Section | What it measures |
|---|---|---|
| 0–2 s | silence | |
| 2 s | marker: a 10 ms 1 kHz beep at -6 dBFS | alignment, the chain's gain, clock drift (with the end marker) |
| 4 s, silence to 12 s | one impulse at -6 dBFS | impulse response: repeats, their times and levels, decay (ECHO, REVERB, SPIRAL, HELIX loop length) |
| 12–14 s, silence to 16 s | an impulse on each beat | rhythmic repeats |
| 16–24 s, silence to 26 s | 1 kHz sine at -12 dBFS | wet level, clicks when switching or turning knobs |
| 26–34 s, silence to 36 s | 20 Hz–20 kHz exponential sweep at -12 dBFS | frequency response in third-octave bands (FILTER, the echoes' filters) |
| 36–40 s, silence to 44 s | pink noise, about -21 dBFS RMS | wet level, the tail after the noise, a cut tail |
| 44–52 s, silence to 56 s | drum loop (kick, snare, hat) | level and peaks on music-like material |
| 56 s, silence to 60 s | end marker | drift |

## 2. Set up each application the same way

Import the track into both applications and play it on deck 1 only.

- **Track:** set the BPM to 120.00 with the first beat at 0.000 s, in case analysis guessed
  otherwise. Tempo 0 %, Master Tempo off, key shift off, sync off, no loop.
- **Mixer:** Auto Gain disabled (Preferences → Controller → Mixer); deck TRIM at 0 dB; EQ flat
  and the Color FX knob at centre; channel fader at the top; crossfader in the middle or
  THRU; Output Level → Headroom at the same setting in both (the default -12 dB keeps the
  louder effects away from the limiter); master level at 0 dB.
- **Effects:** FX unit 1 assigned to deck 1; Beat FX quantize and the deck's QUANTIZE off, so
  the effect starts when pressed (its beat timing still follows the BPM).
- **Audio:** Preferences → Audio: the same device, sample rate and buffer size in both. Start
  with 48 kHz and 256 frames; then 96 kHz; then 128 and 512 frames for latency and CPU.
- **Recordbox only:** note the "rekordbox parity" setting (Preferences → Controller → Effect,
  once [#180](https://github.com/fantuz/recordbox/issues/180) has shipped it). Record the
  takes with it off, then repeat the effect takes with it on.

## 3. Record the takes

For every take: start the recorder, press PLAY on deck 1, let the track run to the end (60 s)
and stop the recorder. Name the files as in the manifest.

1. **Dry take** (once per application, rate and buffer): no effect. This gives the chain's
   gain and latency, and the playback chain's own response.
2. **Effect takes:** select the effect in FX1, in single mode unless it exists only in multi
   mode (UP ECHO, DOWN ECHO); leave its knobs, buttons and beat value at their defaults; set
   LEVEL to 50 % or 100 %. Press PLAY, and after the marker beep at 2 s, before the impulse at
   4 s, switch the effect ON. Leave it ON to the end. The marker must pass through dry: the
   script aligns on it.
   - Start with the effects #182 names: ECHO, REVERB and SPIRAL (impulse responses), FILTER
     (sweep), HELIX at TIME fully clockwise (the longest loop: the first repeat time), then
     the template's list.
   - For a knob or beat setting other than the default, give it in the take's `knobs` or
     `beat` field.
3. **Switch takes** (optional, for clicks and the tail after OFF, #156): with the effect
   selected but OFF, switch it ON at about 18 s and OFF at about 21 s, while the sine plays;
   switch it ON again at 36 s and OFF exactly as the noise stops at 40 s. The script reports
   the worst steps on the sine and whether the tail after the noise decays or is cut. Mark the
   take `"switching": "manual"`.
4. **Knob ramps** (optional, zipper noise): during the sine, turn LEVEL or FILTER slowly from
   one end to the other with a MIDI CC ramp from a sequencer, the same ramp in both apps. Mark
   it `"switching": "ramp"`; the sine's step figures show zipper steps.

Record CPU from the OS monitor while an effect take plays, and the latency each application
reports for its buffer, in the manifest's `notes`.

## 4. Describe the session

Write one manifest per application, rate and buffer, in the folder with its takes:

```bash
python packaging/fx_ab_rekordbox.py template --app rekordbox --rate 48000 > ab/rekordbox-48k-256/manifest.json
python packaging/fx_ab_rekordbox.py template --app recordbox --rate 48000 > ab/recordbox-48k-256/manifest.json
```

Fill in what the template leaves empty and delete the takes you did not record:

```json
{
 "format": "recordbox-fx-ab-capture-v1",
 "app": "rekordbox", "app_version": "7.3.0",
 "computer": "LENOVO-MAX", "os": "Windows 11 24H2", "audio_device": "…", "driver": "ASIO",
 "sample_rate_hz": 48000, "buffer_frames": 256,
 "capture": {"route": "interface loopback", "recorder": "Audacity 3.7", "bits": 24},
 "settings": {"auto_gain": false, "trim_db": 0, "eq": "flat", "channel_fader": "top",
              "crossfader": "thru", "master_level_db": 0, "quantize": false,
              "beat_fx_quantize": false, "bpm": 120},
 "timeline": "../fx-ab-signal-v1-48000.json",
 "notes": "CPU 4 % with ECHO; reported latency 5.3 ms",
 "takes": [
  {"file": "dry.wav", "effect": null},
  {"file": "echo-l50.wav", "effect": "ECHO", "mode": "single", "level_pct": 50,
   "beat": "default", "knobs": "default"},
  {"file": "echo-switch.wav", "effect": "ECHO", "level_pct": 50, "switching": "manual"}
 ]
}
```

Recordbox effect takes add `"parity": "off"` or `"on"`. Pair takes by effect,
LEVEL and switching mode (steady, manual or ramp). Each combination must be
unique per parity setting. Use separate sessions for different knob settings.

### Check ECHO and REVERB after OFF (#156)

Add `--off` to both template commands for a five-take session per application.
Keep the dry, steady and manual recordings together. Enter the real candidate
version, device, driver, route and recorder. For each manual take record the
observed switch time in `off_ms`, relative to the aligned track start. Use a
timestamped control event or synchronized recording. Leave it blank if unknown.
Do not substitute the target time. Keep the WAV files and manifests local.

```bash
python packaging/fx_ab_rekordbox.py compare ab/rekordbox-48k-256/manifest.json ab/recordbox-48k-256/manifest.json --require-off --markdown off.md --json off.json
```

This checks rekordbox 7.3.0 against Recordbox with parity off at LEVEL 50%.
It requires matching settings, an OFF within 50 ms of the noise ending at
40 s, a clean marker and end clock, and unclipped takes. The table reports
the left channel minus aligned dry. It requires a residual of at least
−60 dBFS before OFF and on the continuous control in the early window.
The early and late windows start 10 and 300 ms after the later of OFF and
the end of the noise, ending at 300 and 1200 ms. Inspect the continuous
tail and switching transients alongside these levels. A low residual can
also mean a quiet or delayed return. Check the original takes before
deciding whether to change the default. A successful run establishes
that measurements were available. It cannot authenticate a control event
or demonstrate audible parity by itself.

## 5. Analyse and compare

```bash
python packaging/fx_ab_rekordbox.py analyse ab/rekordbox-48k-256/manifest.json --markdown rekordbox.md
python packaging/fx_ab_rekordbox.py compare ab/rekordbox-48k-256/manifest.json ab/recordbox-48k-256/manifest.json --json ab-48k-256.json --markdown ab-48k-256.md
```

For each take, `analyse` finds the marker (offset in frames), checks the end marker (drift,
which should be 0 on one device's clock), measures the chain's gain from the dry take and
undoes it, then reports per section:

- **impulse:** the first eight peaks (ms after the impulse, dB relative to it) and the decay
  to -40 dB;
- **sine:** level against the dry signal, the 1 kHz gain, the largest sample step relative to
  the clean carrier's, the worst step's position and its excess over the section's typical
  step;
- **sweep:** the level in third-octave bands against the dry signal (for effects with long
  memory, such as echoes, a band also holds earlier frequencies' repeats);
- **noise:** level, the tail after it to -40 dB, and `tail_cut_ms` when the tail drops by more
  than 20 dB between two 10 ms windows (a cut rather than a decay);
- **drums:** level and peak; and for the whole take, overs (samples at full scale).

`compare` pairs the two sessions' takes and gives the candidate-minus-reference differences,
the sweep's largest band difference and a null figure per section: the aligned, level-matched
difference between the two takes relative to the reference (very negative: the same sound;
0 dB: unrelated). Effects with random modulation never null; compare their other figures.

`marker_s`, where the marker landed in the recording, compares latency between applications
only when recording and PLAY share a clock (for example, a DAW that records and sends PLAY by
MIDI). Otherwise, measure round-trip latency separately with a physical loopback.

## 6. Listen

Make loudness-matched copies of each pair (normalise only these copies, never the takes the
script reads), and run an ABX test with at least 10 trials per effect, for example in
foobar2000's ABX comparator. Record trials and correct answers per effect next to the
comparison when posting the results to #182.
