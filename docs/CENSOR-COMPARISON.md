# Compare Active Censor monitoring

[Issue #179](https://github.com/fantuz/recordbox/issues/179) asks what a DJ
hears on the channel CUE and sees on the channel meter during ACT. CENSR.
[Recordbox](FX-LIVE-CONTROLS.md#active-censor-monitoring) monitors the
processed deck before the fader. **AlphaTheta capture status — NOT RUN.**
The Windows x64 package job runs the probe through Recordbox's own mixer.
The checker also has independent synthetic controls.

AlphaTheta's rekordbox 7.3.0 manual shows the [Active Censor
controls](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=139)
and [channel meter and headphone controls](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=147).
It describes a pre-fader meter but does not specify which side of Active
Censor feeds either monitor. [Pioneer support](https://forums.pioneerdj.com/hc/en-us/community/posts/900001366126-Certain-Pad-FX-not-working-when-connecting-my-DDJ-800-to-my-computer)
explains why ordinary Pad FX can behave differently in CUE and MASTER.
Test ACT. CENSR itself.

The manual specifies [reverse bypass](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=139),
[IN and OUT](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=210)
and [all-stem coverage](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=216).
The Recordbox regressions check these separately from the tap order.

## Inspect the Recordbox reference

The Windows x64 audio artifact includes a `censor` folder. It holds the
generated probe, master and CUE takes, the checker result and
`channel-meter.csv`. The native test logs the two channel-meter inputs
at 10 ms intervals. It checks the level with the fader closed and with CUE
off, suppression during V.BRAKE and recovery after OUT. The CSV reads
the meter signal in the mixer. It cannot establish a different application's
display behavior. Use the same probe for the external test.

## Prepare a disposable session

From the repository root, choose a new file outside any watched library.

```sh
python packaging/compare_censor_monitor.py probe probe.wav
```

1. In a disposable profile, load only this 20 s file on deck 1. Use
   Performance mode, internal mixer, normal speed, 120 BPM, neutral EQ,
   unity trim and no other processing. Disable quantize and auto cue.
   Start at file time zero, including the leading silence.
2. Mark ACT. CENSR IN at 12.000 s and OUT at 16.000 s. Choose V.BRAKE
   1/16 and enable the region. Leave the channel fader fully open, the
   crossfader through, channel CUE on, MASTER CUE off and headphone
   MIX fully toward CUE. Keep output gains fixed. Use conservative levels
   for the steady test tones.
3. Route MASTER and headphones to independent stereo pairs. One existing
   four-channel or larger virtual loopback can do this without a controller.
   In a separate recorder capture both pairs simultaneously. A master-only
   recording, headphone mix with MASTER, or external mixer is unsuitable.
   Record the channel meter on screen separately. Keep personal information
   and library contents out of captures.

## Play once and check the routing

| Track time | Action | Expected observation |
| --- | --- | --- |
| 0–3 s | Start with both paths open | A 1200 Hz marker, then 400 Hz left and 600 Hz right on both pairs |
| 3–6 s | Close the channel fader, leave CUE on | MASTER quiet, CUE and channel meter active at 4–5 s |
| 6–7 s | Reopen the fader | Both paths active by 6.5 s |
| 7–10 s | Turn off channel CUE | CUE quiet, MASTER and channel meter active at 8–9 s |
| 10–12 s | Turn channel CUE on again | Both pairs at the original level by 11 s |
| 12–16 s | Leave all controls alone | MASTER slows and stops. Observe CUE and the channel meter independently |
| 16–20 s | Wait for the original signal and end marker | Both pairs recover, then a 1600 Hz marker |

Export two stereo 48 kHz PCM16 WAVs of exactly 960,000 frames each,
without normalization or individual edits. Trim both together. The first
marker spans 0.20–0.50 s and the last spans 19.50–19.80 s. Keep the
marker edges within 20 ms of these times.

```sh
python packaging/compare_censor_monitor.py compare master.wav cue.wav
```

The checker requires both timing markers, the opposite routing controls,
normal levels before and after the effect, and a slowed transition into
quiet on MASTER. It checks both sides separately against their own baseline
and reports the loudest 100 ms RMS change per side over 13.0–15.8 s.
JSON `null` means digital silence in every measured block.

- **processed** requires a slowed onset and at least 36 dB of attenuation
  in every measured CUE block.
- **dry** requires the original tone at onset and in every measured CUE
  block, within approximately 1 dB.
- **inconclusive** returns exit code 1. Check the reason, timing,
  isolation, clipping and recovery. A missing path, simple mute, mixed
  result or disagreement between sides cannot confirm the tap.

## Record the visual observation separately

Confirm the channel meter stays active at 4–5 s with the fader closed.
Compare its moving segments at 11 s, 14–15 s and 17–18 s. Ignore a held
peak marker. Record whether the segments fall with the brake and recover,
remain steady, or are unreadable. The JSON always leaves the meter
unobserved. Audio alone cannot establish its behavior.

Keep the version, OS, mixer mode, routing, effect, checker output and
timestamped visual evidence together. Repeat in both applications. Report
each path separately, including any mismatch. A V.BRAKE result applies
only to the tested settings and cannot establish all-effect parity.
