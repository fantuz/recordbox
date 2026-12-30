# Checking a controller mapping

A MIDI mapping associates a MIDI address, direction and message type with a named action. A track browser, a colored pad and a rotating jog ring can each need different message formats. Coverage below refers to software routing. It takes a controller and the matching firmware to verify how the control feels, which LEDs light, and how the unit behaves when it changes layers.

## Run the check

```text
recordbox --midi-coverage "DDJ-GRV6.midi.csv"
recordbox --midi-coverage-summary "XDJ-RX3.midi.csv" "OPUS-QUAD MIDI.midi.csv"
```

The first command explains individual rows. The second produces a JSON array with file names, model headers, input, output and parameter counts, an `unsupported_rows` list and a `not_applicable_rows` list. Each entry in those lists includes the source line number, function name, direction and reason. A row is *not applicable* when recordbox leaves it unbound on purpose: rekordbox itself assigns no function to it, or it reports or sets up the hardware itself (see [below](#rows-recordbox-leaves-unbound-on-purpose)). Those rows have their own count (`not_applicable`) and are not gaps. Both commands read the named files without opening MIDI ports. One logical row can contain addresses for several decks. Input coverage counts a mapped action that accepts the declared type. Output coverage additionally checks model- and address-specific encodings where the hardware requires them. An indication that recordbox can read from a controller and an instruction that writes a device preference are separate capabilities.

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

The table shows routed rows over declared rows, measured with `--midi-coverage-summary` on the development build of PR #314 (branch `midi/function-coverage`, 30 Dec 2026). The number in brackets is how many of the declared rows are [not applicable](#rows-recordbox-leaves-unbound-on-purpose). A header that the installation supplies under two port names with the same counts is listed once. Over the 70 files recordbox routes 11,605 of 12,961 input rows (89.5%) and 8,526 of 9,673 output rows (88.1%), and reads 94 of 141 device settings. 650 input rows, 504 output rows and 47 settings are not applicable; leaving them out, 94.3% of the input rows and 93.0% of the output rows are routed and every setting is read. Every other input row is routed in 25 files. On PR #90, before 0.9.20, the same files gave 10,457 input rows (80.7%) and 7,388 output rows (76.4%), and 11 files had every input row routed.

| Factory file header | Files | Input | Output |
| --- | ---: | ---: | ---: |
| DDJ-1000 | 1 | 370/424 (33) | 317/376 (28) |
| DDJ-200 | 1 | 88/90 | 80/85 |
| DDJ-400 | 1 | 178/180 | 135/140 |
| DDJ-800 | 1 | 373/421 (30) | 307/364 (28) |
| DDJ-ERGO | 2 | 116/116 | 55/55 |
| DDJ-FLX10 | 1 | 382/442 (33) | 316/386 (28) |
| DDJ-FLX2 | 1 | 88/92 | 73/79 |
| DDJ-FLX4 | 1 | 183/188 | 136/147 |
| DDJ-FLX6 | 1 | 231/234 | 141/159 |
| DDJ-GRV6 | 1 | 254/255 | 167/178 |
| DDJ-RB | 1 | 176/191 (12) | 151/169 (12) |
| DDJ-REV5 | 1 | 245/296 (2) | 189/231 |
| DDJ-REV7 | 1 | 245/279 (5) | 199/231 |
| DDJ-RR | 1 | 261/297 (26) | 208/254 (24) |
| DDJ-RX | 2 | 303/337 (23) | 233/260 (22) |
| DDJ-RZ | 1 | 296/358 (26) | 232/274 (22) |
| DDJ-RZX | 1 | 322/455 (28) | 235/321 (22) |
| DDJ-SB | 2 | 138/139 | 91/92 |
| DDJ-SB2 | 2 | 144/145 | 92/93 |
| DDJ-SP1 | 1 | 214/246 (22) | 185/209 (22) |
| DDJ-SR | 1 | 261/292 (22) | 202/231 (22) |
| DDJ-SX | 2 | 284/317 (23) | 216/241 (22) |
| DDJ-SX2 | 2 | 289/322 (23) | 219/245 (22) |
| DDJ-SZ | 1 | 277/329 (26) | 210/236 (22) |
| DDJ-WeGO | 1 | 89/91 | 37/39 |
| DDJ-WeGO2 | 1 | 89/91 | 37/39 |
| DDJ-WeGO3 | 1 | 75/75 | 33/34 |
| DDJ-WeGO4 | 1 | 55/56 | 33/35 |
| DDJ-XP1 | 1 | 290/340 (30) | 287/333 (30) |
| DDJ-XP2 | 1 | 288/338 (30) | 285/331 (30) |
| DJM-250MK2 | 1 | 2/8 (6) | none |
| DJM-450 | 1 | 2/9 (7) | none |
| DJM-750MK2 | 1 | 3/8 (5) | none |
| DJM-900NXS2 | 1 | 3/11 (8) | none |
| DJM-A7 | 1 | 3/11 (8) | none |
| DJM-A9 | 1 | 3/13 (10) | none |
| DJM-S11 | 1 | 368/429 (28) | 310/382 (28) |
| DJM-S7 | 1 | 340/384 (28) | 274/314 (28) |
| DJM-S9 | 1 | 198/229 (22) | 153/179 (22) |
| DJM-T1 | 2 | 75/81 | 49/49 |
| DJM-TOUR1 | 1 | 3/11 (8) | none |
| DJM-V10 | 1 | 3/33 (28) | none |
| DJM-V5 | 1 | 1/5 (4) | none |
| EUPHONIA | 1 | 1/5 (4) | none |
| OMNIS-DUO | 1 | 67/67 | 24/24 |
| OPUS-QUAD | 2 | 61/61 | 36/36 |
| PLX-CRSS12 | 1 | 86/90 (4) | 84/88 (4) |
| XDJ-AERO | 2 | 71/106 | 15/47 |
| XDJ-AN | 1 | 184/184 | 132/132 |
| XDJ-AZ | 2 | 190/190 | 164/165 |
| XDJ-R1 | 1 | 100/144 (2) | 35/75 |
| XDJ-RR | 2 | 155/155 | 92/92 |
| XDJ-RX | 2 | 186/187 (1) | 98/99 |
| XDJ-RX2 | 2 | 240/261 (4) | 154/171 |
| XDJ-RX3 | 1 | 222/226 (4) | 151/151 |
| XDJ-XZ (1) | 1 | 178/195 | 140/157 |
| XDJ-XZ (2) | 1 | 4/5 (1) | none |

The rows named by pad mode number (`PADn_PadMode1` to `PADn_PadMode8`, the `PadMode1` to `PadMode8` buttons and their page buttons) were the largest gap: 1,296 input and 1,336 output rows. They now act as the mode the Pad Editor assigns to each number on the DDJ-FLX10, DDJ-800, DDJ-1000, DDJ-XP1, DDJ-XP2, DJM-S7 and DJM-S11, and their lamps follow ([Pad mode templates](#pad-mode-templates)). That raised the XP1 from 40 to 290 routed input rows, the XP2 from 38 to 288, the DJM-S7 from 88 to 340 and the DJM-S11 from 116 to 368. The DDJ-RX, DDJ-RZ, DDJ-RZX, XDJ-RX and XDJ-R1 also have their numbered Color FX buttons (`CFX1On` to `CFX6On`) routed by panel order, as the RR, RX2, RX3 and FLX10 already had. The ten club mixers now list nothing but not-applicable rows and two DJM-V10 rows.

### Rows recordbox leaves unbound on purpose

The report counts these rows as *not applicable* and gives the reason with each one:

- numbered pad rows whose assigned mode has no function there in rekordbox, such as Shift with a Beat Loop pad or with Key Shift pads 1 to 6, and the page buttons of Beat Loop on the sixteen-pad XP1 and XP2: 200 input and 200 output rows
- the shifted Slicer and Slicer Loop pads other than 5 and 6, and Shift with the pad parameter buttons of Hot Cue, Sampler, Pad FX 1, Pad FX 2, Velocity Sampler and Sequence Call (`Parameter2Left_HotCue` and the like), which rekordbox's mappings mark as having no function: 304 input and 304 output rows
- the mixer's own channel and AUX input selectors (`InputSelect`, `InputSelectExternal`, `AuxInputSelect`, `LinePhono`): 117 input rows; recordbox does not route external inputs
- `PeerUsbPortName`, which names the computer on each USB port of a mixer: 29 input rows
- `JogRatency`, a device setting the mappings mark as reserved, in 47 files

### Remaining gaps

1,349 rows remain unsupported (706 input, 643 output). The functions missing from the most files are:

- `GridAdjust` and `GridSlide`, in 13 files: they need a held jog mode and a grid edit on release ([#321](https://github.com/fantuz/recordbox/issues/321))
- device preferences that rekordbox writes to the hardware: fader start (12 files), demo mode (10), crossfader cut lag (9), master mono and master peak limiter (8), back spin length (8), slip flashing (7), auto standby, booth and microphone settings
- `EndWarningIndicator`, in 10 files: recordbox has no track end warning yet ([#322](https://github.com/fantuz/recordbox/issues/322))
- the Velocity Sampler pressure rows (`PADn_VelocitySampler+Velocity`), in 10 files, plus the DDJ-RZX's own variant: a separate control change carries the pad pressure; the Velocity Sampler pads themselves are routed
- `Permission_PadMode1` to `8` lamps (5 files), the Beat FX bank loads and beat multiplier lamps (5), the momentary Beat FX buttons of the DJM-S7, S9, S11 and DDJ-REV5/REV7, and the fixed-effect Beat FX buttons of the XDJ-AERO and XDJ-R1 (`FX1-1On.TRANS` and the like, 192 rows in 3 files)

Three files list a control with a function, a type and MIDI codes but no name: one row in the DDJ-WeGO4 file and two in each XDJ-AERO file. Before 0.9.20 the whole file was refused when its folder was chosen in Controller setup or passed to the coverage commands. recordbox now keeps those lines unchanged and binds nothing to them, as it already did when it read the same files from an installation. The coverage report counts them separately, and the counts above leave them out.

### Built-in profiles

The 121 built-in profile files (12 hand-made, 38 authored and 71 converted from Mixxx) route all 1,556 declared output rows and 4,395 of 4,423 input rows. The 28 others are numbered rows of the authored DDJ-FLX10 profile that are not applicable: Shift with Beat Loop pads and with Key Shift pads 1 to 6. In that profile Shift with a Keyboard pad and with Key Shift pads 7 and 8 now acts (20 rows that were unsupported before).

## Pad mode templates

rekordbox keeps its pad mode list and the items of each mode in `.pad.csv` files, in a `pad` folder beside `MidiMappings`. Version 7.3.0 has 35. The Pad Editor takes its mode list, its templates and the items of the preset modes from them, and USER 1 to 8 start from their templates. recordbox reads the `pad` folder beside each installed `MidiMappings` folder: inside the application on macOS, in the program folder on Windows. Before 0.9.20 only the macOS location was read, so the Pad Editor had none of this on Windows. On Linux, set `RECORDBOX_MIDI_FACTORY_DIR` to a copied `MidiMappings` folder that has the `pad` folder next to it. The templates are read when needed and are not copied.

The DDJ-FLX10, DDJ-800, DDJ-1000, DDJ-XP1, DDJ-XP2, DJM-S7 and DJM-S11 name their pad rows by pad mode number. recordbox resolves each number through the Pad Editor's current assignment (ASSIGN 1 or 2), with the defaults of `Mode.pad.csv` (HOT CUE, PAD FX1, BEAT JUMP, SAMPLER, KEYBOARD, PAD FX2, BEAT LOOP, KEY SHIFT) when none is saved, and remaps the rows and their lamps when the assignment changes. A number can also act as SLICER, ACTIVE CENSOR, SEQUENCE CALL or SP.SCRATCH; one assigned to STEMS selects the mode only, and one assigned to a USER mode stays inactive. Shift follows the named rows rekordbox resolves the numbers to: Shift with a Hot Cue pad deletes the cue, with a Sampler pad stops the slot (on the FLX10 it stops or loads it), with Keyboard pads 1 to 6 deletes that hot cue and with Keyboard or Key Shift pads 7 and 8 turns the page. The models differ in their page buttons: on the eight-pad models they turn the page of Hot Cue, Pad FX and Beat Loop and change the jump range or sampler bank; on the sixteen-pad XP1 and XP2, which show every hot cue and loop size at once, they call memory cues, change the FX beat, the jump range or the sampler bank, and do nothing in Beat Loop. The permission lamps (`Permission_PadMode1` to `8`) are not driven.
