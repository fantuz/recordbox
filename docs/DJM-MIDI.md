# Pioneer DJM USB MIDI profiles

These input-only profiles use a Pioneer DJ mixer as a control surface
for the Recordbox **software mixer**. They do not put it into an
external mixing mode. The same physical control still affects the
hardware audio passing through the mixer.

| Model | Strip controls | Special cases | Manufacturer MIDI table |
| --- | --- | --- | --- |
| DJM-250MK2 | 2 | No hardware master CUE or per-strip crossfader assignments | [MIDI addendum, p. 2](https://www.recordcase.de/media/pdf/a8/f9/de/Pioneer-DJM-250-MK2-Addendum-EN.pdf#page=2) |
| DJM-450 | 2 | Master CUE; no per-strip crossfader assignments | [MIDI addendum, pp. 1–3](https://www.recordcase.de/media/pdf/84/26/2c/Pioneer-DJM-450-Addendum-EN.pdf#page=1) |
| DJM-750 | 4 | Original K (black) and S (silver) finishes share this profile | [Operating instructions, pp. 19–20](https://www.pioneerdj.com/-/media/pioneerdj/downloads/drivers/djm-750/dri1125a.pdf#page=19) |
| DJM-750MK2 | 4 | Separate match from the original DJM-750 | [MIDI list, pp. 1–3](https://www.music-center-shop.fr/pdf_mcf_sono/pioneer_pdfsono/pioneer_djm750k_mk2_midi_uk.pdf#page=1) |
| DJM-850 | 4 | K/S/W finishes share this profile | [Operating instructions, pp. 22–23](https://bjs.com.au/hire/wp-content/uploads/sites/3/2018/01/DJM-850_manual_EN.pdf#page=22) |
| DJM-900NXS | 4 | Original nexus; not NXS2 or SRT. Also maps COLOR, Sound Color FX, Beat FX and LINK CUE to the software FX | [Operating instructions, pp. 21–22](https://www.manualowl.com/m/Pioneer/DJM-900NXS/Manual/258651?page=21) |
| DJM-900NXS2 | 4 | Use a computer USB port; input selectors and LINK CUE are not mapped | [MIDI list, pp. 1–4](https://impact-even.com/wp-content/uploads/2022/03/pioneer_djm900nexus2_midimessages.pdf#page=1) |

## Setup

1. Connect the mixer’s **computer USB port**. On models with a physical
   **MIDI ON/OFF** switch, enable MIDI. Set the mixer's global
   **MIDI channel to 1**. The deck number comes from the strip’s control
   number, not a separate MIDI channel for each deck.
2. Set **MIDI Button Type** to **Trigger** (TRG), not the factory **Toggle**
   setting. The CUE button press toggles Recordbox’s software cue; the
   release leaves it alone. With Toggle enabled on the mixer, a physical
   press that sends only OFF would not look like a new press to Recordbox.
   See the [original 750 instructions](DJM-750-MIDI.md),
   [250MK2 setup, p. 19](https://musicshopellectrica.com/images/pdf-manuals/DJM-250MK2_manual_EN.pdf#page=19),
   [450 setup, p. 22](https://downloads.support.alphatheta.com/manuals/dj-mixers/DJM-450/DJM-450_DRI1406B_manual.pdf#page=22),
   [750MK2 setup, p. 22](https://www.pioneer-dj.de/wp-content/uploads/2024/02/Pioneer-DJM-750-Mk2-User-Manual-EN.pdf#page=22),
   or the model's operating instructions.
3. Select the mixer’s primary input in Recordbox. In **MIDI → Controller
   setup**, enable the built-in profile when a factory mapping is
   unavailable, or use **Try profile** for a one-connection test when
   offered. Existing factory and user mappings retain precedence. Use a
   four-deck layout to test four strips. On the two-channel units, set
   the software crossfader assignments in Recordbox if needed.
4. Use a separate audio device while testing the software controls. At low
   volume, check fader direction, assignment switches and repeated cue
   presses. If the port name differs, use `recordbox --midi-ports` and the
   input-only `recordbox --midi-probe "<exact input>" 10` with other apps
   closed to see which endpoint sends the controls.

The profiles map strip trim, EQ, fader, headphone CUE, crossfader
assignment where present, plus the global crossfader, master level and
headphone level/mix. Master CUE is mapped only when present. Audio
routing, input selection, LEDs, DVS, MIDI clock and deck transport are
not part of these profiles. The published codes are replayed in software
tests; actual hardware, USB drivers and endpoint names can still require
verification.

The DJM-900NXS profile also drives Recordbox's software effects from the
mixer's own FX section (44 input rows instead of 12):

| DJM-900NXS control | Recordbox |
| --- | --- |
| CH 1–4 COLOR knobs | That deck's Sound Color FX amount |
| NOISE, SPACE, DUB ECHO, CRUSH, FILTER | Sound Color FX type. GATE/COMP has no software effect |
| BEAT EFFECTS selector | FX unit 1, slot 1: DELAY, ECHO, SPIRAL, REVERB, TRANS, FILTER, FLANGER, PHASER, ROBOT, SLIP ROLL, ROLL, REV ROLL. MELODIC and SND/RTN have no software effect |
| CH SELECT 1–4, MASTER | FX unit 1 assignment while the switch rests there. MIC, CF.A and CF.B leave the unit unassigned |
| BEAT ◀ ▶, TAP, LEVEL/DEPTH, ON/OFF | Slot beat down/up, tap tempo (hold to return to auto), slot level, slot on/off |
| LINK CUE | Software headphone preview |

The hardware effects still process the mixer's own audio, so use a
separate audio output for the software mix. AUTO/TAP, the Beat FX CUE,
TIME, X-PAD, the curve switches, BALANCE, BOOTH and the microphone
controls stay unmapped: Recordbox has no matching action, or the switch
positions differ from its crossfader curves. The other DJM profiles keep
their strip-only mapping until their own MIDI tables can be checked
([#320](https://github.com/fantuz/recordbox/issues/320)).

## DJM-S7, DJM-S9 and DJM-S11

These battle mixers send their mixer controls on one MIDI channel per deck
(channels 1 and 2, as on DDJ controllers), not by strip number on channel 1.
Their profiles are generated from AlphaTheta's published MIDI lists by
`tools/controllers/pioneer_profile.py` and map trim, EQ, channel faders,
crossfader, master and headphone levels, loop halve/double and sampler volume;
the S9 and S11 add browsing. They are input-only and drive the Recordbox
software mixer, so the same caution applies: use a separate audio output so
that the hardware and software mixers do not both apply the controls. The
lists print no pad mode beside the performance pads (the S9 list gives their
channels as 8/8/10/11), so the pads are left for MIDI Learn, and so are the
S11's touch-screen deck controls. None of this has been checked on a unit.
