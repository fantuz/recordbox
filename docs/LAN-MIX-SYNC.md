# LAN Mix tempo and Beat Sync design

LAN Mix currently carries one stereo program feed from a guest to a host. This design adds opt-in tempo sharing to that session. Beat-phase alignment follows after we can measure timing at the host's mixer. Each DJ keeps their local transport, cue and jog controls.

## Host tempo

Offer **Share master tempo** on the host and **Follow host tempo** on the guest, both off by default. The host publishes the effective BPM of its selected master deck, including the current pitch setting. A guest can see the BPM and its freshness before enabling follow. Expose the timing source alongside the existing network round-trip, queue depth, missing-packet and underrun readings.

Read the master deck state from the same transport snapshots the mixer uses. Resolve the source and update the network worker outside the audio callback. Carry just the tempo, validity, session clock and source generation on the established LAN Mix connection. Send bounded, low-rate updates after checking that the peer supports them. Preserve the current stereo audio path when either endpoint runs the first LAN Mix version.

Reuse the existing Beat Sync controls for compatible guest decks. A guest deck has one timing authority at a time. On manual takeover, host master change, stale timing or reconnect, invalidate the previous host clock. Hold the guest at its current tempo during loss, show that the source is stale and allow the DJ to resume follow once the new source is stable. Pausing or scratching the host master makes phase temporarily unavailable.

## Beat phase at the host mix

Start with a readout of predicted beat offset and its uncertainty before applying phase correction. Timestamp the host's published beat position against its audio clock. Estimate offset and drift with repeated round trips, and reject stale samples and unstable network timing. Keep queued audio duration, packet round trip and measured output delay as separate readings.

Compare the host deck and the guest feed on the host mix timeline. A correct phase estimate needs to include the receive queue and rate correction as well as the guest's render time. Use measured offsets to calibrate that estimate. Introduce bounded correction only after the readout tracks the recorded mix under realistic jitter. Use an explicit guest action to enable it and allow local controls to take over immediately.

## Verification

| Setup | Evidence |
| --- | --- |
| Device-free playback and network tests | Tempo follows a stable host master, current tempo holds through a loss, and stale or reordered updates never apply after a host change. Older clients still pair and pass audio. |
| Two isolated instances on TIM-N683 | Pairing, master selection, opt-in follow, loss, reconnect and useful status feedback can be verified with a single machine. Compare the generated click streams and the guest cue before and after enabling follow. |
| Two physical interfaces over Ethernet | Capture local guest output and mixed host output on the same recorder. Compare median and tail delay, alignment, drift, underruns and time to rejoin through a sustained run. Repeat with different audio block sizes and receive profiles. |
| Wi-Fi and simulated jitter | Compare tempo-only mode and the phase readout through asymmetric delay, burst jitter and packet loss. Verify that the host and guest stay playable when timing becomes uncertain. |

Use generated clicks, a disposable profile and identical settings across trials. Record the build, output backend and rate, callback size, receive profile and where timing was measured. The first LAN Mix field test reported 15–20 ms over Wi-Fi. Independent recordings are needed to compare that reading with end-to-end audio delay.

[LAN Mix setup](LAN-MIX.md) · [Existing PRO DJ LINK tempo following](PRO-DJ-LINK-TEMPO.md)
