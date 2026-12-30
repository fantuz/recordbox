# Numark and Pioneer controller coverage

These are experimental mappings. The checks use MIDI messages, synthetic LINK
packets and offline HID traces. None of these additions has been tested on a
physical controller. The original report of working Play but missing pads and
FX did not identify a model.

## Start with the input name

1. Connect one controller. Open **PERFORMANCE → MIDI → Controller setup**.
   Check the exact model, input port and selected mapping. Choose the main
   controller port. Secondary MIDI, DAW and mixer ports can carry other data.
2. Try the built-in profile before troubleshooting pad modes. A custom factory
   file can replace the profile. A MIDI Learn assignment overrides its control.
   The Mixxx conversions need the packaged controller data files.
3. With a disposable track and low output level, check Play, Cue, tempo
   direction and jog direction on each side. Hold a pad, change modes, then
   release it. Check that no sample, loop or effect stays active. Repeat on
   the other side. Test Shift + cue deletion only with a temporary cue.
4. Set the audio device separately. For ordinary master and headphone
   outputs, keep **Internal**. **External** sends two decks to distinct
   stereo pairs on one device. Use it only when the device actually routes
   those pairs to separate hardware mixer channels. Verify both pairs with
   faders down before monitoring. A four-channel device can also expose a
   master pair and a headphone pair.

## Numark USB MIDI

| Model | Controls to try | Limits or setup |
| --- | --- | --- |
| Party Mix II | Transport, jog touch and rotation, browse/load, tempo, two-band EQ, filter, cue and faders. Each side has Hot Cue, 1/2/4/8-beat loops, four samples and four Pad FX. PLAY, CUE and SYNC lamps follow the deck, dim when off. | Separate profile from the original Party Mix. No light-show or pad-lamp commands. Party Mix Live and III remain unqualified. |
| Mixtrack and Mixtrack Pro | Jog, touch, Vinyl, pitch, browse, crossfader, master and headphones. Pro adds Load, Sync and cues 1–3. | The original Mixtrack has different EQ and cue controls. |
| Mixtrack II and Pro II | Cues 1–3, four samples per side, bends, jog, FX on/off and depth, Tap and loop length. Shift + FX or Tap selects 1/2/4/16 beats. | Assign FX1 and FX2 to the corresponding decks and choose multi mode. |
| N4 | Four deck addresses, four cues per deck, loops, jog, bends, 14-bit gain, EQ and pitch. Hold Shift with Loop In or Out to assign FX1 or FX2. | Select a four-deck layout. Check hardware source switches and routing separately. |
| Mixstream Pro | Load, pitch, bends, four cues, rolls, automatic loops, Echo, Delay, Flanger, Phaser and paddles. Shift + Hot Cue selects stems. Shift + Roll selects sample banks. | Use **Control Center → Source → Computer Mode**. Coarse pitch only. Saved Loop pads are inactive. Jog and display transfer remain unimplemented. |

On Party Mix II, the mode notes on channels 5 and 6 are `00`, `0E`, `0B`
and `0F` for cue, loop, sampler and FX respectively. The original uses
`00`, `0B`, `0E` and `18`. These are hexadecimal note numbers. The same
four pad notes (`14`–`17`) need the mode of the correct deck and generation.
See also [Mixtrack Pro FX, Platinum FX, original Party Mix, Mixtrack 3 and DJ2GO2 Touch](MIXTRACK-PRO-FX.md).

References include the [Numark Party Mix II guide](https://www.numark.com/images/product_downloads/Party_Mix_MKII_-_User_Guide_-_v1.2.pdf),
[community wire assignments](https://github.com/magtomm/MIXXX-Numark-party-mix-2/blob/main/Numark-Party-Mix-MK2.midi.xml),
[another mapper's pad and wheel observations](https://github.com/JakeDucati/mixxx_numark-party-mix-ii-mappings),
[Numark's Mixstream Pro guide](https://www.numark.com/images/product_downloads/Mixstream_Pro_-_Quickstart_Guide_-_v1.4.pdf#page=5),
[Mixstream setup](https://manual.mixxx.org/2.6/en/hardware/controllers/numark_mixstream_pro)
and the [pinned Mixxx inputs and credits](../../app/src/midi/profiles/mixxx/NOTICE.md).
The Party Mix II profile uses independently authored Recordbox bindings.
No third-party controller scripts run inside Recordbox.

## Pioneer USB MIDI

See [DDJ-FLX2, FLX4, FLX6, FLX6-GT and FLX10](DDJ-FLX.md) for the
model-specific effects, beat loop sizes, stems and jog feedback.

| Model and message table | Controls to try | Limits or setup |
| --- | --- | --- |
| [DDJ-RB](https://www.pioneerdj.com/-/media/pioneerdj/software-info/controller/ddj-rb/ddj-rb_midi_message_list_e.pdf) | Two decks, browser, mixer, tempo, jog, loops, pad banks including Pad FX and sampler, FX controls and lamps. | Check jog calibration, shifted controls and lamp behavior on the unit. |
| [DDJ-REV1](https://www.pioneerdj.com/-/media/pioneerdj/software-info/controller/ddj-rev1/ddj-rev1_midi_message_list_e1.pdf) | Four MIDI layers, pads, mixer, browser, loops and software FX slot buttons. | Use multi FX. Lever behavior, Tracking Scratch and the hardware layer handshake remain outside this profile. |
| [XDJ-XZ](https://www.pioneerdj.com/-/media/pioneerdj/software-info/system/xdj-xz/xdj-xz_midi_message_list_e3.pdf) | Four deck addresses, transport, browser, cue memory, jog, needle strip, loops, hot cues, beat loop, beat jump and lamp feedback, including the LOAD blink and the on-jog position bar and cue marker on channel 12. | Use the primary deck port. Press BROWSE, LINK, then LOAD for the relevant deck. The separate mixer port (channel 5), the SLIP LOOP and EXTENSION pad modes, USB Link Export and screen transfer remain outside this profile. |

The DDJ-REV1 uses Recordbox’s eight-loop layout from ¼ to 32 beats. This is
a software choice. [Serato's guide](https://support.serato.com/hc/en-us/articles/10173701209103-Pioneer-DJ-DDJ-REV1-Quickstart-Guide)
describes different pad behavior by edition.

The [XDJ-XZ manual](https://www.pioneer-dj.de/wp-content/uploads/2024/02/Pioneer-XDJ-XZ-User-Manual.pdf#page=128)
and [Pioneer community discussion](https://forums.pioneerdj.com/hc/en-us/community/posts/900001886226-Lighting-not-in-auto)
distinguish deck control from the mixer port. A recognized port or a mapped
lamp address alone does not demonstrate that a physical LED or screen responds.

## Pioneer profiles generated from the published lists

`tools/controllers/pioneer_profile.py` writes these from AlphaTheta's *List of MIDI
messages* for each model, collected at [pestrela/ddj](https://github.com/pestrela/ddj),
and `tools/controllers/pioneer_batch.py` regenerates all of them. A row is kept only when
the list prints its channel, NOTE/CC, number, SHIFT state and control name; pad rows also
need the pad mode printed beside every pad of the bank. None has been tested on hardware.

| Models | Controls to try | Limits or setup |
| --- | --- | --- |
| DDJ-RR, RX, RZ, RZX, SR, SR2, SX, SX2, SX3, SZ, SZ2, 1000SRT | Transport, jogs, tempo, mixer, loop in/out, Auto Loop, loop halve/double, slip, key lock, both FX units (three knobs and buttons, beat), sampler volume, browse and load, and the pad banks the list names: Hot Cue, Pad FX 1 and 2, Slicer and Slicer Loop, Sampler, Velocity Sampler with pressure, Beat Jump and Sequence Call. | Four-deck PERFORMANCE layout for decks 3 and 4. The older SX and SR lists name Serato modes (Roll, Cue Loop, Saved Loop); those banks need MIDI Learn. On the RR, RZ and RZX check that the faders and crossfader are not applied twice when the controller's own mixer carries the audio. |
| DDJ-SB3 | Two decks, transport, jogs, mixer, Auto Loop, loop halve/double, Hot Cue, Sampler, Beat Jump and Slicer pads, FX buttons, browse and load. | Replaces the thin Mixxx conversion. Pad Scratch, FX Fade, Roll, Trans and the SHIFT layers (Mixxx put loop in/out and slip there) need MIDI Learn. |
| DDJ-SP1 | Hot Cue, Slicer and Sampler pads and mode buttons, both FX units, slip, sync, sampler volume, browse and load for four decks. | A sub-controller: no transport or mixer. Roll and the unnamed banks need MIDI Learn. |
| DDJ-XP1, DDJ-XP2 | 16 pads per deck in eight banks named by pad mode number (`PADn_PadMode1` to `PADn_PadMode8`) with SHIFT; sync, quantize, browse and load, and on the XP1 loop in/out, key lock and slip reverse. | The banks are numbered as rekordbox numbers them. XP2 pads follow MIDI note order, not the printed pad numbers. Recordbox routes these rows once pad-mode-number routing lands. |
| XDJ-RX, XDJ-RX2, XDJ-RR | Transport, cue memory, loops, tempo, jog, browse, time mode and Auto Cue, hot cue and beat jump pads, the channel 5 mixer and Beat FX (beat, level/depth, on, channel switch). | Select PC control and the software mixer mode; check that the mixer is not applied twice. Beat loop pads print no lengths and are left out. The RX2 list's channel switch names CH1 and CH2, which recordbox follows. |
| DJM-S7, DJM-S9, DJM-S11 | Trim, EQ, faders, crossfader, master and headphones, loop halve/double and sampler volume; browse on the S9 and S11. | Software mixer only, as in [Pioneer DJM mixers](../DJM-MIDI.md). The lists print no pad mode for the pads (the S9 list's pad channels read 8/8/10/11), so the pads need MIDI Learn. |

Rows from the same lists were added to the hand-made DDJ-400, DDJ-800 and DDJ-1000 profiles
only for functions they did not name, on codes they did not bind. The DDJ-1000 list is filed
as "DDJ-1000RB" in the collection. Lists for the DDJ-FLX2, FLX4, GRV6, RB and REV1 are not in
the collection, so those profiles were not extended this way. The DDJ-T1 list is a scanned
TRAKTOR document and the DJM-T1 list a TRAKTOR note table; neither is generated.

## Other connections

- The [standalone XDJ profiles](../XDJ-PLAYERS.md) map USB MIDI input for
  the 700, original 1000 and 1000MK2. Use a separate MIDI channel per player.

- The [optional USB HID probe](../CDJ-2000-HID-PROBE.md) can record reports
  from original CDJ-850, CDJ-900 and CDJ-2000 players and from a CDJ-2000NXS2
  with the documented interface. Additional CDJ and XDJ identities, including
  CDJ-3000 and CDJ-3000X, are listed for identification only. The probe does
  not send controls or open these inventory-only interfaces for capture.
- The [passive LINK tempo follower](../PRO-DJ-LINK-TEMPO.md) filters by address
  and player. It can distinguish two XDJ-XZ players sharing one address and
  translate OPUS-QUAD beat IDs 9–12 to decks 1–4 when those packets are present.
  CDJ-3000 and CDJ-3000X position reports update a display only. See the
  [CDJ family tests](../CDJ-FAMILIES.md). For a DJM clock, explicitly
  choose the mixer source and disarm it when done. Beats can outlast playback.
- [USB Link Export](../PRO-DJ-LINK-LIBRARY.md#xdj-rx3-usb-link-export)
  remains limited to the XDJ-RX3. Neither controller detection nor the tempo
  listener sends activation messages. No Numark model needs the RX3 activation.

For a hardware report, include the exact port name, OS, firmware, selected
profile, deck and pad mode. A short press/release trace is more useful than an
entire library or an unfiltered system log.
