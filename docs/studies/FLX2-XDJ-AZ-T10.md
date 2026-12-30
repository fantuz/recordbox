# FLX2, XDJ-AZ and T10 controller qualification

## Bundled USB MIDI candidates

**DDJ-FLX2:** two deck layers over USB, including play/cue, jog and touch, high-resolution tempo and mixer controls, and hot cues in pad mode 1. The profile does not claim typed Bluetooth MIDI, Smart Fader, other pad modes, or a physical browser/load button. These are count-based jog messages, not the CDJ speed-report protocol. No Bluetooth test is implied by USB MIDI replay.

**XDJ-AZ:** USB Software Control with four deck channels, the documented software mixer messages, browser, main Hot Cue bank, deck select, basic deck status lamps, the LOAD blink trigger on `9D 00`–`9D 03` and the on-jog position and cue marker as the E1 table's 14-bit degrees on `BD 00`–`BD 07`. The unit lights its own deck-select lamp. The four channel faders report 0 at the top and 127 at the bottom; the profile reverses that input explicitly on all four faders. Dedicated Beat Jump buttons, touchscreen layers, secondary pad modes and external hardware mixing are not qualified by this profile, and the on-jog display has not been seen on a unit. The supplied exports request a 72-step format at the same jog-display addresses; a physical AZ has to show which format its mode accepts (see [controller feedback](CONTROLLER-FEEDBACK.md#imported-xdj-az-and-xdj-an-mappings)). A physical audio routing test should use the selected mixer mode and confirm speaker/headphone outputs independently before live use.

## Motorized candidate (not bundled)

Hercules publishes a MIDI control-panel test for the T10 and separately documents its motorized platters. That establishes that there is an input path, not the byte assignments or the motor behavior. Do not select the T7 preset for an unrecognized T10. A usable first fixture captures, on an owned bench unit, note/off pairs for play and cue, each platter direction with touch held and released, fader endpoints and the STEMS controls on both decks. Pick a distinct device label and verify return-to-neutral/disconnect without sending motor or vendor feature reports. Only publish the commands that are traceable to a vendor table or validated observations.

## Hardware acceptance for the first two profiles

- Verify firmware, input identity and the exact Windows/macOS/Linux package in use. Confirm no duplicate loop/cue press gets queued when the UI is hidden or busy and no release remains stuck after disconnect.
- Verify signed jog direction, slow vs rapid motion, pause/playing transitions and the tempo fader's neutral position.
- On XDJ-AZ test the four physical channels individually with safe gain: fader down must mean silence and fader up must not alter another deck. Test CUE and Master in the chosen software audio mode before claiming native hardware routing.
- On FLX2 check the selected pad mode before using the mapped hot cues. Leave unverified feedback and higher layers alone.

Sources: [AlphaTheta DDJ-FLX2 messages](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX2/DDJ-FLX2_MIDI_Message_List_E1.pdf) · [AlphaTheta XDJ-AZ messages](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-AZ/XDJ-AZ_MIDI_Message_List_E1.pdf) · [Hercules control-panel test](https://support.hercules.com/en/kb/1840-en/) · [Hercules T10](https://www.hercules.com/en/product/djcontrol-t10/)
