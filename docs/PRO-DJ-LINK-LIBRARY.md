# PRO DJ LINK library sharing: scope and qualification

**Status: design only.** Recordbox does not advertise a shared library over Ethernet.
The [offline replay tool](../tools/pro-dj-link/README.md), USB MIDI and Mix Point Link
do not let a hardware player browse or load tracks from the computer. No tests in this
guide certify network playback on a physical player.

## Two different source roles

| What you want | How official gear does it | Recordbox today |
| --- | --- | --- |
| Browse a USB drive plugged into another player | Export to compatible media, plug it into one player, and select that player’s LINK source on the other. The source player serves its attached media. | [Device Sync Manager](USB-COMPATIBILITY.md) writes a classic Device Library to a physical drive. The players, not Recordbox, handle Ethernet sharing. Choose the catalog supported by your specific models and firmware; Recordbox does not write OneLibrary. |
| Browse and load from a computer without moving a USB drive | The computer running AlphaTheta rekordbox appears as a LINK Export source. On CDJ-2000NXS, the computer and another player’s media have different source buttons; newer models may show a graphical Source screen. | Not implemented. This is the missing computer-source role, not an extension of the tempo follower. |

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

## Validation gates

| Gate | What counts as passing |
| --- | --- |
| Offline catalog | Generate synthetic audio and a small ordered playlist with a duplicate entry and non-ASCII title. Resolve exactly the approved tracks and their analysis. Refuse missing/changed media, unselected objects and references outside the snapshot. Repeat after restarting the prototype. No packets or listening sockets needed. |
| Authorized reference | On equipment you control, record model, firmware, operating system, connection layout and source label. First establish official player-to-player USB browsing; then establish official computer LINK Export separately. Use disposable tracks and do not collect or publish unrelated traffic. |
| Physical browse and load | On the same rig, select the prototype’s computer source, browse the selected playlist and load one known track with playback stopped. Check title, duration, expected cues/grid where implemented, then independently verify audible playback and seeking. A source icon or a successful metadata browse alone does not pass. |
| Physical reliability | Check reconnects, missing media, interrupted delivery and ending the sharing session. Verify the second deck cannot browse unselected material and that a disconnected source does not silently send the deck to another track. Observe any behavior of buffered playback separately from new requests. |
| Compatibility claims | Begin with a CDJ-3000 and record its exact firmware. Qualify CDJ-2000, CDJ-2000NXS, CDJ-2000NXS2 and CDJ-3000X separately before listing support. Do not assume support for both classic USB and OneLibrary just because one network source works. |

**Current workaround:** use [USB export](USB-COMPATIBILITY.md) to prepare media
appropriate for the players, then use their documented player-to-player LINK
workflow. With no physical player available to qualify a computer source, keep
the sharing feature experimental and unpublished.

[nxs]: https://downloads.support.alphatheta.com/manuals/CDJ_2000NXS_DRI1052_manual.pdf#page=31
[connections]: https://downloads.support.alphatheta.com/manuals/dj-players/CDJ-3000X/html/en/000_CDJ-3000X_IM_01_EN_DRI1956-A_en/Connections_%28basic_styles%29/Connections_%28basic_styles%29.htm
[rekordbox]: https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=86
[exports]: https://djl-analysis.deepsymmetry.org/rekordbox-export-analysis/exports.html
[metadata]: https://djl-analysis.deepsymmetry.org/djl-analysis/track_metadata.html
