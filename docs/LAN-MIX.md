# LAN Mix for two DJs

LAN Mix sends one stereo program feed from a guest to a host over a trusted local network. The guest controls their own decks, FX and headphone cue. The host sets the guest's level and uses their own master output for the room. Use wired Ethernet for live sets. Wi-Fi can work, with delay and dropouts depending on the network.

## Start and stop a session

1. Connect both computers to the same wired LAN. Use **Preferences → Audio** to select the internal mixer and a 48 kHz output on each computer.
2. On the host, click **EXPORT ▼** or **PERFORMANCE ▼** at the upper left and choose **LAN Mix…**. Select **Host**, enter the host's local IPv4 address and select **Start hosting**. Share the displayed address, port and pairing code with the guest. On macOS, **View → LAN Mix…** also opens the window.
3. On the guest, choose **Guest** and enter the host address with its port and the pairing code. Select **Join and send master audio**. The guest uses the operating system's route to the host. Enter a guest IPv4 address to select a specific interface, for example when both Ethernet and Wi-Fi are connected. Keep the guest's headphone cue separate from their master output.
4. The guest strip starts muted on the host. Check the level, then clear **Mute guest** when ready to bring the guest into the room mix. On either computer, select **End session** or close the LAN Mix window to stop.

LAN audio stays idle until you start a session. Opening the window allocates no audio buffer, opens no network socket and keeps no audio device awake. Selecting **Start hosting** starts listening. The application connects the audio callback only after a guest and host pair successfully. The guest's feed is taken from the master output and excludes the separate cue signal. The host's local cue keeps its normal timing.

The session uses private or link-local IPv4 and a random pairing code. Audio packets are authenticated and sent in clear text. Reconnection is automatic while the same host keeps listening. A newly started host shows a new pairing code. Changing or losing the audio output ends the session. The panel shows which local address was selected and whether the session is waiting, paired or reconnecting. If pairing stalls, check the host's IPv4 address and UDP port, both computers' firewall permissions and the current code. From 0.11.13 the host also recognises a pairing attempt in another LAN Mix wire format. Every release with LAN Mix so far (0.11.12 to 0.11.14) uses the same format, RBM2, so this only matters after a future format change. Only the host's waiting panel can show it: a host never answers a datagram it cannot authenticate, so a guest facing a host of another version just keeps waiting. The hint belongs to that wait and clears when the session pairs or drops. If it appears, install the same Recordbox release on both computers.

## Choose a receive buffer

The guest sends its master in 2 ms packets of 24-bit PCM at 48 kHz, as soon as each audio callback has run. The host keeps a buffer of the guest's audio for its own audio callback, and that buffer adapts to the link. It never drops below what the host's longest audio callback needs: half a callback, two packets and the resampler's 0.7 ms look-ahead. A new session starts two margins above that. The buffer then shrinks by the spare audio that every host callback still found, by at most 2 ms per second. When callbacks run out, the buffer grows at once by 2 ms for each one in that quarter second, up to 16 ms, or by the margin if that is larger. A reconnection keeps what the session has learned.

Set the receive buffer on the host before starting the session. It sets the margin: how much spare audio the host keeps above what the link and both audio devices have shown they need.

| Receive buffer | Margin | Use it for |
| --- | --- | --- |
| **Low latency (wired)** | 1 ms | A direct or switched wired LAN with steady audio devices |
| **Balanced** | 2 ms | Most wired networks (default) |
| **Extra buffering (Wi-Fi)** | 10 ms | Wi-Fi, powerline adapters or a busy network |

The two computers' sound cards never run at exactly the same rate. The host reads the guest's audio at a rate corrected within ±0.1 %, through the same band-limited resampler the decks use. The correction changes smoothly, so drift adds no clicks, pitch steps or dull passages.

During a session the host shows the guest audio queued, the current target, missing network packets and guest audio underruns. Missing packets are faded out and back in. On Windows, both computers ask the system for a 1 ms timer while a session runs, so packets leave and are handled on time.

On loopback, with 256-frame (5.3 ms) audio callbacks on both sides, a click reaches the host's mix about 8 ms after it leaves the guest's master with **Low latency (wired)**, and about 10 ms with **Balanced**, without dropouts, measured by the transport tests (8.4 ms and 10.4 ms on a Linux machine on 31 Dec 2026). The guest's and host's audio devices add their own output latency. The test bounds the delay by the audio queued at the host plus 12 ms, a packet and part of a callback, and by 80 ms. A machine short of CPU, such as a busy hosted CI runner, can make the host's strip run dry, and the strip restarts from the newest audio, which can drop a click. The test then sends a click every half second for two seconds and measures the first one heard, with the same bounds; it accepts a dropped click only after an underrun or a missing packet (#331).

## Test two instances on one Windows PC

Use the same portable build for both instances. Start each with its own empty `PREPDECK_DATA` folder so the library, preferences and log are separate. Set both to an internal mixer and a 48 kHz shared-mode output. Use separate output devices if you need to hear both programs independently.

Run this in PowerShell from the extracted folder containing `recordbox.exe`.

```powershell
$recordbox = (Resolve-Path .\recordbox.exe).Path
$profiles = Join-Path $env:TEMP ("recordbox-lan-" + [guid]::NewGuid())
$hostProfile = Join-Path $profiles "host"
$guestProfile = Join-Path $profiles "guest"
New-Item -ItemType Directory -Force -Path $hostProfile, $guestProfile | Out-Null
$previous = $env:PREPDECK_DATA
try {
    $env:PREPDECK_DATA = $hostProfile
    Start-Process -FilePath $recordbox
    $env:PREPDECK_DATA = $guestProfile
    Start-Process -FilePath $recordbox
} finally {
    $env:PREPDECK_DATA = $previous
}
```

On a machine with two private IPv4 addresses, use one for the host and set the other as the guest's manual address. Enter the displayed host port and pairing code. Check the guest strip starts muted, unmute it with controlled test audio playing, then end and rejoin the session while the local host keeps playing. Each profile keeps its own app log.

Windows may route these packets internally, even when the two addresses are assigned to different network adapters. Use this setup to verify pairing, routing, and recovery. Measure the room output delay and drift on two physical computers over Ethernet.

## Measure latency and reconnect on two computers

- Start with short pulses or clicks you generated yourself. Try **Low latency (wired)** first. If guest audio underruns rise during a set, choose **Balanced** or **Extra buffering (Wi-Fi)** for the next session. Measure from the guest's program output to the host's master using a shared recorder and compare their sample onsets. Record the audio devices, output buffer sizes and sample rate. The on-screen buffered duration and network round trip measure parts of the path. Use the recorded waveform to measure the complete delay and its variation.
- During a set on the host, disconnect the guest's Ethernet cable. Listen through the fade of the guest strip and check the host's master for gaps. Reconnect the cable, wait for the guest indication, then verify level and cue routing. Repeat while both laptops are playing continuously.
- Compare the host's callback timing with LAN Mix closed, open without a session, listening without a guest, and connected. Save the buffer-load and overrun readings separately from missing network packets. Repeat with the same generated input, interface and buffer sizes, then compare each receive buffer on the same network.

The loopback tests cover the software path. Measurements with two wired computers and their audio devices are needed for a stage latency result. Shared beat phase, master return monitoring and internet sessions are separate follow-ups. [Feature discussion](https://github.com/fantuz/recordbox/issues/301)

See the [tempo and Beat Sync design draft](LAN-MIX-SYNC.md) for the proposed timing controls and verification plan.
