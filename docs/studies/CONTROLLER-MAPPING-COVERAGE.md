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

The built-in pilot mappings cover DDJ-200, DDJ-400, DDJ-800, DDJ-1000, DDJ-GRV6, XDJ-RX3, OPUS-QUAD, Hercules DJControl Instinct P8, Hercules DJControl Inpulse 200 (original) and Numark Mixtrack Pro FX. Each is independently authored from public MIDI commands. A local factory map can expose additional modes and encodings. [Hercules test profiles](HERCULES-MIDI.md) · [Mixtrack Pro FX test profile](MIXTRACK-PRO-FX.md)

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
