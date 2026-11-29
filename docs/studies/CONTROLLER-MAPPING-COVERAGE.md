# Checking a controller mapping

A MIDI mapping associates a MIDI address, direction and message type with a named action. A track browser, a colored pad and a rotating jog ring can each need different message formats. Coverage below refers to software routing. It takes a controller and the matching firmware to verify how the control feels, which LEDs light, and how the unit behaves when it changes layers.

## Run the check

```text
recordbox --midi-coverage "DDJ-GRV6.midi.csv"
recordbox --midi-coverage-summary "XDJ-RX3.midi.csv" "OPUS-QUAD MIDI.midi.csv"
```

The first command explains individual rows. The second produces a JSON array of file names, model headers and input, output and parameter counts. Both commands read the named files without opening MIDI ports. One logical row can contain addresses for several decks. Input coverage counts a mapped action that accepts the declared type. Output coverage additionally checks model- and address-specific encodings where the hardware requires them. An indication that recordbox can read from a controller and an instruction that writes a device preference are separate capabilities.

## Factory maps and optional profiles

The 15 supplied files cover 11 distinct mapping bodies. Each of the OPUS-QUAD, XDJ-AZ, XDJ-RR and XDJ-RX2 pairs has identical bytes following the first line. Their header names describe alternate primary MIDI port labels. The original file and port name remain visible in MIDI settings. XDJ-AN has its own two-deck mapping and is matched by its own name.

The optional DDJ-GRV6, XDJ-RX3 and OPUS-QUAD profiles use independently documented controls. Trying one temporarily replaces the effective map for that connection. Imported factory files can select different pad modes and jog encodings. Compare the imported map with its own coverage report before trying a profile.

- DDJ-GRV6 includes single-color pads and five meter segments per channel. Drum Roll and shifted Trans apply to the drum bus. Shift with the forward release lever is unassigned in the published table. The imported file additionally lists hardware preferences whose output encodings require verification. [GRV6 guide](DDJ-GRV6.md)
- XDJ-RX3 includes hardware browsing, two loop/jump banks, slip loops, Release FX and four MIDI deck layers. The numbers on the touchscreen switch deck layers. Its native mappings and the optional profile offer different pad assignments. [RX3 guide](XDJ-RX3.md)
- OPUS-QUAD includes four-deck transport, browsing, cue monitoring, Beat FX timing and independent jog feedback. Its supplied 7-bit jog rows and manufacturer load-illumination addresses are documented separately. [OPUS-QUAD guide](OPUS-QUAD.md)
- The numbered Color FX choices on RX3, RX2, RR and FLX10 follow each mixer's labels. For example, the same B4 56 control selects PITCH on the RR and SWEEP on the RX2. Model, function name and wire address are considered together.
- An FLX6 export contains eight read-only indicator slots without a function name. recordbox preserves those exact lines when reading and round-tripping the map. The coverage report counts them separately. They do not send messages.

[Feedback formats and hardware checks](CONTROLLER-FEEDBACK.md)
