# Pioneer DJM-750 USB MIDI

This built-in profile is for the original four-channel DJM-750, not the
DJM-750MK2. The original black DJM-750-K and silver DJM-750-S use this
profile; the MK2 uses its own [DJM series profile](DJM-MIDI.md). It maps
the physical mixer controls to Recordbox's software
mixer; the two mixers otherwise work independently.

1. Connect the mixer's USB port. Set **USER SETUP → MIDI CH** to **1** and
   **MIDI BT** to **TRG** (Trigger). The factory button mode is **TGL**;
   in that mode a second cue press can send only OFF, which is not a new
   button press in Recordbox. Press the mixer's **MIDI ON/OFF** button to
   enable MIDI. You do not need to send MIDI START.
2. In **MIDI → Controller setup**, select the original DJM-750 input and
   enable the built-in profile if there is no existing mapping. Existing
   factory and user mappings keep precedence. Use a four-deck Performance
   layout for all four strips.
3. Select your audio device separately. Start with low monitor volume and
   verify fader direction and the A/THRU/B switch positions before use.
   Use a separate audio output when testing software mixing: if you send
   that mix back through a mapped DJM channel, its physical fader and EQ
   still act on it and can apply the same change twice.

| Mixer control | Recordbox |
| --- | --- |
| CH 1–4 trim, high/mid/low EQ, fader and CUE | Same-numbered deck |
| CH 1–4 crossfader assignment | Same-numbered deck, A / THRU / B |
| Crossfader, master level and master CUE | Software mixer master controls |
| Headphones LEVEL and MIXING | Software headphone level and cue mix |

The profile uses the published channel-1 CC messages and sends no MIDI
back. Hardware FX, fader-start transport, MIDI clock, booth/mic controls
and display feedback are not mapped. This preset does not install an
audio driver, add a per-deck external mixing mode, or certify multi-channel
USB audio on any OS. The mapping is tested with synthetic MIDI messages;
the physical mixer and native port/driver behavior still need testing.

Source: Pioneer DJM-750 [operating instructions](https://www.pioneerdj.com/-/media/pioneerdj/downloads/drivers/djm-750/dri1125a.pdf#page=15),
pp. 15 (USB MIDI), 19 (CC assignments) and 21 (setup defaults).
