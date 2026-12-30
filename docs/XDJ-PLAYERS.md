# XDJ players in Recordbox and Prolink

Each standalone player controls one Recordbox deck over USB MIDI. Set a different MIDI channel on each player. Channels 1–4 address decks 1–4. Use four-deck mode for channels 3 and 4. Select the primary MIDI port in Recordbox and check the detected model before turning up the mixer.

| Player and input chart | Mapped controls | Hot cues | Beat jumps | Slip note | HID diagnostics |
|---|---:|---|---|---|---|
| [XDJ-700, pp. 33–34](https://cf3.zzounds.com/media/XDJ-700_manual_ENpdf-adf3124b52deec2487a73766c719cc02.pdf#page=33) | 40 | A–C | None listed | `2D` | USB ID or exact name |
| [XDJ-1000, pp. 32–33](https://downloads.support.alphatheta.com/manuals/XDJ_1000_DRI1238A_manual.pdf#page=32) | 47 | A–C | ±1, 2, 4 beats | `2D` | Exact name |
| [XDJ-1000MK2, p. 38](https://downloads.support.alphatheta.com/manuals/dj-players/XDJ-1000MK2/XDJ-1000MK2_DRI1396B_manual.pdf#page=38) | 58 | A–H | ±1, 2, 4, 8, 16, 32 beats | `3A` | USB ID or exact name |

## What to try over USB

- Load a test track. Check Play, Cue, search, track selection, memory points, loop in/out and reloop. All three players have six beat loops from ½ through 16 beats.
- Check platter touch, forward and reverse rotation and pitch bend. The top and rim both send `40` at rest. Their first steps represent 0.06× and 0.5× respectively. Check tempo direction and the range and master tempo buttons. The two 1000 models map the shared Touch/Release knob on decks 1 and 2, the two software settings available. The 700's brake switch is left unassigned.
- With playback paused, touch the start, middle and end of the needle strip. Releasing sends zero and must leave the playhead in place. Needle Lock still applies during playback.
- Check hot cues A–C. On the MK2, E–H precede A–D in the MIDI chart. Try note `39` and then `3A` on a disposable grid. The original 1000 jumps forward two and four beats. The MK2 jumps back one beat, then toggles Slip. The 700 ignores both.
- Disconnect and reconnect one player while the other is playing. Check for stuck touches and commands on the wrong deck. If automatic selection fails, record the exact port label and OS alongside the model and firmware.

The numbers above count input rows per model. Tests exercise **576 deck bindings** across 145 rows, including 512 note releases. These profiles send no lamp or display updates. Time/Auto Cue (`0E`) toggles the deck's elapsed and remaining time display on all three players.

Seven button assignments across the three charts remain unmapped ([#320](https://github.com/fantuz/recordbox/issues/320)). These are note numbers in hexadecimal. CC messages with the same numbers can still control the needle strip or tempo.

| Player | Unmapped button notes |
|---|---|
| XDJ-700 | Hot Cue Rec `1C`, Hot Cue Call `1D`, Vinyl Brake `22` |
| XDJ-1000 | Hot Cue Rec `1C`, Hot Cue Call `1D` |
| XDJ-1000MK2 | Hot Cue Delete/Call `13`, Track Filter `31` |

## USB storage, HID and Ethernet

**USB storage.** Use a classic Device Library export for these players. The original [XDJ-1000](https://www.pioneerdj.com/en/news/2014/xdj-1000/) predates the newer [AlphaTheta compatibility notice](https://alphatheta.com/en/information/important-notice-rekordbox-ver-7-3-0-automatically-sync-the-libraries-on-your-usb-storage-devices/). The readiness check inspects files. Verify browsing, track loading, cue recall and audio on each player separately. The XDJ-AZ uses OneLibrary.

**HID.** The [diagnostic probe](CDJ-2000-HID-PROBE.md) lists community-reported [XDJ-700 `2b73:0008`](https://github.com/inter55/xdj-mod-studio/blob/59e93ef2b31f92bf2026bdb502c0c1a79ba83997/studio/app.py#L1765) and [XDJ-1000MK2 `2b73:0011`](https://github.com/Thomas-Geraghty/pioneer-dj-usb-shell/blob/df7a2961696b49ae19bf601067e6b45e904ea16a/docs/devices.md#L25-L38) identities. All three stay closed. [Pioneer DJ's Traktor announcement](https://www.pioneerdj.com/en/news/2020/xdj-1000mk2-xdj-700-traktor-pro-3-compatibility/) describes another application's HID integration. Recordbox has no verified DJ-control report layout or screen transfer for these models.

**Ethernet.** Select one IP address and player number 1–4 for [LINK tempo following](PRO-DJ-LINK-TEMPO.md). The LINK number is independent of the USB MIDI channel. The passive follower reads pitch-adjusted beats. It neither drives the player nor displays a CDJ-3000 playhead for an XDJ. [Pioneer support](https://community.pioneerdj.com/hc/en-us/community/posts/22977586079641-Can-t-use-XDJ-1000-MK2-in-Performance-mode) explains the separate computer connections.

[Prolink #57](https://github.com/fantuz/prolink/pull/57) distinguishes the three models in discovery. Its simulated network combines two 700s and both generations of the 1000. The [XDJ-700 measurements](https://alekappa75.github.io/aggeggino/docs/protocol-notes.html) show why a 125 BPM track at +5.6% reports 480 ms between beats while playback runs at 132 BPM, about 454.55 ms per beat. The [offline replay](../tools/pro-dj-link/README.md) reconstructs this case. The existing CDJ-2000NXS recordings are a separate regression check. RX3 computer sharing remains restricted to the RX3.

## Other XDJ systems

Keep the standalone player profiles separate from the all-in-one systems. These regression checks use their existing profiles or test imports.

| Models | What the software tests cover |
|---|---|
| [XDJ-RR and XDJ-RX2](studies/XDJ-RR-RX2-DDJ-200-400.md) | Imported mappings, transport, load feedback, shared clock controls and the RX2 jog ring |
| [XDJ-RX3](studies/XDJ-RX3.md) | Pad releases, Slip loops, FX selectors, X-PAD, needle release and the supervised computer source |
| [XDJ-XZ](studies/CONTROLLER-COVERAGE.md) | Primary deck port, load and tempo reset lamps, two LINK players sharing one address |
| [XDJ-AZ](studies/FLX2-XDJ-AZ-T10.md) | Four software channels, jog, tempo and mixer messages, OneLibrary readiness |

Prolink’s USB computer source requires the RX3. Tests reject announcements from the three standalone players, XZ and AZ on that path.

## Reproduce the checks

From the repository root, run these commands on a configured development machine.

```sh
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox -- xdj rx3 xz_ beat_jump_replay usb_readiness pro_link_follow
python3 -m unittest discover -s packaging -p test_controller_library.py
mkdir -p target
rustc --edition=2021 --test tools/pro-dj-link/replay.rs -o target/xdj-replay-tests
target/xdj-replay-tests
```

These tests use simulated input. Physical jog response, USB audio routing, real-device playback, browsing and transfer remain unverified.
