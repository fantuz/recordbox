# Numark Mixtrack Pro FX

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

Pad banks reuse the same MIDI addresses, and the FX paddles have separate
latch and hold positions. Both need device-specific routing. The pilot covers
the full model's named primary port, including the **MixTrack Pro FX MIDI 1**
label reported on Linux. A generic **MixTrack** port can belong to several
models.

Software replay covers both decks, note release, signed jog and browse
movement, split fader bytes and lamp values. Platter calibration, audio
routing and feedback still need a check on the physical controller.

[Numark user guide](https://cdn.inmusicbrands.com/Numark/vAC9uYWEnT/mtprfx/MixTrackProFX-UserGuide-v1.2.pdf) ·
[Mixxx MIDI addresses](https://github.com/mixxxdj/mixxx/blob/c1413b1755b9f5d92ea0ee466b90ab9cdc26cc77/res/controllers/Numark%20Mixtrack%20Pro%20FX.midi.xml) ·
[Mixxx encoder and fader behavior](https://github.com/mixxxdj/mixxx/blob/c1413b1755b9f5d92ea0ee466b90ab9cdc26cc77/res/controllers/Numark-Mixtrack-Pro-FX-scripts.js) ·
[Linux device report](https://github.com/mixxxdj/mixxx/issues/15390)
