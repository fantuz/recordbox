# Built-in controller library

The source manifest lists 119 entries (105 device profiles and 14 templates), separate from the hand-made profiles below.

recordbox loads one of these profiles when a controller with a matching MIDI port name connects
and no AlphaTheta factory mapping or user mapping is available (**MIDI → Controller setup →
Use a built-in test profile**). MIDI Learn changes are saved on top, as for any mapping.

For a CDJ or DJM, Recordbox checks the connected name first, then known aliases
for that model. Numbered units keep separate mappings. On Linux, select the primary
MIDI port. Recordbox recognizes a truncated ALSA suffix on port zero when the full
model name remains intact. Save a separate mapping for a secondary port.

On OPUS-QUAD, the deck number for Tempo Reset and Reverse lamps must match
the MIDI channel. A mismatched entry is ignored, including when clearing lamps.

Profiles converted from Mixxx cover buttons, faders, knobs, browsing and the lamps Mixxx drives
directly. Six profiles also include source-checked jog bindings. Other script-only controls
are not translated automatically. See [Jog wheels](CONTROLLER-JOGS.md) for the supported
MIDI Learn formats and how to test HID and direct USB separately. These profiles are GPL-2.0-or-later: see
[the notice](../app/src/midi/profiles/mixxx/NOTICE.md). These CSVs are separate runtime data
under `controller-profiles/mixxx` in the package (under `Contents/Resources` on macOS).
They are not compiled into the executable or fetched automatically. Remove that folder
from an unsigned application layout to disable those presets, or omit the optional
files when building from source. Do not change a sealed macOS application bundle:
editing its resources invalidates its signature. For a standalone source build,
set `RECORDBOX_MIXXX_PROFILES` to the absolute path of the Mixxx CSV folder before launch.
MIDI Learn, imported maps, and Recordbox-authored presets work without the Mixxx data.

Hand-made profiles (DDJ-200, DDJ-400,
DDJ-800, DDJ-1000, DDJ-GRV6, XDJ-RX3, OPUS-QUAD, Hercules and Numark models) are described in
[Checking a controller mapping](studies/CONTROLLER-MAPPING-COVERAGE.md).

For the DDJ-GRV6, see [Groove Circuit capture and MIDI mappings](GROOVE-CIRCUIT-CAPTURE.md).

Pioneer DJ profiles marked "generated" come from AlphaTheta's published *List of MIDI
messages* for each model (on pioneerdj.com, and collected at
[pestrela/ddj](https://github.com/pestrela/ddj)). `tools/controllers/pioneer_profile.py`
keeps a row only when the model's list confirms its MIDI channels, number, SHIFT state and
control name, and where the list prints both, that the decimal and hex numbers agree. Pad
rows also need the pad mode printed beside them for every pad of the bank. These profiles
cover the decks, jogs, mixer, browser, loop buttons, both FX units, sampler volume and the
pad banks the list names (Hot Cue, Pad FX, Slicer, Sampler, Beat Jump and others; the
DDJ-XP1 and XP2 banks by pad mode number) without guessing. SHIFT layers the list doesn't
name are left for MIDI Learn. `tools/controllers/pioneer_batch.py` regenerates them all, adds
missing confirmed rows to the hand-made DDJ-400, DDJ-800 and DDJ-1000 profiles without
rebinding a code, and stops on any disagreement. Checked against the hand-made DDJ-200,
DDJ-400, DDJ-800, DDJ-1000, DDJ-FLX6, DDJ-FLX10, XDJ-XZ and XDJ-RX3 profiles, the generator
gives no disagreements. These are generated, not hardware-checked: each tip says what to try.

See [FLX2, XDJ-AZ and T10 qualification](studies/FLX2-XDJ-AZ-T10.md) for USB maps and hardware checks.

See [Numark and Pioneer controller coverage](studies/CONTROLLER-COVERAGE.md) for setup, MIDI controls, HID diagnostics and LINK limits.

See [CDJ USB MIDI profiles](CDJ-MIDI.md) for the separately authored player maps and limits.

See [Pioneer DJM mixers](DJM-MIDI.md) for model-specific software mixer profiles and setup.

See [Korg SQ-1](SQ-1-MIDI.md) for the opt-in USB sampler template and setup.

See [Korg NTS-3 kaoss pad kit](NTS-3-MIDI.md) for the opt-in Beat FX touch template.

See [MIDI clock output](MIDI-CLOCK.md) to send the master deck's tempo to an effects unit
such as the NTS-3 or the KAOSS PAD V. It is separate from mappings and templates and off by default.

**Templates** require explicit selection. In the MIDI window, select the connection
and choose **Template**. Stop the template to restore the previous map. The choice
lasts for this connection and leaves saved MIDI Learn assignments intact.

### Hercules DJControl Inpulse 300 MK2

The MK2 can advertise the same MIDI port as the original Inpulse 300. Recordbox
keeps the original profile for that name. If the unit says **MK2**, choose
**DJControl Inpulse 300 MK2 · Mixxx** before playing. On both decks, test
Auto Loop, 4-Beat Loop and Reloop/Exit. The original map uses the latter two
buttons for Loop In and Loop Out. Jogs, Vinyl and other script-only controls
still need MIDI Learn. Physical operation and LED feedback need a hardware test.

This optional template uses the XML from [Mixxx #17757](https://github.com/mixxxdj/mixxx/pull/17757).
To regenerate it, pass the [pinned XML](https://github.com/mixxxdj/mixxx/blob/d7e9600d97f1e5ee61b5d5ab198662716be63564/res/controllers/Hercules_DJControl_Inpulse_300mk2.midi.xml)
to the import command below with <code>--inpulse-300-mk2 PATH</code>. Keep the original
filename and bytes. A normal refresh retains the separate template.

### Korg nanoKONTROL2 template

Use **CC mode**, not a DAW mode. In KORG KONTROL Editor, confirm channel 1 and the
assignments below. Buttons must send 127 on press and 0 on release (Momentary mode).
Keep your existing scene backed up if you change it. This layout sends no LED messages.
See the [Korg parameter guide](https://cdn.korg.com/us/support/download/files/c8d0cd6808e12d3672845cadcdbbfe9b.pdf)
for the mode and editor settings. Apply **Korg nanoKONTROL2 · Recordbox** only to its selected MIDI connection. The separate **nanoKONTROL · Mixxx** template targets the older model.

| Surface | MIDI CC (decimal) | Recordbox function |
| --- | --- | --- |
| Faders 1–3 | 0–2 | Decks 1/2 volume, crossfader |
| Knobs 1–6 | 16–21 | Low, mid and high EQ (deck 1, then deck 2) |
| Knobs 7–8 | 22–23 | Decks 1/2 Color FX amount |
| Solo 1–4 | 32–35 | Decks 1/2 play/pause, then sync |
| Mute 1–4 | 48–51 | Decks 1/2 cue, then headphone cue |
| Rec 1–8 | 64–71 | Hot cues 1–4 (deck 1, then deck 2) |

Other controls are unmapped. In particular, hardware transport buttons do not act
on a deck implicitly. Use Stop template before using MIDI Learn to make your own map.

### Novation Launchpad Mini MK3 template

Use the **MIDI** interface, not its DAW port. On the surface, hold **Session** to open
Setup, then press the bottom Scene Launch button for **Programmer mode**. See the
[Novation programmer's guide](https://downloads.novationmusic.com/novation/launchpad-mk3/launchpad-mini-mk3-0).
Choose **Novation Launchpad Mini MK3 · Recordbox** in the template menu for that connection.

| 8×8 grid rows from the top | Recordbox function, left to right |
| --- | --- |
| 1 | Deck 1 hot cues 1–8 |
| 2 | Deck 2 hot cues 1–8 |
| 3 | Play/pause, cue, sync and 4-beat loop, for deck 1 then deck 2 |

The remaining pads and edge buttons are unbound in Recordbox. There is no lamp feedback
or automatic device-mode switch. Stop the template and switch back to Live mode when done.

Regenerate with `python tools/controllers/mixxx_import.py MIXXX_CHECKOUT --commit SHA`, then
`python tools/controllers/build_library.py`. `tools/controllers/compare_profiles.py` compares the
hand-made profiles with Mixxx's mappings for the same models
([report](studies/HANDMADE-VS-MIXXX.md)).

| Model | MIDI port names | Source | Licence |
| --- | --- | --- | --- |
| DDJ-RB | DDJ-RB, Pioneer DDJ-RB, Pioneer DJ DDJ-RB | Recordbox, from Pioneer DJ DDJ-RB List of MIDI Messages | MIT |
| DDJ-REV1 | DDJ-REV1, Pioneer DDJ-REV1, Pioneer DJ DDJ-REV1 | Recordbox, from Pioneer DJ DDJ-REV1 List of MIDI Messages E1 | MIT |
| XDJ-700 | XDJ-700, Pioneer XDJ-700, Pioneer DJ XDJ-700 | Recordbox, from Pioneer DJ XDJ-700 operating instructions, MIDI message list | MIT |
| XDJ-1000 | XDJ-1000, Pioneer XDJ-1000, Pioneer DJ XDJ-1000 | Recordbox, from Pioneer DJ XDJ-1000 operating instructions, MIDI message list | MIT |
| XDJ-1000MK2 | XDJ-1000MK2, Pioneer XDJ-1000MK2, Pioneer DJ XDJ-1000MK2, XDJ-1000 MK2, Pioneer XDJ-1000 MK2, Pioneer DJ XDJ-1000 MK2 | Recordbox, from Pioneer DJ XDJ-1000MK2 operating instructions, MIDI message list | MIT |
| XDJ-XZ | XDJ-XZ, Pioneer XDJ-XZ, Pioneer DJ XDJ-XZ, XDJ-XZ (1), Pioneer DJ XDJ-XZ (1) | Recordbox, from Pioneer DJ XDJ-XZ List of MIDI Messages E3 | MIT |
| Party Mix II | Party Mix II, Numark Party Mix II, Party Mix MKII, Numark Party Mix MKII, Party Mix MK2, Numark Party Mix MK2 | Recordbox, from Numark Party Mix II manual and community MIDI references | MIT |
| XDJ-AZ | XDJ-AZ, Pioneer XDJ-AZ, AlphaTheta XDJ-AZ, Pioneer DJ XDJ-AZ, XDJ-AZ MIDI, AlphaTheta XDJ-AZ MIDI | Recordbox, from AlphaTheta XDJ-AZ List of MIDI Messages E1 | MIT |
| DDJ-FLX2 | DDJ-FLX2, Pioneer DDJ-FLX2, AlphaTheta DDJ-FLX2, Pioneer DJ DDJ-FLX2 | Recordbox, from AlphaTheta DDJ-FLX2 List of MIDI Messages E1 | MIT |
| DDJ-FLX4 | DDJ-FLX4, Pioneer DDJ-FLX4, AlphaTheta DDJ-FLX4, Pioneer DJ DDJ-FLX4 | recordbox, from AlphaTheta's DDJ-FLX4 List of MIDI messages ver. 1.0 | MIT |
| DDJ-FLX6 | DDJ-FLX6, DDJ-FLX6-GT, Pioneer DDJ-FLX6, AlphaTheta DDJ-FLX6, Pioneer DDJ-FLX6-GT, Pioneer DJ DDJ-FLX6-GT, AlphaTheta DDJ-FLX6-GT, Pioneer DJ DDJ-FLX6 | recordbox, from AlphaTheta's DDJ-FLX6 List of MIDI messages | MIT |
| DDJ-1000SRT | DDJ-1000SRT, Pioneer DDJ-1000SRT, AlphaTheta DDJ-1000SRT, Pioneer DJ DDJ-1000SRT | recordbox, generated from AlphaTheta's DDJ-1000SRT List of MIDI messages | MIT |
| DDJ-FLX10 | DDJ-FLX10, Pioneer DDJ-FLX10, AlphaTheta DDJ-FLX10, Pioneer DJ DDJ-FLX10 | recordbox, generated from AlphaTheta's DDJ-FLX10 List of MIDI messages | MIT |
| DDJ-RR | DDJ-RR, Pioneer DDJ-RR, AlphaTheta DDJ-RR, Pioneer DJ DDJ-RR | recordbox, generated from AlphaTheta's DDJ-RR List of MIDI messages | MIT |
| DDJ-RX | DDJ-RX, Pioneer DDJ-RX, AlphaTheta DDJ-RX, Pioneer DJ DDJ-RX | recordbox, generated from AlphaTheta's DDJ-RX List of MIDI messages | MIT |
| DDJ-RZ | DDJ-RZ, Pioneer DDJ-RZ, AlphaTheta DDJ-RZ, Pioneer DJ DDJ-RZ | recordbox, generated from AlphaTheta's DDJ-RZ List of MIDI messages | MIT |
| DDJ-RZX | DDJ-RZX, Pioneer DDJ-RZX, AlphaTheta DDJ-RZX, Pioneer DJ DDJ-RZX | recordbox, generated from AlphaTheta's DDJ-RZX List of MIDI messages | MIT |
| DDJ-SR | DDJ-SR, Pioneer DDJ-SR, AlphaTheta DDJ-SR, Pioneer DJ DDJ-SR | recordbox, generated from AlphaTheta's DDJ-SR List of MIDI messages | MIT |
| DDJ-SR2 | DDJ-SR2, Pioneer DDJ-SR2, AlphaTheta DDJ-SR2, Pioneer DJ DDJ-SR2 | recordbox, generated from AlphaTheta's DDJ-SR2 List of MIDI messages | MIT |
| DDJ-SX2 | DDJ-SX2, Pioneer DDJ-SX2, AlphaTheta DDJ-SX2, Pioneer DJ DDJ-SX2 | recordbox, generated from AlphaTheta's DDJ-SX2 List of MIDI messages | MIT |
| DDJ-SX3 | DDJ-SX3, Pioneer DDJ-SX3, AlphaTheta DDJ-SX3, Pioneer DJ DDJ-SX3 | recordbox, generated from AlphaTheta's DDJ-SX3 List of MIDI messages | MIT |
| DDJ-SZ | DDJ-SZ, Pioneer DDJ-SZ, AlphaTheta DDJ-SZ, Pioneer DJ DDJ-SZ | recordbox, generated from AlphaTheta's DDJ-SZ List of MIDI messages | MIT |
| DDJ-SZ2 | DDJ-SZ2, Pioneer DDJ-SZ2, AlphaTheta DDJ-SZ2, Pioneer DJ DDJ-SZ2 | recordbox, generated from AlphaTheta's DDJ-SZ2 List of MIDI messages | MIT |
| DDJ-SX | DDJ-SX, Pioneer DDJ-SX, Pioneer DJ DDJ-SX | recordbox, generated from AlphaTheta's DDJ-SX List of MIDI messages | MIT |
| DDJ-SB3 | DDJ-SB3, Pioneer DDJ-SB3, Pioneer DJ DDJ-SB3 | recordbox, generated from AlphaTheta's DDJ-SB3 List of MIDI messages | MIT |
| DDJ-SP1 | DDJ-SP1, Pioneer DDJ-SP1, Pioneer DJ DDJ-SP1 | recordbox, generated from AlphaTheta's DDJ-SP1 List of MIDI messages | MIT |
| DDJ-XP1 | DDJ-XP1, Pioneer DDJ-XP1, Pioneer DJ DDJ-XP1 | recordbox, generated from AlphaTheta's DDJ-XP1 List of MIDI messages | MIT |
| DDJ-XP2 | DDJ-XP2, Pioneer DDJ-XP2, AlphaTheta DDJ-XP2, Pioneer DJ DDJ-XP2 | recordbox, generated from AlphaTheta's DDJ-XP2 List of MIDI messages | MIT |
| DJM-S7 | DJM-S7, Pioneer DJM-S7, AlphaTheta DJM-S7, Pioneer DJ DJM-S7 | recordbox, generated from AlphaTheta's DJM-S7 List of MIDI messages | MIT |
| DJM-S9 | DJM-S9, Pioneer DJM-S9, Pioneer DJ DJM-S9 | recordbox, generated from AlphaTheta's DJM-S9 List of MIDI messages | MIT |
| DJM-S11 | DJM-S11, Pioneer DJM-S11, AlphaTheta DJM-S11, Pioneer DJ DJM-S11 | recordbox, generated from AlphaTheta's DJM-S11 List of MIDI messages | MIT |
| XDJ-RX | XDJ-RX, Pioneer XDJ-RX, Pioneer DJ XDJ-RX | recordbox, generated from AlphaTheta's XDJ-RX List of MIDI messages | MIT |
| XDJ-RX2 | XDJ-RX2, Pioneer XDJ-RX2, Pioneer DJ XDJ-RX2, Pioneer DJ XDJ-RX2 MIDI | recordbox, generated from AlphaTheta's XDJ-RX2 List of MIDI messages | MIT |
| XDJ-RR | XDJ-RR, Pioneer XDJ-RR, Pioneer DJ XDJ-RR, Pioneer DJ XDJ-RR MIDI | recordbox, generated from AlphaTheta's XDJ-RR List of MIDI messages | MIT |
| Korg nanoKONTROL2 | template (applied by hand) | Original recordbox layout for Korg nanoKONTROL2 CC mode | MIT |
| Novation Launchpad Mini MK3 | template (applied by hand) | Original recordbox layout from Novation Programmer's Reference Manual p. 10 | MIT |
| MPD24 | template (applied by hand) | Mixxx Akai MPD24.midi.xml by klico | GPL-2.0-or-later |
| VMS2 | American Audio VMS2, VMS2 | Mixxx American Audio VMS2.midi.xml by Stefan Nuernberger | GPL-2.0-or-later |
| VMS4/4.1 | American Audio VMS4, American Audio VMS4.1, VMS4, VMS4.1 | Mixxx American Audio VMS4.midi.xml by Anders Gunnarsson & Sean M. Pappalardo | GPL-2.0-or-later |
| BCD2000 | BCD2000, Behringer BCD2000 | Mixxx Behringer BCD2000.midi.xml by Golzo | GPL-2.0-or-later |
| BCD3000 Advanced | BCD3000 Advanced, Behringer BCD3000 Advanced | Mixxx Behringer BCD3000 Advanced.midi.xml by Joachim | GPL-2.0-or-later |
| BCD3000 | BCD3000, Behringer BCD3000 | Mixxx Behringer BCD3000.midi.xml by Aposto | GPL-2.0-or-later |
| CMD Micro | Behringer CMD Micro, CMD Micro | Mixxx Behringer CMD Micro.midi.xml by tecywiz121 | GPL-2.0-or-later |
| CMD STUDIO 4a | Behringer CMD STUDIO 4a, CMD STUDIO 4a | Mixxx Behringer CMDStudio4a.midi.xml by Craig Easton | GPL-2.0-or-later |
| MIX-101 | DJ-Tech MIX-101, MIX-101 | Mixxx DJ-Tech Mix-101.midi.xml by rasda | GPL-2.0-or-later |
| i-Mix Reload | DJ-Tech i-Mix Reload, i-Mix Reload | Mixxx DJ-Tech i-Mix Reload.midi.xml by vininim | GPL-2.0-or-later |
| MC4000 | Denon MC4000, MC4000 | Mixxx Denon MC4000.midi.xml by Tim Rae | GPL-2.0-or-later |
| MC6000MK2 | Denon MC6000MK2, MC6000MK2 | Mixxx Denon-MC6000MK2.midi.xml by Uwe Klotz a/k/a tapir | GPL-2.0-or-later |
| MC7000 | Denon MC7000, MC7000 | Mixxx Denon-MC7000.midi.xml by OsZ, JL | GPL-2.0-or-later |
| Electrix Tweaker | template (applied by hand) | Mixxx Electrix Tweaker.midi.xml by Be | GPL-2.0-or-later |
| Evolution X-Session | Evolution X-Session | Mixxx Evolution_Xsession.midi.xml by Amias Channer | GPL-2.0-or-later |
| FaderFox DJ2 | FaderFox DJ2 | Mixxx FaderFoxDJ2.midi.xml by Sacha Berger, Gosseyn | GPL-2.0-or-later |
| FirstMix | FirstMix, Gemini FirstMix | Mixxx Gemini FirstMix.midi.xml by mcsquared88 | GPL-2.0-or-later |
| DJ Console Mac Edition | DJ Console Mac Edition, Hercules DJ Console Mac Edition | Mixxx Hercules DJ Console Mac Edition.midi.xml by Daniel Svensson | GPL-2.0-or-later |
| DJ Console Mk2 | DJ Console Mk2, Hercules DJ Console Mk2 | Mixxx Hercules DJ Console Mk2.midi.xml by Garth Dahlstrom | GPL-2.0-or-later |
| DJ Console MK4 | DJ Console MK4, Hercules DJ Console MK4 | Mixxx Hercules DJ Console Mk4.midi.xml by Dj kork | GPL-2.0-or-later |
| DJ Console RMX2 | DJ Console RMX2, Hercules DJ Console RMX2 | Mixxx Hercules DJ Console RMX 2.midi.xml by Circuitfry | GPL-2.0-or-later |
| DJ Control AIR | DJ Control AIR, Hercules DJ Control AIR | Mixxx Hercules DJ Control AIR.midi.xml by rojaro | GPL-2.0-or-later |
| DJ Control Instinct | DJ Control Instinct, Hercules DJ Control Instinct | Mixxx Hercules DJ Control Instinct.midi.xml by Mich Wyser | GPL-2.0-or-later |
| DJ Control MP3 | DJ Control MP3, Hercules DJ Control MP3 | Mixxx Hercules DJ Control MP3.midi.xml by Vittorio Colao | GPL-2.0-or-later |
| DJControl Compact | DJControl Compact, Hercules DJControl Compact | Mixxx Hercules DJControl Compact.midi.xml by Owen Williams | GPL-2.0-or-later |
| DJControl MIX | DJControl MIX, Hercules DJControl MIX | Mixxx Hercules DJControl MIX.midi.xml by DJ Phatso for Hercules Technical Support, contributions by Kerrick Staley | GPL-2.0-or-later |
| DJControl Starlight | DJControl Starlight, Hercules DJControl Starlight | Mixxx Hercules DJControl Starlight.midi.xml by DJ Phatso for Hercules Technical Support, contributions by Kerrick Staley | GPL-2.0-or-later |
| DJControl Inpulse 300 | DJControl Inpulse 300, Hercules DJControl Inpulse 300 | Mixxx Hercules_DJControl_Inpulse_300.midi.xml by DJ Phatso for Hercules Technical Support | GPL-2.0-or-later |
| DJControl Inpulse 500 | DJControl Inpulse 500, Hercules DJControl Inpulse 500 | Mixxx Hercules_DJControl_Inpulse_500.midi.xml by DJ Phatso, Event1ne and Reset Reboot | GPL-2.0-or-later |
| DJControl Jogvision | DJControl Jogvision, Hercules DJControl Jogvision | Mixxx Hercules_DJControl_Jogvision.midi.xml by DJ Phatso for Hercules Technical Support | GPL-2.0-or-later |
| Discover DJ | Discover DJ, Ion Discover DJ | Mixxx Ion Discover DJ.midi.xml by Rick Prokup | GPL-2.0-or-later |
| Discover DJ Pro | Discover DJ Pro, Ion Discover DJ Pro | Mixxx Ion-Discover-DJ-Pro.midi.xml by joachim,meltedpianoman | GPL-2.0-or-later |
| Keith McMillen Instruments QuNeo | template (applied by hand) | Mixxx KANE_QuNeo.midi.xml by Daniel Leja | GPL-2.0-or-later |
| Kontrol DJ KDJ500 | Kontrol DJ KDJ500 | Mixxx Kontrol Dj KDJ500.midi.xml by bonkhead and dnine | GPL-2.0-or-later |
| nanoKONTROL | template (applied by hand) | Mixxx Korg nanoKONTROL.midi.xml by ePoxi | GPL-2.0-or-later |
| KAOSS DJ | KAOSS DJ, Korg KAOSS DJ | Mixxx Korg-KAOSS-DJ.midi.xml by Seb Dooris, Fayaaz Ahmed, Lee Arromba, Raphael Quast | GPL-2.0-or-later |
| X-Session Pro | M-Audio X-Session Pro, X-Session Pro | Mixxx M-Audio_Xsession_pro.midi.xml by Karli | GPL-2.0-or-later |
| MIDI Keyboard | template (applied by hand) | Mixxx Midi-Keyboard.midi.xml by the Mixxx contributors | GPL-2.0-or-later |
| MidiTech MidiControl | template (applied by hand) | Mixxx MidiTech-MidiControl.midi.xml by the Mixxx contributors | GPL-2.0-or-later |
| U-Mix Control 2 | MixVibes U-Mix Control 2, U-Mix Control 2 | Mixxx MixVibes U-Mix Control 2.midi.xml by peper | GPL-2.0-or-later |
| U-Mix Control Pro 2 | MixVibes U-Mix Control Pro 2, U-Mix Control Pro 2 | Mixxx MixVibes U-Mix Control Pro 2.midi.xml by tomtom (thomas-8) | GPL-2.0-or-later |
| Mixman DM2 | Mixman DM2 | Mixxx Mixman DM2 (Linux).midi.xml by Jan Jockusch | GPL-2.0-or-later |
| DJ2Go | DJ2Go, Numark DJ2Go | Mixxx Numark DJ2Go.midi.xml by Alimantado, mod by Coval | GPL-2.0-or-later |
| MIXTRACK | MIXTRACK, Numark MIXTRACK | Mixxx Numark MIXTRACK.midi.xml by Matteo (matteo@magm3.com), RAWRR, and uncleeugene | GPL-2.0-or-later |
| MixTrack (Pro) II | MixTrack II, MixTrack Pro II, Numark MixTrack II, Numark MixTrack Pro II | Mixxx Numark Mixtrack 2.midi.xml by SNOWY, Armen Rizal, ninomp, special thanks to Thomas Preston and Ricecows (rj@ricecows.net) | GPL-2.0-or-later |
| Mixtrack Platinum FX | Mixtrack Platinum FX, Numark Mixtrack Platinum FX | Mixxx Numark Mixtrack Platinum FX.midi.xml by Evoixmr mixxx 2.4 version updated from - QGazQ tweaks of Octopussy based on mapping from h67ma, bad1dea5, photoenix, Matthew Nicholson, Ending, Kaj Bostrom | GPL-2.0-or-later |
| MixTrack Pro | MixTrack Pro, Numark MixTrack Pro | Mixxx Numark Mixtrack Pro.midi.xml by Matteo (matteo@magm3.com), James Ralston, and D. J. Freije (dario2004@gmail.com) | GPL-2.0-or-later |
| N4 | Numark N4 | Mixxx Numark N4.midi.xml by Swiftb0y | GPL-2.0-or-later |
| Mixstream Pro | Mixstream Pro, Numark Mixstream Pro | Mixxx Numark-Mixstream-Pro.midi.xml by danielkinahan and ptrex (aka audministrator) | GPL-2.0-or-later |
| Mixtrack (Pro) 3 | Mixtrack 3, Mixtrack Pro 3, Numark Mixtrack 3, Numark Mixtrack Pro 3 | Mixxx Numark-Mixtrack-3.midi.xml by Stéphane Morin | GPL-2.0-or-later |
| Party Mix | Numark Party Mix, Party Mix | Mixxx Numark-Party-Mix.midi.xml by olaf | GPL-2.0-or-later |
| DJ2GO2 Touch | DJ2GO2 Touch, Numark DJ2GO2 Touch | Mixxx Numark_DJ2GO2_Touch.midi.xml by tandy1000 | GPL-2.0-or-later |
| CDJ-2000 | CDJ-2000, Pioneer CDJ-2000 | Recordbox, from AlphaTheta CDJ-2000 published MIDI input table | MIT |
| CDJ-2000NXS | CDJ-2000NXS, Pioneer CDJ-2000NXS, CDJ-2000nexus, Pioneer CDJ-2000nexus | Recordbox, from AlphaTheta CDJ-2000NXS published MIDI input table | MIT |
| CDJ-2000NXS2 | CDJ-2000NXS2, Pioneer CDJ-2000NXS2, CDJ-2000nexus2, Pioneer CDJ-2000nexus2 | Recordbox, from Pioneer DJ CDJ-2000NXS2 operating instructions, p. 38 | MIT |
| CDJ-3000 | CDJ-3000, Pioneer CDJ-3000, AlphaTheta CDJ-3000 | Recordbox, from AlphaTheta CDJ-3000 published MIDI input table | MIT |
| CDJ-3000X | CDJ-3000X, AlphaTheta CDJ-3000X, Pioneer CDJ-3000X | Recordbox, from AlphaTheta CDJ-3000X MIDI Message List | MIT |
| CDJ-850 | CDJ-850, Pioneer CDJ-850 | Mixxx Pioneer CDJ-850.midi.xml by Ilkka Tuohela <hile@iki.fi> | GPL-2.0-or-later |
| DDJ-SB | DDJ-SB, Pioneer DDJ-SB, Pioneer DJ DDJ-SB | Mixxx Pioneer-DDJ-SB.midi.xml by Joan Ardiaca Jové | GPL-2.0-or-later |
| DDJ-SB2 | DDJ-SB2, Pioneer DDJ-SB2, Pioneer DJ DDJ-SB2 | Mixxx Pioneer-DDJ-SB2.midi.xml by Be, Michael Stahl (DG3NEC) | GPL-2.0-or-later |
| Jockey 3 ME | Jockey 3 ME, Reloop Jockey 3 ME | Mixxx Reloop Jockey 3 ME.midi.xml by Chris2000SP | GPL-2.0-or-later |
| Terminal Mix 2/4 | Reloop Terminal Mix 2, Reloop Terminal Mix 4, Terminal Mix 2, Terminal Mix 4 | Mixxx Reloop Terminal Mix 2-4.midi.xml by Sean M. Pappalardo (1.11), ronso0 (2.1 update) | GPL-2.0-or-later |
| Beatmix 2/4 MK2 | Beatmix 2 MK2, Beatmix 4 MK2, Reloop Beatmix 2 MK2, Reloop Beatmix 4 MK2 | Mixxx Reloop-Beatmix-2-4-MK2.midi.xml by Sébastien Blaisot <sebastien@blaisot.org> | GPL-2.0-or-later |
| Digital Jockey 2 Interface Edition | Digital Jockey 2 Interface Edition, Reloop Digital Jockey 2 Interface Edition | Mixxx Reloop-Digital-Jockey-2-IE.midi.xml by DJ aK | GPL-2.0-or-later |
| DJ-505 | DJ-505, Roland DJ-505 | Mixxx Roland_DJ-505.midi.xml by Jan Holthuis | GPL-2.0-or-later |
| Soundless joyMIDI | template (applied by hand) | Mixxx Soundless_joyMIDI.midi.xml by Ozzy Chiu | GPL-2.0-or-later |
| DJC.4 | DJC.4, Stanton DJC.4 | Mixxx Stanton-DJC-4.midi.xml by Martin Bruset Solberg, Christoph Zimmermann | GPL-2.0-or-later |
| TrakProDJ iPad | template (applied by hand) | Mixxx TrakProDJ iPad.midi.xml by Ilkka Tuohela <hile@iki.fi> | GPL-2.0-or-later |
| Typhoon | Typhoon, Vestax Typhoon | Mixxx Vestax Typhoon.midi.xml by bestdani | GPL-2.0-or-later |
| VCI-100MKII | VCI-100MKII, Vestax VCI-100MKII | Mixxx Vestax VCI-100MKII.midi.xml by Takeshi Soejima | GPL-2.0-or-later |
| VCI-400 | VCI-400, Vestax VCI-400 | Mixxx Vestax VCI-400.midi.xml by Owen Williams, Tobias Rafreider | GPL-2.0-or-later |
| Wireless DJ App | template (applied by hand) | Mixxx Wireless DJ App.midi.xml by Evgen Bodunov / Ilya Birman | GPL-2.0-or-later |
| Yaeltex MiniMixxx | Yaeltex MiniMixxx | Mixxx Yaeltex MiniMixxx.midi.xml by Owen Williams | GPL-2.0-or-later |
| DJM-750 | DJM-750, Pioneer DJM-750, Pioneer DJ DJM-750, DJM-750 MIDI, Pioneer DJM-750 MIDI, DJM-750-K, DJM-750-S, Pioneer DJM-750-K, Pioneer DJM-750-S | Recordbox, from Pioneer DJM-750 operating instructions DRI1125A | MIT |
| Korg SQ-1 | template (applied by hand) | Recordbox layout based on Korg SQ-1 MIDI Implementation and SQ-1 FAQ | MIT |
| Korg NTS-3 | template (applied by hand) | Recordbox layout based on Korg NTS-3 kaosspad kit MIDI Implementation v1.00 | MIT |
| DJM-750MK2 | DJM-750MK2, Pioneer DJM-750MK2, Pioneer DJ DJM-750MK2, DJM-750MK2 MIDI, DJM-750 MK2 | Recordbox, from Pioneer DJM-750MK2 List of MIDI Messages v1.00 | MIT |
| DJM-850 | DJM-850, Pioneer DJM-850, Pioneer DJ DJM-850, DJM-850 MIDI, DJM-850-K, DJM-850-S, DJM-850-W | Recordbox, from Pioneer DJM-850 Operating Instructions, MIDI Messages (pp. 22–23) | MIT |
| DJM-900NXS | DJM-900NXS, Pioneer DJM-900NXS, Pioneer DJ DJM-900NXS, DJM-900NXS MIDI, DJM-900nexus, Pioneer DJM-900nexus, DJM-900NXS-M, DJM-900NXS-W | Recordbox, from Pioneer DJM-900NXS Operating Instructions, MIDI Messages (pp. 21–22) | MIT |
| DJM-900NXS2 | DJM-900NXS2, Pioneer DJM-900NXS2, Pioneer DJ DJM-900NXS2, DJM-900NXS2 MIDI, DJM-900 NXS2, DJM-900nexus2, Pioneer DJM-900nexus2 | Recordbox, from Pioneer DJM-900NXS2 List of MIDI Messages v1.00 | MIT |
| DJM-250MK2 | DJM-250MK2, Pioneer DJM-250MK2, Pioneer DJ DJM-250MK2, DJM-250MK2 MIDI, DJM-250 MK2 | Recordbox, from Pioneer DJM-250MK2 List of MIDI Messages v1.00 | MIT |
| DJM-450 | DJM-450, Pioneer DJM-450, Pioneer DJ DJM-450, DJM-450 MIDI | Recordbox, from Pioneer DJM-450 List of MIDI Messages v1.00 | MIT |
| DJControl Inpulse 300 MK2 | template (applied by hand) | Mixxx Hercules_DJControl_Inpulse_300mk2.midi.xml by DJ Phatso for Hercules Technical Support | GPL-2.0-or-later |
