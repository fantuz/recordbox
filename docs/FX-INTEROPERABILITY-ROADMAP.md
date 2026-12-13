# Independent FX and interoperability roadmap

Performance and precision are release criteria, not reasons to reproduce
another product’s internals. This work uses public guides to describe behavior
a DJ can verify, then tests independently authored implementations with
synthetic audio and libraries. It does not use AlphaTheta code, binaries,
factory samples, or undocumented protocol data.

## The first FX building block

The independent stereo Delay core reads bounded fractional taps, crossfades
between times, and contains non-finite samples inside each channel's feedback
path. The app-side work is deliberately a separate, opt-in master effect. It
does not replace a Beat FX slot or change the order, controllers, or semantics of
the existing rack, Pad FX, Merge FX, or Release FX. A master insert is not a
hardware send/return or a per-deck effect.


In **Performance → Preferences → Controller → Effect**, enable
**Independent Master Delay (experimental)**. Arm it for this session, choose
**Fixed ms** (10–4,000 ms) or ¼, ½, 1, 2 or 4 beats, then set **Wet mix**
(0–100%) and **Feedback** (0–90%) separately. Beat time follows the selected
master deck's effective BPM and uses 120 BPM when it is unavailable; it
does not retrigger on the beat grid. All times are bounded to 10–4,000 ms.
It is not armed after restart or on return from another mode.

A stream owns the effect history. On first use, the UI prepares one
four-second stereo ring for the actual output rate and hands it over on a
bounded channel. That is about 1.35 MiB at 44.1 kHz, 1.46 MiB at 48 kHz,
and 5.86 MiB at 192 kHz; an untouched session does not allocate that history.
The audio callback does not allocate or acquire a new lock for the handoff.
Normal turn-off fades over at most 5 ms and invalidates the history. A
stream restart starts with fresh history. An unavailable route or active
legacy rack suspends the effect and discards its old tail instead of
guessing the order or processing twice. Clear legacy assignments if needed.
Deck CUE alone is unchanged; the headphone **master** blend and recordings
receive the usual master signal with the insert, before final device output.

Treat the app pieces as distinct responsibilities:

- **Controls:** validate finite values, send a coherent snapshot to audio, and
  keep Depth, Feedback and Time independent. A repeat should be usable below
  the midpoint; a low level should not also secretly shorten its decay.
- **Audio:** prepare a finite-capacity stereo ring outside the callback; apply
  control smoothing without an allocation, lock, file read or log on the
  render path. Keep dry output intact while disabled. Document what happens to
  tails on bypass and output restart rather than silently carrying stale
  history to the next device.
- **Routing:** make the insert position explicit relative to the rack, the
  recorder, the headphone CUE tap and the final output stage. Any future
  per-deck or rack-slot routing needs its own order, tempo/quantize, tail and
  controller tests before it can be offered as a replacement.

## Behavior worth comparing

| Public reference | What to verify in Recordbox |
| --- | --- |
| [rekordbox 7.3 manual, Beat FX pp. 184–185](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=184) | The guide distinguishes original/effect balance from single-mode feedback and filter controls. It does not specify a depth curve, feedback math or DSP. Use repeat spacing, usable depth steps and independently controllable decay as acceptance tests. Do not claim exact sound parity. |
| [AlphaTheta FX routing FAQ](https://rekordbox.com/en/support/faq/operation-hints-7/#faq-q700036) | Survival of effect tails after a channel fader reaches zero depends on compatible hardware send/return. Treat tail routing as an explicit, separately tested policy, not a universal guarantee. |
| [MIDI Learn guide](https://cdn.rekordbox.com/files/20241203210623/rekordbox7.0.5_midi_learn_operation_guide_EN.pdf#page=4) and [DDJ-FLX10 control diagram](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX10/DDJ-FLX10_HardwareDiagram_rekordbox_E1.pdf#page=2) | The general guide documents rotary bindings, not a dedicated jog binding. The device guide distinguishes rim bending and touch scratch in Vinyl mode. Test paused positioning, playing bend, touch and release separately; fewer menu entries are not evidence of a protocol. See [jog setup](CONTROLLER-JOGS.md). |
| [OneLibrary playlist-conflict FAQ](https://rekordbox.com/en/support/faq/onelibrary-7/#faq-q700047) | Make differing same-name playlists visible and preserve both by default in any suggested workflow. Recordbox's device comparison is read-only. Avoid inferring compatibility from a path name or from incomplete track evidence. Exercise ordered tracks and repeats on a disposable USB copy. See [USB compatibility](USB-COMPATIBILITY.md). |
| [rekordbox XML developer format](https://rekordbox.com/en/support/developer/?lang=en) | A UTF-8 interchange tree cannot contain colliding sibling names. Preserve internal names; report conflicts before exporting instead of silently overwriting or renaming. Same names under different parents remain valid. |

## Precise, repeatable acceptance

1. Render a left-only impulse and silence at supported sample rates (start
   with 44.1, 48, 96 and 192 kHz). Check first-repeat timing, fractional
   position, second/first gain ratio, long decay and right-channel isolation.
2. Test fixed depth steps with matched input gain and separate feedback
   settings. Then change time and depth during playback, test rapid
   reversals, bypass and restart, and verify the next clean repeat after
   non-finite input. An effect that merely differs from dry has not passed.
3. Run callback allocation checks, then measure p50/p95/p99 service time,
   peak buffer footprint and missed deadlines with one and four busy decks
   at equal buffer size. Offline cost does not stand in for WASAPI, ASIO,
   CoreAudio, or ALSA. Verify on at least Windows and macOS before making any
   default-routing switch.
4. Use an isolated test profile for a listening comparison. Start with an
   impulse and silence to measure repeats, then identical music passages at
   fixed settings. Check both master and headphones, with no mouse-motion
   test mixed into the audio comparison.
5. Keep legacy selections and their automation unchanged. Expand the new FX
   set only when the shared control, reset, timing and measurement pieces are
   reusable and the first effect has passed its own acceptance checks.

The [high-rate timing work in #109](https://github.com/fantuz/recordbox/issues/109)
is in the release. See [memory and capacity limits](MEMORY.md) for the
conditions under which a long tap can still shorten.
Open work includes [sound and depth #107](https://github.com/fantuz/recordbox/issues/107),
[finite audio #121](https://github.com/fantuz/recordbox/issues/121), and
[transitions #122](https://github.com/fantuz/recordbox/issues/122).
