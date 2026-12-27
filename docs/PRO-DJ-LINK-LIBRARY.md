# PRO DJ LINK library sharing: scope and qualification

**Sharing is opt-in.** The separate prolink companion offers a virtual
player and an experimental [XDJ-RX3 computer source](#xdj-rx3-usb-link-export).
Both serve a small test export. The main Recordbox collection stays private.
General-purpose native sharing is still a design proposal.
The [offline replay tool](../tools/pro-dj-link/README.md) sends no network traffic.
No tests in this guide certify playback on a physical player.

## Two different source roles

| What you want | How official gear does it | Recordbox today |
| --- | --- | --- |
| Browse a USB drive plugged into another player | Export to compatible media, plug it into one player, and select that player’s LINK source on the other. The source player serves its attached media. | [Device Sync Manager](USB-COMPATIBILITY.md) writes a classic Device Library to a physical drive. The players, not Recordbox, handle Ethernet sharing. Choose the catalog supported by your specific models and firmware; Recordbox does not write OneLibrary. |
| Browse and load from a computer without moving a USB drive | The computer appears as a LINK Export source. The source buttons and labels vary with the model. | The experimental RX3 option serves a classic export over the rear USB connection. Other computer-source models remain unqualified. |

Sources: [CDJ-2000NXS operating instructions, browse sources][nxs],
[CDJ-3000X basic connections, USB Export and LINK Export][connections], and
[rekordbox 7.3 manual, Export mode][rekordbox]. The source labels and connection
methods in one model’s manual are not a compatibility promise for other models.

### What the public research establishes

- **Source presence** and **browsing** are separate. An observed device number
  or beat packet does not register a browsable computer source.
- **Metadata** is not **audio**. Deep Symmetry documents player-side catalog
  contents and remote metadata queries, including the player and media slot
  from which a track was loaded. Its export research also documents reading
  exported media through a player’s NFS service. That evidence describes
  behavior observed on supported hardware; it does not establish the full
  computer-source handshake, file-delivery contract or firmware quirks.
- A generic network file share or HTTP endpoint is not a confirmed CDJ input.
  Do not infer that publishing a Device Library database, exposing a folder,
  or making playlist titles visible means a deck can load and play a track.

See [Deep Symmetry’s export research][exports] and [metadata research][metadata].
Use public behavior and independently generated test assets, not bundled code
from a proprietary application or someone else’s packet capture.

## Candidate first implementation

Prove the **computer as a source** on a single model and firmware on an isolated
wired DJ LAN, using the official software as the baseline on the same rig.
An operator would explicitly choose one playlist and approve the exact media
to expose. A future service should be off by default, scoped to the selected
interface and equipment, and able to stop without restarting the app.

Make an immutable snapshot with opaque stable track IDs, ordered playlist entries
(including repeats), and only the selected metadata, audio and optional matching
analysis. Do not expose the desktop database, arbitrary filesystem paths, other
playlists, or user preferences. Fail closed for missing media, unsupported media
and changed files, rather than substituting a track. Keep export preparation and
transfer away from the audio callback; bound requests, transfer lifetime and
memory. A private ephemeral copy of the approved media is preferable to opening
the live library directory. Document any compatibility limits where the peer
protocol cannot authenticate clients; never assume an IP address authenticates
a player. Do not enable discovery or a share on the operator's normal network.

## Comparable implementations and model evidence

These are upstream reports, not Recordbox test results.

| Model | Evidence for a computer-hosted library |
| --- | --- |
| CDJ-2000 | Cyanbox reports a firmware-emulated 4.33 player mounting, browsing and loading. Physical confirmation still needed. |
| CDJ-2000NXS | The Rust `usr-ein/prolink` project reports browsing, loading and playback from its server on two physical players running 1.44. Treat this reference as the legacy player-source case; do not assume the computer-source entry looks identical. |
| CDJ-2000NXS2 | Cyanbox reports firmware-emulated 1.87 browse and playback tests. Physical confirmation still needed. |
| CDJ-3000 | Cyanbox reports physical playback on 3.22 and a 1.5-hour set on a real system. rbxport separately reports physical Link Export tests on a CDJ-3000. |
| CDJ-3000X | Cyanbox reports firmware-emulated 1.41 browse and load. This is not physical 3000X qualification. |

[Cyanbox LINK architecture and evidence][cyanbox] is the first reference to review
for the computer-source role. Its [BSD 2-Clause licence][cyanbox-license]
makes it a useful permissive reference, subject to checking the relevant
files and dependencies. [usr-ein/prolink][rust-prolink] is a Rust interoperability
reference for real 2000NXS hardware, not a drop-in dependency for a
permissively licensed component: it is GPL-3.0-only. [rbxport][rbxport] is
independent CDJ-3000 evidence and is GPL-2.0-or-later.
[Vynull][vynull] is a Linux source application that can also serve a prepared
USB export; its GPLv3 implementation is useful for comparing source roles,
not a Recordbox dependency. [DeckVolve][emulators] can supplement physical
testing where its model actually supports LINK; booting or playing from USB
in an emulator does not establish Link Export support.

The first Recordbox compatibility target should be one physical CDJ-3000
with a read-only approved playlist, then one physical CDJ-2000NXS with the
legacy source role distinguished. Add emulated model cases where available,
but list a model as supported only after a physical browse, load, audible
play and seek on recorded firmware. Follow the test gates below rather than
transplanting another application's broad compatibility claims.

## Optional prolink companion

| Download | Companion capability |
| --- | --- |
| Linux x86_64 (standard and CUDA) | `extras/prolink/prolink` supports passive discovery, player sharing, experimental RX3 USB Link Export and offline capture inspection. |
| macOS (Intel and Apple Silicon) | Same modes, in `Recordbox.app/Contents/Resources/extras/prolink/`. The helper follows the signing of the recordbox bundle. |
| Windows (x64 and Arm64) | `extras/prolink/prolink.exe` for wired discovery and sharing, plus `prolink-offline.exe` for local captures and USB export checks. |
| Homebrew source formula | Does not build the separate companion. A cask that installs the same public macOS app archive includes the same companion. |

The tools are separate processes, not linked into Recordbox, with no auto-start.

Right-click a drive under **Devices**, or open its **Sync Manager**, and choose
**Check USB export integrity…**. The checker uses that device directly without
needing to select it again. To check an unlisted local copy, use the same
command in **Preferences → DJ System → Others → PRO DJ LINK tools** and select
the export root. The standalone helper works on Windows, Linux and macOS. It checks classic
track and playlist references and validates analysis framing. Recordbox reports
the supported cue sections it can read in track-matched classic analysis files.
Missing, unreadable and not-checked sidecars are not counted as tracks without
cues.

The report lists the exact deck models and required catalog formats from
[AlphaTheta's USB compatibility table](https://alphatheta.com/en/information/important-notice-rekordbox-ver-7-3-0-automatically-sync-the-libraries-on-your-usb-storage-devices/).
The CDJ-3000 uses classic Device Library; the CDJ-3000X uses OneLibrary. The
two catalogs on a mixed drive may describe different tracks or cues. A model
not listed is unassessed, not declared incompatible. A format match does not
check the drive's filesystem, firmware, codec support, or actual playback.

OneLibrary detection alone does not check the catalog. If your
[optional pinned OneLibrary reader](USB-COMPATIBILITY.md#inspect-onelibrary-playlists)
is already installed, the checker also counts readable nonempty audio files
and tracks with readable cue rows for that catalog on a closed snapshot. It
does not use classic results as a substitute, match the two catalogs, or
verify how the deck renders a cue. The check does not alter or share the
export. Homebrew source installs without the companion do not provide it.

**Copy Summary** copies only formats, model names, status and counts. **Save
JSON…** keeps the helper's versioned fields and adds deck compatibility and
file evidence. The report goes to a new file you choose and never replaces an
existing file. Review it before sharing; helper findings may include
export-relative track paths.
Recordbox builds the companion from the pinned ProLink 0.8.4 release source.
Its directories include GPLv3 text, buildable source and vendored dependencies
for the bundled executables, including both Windows variants. Use the standalone
ProLink downloads to run the CLI directly or use its desktop interface. The Mac
downloads include a notarized CLI and a desktop app with a stapled ticket. Keep
the Mac online for the first standalone CLI check.
[ProLink 0.8.4 downloads](https://github.com/fantuz/prolink/releases/tag/v0.8.4)

Start with `prolink serve --help` (Windows: `prolink.exe serve --help`) in the companion directory. For a hardware trial, prepare a
disposable classic Device Library export containing only the tracks you intend to
expose. Connect only approved equipment on a physically isolated wired DJ network,
and select the wired interface explicitly with `--interface`. Legacy `serve` needs UDP 111 and
normally elevated privileges; do not change host-wide port policy, run Recordbox
with elevation or use the house/work network to work around that requirement.
Stop serving before reconnecting to another network. Never select a home folder,
main music library or USB with unrelated files.

With `serve` the deck sees a virtual **player's USB/SD**. The experimental
[RX3 computer source](#xdj-rx3-usb-link-export) uses a different command and ports.
The bundled build is checked with a synthetic loopback fixture and a package
smoke test; Recordbox does not claim physical compatibility for it. Upstream
reports a CDJ-2000NXS test on firmware 1.44. Keep other devices and firmware
unqualified until tested individually.

### Recordbox controls

Click **PRO DJ LINK** in the Export toolbar, or open the same console from
**Preferences → DJ System → Others → Open PRO DJ LINK tools…**. No deck
playback or Performance mode is needed for media sharing. Opening the console
does not scan or transmit, and closing it does not stop a running share.
On Linux, macOS or Windows choose **Find network adapters**, select the wired link-local adapter, then click
**Find decks (listen only)** for a five-second scan. On all bundled platforms,
**Inspect capture offline…** summarizes a local pcap/pcapng without sending
network traffic. These controls launch the bundled CLI with fixed arguments
outside the audio callback and never ask for elevation.

The Export toolbar console is separate from upstream's Performance
**LINK** placeholder (Ableton Link) and **LINK MONITOR** mixer headphone
preview setting. Neither is required to share a test export.

On **Linux, macOS or Windows**, **Choose Device Library export…** prepares a test
share from a small classic export. Use Device Sync Manager to export a test
playlist into a new empty folder. The panel displays the folder, track count,
playlist count, and selected Ethernet adapter before enabling **Start Sharing**.
The separate helper is given a private temporary copy of the catalog and only
its referenced tracks and available analysis/artwork (up to 128 tracks and 1 GiB).
It never receives the main library folder. **Stop Sharing** requests a clean
eject and stops the helper; if the helper stalls, it is terminated after a short
timeout. Recordbox also stops it on exit. Don’t run sharing on a normal home,
office, or venue network: the legacy source does not authenticate players.

Start with the default compatibility mode; the separate CDJ-3000 option is
experimental. When the tab says the helper is ready, press **LINK** on the
player, choose the virtual player's USB source, browse, load, play and seek.
These actions are deck-initiated; this feature does not send deck transport
commands. If the helper cannot bind UDP 111 with its current permissions, the
panel reports the startup failure. The GUI does not elevate the helper or
change any system port, firewall or network settings.

**Windows:** packaged builds use the wired helper’s adapter list for discovery
and sharing, so the exact same adapter is selected for both. It must be an
active physical Ethernet adapter with a 169.254.x.x/16 IPv4 address. No
automatic selection, Wi-Fi/VPN fallback, firewall change or elevation.
Local staging rejects network drives, junctions and other reparse points.
Windows uses a private stop marker for virtual player eject. Builds without the
wired helper keep native passive discovery only, with the verified
[Windows receive-interface allowlist][winsock-iflist]; no sharing fallback.

### XDJ-RX3 USB Link Export

This experimental source lets the RX3 request tracks from a small, read-only
snapshot. Playback and display rendering happen on the RX3. Live Recordbox
deck mirroring, edits to the computer collection and automatic library sharing
are outside this mode. This build still needs a physical RX3 test.

1. Connect one RX3 to the computer over the rear USB-B port. Check the
   [Link Export driver requirements and connection diagram](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=13).
   The audio driver and Link Export driver serve different purposes. The
   USB Ethernet adapter needs a link-local IPv4 address (`169.254.x.x/16`).
   Close other DJ software using the RX3 MIDI output or LINK ports.
2. Export a short playlist to an empty folder in classic Device Library format.
   In **PRO DJ LINK** find adapters, select the RX3 USB adapter and choose
   **XDJ-RX3 USB Link Export (experimental)** under **Share a test export**.
   Choose that folder and review the snapshot and adapter before starting.
   The same 128-track and 1 GiB limits apply. Use only a direct, trusted
   connection. A device name and IP address do not authenticate a peer.
3. After the helper reports ready, Recordbox temporarily reserves the RX3 MIDI
   output for activation. Lamp feedback on that port pauses. Check **SOURCE**
   on the RX3 for the computer, then browse, load and seek a track. A ready
   helper only confirms that the local services started. The helper waits up
   to 45 seconds for the first RX3 announcement. After that, eight seconds
   without another announcement ends the session. A late announcement
   cannot revive it. Reconnect the cable if necessary and start a new share.
4. Stop playback on the unit before **Stop Sharing**. Closing the console
   alone keeps the session running. Stopping or quitting ends MIDI activation
   and closes the helper's input pipe. Check that playback from a newly loaded
   track is no longer available and normal controller feedback returns.

The separate `link-export` process uses the computer portmapper on UDP 50111.
It serves the snapshot's catalog and listed audio to the joined RX3's IP address.
Stopping the session or losing the peer revokes both kinds of access. A deck
may still play buffered audio. See the
[RX3 guide](studies/XDJ-RX3.md#audio-routing-and-display-verification)
for the separate test of computer audio through the hardware mixer.

Native CI checks bundled executables and synthetic behavior. Compare actual
discovery, load/seek and eject times on the same physical deck and firmware
before claiming compatibility or performance parity.

### First run: find the decks before sharing anything

Select only the wired adapter on the isolated DJ network. Other link-local
interfaces may appear in the list. For virtual player sharing with `serve`
on Linux or macOS, UDP 111 must be available to the current user.
RX3 USB Link Export does not need that port.

1. Plug the computer's Ethernet adapter and the CDJs into the same small
   switch, with no uplink to the home, office or venue network. Use the
   players' LINK Ethernet ports, not their USB controller ports. See the
   manufacturer's [connection diagrams][connections].
2. Power up the decks and let them boot. On a dedicated network without a
   router assigning addresses, the decks normally choose IPv4 addresses
   beginning with `169.254`. If the dedicated Linux Ethernet adapter does
   not get an IPv4 address, select its **IPv4 link-local** mode; no address
   needs to be typed, and no Internet connection is required.
3. Click **Find network adapters**, choose the wired adapter, and click **Find
   decks (listen only)**. On Linux/macOS the CLI equivalents are `prolink interfaces`
   and `prolink devices --interface <wired-nic> --watch`. If the list stays
   empty, check the cable, the adapter choice and whether the computer's
   wired adapter has an IPv4 address on the same subnet. Repeat the passive
   scan before attempting to serve. Do not change Wi-Fi, router, firewall
   or system-wide port settings just to make discovery work.

### Test sharing with your own decks

Use a build that includes the sharing helper, and do the first trial away from
a live set. On an isolated wired switch, start with one player and a fresh
classic Device Library export of one small playlist, using tracks you can
share on that network. Check it in Recordbox or Library Workbench first; a
clean report checks file references, not actual deck playback.

1. In **PRO DJ LINK**, find decks without transmitting. Confirm that the
   intended player and Ethernet adapter are visible before doing anything else.
2. Pick the folder containing `PIONEER`. Review the displayed track and
   playlist counts. **Start Sharing** only when the counts and adapter match.
3. On the CDJ, open **LINK** and pick the virtual **USB** source. Check
   playlist order, load a track, hear it play on the deck, then seek near the
   start and near the end. Finding the source alone does not count as a pass.
4. If you have a second deck and a free player number, repeat the browse and
   load while the first is playing. Try an unplug/reconnect only in a separate
   idle test. Finish with **Stop Sharing** and check that the source disappears.
   Closing the console alone does not stop sharing.

Report the Recordbox build, OS, CDJ model and firmware, number of decks, and
which of **discovery / browse / load / audible playback / seek / reconnect /
eject** passed, failed or wasn’t tested. Include the exact error text and, if
useful, how long the last successful step took. Do not post tracks, library
databases, packet captures, or unredacted local paths, IP/MAC addresses or
screenshots with private metadata. For a controlled comparison, use the
[prolink deck qualification checklist](https://github.com/fantuz/prolink/blob/v0.5.0/docs/DECK-QUALIFICATION.md).

### Discovery and offline self-testing

On an isolated DJ LAN, `prolink devices --interface <wired-nic> --watch`
passively lists LINK peers and reports arrivals or departures. Without
`--announce`, `prolink status --interface <wired-nic> --watch` sees broadcast
tempo and beat phase. Track and master state may be unknown rather than absent.
This is Ethernet discovery, not USB HID/MIDI detection or automatic deck assignment.
Commands that announce or browse are not the passive scan.

Without hardware, `prolink pcap <capture-file>` reads a capture offline. To
test a load, open a terminal in the companion directory and run
`./prolink test-deck --demo --track 2` on Linux or macOS. In Windows
PowerShell, run `.\prolink.exe test-deck --demo --track 2`. The separate
`prolink-offline.exe` has no Test Deck command.

Look for `"mode":"loopback"`, `"demo":true` and the track **Night Bus** in
the JSON report. The full helper generates a short WAV in memory and reads
4,096 bytes each from its beginning, middle and end. This uses local sockets
without announcing a player on the LAN or opening a music library.

Test Deck rejects an explicit adapter. Only the selected recording is
available through the local file service during a load. Browsing alone
starts no file service. Keep test exports unchanged during a test.

Package CI checks those ranges, adapter refusal, a generated discovery
keep-alive and a read-only export report. RX3 sharing refuses to start
without an explicit adapter, including with Recordbox's supervision flag.
These checks leave physical playback and USB MIDI activation unverified.

## What to adapt from upstream

| Piece | Reference | Recordbox approach |
| --- | --- | --- |
| Catalog and browsing | [Cyanbox catalog](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/catalog.c) and [bounded message codec](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/dbmsg.c) | Build menu rows from the approved snapshot, preserve playlist order and repeats, and cap message sizes. Keep the catalog independent of sockets and of Recordbox's live database. |
| Audio delivery | [Cyanbox virtual tree](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/vtree.c) and [read-only file service](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/nfs.c) | Use an in-memory tree with snapshot-scoped handles, not direct access to the host filesystem. Begin with pre-generated 16-bit stereo PCM WAV, so browse, load and random reads can be checked without mixing in live transcoding. |
| Source discovery | [Cyanbox presence state machine](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/presence.c) | Reuse the split between state, clock and network I/O as a design. Validate wire behavior independently against public protocol documentation and authorized device observations, rather than transcribing behavior attributed to proprietary decompilation. |
| Repeatable testing | [Cyanbox LINK test layout](https://github.com/cyanreg/cyanbox/blob/5f54f5ab4c417997397796e9869269a074eb5554/src/link/meson.build), [rbxport][rbxport] and [usr-ein/prolink][rust-prolink] | Write original Rust fixtures for split messages, duplicate entries, non-ASCII names, stale handles, out-of-order reads and reconnects. Run the fake player on loopback before physical CDJ-3000 tests. Compare the 2000NXS legacy player-source workflow separately. |

The pinned Cyanbox C files above carry BSD-2-Clause headers. Do not import
the whole LINK library: its build also depends on Cyanbox's export and analysis
stack. If any BSD code is adapted, record upstream author, file and revision,
and retain the copyright notice, conditions and disclaimer in source and
binary distributions. Use the GPL projects as behavior and test references for any native code. The standalone
prolink distribution above does not change the native plan or its compatibility claims.

## Validation gates

| Gate | What counts as passing |
| --- | --- |
| Offline catalog | Generate synthetic audio and a small ordered playlist with a duplicate entry and non-ASCII title. Resolve exactly the approved tracks and their analysis. Refuse missing/changed media, unselected objects and references outside the snapshot. Repeat after restarting the prototype. No packets or listening sockets needed. |
| Authorized reference | On equipment you control, record model, firmware, operating system, connection layout and source label. First establish official player-to-player USB browsing; then establish official computer LINK Export separately. Use disposable tracks and do not collect or publish unrelated traffic. |
| Physical browse and load | On the same rig, select the prototype’s computer source, browse the selected playlist and load one known track with playback stopped. Check title, duration, expected cues/grid where implemented, then independently verify audible playback and seeking. A source icon or a successful metadata browse alone does not pass. |
| Physical reliability | Check reconnects, missing media, interrupted delivery and ending the sharing session. Verify the second deck cannot browse unselected material and that a disconnected source does not silently send the deck to another track. Observe any behavior of buffered playback separately from new requests. |
| Compatibility claims | Begin with a CDJ-3000 and record its exact firmware. Qualify CDJ-2000, CDJ-2000NXS, CDJ-2000NXS2 and CDJ-3000X separately before listing support. Do not assume support for both classic USB and OneLibrary just because one network source works. |

**Without the Linux companion:** use [USB export](USB-COMPATIBILITY.md) to prepare media
appropriate for the players, then use their documented player-to-player LINK
workflow. With no physical player available to qualify a computer source, keep
the sharing feature experimental and unpublished.

[nxs]: https://downloads.support.alphatheta.com/manuals/CDJ_2000NXS_DRI1052_manual.pdf#page=31
[connections]: https://downloads.support.alphatheta.com/manuals/dj-players/CDJ-3000X/html/en/000_CDJ-3000X_IM_01_EN_DRI1956-A_en/Connections_%28basic_styles%29/Connections_%28basic_styles%29.htm
[rekordbox]: https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=86
[exports]: https://djl-analysis.deepsymmetry.org/rekordbox-export-analysis/exports.html
[metadata]: https://djl-analysis.deepsymmetry.org/djl-analysis/track_metadata.html

[cyanbox]: https://github.com/cyanreg/cyanbox/blob/main/docs/LINK.md
[cyanbox-license]: https://github.com/cyanreg/cyanbox/blob/main/LICENSE.md
[rust-prolink]: https://github.com/usr-ein/prolink#readme
[rbxport]: https://rbxport.com/#link-export
[vynull]: https://github.com/vynulldev/vynull#readme
[emulators]: https://github.com/DeckVolve/emulators#readme

[winsock-iflist]: https://learn.microsoft.com/en-us/windows/win32/winsock/ipproto-ip-socket-options
