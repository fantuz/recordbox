# Experimental PRO DJ LINK tempo follower

Recordbox does not open a LINK socket by default. This optional session feature
takes tempo from one supported player and nudges one Recordbox deck. It does
not start, stop, cue or seek a track. It does not synchronize beat phase,
identify a network tempo master, or send a command to a player.

## Try it on an isolated wired DJ LAN

1. Use one player whose IP address and player number you know. Do not use
   this prototype on a shared or untrusted network. The sender IP and reported
   number are filters, not authentication.
2. Launch Recordbox with `--link-follow IPv4:PLAYER:DECK`. For example, using
   a placeholder address (replace it with the player's IP):

   ```sh
   recordbox --link-follow 192.0.2.4:3:2
   ```

   This opens an IPv4 listener on UDP port 50001 without sending data. If that
   port is already in use, Recordbox shows the bind error and continues normally.
3. In **Preferences → DJ System → Others**, check **Follow LINK tempo on deck 2**
   (or whichever local deck you selected). It starts disarmed on each launch.
4. In Performance mode, play a local track with a valid BPM on that deck and
   start the linked player separately. Leave local Beat Sync off on the selected
   deck. If it is the local master for other synced decks, LINK waits rather
   than adjusting those decks indirectly. It also waits during Automix or an armed Mix Point Link.

Two spaced valid beats are required. At most one adjustment is applied per
received beat, limited to a one-percentage-point tempo change per beat and
at most ±10% overall (or the smaller local tempo range). Missing, stale or
out-of-range data does not cause a tempo jump. When packets stop or you
disarm, the deck holds its last tempo so playback does not jump back to its
original speed. Use the normal tempo control after disarming. Updates use
the existing application control hand-off; a stalled window cannot apply a
new observation.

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

Synthetic tests cover the packet layout, explicit IP/player filtering,
stopped/unknown BPM, arming and expiry, and loopback receipt of spaced beats.
The first real-device check should use one CDJ, one analyzed track and one
local deck. Compare its displayed BPM at unity pitch and a small pitch
change, then pause or disconnect the source and confirm that no other deck
moves and no local transport command is issued. Record model, firmware and
computer platform; neither live hardware nor stage use is qualified yet.

The beat fields follow [Deep Symmetry's published packet analysis](https://djl-analysis.deepsymmetry.org/djl-analysis/beats.html).
For offline position diagnostics, see the [replay guide](../tools/pro-dj-link/README.md).
For why USB-media sharing and computer Link Export are different, see
[PRO DJ LINK library sharing](PRO-DJ-LINK-LIBRARY.md).
