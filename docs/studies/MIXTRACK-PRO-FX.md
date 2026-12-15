# Numark Mixtrack FX and other Numark controllers

Connect the controller by USB and open **PERFORMANCE → MIDI** in a two-deck
layout. Select its primary **MixTrack Pro FX** input. The built-in test profile
loads when automatic profiles are enabled and there is no saved mapping for
that input. Use **Try profile** to audition it for the current connection.
Choose audio output and headphone routing separately in Preferences.

This profile covers transport, track loading and browsing, both platters and
their touch switches, the pitch faders, loop controls, EQ, filter, gain, channel
and crossfaders, and headphone cue and mix. The transport, scratch, auto-loop
and headphone cue buttons use the controller's bright and dim lamp values.
The pitch fader uses a paired 14-bit message. A fine byte takes effect after
its deck has received a coarse byte.

## Mixtrack Pro FX and Mixtrack Platinum FX

Recordbox matches the full model's primary input, including the **MixTrack Pro FX MIDI 1**
label reported on Linux. A generic **MixTrack** name can belong to several models.
The Platinum FX profile also uses the deck selector reports for decks 3 and 4.
Select a four-deck layout to use those decks.

| Control | Recordbox action |
| --- | --- |
| Hot Cue | Pads 1–8 set or recall cues A–H. Shift + pad deletes the corresponding cue. |
| Auto Loop | From left to right across both rows, the lengths are 1/16, 1/8, 1/4, 1/2, 1, 2, 4 and 8 beats. |
| Second Hot Cue mode | Pro FX uses Beat Jump on the current page. Platinum FX addresses cues 9–16. |
| Sample | The first bank plays slots 1–8. The second uses slots 9–16 when the sampler has 16 slots. Shift + pad stops that slot. |
| Fader Cuts | The firmware controls this mode. Recordbox suppresses the previous bank to avoid accidental cue edits. |
| HPF, LPF, Flanger, Echo, Reverb, Phaser | Select a shared effect. Echo is the initial choice. Wet/Dry sets depth and Beats steps through the selected effect's values. |
| Left and right paddles | Push up to latch or down for momentary use. Return to center to release. Both decks can use the same effect together. |

While a paddle is active, its effect temporarily takes over FX1 for the selected decks.
The FX1 badge shows the effect. Hover over it to see the deck assignments.
Centering the last paddle restores the panel's FX1 routing. Changes to FX1 made on
screen while a paddle is active take effect when the paddle is released.
Check this behavior on a spare deck at low volume before a set.

## Other Numark models

- **Party Mix (original)** uses its four pads for Hot Cue, Beat Loop (4, 8, 16, 32 beats),
  Sampler or Pad FX bank 1. Party Mix II has its own profile and different
  mode notes. Party Mix Live remains unqualified. See the
  [Numark and Pioneer coverage guide](CONTROLLER-COVERAGE.md) for the
  other Mixtrack generations, N4 and Mixstream Pro.
- **Mixtrack 3 and Mixtrack Pro 3** use four Hot Cue, Beat Loop (2, 4, 8, 16 beats)
  and Sampler pads on each side. In the FX panel, assign FX1 to deck 1 and FX2
  to deck 2. Choose multi mode to use all three FX buttons per unit.
- **DJ2GO2 Touch** has four Hot Cue, Beat Loop (1, 2, 4, 8 beats) and Sampler pads per side.

On these four-pad models the left pads play sampler slots 1–4 and the right
pads play slots 5–8, including in the 16-slot layout. Releasing a held gate
stops it in the bank where it started.

These additions apply to the matching built-in profiles. A mapping folder can
replace the built-in file, and a learned assignment takes precedence on its wire.
The built-in bank logic is separate from exported MIDI Learn changes.

Software replay covers pad banks, note release, paddle positions and overrides.
For a physical check, start with a disposable track. Hold a pad, change banks and
release it. Try each paddle alone and then both together. Confirm that centering
the last paddle restores FX1. Record the exact port name, software version and
any unexpected behavior. The new mappings still need hardware verification.
They add no pad lamp programming or controller initialization commands.

[Numark user guide](https://cdn.inmusicbrands.com/Numark/vAC9uYWEnT/mtprfx/MixTrackProFX-UserGuide-v1.2.pdf) ·
[Mixxx MIDI addresses](https://github.com/mixxxdj/mixxx/blob/c1413b1755b9f5d92ea0ee466b90ab9cdc26cc77/res/controllers/Numark%20Mixtrack%20Pro%20FX.midi.xml) ·
[Mixxx encoder and fader behavior](https://github.com/mixxxdj/mixxx/blob/c1413b1755b9f5d92ea0ee466b90ab9cdc26cc77/res/controllers/Numark-Mixtrack-Pro-FX-scripts.js) ·
[Linux device report](https://github.com/mixxxdj/mixxx/issues/15390)

The other input tables were checked against the published Mixxx mappings for
[Platinum FX](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Numark%20Mixtrack%20Platinum%20FX.midi.xml),
[Party Mix](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Numark-Party-Mix.midi.xml),
[Mixtrack 3](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Numark-Mixtrack-3.midi.xml)
and [DJ2GO2 Touch](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Numark_DJ2GO2_Touch.midi.xml).
