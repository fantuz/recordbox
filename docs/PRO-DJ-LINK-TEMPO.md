# Experimental PRO DJ LINK tempo follower

Recordbox does not open a LINK socket by default. This optional session feature
takes tempo from one selected player or DJM mixer and nudges one Recordbox deck. It does
not start, stop, cue or seek a track. It does not synchronize beat phase,
identify a network tempo master, or send a command to a player.

## Try it on an isolated wired DJ LAN

1. Use one source whose IP address you know. Keep this prototype on an
   isolated network. Sender IP and device number filters cannot authenticate a source.
2. Launch Recordbox with `--link-follow IPv4:SOURCE:DECK`. The source is a player
   number from 1 to 6 or the word `mixer`. The target deck is 1 to 4.
   For player 3 and local deck 2, replace the example IP with the player's address.

   ```sh
   recordbox --link-follow 192.0.2.4:3:2
   ```

   This opens an IPv4 listener on UDP port 50001 without sending data. If that
   port is already in use, Recordbox shows the bind error and continues normally.
3. In **Preferences → DJ System → Others**, check **Follow LINK tempo on deck 2**
   (or whichever local deck you selected). It starts disarmed on each launch.
4. In Performance mode, play a local track with a valid BPM on that deck and
   start the linked player separately. For a mixer, check its clock before arming.
   Leave local Beat Sync off on the selected
   deck. If it is the local master for other synced decks, LINK waits rather
   than adjusting those decks indirectly. It also waits during Automix or an armed Mix Point Link.

Two spaced valid beats are required. At most one adjustment is applied per
received beat, limited to a one-percentage-point tempo change per beat and
at most ±10% overall (or the smaller local tempo range). Missing, stale or
out-of-range data does not cause a tempo jump. When packets stop or you
disarm, the deck holds its last tempo so playback does not jump back to its
original speed. Use the normal tempo control after disarming. The application
applies updates during its normal control hand-off. A stalled window cannot
apply a new observation.

## DJM mixer clock

To follow the mixer's clock on local deck 2, replace the address below with
the mixer's IPv4 address.

```sh
recordbox --link-follow 192.0.2.10:mixer:2
```

**A mixer may keep sending beats after all players stop.** Choose a numbered
player if the source should follow that player's activity. Disarm before
changing the source setup. The mixer option accepts standard beats from a
`DJM-` model at the configured IP with device number 33 (`0x21`) and zero
pitch adjustment. Numbered player selections ignore these packets. Typing
`33` instead of `mixer` is rejected to keep this choice explicit.

This follows the [published mixer beat format](https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html)
and [Beat Link's timing interpretation](https://github.com/Deep-Symmetry/beat-link/blob/main/src/main/java/org/deepsymmetry/beatlink/Beat.java).
The mixer can relay a master's BPM or supply its own clock. Its beat counter
does not establish the master player's downbeat. This setting has no effect
on physical audio routing, mixer faders, headphone cueing or on-air state.

## CDJ and XDJ player numbers and position

Use 1–4 on CDJ-2000 family players and on the
[XDJ-700, XDJ-1000 and XDJ-1000MK2](XDJ-PLAYERS.md).
The stock CDJ-1000, MK2 and MK3 predate LINK.
Use 5 and 6 only with compatible players on a six-player network.
When a matching `CDJ-3000` or `CDJ-3000X` sends a supported
[absolute position packet](https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html),
the Preferences panel shows elapsed time and track length in minutes and
seconds. The display expires after half a second without a fresh report.
Position can be visible on a paused player. It never arms the follower,
counts as a beat, supplies tempo or moves the local playhead. Only a pair
of spaced beat packets can start tempo updates. The listener sends no
requests and shows no position if those packets never reach the computer.

## All-in-one players

Use the number of the individual player even when multiple decks share one
IP address. On the [XDJ-XZ](https://djl-analysis.deepsymmetry.org/djl-analysis/startup.html)
the two players can share an address with the mixer. Select 1 or 2. The
mixer's number 33 cannot drive tempo.

For an OPUS-QUAD, select player 1–4. On a valid beat packet named
`OPUS-QUAD`, the listener translates reported numbers 9–12 to 1–4.
The [Beat Link device parser](https://github.com/Deep-Symmetry/beat-link/blob/main/src/main/java/org/deepsymmetry/beatlink/DeviceUpdate.java)
and [player number conversion](https://github.com/Deep-Symmetry/beat-link/blob/main/src/main/java/org/deepsymmetry/beatlink/Util.java)
document this convention. The raw packet decoder retains the reported number.
The listener works only if those packets are already reaching the computer.
It does not start a lighting session, request status or activate USB Link Export.

## What is verified

Synthetic tests cover the packet layout, explicit IP and device filtering,
stopped or unknown BPM, arming and expiry, and loopback receipt of spaced
beats. Fixtures use DJM-900NXS2, DJM-A9, DJM-V10 and DJM-V10-LF names with
the standard mixer format. They also check CDJ-3000 players 5 and 6, pitch,
position expiry, shared XDJ-XZ addresses and OPUS-QUAD player translation.
The 3000X display uses a synthetic position fixture. See the
[CDJ evidence and test checklist](CDJ-FAMILIES.md) for recorded packets,
firmware limits and the separate USB MIDI controls. These checks cover
classic packets only and do not qualify a model on physical hardware.
The first real-device check should use one CDJ, one analyzed track and one
local deck. Compare its displayed BPM at unity pitch and a small pitch
change, then pause or disconnect the source and confirm that no other deck
moves and no local transport command is issued. For CDJ-3000, also check
the readout while paused and after disconnect. For a DJM mixer, compare
the observed tempo before and after pausing the last playing deck.
Record model, firmware and computer platform.

The beat fields follow [Deep Symmetry's published packet analysis](https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html).
For offline position diagnostics, see the [replay guide](../tools/pro-dj-link/README.md).
For why USB-media sharing and computer Link Export are different, see
[PRO DJ LINK library sharing](PRO-DJ-LINK-LIBRARY.md).
