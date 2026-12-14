# USB HID diagnostics for CDJ and XDJ players

The [XDJ player guide](XDJ-PLAYERS.md) lists the XDJ-700 and XDJ-1000MK2
USB identities. The original XDJ-1000 uses its product name. All three are
inventory only.

The optional `recordbox-cdj-hid-probe` program lists recognized USB HID collections, records short input traces on four models and checks saved traces offline. It never dispatches controls, sends lamp updates or drives a player display. MIDI profiles are independent. All Recordbox checks here use synthetic input. Physical qualification remains open in [#149](https://github.com/fantuz/recordbox/issues/149).

| Player | Option for capture, replay and changes | USB VID:PID | HID interface |
| --- | --- | --- | --- |
| CDJ-2000, original | Omit the model flag | `08e4:014a` | 1 |
| CDJ-850, original | `--cdj-850` | `08e4:0157` | 1 |
| CDJ-900, original | `--cdj-900` | `08e4:014b` | 1 |
| CDJ-2000NXS2 | `--cdj-2000nxs2` | `2b73:0005` | 4 |

All four require usage page `ffa0` and usage `0001`. If the OS hides the interface number (`-1`), every other check still applies. Capture requires exactly one matching USB collection with a usable device path. A model label alone cannot enable capture.

The original players' identifiers come from [Ilkka Tuohela's Mixxx manifest](https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer%20CDJ%20HID.hid.xml#L9-L14). For NXS2, the [Mixxx #17220 device log](https://github.com/mixxxdj/mixxx/issues/17220) records the same collection on two players. The [node-hid report](https://github.com/node-hid/node-hid/issues/366) independently confirms its VID, PID and interface. NXS2 traces use a distinct header and cannot enter the original [CDJ-2000 control inspector](../tools/cdj-hid/README.md). No report offsets, scripts or assets from Mixxx are included.

## Inventory only

`list` uses HIDAPI enumeration. It prints the model, USB identifiers, usage page, usage and interface. It omits serial numbers, paths and free-form device labels. A capture candidate still needs a unique match when capture starts.

The CDJ-2000nexus (NXS) appears as `08e4:0162` in [a user log with two players](https://virtualdj.com/forums/234669/VirtualDJ_Technical_Support/Losing_other_midi_devices_when_I_connect_Pioneer_DJM900nxs_%26_CDJ_2000nxs.html). This identifies the model only. Its USB collection and report layout remain unconfirmed. The [CDJ family checklist](CDJ-FAMILIES.md) distinguishes stock CDJ-1000 models from XDJ players and aftermarket kits.

- **CDJ-3000 and CDJ-3000X** appear by distinct USB IDs `2b73:002f` and `2b73:004e` from the [PC Link identity table](https://github.com/nsaintot/cdj3k-emu/blob/1d5a1a073a7739b358494fa209c1da7d137a1e5a/docs/pc-link.md#gadget-identity). The probe leaves both closed. [Pioneer DJ documents CDJ-3000 USB HID operation](https://www.pioneerdj.com/en/news/2021/cdj-3000-now-officially-supports-serato-dj-pro/). The specific HID collection and input layout need independent confirmation.
- **CDJ-900NXS, CDJ-2000NXS, CDJ-TOUR1, XDJ-700, XDJ-1000 and XDJ-1000MK2** can appear as product-name leads under Pioneer vendor IDs. These names match exactly, ignoring case, including the `nexus` spelling on the first two. Other OS labels may be absent. [Pioneer's connection guide](https://www.pioneerdj.com/-/media/pioneerdj/software-info/player/cdj-900/traktor_guide_en.pdf#page=2) and the [AlphaTheta certification list](https://www.pioneerdj.com/en/landing/alphatheta-certified/) identify the relevant players. Their HID collections remain unqualified.

## Capture from a source build

1. Connect one player by USB. Choose its computer-control mode. On the original CDJ-2000 select **ADVANCED** under **HID SETTING** as described in [Pioneer DJ's setup guide](https://www.pioneerdj.com/-/media/pioneerdj/software-info/player/cdj-900/cdj-vdjpro-en.pdf/#page=1). Close other software using the device. Keep the native HID driver.
2. From the repository root, build the diagnostic separately and check the listed collections.

   ```sh
   cargo build --locked --manifest-path app/Cargo.toml --features cdj-hid-probe --bin recordbox-cdj-hid-probe
   app/target/debug/recordbox-cdj-hid-probe list
   ```

3. With no live performance underway, pick one action before each run (idle, play, cue, slow clockwise jog, slow counterclockwise jog, or platter touch). Run the diagnostic, perform only that action, and note the firmware version and OS separately. These examples use a shell that can redirect native bytes unchanged (e.g. Bash or Windows Command Prompt; do not use legacy Windows PowerShell output redirection).

   ```sh
   app/target/debug/recordbox-cdj-hid-probe capture > cdj-input.txt
   app/target/debug/recordbox-cdj-hid-probe replay < cdj-input.txt
   ```

   For a CDJ-2000NXS2, pass the same model flag to each command. For other players use the table above.

   ```sh
   app/target/debug/recordbox-cdj-hid-probe capture --cdj-2000nxs2 > nxs2.txt
   app/target/debug/recordbox-cdj-hid-probe replay --cdj-2000nxs2 < nxs2.txt
   app/target/debug/recordbox-cdj-hid-probe changes --cdj-2000nxs2 < nxs2.txt
   ```

   Use the `.exe` in `app\target\debug` on Windows, or the corresponding directory if using a custom Cargo target directory. The probe issues no output or feature report requests. HIDAPI may require a handle with read/write permissions internally. If the device isn't found, check its mode and USB connection. A silent player can require initialization the probe does not perform. A failed capture may leave a partial file. Discard incomplete runs.

## Reading a capture

Capture stops after five seconds or 128 input reports, whichever comes first. Trace rows carry elapsed host milliseconds and exactly the bytes returned by [HIDAPI](https://docs.rs/hidapi/2.6.7/hidapi/struct.HidDevice.html#method.read_timeout) as lowercase hex. The 1,024-byte cap is a diagnostic limit. The probe adds no path, serial number or machine name. Raw report bytes could contain unexpected information. Inspect them locally before sharing.

`replay` and `changes` validate the model, format, bounds and ordering without opening USB. Replay shows a total count and, for the three non-default models, observed lengths. Changes compares each pair of adjacent equal-length reports. It prints how often each zero-based byte offset changed and omits raw values. Offset zero includes any report number supplied by HIDAPI. Compare an idle trace with a one-action trace before attributing a change to a control. Counters or interleaved report types may also change bytes. Zero comparable pairs give no evidence of stable data.

Before enabling any mapping, verify the native USB identity on physical units, repeat per-action captures on different firmware/OS versions, then qualify direction, neutral positions, button transitions, reconnects and interaction with MIDI when both are available. Do not infer transport support for other models from a successful original CDJ-2000 capture.
