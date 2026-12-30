# CDJ-2000, 2000NXS, 2000NXS2, 3000 and 3000X USB MIDI

These are model-specific input profiles for Recordbox, not full integrations with Pioneer DJ or AlphaTheta. The original CDJ-2000 profile supersedes the previous Mixxx conversion (which was credited to Ilkka Tuohela), using the independently checked manufacturer input table. The original model's physical hot cues are A–C; the four-beat loop, memory call and track-search switches are not extra pads.

## Scope and setup

1. Connect the player's computer USB port, enter its computer control mode, and open **MIDI → Controller setup** in Recordbox. Use the model's bundled test profile where the observed MIDI input matches it. Advanced HID is a different transport even if a connection screen also mentions MIDI; verify the port actually emits MIDI before trying a mapping.
2. In the player Utility, set MIDI channel 1–4 to address Recordbox decks 1–4. Use a distinct channel per player and a four-deck layout for decks 3/4. The profiles do not auto-assign an unknown port or an unexpected channel: the player's channel is its deck, and two players on the same channel address the same deck. Each player keeps its own platter touch and jog state, and unplugging one releases only what it held. On Windows a second identical player appears as `2- CDJ-3000` (and so on): it uses the same model profile, but a learned or saved mapping stays with that port name. WinMM numbers identical ports in the order it enumerates them, which normally follows the order they were plugged in, so the numbers (and any mapping saved for `2- CDJ-3000`) can swap between players after a reconnect or a reboot. The MIDI channel set on each player, not the port number, decides its deck. Same-name inputs that cannot be distinguished (two identical players on macOS or Linux) are still subject to Recordbox's normal ambiguous-port protection and stay paused until one is disconnected or renamed.
3. Pick the audio output separately. Verify controls with the output turned down on a disposable setup. The bundled profiles are MIDI input only. They do not add CDJ display, LED output, native HID or Ethernet PRO DJ LINK. Do not use Zadig just to try USB MIDI. The [offline PRO DJ LINK replay guide](../tools/pro-dj-link/README.md) describes a separate developer diagnostic, not automatic Ethernet support. The [experimental LINK tempo follower](PRO-DJ-LINK-TEMPO.md) is a separately armed Ethernet input, not a MIDI mapping.

Transport, memory cues, browsing, load, 7-bit tempo, platter touch and jog speeds are mapped for all five players. The original loop/cut button starts a four-beat loop or halves an active one. The long-hold eight-beat variation remains unmapped. Vinyl brake/start controls are limited to decks 1/2 because the settings are shared by side.

| Player | Hot cues | How to distinguish the input profile |
|---|---|---|
| CDJ-2000 | A–C | Loop/cut on note `2A` |
| CDJ-2000NXS | A–C | Slip on `2C`. The `2A` loop-selection screen has no software action |
| CDJ-2000NXS2 | A–D on `18–1B`, E–H on `14–17` | Reset on `0F`, 16-beat loop on `2C`, Slip on `3A` |
| CDJ-3000 and CDJ-3000X | A–H on `1B–22` | Four-beat loop on `2C`, one-beat jump forward on `3A`, Slip Reverse on `18` |

Numbers are hexadecimal MIDI notes. All four newer players add Quantize, Slip and Sync. The NXS2 adds fixed loops, the needle strip (CC `1C`, zero on release), TIME/A.CUE as the deck's time display toggle on `0E`, and the screen's BEAT JUMP pair on `38` and `39`. That pair carries no distance in its MIDI message, so it jumps by the loop length currently set in Recordbox. The two 3000 profiles include fixed Beat Jump and key controls. Their physical jump buttons use a Recordbox default of 16 beats. The NXS2 HOT CUE CALL/DELETE (`13`) and EJECT (`2F`) notes have no Recordbox action ([#320](https://github.com/fantuz/recordbox/issues/320)). The 3000X has a separate profile based on its own chart. Its slip-only 1/3 loop is excluded. Where Slip Loop and ordinary Beat Loop share a message, the ordinary loop is mapped. Touch-strip release, Hot Cue Call/Delete modifiers and player screen feedback remain unverified. See the [family and transport checklist](CDJ-FAMILIES.md) for the stock 1000 series, HID and LINK.

The top and rim report centered **speed**, not ticks. The adapter prefers the top while touched and the rim otherwise, uses the documented signed endpoints, and bounds the interval used to estimate movement. Do not apply that decoder to the separate relative browser encoder. The rim's low-speed dead zone is in the published chart. Tactile response, packet cadence and mode behavior still need real-player qualification.

## Hardware checklist

- Confirm the port spelling and model, channel isolation and two players together.
- Check transport press/release, cue A–C or A–H, the mapped loop buttons, browse/encoder push, and full tempo travel.
- On the NXS2, touch the needle strip with playback paused, then press TIME/A.CUE and the screen's BEAT JUMP buttons. None of these has been tried on a player.
- With a paused track and then a playing one, test rim in both directions, Vinyl on/off, top touch/release, near-neutral motion, reversals, stop and USB disconnect. Check that touching the top cannot accidentally double the same movement if both wires report it.
- Record firmware, OS, test commit, MIDI channel and only the required MIDI bytes. Validate notes, releases and reported jog speeds before advertising physical support.

[Original CDJ-2000 operating instructions](https://downloads.support.alphatheta.com/manuals/CDJ_2000_DRB1475_manual.pdf#page=25) · [CDJ-2000NXS operating instructions](https://downloads.support.alphatheta.com/manuals/CDJ_2000NXS_DRI1052_manual.pdf#page=42) · [CDJ-2000NXS2 manual, p. 38 (mirror)](https://www.novelty.fr/wp-content/uploads/downloaded/downloads/materiel_manuels/pioneer_cdj-2000nxs2_manual_EN.pdf#page=38) · [CDJ-3000 MIDI message list](https://downloads.support.alphatheta.com/software_info/dj-players/CDJ-3000/CDJ3000_MIDI_Message_List_E108.pdf) · [CDJ-3000X MIDI list](https://downloads.support.alphatheta.com/software_info/dj-players/CDJ-3000X/CDJ3000X_MIDI_Message_List_En.pdf)

Standalone USB playback is separate: see [USB compatibility](USB-COMPATIBILITY.md). OneLibrary writing is tracked in [#144](https://github.com/fantuz/recordbox/issues/144), not this MIDI work.
