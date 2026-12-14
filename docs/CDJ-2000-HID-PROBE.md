# USB HID input probe for original CDJ-850, CDJ-900 and CDJ-2000 players

This optional standalone diagnostic checks for native USB HID input reports. The default is the original CDJ-2000. The two other models each require an explicit option. No controls are dispatched, no lights are driven and no physical unit has been verified here. Nexus, NXS2 and CDJ-3000 variants are excluded. MIDI profiles are independent.

- [Pioneer DJ's original CDJ-2000 setup guide](https://www.pioneerdj.com/-/media/pioneerdj/software-info/player/cdj-900/cdj-vdjpro-en.pdf/#page=1) documents USB and **ADVANCED** HID mode.
- [Mixxx's published CDJ HID manifest, maintained by the Mixxx project](https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer%20CDJ%20HID.hid.xml), credits Ilkka Tuohela and supplies the original model's factual USB identifiers: `08e4:014a`, usage page `ffa0`, usage `01`, interface `01`. No Mixxx mapping logic, report offsets, scripts or assets are carried into the probe.
- [HIDAPI's read-timeout documentation](https://docs.rs/hidapi/2.6.7/hidapi/struct.HidDevice.html#method.read_timeout) describes input-report reads and report numbering. The probe preserves the bytes returned by HIDAPI without assuming a report ID is present.

For the original CDJ-850 (`08e4:0157`) and CDJ-900 (`08e4:014b`), the same Mixxx manifest specifies the same usage page, usage and interface. Each trace records the selected model and USB IDs. Replay rejects a different model and reports observed packet lengths for these two models. The separate CDJ-2000 control inspector accepts only the original CDJ-2000 format.

## Capture from a source build

1. Connect one supported player by USB. On the original CDJ-2000 select **ADVANCED** under **HID SETTING**. Choose the USB computer-control mode for your model. Close other software using the device. Keep the native HID driver.
2. From the repository root, build the diagnostic separately:

   ```sh
   cargo build --locked --manifest-path app/Cargo.toml --features cdj-hid-probe --bin recordbox-cdj-hid-probe
   ```

3. With no live performance underway, pick one action before each run (idle, play, cue, slow clockwise jog, slow counterclockwise jog, or platter touch). Run the diagnostic, perform only that action, and note the firmware version and OS separately. These examples use a shell that can redirect native bytes unchanged (e.g. Bash or Windows Command Prompt; do not use legacy Windows PowerShell output redirection).

   ```sh
   app/target/debug/recordbox-cdj-hid-probe capture > cdj-input.txt
   app/target/debug/recordbox-cdj-hid-probe replay < cdj-input.txt
   ```

   For the CDJ-850 use the same option on both commands. Substitute `--cdj-900` for the original CDJ-900.

   ```sh
   app/target/debug/recordbox-cdj-hid-probe capture --cdj-850 > cdj850.txt
   app/target/debug/recordbox-cdj-hid-probe replay --cdj-850 < cdj850.txt
   ```

   Use the `.exe` in `app\target\debug` on Windows, or the corresponding directory if using a custom Cargo target directory. The probe does not intentionally send HID output, request feature reports, set LEDs, or change DJ software settings. HIDAPI may nevertheless require a handle with read/write permissions internally. If the device isn't found, check the mode and the regular USB HID connection; a missing/unknown usage or ambiguous collection is deliberately rejected. When the OS does not expose an interface number, the usage page and usage still have to match. A zero-report run is inconclusive (some modes could need initialization this probe deliberately does not perform). A failed capture may leave a partial file; do not submit it as a completed run.

Capture is bounded to five seconds or 128 input reports. Trace rows contain elapsed host milliseconds and exactly the report bytes delivered by HIDAPI as lowercase hex, without a USB path, serial number, or machine name. Transport bytes are not interpreted and could contain unexpected information: inspect captures locally before sharing. Replay validates limits, format and ordering and reports a count without opening USB or performing controller actions. The length limit is a diagnostic bound, not the CDJ report schema.

Before enabling any mapping, verify the native USB identity on physical units, repeat per-action captures on different firmware/OS versions, then qualify direction, neutral positions, button transitions, reconnects and interaction with MIDI when both are available. Do not infer transport support for other models from a successful original CDJ-2000 capture.
