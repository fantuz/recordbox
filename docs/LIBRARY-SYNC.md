# Sync the desktop rekordbox library

Open the two arrows at the bottom left of the collection browser or choose **File → Review desktop library sync…**. Check both paths and choose one of the two directions.

| Direction | Source | Destination |
| --- | --- | --- |
| **Import · AlphaTheta Rekordbox → recordbox** | A snapshot of the selected AlphaTheta desktop `master.db` | The active recordbox `library.db` |
| **Write back · recordbox → AlphaTheta Rekordbox** | Selected edits in the active recordbox collection | The installed AlphaTheta desktop library and any analysis files included in the review |

**Before importing a collection**, finish any Undo or Redo you want to keep. A successful XML or desktop collection import clears prior edit history, including changes to unrelated tracks. This prevents an older track or cue snapshot from overwriting imported fields. Loaded decks refresh their cues and grids after the import. If the library changed but the refresh failed, reload or reopen the collection before editing. Check the saved result before repeating the import.

The footer identifies the active **recordbox** collection. For example, `%APPDATA%\Recordbox\library.db` is the destination on a typical Windows installation. **File → Show Library Folder** opens its directory. The import review shows the **AlphaTheta Rekordbox** source separately. Standard source paths include `%APPDATA%\Pioneer\rekordbox\master.db` on Windows and `~/Library/Pioneer/rekordbox/master.db` on macOS.

## Import into recordbox

Choose **Import · AlphaTheta Rekordbox → recordbox** and check **Read from**. On Windows and macOS, recordbox checks the Pioneer and AlphaTheta profiles. It reads the Agent’s configured location, then the versioned desktop settings and standard database locations. A relocated collection may use its own analysis folder. If settings disagree or a configured drive is unavailable, review the candidates or use **Choose master.db…**. Select the database used by the AlphaTheta installation you want to import.

The chooser can also suggest local copies in known Dropbox or Google Drive layouts, including custom folders registered for the current Windows user. It checks common layouts across accounts first and reports when it reaches its search limit. Cloud copies require an explicit selection. Make the database, its current write-ahead log and the music available offline before importing. Use **Choose master.db…** for a custom backup folder or a copy missing from the list. These source choices draw on the desktop discovery work in Library Workbench. [Library Workbench](https://github.com/fantuz/rekordbox-migration-helper) · [recordbox source discovery](../app/src/rbimport/discovery.rs)

If your music moved, enable **Map a music folder for this import**. For example, enter the saved folder `D:\DJ\Music` and choose its local counterpart `/Users/dj/Music`. recordbox first tries the recorded path, then looks under the chosen folder using the same relative path. The mapping applies to this import. It changes where recordbox looks for audio and gives those remapped tracks no native write-back association. When the collection records a file size, the mapped file must match it. The import result shows up to three unavailable recorded paths so you can choose the right folder. These examples stay in the review on this computer.

For a recording on a Windows network share, enter a folder below the share root, such as `\\NAS\Music\Straße`, and choose a **local** destination. Both slash styles work. Recordbox compares complete folder names and preserves case below the share. It keeps `Straße` and `STRASSE` distinct. If several files match during **Relocate Missing Files**, the exact recorded path takes priority after ownership and size checks. Ambiguous matches and existing duplicate rows stay available for manual review.

Choose **Import into recordbox** and read the result in the review. A source with zero active tracks can indicate a different or empty AlphaTheta profile. If there are active records but no accessible audio, check the music drive, offline cloud availability and the saved folder prefix. An import with no eligible tracks stops before replacing managed playlists, histories or local edits. [Desktop reader](../app/src/rbimport.rs) · [Collection merge](../app/src/rbimport/merge.rs)

| What Recordbox touches | What happens |
| --- | --- |
| Desktop `master.db` and its write-ahead log | Recordbox takes a temporary private snapshot. A nonempty rollback journal requires closing rekordbox and retrying. It opens the copy read-only with SQLCipher and checks database integrity and the expected schema before importing. |
| The source analysis folder (normally `share`) and referenced audio | Recordbox can read beat-grid files, check artwork and file paths, and read audio tags or embedded artwork to fill missing details. Only source tracks whose audio resolves to a locally available file qualify. |
| Recordbox’s data folder | The snapshot is staged here. Confirming sync commits tracks, cues, grids, My Tags, imported playlists and sync state together in Recordbox’s collection. A database write failure rolls back the merge. Reading embedded artwork can also create a local artwork cache entry. |
| USB devices and cloud accounts | Device exports have their own Sync Manager. Desktop discovery uses local folders and cloud-client metadata, without a provider account login. It skips files the operating system marks as online-only. |

For controlled import testing, launch Recordbox with the environment variable `PREPDECK_IMPORT_INTEGRITY_CACHE_MIB=32`. It suggests a 32 MiB page cache for the full integrity check on the private snapshot connection only. Leave the variable unset for normal use. This is not a memory ceiling and does not change the live AlphaTheta database, import writes, or the default check.

### Check library health and file locations

Choose **Check library health and file locations** under **Import**. This runs separately from import and is available with Library Protection enabled. Recordbox validates a private snapshot of the selected database and its write-ahead log and removes the copy before checking audio locations. The live library is never opened, locked or written.

The panel shows the database file size, free pages, `quick_check` result and time, SQLCipher settings and planner statistics. Statistics are reported as a fact, never as a problem, and the panel does not suggest optimizing. It also shows Cloud Library Sync bookkeeping, recorded devices, entries per owning device and service, sync tombstones and three analysis counts.

**File locations** puts every active entry in one class: present here, relocatable, missing here, another computer's entry, unverified, cloud twin, cloud with a local copy here, cloud only, or rekordbox demo content. Sampler slots and captures, shared paths and online-only placeholders are flagged. Filter the list by class or text and export the entries shown as CSV or JSON. To find moved files, the audit uses this import's music folder mapping, folders you add under **Also look under these folders** (a whole drive such as `D:` is allowed there) and the other local drives or volumes. A move suggestion rests on the relative path and the recorded size only, so it is advice, not proof; another computer's entry is never suggested as moved. It reads file metadata only and never moves files, deletes entries, rewrites paths or changes rekordbox's cloud entries. [Classes, path rules and export format](LIBRARY-HEALTH.md)

For a missing local file, add an explicit folder rule and run the check again.
**Review remapped paths in Write back…** opens a separate selection for the
verified installed library. A confirmed relocation always retains a verified
backup, even when the backup option for metadata edits is off. See the
[location review and its limits](LIBRARY-HEALTH.md#review-a-local-relocation).

The [database helper guide](REKORDBOX-DB-HELPER.md) describes maintenance and recovery outside Recordbox.

### What happens to existing Recordbox work?

- **Tracks** are matched by the audio path used in recordbox, including the new local path when you map a music folder. Recordbox remembers the source content ID and a fingerprint of source changes. New local tracks are added. A changed source track can replace local metadata, except for an accepted file rating that still matches the local choice. An unchanged source generally preserves local edits, while absent cues or a missing grid can be filled in. A path previously removed from Recordbox is skipped.
- **Cues and grids** on a changed track can be replaced by source values. An empty source cue list preserves existing cues. A locked local grid keeps its tempo and timing. Changes to source My Tag assignments can update tags in Recordbox.
- **Playlists and histories** are rebuilt in the imported `rekordbox` folder on each sync. Local edits inside that mirror can be lost. Create your own playlists outside it. Unsupported intelligent-playlist rules are skipped.
- **Analysis** is a separate preference. Adding tracks can queue automatic analysis of locally available tracks that still need it.

For a first test, check the displayed destination and use **File → Library → Backup Library** if it contains work you want to keep. Startup sync is opt-in. To enable it, use **Preferences → Advanced → Others → Import the installed AlphaTheta Rekordbox library at startup**. Close AlphaTheta Rekordbox before taking a snapshot of a busy library. [Desktop reader](../app/src/rbimport.rs) · [Collection merge](../app/src/rbimport/merge.rs) · [Recordbox backup and restore](../app/src/backup.rs)

To try a full import in a fresh Recordbox collection on Windows, open a new PowerShell window in the extracted application folder and run the following. The destination shown in the review should be under the new test directory. Close that PowerShell window after the test to discard the environment override.

```powershell
$env:PREPDECK_DATA = Join-Path $env:TEMP ("Recordbox-test-" + [guid]::NewGuid())
.\recordbox.exe
```

On Linux, run `PREPDECK_DATA="$(mktemp -d)" ./recordbox`. Both examples keep the test Recordbox collection in the temporary folder after Recordbox exits. **The override changes the Recordbox data folder only.** For a write-back test, use an operating-system account with a disposable AlphaTheta desktop library and check the `master.db` path in the chooser.

## Import stars from audio files

Select up to 50 existing collection tracks and choose **Track → Review file ratings…** (also in the track context menu). The review shows the existing Recordbox rating, proposed stars, and the source field and numeric value. Nothing is selected automatically. **Select unrated only** fills gaps without marking tracks that already have stars. For a disagreement, check the individual track only if you want to replace its recorded rating.

The reader supports conventional OneTagger ratings: the ID3 POPM owner `no@email` in MP3, WAV and AIFF; Vorbis `RATING` in FLAC, Ogg Vorbis and Opus; and MP4 `rate` in M4A/MP4. It treats nonstandard scales and disagreeing values as unknown. Ratings from other POPM owners are not silently used; the Windows Media Player compatibility mirror is not used. No rating, an unreadable file, and zero cannot erase a library rating. Online-only, linked and redirected files are not opened by this review.

**Apply to Recordbox** rereads the chosen files and checks that the track, path and previous rating still match. The new stars and the old rating, source and raw value are saved together in the local collection. **Edit → Undo** can restore a prior rating in the current session; the local history retains the import record. Closing the review without applying does not save ratings. **Reload Tag** continues to keep existing library stars.

This import never modifies audio or AlphaTheta's database. To send the accepted stars to AlphaTheta, import that desktop library first to establish the native track association, then use the separate write-back review below. A rating accepted before a matching native baseline remains local-only; a later import does not create agreement where the ratings differ. Reimporting desktop metadata preserves an accepted file rating while it still matches the local choice. If the native rating changed independently, the write-back review shows the disagreement rather than overwriting it. Try the round trip with a disposable AlphaTheta profile first.

## Write reviewed changes to AlphaTheta Rekordbox

The write-back pilot targets the verified standard desktop library and its standard analysis folder, with a recognized native schema. A custom database or analysis folder, a manually chosen backup and a cloud copy are import sources. An unexpected SQL trigger on a table that would be edited blocks the write because it could change additional records. Start with a disposable AlphaTheta profile on the rekordbox version you use. Native application acceptance requires reopening that library in AlphaTheta Rekordbox and checking the selected tracks there.

1. Import from that desktop library to establish a baseline, then edit the tracks in recordbox. The comparison uses saved values, so changes made by Auto Analysis can also appear for review. An older Recordbox collection needs an import with the pilot before edits can be attributed to that native library.
2. Choose **Write back · recordbox → AlphaTheta Rekordbox** and preview the changes. The comparison needs an unambiguous track in the same native library and a saved baseline. For example, if both libraries had two stars at import and you set four in recordbox, the proposed rating is four. If AlphaTheta Rekordbox now has five, the conflict is skipped. If both already show four, there is nothing to apply.

   Drag the divider below the library paths to give the table more height, or drag a column edge to give a field more width. Choose 20, 50, or 100 **Items per page**. The counts show how many changes are eligible or blocked. Clear **Show blocked changes** to work through eligible edits, and turn it back on to inspect the reasons. The filter keeps your local edits and your current selection. **Select eligible on this page** adds the eligible edits and their required BPM or beat-grid partners to your selection. You can change pages and page sizes while keeping those selections.

3. Select eligible edits, choose **Review selected changes**, and check the target path and count. Read the **Write-back preflight** (described below). Open **Recorded devices and sync progress** for the snapshot’s device list, last sync time and update counters where available. The preview shows each entry’s device and originating database when recorded. Check **Selected track owners** for entries created elsewhere.

   Quit rekordbox and its background agent before confirming. Use a dedicated local profile for testing. Recordbox reads only `lastSyncTime`, `lastUpdateCount` and `localUpdateCount` from `agentRegistry`; the same table holds a sync credential, which is never read.
4. **Keep a recovery backup before applying changes** starts checked for each preview. With it checked, choose **Back up and apply**. recordbox rechecks the review under a SQLite writer lock and saves a verified encrypted copy including committed write-ahead log data. The copy gets its own random salt and is verified by opening it again with rekordbox's passphrase, independently of the connection that wrote it. The result shows its folder under `native-recovery` beside the active recordbox `library.db`. Keep this whole folder together.
5. To skip this copy for one operation, clear the checkbox and read the warning before choosing **Apply without keeping a backup**. Undoing a completed write-back then requires your own earlier backup. For a database-only edit, recordbox uses the SQLite transaction. A beat-grid edit also stages the affected analysis files and records the database state so an interrupted operation can be recovered. Successful completion removes that temporary staging.

### Write-back preflight

Before anything is written, Recordbox reads what `master.db` records about other computers and Cloud Library Sync. It reads the private snapshot for the review, then reads the library again under the writer lock, before the recovery copy. The checks only read. They can hold a write; they never make an edit eligible. The rules come from measurements on rekordbox 7.3.0 for Windows ([#212](https://github.com/fantuz/recordbox/issues/212)).

| Finding | What happens |
| --- | --- |
| Duplicate or malformed progress records for `lastUpdateCount`, `localUpdateCount` or `lastSyncTime` | **Held.** Library health reports unknown progress. |
| A recorded sync time or counter changes after confirmation | **Held.** Compare again to review the latest time and both counters. |
| Rows whose `usn` is above `lastUpdateCount` (tombstones included): changes that have not reached Cloud Library Sync | **Held.** Open AlphaTheta Rekordbox on this computer, let sync finish, quit it and its agent, then compare again. |
| The library records sync (`lastSyncTime`, `lastUpdateCount`, any row with a `usn`, or any Dropbox cloud entry: `ServiceID` 2 or a `/contents_` path) but `lastUpdateCount` cannot be read | **Held.** |
| A selected track, or its cue rows, changed after `lastSyncTime`: a local change not yet uploaded, an earlier Recordbox write-back included | **Held for that track** until rekordbox has synced again, or until you tick *Cloud Library Sync is no longer used for this library on any computer* (see below). A timestamp that cannot be compared counts as changed. |
| A row's `rb_local_usn` is above `localUpdateCount` | **Held.** A new change could reuse a change number. |
| More than one device in `djmdDevice`, any recorded sync, selected entries owned by another device or created in another database, a track owner or library identity (`djmdProperty`) that Recordbox cannot read, or entries with another service (a `ServiceID` other than 0 or 2, or a `CloudID`, as streaming tracks may have) | **Confirm first.** Tick *AlphaTheta Rekordbox is closed, or Cloud Library Sync is paused, on every other computer that uses this library*. Apply stays unavailable until you do. When the write starts, the findings for the selected tracks must all have been in the review: a new device, newly recorded sync or another track owned elsewhere stops the write and asks you to compare again. |
| A local entry whose path is also a cloud entry’s original path (a cloud twin) | **Held for that track.** A deck on the computer with the file opens the local entry, other computers open the cloud entry, and XML imports update the older one ([#211](https://github.com/fantuz/recordbox/issues/211)). Cloud entries themselves are never written. |
| A synced library (any recorded sync above) and a cue edit that creates cue rows: a new cue, or a changed memory cue, which is removed and created again | **Held for that track.** See [synced libraries](#cues-in-a-synced-library). |
| Nothing of the above | Ready. Quit rekordbox and its agent on this computer as usual. |

Write-back recognizes equivalent Windows paths and cloud entries with provider-relative paths. On volumes that may ignore case, it also holds ambiguous paths differing only by letter case. The location report preserves POSIX case. These checks leave the stored paths intact.

The linked-computer confirmation covers each reviewed track and its recorded owner. A change from one foreign owner to another requires a fresh review. A missing value in a recorded ownership column, or multiple `djmdProperty` identities, also asks for confirmation. Recordbox reads only `lastSyncTime`, `lastUpdateCount` and `localUpdateCount` from `agentRegistry`.

A `CueUpdated` bump alone and empty text becoming NULL do not propose cue edits. Rekordbox can swap key labels when loading a track. If both native rows still identify the imported key (for example Bm and 10A), a local key edit can be reviewed without a false conflict. A different pitch or a change to the reviewed native key IDs before applying still stops that edit.

The "changed after `lastSyncTime`" rule is a heuristic, chosen to fail safe. It assumes that rekordbox writes `updated_at` and `lastSyncTime` as true UTC; both carry `+00:00` in the public catalogs. The public rekordbox 6 catalog shows its limits: its sync counters agree (`lastUpdateCount` 105 is its highest `usn`, last sync 2022-04-09 21:38:32 UTC), yet two `djmdPlaylist` rows have an `updated_at` after that sync, and its `djmdContent` rows have no `usn` at all. A track can therefore be held although it reached the cloud, until rekordbox syncs again. A library that synced once and no longer can, for example after a trial or a subscription ended, would hold every touched track for good. For that case, the review offers a separate tick, *Cloud Library Sync is no longer used for this library on any computer*, when selected tracks changed after the last sync. It lifts only this hold. It never replaces the linked-computer confirmation, and it never lifts the device, counter or cloud-twin holds. Like the other tick, it starts cleared for each review.

`ServiceID` 2 is the Dropbox service of Cloud Library Sync, with both the `/contents_…` and the Dropbox-relative path forms. Other non-zero values, and a `CloudID`, are counted apart: Recordbox has no evidence of how such entries sync, so they ask for confirmation instead of holding every write as unreadable sync state.

`rb_local_synced` is not used: in both public test catalogs (a synced rekordbox 6 library and a never-synced rekordbox 7 library) every row has `rb_local_synced = 0`, including rows received from the cloud.

Recordbox cannot see other computers. A computer set up as a clone of this one shares its `DBID` and `DeviceID` and has no device row of its own, so it is not listed. Pause Cloud Library Sync on every computer you know of while you test write-back.

Paths are compared as one file when they differ only in `/` or `\`, a `/` before the drive letter, the drive letter's case, letter case, or Unicode composed and decomposed forms ([#126](https://github.com/fantuz/recordbox/issues/126)). Such entries hold the write as ambiguous. The comparison never merges entries and never rewrites a stored path. `ß` and `SS` stay different.

If you want to undo a completed trial through AlphaTheta’s own **Restore Library** command, first make a **Backup Library** ZIP in AlphaTheta Rekordbox. The recordbox native recovery folder supports interrupted write-back and inspection. The **Restore Library** command in Recordbox expects a backup of Recordbox’s own collection.

If the application stops during a grid write-back, close desktop rekordbox and its agents, reopen the arrows, and select **Write back → Review recovery… → Confirm recovery**. Recovery checks the database state and affected file hashes. A verified committed change is kept. If the database did not commit, recovery can restore the corresponding original analysis files. If any recorded state has since changed unexpectedly, keep the recovery folder and investigate before attempting another sync. The small `.recordbox-writeback.lock` file can remain beside `master.db` between operations. The operating system releases its lock when the operation ends.

| Field | What the pilot can review |
| --- | --- |
| Rating | The native zero-to-five-star value for a matched track. |
| BPM | The track's numeric BPM. If that number tracks a constant-tempo native grid, review and select the corresponding grid change together with the BPM change. |
| Key | A change to an existing, unambiguous native key entry. An unknown key or ambiguous mapping is skipped. |
| Cues | Create hot cues, memory cues and loops; move a cue's start or loop end; change comments and colors; reassign an existing hot cue to another pad; or remove a cue, when its native mirrors can stay consistent. Referenced hot-cue banks and unsupported sidecar cue data can block an edit. See [new and moved cues](#new-and-moved-cues) for what a timing change writes and when it is held. |
| Beat grid | Shift a supported grid in whole milliseconds or change which beat starts the bar. A constant-tempo grid can also be retimed when a detailed waveform supplies timing evidence and the track has no dependent cues or phrases. A track with only a DAT beat grid can keep that layout. Unknown companion data or edits that add or remove tempo segments block retiming. |

For a whole-grid nudge, choose **Adjust whole Beatgrid** in the deck’s grid editor, then click the left or right arrow. A plain click moves every beat by 1 ms. The desktop writer preserves each beat’s BPM and position in the bar. On a track with a validated `PQT2` revision `0x02000002`, it moves the timestamps in the DAT and clears the secondary table in the EXT, retaining its header. Subsequent nudges keep that table empty. A track with a supported `.3EX` can use this operation when the embedding identifies the track or its unassigned ID can be verified through a unique native file registration. The preview still holds tempo changes and bar rotations for these embeddings.

When a recognized `.3EX` has an unassigned track ID, a cue comment or color edit requires independent native file registration matching the track, path, size and checksum. Pad reassignments and removals are held for these files. An unsupported `PQT2` revision is identified in the timing review so the edit can be completed in AlphaTheta Rekordbox.

### New and moved cues

On 64,047 cue rows of a real rekordbox 7.3.0 library, and on 536 cues that rekordbox itself created there, every seek field followed from the time alone ([#210](https://github.com/fantuz/recordbox/issues/210)). Write-back writes new and moved cues the same way:

- `InMsec` is the cue time to the nearest millisecond. rekordbox stores whole milliseconds; a time placed with quantize in Recordbox moves by at most 0.5 ms.
- `InFrame = floor(InMsec × 0.15)`, frames of 1/150 s. Loops get `OutMsec` and `OutFrame` the same way; other cues get `OutMsec = -1` and `OutFrame = 0`.
- The MPEG fields are 0. `CueMicrosec` and the seek-info strings are NULL, as in rekordbox 7's own deck cues in the public v7 demo. The library measured in #210 showed 0 and empty strings there; both mean "no decoder seek data".
- A moved hot cue keeps its pad, row and identity; its `BeatLoopSize` is cleared in the row and removed from the mirror, as rekordbox leaves it unset on cues it creates. A changed memory cue has no pad to identify it, so the old one is removed and a new one created.
- New rows look like the deck cues rekordbox 7 created in the public rbox v7 demo. They get a random 32-bit ID and a new UUID. Unassigned `Comment`, `ActiveLoop`, `ColorTableIndex`, `BeatLoopSize`, `CueMicrosec`, seek strings and the row's `rb_local_usn` stay NULL. A memory cue without a colour has `Color = -1`, whether it is new or set to no colour.
- The `contentCue` entry follows the properties of the track's existing entries. For a track whose list is empty, it gets the sparse set rekordbox writes for a deck cue. `CueUpdated` advances from the track's current value (`'9'` becomes `'10'`), and the mirror, the track and `localUpdateCount` take this write's change numbers.

The write holds a timing change, with its reason in the review, when:

- the cue already carries decoder seek data (MPEG frame, byte offset or seek info; 48 of 64,047 measured rows) or frames that don't follow the rule above. This applies to a moved memory cue as well: recreating it would drop the seek data. Such a cue can still be removed;
- the file type is not one whose cue rows were measured (MP3, MP4, M4A, FLAC, WAV and AIFF are);
- rekordbox has no `contentCue` list for the track yet: set any cue there in rekordbox and import again;
- rekordbox has no beat grid for the track, or Recordbox's grid differs from rekordbox's. A cue placed by time lands on the same beat only when both grids agree. Write the beat grid first, or fix it in rekordbox, import again, then write the cues. Write-back never changes a grid to make cues fit, so a locked native grid stays as it is;
- a cue starts at or after, or a loop ends after, the track's length as rekordbox records it (`Length`, whole seconds). The collection XML route refuses the same cue;
- the library uses Cloud Library Sync and the edit creates cue rows (below).

#### Cues in a synced library

New `djmdCue` rows get `rb_local_usn` NULL, as in rekordbox's own deck cues in the never-synced v7 demo. How rekordbox numbers the cue rows it creates in a synced library has not been checked. If sync uploads cue rows by their change number, a recreated memory cue could reach the other computers as a removal only. So on a library with recorded sync, Recordbox holds every edit that creates cue rows: new hot cues, memory cues and loops, and changed memory cues. A hot cue moved on its pad keeps its row and takes this write's change number like any other edit, so it is written. Names, colours and removals are written too. The hold lifts once the manual two-PC check listed in [PR #256](https://github.com/fantuz/recordbox/pull/256) shows how rekordbox numbers deck-created rows in a synced library. Until then, set new cues in AlphaTheta Rekordbox, or use the collection XML route below.

With quantize on, rekordbox's own deck snaps a new hot cue to the nearest beat, 0–9 ms from where it was pressed. A cue written back keeps the exact time saved in Recordbox.

Dynamic grids (several tempos) are covered by the same checks: a cue moved or created on one is written when both applications hold the same grid, a grid that differs anywhere along the track holds it, and the XML route carries one `TEMPO` per beat with its own tempo. The tests use a synthetic grid with a tempo step, a drifting tempo and a bar restart; a captured rekordbox Dynamic pair is still to be added.

Native acceptance still needs a manual check in a disposable AlphaTheta profile: reopen it in rekordbox, press each pad and loop, then export to USB and load the track on a player. The automated tests use synthetic encrypted libraries only.

#### Review cue XML for re-import

For tracks imported from the installed desktop library, open **Write back → Preview changes → Review cue XML…**. This clears the write-back selection and reviews all changed cue sets, including held edits. Saving this file leaves both libraries unchanged. The regular **File → Export Collection in xml format** command still exports the Recordbox collection with its local values. [Cue XML checks](../app/src/rbimport/writeback/cue_xml.rs) · [Collection exporter](../app/src/xmlexport.rs)

1. Check each included and skipped path. Recordbox compares each XML `Location` with both `FolderPath` and `OrgFolderPath` of active native entries. It skips shared locations and lists the matching IDs. A matching entry with an unknown deletion flag blocks export for that path, even when another entry is active. Only a confirmed deletion removes an entry from this check. When one `created_at` is clearly earliest, the warning identifies the likely target, including an older cloud copy. Missing or tied dates leave the target uncertain.
2. The file carries each included track’s full edited cue set with the **current desktop** rating, BPM, key spelling, play count and beat records from its analysis file. Recordbox skips tracks with conflicting cues, missing or locked grids, cloud or service entries, or cue sets XML cannot represent safely. These include cues beyond the recorded length, hot slots beyond H, active loops, coloured memory cues and empty sets.
   For a Windows network share, the XML location keeps the server and share name even when you review the library on another operating system. The review skips device paths and verbatim names that cannot be represented safely. Relocation treats equivalent UNC spellings as the same path when checking for conflicts. Write-back destinations still require a supported local disk outside registered cloud folders.
3. Choose **Save cue XML…** and a new `.xml` file outside the desktop library. Recordbox rechecks the result against a fresh snapshot and refuses to replace an existing file. A later desktop edit can still make the saved XML stale. Regenerate it if anything changes. Back up first, pause sync and verify cues and downbeats in a disposable AlphaTheta profile.

Before you import such a file into your main collection, know what AlphaTheta's import changes. These points were measured with rekordbox 7.3.0 on a library that uses Cloud Library Sync ([measurements](https://github.com/fantuz/recordbox/issues/211)):

- **Import To Collection** works on tracks you select in the **rekordbox xml** tree. For each track already in the collection, rekordbox asks whether to load the information from the XML. Answering **Yes** replaces the track's rating, cues, beat grid, BPM, key and play count with the values in the file. **Don't ask me again** applies that answer to later imports too.
- **Tracks are matched by file path.** A cloud track also matches the local path it was uploaded from. When several collection entries match one path, the import updates the entry that was **created first**. A cloud copy added before your local track receives the data, and the local track stays unchanged.
- **Import Playlist** leaves existing tracks unchanged. It adds one matching entry for each path. If two entries share a path, only one of them is added per import.
- A cue placed after the end of the audio is dropped.
- An import can change `Analysed` from 105 to 121 and advance analysis, track information and cue revisions. About a minute later, rekordbox can advance `CueUpdated` again and replace empty text with NULL. Check the result after that.
- Before removing entries, check the IDs in the playlist. The cloud removal dialog remembers whether it should also delete files in Dropbox or Google Drive, including downloaded copies. Check that box’s state each time. Removals can replicate to other computers.

The pilot draws on Library Workbench’s native backup writer for per-row update counters, the library-wide change counter and the relationship between cue rows and the serialized cue list. Workbench performs those edits in an exported backup copy. A Recordbox write-back targets the installed library identified in its own review. [Workbench native writer](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/native_export.py) · [Recordbox field checks](../app/src/rbimport/writeback/mod.rs) · [Cue edits](../app/src/rbimport/writeback/cues.rs) · [Grid edits](../app/src/rbimport/writeback/grid.rs)

### When an analysis file blocks write-back

A path ending in `ANLZ0000.2EX` identifies a companion to a track's desktop analysis files. Rekordbox records these files individually in the `contentFile` table in `master.db`. A warning naming a DAT, EXT, 2EX or 3EX describes the registration for that file. You can see it with locally stored audio. The track's audio path and the account's Cloud Library Sync setting can be checked separately in AlphaTheta Rekordbox.

- **If Rekordbox has file work to finish**, the status gives you the exact marker. For example, `rb_file_hash_dirty=1` means the registration marks the file's checksum for an update. `rb_in_progress=1` means Rekordbox marked a file operation as in progress. Let analysis or transfers finish in AlphaTheta Rekordbox, quit it and its agent, then choose **Refresh preview**.
- **If a sync marker or unfamiliar code persists**, keep the edit in recordbox or make it directly in AlphaTheta Rekordbox. For example, `rb_insync_hash=present` means the registration holds a sync checksum. The pilot reports status numbers such as `rb_local_file_status=7` and holds the write when their meaning is unverified.
- **To keep the local edit**, choose **Close**. **From recordbox** shows the value already saved in the active recordbox collection. Clearing **Show blocked changes** hides those rows from the review. You can show them again and apply other eligible changes. For a manual grid nudge you want to reverse, use **Undo** in the deck's grid editor while that edit is in its undo history.

[Analysis file registration checks](../app/src/rbimport/writeback/registration.rs) · [Desktop track and preview checks](../app/src/rbimport/writeback/mod.rs)

## Locate separated STEMS

After Recordbox separates a track, it caches the four stereo parts in a `.stems` file. `PDSTEMS1` is the first eight bytes of that file. Open **Preferences → Extensions → STEMS** and copy the **recordbox STEMS cache** path. The built-in manual also shows this directory in its **Stems** chapter.

| System | Default Recordbox STEMS folder |
| --- | --- |
| Windows | `%APPDATA%\Recordbox\stems` |
| macOS | `~/Library/Application Support/Recordbox/stems` |
| Linux | `$XDG_DATA_HOME/Recordbox/stems`, normally `~/.local/share/Recordbox/stems` |

Setting `PREPDECK_DATA` puts the cache in the `stems` subfolder of that directory. Filenames have the form `<24 hex characters>-<model>.stems`. Recordbox hashes the audio path, file size and modification time in seconds for the prefix. The file header stores the format and frame count. Library Workbench can inspect its structure in **Library lab → Formats & STEMS**. [Recordbox cache code](../app/src/stems/mod.rs) · [Workbench format inspector](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/docs/FORMATS-AND-STEMS.md)

### How much separation is saved?

| Analysis setting | Models run | Saved per track | Size for four minutes |
| --- | ---: | --- | ---: |
| Prioritize speed | 1 | Four stereo parts in `-htdemucs.stems` | 169.34 MB |
| Prioritize sound quality | 4 | Four stereo parts in `-htdemucs_ft.stems` | 169.34 MB |
| Both, run separately | 5 in total | Two files for the same track | 338.69 MB |

Each file stores drums, bass, instruments and vocals as 16-bit PCM at 44,100 stereo frames per second. One minute takes 42.34 MB plus a 16-byte header per file. For comparison, four minutes of stereo 16-bit/44.1 kHz WAV audio takes about 42.34 MB, and a 320 kb/s MP3 takes about 9.6 MB, excluding tags. Track duration determines the size of the separation. Downloaded model weights are shared between tracks and live in the separate `models` directory.

Export and Performance decks use the same cache. The 3-part layout groups bass with instruments under **INST**. Both layouts save all four parts. Completed files survive track changes, switching models, and closing Recordbox. Unloading a track from its last deck before separation finishes cancels the job. On a later load, Recordbox needs the same model, source path, size and modification time to reuse the stored audio.

The default **50 GB** budget is shared across tracks and models. It fits about 295 four-minute tracks prepared with one model, or 147 with both. In **Preferences → Extensions → STEMS**, enter a custom budget or choose **Keep all saved stems** to remove the fixed cache-size limit. Existing saved budgets, including 20 GB and zero, carry forward. Choose **Use 50 GB default** to adopt the new value.

Every save also reserves **10% of the cache volume’s total capacity**. On a 200 GB drive with 42 GB available, at most 22 GB can be added while maintaining that reserve. Other applications and files on that drive count toward occupancy. recordbox checks for enough room to write the complete new file before replacing an existing result. If space is insufficient, the finished separation remains playable on the loaded deck, and the cache panel explains why saving failed. Changing the budget alone leaves existing files in place.

For a backup, copy the `stems` folder separately from the Recordbox library backup. When restoring to another installation, preserve the source audio paths, file sizes and modification times so Recordbox can recognize the saved work.

AlphaTheta’s own per-track STEMS storage and a compatible import format remain unverified. AlphaTheta documents `.rbsc` as a captured DRUMS sample. A useful native sample for whole-track separation starts with a short self-created track in a disposable AlphaTheta library. Record the rekordbox version, OS, mode and STEMS setting, inventory the library and cache before and after separation, then check whether any generated file persists after quitting and reopening rekordbox. Ratings, cues, BPM, key and beat-grid write-back can be tested independently of STEMS. [AlphaTheta sample capture in Workbench](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/docs/DISCOVERY-ASSETS-HISTORY.md) · [Workbench STEMS evidence](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/docs/STEMS-WORKFLOWS.md)

## Sync a USB drive

**Device Sync Manager** works on a selected USB drive. A classic export can write device catalogs, audio, artwork and analysis files. The review lists previously managed playlists selected for removal. On a classic-only drive, settings can allow replacing device cues or removing tracks and their files. On a mixed drive, catalog changes apply to the classic library and existing shared files are protected. A OneLibrary-only drive requires AlphaTheta Rekordbox. [USB compatibility, tested exports and player models](USB-COMPATIBILITY.md) · [Device Sync Manager](../app/src/device_ext.rs)

## How the formats compare with Library Workbench

| Source or destination | Recordbox | Library Workbench |
| --- | --- | --- |
| Desktop v6/v7 `master.db` | Imports supported records from a private snapshot. The manual write-back pilot checks the native schema, identity and baseline before offering edits. | Captures the source for inspection, including missing and cloud file references. Its snapshot reader handles WAL and rollback-journal evidence. |
| Desktop v5 and earlier `.edb` | Use a collection XML export for interchange. | Detects legacy database files and inventories them. Use XML for track-level analysis. |
| Collection XML | Imports and exports tracks, playlist links, supported cues and tempo information. | Inspects XML alone, or pairs it with a native backup for review and edited export. |
| Backup ZIP | Creates and restores Recordbox’s own backups, identified by their manifest and `library.db`. | Opens AlphaTheta’s Backup Library ZIP and can prepare an edited native backup copy. |
| Classic USB Device Library | Reads and writes supported DeviceSQL records in `export.pdb` and `exportExt.pdb` and handles associated audio and ANLZ files. | Inspects catalog headers, settings and selected ANLZ evidence. Device record decoding is outside its inspector’s scope. |
| OneLibrary / Device Library Plus | Detects `exportLibrary.db`. Classic exports on a mixed drive update only the classic catalog. | Recognizes the separate OneLibrary catalog by filename. Its records remain undecoded in both applications. |

Workbench sources for this comparison were checked at commit `b10e1a4`. [Desktop analyzer](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/analyzer.py) · [Native backup exporter](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/native_export.py) · [Device-format inspector](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/asset_formats.py)

In a Linux GUI test with a generated encrypted library, a track had two proposed changes. Selecting only its rating changed two stars to four and preserved the original 120 BPM. Library Workbench independently reopened the recovery and edited databases and compared the schema and all seven active tables covered by its verifier against the expected rating edit. Missing-source tests exercised both directions. [Workbench export verifier](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/export_verification.py)

A separate test used a disposable copy of the published pyrekordbox v6 encrypted desktop catalog. It matched the original analysis files to their registered hashes and relocated fixture paths into the test directory. Applying a rating, a 10 ms grid shift and a change of downbeat updated the native DAT and EXT files, their registered hashes and sizes, and the selected rating. Reopening the recovery database confirmed the previous rating. This exercises native library data through Recordbox. Opening the edited collection in the AlphaTheta application remains a separate acceptance test. [Public v6 fixture](https://github.com/dylanljones/pyrekordbox/tree/50b4604d98dfd52740aa9e76d80c3a32dfa451ba/.testdata/rekordbox%206) · [Native write-back tests](../app/src/rbimport/writeback/integration_tests.rs)

On a disposable copy of rbox’s public encrypted v7 demo library, Recordbox changed Hot Cue A’s Unicode comment and color and the track’s rating. The native cue identity, seek metadata and all four analysis files were preserved. The test also reopened the recovery database and repeated the preview. [Public v7 fixture](https://github.com/dylanljones/rbox/tree/9677e21448fe3a8462111b7df099b5608efcba90/.testdata/RBv7/demo/rekordbox) · [Native cue tests](../app/src/rbimport/writeback/cues.rs)

The grid tests inspected six desktop analysis sets from v6 and 32 from v7. Of those, 12 held nonempty grids. All 29 v7 embedding companions matched a known layout. On the ten sampled tracks with both an embedding and a nonempty grid, one embedding field matched the track’s BPM in every case. The pilot permits verified whole-grid shifts for compatible analysis layouts and checks ownership of the embedding. BPM edits require separate evidence. Cue labels and colors have separate eligibility checks, including a match between the embedding’s track ID and the native cue owner. [Grid regressions and public fixture check](../app/src/rbimport/writeback/grid.rs) · [Cue eligibility](../app/src/rbimport/writeback/cues.rs)

In two desktop captures, shifting the entire grid one click right moved every stored timestamp by exactly 1 ms. A four-beat sample had no secondary table. On a 725-beat track, Rekordbox cleared all 725 secondary entries and preserved the cue, waveform, phrase and embedding bytes. The four analysis files collected after quitting matched the files captured after the edit with Rekordbox still open. In a separate capture, placing a new grid at the playhead moved the first beat by 14 ms and the others by 24 ms, and changed one byte in the phrase header. That edit falls outside the uniform-nudge case. The exact Rekordbox build was unspecified. USB exports have their own checks. [Replay test](../app/src/rbimport/grid_oracle.rs)

Generated desktop-sync tests read committed rows from an encrypted WAL, verify source-file preservation, reject overlapping snapshot paths and exercise repeated imports, local edits, empty source cues, locked grids and preservation of a user folder that reuses a deleted mirror ID. A forced database-write error exercises rollback of the destination tracks, mirror and sync state. Other tests cover encrypted SQLite/WAL reads and classic USB exports. The installed-library check runs separately with a local installation. Hardware acceptance on a particular player, or genuine-library compatibility with a specific rekordbox build, needs separate testing. Workbench reports v7.2.19 evidence and lists genuine v6 fixture validation as pending. [Recordbox database tests](../app/src/db/sqlcipher_tests.rs) · [USB regression tests](../app/src/export/usb_fix_test.rs) · [Workbench compatibility](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/docs/COMPATIBILITY.md) · [Workbench format evidence](https://github.com/fantuz/rekordbox-migration-helper/blob/b10e1a45a7a94c0c531d6064eefb79024618cf5e/docs/FORMAT-SOURCES.md)


## Measuring desktop library performance

Start Recordbox with `PREPDECK_DESKTOP_DB_TIMINGS=1` to time three existing operations: importing a private AlphaTheta snapshot, reading a private snapshot to prepare a write-back review, and carrying out a confirmed write-back. `PREPDECK_IMPORT_DB_TIMINGS=1` is accepted as an equivalent switch. Neither switch enables writing or skips a confirmation, integrity check, or recovery decision.

Read timings separate copying, the first SQLite read, full integrity validation, the schema check, and extraction or comparison. Extraction includes media lookups; it is not SQL-only. For an import cache experiment, use a consistent offline test copy or official backup on the same disk. Compare fresh default → `PREPDECK_IMPORT_INTEGRITY_CACHE_MIB=32` → default runs. Omit the cache setting on the default runs. SQLite reports negative cache values as suggested KiB and positive values as pages, not as a process memory cap. The optional cache applies only to validation during import and is reset before subsequent queries.

Every open of an AlphaTheta database with its passphrase makes SQLCipher derive the key again: PBKDF2-HMAC-SHA512 with 256,000 iterations, about 0.2 s on a slow machine ([#198](https://github.com/fantuz/recordbox/issues/198)). A write-back with a recovery copy derives it four times: for the writer, a second reader for the copy, the new copy, and the independent check of the copy. Recordbox does not derive keys itself.

Connections are not reused for the copy. SQLite refuses a backup from the connection that holds the writer transaction, and `ATTACH` and `VACUUM INTO` cannot run inside that transaction. On a real 346 MB library the full integrity check (14.9 s in #197) dominates a write-back, and the derivations are about 5 % of it. To measure these costs on a synthetic 30,000-track library, run `cargo test --locked --manifest-path app/Cargo.toml --bin recordbox writeback::open_bench -- --ignored --nocapture --test-threads=1`.

Write-back records the overall time, the guarded native apply (including any backup and analysis-file work), the mutation section, SQLite's native commit, and the local acknowledgement. Times are in microseconds. The item count is the number of reviewed fields committed, not bytes or SQL row count, so compare like-for-like batches and backup choices. This measures Recordbox’s access to AlphaTheta data, not the performance of AlphaTheta’s own app.

Successful operations appear in the app log and, when the private catalog is available, in the newest 128 rows of **Recordbox’s** `library.db`:

```sql
SELECT datetime(recorded_utc_ms / 1000, 'unixepoch') AS utc,
       operation, item_count, elapsed_us, sqlite_version, phases_json
FROM desktop_db_timings
ORDER BY id DESC;
```

The history contains no track names, IDs, paths, credentials, or query text. If the local catalog is busy, only the log entry is attempted; a missing diagnostics row does not mean the operation failed. No diagnostics are written to `master.db`; write-back changes only the reviewed fields and the existing native bookkeeping required by those edits. Unset both timing switches before restarting Recordbox to stop collecting samples. Timing does not add an interrupt to the integrity check.
