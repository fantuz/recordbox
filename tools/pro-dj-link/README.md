# PRO DJ LINK offline replay pilot

This opt-in developer tool reports observed peer announcements, beats and
optional CDJ-3000 and CDJ-3000X position details from offline input. See
[CDJ family evidence](../../docs/CDJ-FAMILIES.md) for tested packet types.
The [XDJ tests](../../docs/XDJ-PLAYERS.md) reconstruct measured XDJ-700
announcement and timing fields independently of the CDJ capture corpus.
It is not a Recordbox audio/control backend and makes no claim
of native HID compatibility, master detection, synchronization, or track/file
access. The tool has no network API and does not open sockets, capture traffic,
send packets, announce an identity, request status, or implement Link Export.

From the repository root (Rust toolchain required):

```sh
rustc --edition=2021 tools/pro-dj-link/replay.rs -o /tmp/pro-dj-link-replay
/tmp/pro-dj-link-replay --replay-stdin < replay.txt
/tmp/pro-dj-link-replay --details-stdin < replay.txt
rustc --edition=2021 --test tools/pro-dj-link/replay.rs -o /tmp/pro-dj-link-tests
/tmp/pro-dj-link-tests
```

## Replay the CDJ-2000NXS hardware sessions

With a local checkout of [Prolink's recorded sessions](https://github.com/fantuz/prolink/tree/ac7a2ba6db0178727398f86aadc7e80abe01ded3/captures)
and the compiled reader above, run the following from the Recordbox root.

```sh
python3 tools/pro-dj-link/check_corpus.py /tmp/pro-dj-link-replay ../prolink/captures
```

This optional check uses Python 3.10+ and the standard library. It reads
Ethernet frames from the recorded hardware sessions, derives expected rows
independently and compares all fields in order. It fails on an incomplete
corpus, missing or extra records or incorrect timing. It does not open a
network socket, include emulator runs or print packet contents.

## Single-session input

Supply one preselected UDP datagram per line from an existing capture you
are permitted to use from your own equipment and LAN. The capture example
below is limited to peer and beat broadcasts. Each record is the decimal UDP destination port,
a space, and the contiguous hex UDP payload (no IP, UDP or link-layer headers).
The tool does not establish whether input was broadcast, where it originated,
or whether the reported identity or tempo is authentic. Only provide captures
you are permitted to use; avoid sharing raw captures containing device data.

Results are tab-separated: `peer number name`, or
`beat number name beat_in_bar track_bpm effective_bpm`. Each peer event is an
observation, not a persistent device roster; no ordering or uniqueness is
implied. Unknown packets and variants outside the validated baseline are
skipped; malformed text records stop the replay with a line number. The peer
number is not treated as a Recordbox deck binding. A beat index of one is not a
global downbeat. An absence of beat reports does not prove a device is offline.
No hardware validation is claimed.

`--details-stdin` retains the same `peer` lines. It adds:

- `beat number name beat_in_bar track_bpm effective_bpm next_beat_ms next_bar_ms`.
  Delays are scaled from the reported normal-speed grid using the pitch
  multiplier. `-` means an unavailable projection or stopped pitch. These
  are estimates relative to the observed beat, not wall-clock deadlines,
  a global downbeat, or instructions to Recordbox.
- `position number name length_s playhead_ms pitch_percent effective_bpm` for
  the documented CDJ-3000 absolute-position profile when it appears in
  the supplied capture. `-` means unavailable BPM; a position record by
  itself does not imply playback. The basic mode still ignores this packet
  and emits the original columns.

Connecting Ethernet alone does not enable PRO DJ LINK in Recordbox. The
app's [experimental tempo follower](../../docs/PRO-DJ-LINK-TEMPO.md) is separately
opt-in and cannot control a CDJ, sync phase, or share files. There is no automatic
discovery, LINK Export or LINK MONITOR. For the differences between USB Export
and computer Link Export, see [library sharing](../../docs/PRO-DJ-LINK-LIBRARY.md)
and AlphaTheta's [product manual][vendor]. The [USB MIDI profiles](../../docs/CDJ-MIDI.md)
and Mix Point Link are separate features.


## Optional hardware check: capture, then replay

On Linux, with Wireshark CLI tools already installed, use a **specific local
wired Ethernet interface** connected to your own isolated DJ LAN. Do not use
`any`, a remote capture source, or a shared network. Capture and replay are
separate steps; Recordbox does not invoke these tools. From a private
directory and using an account already permitted to capture, replace the
example interface name with the exact local adapter name:

```sh
dumpcap -i enp3s0 -p -a duration:20 -c 200 -s 256 \
  -f 'ether broadcast and ip and udp and ((dst port 50000 and udp[8:4] = 0x51737074 and udp[18] = 6) or (dst port 50001 and udp[8:4] = 0x51737074 and udp[18] = 40))' \
  -w local-link.pcapng
tshark -n -r local-link.pcapng \
  -Y 'eth.dst == ff:ff:ff:ff:ff:ff && ((udp.dstport == 50000 && udp.length == 62) || (udp.dstport == 50001 && udp.length == 104))' \
  -T fields -E occurrence=f -e udp.dstport -e udp.payload \
  | tr -d ':' > replay.txt
/tmp/pro-dj-link-replay --replay-stdin < replay.txt
```

This optional example assumes untagged Ethernet and stops after 20 seconds
or 200 matching frames, whichever comes first. No player or network needs to
be probed. For a first hardware qualification, start a known track on your own
player, compare its displayed player number and BPM with replay output, move
the pitch fader and verify the direction of effective BPM change, then pause
and note whether the player stops reporting beats. A mixer can also emit beat
reports. Use its device number to distinguish those observations. Record the
model, firmware and whether rendered values agree; keep the raw capture local.
The commands were reviewed against upstream documentation ([dumpcap][dumpcap],
[tshark][tshark], [UDP payload field][udp-field]) but not run on a live network.

[dumpcap]: https://www.wireshark.org/docs/man-pages/dumpcap.html
[tshark]: https://www.wireshark.org/docs/man-pages/tshark.html
[udp-field]: https://www.wireshark.org/docs/dfref/u/udp.html

## Layout evidence

Independently implemented from the documented on-wire fields in Deep
Symmetry's public packet-capture analysis: [packet types][packets],
[keep-alives][startup], and [beat packets][beats]. No source code or packet
captures from that project are included; the tests build synthetic input.
This pilot accepts the 54-byte port 50000 type 0x06 keep-alive and the 96-byte
port 50001 type 0x28 beat profile. It does not parse the addresses or keep-alive
peer count. The beat profile validates the duplicated number and beat index before applying
pitch to BPM and, in details mode, the next-beat/next-bar fields. Details mode
also accepts the 60-byte port 50001 type 0x0b absolute-position profile. The
other beat projections and packet families are deliberately ignored. The
optional capture example above is unchanged; it does not collect position
packets. Synthetic fixtures cover the new records, not physical hardware.

[packets]: https://djl-analysis.deepsymmetry.org/djl-analysis/packets.html
[startup]: https://djl-analysis.deepsymmetry.org/djl-analysis/startup.html
[beats]: https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html

[vendor]: https://downloads.support.alphatheta.com/manuals/dj-players/CDJ-3000X/html/en/000_CDJ-3000X_IM_01_EN_DRI1956-A_en/Product_overview/Product_overview.htm
