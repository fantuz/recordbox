# Controller jog wheels

A jog wheel usually has two independent controls: **rotation** and **platter
touch**. Rotation without a touch can bend the pitch momentarily. On a
touch-sensitive platter, the contact and release let Vinyl mode scratch
instead. Wheels that send movement but no touch message can still bend.

## MIDI Learn

1. In Performance mode, open **MIDI**, choose the controller input, then
   **DECK → ADD → Jog Wheel**. If you are trying a temporary built-in profile
   and want a custom mapping, stop the trial before editing.
2. Add an unassigned rotation row for the intended deck. Choose **Rotation
   (40h centre)** for small clockwise/counter-clockwise values such as
   `41/3F`, or **Rotation (signed 7-bit)** for `01/7F`. Use the manufacturer's
   chart or confirm both directions with `recordbox --midi-probe "port name" 10`; don't assume
   a format from the vendor. Arm **LEARN** and turn the rim without touching
   the top. Use another row if a distinct rim or platter CC is also needed.
3. If the controller sends contact, add **Platter touch** on that deck. Arm
   Learn and touch the top without turning it. Release it and turn Learn off.
   A positive Note On or CC is down; a zero value (or Note Off) is up.
4. Play a test track. Check the rim in both directions and that speed returns
   to normal. In Vinyl mode, touch, turn, and release the top; the deck
   should not stay in scratch after release or disconnect. Repeat on the
   other deck and after restarting Recordbox.

Learn does not overwrite occupied MIDI codes or unprotect factory rows.
These are input-only commands. They do not configure jog displays, motor
control, absolute encoders, vendor handshakes or shifted functions. The
learned rows and their options are Recordbox extensions, not a portable
AlphaTheta rekordbox MIDI Learn preset. Untuned models use Recordbox's
existing jog calibration defaults; rotation distance should be checked
with a real platter before claiming parity.

[AlphaTheta's MIDI Learn guide](https://cdn.rekordbox.com/files/20241203210623/rekordbox7.0.5_midi_learn_operation_guide_EN.pdf)
describes assigning messages to eligible functions. Whether a function is
listed in Learn is separate from what a model's factory mapping can read.
Recordbox already understands dedicated factory rows such as `JogTouch`,
`JogRotate`, and, for some devices, absolute positions with timestamps.
The new Learn path uses the same deck jog engine without requiring an
AlphaTheta installation or any proprietary binary.

The [official DDJ-FLX10 control diagram](https://downloads.support.alphatheta.com/software_info/dj-controllers/DDJ-FLX10/DDJ-FLX10_HardwareDiagram_rekordbox_E1.pdf#page=2)
shows rim pitch bend separately from platter touch and Vinyl-mode scratch.
It is useful as a behavior checklist, not as a MIDI/HID message map.

To move the play position rather than bend the tempo, choose **Seek (40h
centre)** or **Seek (signed 7-bit)** in the same Jog Wheel menu on an
unassigned control. That uses Recordbox's jog-search action. It is an
alternative mapping for the wheel, not a second simultaneous assignment.

### Check the connected input

In **PERFORMANCE → MIDI → Controller setup**, find the connected input and
choose **Check this input**. In the 45-second window, press Play and Cue,
turn each wheel both ways and, where available, touch and release the top.
Recordbox reports the mapped deck and decoded jog signs, not an audio or
physical latency measurement. “Not seen” means no matching control was
observed; “Not mapped” means the effective mapping had no such binding.
The check does not reopen ports, send test messages, save a capture or
change assignments. Normal controls still work, so use an empty or stopped
setup, not a live set. Audio routing, LEDs and DVS need separate verification.

The existing Hercules **DJControl Inpulse 500** profile has separate rim and
touch-sensitive platter rotation on both decks. The check reports their
signs separately. Turn the outside rim without touching the top, then
touch and turn the top and lift off. Only the normal rim/platter CCs and
Note touch are qualified by replay; alternate touch and Shift messages do
not count as a pass.

### Denon MC7000

The bundled MC7000 map keeps its existing transport, mixer and Play/Cue
feedback and adds normal jog rotation, platter touch and the VINYL button
on all four deck channels. The primary MIDI port must match the exact
model. A user map can override the bundled bindings. In a four-deck
PERFORMANCE layout, repeat the check after switching the controller sides
to decks 3 and 4. Then load disposable tracks and separately check bend
without touch, scratch with touch and release/disconnect behavior.

[Mixxx's pinned XML](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Denon-MC7000.midi.xml)
supplies the four per-deck note and CC addresses.
[Its matching script](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Denon-MC7000-scripts.js)
uses 894 ticks per turn and treats bytes 100–127 as reverse
(`JogSignedSplit=100`), rather than the standard signed cutoff of 64.
Recordbox reuses its own audio transport and does not load the Mixxx
script. The MC4000 mapping and calibration are unchanged.

This does not add Mixxx's shifted search, jog-ring or Vinyl LED behavior,
or qualify USB audio, ASIO or DVS. Denon documents MC7000 DVS for **Serato**
separately from MIDI; that is not a Recordbox compatibility claim.
See the [Denon MC7000 Download and User Guide index](https://www.denondj.com/downloads)
and [Denon's MC7000 product details](https://www.denondj.com/professional-dj-controller-for-serato-mc7000xus.html).
The checks here replay MIDI; firmware and physical response remain unverified.

### Original Hercules DJ Console Rmx

The [Hercules MIDI chart](https://ts.hercules.com/download/sound/manuals/Rmx/01_DJ%20Console%20Rmx_eng.pdf#page=25)
specifies one CC address per wheel: `Bx 2F` (left) and `Bx 30` (right),
where `x` is the configured channel. For example, `B0 2F 01` and
`B0 2F 7F` are opposite movements on the same channel-1 left wheel. The
MIDI IN column shows `B02F` for both; it does not show the third byte.
Hercules uses signed 7-bit movement, not the generic `40h centre` format.
On the positively identified original Rmx endpoint, Recordbox uses signed
decoding on those two controls on any channel, including for existing
centred user rows. Exact user bindings still take precedence over the
bundled wheel rows, and no CSV is rewritten. Other knob/button rows keep
their existing channel assignments.

Test each wheel in both directions while its deck is playing; the bend
should stop after turning stops. If needed, use a MIDI monitor, or close
Recordbox before opening a separate `--midi-probe` on Windows. Capture a
few **complete** messages for each direction. If all bytes are truly
identical in both directions, this stream alone cannot identify direction.
The original Rmx does not supply a separate platter-contact message on this
MIDI path; its Scratch button is a mode switch, not a platter sensor.
This fix does not implement the Rmx Scratch-button mode or create a
touch-to-scratch signal.

### How the wheel behaves in transport

The original Rmx (MIDI or direct HID) and the two explicit Rotation Learn
mappings use a responsive profile: while paused, a turn moves the cueing
position without starting playback or writing a cue marker. While playing,
a turn temporarily nudges the playback speed in the same direction, even
from a single slow tick. Faster turns give more correction, up to about
8% in either direction, and the correction returns to zero after about
60 ms without movement. The set BPM, tempo fader, and sync selection do
not change. The waveform uses the rendered playback position during a nudge.
A separate platter touch still uses the existing touch/scratch behavior;
the original Rmx does not send this touch signal.

Test with Learn off. Start midway through a track and try small turns in
both directions while paused, then while playing. Repeat on both decks.
Set the Rmx sensitivity in its control panel to the default before judging
feel; the 1/2 and 1/4 settings send fewer counts. Switching between rim bend,
seek, and touch depends on the controller's actual signals and mapping.

### GRID ADJUST and GRID SLIDE

In PERFORMANCE, a mapping's `GridAdjust` or `GridSlide` button turns the
deck's jog into a beat grid control while it is held
([#321](https://github.com/fantuz/recordbox/issues/321)). Thirteen of
rekordbox 7.3.0's factory mappings declare these buttons, among them the
DDJ-800, DDJ-1000, DDJ-FLX10, DDJ-RB, DDJ-RR, DDJ-SZ and DDJ-RZX.

- **GRID SLIDE** moves the whole grid: clockwise later (to the right),
  counter-clockwise earlier.
- **GRID ADJUST** changes the beat interval: clockwise widens the beats
  (a lower BPM), counter-clockwise narrows them.
- One step is one click of the grid panel's buttons, 1 ms or 0.01 BPM, and
  a full turn of the platter is 100 steps on every controller, whatever its
  counts per turn. "From the current position" applies as on the panel.
- On a grid with tempo changes, GRID ADJUST does what the panel's interval
  buttons do: on the whole grid it leaves one tempo, kept on the beat nearest
  the playhead; from the current position it keeps the beats before that
  beat and sets one tempo from it on. GRID SLIDE keeps every beat's spacing.
- While the button is held, touching or turning the platter neither
  scratches nor bends the deck; a scratch already in progress ends at the
  press. The release, or a release the controller never sends (the port
  goes away, MIDI Learn starts, the mode or deck layout changes), gives the
  jog back.
- The edit uses the grid panel's own operations, so a locked grid
  (Analysis Lock) stays unchanged with the panel's message, and a whole hold
  undoes as one click of the panel's button would (for GRID ADJUST that is
  the grid and the track's BPM, as for the panel). The grid follows the turn frame by frame; turns made
  while the window is minimised or stalled are applied together when it
  draws again.
- The button's lamp, where the mapping has one, is lit while it is held.

Replay tests cover the routing, the held mode, lost releases, the step and
direction, Undo and a locked grid. Behaviour on a physical controller is
**NOT RUN**.

## Import and export

Recordbox writes the same three-field header shape as the Windows
rekordbox MIDI exports: `@file,1,<device name>` followed by CRLF, then the
15-field mapping rows. Use the matching MIDI port when importing. A
numbered Windows port label stays numbered rather than silently matching
another instance of the controller. A numbered original Hercules Rmx can
still use the original Rmx built-in preset and calibration. The importer still accepts a UTF-8 BOM,
LF line endings, and legacy headers padded with empty columns, but rejects
missing, duplicate, malformed, and wrong-device headers. Recordbox-specific
jog commands and options remain extensions even though the header is
compatible.

## Presets and transports

| Backend | Scope | Evidence and remaining check |
| --- | --- | --- |
| MIDI, AlphaTheta/Pioneer | DDJ-SB2 normal platter, rim, and touch added to its built-in profile. Existing factory and hand-authored mappings (including OPUS-QUAD) remain separate. | Replay tests for the added rows; check both sides and vinyl modes on hardware. |
| MIDI, other vendors | Denon MC4000/MC7000, Hercules DJControl Inpulse 500, Roland DJ-505 and Numark Mixtrack Platinum FX get normal jog rotation and touch rows. The Inpulse 500 maps its separate rim/platter rotation and the Note touch from the pinned Mixxx map; alternate CC touch and Shift modes are not enabled. Other controllers can use Learn if they expose suitable MIDI. | Replay tests; physical speed, deck switches, and Shift behavior still need device testing. |
| USB HID | Existing original Hercules DJ Console Rmx direct input supports jog bend via the same deck engine, without a MIDI port. Its fixed layout has no platter-touch binding. | Synthetic reports check both wheel counters, wraparound and idle release. Other HID models require their own report layouts and hardware validation. |
| Direct USB / WinUSB | The existing first-generation Traktor Kontrol X1 backend illustrates the driver path, not a platter: the X1 has encoders but no jog wheels. | [X1 driver instructions](studies/TRAKTOR-KONTROL-X1.md). No generic WinUSB jog decoder is provided. |

[Zadig](https://zadig.akeo.ie/) installs a Windows USB driver; it does not
translate reports into MIDI or discover where a jog field is. Leave a
working MIDI or HID interface on its current driver. Only change the
specific USB interface when Recordbox documents a direct-USB backend for
that exact hardware. For a new controller, capture the model and firmware,
the MIDI port or USB interface, and separate short traces for touch, let go,
slow clockwise and counter-clockwise movement, each side and each relevant
mode. Validate unplug/reconnect before adding the model to the supported list.

The added profile rows use the existing attributed Mixxx XML mappings and
their matching scripts at [the pinned source revision](https://github.com/mixxxdj/mixxx/tree/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers).
See the [profile notice and license](../app/src/midi/profiles/mixxx/NOTICE.md).
Counts per turn start with the matching reference calibrations, not the
number of steps in a single packet.

The normal-mode jog translations were checked against the matching pinned
Mixxx scripts: [Pioneer DDJ-SB2](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Pioneer-DDJ-SB2-scripts.js),
[Denon MC4000](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Denon-MC4000-scripts.js),
[Numark Mixtrack Platinum FX](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Numark-Mixtrack-Platinum-FX-scripts.js),
[Roland DJ-505](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Roland_DJ-505-scripts.js)
and [Hercules Inpulse 500](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/res/controllers/Hercules-DJControl-Inpulse-500-script.js).
The [Hercules MIDI chart](https://ts.hercules.com/download/sound/manuals/DJC_Inpulse500/DJControlInpulse500_MIDI_Commands.pdf)
also documents wheel directions. The pinned Mixxx Note touch path is mapped;
alternate reports need hardware verification. See [licences and credits](LICENSING-AND-CREDITS.md).
