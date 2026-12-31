# DDJ-FLX2, FLX4, FLX6 / FLX6-GT and FLX10 MIDI mappings

Open **PERFORMANCE → MIDI** and select the controller’s primary USB input. Use the Recordbox-authored built-in profile, or import your own CSV. An exact port-specific mapping still takes precedence; a primary FLX6-GT port can fall back to the FLX6 map. On Windows, recordbox recognizes the model name inside the primary `MIDIIN (...)` port. On Linux, use the first MIDI endpoint of the matching ALSA client. Audio output and headphone routing are configured separately. [Controller setup and coverage](CONTROLLER-MAPPING-COVERAGE.md)

| Controller | Controls exercised in software | Remaining device-specific limits |
| --- | --- | --- |
| DDJ-FLX2 | The Beat Sync pad-selector request uses input note `2A` and lamp note `78`. A second request cancels. The four selectors enter Hot Cue, Pad FX, Beat Loop or Sampler, with eight pads per bank. Shift clears a Hot Cue or stops a sampler slot. | Confirm the exact selector gesture and the board’s lamp behavior on hardware. Smart CFX, Smart Fader and utilities are not mapped. |
| DDJ-FLX4 | Transport, jogs, mixer and eight documented performance-pad banks: Hot Cue, Pad FX1/2, Beat Jump, Sampler, Keyboard, Beat Loop and Key Shift. Shift clears a Hot Cue or stops a sample. | Smart CFX changes combinations of effects and may change loops and keys. Smart Fader coordinates deck tempos, EQ and echo. These combinations and the hardware utility writes are unavailable. |
| DDJ-FLX6 / FLX6-GT | Eight documented banks include Pad FX, Keyboard, Key Shift and Sample Scratch. Sample Scratch loads the assigned sampler sound onto the addressed deck. One-shot starts at the slot offset. Loop starts a deck loop over the sample. Gate plays while held and returns to its cue when released. Shift + pad unloads the deck. The deck’s Load Lock and session transport guards apply. | Sample Scratch needs a track in the collection. Recordbox preserves the eight anonymous read-only slots in the previously tested import. USB startup, actual lamp behavior and the GT alias need hardware confirmation. No startup handshake or utility commands were added. |
| DDJ-FLX10 | The rotary press opens the selected folder, enters a playlist’s track list, or loads its highlighted track into the addressed deck. Two list presses on the same deck invoke Instant Doubles. Numbered pad banks and mapped lamps follow the active Pad Editor assignment. | The eight documented factory modes are supported assignments, and so are SLICER, ACTIVE CENSOR, SEQUENCE CALL and SP.SCRATCH. A number assigned to a USER mode selects it and its pads play that mode's items; one assigned to STEMS switches the four parts with pads 1 to 4 ([#323](https://github.com/fantuz/recordbox/issues/323)). Their Shift and page buttons stay inactive. The MIDI digital and cue markers are mapped. Other display data, the permission lamps (`Permission_PadMode1` to `8`) and hardware utilities remain unverified. |

## Additional USB controls and feedback

| Profile | Controls and feedback to check |
| --- | --- |
| FLX2 | Shift + Cue returns to track start. Try channel fader start. Shift + channel Cue selects the previous or next software Color FX. Shift + Master Cue toggles it. A track replacement requests a single load flash. |
| FLX4 | Try shifted transport, fader start, browser zoom and focus, four-beat loop, channel selection, Beat FX and 14-bit depth. Smart CFX controls Recordbox's Color FX selection. The manufacturer’s compound presets and Smart Fader remain unavailable. Load flashes and both channel meters use the FLX4 addresses. |
| FLX6 and GT | Try shifted pads, memory, fader starts, browser, both Merge FX units, both Beat FX units, four meters and four jog positions. Choose multi mode for the three FX slots per unit. Selecting the same slot again keeps it selected. Jog Cutter, dual-deck mirroring and the channel 4 sampler switch remain unqualified. |
| FLX10 | Try Active Part, Part ISO, six Color FX buttons, all 14 Beat FX positions, channel meters, deck jumps and browser controls. Use three-part stems to include bass in INST, and single FX for the effect selector. Use FX Part Select for deck effects on separated tracks. INST also selects bass on the FLX10. Shift + platter seeks. Slip Reverse follows the held button. Part Instant Doubles, Mix Point Link controls and hardware source switches remain unmapped. |

On FLX2, FLX4 and FLX6 the eight Beat Loop pads select ¼, ½, 1, 2, 4, 8, 16
and 32 beats. FLX10 uses its two-page bank starting at 1/64 beat. Check the
resulting loop length on screen before trying the next pad.

For FLX4, start with channel 1 selected in the software. Move the Beat FX
switch to channel 2, both channels, then channel 1. Each position must set
the complete pair, even on the first movement after connection. The extra
zero messages at `94 11` and `95 10` have no input binding. On FLX6 and GT,
check both units by moving through channels 1–4 and Master. Repeating a
selection should leave it in place. In external mixer mode, the hardware
selector must leave software assignments unchanged.

On FLX10, load a track and start with the tempo away from its original
value. Press and release Tempo Reset. The lamp should stay lit after release
and go out when the deck tempo changes again. Check each deck separately.

FLX4 and FLX6 channel meters use the five documented thresholds
(`26`, `41`, `57`, `65`, `77` in hexadecimal). FLX6 jog position uses 72
steps. FLX10 uses paired CCs for the digital marker and cue point at 0–359
degrees. An absent cue uses `7F/7F`. These are MIDI messages only. The app
does not request display permission, change utility settings or transfer
screen images. Check actual visibility and timing on the unit.

The [FLX2 manual](https://downloads.support.alphatheta.com/manuals/DDJ_FLX2_DRI1917A_manual.pdf#page=86),
[FLX2 table](https://assets.pioneerdjhub.com/DDJ-FLX2_MIDI_Message_List_E1.pdf),
[Mixxx FLX4 mapping](https://github.com/mixxxdj/mixxx/blob/main/res/controllers/Pioneer-DDJ-FLX4.midi.xml)
and [FLX6-GT overview](https://www.pioneerdj.com/en/product/dj-controllers/ddj-flx6-gt/)
supplement the manufacturer tables below. The GT uses the FLX6 profile.
Independent hardware confirmation of that shared layout is still pending.

## FLX10 FX Part Select

The three buttons above the mixer select the parts sent to Sound Color FX,
Pad FX and Beat FX on each assigned deck. This follows the
[FLX10 instructions, p. 101](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX10/DDJ-FLX10_DRI1822D_manual.pdf#page=101).
The selection is shared. Each deck still has its own audio, FX assignments
and filter history. For example, assign Beat FX to channel 2 and leave only
VOCAL lit to process deck 2's vocals while its instruments and drums play dry.

1. In Performance mode with internal mixing, load a track and prepare stems.
   Start with all three FX buttons lit. Use the deck channel as the FX target.
2. Toggle DRUMS and INST off. Listen for dry percussion and instruments while
   applying a filter or a rhythmic gate to vocals. INST controls instruments
   and bass together even in four-part mode. The on-screen four-part panel
   can select bass separately. The INST lamp indicates the whole group.
3. Switch to drums only. Compare the master and headphone cue. Cue includes
   the deck Color FX before faders. Pad FX and Beat FX follow the faders.
4. Restore all three buttons for ordinary channel effects. Check a second
   deck, then try a tempo change with Master Tempo, a loop and a hot cue.

The existing separation supplies both signals. This switch does not start
another model, change the GPU provider or write another stem cache. Tracks
without separation use whole-channel effects. During progressive separation,
an unfinished section plays dry under selective routing. Previous effect
tails can still decay. Effects on Master process the recombined signal.
The sampler and direct external mixer outputs keep their existing routes.
When Active Censor has configured regions, the post-fader rack receives the
censored channel as a whole to avoid restoring censored audio. Real controller
timing, GPU throughput and hardware monitoring still need device checks.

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

In the 16-slot sampler layout, the right deck’s eight physical pads address slots 9–16. Both the FLX10 Sampler and the FLX6 Sample Scratch handlers use the selected bank. The FLX10 sends separate addresses for its two hardware pages. In Hot Cue, Pad FX and Beat Loop, they select different slots. In Sampler, Beat Jump, Keyboard and Key Shift, they address the eight pads of the current bank or range. Shift + Hot Cue deletes the addressed cue; Shift + Sampler stops or loads the addressed slot. In Keyboard, Shift with pads 1–6 deletes that hot cue and Shift with pads 7 and 8 turns the keyboard page; in Key Shift, Shift with pads 7 and 8 turns the page. These follow the named rows rekordbox resolves the numbered rows to in its FLX4, FLX6 and DDJ-400 mappings. The profile declares the documented shifted wire addresses because Pad Editor can move a supported assignment to any numbered bank. An address with no matching handler for its current assignment is inactive, such as Shift in Beat Loop or Shift with Key Shift pads 1–6, where rekordbox assigns no function; it does not implement a new shifted control. The DDJ-800, DDJ-1000, DDJ-XP1, DDJ-XP2, DJM-S7 and DJM-S11 factory mappings use the same numbered rows ([Pad mode templates](CONTROLLER-MAPPING-COVERAGE.md#pad-mode-templates)). [FLX10 manual, pp. 11 and 78–87](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX10/DDJ-FLX10_DRI1822D_manual.pdf) · [FLX10 MIDI message list E1](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX10/DDJ-FLX10_MIDI_Message_List_E1.pdf) · [FLX6 manual, p. 53](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX6/DDJ-FLX6_DRI1673B_manual.pdf)

The FLX2 selector LEDs use its published deck Note On addresses and the current selection state. On the FLX4, the ordinary Color FX controls remain available independently of the Smart CFX presets. [FLX2 desktop manual, p. 82](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX2/DDJ-FLX2_DRI1917A_manual.pdf) · [FLX2 MIDI message list E1](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX2/DDJ-FLX2_MIDI_Message_List_E1.pdf) · [FLX4 desktop manual, pp. 70–74](https://downloads.support.alphatheta.com/manuals/dj-controllers/DDJ-FLX4/DDJ-FLX4_DRI1804A_manual.pdf)

The FLX6 MIDI chart identifies `50`–`57` as **Key Shift**, not Sample Scratch; the Sample Scratch pads use `70`–`77`. Shift + SAMPLER selects it via input `6F`, whose published lamp address is `6B`. The FLX4's eight banks are not interchangeable with the FLX6 bank list. [FLX4 MIDI messages](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX4/DDJ-FLX4_MIDI_message_List_E1.pdf) · [FLX6 MIDI messages](https://www.pioneerdj.com/-/media/pioneerdj/software-info/controller/ddj-flx6/ddj-flx6_midi_message_list_e1.pdf/) · [FLX6 control functions](https://www.pioneerdj.com/-/media/pioneerdj/software-info/controller/ddj-flx6/ddj-flx6_hardwarediagram_rekordbox_e1.pdf#page=2).

## Verification

The following counts are expanded input and output entries in the
**bundled** CSV files. Each high-resolution pair counts once. A declared
address does not imply that every assigned mode has a handler or that
a physical control has been verified.

| Built-in profile | Inputs | Outputs |
| --- | ---: | ---: |
| FLX2 | 155 | 86 |
| FLX4 | 258 | 177 |
| FLX6 and GT | 683 | 391 |
| FLX10 | 1,398 | 668 |

Replay covers primary USB labels, ambiguous outputs, interleaved coarse
and fine values on all decks, pad lights, meter thresholds and jog formats.
For a hardware check, record one knob or button at a time. On FLX4 and
FLX6, test the two orange meter segments using low monitor volume. On FLX10,
check both marker positions at track start, set a cue, then clear it. On
every unit disconnect and reconnect while stopped, and verify the other
deck keeps its state. Use the [controller checklist](CONTROLLER-COVERAGE.md)
for audio and reporting.

### Earlier import checks

The four privately supplied CSVs parsed, round-tripped byte for byte, and loaded using model names, Windows primary inputs and ALSA first endpoints. After expanding multi-deck rows, the mapping loader reported 174 input and 152 output entries for FLX2, 340 and 279 for FLX4, 711 and 561 for FLX6, and 1,495 and 1,367 for FLX10. Each file loaded with zero rejected entries. To inspect which individual rows have application handlers, run `recordbox --midi-coverage FILE` with your local file. [Software coverage and physical checks](CONTROLLER-FEEDBACK.md)

Software tests use synthetic MIDI packets from the public charts and generated audio. To collect a minimal hardware trace, run `recordbox --midi-ports` and then `recordbox --midi-probe "exact input name" 10` with the other DJ app closed if it owns the port. Record OS, firmware, deck layer, mode and one press/release or jog gesture at a time. Jog feel, lamp timing, USB audio routing, and FLX6 startup still require testing on units. Keep private maps local and do not include their contents in an issue.
