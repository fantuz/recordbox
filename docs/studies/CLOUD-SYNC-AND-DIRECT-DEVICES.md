# Cloud sync and direct devices: design draft

**Design draft.** Written on 3–4 December 2026 against 0.9.17. The library sync proposal is based on 0.10.12 and remains unimplemented. The direct-device notes reflect the 0.11.0 release and subsequent source changes.

## Summary

Build controller support first and library sync second, and make both event-driven. When nothing has changed, recordbox should read no library data.

- **Cloud sync** means syncing the recordbox library between one DJ's own computers through a folder that is already synced (Dropbox, Google Drive, OneDrive, Syncthing). Each computer appends small change files and reads the others'. The live database never leaves the computer. No recordbox server, no provider login, no AlphaTheta account.
- **Direct controllers** include Rmx HID and X1 USB. Physical Rmx feedback checks and CDJ input remain open.
- **Built-in and MIDI support** means closing the unsupported rows in factory maps. The three four-channel units are the gap: DDJ-1000 stands at 334 of 424 input rows and 281 of 376 output rows.
- **Why event-driven:** Rekordbox 7.3.0's sync agent was measured reading 188 MB of its library every 32 seconds with nothing changed. That is the behaviour this design exists to avoid.

PRO DJ LINK and DVS are in scope. They keep their own plans, and they share stable ids and snapshots with sync. Out of scope: video, lighting, Ableton Link, streaming, collaborative playlists and mobile.

## State of the repository on 12 December 2026

| Area | State |
| --- | --- |
| Version | v0.10.12 ([#188]) and v0.11.0 were released on 12 December. The latter includes this draft through [#216] and the [FX and reader fixes in #219](https://github.com/fantuz/recordbox/pull/219). |
| HID and direct USB | `hidapi` 2.6.7 is an optional dependency. Device features exist: `rmx-hid`, `cdj-hid-probe`, and `x1-usb` on `nusb`. See [#149], [#195] and [#196]. |
| MIDI coverage | The coverage table was regenerated for 0.9.20 ([#90]). 0.11.0 expands DDJ-FLX support ([#193]). DJM mixer profiles were added. |
| Cloud sync | Nothing built. [#200] proposes a location audit that overlaps the audio part. |
| Measurement | A comparison over a DJ session is filed as [#89]. |
| `master.db` speed | A separate line of work: [#187], [#197], [#198], [#199] and [#202]. |
| PRO DJ LINK and DVS | 0.10.9 added a console for an optional LINK companion tool ([#183]). Native LINK sharing is not implemented. DVS has an open investigation ([#147]). |

Three changes that ship in 0.11.0 touch this draft:

| Pull request | What it does | Effect on this draft |
| --- | --- | --- |
| [#191] | Analysis saves wait for a competing writer. It also adds a controller input check and a DVS signal check. | It sets the rule a sync writer must follow. Controller Setup gains a natural place for a direct-mode switch. |
| [#193] | Expands the DDJ-FLX presets from published MIDI addresses | It overlaps Phase 2. Start from it and do not repeat it. |
| [#196] | Rmx lamp probe, with the frame layout confirmed on hardware | It is the first step of the Rmx lamps in Phase 3. |

0.11.0 also carries two changes that do not affect this draft. [#202] adds the `rekordbox-db-helper` tool. [#213] documents what an XML import into rekordbox changes, in [LIBRARY-SYNC.md](../LIBRARY-SYNC.md).

## Evidence: what Rekordbox 7.3.0 does at rest

Rekordbox's cost at rest comes from one helper process re-reading the whole library on a timer. The main app reads no files while idle.

These numbers come from one running instance on 3 December 2026. The machine is a Ryzen 5 3500U with an NVMe SSD. The collection holds 39,278 tracks in a 330 MB `master.db`.

| What was measured | Result |
| --- | --- |
| Sync agent, library reads | About 188 MB of `master.db` every 32 seconds, as roughly 48,500 reads of 4 KB |
| Sync agent, per hour | About 21 GB read, with no library change in between |
| Sync agent, CPU | 6-8% of one core on average, and a full core for 1-2 seconds per pass |
| Sync agent, log | 48 identical cycles in a row: check status, send changes, wait 30 seconds |
| Main app to agent | One local request held open for about 20 seconds, then repeated |
| Main app, file reads at rest | 0 reads and 0 writes in 48 seconds |
| Main app, CPU at rest | 76% of one core, with two tracks loaded and stopped and the window covered |
| Main app, CPU with one deck playing | About 154% of one core |
| STEMS build for one 3:40 track | 4 min 46 s at 143-295% of one core, writing four 73.9 MB files |
| Device and socket calls | 250-310 per second, steady, targets not identified |

Three rules follow for recordbox:

1. **No timed full reads.** The 4 KB read size is the signature of a page-by-page database scan. A change counter answers the same question from one page.
2. **Cost must not grow with the library.** The agent's pass scales with database size. A 39,000-track library pays 188 MB per check.
3. **Rest must be cheap.** Rekordbox spends most of a core with nothing playing. recordbox idled at 0-4% of one core in the second measurement below, on a smaller library.

What these numbers do not show:

- **Old laptops were not measured.** On this SSD the repeated read is probably served from the file cache. On a hard disk or with little memory it becomes real disk work. That part is inference.
- **The off switch was tested on 4 December 2026.** With sync paused in Preferences > Cloud, the agent logged no sync cycles and made no pass over `master.db` in 4 minutes, and its CPU fell from 7-9% to about 1% of one core. The main app's idle CPU and its 230 calls per second did not change.
- **The 250-310 calls per second are unexplained.** Naming their targets needs an administrator trace.
- **recordbox was run once, on a smaller library.** Its figures are in the second measurement below and are indicative only.

### Second measurement: Rekordbox against recordbox

A second session on 4 December 2026 ran the same routine in both apps: cold start, two decks loaded and played, one track swapped, browsing, stop. recordbox 0.9.16 made no periodic reads and idled at 0-4% of one core. It played at about the same CPU cost as Rekordbox, and it read more at startup and at each track load. The full write-up is [#89].

| | Rekordbox 7.3.0, sync on | recordbox 0.9.16 |
| --- | --- | --- |
| Library | 39,278 tracks, `master.db` 330 MB | 1,470 tracks, `library.db` 658 MB |
| Cold start, reads | 471 MB by the main app, plus three agent passes of 189 MB | 643 MB in one burst, the whole `library.db` |
| Idle with empty decks, CPU | 28-33% of one core, plus about 7% for the agent | 0-4% |
| Idle, reads | About 189 MB every 30 s | None |
| Track load, reads | 72 MB and 52 MB for two WAV files | 229 MB and 214 MB: the MP3 plus its whole stems file |
| Playback, reads | 1.7-2.1 MB per 10 s per deck | None |
| Playback, CPU | About 45% with one deck when no background job runs; 150-300% for 6-8 minutes after two loads | About 45% |
| Session, CPU-seconds | 1,080 in 400 s | 214 in 601 s, cold start included |
| Session, read requests | 3,433 MB, of which 3,217 MB by the agent | 1,196 MB, of which 643 MB at startup |
| Session, written | 12.7 MB | 230.2 MB, one new stems file |
| Peak working set | 4.2 GB | 1.3 GB |
| TCP connections | One remote HTTPS, plus the local request to the agent | None |

What this adds to the design:

- **Through 0.9.19, startup read all of `library.db`.** The cause is one query in `reload_all()`: `SELECT track_id, preview FROM waves`. The `waves` table is 640 MB of the 658 MB file, and SQLite has to walk each 448 KB waveform blob to reach the 3 KB preview stored after it. [#90], merged on 4 December 2026 for 0.9.20, reads the previews from a table of their own: 8.4 MB at launch instead of 643 MB on this library. Before that, the same read repeated after every import and every removal from the collection. Sync must not add another full pass.
- **Stems files are 200-230 MB each and are read whole at track load.** A new separation writes one more. They need the same care as audio files in any sync design.
- **Online-only files download in full on first load.** Loading two placeholder WAV files in Rekordbox pulled about 105 MB over Wi-Fi.
- **The comparison is indicative.** One run per app, different libraries and file formats, and Rekordbox was still running during the recordbox run.

## Goals and non-goals

The work covers three requested areas, one rule that came out of the measurements, and two areas added back on 11 December 2026.

1. **Library sync between one DJ's own computers.** Edits made on one computer appear on the others: tags, ratings, cues, grids, playlists and history.
2. **HID controllers.** Devices that speak USB HID instead of MIDI can drive the decks and receive LED feedback.
3. **Deeper built-in and MIDI support.** Fewer unsupported rows in factory maps, starting with the four-channel units.
4. **Cheap at rest.** No library data is read when nothing has changed. The budgets are in [Performance budgets](#performance-budgets).
5. **PRO DJ LINK and DVS, by their own plans.** This draft records where they meet sync and controllers.

"Built-in" is read here as controllers with a profile that works when plugged in.

| Not in scope | Reason |
| --- | --- |
| Video, lighting, Ableton Link, streaming, collaborative playlists, mobile | Ruled out by the maintainer |
| Talking to AlphaTheta's Cloud Library Sync | It needs an AlphaTheta account and uses a private protocol |
| Provider logins or provider APIs | [LIBRARY-SYNC.md](../LIBRARY-SYNC.md) keeps cloud access "without a provider account login" |
| Hardware authentication handshakes | The header of [midi.rs](../../app/src/midi.rs) says controllers that need one stay unsupported |
| Controller screens on non-HID USB interfaces | Each device has its own protocol. CDJ displays over HID are a later stage of [#149] |
| Two people editing one library | Sync is for one person's computers |

## Cloud sync design

Each computer keeps its library local and trades small change files through a folder that is already synced. The live `library.db` never enters that folder.

```mermaid
flowchart LR
  subgraph A["Computer A"]
    AO["Outbox<br>local changes to send"]
    AL["library.db<br>stays on this computer"]
  end
  subgraph F["Synced folder"]
    FA["devices/A/log<br>only A writes here"]
    FB["devices/B/log<br>only B writes here"]
  end
  subgraph B["Computer B"]
    BL["library.db<br>stays on this computer"]
    BO["Outbox<br>local changes to send"]
  end
  AO -- writes --> FA
  FA -- reads --> BL
  BO -- writes --> FB
  FB -- reads --> AL
```

Each computer writes only its own files in the synced folder. A's outbox becomes A's log, and B applies it. The other direction is the same in reverse.

### Why the database stays out of the synced folder

Sync clients copy files while they are being written. SQLite in WAL mode keeps recent changes in side files. A copy taken mid-write can pair an old database with a newer side file. Two computers writing at once produce "conflicted copy" files. Either case can lose or corrupt the library.

### Folder layout

The DJ picks one folder inside Dropbox, Google Drive, OneDrive or Syncthing. recordbox creates a `recordbox-sync` folder there.

| Path | Holds | Written by |
| --- | --- | --- |
| `format.json` | Format version and library id | The first computer, once |
| `devices/<device-id>/device.json` | Computer name and platform | That computer only |
| `devices/<device-id>/log/000001...` | Change segments, never edited once closed | That computer only |
| `snapshots/<device-id>-<seq>` | A full library copy, used by a new computer to join | That computer only |

**Each computer writes only inside its own directory.** No file ever has two writers, so the sync client has nothing to conflict on. A segment is written under a temporary name and renamed when complete. A reader skips a segment that fails its checksum and tries again later. Snapshots are made with `VACUUM INTO`, as [backup.rs](../../app/src/backup.rs) already does.

### What gets synced

This split is a proposal to confirm against the schema in [db.rs](../../app/src/db.rs). The table names were read at 0.10.12.

| Tables | Synced | Why |
| --- | --- | --- |
| `tracks`, `cues`, `grids` | Yes | Edits and preparation work |
| `playlists`, `playlist_tracks`, `mytags`, `track_tags` | Yes | Library organisation |
| `histories`, `history_entries` | Yes | What was played, on any computer |
| `waves`, `wave_previews`, `peaks`, `vocals`, `rb_anlz` | No | Large or derived, and each computer can rebuild them |
| `settings`, `media_stamps`, `trash`, `desktop_db_timings` | No | Specific to one computer |
| `native_edit_baseline`, `match_enrichment`, `match_enrichment_sources`, `direct_file_imports`, `xml_extra`, `tag_list`, `track_matches`, `file_rating_history` | No, to confirm | Import and review bookkeeping; their purpose was not checked in detail |

Rows need an identity that is the same on every computer. Local row ids differ between computers. The proposal is a sync id column on tracks and playlists. On first join, a content fingerprint matches the same audio file across computers.

### Capturing changes

SQLite triggers copy every change into a `sync_outbox` table. Triggers catch every write path, including ones added later. `db.rs` already uses triggers this way to keep `wave_previews` in step with `waves`. SQLite's session extension is an alternative. It is unverified with the bundled SQLCipher build, and it keys changes by local row id.

### Merge rules

| Data | Rule |
| --- | --- |
| Track fields such as rating, comment and colour | Last writer wins, per field |
| Cues | Per cue, with delete markers |
| Beat grid | Whole grid per track, last writer wins |
| Playlist membership | Add and remove sets, with delete markers |
| Playlist order | Fractional position keys, so two reorders merge |
| History | Append-only union |

"Last" is decided by a hybrid logical clock. A wrong system clock on one computer then cannot win every conflict. Ties go to the device id. Delete markers are kept until every known computer has read past them. A `sync_cursor` table records the last applied sequence per computer, so applying a segment twice changes nothing.

### When sync runs

| Direction | Trigger | Cost when nothing changed |
| --- | --- | --- |
| Outbound | A local commit, debounced | One indexed query |
| Inbound | App start, window focus, "Sync now", or a folder notification | One directory listing |
| Inbound fallback | Every 600 seconds, only on volumes that send no notifications | One directory listing |

No file content is read unless a new segment exists. The 600-second fallback matches the interval [watch.rs](../../app/src/watch.rs) uses for watch folders. Inbound changes are not applied while a deck is playing. [jobs.rs](../../app/src/jobs.rs) already carries a `playback_active` flag for its background queue.

### Threads and safety

Sync runs on a background thread with its own SQLite connection. Each segment is applied in one transaction. The interface is told through a channel and refreshes. This must not add to [#65], where library database work runs on the interface thread. recordbox takes a backup through `backup.rs` before the first remote apply and before any format upgrade.

A sync apply is a second writer on `library.db`. In 0.11.0, ordinary interface writes could wait five seconds ([#125]), while analysis saves retried admission without blocking the interface ([#191]). The [current lock and retry rules](../ENGINEERING.md) give interface edits a shorter wait. Sync must keep each transaction short and yield to other writers.

### Audio files

Library sync carries metadata, and the sync client carries the audio. recordbox's part is to know where each file lives and whether it is on disk.

- **Paths.** Store each path as a named root plus a relative path. This generalises `MediaMapping` in [media.rs](../../app/src/rbimport/media.rs), which translates folders on import only.
- **Online-only files.** `is_online_only_metadata` in [cloud.rs](../../app/src/rbimport/discovery/cloud.rs) already detects placeholders on Windows and macOS. Use it for a cloud badge in the track list.
- **No accidental downloads.** Background analysis must skip placeholders. Reading one makes the provider download it.
- **Download.** An explicit action reads the file, which makes the provider fetch it.
- **Free up space.** Left to the provider's own menu in the first version.

Rekordbox's track menu has four Cloud Library Sync items. Their meaning is inferred from the labels, because the items were not clicked.

| Rekordbox menu item | recordbox equivalent |
| --- | --- |
| Upload tracks | Later: move the file into a synced root. Until then the file is moved by hand. |
| Move tracks to local storage | Later: the reverse move |
| Download tracks | The Download action |
| Delete tracks from local storage | "Free up space" in the provider's own menu |

### Alternatives considered

| Option | Verdict | Why |
| --- | --- | --- |
| `library.db` inside the synced folder | Rejected | Mid-write copies and conflicted copies can corrupt it |
| AlphaTheta Cloud Library Sync | Rejected | Account-gated, private protocol, and the measured cost above |
| Provider APIs | Rejected for now | Logins, tokens and separate code per provider |
| Own server or LAN peer-to-peer | Later, if wanted | Most work, and peer-to-peer needs both computers on together |
| Change files in a synced folder | Chosen | Works with any sync client and reads nothing at rest |

Segments are compressed with a codec already in `Cargo.lock`, which avoids a separate dependency review. Encrypting the folder contents is an open decision.

## Controller layer: one path for built-in, MIDI and HID

MIDI ports and direct USB devices already share one path, because a direct device speaks the MIDI packets of its own map. No separate control layer is needed.

```mermaid
flowchart LR
  MP["MIDI port<br>through midir"] --> DM["Device map<br>one map per device"]
  DD["Direct device<br>HID or vendor USB"] --> DW["Device worker<br>report to MIDI packet"]
  DW --> DM
  DM --> RA["Registry, Act<br>shared actions"]
  RA --> AE["Audio engine<br>Fast rows and jog"]
  RA --> UI["Interface thread<br>every message"]
  LS["LED state<br>deck snapshots"] --> OR["Output rows<br>of the same map"]
  OR --> OT["Output thread<br>bytes or a lamp frame"]
  OT --> MP
  OT --> DD
```

The shared mapping drives both readers. The Traktor X1 and original Rmx each have a device-specific lamp writer. See [Rmx feedback and qualification](HERCULES-MIDI.md#lamp-feedback-over-hid).

### What exists today

| File | What it does | Role for direct devices |
| --- | --- | --- |
| [midi_map.rs](../../app/src/midi_map.rs) | Turns a message into a value. Its header says "Nothing here touches a MIDI port or the app". | Unchanged. It receives the same packets. |
| [midi.rs](../../app/src/midi.rs) | Action registry (`Registry`, `Act`, `Func`), LED state (`Led`), the `Hub` and the thread model | `Hub` is the entry point for direct packets |
| [midi/ports.rs](../../app/src/midi/ports.rs) | Finds ports, retries and claims outputs. It never guesses between competing inputs. | A direct device registers itself in the hub instead |
| [midi/routing.rs](../../app/src/midi/routing.rs) | Jog platter with a hardware clock (`Platter`) and routing state | Unchanged |
| [midi/feedback.rs](../../app/src/midi/feedback.rs) | One LED `Codec` per device family | Not read for direct devices |
| [midi/rmx_hid.rs](../../app/src/midi/rmx_hid.rs) and [midi/x1_usb.rs](../../app/src/midi/x1_usb.rs) | One worker per direct device | The device-specific part |

The value type is neutral: `enum Val { On, Velocity, Abs, Needle, Raw, Rel, Jog }`. Direct devices reach it through the same map lookup as MIDI.

The thread model today, from the header of `midi.rs`:

1. The port callback only queues the message.
2. A worker per port looks the message up in the device's map.
3. Rows marked `Fast` and the jog wheel act on the audio engine from the worker at once.
4. Every message also goes to the interface thread.
5. An output thread per port sends LED messages one per `MidiOutInterval`, highest priority first.

### Proposed change

An earlier draft proposed a `ControlSource` trait and a wider address key. The code on `main` made both unnecessary, so the proposal shrinks to two items.

- **Share the worker lifecycle.** `rmx_hid.rs` and `x1_usb.rs` each implement request, open and retry, registration, cleanup and a probe. A third device is the time to extract that.
- **Keep the original reading.** The direct readers can pass an absolute position alongside a MIDI packet. A device with its own jog clock would still need a timestamp path.

Neither item changes behaviour for existing devices. Existing device tests must pass unchanged.

### Built-in and MIDI coverage

The figures come from [CONTROLLER-MAPPING-COVERAGE.md](CONTROLLER-MAPPING-COVERAGE.md), measured on PR #314 (30 Dec 2026). Not applicable rows are rows recordbox leaves unbound on purpose, because rekordbox assigns them no function or they set up the hardware; they are part of the declared count.

| Controller | Input rows supported | Output rows supported | Not applicable (in / out) | Rows missing |
| --- | --- | --- | --- | --- |
| DDJ-1000 | 370 of 424 (87%) | 317 of 376 (84%) | 33 / 28 | 52 |
| DDJ-800 | 373 of 421 (89%) | 307 of 364 (84%) | 30 / 28 | 47 |
| DDJ-FLX10 | 382 of 442 (86%) | 316 of 386 (82%) | 33 / 28 | 69 |

The remaining gaps of these three were mostly device preferences, microphone and booth settings, grid adjust and slide (since routed, [#321](https://github.com/fantuz/recordbox/issues/321)), and the Pad Editor permission lamps. XDJ-RX3 stands at 222 of 226 input rows, and OPUS-QUAD at 61 of 61.

- **Across the 70 files of a Rekordbox 7.3.0 installation** recordbox routes 11,605 of 12,961 input rows (89.5%) and 8,526 of 9,673 output rows (88.1%); 650 input and 504 output rows are not applicable. On 0.9.20 it was 10,457 (80.7%) and 7,388 (76.4%).
- **Rows named after a pad mode number were the largest gap** (2,632 of 4,836 unsupported rows). They now follow the Pad Editor's assignment on the DDJ-FLX10, DDJ-800, DDJ-1000, DDJ-XP1, DDJ-XP2, DJM-S7 and DJM-S11, which lifted the XP1, XP2, DJM-S7 and DJM-S11 files from under 50% to 85–89% of their input rows.
- **Next families, by number of files.** Hardware preference writes such as fader start (12 files) and the Velocity Sampler pressure rows (10). `GridAdjust` and `GridSlide` (13 files, [#321](https://github.com/fantuz/recordbox/issues/321)) and the track end warning lamp (10, [#322](https://github.com/fantuz/recordbox/issues/322)) are now routed; the counts have not been measured again.
- **Rekordbox ships no generic mapping.** All 70 files are for Pioneer DJ and AlphaTheta devices. Other controllers stay on MIDI Learn and on built-in profiles written from public MIDI documentation.

## HID and direct USB devices

recordbox already ships direct HID and USB input for two controllers. This section records how that code works and what is still missing.

### What is on `main`

| Device | Transport | Input | Lamps | How to turn it on |
| --- | --- | --- | --- | --- |
| Hercules DJ Console Rmx, original (`06f8:b101`) | HID through `hidapi` | Yes | Ten lamps on a qualified endpoint | `--rmx-hid` |
| Traktor Kontrol X1, first model (`17cc:2305`) | Vendor USB through `nusb` | Yes | Yes, 31 lamps | `--x1-usb`, with the WinUSB driver on Windows |
| Pioneer CDJ-2000, original (`08e4:014a`) | HID through `hidapi` | Capture only, outside the app | No | The separate `recordbox-cdj-hid-probe` program |

The code is in [rmx_hid.rs](../../app/src/midi/rmx_hid.rs), [x1_usb.rs](../../app/src/midi/x1_usb.rs) and [cdj_hid_probe.rs](../../app/src/cdj_hid_probe.rs). Every release archive includes the Rmx and X1 paths, according to [BUILD-AND-PACKAGING.md](../BUILD-AND-PACKAGING.md).

### How a direct device works

Each device speaks the MIDI packets of its own built-in map, so it reuses the action map, routing and feedback unchanged.

1. A worker thread per device opens the device. Since 0.11.0, absent-device retries wait 3, 6, 12, 24 and 48 seconds, then 60 seconds between attempts ([#203]). Opening the device resets the delay.
2. The first report is only a baseline. It cannot start playback or move a fader.
3. Each later report is compared with the previous one.
4. Each changed control becomes the MIDI packet of its row in the device's map.
5. The hub looks up the packet in that map. For absolute controls, the current readers pass the original position alongside the packet. The Rmx provides 8 bits and the X1 provides 12 bits on changes that pass its noise filter. Both use [the shared reader lifecycle](../../app/src/midi/direct_reader.rs).

Three details matter for cost and safety:

- **Reads block with a timeout.** The Rmx waits 250 ms when idle and 30 ms while a jog moves. The X1 loop waits at most 10 ms per pass, because it also paces the lamps.
- **Lamps are paced.** The X1 sends a lamp frame at most every 10 ms and merges updates while the endpoint is busy.
- **No double control.** While `--rmx-hid` is on, the Rmx's MIDI port is ignored.

### An earlier draft against the code

| Earlier draft proposed | State on `main` |
| --- | --- |
| Add `hidapi` in its own pull request | Done. It is pinned at 2.6.7 and optional, with a backend chosen per system. |
| A `ControlSource` trait and a transport tag on the address | Not needed. Devices send the MIDI packets of their own map. |
| A declarative profile file per device | Half done. The action map is a CSV profile. The report layout is Rust code per device. |
| A capture command and replay tests | Done per device: `--rmx-hid-probe`, `--x1-usb-probe`, and capture and replay in the CDJ probe. |
| LED feedback through the same path | Implemented for the X1 and Rmx. The Rmx falls back to input alone if lamp qualification fails. |
| Mixxx as a reference for facts only | Already the practice. The CDJ probe takes USB identifiers from Mixxx and no mapping logic. |

### What is still missing

| Gap | Tracked in | Next step |
| --- | --- | --- |
| Rmx lamps in normal use | [#195], with a probe in [#196] | Verify live feedback and reconnect on real hardware. The lamp worker owns a separate handle. |
| CDJ input inside the app | [#149] | Capture fixtures per player and firmware first, as the issue plans |
| CDJ display feedback | [#149] | After input, per model |
| X1 driver switching on Windows | [#100] | As the issue plans |
| Resolution | [#204] | Check the Rmx pitch response and X1 knob stability on hardware. |
| Jog timing | [#204], as a lower-priority point | Check before adding a device with its own clock. Today the Rmx stamps packets with host time. |
| Shared worker code | [#206] | Reuse thread startup, retry, logging, registration and cleanup when adding another device. Device identity, flags, probes and report formats are still local. |
| Turning direct mode on | [#205] | Offer it in Controller setup. Today it is a command-line switch. No setting exists in the code. |

### Per-platform notes

| Platform | Known from the repository |
| --- | --- |
| Windows | `hidapi` uses its `windows-native` backend. The X1 needs the WinUSB driver ([#100]). |
| macOS | `hidapi` uses `macos-shared-device`. The ten-lamp probe passed on Intel macOS 14.4.1 ([#196]). |
| Linux | `hidapi` uses `linux-native-basic-udev`. Device permissions were not checked here. |

### Limits that stay

- **No authentication handshakes.** This is unchanged from [Goals and non-goals](#goals-and-non-goals).
- **Models are added one at a time.** [CDJ-2000-HID-PROBE.md](../CDJ-2000-HID-PROBE.md) says not to infer support for other models from one capture.
- **Ported profiles carry their own licence.** [CONTROLLER-LIBRARY.md](../CONTROLLER-LIBRARY.md) marks them GPL-2.0-or-later.

## PRO DJ LINK and DVS

Both are in scope. Each already has its own plan in the repository, so this section records only where they meet this draft.

### What exists on `main`

| Area | State on 11 December 2026 | Source |
| --- | --- | --- |
| LINK console | In the app since 0.10.9. It drives an optional companion tool from the Export toolbar. | [#183] |
| `prolink` companion | A separate GPLv3 program in the release archives. A deck sees it as another player's USB or SD. It is not certified on physical players. | [PRO-DJ-LINK-LIBRARY.md](../PRO-DJ-LINK-LIBRARY.md) |
| Native computer source | Design only. recordbox does not advertise a shared library over Ethernet. | [PRO-DJ-LINK-LIBRARY.md](../PRO-DJ-LINK-LIBRARY.md) |
| LINK tempo follower | Experimental and off by default. It listens on UDP port 50001 and sends nothing. | [PRO-DJ-LINK-TEMPO.md](../PRO-DJ-LINK-TEMPO.md) |
| DVS | No live decoding. A signal check is in 0.11.0, and the first milestone is deferred. | [#147], [#191] |

### Where they meet this draft

- **Stable ids and snapshots are shared work.** The LINK design exports an immutable snapshot with opaque stable track ids. Sync needs the same two things. Build them once, in Phase 4.
- **Nothing listens by default.** The LINK docs keep every socket opt-in, and sync opens no socket at all. The rest budget depends on both staying that way.
- **Online-only audio needs one guard.** A LINK share or a USB export must not download cloud placeholders by surprise. The guard proposed for sync should cover them too.
- **DVS is a control input that arrives as audio.** A timecode signal gives one deck its direction and speed. It does not fit the MIDI-packet bridge that direct devices use, so its path to the deck is a separate design.
- **Loss of signal must stop motion cleanly.** [#147] requires this for DVS. Direct devices are released from the hub on unplug, and [#149] asks that held controls be released then.

### What stays with their own plans

- **Native LINK source.** It follows the validation gates in `PRO-DJ-LINK-LIBRARY.md`, starting with one physical CDJ-3000.
- **DVS decoding.** It follows the first milestone in [#147]: one timecode format, one deck, relative mode.

## Performance budgets

Each budget is stated so that the method used on Rekordbox, or a test, can check it.

| Budget | Target for recordbox | Rekordbox 7.3.0, measured | How to check |
| --- | --- | --- | --- |
| Library bytes read at rest, nothing changed | 0 | 188 MB every 32 seconds | I/O counters over a quiet window |
| Cost of one sync check | One indexed query, plus at most one directory listing | A scan of the whole library | Test that counts queries |
| Cost of applying remote changes | Grows with the number of changes, not with library size | Not measured | Test with a small and a large library |
| Sync during playback | No inbound apply while a deck plays | Not measured | Test on the `playback_active` gate |
| Direct-device reader, device silent | No wakeups except the read timeout. Today that is 250 ms on the Rmx, and the X1 loop wakes every 10 ms. | Not applicable | Wakeup count in a test |
| LED output rate | Capped like `MidiOutInterval` | Not measured | Replay test |
| CPU at rest | No more than the 0-4% of one core measured in 0.9.16 | 28-33% with empty decks, and 76% with two stopped tracks | The same counters, on a full-size library |

Three ways of checking cover the table:

- **The Rekordbox method.** Sample the process I/O counters and CPU time over a quiet window. The counters split reads, writes and other calls. Keep the script under `docs/studies`.
- **Logic in CI.** Merge rules, the outbox and HID replay run as tests on GitHub.
- **Idle I/O by hand.** The idle measurement needs a real machine and a real library. It is run manually, and its result is recorded in the docs.

## Delivery plan

Controllers come first and sync last, in five phases and about nine pull requests.

| Phase | Pull requests | What merges | How it is verified |
| --- | --- | --- | --- |
| 0. Baseline | 1 | Idle I/O script, recordbox's own baseline at rest, and the README roadmap sentence. The coverage table dates from 0.9.20 and needs only a refresh. | Script output recorded in the docs |
| 1. Direct-device groundwork | 1 | A setting that turns direct mode on ([#205]). No new device. | Check startup and reconnect with the setting on and off |
| 2. Built-in and MIDI coverage | 1-2 | Unsupported rows grouped by function family, starting with the pad mode rows. [#193] already expands the DDJ-FLX presets in 0.11.0. | Coverage tool, before and after |
| 3. HID and direct USB | 2 | First Rmx lamps ([#195]). Then CDJ-2000 input from captured fixtures ([#149]), reusing the shared worker code ([#206]). | Device tests in CI, then a session on each device |
| 4. Sync | 3 | First schema, outbox triggers, clock and merge engine, with no file I/O. Then folder transport, snapshots, joining, background thread and a preferences panel. Then audio roots, cloud badge, Download action and placeholder guard. | Merge tests in CI, then two real computers |

Two reasons set this order:

- **Controller setup can ship independently.** The reader already backs off when a controller is missing.
- **Sync changes the schema and carries the data-loss risk.** It also touches [#65]. It gets the most testing and lands last.

PRO DJ LINK and DVS keep their own plans and are not phases here. They share one piece with Phase 4: stable ids and snapshots.

Phase 0's README change is done: the project scope, now in the [user guide](../USER-GUIDE.md#project-scope), points to this design instead of calling Dropbox and Google Drive "possible future options".

Pull request size is a choice. [CONTRIBUTING.md](../../CONTRIBUTING.md) asks for small reviewable changes. The pull requests can also be grouped into one per phase.

Every pull request updates the docs it makes stale. Builds and tests run on GitHub CI.

## Open decisions for the maintainer

Nine decisions are open, and none of them blocks Phases 0 and 1. Decisions 2 and 3 gate Phases 2 and 3. Decision 1 gates Phase 4.

| # | Decision | Recommendation | Why it matters |
| --- | --- | --- | --- |
| 1 | Sync transport: a synced folder, or provider logins | Synced folder | It fixes the whole sync design and keeps accounts out |
| 2 | What "built-in" covers | Profiles that work when plugged in | It sets the scope of Phase 2 |
| 3 | Next direct device | The CDJ-2000, as [#149] plans | It needs captured fixtures per player and firmware |
| 4 | Conflict policy | Last writer wins, plus a Sync history view | Silent merges need a way to see what happened |
| 5 | Audio: is Download enough | Download only in the first version | "Free up space" differs per platform and provider |
| 6 | Which analysis results sync | Cues and grids yes. Waveforms, peaks and stems no. | Stems are 200-230 MB per track in recordbox, and waveforms fill most of the library file |
| 7 | Encrypt the sync folder contents | Off by default, with an optional passphrase | The folder sits on a third-party service |
| 8 | AlphaTheta `master.db` import and write-back | Stays per computer | Mixing it into sync adds a second source of conflicts |
| 9 | Pull request size | One per phase | It trades review size against merge count |

[#65]: https://github.com/fantuz/recordbox/issues/65
[#89]: https://github.com/fantuz/recordbox/issues/89
[#90]: https://github.com/fantuz/recordbox/pull/90
[#100]: https://github.com/fantuz/recordbox/issues/100
[#125]: https://github.com/fantuz/recordbox/issues/125
[#147]: https://github.com/fantuz/recordbox/issues/147
[#149]: https://github.com/fantuz/recordbox/issues/149
[#183]: https://github.com/fantuz/recordbox/pull/183
[#187]: https://github.com/fantuz/recordbox/issues/187
[#188]: https://github.com/fantuz/recordbox/pull/188
[#191]: https://github.com/fantuz/recordbox/pull/191
[#193]: https://github.com/fantuz/recordbox/pull/193
[#195]: https://github.com/fantuz/recordbox/issues/195
[#196]: https://github.com/fantuz/recordbox/pull/196
[#197]: https://github.com/fantuz/recordbox/issues/197
[#198]: https://github.com/fantuz/recordbox/issues/198
[#199]: https://github.com/fantuz/recordbox/issues/199
[#200]: https://github.com/fantuz/recordbox/issues/200
[#202]: https://github.com/fantuz/recordbox/pull/202
[#203]: https://github.com/fantuz/recordbox/issues/203
[#204]: https://github.com/fantuz/recordbox/issues/204
[#205]: https://github.com/fantuz/recordbox/issues/205
[#206]: https://github.com/fantuz/recordbox/issues/206
[#213]: https://github.com/fantuz/recordbox/pull/213
[#216]: https://github.com/fantuz/recordbox/pull/216
