# Native Instruments Traktor Kontrol X1 (first generation)

recordbox 0.9.22 can use the first Traktor Kontrol X1 directly over USB, without Traktor. This X1 (USB `17cc:2305`) is neither a MIDI nor a HID device: Native Instruments' driver talks to it over one vendor-specific interface with bulk endpoints. recordbox reads that interface itself, turns each control into a packet of the built-in map [`Traktor Kontrol X1.csv`](../../app/src/midi/profiles/Traktor%20Kontrol%20X1.csv) and lights the lamps from the map's output rows. Later X1 models speak a different protocol and are not covered here.

The transport is opt-in, like the [Rmx direct HID input](HERCULES-MIDI.md#direct-hid-input). The X1 has a built-in USB map with editable [SHIFT assignments](#shift-assignments). MIDI Learn, saved MIDI mappings and CSV overrides remain separate.

## What you need

- A build with the `x1-usb` Cargo feature. Every package built by CI (from 0.10.0 including the CUDA 12 archives) and the Homebrew formula include it.
- Access to the X1's USB interface (see [Driver setup](#driver-setup)). Traktor and Controller Editor cannot use the X1 while recordbox has it.
- In **PERFORMANCE → MIDI → Controller setup → Direct controller input**, enable **Traktor Kontrol X1 MK1 · USB**. The switch is off by default. Recordbox remembers your choice and releases the controller when you turn it off. You can also use `--x1-usb` to force direct input for one session while preserving the saved preference.
- If the X1 is absent, the reader retries after 3, 6, 12, 24, then 48 seconds and once a minute after that. Opening the device resets the interval, so a disconnect prompts another check after three seconds. Controller setup shows the reader status and any opening error. The [app log](../../README.md#app-log) also records errors.

## Driver setup

### Windows

Windows has no generic driver that lets an application open the X1, so bind WinUSB to it with [Zadig](https://zadig.akeo.ie/):

1. Quit Traktor and Controller Editor, and connect the X1.
2. Run Zadig and choose **Options → List All Devices**.
3. Select **Traktor Kontrol X1** (USB ID `17CC 2305`). If Zadig lists more than one entry for it, choose **Interface 0**.
4. Choose **WinUSB** as the driver and click **Replace Driver** (or **Install Driver**).
5. Check it with `.\recordbox.exe --x1-usb-probe`.

#### Switch between installed drivers

Windows binds one driver to the X1 at a time. WinUSB is for recordbox, and the
Native Instruments driver is for Traktor and Controller Editor. When both X1
driver packages are installed, try this Device Manager sequence before
reinstalling either package.

1. Close recordbox, Traktor and Controller Editor. Leave the X1 connected.
2. In Device Manager, find the X1. It can appear under **Universal Serial Bus
   devices** when using WinUSB. Check the device's hardware ID for
   `VID_17CC&PID_2305` and use interface 0 if Windows presents interfaces.
3. Choose **Update driver → Browse my computer for drivers → Let me pick from a
   list of available drivers on my computer**. Keep **Show compatible hardware**
   selected.
4. Pick the existing WinUSB package for the X1 to use recordbox, or the Native
   Instruments X1 driver to use Traktor. Both entries can have the same device
   name. Check the provider and version before selecting.
5. Verify with `.\recordbox.exe --x1-usb-probe` for WinUSB or with Traktor or
   Controller Editor for the Native Instruments driver.

If the package you need is absent from the compatible list, reinstall that X1
package from its original source. Keep the packages installed so Windows can
offer them on the next switch. Exact entry names and the full switch have yet to
be verified on an X1 in Windows 11. [Microsoft's Device Manager guide](https://support.microsoft.com/en-us/windows/update-drivers-through-device-manager-in-windows-ec62f46c-ff14-c91d-eead-d7126dc1f7b6)

The recordbox error names the current driver. If WinUSB is already bound, close
other controller applications and reconnect the X1 before retrying.

### macOS

macOS needs no extra driver, but only one program can hold the X1. Quit Traktor and Controller Editor, stop Native Instruments' hardware agent (in Activity Monitor), then reconnect the X1 and start recordbox. This path has not been checked on a Mac yet.

### Linux

The kernel's `snd-usb-caiaq` driver binds the X1. recordbox detaches it from interface 0 while it runs; reconnect the X1 afterwards to give it back to the kernel. To open the device without root, add a udev rule, for example `/etc/udev/rules.d/70-traktor-kontrol-x1.rules`:

```
SUBSYSTEM=="usb", ATTRS{idVendor}=="17cc", ATTRS{idProduct}=="2305", MODE="0660", TAG+="uaccess"
```

Then reload the rules with `sudo udevadm control --reload-rules` and `sudo udevadm trigger`, and reconnect the X1.

## Checking the X1: `--x1-usb-probe`

Run `recordbox --x1-usb-probe` by itself. It prints the interface's alternate setting and report size, then lights each of the 31 lamps for 0.4 s with its number. After that, move one control at a time: for up to ten seconds or 256 changed reports it prints each report in hex and the packets the decoder makes from it. The probe needs at least one report to pass.

Things to confirm on a real unit, since the layout comes from public sources and has not been checked on hardware yet:

- Lamps 28 and 30 belong to SHIFT and HOTCUE (lamp 29 is not used).
- Turning an encoder clockwise gives values 1 to 7, counter-clockwise 127 to 121.
- Reports keep coming on the alternate setting recordbox kept.

## SHIFT assignments

Open **PERFORMANCE → MIDI → Controller setup → Direct controller input → X1 MK1 · Wheels and SHIFT assignments**. You can prepare a layout with the X1 disconnected. Changes apply immediately, save with controller preferences and leave the USB switch as it was.

Use the green button in the MIDI or Controller setup title bar to maximize the window. Double-clicking the title bar also switches between the two sizes. In the MIDI mapping table, Up and Down select rows, Left and Right change tabs, and Home and End go to the first and last rows. Escape closes the current menu, prompt or editor first.

### BROWSE wheels

**Turning either wheel now changes the selected deck's channel volume by default. Hold SHIFT to browse.** This changes the previous direct USB behavior, including for existing profiles without a saved wheel choice. Set the layout before performing.

| Wheel choice | Turn | SHIFT + turn |
| --- | --- | --- |
| Selected deck (default) | Selected deck volume | Browse |
| A/B by side | Left controls A, right controls B | Browse |
| Selected deck volume under “Turn to browse” | Browse | Selected deck volume |
| A/B volume under “Turn to browse” | Browse | Left controls A, right controls B |
| Beat FX | Browse | Beat for FX1 or FX2 |

Clockwise steps raise the channel fader two percentage points each. Counterclockwise steps lower it by the same amount. The fader stops at each end and follows the selected channel curve. The master stays unchanged. Both LOOP encoders keep their normal loop size and SHIFT loop move actions in all five layouts. External mixer mode disables software channel volume control. Press to load or SHIFT + press for back or forward in every layout.

To restore the original direct USB controls, select **Beat FX** for the wheels and **Reset to FX** for the buttons. Changing one group leaves the other as you set it.

### SHIFT + FX buttons

Choose **Vocal · Inst · Drums · Bass** to set both FX banks. Hold SHIFT and press a button once to mute a separated source. Press it again with SHIFT held to restore that source. The left bank controls deck A and the right bank controls deck B.

| Button | Factory FX | Vocal · Inst · Drums · Bass | Screen order |
| --- | --- | --- | --- |
| SHIFT + ON | Tap beat | Vocals | Vocals |
| SHIFT + 1 | Select effect 1 | Instruments | Instruments |
| SHIFT + 2 | Select effect 2 | Drums | Bass |
| SHIFT + 3 | Select effect 3 | Bass | Drums |

Each of the eight buttons can also keep its own factory **FX** action, control any one of the four sources or do nothing (**Off**). Choose **Reset to FX** to restore the factory assignments on both sides. A button held across an edit keeps its original release. The assignment changes on the next press.

These mutes control the four separated audio sources independently, even when the screen groups Instruments and Bass or the global mode is SOLO. EQ, filters, FX routing and the global mode stay unchanged. On a loaded track without playable stems, the first press requests separation if needed. Wait for a playable result and press again to mute. There is no frequency-band fallback.

While SHIFT is down, a bright stem lamp means that source is enabled on a loaded deck. An empty deck or muted source is dim. The lamps do not indicate separation progress. Releasing SHIFT restores the ordinary FX lamps. Unshifted FX controls and the HOTCUE transport layer keep their original actions.

To check a unit, load a track with prepared stems on each deck, select the four-stem preset and listen to each mute and restore in turn. Check that the opposite deck, EQ, FX selection and tap tempo stay unchanged. Try a custom assignment on deck B and reconnect. Check the saved layout and lamps, then restore FX. The standalone USB probe always shows factory packets.

## Mapping

Deck A is deck 1 and deck B is deck 2. The same buttons exist on both deck sections.

| Control | Action | With SHIFT |
|---|---|---|
| PLAY | Play/pause | – |
| CUE | Cue | Jump to track start |
| SYNC | Sync | Tempo reset |
| CUP | Master Tempo | Master |
| <BEAT, BEAT> | Pitch bend down, up | Move the loop left, right |
| IN, OUT | Loop in, loop out | – |
| LOOP, turn | Halve or double the loop | Move the loop |
| LOOP, push | Auto loop | Reloop/exit |
| BROWSE, turn | Selected deck volume by default | Browse by default, see [wheel choices](#browse-wheels) |
| BROWSE, push | Load into the deck | Back (deck A), forward (deck B) |
| FX1, FX2 on a deck | Assign FX unit 1 or 2 to the deck | – |
| FX knobs 1–3 | Parameter of the unit's slot | – |
| FX DRY/WET | Filter of deck A (FX1) or deck B (FX2) | – |
| FX buttons 1–3 | Slot on/off | Choose the slot's effect by default, or use the assigned stem mute |
| FX ON | Unit mode | Tap beat by default, or use the assigned stem mute |
| HOTCUE | Switch HOTCUE mode on or off | – |

In HOTCUE mode the eight transport buttons of each deck become hot cues 1–8 in this order: IN, <BEAT, CUE, PLAY, OUT, BEAT>, CUP, SYNC. With SHIFT they send the SHIFT hot cue action of the same pad. Press HOTCUE again to get the transport back. SHIFT itself sends nothing; it only changes what the other controls send.

Lamps are dim when off and bright when on. The SHIFT lamp shows SHIFT held and the HOTCUE lamp shows HOTCUE mode. Every output row of the map has a lamp of its own.

## Protocol

| Part | Detail |
|---|---|
| Interface | 0, vendor-specific |
| Endpoint 0x01 (bulk out) | Commands |
| Endpoint 0x81 (bulk in) | Replies to commands, read and dropped |
| Endpoint 0x84 (bulk in) | 24-byte reports |
| Start reports | `0b 01 0a 05`, as the Linux caiaq driver sends |
| Lamps | `0c` followed by 31 levels: `05` dim, `7f` bright |

Byte 0 of a report says which parts are valid: bits 0–1 for bytes 1–7 (the button bits and the four encoders, each a 4-bit counter), bit 2 for bytes 8–23 (eight knobs, 12-bit big-endian). The decoder acts only on what changed since the previous report and ignores the first report it sees, so controls that are already pressed or turned do not fire at start.

Each control becomes a three-byte packet of the map. The status byte gives the layer: `B0` normal, `B1` SHIFT held, `B2` HOTCUE mode, `B3` HOTCUE mode with SHIFT held. Buttons send `7F` and `00`, and a release always uses the layer of its press. Encoders send relative steps, and a jump of eight steps is skipped because its direction is unknown.

Configured stem buttons use private `B4` packets inside the direct reader. The eight addresses identify the source and deck independently of the physical button. The ordinary MIDI profile stays unchanged.

The probe shows the 7-bit mapping packet for each knob (codes `40` to `47`). The direct reader also passes the original 12-bit position to the mapped action. To reject jitter, a change normally has to cross a 7-bit step and travel at least 16 raw counts. Reaching the exact centre or either endpoint also sends an update. This preserves the value of each accepted sample without sending every fluctuation. Physical knob stability still needs checking on an X1.

Lamp numbers (the position in the lamp frame, minus the leading `0c`):

| Lamps | Buttons |
|---|---|
| 0–3 | FX2 buttons 3, 2, 1, FX2 ON |
| 4–7 | FX1 buttons 3, 2, 1, FX1 ON |
| 8–15 | Deck B: SYNC, PLAY, CUP, CUE, BEAT>, <BEAT, OUT, IN |
| 16–23 | Deck A: OUT, IN, BEAT>, <BEAT, CUP, CUE, SYNC, PLAY |
| 24–27 | Deck A FX1, FX2, deck B FX1, FX2 |
| 28, 30 | SHIFT, HOTCUE |

Sources: the [caiaq driver in Linux](https://github.com/torvalds/linux/tree/master/sound/usb/caiaq) and an open-source X1 Mk1 to MIDI converter's board layout.
