# PRO DJ LINK offline replay pilot

This opt-in developer tool reports observed peer announcements and beats from
offline input. It is not a Recordbox audio/control backend and makes no claim
of native HID compatibility, master detection, synchronization, or track/file
access. The tool has no network API and does not open sockets, capture traffic,
send packets, announce an identity, request status, or implement Link Export.

From the repository root (Rust toolchain required):

```sh
rustc --edition=2021 tools/pro-dj-link/replay.rs -o /tmp/pro-dj-link-replay
/tmp/pro-dj-link-replay --replay-stdin < replay.txt
rustc --edition=2021 --test tools/pro-dj-link/replay.rs -o /tmp/pro-dj-link-tests
/tmp/pro-dj-link-tests
```

Supply one preselected broadcast UDP datagram per line from a capture of your
own equipment on your own LAN. Each record is the decimal UDP destination port,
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
peer count. The beat profile validates the duplicated number and the beat
index before applying pitch to the nominal BPM. Unsupported timing information
and all other packet families are deliberately ignored.

[packets]: https://djl-analysis.deepsymmetry.org/djl-analysis/packets.html
[startup]: https://djl-analysis.deepsymmetry.org/djl-analysis/startup.html
[beats]: https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html
