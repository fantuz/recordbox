# Groove Circuit: drum capture and MIDI

This is a Recordbox prototype for the DDJ-GRV6 and for user-defined MIDI maps. It
uses its own decoded audio, stem separation, WAV writer, and slot storage. This change
adds no AlphaTheta binaries or extracted assets and does not implement the
restricted `.rbsc` capture format. It does not record the live master or
post-FX mix.

## Try it on a DDJ-GRV6

1. Open **Performance**, enable **STEMS** and **Groove Circuit**, and show the
   Groove Circuit panel. Load a track and separate its stems. Under the STEMS
   preferences, leave **DRUMS Stem** selected. **Original track** is an explicit
   alternative for testing without separation.
2. Start the deck and press **CAPTURE** at the intended point. The start comes
   from the playhead at the MIDI press when available; a valid active loop uses
   its loop-in. There is no additional snap to the beat grid. If the MIDI
   worker cannot inspect the deck without waiting, the UI uses its current
   deck position or loop-in instead. A source replaced while a captured MIDI
   position is queued is refused.
3. **Shift + CAPTURE** cycles 4, 8, 16 and 32 beats. The capture copies that
   interval from the selected source, not from the next few seconds of live
   output. A progressive separation can supply a capture as soon as the
   complete selected interval is published; it never substitutes silence or
   the original mix for a missing drums tail.
4. Press **DRUM SWAP 1–4** in the desired bank. A playing slot cannot be
   overwritten. On success the capture is saved as stereo WAV and assigned,
   but it does not launch automatically. Confirm the result at a safe level.
   Failed captures leave the existing slot and source unchanged.
5. By default MIDI capture is limited to the source deck. Turn on **Allow
   MIDI capture into other decks** under **Preferences → Extensions → STEMS →
   Drum Capture** to let another deck's SWAP button select the destination.
   This does not change the source deck. A successful opted-in assignment
   disarms Capture; turn it on again for another assignment.

The selected bank and Single/Multi remain per deck. Capturing into a slot does
not change its deck's bank or mode. Copying, waveform generation and saving are
off the audio callback, but still run on the app thread in this prototype.

## MIDI inputs

Use the bundled **DDJ-GRV6** map, or add rows under **MIDI → DECK → ADD →
STEMS**. The following note addresses are documented; the deck channel
nibble is 0–3 for decks 1–4. Note Off (including Note On with velocity zero)
should not take a second capture.

| Control | DDJ-GRV6 MIDI | Recordbox action |
| --- | --- | --- |
| Capture | `9n 08` | Drum Capture On/Off |
| Shift + Capture | `9n 2B` | Drum Capture Length |
| Swap 1–4 | `9n 00`–`9n 03` | Drum Swap 1–4 Play/Stop, or assign when armed |
| Shift + Swap 1 / 2 | `9n 2C` / `9n 2D` | Bank A / B |
| Shift + Swap 3 / 4 | `9n 2E` / `9n 2F` | Single / Multi |

For a custom controller, **Drum Capture Length Step**
(`DrumSwapCaptureLengthStep`) accepts a **Rotary** row. One positive message
steps forward; one negative message steps backward. This is an additional
Recordbox binding, not a reassignment of the GRV6 Beat FX arrows. No new
hardware LED colors or blink patterns are assumed.

## Public behavioral references

- [DDJ-GRV6 rekordbox hardware diagram](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-GRV6/DDJ-GRV6_HardwareDiagram_rekordbox_Mac_Windows_E1.pdf#page=2):
  physical controls and shifted functions.
- [DDJ-GRV6 manual](https://downloads.support.alphatheta.com/manuals/DDJ_GRV6_DRI1927A_manual.pdf#page=89):
  desktop capture length and slot behavior.
- [DDJ-GRV6 MIDI message list](https://www.pioneerdj.com/-/media/pioneerdj/software-info/controller/ddj-grv6/ddj-grv6_midi_message_list_e1.pdf),
  rows G2–G6: documented input and binary feedback addresses. This does not
  establish application LED-state parity.
- [rekordbox software manual](https://cdn.rekordbox.com/files/20251202174516/rekordbox7.2.8_manual_EN.pdf#page=214)
  and [STEMS FAQ](https://rekordbox.com/en/support/faq/stems-7/#faq-91385):
  cross-deck assignment and the distinction between loop-in, playhead and
  beat-grid snap.
