# Original CDJ-2000 USB HID input probe

This opt-in developer diagnostic checks whether the original Pioneer CDJ-2000 emits input reports via the operating system's native USB HID stack. It is not a controller mapping, does not run inside Recordbox, and does not claim physical hardware validation. The CDJ-2000nexus, CDJ-2000NXS2 and CDJ-3000 are not included. Their existing MIDI integrations are unchanged.

- [Pioneer DJ's original CDJ-2000 setup guide](https://www.pioneerdj.com/-/media/pioneerdj/software-info/player/cdj-900/cdj-vdjpro-en.pdf/#page=1) documents USB and **ADVANCED** HID mode.
- [Mixxx's published CDJ HID manifest, maintained by the Mixxx project](https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer%20CDJ%20HID.hid.xml), credits Ilkka Tuohela and supplies the original model's factual USB identifiers: `08e4:014a`, usage page `ffa0`, usage `01`, interface `01`. No Mixxx mapping logic, report offsets, scripts or assets are carried into the probe.
- [HIDAPI's read-timeout documentation](https://docs.rs/hidapi/2.6.7/hidapi/struct.HidDevice.html#method.read_timeout) describes input-report reads and report numbering. The probe preserves the bytes returned by HIDAPI without assuming a report ID is present.

## Capture from a source build

1. Connect only one original CDJ-2000 by USB. Select **ADVANCED** under **HID SETTING**, then choose the USB computer-control mode on the deck. Close other software using the device. Use ordinary OS access; do not replace the driver with Zadig/WinUSB for this probe.
2. From the repository root, build the diagnostic separately:

   ```sh
   cargo build --locked --manifest-path app/Cargo.toml --features cdj-hid-probe --bin recordbox-cdj-hid-probe
   ```

3. With no live performance underway, pick one action before each run (idle, play, cue, slow clockwise jog, slow counterclockwise jog, or platter touch). Run the diagnostic, perform only that action, and note the firmware version and OS separately. These examples use a shell that can redirect native bytes unchanged (e.g. Bash or Windows Command Prompt; do not use legacy Windows PowerShell output redirection).

   ```sh
   app/target/debug/recordbox-cdj-hid-probe capture > cdj-input.txt
   app/target/debug/recordbox-cdj-hid-probe replay < cdj-input.txt
   ```

   Use the `.exe` in `app\target\debug` on Windows, or the corresponding directory if using a custom Cargo target directory. The probe does not intentionally send HID output, request feature reports, set LEDs, or change DJ software settings. HIDAPI may nevertheless require a handle with read/write permissions internally. If the device isn't found, check the mode and the regular USB HID connection; a missing/unknown usage or ambiguous collection is deliberately rejected. When the OS does not expose an interface number, the usage page and usage still have to match. A zero-report run is inconclusive (some modes could need initialization this probe deliberately does not perform). A failed capture may leave a partial file; do not submit it as a completed run.

Capture is bounded to five seconds or 128 input reports. Trace rows contain elapsed host milliseconds and exactly the report bytes delivered by HIDAPI as lowercase hex, without a USB path, serial number, or machine name. Transport bytes are not interpreted and could contain unexpected information: inspect captures locally before sharing. Replay validates limits, format and ordering and reports a count without opening USB or performing controller actions. The length limit is a diagnostic bound, not the CDJ report schema.

Before enabling any mapping, verify the native USB identity on physical units, repeat per-action captures on different firmware/OS versions, then qualify direction, neutral positions, button transitions, reconnects and interaction with MIDI when both are available. Do not infer transport support for other models from a successful original CDJ-2000 capture.
