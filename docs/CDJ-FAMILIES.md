# CDJ players in Recordbox and Prolink

Use the row for the exact model. An exported USB drive, a USB control port and an Ethernet connection serve different purposes. Test them separately. No physical player was connected during these checks.

| Stock player | Recordbox USB MIDI | Read-only HID diagnostic | Classic PRO DJ LINK evidence |
|---|---|---|---|
| CDJ-1000, MK2, MK3 | No native port | None | No native LINK. Negative detection and routing tests |
| CDJ-2000 | A–C, four-beat loop/cut | Input trace | Pre-Nexus status simulation in Prolink. No absolute-position display |
| CDJ-2000nexus (NXS) | A–C, Sync, Slip | USB identity only | Replayed real Nexus peer and beat traffic in Recordbox |
| CDJ-2000NXS2 | A–H in two banks, fixed loops | Input trace | Synthetic beats and status. Check the exact firmware on a player |
| CDJ-3000 | A–H, fixed loops and jumps, key controls | USB identity only | Synthetic beat, status and display-only position tests, including players 5 and 6 |
| CDJ-3000X | Separate A–H, loop, jump and key map | USB identity only | Public 1.31 discovery and status packets in Prolink. Synthetic beat and display-only position tests |

MIDI columns highlight controls that differ by model. See [USB MIDI setup](CDJ-MIDI.md), [HID collection checks](CDJ-2000-HID-PROBE.md) and [the LINK follower](PRO-DJ-LINK-TEMPO.md) for details. None of these CDJs can trigger the experimental XDJ-RX3 USB Link Export command. The listener does not control the player's transport or display.

## Where the evidence stops

- The original 1000 series predates [Pioneer's introduction of PRO DJ LINK](https://www.pioneerdj.com/en/product/dj-players-turntables/cdj-2000/). [The timecode CD setup described by Pioneer DJ](https://forums.pioneerdj.com/hc/en-us/community/posts/213041383-Laptop-with-cdj1000-MK3) uses an audio interface and compatible DVS software. [DevAudioLab's USB/LAN demonstration](https://www.youtube.com/watch?v=1D-OcTbsH-8) involves modified hardware. Identify the actual board and its protocol separately. XDJ-1000 and XDJ-1000MK2 are different network players.
- With a 1000-series control CD, Recordbox can [check a recorded stereo WAV](DVS-INPUT-CHECK.md) for common input problems. Use line level and keep the control tone out of the PA. Six synthetic tests cover orientation, sample rates, channel faults and invalid files. This diagnostic cannot decode timecode or control a deck live.
- The [Prolink capture corpus](https://github.com/fantuz/prolink/tree/ac7a2ba6db0178727398f86aadc7e80abe01ded3/captures) covers CDJ-2000NXS. Across 37 sessions, the Recordbox offline reader matched 7,435 announcements and 5,584 beats in capture order, including deck numbers, BPM, pitch-adjusted timing and bar position. The counts are packet records. A bridge may observe a broadcast more than once. No precise-position packets were present.
- [Deep Symmetry's status notes](https://djl-analysis.deepsymmetry.org/djl-analysis/vcdj.html) describe older transport fields. On a pre-Nexus deck, motion can be estimated but the mixer on-air flag is unavailable. On the [3000X capture](https://github.com/key2/libdjlink/blob/main/tests/vector_cdj3000x.h), the track has ended while BPM and beat count remain populated. The monitor tests cover both cases. [Two discovery packets](https://github.com/key2/libdjlink/blob/main/tests/test_wire.c) distinguish the 3000X from a computer using the same device kind.
- The tests use classic LINK traffic. [AlphaTheta's December 2026 notice](https://alphatheta.com/en/information/important-notice-second-update-on-our-response-to-the-pro-dj-link-vulnerability/) covers encryption and mixed-firmware behavior. Encrypted LINK remains unverified. Leave security settings intact. Record the firmware and any prompts before evaluating a missing signal.
- A USB stick that browses on the 3000 may have no playlists on a 3000X. Check [AlphaTheta's library-format guidance](https://alphatheta.com/en/information/important-notice-for-customers-using-usb-devices-with-our-dj-equipment/) and [USB readiness](USB-COMPATIBILITY.md). A MIDI profile cannot supply the OneLibrary database.

## First physical pass

1. Record model, firmware, OS, app revision and connection type. Start at low output level with one player. Confirm its USB MIDI channel only moves the intended deck. Test play, cue, hold/release, jog touch and rim, pitch and the model-specific controls in the MIDI guide. Disconnect with a control held and check for stuck input.
2. Close other USB control apps before using the optional HID probe. Use inventory first. Only capture a supported collection, one action per trace. Keep raw traces local.
3. On an isolated wired network observe one analyzed track in Prolink. Check stopped, playing, looping, a held jog and track end. Compare BPM at unity and after a pitch change. On an original 2000, leave unavailable beat or on-air fields unknown. Repeat on a second player and confirm source and playing deck remain distinct.
4. Run the Recordbox follower separately. Select one sender and player, confirm the follower starts disarmed, then arm it. Check that only the selected local deck follows. On a 3000 or 3000X compare the elapsed-time display while paused and check expiry on disconnect. Use 5 and 6 only on a [compatible six-player network](https://downloads.support.alphatheta.com/manuals/dj-players/CDJ-3000X/html/en/000_CDJ-3000X_IM_01_EN_DRI1956-A_en/Connections_%28basic_styles%29/Connections_%28basic_styles%29.htm).
