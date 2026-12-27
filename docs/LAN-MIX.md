# LAN Mix for two DJs

LAN Mix sends one stereo program feed from a guest to a host over a trusted local network. The guest controls their own decks, FX and headphone cue. The host sets the guest's level and uses their own master output for the room. Use wired Ethernet for live sets. Wi-Fi can work, with delay and dropouts depending on the network.

## Start and stop a session

1. Connect both computers to the same wired LAN. Use **Preferences → Audio** to select the internal mixer and a 48 kHz output on each computer.
2. On the host, click **EXPORT ▼** or **PERFORMANCE ▼** at the upper left and choose **LAN Mix…**. Select **Host**, enter the host's local IPv4 address and select **Start hosting**. Share the displayed address, port and pairing code with the guest. On macOS, **View → LAN Mix…** also opens the window.
3. On the guest, choose **Guest** and enter the host address with its port and the pairing code. Select **Join and send master audio**. The guest uses the operating system's route to the host. Enter a guest IPv4 address to select a specific interface, for example when both Ethernet and Wi-Fi are connected. Keep the guest's headphone cue separate from their master output.
4. The guest strip starts muted on the host. Check the level, then clear **Mute guest** when ready to bring the guest into the room mix. On either computer, select **End session** or close the LAN Mix window to stop.

LAN audio stays idle until you start a session. Opening the window allocates no audio buffer, opens no network socket and keeps no audio device awake. Selecting **Start hosting** starts listening. The application connects the audio callback only after a guest and host pair successfully. The guest's feed is taken from the master output and excludes the separate cue signal. The host's local cue keeps its normal timing.

The session uses private or link-local IPv4 and a random pairing code. Audio packets are authenticated and sent in clear text. Reconnection is automatic while the same host keeps listening. A newly started host shows a new pairing code. Changing or losing the audio output ends the session. The panel shows which local address was selected and whether the session is waiting, paired or reconnecting. If pairing stalls, check the host's IPv4 address and UDP port, both computers' firewall permissions and the current code.

## Choose a receive buffer

Set the receive buffer on the host before starting the session. **Balanced** starts playback after 15 ms of received audio and targets 20 ms. **Low latency** starts at 10 ms and targets 15 ms for a steady connection. **Extra buffering** starts at 25 ms and targets 30 ms to absorb more variable packet arrival. The actual target can rise within the fixed queue if the host audio device requests larger blocks. Compare the guest strip's receive underruns over the same workload when choosing a setting. The output device, network and guest audio callback add their own delays.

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

- Start with short pulses or clicks you generated yourself. Measure from the guest's program output to the host's master using a shared recorder and compare their sample onsets. Record the audio devices, output buffer sizes and sample rate. The on-screen buffered duration and network round trip measure parts of the path. Use the recorded waveform to measure the complete delay and its variation.
- During a set on the host, disconnect the guest's Ethernet cable. Listen through the fade of the guest strip and check the host's master for gaps. Reconnect the cable, wait for the guest indication, then verify level and cue routing. Repeat while both laptops are playing continuously.
- Compare the host's callback timing with LAN Mix closed, open without a session, listening without a guest, and connected. Save the buffer-load and overrun readings separately from missing network packets. Repeat with the same generated input, interface and buffer sizes, then compare each receive buffer on the same network.

The loopback tests cover the software path. Measurements with two wired computers and their audio devices are needed for a stage latency result. Shared beat phase, master return monitoring and internet sessions are separate follow-ups. [Feature discussion](https://github.com/fantuz/recordbox/issues/301)

See the [tempo and Beat Sync design draft](LAN-MIX-SYNC.md) for the proposed timing controls and verification plan.
