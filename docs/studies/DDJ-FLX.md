# DDJ-FLX2, FLX4, FLX6 and FLX10 imported mappings

Open **PERFORMANCE → MIDI**, select the controller’s primary input and load its mapping from an installed copy of rekordbox or a local CSV. On Windows, recordbox recognizes the model name inside the primary `MIDIIN (...)` port. On Linux, use the first MIDI endpoint of the matching ALSA client. Audio output and headphone routing are configured separately. [Controller setup and coverage](CONTROLLER-MAPPING-COVERAGE.md)

| Controller | Controls exercised in software | Remaining device-specific limits |
| --- | --- | --- |
| DDJ-FLX2 | Shift + BEAT SYNC opens the pad selector. A second press cancels. The four mode pads enter Hot Cue, Pad FX, Beat Loop or Sampler and clear the selector lamp. | Smart CFX, Smart Fader and hardware utility writes. |
| DDJ-FLX4 | The imported map connects transport, jogs, channel EQ, Color FX, performance pads and the channel and crossfaders. Pad FX bank selection updates the view, active bank, and mapped mode lamp. | Smart CFX changes combinations of effects and may change loops and keys. Smart Fader coordinates deck tempos, EQ and echo. These combinations and the hardware utility writes are unavailable. |
| DDJ-FLX6 | Sample Scratch loads the assigned sampler sound onto the addressed deck. One-shot starts at the slot offset. Loop starts a deck loop over the sample. Gate plays while held and returns to its cue when released. Shift + pad unloads the deck. The deck’s Load Lock and session transport guards apply. | Sample Scratch needs a track in the collection. The factory file has eight anonymous read-only slots. recordbox preserves them during import. The application flags this model for a manufacturer handshake, which can affect physical operation. |
| DDJ-FLX10 | The rotary press opens the selected folder, enters a playlist’s track list, or loads its highlighted track into the addressed deck. Two list presses on the same deck invoke Instant Doubles. Numbered pad banks and mapped lamps follow the active Pad Editor assignment. | The eight documented factory modes are supported assignments. Other Pad Editor modes, undocumented shifted gestures, permission messages and hardware utility writes are unavailable on these numbered banks. |

## FLX10 performance pads

| Factory bank | Mode | Pads and page buttons |
| --- | --- | --- |
| 1 | Hot Cue | A–H and I–P. Shift + pad removes the corresponding cue. |
| 2 | Pad FX1 | Effects A–P. Hold a pad to apply the assigned effect, release to end it. |
| 3 | Beat Jump | Four backward/forward pairs. The page buttons change the range. |
| 4 | Sampler | Trigger or retrigger the bank’s slots. Shift + a sounding pad stops it. Shift + an idle pad loads the selected track, subject to the sampler’s overwrite preference. The page buttons change sampler banks. |
| 5 | Keyboard | Select a Hot Cue and play its pitches on eight pads. The page buttons change pitch range. |
| 6 | Pad FX2 | Effects Q–AF across two pages. |
| 7 | Beat Loop | Select a loop size across two pages. Press the active size again to exit the loop. |
| 8 | Key Shift | Set the playing track’s pitch on eight pads. The page buttons change pitch range. |

In the 16-slot sampler layout, the right deck’s eight physical pads address slots 9–16. Both the FLX10 Sampler and the FLX6 Sample Scratch handlers use the selected bank. The FLX10 sends separate addresses for its two hardware pages. In Hot Cue, Pad FX and Beat Loop, they select different slots. In Sampler, Beat Jump, Keyboard and Key Shift, they address the eight pads of the current bank or range. Shift keeps the assigned effect in both Pad FX banks and the current jump amount in Beat Jump. [FLX10 manual, pp. 11 and 78–87](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX10/DDJ-FLX10_DRI1822D_manual.pdf) · [FLX10 MIDI message list E1](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX10/DDJ-FLX10_MIDI_Message_List_E1.pdf) · [FLX6 manual, p. 53](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX6/DDJ-FLX6_DRI1673B_manual.pdf)

The FLX2 selector LEDs use its published deck Note On addresses and the current selection state. On the FLX4, the ordinary Color FX controls remain available independently of the Smart CFX presets. [FLX2 desktop manual, p. 82](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX2/DDJ-FLX2_DRI1917A_manual.pdf) · [FLX2 MIDI message list E1](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX2/DDJ-FLX2_MIDI_Message_List_E1.pdf) · [FLX4 desktop manual, pp. 70–74](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX4/DDJ-FLX4_DRI1804A_manual.pdf)

## Verification

The four privately supplied CSVs parsed, round-tripped byte for byte, and loaded using model names, Windows primary inputs and ALSA first endpoints. After expanding multi-deck rows, the mapping loader reported 174 input and 152 output entries for FLX2, 340 and 279 for FLX4, 711 and 561 for FLX6, and 1,495 and 1,367 for FLX10. Each file loaded with zero rejected entries. To inspect which individual rows have application handlers, run `recordbox --midi-coverage FILE` with your local file. [Software coverage and physical checks](CONTROLLER-FEEDBACK.md)

Software tests use synthetic MIDI packets and generated audio. Jog feel, lamp timing, USB audio routing, and FLX6 startup still require testing on the respective units.
