# CDJ USB HID: original-model offline replay

The original CDJ-2000 input probe records timestamped HID reports. This inspector labels Play, Cue and jog touch state and prints the two jog bytes for research. It does not open a device, infer jog direction, or send anything to a player or deck. Select report framing explicitly: the payload length inferred from Mixxx is 20 bytes, with a separate opt-in for a capture API that supplies a leading zero. Synthetic tests demonstrate parsing and reject ambiguous or wrong-length framing; they do not qualify a physical unit.

From the repository root:

```sh
rustc --edition=2021 tools/cdj-hid/replay.rs -o /tmp/recordbox-cdj-inspect
/tmp/recordbox-cdj-inspect --payload < trace.txt
rustc --edition=2021 --test tools/cdj-hid/replay.rs -o /tmp/recordbox-cdj-tests
/tmp/recordbox-cdj-tests
```

## Sources and limits

- **Original CDJ-2000:** Ilkka Tuohela and Mixxx contributors' [pinned input definition](https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer-CDJ-HID.js#L19-L68) provides the factual candidate offsets. The inspector is independently written and does not include Mixxx's script, algorithms or assets. Its [numeric feedback](https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer-CDJ-HID.js#L82-L175) is a lead for lamps and scalar fields; the display/waveform declarations are inactive examples, not a working text or waveform sender.
- **CDJ-2000NXS, first generation:** The [manufacturer's Scratch Live guide](https://downloads.support.alphatheta.com/software_info/dj-players/CDJ-2000NXS/ScratchLive_connection_guide_En.pdf#page=5) shows host-driven Browse/Info and elapsed/remaining time, but not a report layout. The [NXS2 analysis](https://github.com/Swiftb0y/CDJHidProtocol) describes a different model. A [community host callback](https://github.com/gpasquet/cdj2000nxs-serato-hid/blob/d79241758fb748f66a9e6d0f8afd3064eb88dfe5/mac/serato_hd.c#L297-L345) gives useful input-offset observations in an already initialized session. That does not establish the plain stock report boundary or collection. The project’s firmware/display changes and interposition code are excluded.
- **CDJ-3000:** [Pioneer confirms waveform and artwork capability over USB HID](https://www.pioneerdj.com/en/news/2021/cdj-3000-now-officially-supports-serato-dj-pro/). A [separate engineering observation](https://github.com/nsaintot/cdj3k-emu/blob/1d5a1a073a7739b358494fa209c1da7d137a1e5a/docs/pc-link.md) corroborates a distinct USB identity and report size, not button or screen fields. The NXS2 and 3000X are not substitutes.

Keep MIDI autodetection separate from HID. A product name or a USB ID does not confirm a report layout. Limit the first display prototype to independently verified numeric fields for one stock model; no guessed initialization, vendor binaries, firmware modifications, or generic screen encoder. Tracked in [#149](https://github.com/fantuz/recordbox/issues/149).
