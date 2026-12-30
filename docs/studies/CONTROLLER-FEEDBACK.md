# Controller lights and jog displays

With the controller profile active in PERFORMANCE, set a cue or change a pad color with the mouse. The corresponding lamp or jog marker should follow the software edit. These outputs have been checked by replaying MIDI packets against recordbox’s audio and UI state. LED appearance, timing under hardware load and meter alignment still need measurements on the physical units.

| Output | XDJ-RX3 | OPUS-QUAD | DDJ-GRV6 |
| --- | --- | --- | --- |
| Current playback position | Degrees 0–359 on paired CCs | 72 positions, 0 clears the ring | 72 positions, 0 clears the ring |
| Current cue marker | Degrees 0–359, `7F 7F` hides it | 72 positions, 0 hides it | No marker address published in E1 |
| Hot-cue pads | Stored or slot-default cue color, 0 dims the pad | Stored or slot-default cue color, 0 dims the pad | On or off, `7F` or `00` |
| Channel level | Eleven published dB steps | No channel meter address published in E1 | Five published lamp bands |
| LOAD illumination | Load event plus steady loaded button | Load event plus steady loaded button | Load event |

Jog motion uses the actual deck playhead and the selected 33⅓ or 45 rpm preference. The current cue uses the deck’s stored cue position at the same rotation speed. For example, at 33⅓ rpm, a cue set at 0.75 seconds appears at 150 degrees, position 31 on the OPUS-QUAD. The RX3 sends the high seven bits first, then the low seven bits on the CC 32 places above it. Deck 1’s marker in this example sends `BB 04 01` and `BB 24 16` in hexadecimal. Recordbox returns the RX3 playback indicator to zero degrees when the deck empties. The manufacturer specifies a separate hide command for the cue marker. [XDJ-RX3 E1 MIDI message list](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_MIDI_Message_List_E1.pdf) · [OPUS-QUAD E1 MIDI message list](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/OPUS-QUAD/OPUS-QUAD_MIDI_Message_List_E1.pdf#page=3)

On all three profiles the load illumination pulses when a deck receives newly decoded audio. Selecting a track in the browser, a failed decode, opening a connection or restoring a hidden deck leaves the trigger idle. Recordbox holds a pulse for 150 ms and separates rapid consecutive loads with a 50 ms dark interval. These durations are software choices. The RX3 steady LOAD button uses 127 when loaded and the OPUS-QUAD uses 1. On the OPUS-QUAD, TEMPO RESET lights when a loaded deck runs at its original tempo, and the reverse lamp follows held slip reverse and latched reverse.

The OPUS-QUAD E1 profile uses notes `9B 04` through `9B 07` for load illumination. Both supplied OPUS exports instead assign that trigger to `9B 00` through `9B 03`. Recordbox follows the selected mapping’s declared addresses. Both versions distinguish the event from the steady button at `9n 51`. [OPUS-QUAD E1 MIDI message list](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/OPUS-QUAD/OPUS-QUAD_MIDI_Message_List_E1.pdf#page=3)

## Imported XDJ-AZ and XDJ-AN mappings

The supplied **XDJ-AZ** and **XDJ-AZ MIDI** files have identical contents after their model headers. Recordbox prefers the exact primary-port file when both are installed. Their 196 active rows include four-deck pads, transport and a load trigger on `9D 00` through `9D 03`. Commented jog-input rows in those files stay disabled. The AZ handles its deck-select lamps internally, and the reserved `JogRatency` setting has no runtime behavior. [XDJ-AZ E1 deck controls](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-AZ/XDJ-AZ_MIDI_Message_List_E1.pdf#page=1)

The AZ files request 72-step playback and cue displays as `JogIndicator` rows at `BD 00` through `BD 07`. The public E1 table specifies 14-bit degrees at the same addresses, with the low byte 32 CCs higher and `7F 7F` to hide a cue. Recordbox honors the imported seven-bit rows. A mapping that declares `JogIndicatorHiRes` at the E1 addresses sends the documented degree pairs. The imported name `JogCurrentCueIndicator` reads the actual software current cue with either row type. A physical AZ is needed to establish which format a particular controller mode accepts. [XDJ-AZ E1 jog display table](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-AZ/XDJ-AZ_MIDI_Message_List_E1.pdf#page=4)

The built-in XDJ-AZ profile follows the E1 table: it declares `JogIndicatorHiRes` rows at `BD 00` through `BD 07` and the load trigger at `9D 00` through `9D 03`, and it maps deck select (`9n 15`) as an input only. A physical AZ is still needed to confirm the display format.

## XDJ-XZ

The XDJ-XZ E3 list gives the primary deck port the RX3's channel-12 layout. The built-in profile blinks LOAD with notes `9B 00` through `9B 03` and draws the on-jog position bar and cue marker on `BB 00` through `BB 07` as 14-bit degrees, the low byte 32 CCs higher and `7F 7F` to hide the marker. The steady LOAD and TEMPO RESET lamps stay on the deck channels. These outputs have been replayed in software only. [XDJ-XZ E3 MIDI message list, sections 6–7](https://www.pioneerdj.com/-/media/pioneerdj/software-info/system/xdj-xz/xdj-xz_midi_message_list_e3.pdf)

**XDJ-AN** is a separate, two-deck import with 185 active rows. It has channel-meter and performance-pad outputs. Its `BrowseRefresh` command rebuilds the current recordbox browser view with the active search and sort. The model’s meter uses the existing linear mapping, and its physical light calibration and commercial product identity are unverified.

## DDJ-800 and DDJ-1000

The independently authored generic MIDI profiles cover transport, browse/load, the platter and jog edge, 14-bit tempo, trim, EQ and faders, Hot Cues A–H, software mixer and FX controls. Both E1 tables specify a jog position in degrees on `Bn 14/34` and a cue marker on `Bn 17/37`, with `7F 7F` for a hidden marker. The starter profiles send those display pairs, light the white ring while a track is loaded, and show the software beat-sync and master states. Neither supplied export assigns the position or cue-marker rows. [DDJ-800 E1 MIDI message list](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-800/DDJ-800_MIDI_Message_List_E1.pdf#page=8) · [DDJ-1000 E1 MIDI message list](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-1000/DDJ-1000_MIDI_Message_List_E1.pdf#page=8)

The DDJ-800 table specifies two physical channel-meter outputs. Its imported mapping requests four logical channels. The DDJ-1000 lists four physical channel outputs when the input selector is on USB A or USB B. The master meter on each mixer is hardware-controlled. Both channel meters use the existing pre-fader linear scale. Their E1 tables provide no dB calibration. [DDJ-800 E1 mixer table](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-800/DDJ-800_MIDI_Message_List_E1.pdf#page=3) · [DDJ-1000 E1 mixer table](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-1000/DDJ-1000_MIDI_Message_List_E1.pdf#page=3)

| Color FX mapping in button order | First | Second | Third | Fourth |
| --- | --- | --- | --- | --- |
| Generic E1 profiles for both models | Dub Echo | Pitch | Noise | Filter |
| Supplied DDJ-800 software assignments | Dub Echo | Sweep | Noise | Filter |
| Supplied DDJ-1000 software assignments | Noise | Dub Echo | Pitch | Filter |

The imported mappings use both pages for Beat Jump and Sampler. The second page repeats the eight physical pad positions with the selected range or bank. Shift plus Sampler stops that slot. Hot Cue editing covers A–H. The DDJ-1000’s three `DDJFX1` slot-state lights follow the individual software FX slots. The generic profiles also map the six published Beat FX selector positions for channels 1–4, master and sampler. In the DDJ-800’s two-channel mixer mode, the unit enables only channels 1 and 2 on that selector. Pad-page permission flags, hardware microphone routing, device utility writes and jog artwork have no implementation in recordbox. [DDJ-800 operating instructions, pp. 48–55 and 64](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-800/DDJ-800_DRI1577A_manual.pdf#page=48)

Quit AlphaTheta rekordbox so the DDJ-800 or DDJ-1000 can switch automatically to general MIDI. To keep general MIDI active while rekordbox is running, follow the model’s Utilities procedure and select the lit SLIP REVERSE setting. Selecting a profile in recordbox loads the software mapping. USB routing, display initialization, lamp colors and response on a connected mixer still require a physical test. [DDJ-800 operating instructions, pp. 83–85 and 104](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-800/DDJ-800_DRI1577A_manual.pdf#page=83) · [DDJ-1000 operating instructions, p. 26](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-1000/DDJ-1000_DRI1516A_manual.pdf#page=26)

## Channel meters

Both meters follow the louder of the deck’s two pre-fader peaks. The RX3 table below gives its published display level and outgoing decimal CC value. Recordbox places unity linear amplitude at the display’s 0 dB mark and allows positive gain to reach the upper steps. The first light goes out below −24 dB. [XDJ-RX3 E1 meter table](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_MIDI_Message_List_E1.pdf)

| Display dB | −24 | −15 | −9 | −6 | −3 | 0 | +3 | +6 | +9 | +12 | +15 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MIDI CC value | 60 | 65 | 70 | 75 | 79 | 84 | 89 | 94 | 99 | 104 | 109 |

The GRV6 M15 table defines five MIDI ranges by lamp color. Recordbox rounds its normalized linear peak to a 7-bit value, then sends the first value in the matching range. A peak below the first band sends zero. E1 gives these MIDI bands without an acoustic dB calibration. [DDJ-GRV6 E1 MIDI message list, M15](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-GRV6/DDJ-GRV6_MIDI_Message_List_E1.pdf#page=2)

| GRV6 lamps | One green | Two green | One orange, two green | Two orange, two green | Red, two orange, two green |
| --- | --- | --- | --- | --- | --- |
| MIDI range, hex | 26–40 | 41–56 | 57–64 | 65–76 | 77–7F |

The GRV6 F9 Beat FX indicator follows FX1’s single effect or slot 1 in multi mode, which the profile’s effect selectors operate. Its published values cover ¼, ½, ¾, 1, 2, 4, 8, 16 and 32 beats. Percentage parameters, fixed millisecond timing and other beat divisions request a neutral indication. [DDJ-GRV6 E1 MIDI message list, F9](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-GRV6/DDJ-GRV6_MIDI_Message_List_E1.pdf#page=3)

## Check the return path on a controller

1. Load a track, pause, set a current cue in recordbox and seek elsewhere. Watch the playback and cue indicators separately on the RX3 and OPUS-QUAD. Change a hot cue’s color, then delete it. On the GRV6 the stored pad lights and the deleted pad goes dark.
2. On the RX3 or GRV6, play a test signal and change channel gain. Compare the channel meter with the tables above. Move the channel fader to confirm the pre-fader meter stays active. On the GRV6 select a delay and switch between ½ and ¾ beat with the mouse to check the physical Beat FX display.
3. Replace the playing deck’s track and then unload it. Check the load pulse, steady LOAD lamp where fitted, empty-deck ring or marker, and meter. Turning the temporary profile off clears its mapped indicators. On output retirement recordbox attempts to clear lamps it drove through the old connection. A physically disconnected device can lose its return path before it receives the reset.
