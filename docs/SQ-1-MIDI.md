# Korg SQ-1 USB MIDI sampler template

Use the SQ-1 as a hardware step sequencer for Recordbox's Sampler. It
sends notes over USB; audio still comes from the Recordbox audio device.
This template never applies by port name or replaces a saved map.

1. Connect the SQ-1 directly by USB. Set the SQ-1 to run on its own clock,
   with **SYNC IN** disconnected and no incoming USB clock. Set lane A to
   MIDI channel **1** in Global settings; lane B then uses channel **2**.
   Use a parallel mode to run both lanes, and use the step knobs to set
   the transmitted notes. A chromatic setting makes adjacent pitches
   easier to find. The notes, not the physical button numbers, pick slots.
2. In Recordbox **Performance**, load samples into the current Sampler
   bank. Select **SLOT 16** for both lanes, or **SLOT 8** for lane A only.
   On the SQ-1 note-producing input in the **MIDI** window, choose
   **Template… → Korg SQ-1 · Recordbox**. If the system lists more than one
   port, `recordbox --midi-ports` and `recordbox --midi-probe "<input>" 10`
   can identify the one sending Note On/Off (close the app before probing).
3. For each step you want to play, tune one of these MIDI note numbers.
   For example, MIDI note **48** means slot **1** from lane A or slot **9**
   from lane B. Start the SQ-1 and select **Stop template** when finished.

| SQ-1 lane | MIDI channel | MIDI notes | Recordbox Sampler slots |
| --- | --- | --- | --- |
| A | 1 | 48–55, ascending | 1–8 |
| B | 2 | 48–55, ascending | 9–16 |

For a first test, put a kick in slot 1 and a hi-hat in slot 9. Tune one
step in each lane to note 48 and check that you hear a different sample
from each lane.

A note starts a sample at its normal gain. A one-shot plays out; a
gate sample releases on Note Off, even if you switch Sampler banks while
holding that note. The incoming notes are playback commands, not edits
in the pattern's MUTE/ERASE view. With Sampler REC armed, existing
recording rules still apply. Turn off Sampler quantize to hear the SQ-1's
own timing rather than quantizing hits to Recordbox's grid.

Recordbox does not follow or send MIDI clock, start/stop decks, configure
the SQ-1, or use its CV/Gate jacks through this template. The separate
[MIDI clock output](MIDI-CLOCK.md) is off by default; leave it off for the
SQ-1, which this setup runs on its own clock. Other pitches and channels do
nothing. USB replay is covered by synthetic tests; the
hardware and native MIDI-driver behavior still need a test on a real SQ-1.

Sources: [Korg SQ-1 FAQ](https://www.korg.com/us/products/dj/sq_1/faq_tips.php) and
[Korg MIDI implementation](https://www.korg.com/us/support/download/manual/0/436/2726/).
