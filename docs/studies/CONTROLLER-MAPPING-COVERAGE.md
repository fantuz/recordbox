# Checking a controller mapping

A MIDI mapping associates a MIDI address, direction and message type with a named action. A track browser, a colored pad and a rotating jog ring can each need different message formats. Coverage below refers to software routing. It takes a controller and the matching firmware to verify how the control feels, which LEDs light, and how the unit behaves when it changes layers.

## Run the check

```text
recordbox --midi-coverage "DDJ-GRV6.midi.csv"
recordbox --midi-coverage-summary "XDJ-RX3.midi.csv" "OPUS-QUAD MIDI.midi.csv"
```

The first command explains individual rows. The second produces a JSON array with file names, model headers, input, output and parameter counts, and an `unsupported_rows` list. Each entry in that list includes the source line number, function name, direction and reason. Both commands read the named files without opening MIDI ports. One logical row can contain addresses for several decks. Input coverage counts a mapped action that accepts the declared type. Output coverage additionally checks model- and address-specific encodings where the hardware requires them. An indication that recordbox can read from a controller and an instruction that writes a device preference are separate capabilities.

In imported mappings, Active Loop Select cycles through saved loops in track order within the chosen cue type. Active Loop Off clears that cue type’s active flags. A Beat FX beat-target button limits unit-level beat changes to its selected slot in multi-effect mode. Deselect All restores the unit-wide controls. [Upstream MIDI actions](https://github.com/adamsardo/recordbox/blob/fcffc8d/app/src/midi_acts.rs)

## Factory maps and optional profiles

The 19 supplied files cover 15 distinct mapping bodies. Each of the OPUS-QUAD, XDJ-AZ, XDJ-RR and XDJ-RX2 pairs has identical bytes following the first line. Their header names describe alternate primary MIDI port labels. The original file and port name remain visible in MIDI settings. XDJ-AN has its own two-deck mapping and is matched by its own name.

In PERFORMANCE, open **MIDI → Controller setup**, or use **Preferences → Controller → Mixer → Controller setup**. Choose the folder containing the original `.midi.csv` files. You can inspect its filenames and headers offline. Reconnect a controller after changing setup. The chooser works with Windows, macOS and Linux primary port labels.

On connection recordbox reads a matching file from the selected folder first, then tries installed factory mappings. If both are unavailable and automatic built-in profiles are enabled, it loads a matching test profile. The saved recordbox MIDI Learn delta or the imported AlphaTheta user delta takes priority over that base. The active input shows its sources. The selected factory folder is read-only. A secondary MIDI port or an ambiguous pair of input names never selects a built-in profile. A physical controller can require a USB mode selection in its own utilities.

The built-in pilot mappings cover DDJ-200, DDJ-400, DDJ-800, DDJ-1000, DDJ-GRV6, XDJ-RX3, OPUS-QUAD, Hercules DJControl Instinct P8, Hercules DJControl Inpulse 200 (original) and Numark Mixtrack Pro FX. Each is independently authored from public MIDI commands. Beyond these, the [built-in controller library](../CONTROLLER-LIBRARY.md) adds the DDJ-FLX4, authored the same way, and about 60 controllers from Denon, Numark, Hercules, Pioneer, Reloop, Roland, Behringer, Vestax and others converted from Mixxx's GPL mappings (buttons, faders, knobs, browsing and lamps; jog wheels and script-driven controls need MIDI Learn). A local factory map can expose additional modes and encodings. [Hercules test profiles](HERCULES-MIDI.md) · [Mixtrack Pro FX test profile](MIXTRACK-PRO-FX.md)

- DDJ-200 and 400 provide two-deck USB transport, jogs, mixer and Hot Cues. The DDJ-400 also has browser selection, track loading, loop controls and the documented channel-meter MIDI outputs. The DDJ-400 LED brightness and meter calibration require a unit. DDJ-200 computer control is over USB. Its manufacturer lists the Transition FX button as unused in the rekordbox desktop workflow. [DDJ-200 MIDI list](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-200/DDJ-200_MIDI_Message_List_E2.pdf) · [DDJ-400 MIDI list](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-400/DDJ-400_MIDI_Message_List_E1.pdf)
- DDJ-800 and 1000 switch to general MIDI for other DJ software. Close AlphaTheta rekordbox, select the connected USB input and choose a four-deck PERFORMANCE layout for all deck layers. The manufacturer's Utilities instructions describe forcing general MIDI mode using the lit SLIP REVERSE button. [DDJ-800 manual, pp. 83–85](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-800/DDJ-800_DRI1577A_manual.pdf#page=83) · [DDJ-1000 manual, p. 26](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-1000/DDJ-1000_DRI1516A_manual.pdf#page=26)
- DDJ-GRV6 includes single-color pads and five meter segments per channel. Drum Roll and shifted Trans apply to the drum bus. Shift with the forward release lever is unassigned in the published table. The imported file additionally lists hardware preferences whose output encodings require verification. [GRV6 guide](DDJ-GRV6.md)
- XDJ-RX3 includes hardware browsing, two loop/jump banks, slip loops, Release FX and four MIDI deck layers. The numbers on the touchscreen switch deck layers. Its native mappings and the optional profile offer different pad assignments. [RX3 guide](XDJ-RX3.md)
- OPUS-QUAD includes four-deck transport, browsing, cue monitoring, Beat FX timing and independent jog feedback. Its supplied 7-bit jog rows and manufacturer load-illumination addresses are documented separately. [OPUS-QUAD guide](OPUS-QUAD.md)
- The numbered Color FX choices on RX3, RX2, RR and FLX10 follow each mixer's labels. For example, the same B4 56 control selects PITCH on the RR and SWEEP on the RX2. Model, function name and wire address are considered together.
- An FLX6 export contains eight read-only indicator slots without a function name. recordbox preserves those exact lines when reading and round-tripping the map. The coverage report counts them separately. They do not send messages.

[Feedback formats and hardware checks](CONTROLLER-FEEDBACK.md)

The RR/RX2 and DDJ-200/400 guide distinguishes startup modes, native file aliases and host-side controls. [RR, RX2, DDJ-200 and DDJ-400](XDJ-RR-RX2-DDJ-200-400.md)

Factory FLX imports include FLX2, FLX4, FLX6 and FLX10. The device guide covers rotary actions, per-bank pads and the limits of software feedback. [DDJ-FLX controller guide](DDJ-FLX.md)

## Measured coverage of native exports

Each entry shows supported rows over declared rows in that direction, before and after this release. Four pairs share a mapping body under different port headers. For pairs the table uses the filename printed here. A row can bind more than one deck or wire. Hardware-only controls, unassigned rows, unverified output encodings and device settings are explained by the per-file CLI report.

| Local factory export | Input in 0.9.5 | Input in 0.9.6 | Output in 0.9.5 | Output in 0.9.6 |
| --- | ---: | ---: | ---: | ---: |
| DDJ-1000 | 100/424 | 332/424 | 49/376 | 278/376 |
| DDJ-200 | 84/90 | 88/90 | 79/85 | 80/85 |
| DDJ-400 | 159/180 | 178/180 | 118/140 | 135/140 |
| DDJ-800 | 100/421 | 336/421 | 43/364 | 269/364 |
| DDJ-FLX10 | 107/442 | 361/442 | 48/386 | 294/386 |
| DDJ-FLX2 | 84/92 | 88/92 | 72/79 | 73/79 |
| DDJ-FLX4 | 164/188 | 183/188 | 119/147 | 136/147 |
| DDJ-FLX6 | unreadable | 225/234 | unreadable | 141/159 |
| DDJ-GRV6 | 202/255 | 254/255 | 136/178 | 167/178 |
| OPUS-QUAD | 60/61 | 61/61 | 34/36 | 36/36 |
| XDJ-AN | 163/184 | 184/184 | 114/132 | 132/132 |
| XDJ-AZ | 170/190 | 190/190 | 146/165 | 164/165 |
| XDJ-RR | 143/155 | 155/155 | 84/92 | 92/92 |
| XDJ-RX2 | 206/261 | 240/261 | 129/171 | 154/171 |
| XDJ-RX3 | 190/226 | 222/226 | 128/151 | 151/151 |

## Coverage of a rekordbox 7.3.0 installation

A Windows installation of rekordbox 7.3.0 supplies 70 mapping files, all for Pioneer DJ and AlphaTheta hardware. It has no generic mapping for controllers of other makers. Those use a built-in profile or MIDI Learn. The files stay in the installation, and recordbox reads them from there.

The table shows supported rows over declared rows on the development build of PR #90, measured with `--midi-coverage-summary` before the 0.9.20 release. A header that the installation supplies under two port names with the same counts is listed once. Over the 70 files recordbox routes 10,457 of 12,961 input rows (80.7%) and 7,388 of 9,673 output rows (76.4%), and reads 94 of 141 device settings. Every input row is routed in 11 files and at least 90% in 34.

| Factory file header | Files | Input | Output |
| --- | ---: | ---: | ---: |
| DDJ-1000 | 1 | 334/424 | 281/376 |
| DDJ-200 | 1 | 88/90 | 80/85 |
| DDJ-400 | 1 | 178/180 | 135/140 |
| DDJ-800 | 1 | 337/421 | 271/364 |
| DDJ-ERGO | 2 | 116/116 | 55/55 |
| DDJ-FLX10 | 1 | 362/442 | 296/386 |
| DDJ-FLX2 | 1 | 88/92 | 73/79 |
| DDJ-FLX4 | 1 | 183/188 | 136/147 |
| DDJ-FLX6 | 1 | 231/234 | 141/159 |
| DDJ-GRV6 | 1 | 254/255 | 167/178 |
| DDJ-RB | 1 | 176/191 | 151/169 |
| DDJ-REV5 | 1 | 245/296 | 189/231 |
| DDJ-REV7 | 1 | 245/279 | 199/231 |
| DDJ-RR | 1 | 261/297 | 208/254 |
| DDJ-RX | 2 | 299/337 | 229/260 |
| DDJ-RZ | 1 | 288/358 | 228/274 |
| DDJ-RZX | 1 | 310/455 | 229/321 |
| DDJ-SB | 2 | 138/139 | 91/92 |
| DDJ-SB2 | 2 | 144/145 | 92/93 |
| DDJ-SP1 | 1 | 214/246 | 185/209 |
| DDJ-SR | 1 | 261/292 | 202/231 |
| DDJ-SX | 2 | 284/317 | 216/241 |
| DDJ-SX2 | 2 | 289/322 | 219/245 |
| DDJ-SZ | 1 | 277/329 | 210/236 |
| DDJ-WeGO | 1 | 89/91 | 37/39 |
| DDJ-WeGO2 | 1 | 89/91 | 37/39 |
| DDJ-WeGO3 | 1 | 75/75 | 33/34 |
| DDJ-WeGO4 | 1 | 55/56 | 33/35 |
| DDJ-XP1 | 1 | 40/340 | 37/333 |
| DDJ-XP2 | 1 | 38/338 | 35/331 |
| DJM-250MK2 | 1 | 2/8 | none |
| DJM-450 | 1 | 2/9 | none |
| DJM-750MK2 | 1 | 3/8 | none |
| DJM-900NXS2 | 1 | 3/11 | none |
| DJM-A7 | 1 | 3/11 | none |
| DJM-A9 | 1 | 3/13 | none |
| DJM-S11 | 1 | 116/429 | 58/382 |
| DJM-S7 | 1 | 88/384 | 22/314 |
| DJM-S9 | 1 | 198/229 | 153/179 |
| DJM-T1 | 2 | 75/81 | 49/49 |
| DJM-TOUR1 | 1 | 3/11 | none |
| DJM-V10 | 1 | 3/33 | none |
| DJM-V5 | 1 | 1/5 | none |
| EUPHONIA | 1 | 1/5 | none |
| OMNIS-DUO | 1 | 67/67 | 24/24 |
| OPUS-QUAD | 2 | 61/61 | 36/36 |
| PLX-CRSS12 | 1 | 86/90 | 84/88 |
| XDJ-AERO | 2 | 71/106 | 15/47 |
| XDJ-AN | 1 | 184/184 | 132/132 |
| XDJ-AZ | 2 | 190/190 | 164/165 |
| XDJ-R1 | 1 | 92/144 | 27/75 |
| XDJ-RR | 2 | 155/155 | 92/92 |
| XDJ-RX | 2 | 178/187 | 90/99 |
| XDJ-RX2 | 2 | 240/261 | 154/171 |
| XDJ-RX3 | 1 | 222/226 | 151/151 |
| XDJ-XZ (1) | 1 | 178/195 | 140/157 |
| XDJ-XZ (2) | 1 | 4/5 | none |

Fewer than half of the input rows are routed in 14 files. Ten are club mixers, whose unsupported rows are channel input selections and USB port names. The DDJ-XP1 and DDJ-XP2 pad controllers and the DJM-S7 and DJM-S11 mixers have pad rows named by pad mode number, `PADn_PadMode1` to `PADn_PadMode8`. The Pad Editor assigns a mode to each of those eight numbers. Rows named after a pad mode number are the largest unsupported group: 1,296 input rows and 1,336 output rows of the 4,836 unsupported rows, and the DDJ-800, DDJ-1000 and DDJ-FLX10 files have them too.

The functions missing from the most files are:

- `JogRatency`, a device setting reported as reserved by the device mapping, in 47 files
- the `InputSelect` functions and the `PeerUsbPortName` settings, in 10 to 16 files
- the shifted Slicer and Slicer Loop pads, in 14 files
- the second pad parameter buttons of the Hot Cue, Sampler, Pad FX 1, Pad FX 2 and Velocity Sampler modes, in 12 to 14 files
- `GridAdjust` and `GridSlide`, in 13 files
- Velocity Sampler pads with velocity, `EndWarningIndicator`, and the fader start, demo mode, crossfader cut lag, back spin length, master peak limiter and master mono settings, in 8 to 12 files

Three files list a control with a function, a type and MIDI codes but no name: one row in the DDJ-WeGO4 file and two in each XDJ-AERO file. Before 0.9.20 the whole file was refused when its folder was chosen in Controller setup or passed to the coverage commands. recordbox now keeps those lines unchanged and binds nothing to them, as it already did when it read the same files from an installation. The coverage report counts them separately, and the counts above leave them out.

## Pad mode templates

rekordbox keeps its pad mode list and the items of each mode in `.pad.csv` files, in a `pad` folder beside `MidiMappings`. Version 7.3.0 has 35. The Pad Editor takes its mode list, its templates and the items of the preset modes from them, and USER 1 to 8 start from their templates. recordbox reads the `pad` folder beside each installed `MidiMappings` folder: inside the application on macOS, in the program folder on Windows. Before 0.9.20 only the macOS location was read, so the Pad Editor had none of this on Windows. On Linux, set `RECORDBOX_MIDI_FACTORY_DIR` to a copied `MidiMappings` folder that has the `pad` folder next to it. The templates are read when needed and are not copied.
