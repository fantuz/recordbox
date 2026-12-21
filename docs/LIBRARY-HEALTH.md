# rekordbox library health and file locations

Recordbox can check an AlphaTheta rekordbox desktop library without changing it. Open **File → Review desktop library sync…**, choose **Import · AlphaTheta Rekordbox → recordbox**, select the library under **Read from** and choose **Check library health and file locations**. The check runs on a worker and is available with Library Protection enabled. It does not import anything. While it runs, the panel shows whether it is copying the library, checking the copy or checking file locations (with a count), and **Cancel** stops it. The copy and its integrity check finish before a cancel takes effect. [Health reader](../app/src/rbimport/audit/health.rs) · [Location audit](../app/src/rbimport/audit/locations.rs) · [Panel](../app/src/ui_sync/health.rs)

## What the check reads and what it never does

- It copies `master.db` and its write-ahead log into a private temporary folder, as the import does, and opens only that copy, read-only. The full integrity check and the schema check run on the copy first. The live library is never opened or locked. A nonempty rollback journal or a library that keeps changing while it is copied stops the check; close rekordbox and try again.
- The copy is removed before any audio or analysis file is looked at.
- Audio and analysis files are checked by their metadata only: whether a file exists, its size and whether the operating system marks it as an online-only placeholder. Recordbox opens no audio file, lists no music folder, downloads no cloud file and never checks a network share or a mapped network drive.
- Nothing is relocated, removed, optimized, vacuumed or restored, and rekordbox's cloud entries are reported, not changed. The panel has no button that writes to the library. Write-back keeps its own review, and maintenance stays with [rekordbox-db-helper](REKORDBOX-DB-HELPER.md).
- `agentRegistry` also stores a sync credential. Only `lastSyncTime`, `lastUpdateCount` and `localUpdateCount` are read from it.

## Database file

| Fact | Meaning |
| --- | --- |
| `master.db` and write-ahead log size | Sizes of the copied files. |
| Pages and free pages | `page_count`, `page_size` and `freelist_count` of the copy. A `VACUUM` would reclaim the free pages. It makes the file smaller and does not change how rekordbox plans its queries. |
| `integrity_check` | The time of the full integrity check, run first on the cold copy. It has passed when the panel shows anything. |
| `quick_check` | SQLite's result and time. It runs after the integrity check, with the pages already cached, so its time is not a cold measurement. |
| Encryption | The SQLCipher settings the copy was decrypted with: page size 4096, `PBKDF2_HMAC_SHA512`, 256,000 iterations, `HMAC_SHA512`, the SQLCipher 4 settings rekordbox 6 and 7 use. These are the connection's settings; a file written with other settings would not open at all, so the panel does not compare them. A plain SQLite file is reported as unencrypted. |
| Planner statistics | Present or absent, the statistics tables, how many indexes `sqlite_stat1` describes, the flag indexes and how many of them the statistics describe, and how many of the five indexes that the helper's `targeted` profile covers have a row. |

Expand **Show index coverage** to see each named index, its table, whether it has a matching `sqlite_stat1` row and whether it is a flag index. The list and counts exclude SQLite's automatic indexes and the private `agentRegistry` table.

A **flag index** has at most 20 distinct non-null values in its leading column, on a table of 100 rows or more. Recordbox counts the distinct values itself, as `rekordbox-db-helper status` does, so the count does not depend on statistics.

Planner statistics are reported as a fact about the file, never as a problem, and the panel does not suggest optimizing. In a measured test, statistics for every flag index made rekordbox's Cloud Library Sync and startup slower (#197). The five `targeted` rows made rekordboxAgent read much less (#217). When a rekordbox update removes statistics that the helper applied, the targeted count drops to zero. See [Measured effect](REKORDBOX-DB-HELPER.md#measured-effect).

## Cloud Library Sync and computers

- Whether the library records Cloud Library Sync, the last sync time, the highest cloud change received (`lastUpdateCount`) and the local change counter (`localUpdateCount`).
- The devices recorded in `djmdDevice`, the active entries per owning device (`djmdContent.DeviceID`, with this library's own device marked) and per `ServiceID` (`0` local files, `2` rekordbox cloud on Dropbox).
- How many removed entries the library keeps as sync tombstones (`rb_local_deleted = 1`).

The panel uses the [write-back preflight](../app/src/rbimport/writeback/preflight.rs) to count rows whose `usn` exceeds `lastUpdateCount`, including tombstones. It distinguishes zero pending rows from a library with no sync evidence. If a cloud entry or a recorded change indicates sync and the counter is missing or unreadable, the count is unknown. A count of zero tells you only about this counter. The separate write-back review still checks the local counter and individual changes.

A snapshot cannot show whether sync is running now. A computer set up as a clone of another shares its identifiers, so it is not listed separately.

## Analysis

- Entries without rekordbox analysis (`AnalysisDataPath` empty). Sampler captures (`FileType` 64) are left out.
- Entries whose analysis file is not in this library's analysis folder, checked the way the import looks for beat grids.
- Entries rekordbox never read: `FileType` 0 and no `Length`, Sampler captures left out. The file may be empty, cut short by a failed conversion, or not audio.

## File locations

Every active collection entry gets one class.

| Class | Meaning |
| --- | --- |
| **Present here** | A local entry whose file is at its recorded path on this computer. |
| **Relocatable** | A local entry whose file is not at its recorded path, while a file with the same relative path exists under another drive letter or volume, under a folder you chose, or under the import's music folder mapping. When rekordbox recorded a size, the file must have it. |
| **Missing here** | A local entry of this computer whose file is not on this computer, including entries on a drive letter that nothing uses any more or on an empty card-reader slot. rekordbox's **File → Display All Missing Files** lists this kind of entry. |
| **Another computer's entry** | A local entry created on another computer or in another database (`DeviceID` or `MasterDBID` differs from this library's `djmdProperty`), whose file is not at its path here. Decide whether it is missing or moved on the computer that owns it: such an entry is never called relocatable. When a file with the same relative path is on this computer, the entry is flagged and the file shown. |
| **Unverified** | A path this computer cannot check or a local entry with multiple possible destinations. This includes paths from another operating system, network drives, links and online-only folders. |
| **Cloud twin** | A cloud entry whose `OrgFolderPath` is the `FolderPath` of another active local entry: two entries for one file. On the computer that holds the file, a deck opens the local entry. An XML import or a removal by path reaches the older one. |
| **Cloud, local copy here** | A cloud entry whose original file, or the same path in this computer's Dropbox folder, is on this computer. |
| **Cloud only** | A cloud entry without a local copy here. It plays from the cloud. rekordbox can analyse it only after downloading it. |
| **rekordbox demo content** | rekordbox's own demo tracks, such as `/Contents/Loopmasters/UnknownAlbum/Demo Track 1.mp3`. They are not missing files. |

When reviewing apparent duplicates, check the **Sampler** flags first. An entry sharing a recorded path with a slot or capture gets a `shared_path` warning. A cloud entry with the same filename and positive byte size gets the weaker `name_and_size` warning when there is no shared path. These warnings leave slot membership, twin identity and relocation permissions unchanged.

Flags add detail to a class: **Has a cloud twin** (the local entry of a twin pair), **Path shared with another entry**, **Sampler slot** (used by a `djmdSongSampler` slot), **Sampler capture** (`FileType` 64), **Online-only placeholder**, **No recorded size to compare**, **A file with the same relative path is on this computer** (another computer's entry) and **The file found is another entry's file** (the suggested file already belongs to an entry, which may make the moved entry a duplicate).

### Cloud path forms

rekordbox 7.3.0 records cloud entries (`ServiceID = 2`) in two forms (#200):

- `/contents_<DBID>/<artist>/<album>/<file>` for files rekordbox uploaded. The name is lowercased, cut to 44 characters and given `(2)`, `(3)` when it is taken, so a `(n)` does not mark a copy. `OrgFolderPath` holds the uploaded file's path on the computer that uploaded it.
- A path relative to the Dropbox root, such as `/Album folder/Track.flac`, for tracks added from inside the Dropbox folder. `OrgFolderPath` holds the local Dropbox path of the computer that added it. These entries are cloud entries, never missing local files. The local copy is looked for at `OrgFolderPath` and under this computer's Dropbox and Google Drive folders.

### How paths are compared

Entries are grouped by the file they name, the way rekordbox's computers spell paths. A Windows drive or share path ignores slash direction, accepts a `/` before the drive letter (`/C:/Music/…`) and the `\\?\` and `\\?\UNC\` forms, and compares Unicode names in NFC. Letter case is folded one character at a time to its single upper-case letter, close to NTFS's upcase table: `Straße`, `STRAẞE` and `STRASSE` stay distinct, and `ς` and `σ` meet. Because names are compared in NFC, canonical equivalents meet too: the Kelvin sign groups with `K` and `k`, which NTFS keeps apart. A volume formatted by an older Windows version can treat a few rare letters differently. All of this affects only grouping. A POSIX path keeps its case; only its Unicode form is normalized. A backslash inside a POSIX name is part of the name, and `//Users/…` (or another top folder such as `//Volumes/…`) is a POSIX path with a doubled slash, not a network share. Stored paths and identities are never changed.

A **path shared with another entry** is one that more than one active entry answers to, by a local entry's `FolderPath` or any entry's `OrgFolderPath`. An XML import or a removal by path reaches only one of them (#211, #212).

### Finding moved files

The audit looks for a missing local file, and for a cloud entry's original, in this order:

1. the import's music folder mapping, with the import's own rules;
2. the folders under **Also look under these folders**. Each pairs a recorded drive, share, volume or folder (`D:`, `\\NAS\Music`, `/Volumes/Music`, `/Users/old/Music`) with a folder on this computer. Unlike the import's mapping, a whole drive or share may be the recorded root, because the audit only reads metadata. The whole POSIX file system (`/`) is refused;
3. for a path recorded on a drive letter or a macOS volume, the same path on the other local drive letters (Windows) or mounted local volumes (`/Volumes` on macOS, `/media/$USER` and `/run/media/$USER` on Linux). This finds an external disk that was `D:` and is now `E:`, or a Windows disk now mounted on a Mac.

The recorded path takes priority. When two distinct alternatives match, **Multiple matching paths** appears in the flags and **Found at** stays empty regardless of folder order. Local entries remain **Unverified**. A cloud entry retains its cloud class and another computer’s entry retains its owner. Repeated suggestions of the same path count once. Filter by `multiple matching paths` to review these cases.

A file found at another place must have the recorded size when rekordbox recorded one. **A move suggestion rests on the same relative path and the size only: it is advice, not proof** that the two files hold the same audio. When rekordbox recorded no size (`FileSize` 0), the suggestion carries **No recorded size to compare**. Check the file before relocating anything.

**Missing, unverified and other computers' entries by recorded location** groups those entries by drive, share, volume, Linux mount point (`/media/<user>/<disk>`, `/run/media/<user>/<disk>`, `/mnt/<disk>`) or account folder (`C:\Users\Old`, `/Users/old`), and says whether it is here: a drive letter in use, a volume or mount point with a file system mounted on it, or an existing folder. An unused drive letter, an empty card-reader slot or an unmounted mount point is **not connected**; another computer's account folder is **not on this computer**; a network share or drive **cannot be checked here**. Each location is looked at once. **Look under a folder…** next to a group adds it to the folders with the local folder you choose. The folder is checked when the check starts; a folder that is gone stops the check and names it. Changing the folders marks the result as out of date until you check again; changing the import's mapping clears it, and stops a check that is running.

### Filter and export

Choose classes to show (none selected shows all) and type in the filter to search IDs, titles, artists, paths, classes and flags. **Export as CSV…** and **Export as JSON…** save the entries shown.

- CSV is UTF-8 with a byte-order mark and CRLF line ends (RFC 4180). Columns: `ID`, `Class`, `Title`, `Artist`, `Path`, `Original path`, `Found at`, `Found file's entry`, `Cloud form`, `Twin entry`, `Shared path`, `Sampler slot`, `Sampler capture`, `Online-only`, `Recorded size`, `Device`, `Database`, `Root`, `Multiple matching paths`, `Sampler match`. The last two columns correspond to `ambiguous` and `sampler_match` on JSON rows.
- JSON (`"report": "Recordbox location audit"`, `"schema": 1`) holds the counts of the whole audit, the twin statistics, the shared-path count, the unresolved locations, `entries` (how many rows the file holds) and the rows. Class names are `present`, `relocatable`, `missing`, `other_computer`, `unverified`, `cloud_twin`, `cloud_local_copy`, `cloud_only` and `bundled`; cloud forms are `uploaded`, `provider_relative` and `service`.

A report is written by a worker to a temporary file beside the chosen name and renamed when complete. Recordbox refuses a location inside the library folder or its analysis folder, and a name ending in `.db`, `-wal`, `-shm` or `-journal`. An existing file is judged by its resolved path as well, so a link or a Windows short name such as `MASTER~1.DB-` cannot reach a database file or the library folders. Reports hold your library's titles and paths. Keep them private.

## Review a local relocation

**Collection Cleanup → Review rekordbox file locations…** opens the same read-only
review. Choose **Group by artist, title and size** to place possible copies
together and list available local files first. Grouping and filtering affect
the display and report order only. They never select changes.

1. Choose the installed AlphaTheta library. Under **Also look under these folders**,
   enter a recorded folder and choose its current local replacement. Run **Check
   library health and file locations** after the last change to the folders.
2. Choose **Review remapped paths in Write back…**. A separate worker reads a
   fresh private snapshot. The review starts with nothing selected and lists
   the eligible paths for **all** your explicit folder rules, independent of
   the audit filter. Automatic drive discovery and import mappings alone cannot
   authorize a change.
3. Compare the recorded and found paths and check each file. A matching
   relative path and byte count cannot establish audio identity. Select only
   confirmed matches and choose **Review selected paths**. Library Protection
   permits preview but prevents writing.
4. Quit rekordbox and its agents. Review any linked-computer warning and
   confirm the final selection with **Back up and relocate**. A sync hold blocks
   the write. The [native writer](../app/src/rbimport/writeback/relocate.rs)
   always keeps a verified encrypted backup with its recovery receipt under
   `native-recovery`. The result shows its location.

The writer requires a missing source it can verify on this host, an existing
regular local file of the recorded nonzero size, and explicit ownership by
the current database and computer. Cloud and original-path associations,
sampler material, ambiguous or occupied destinations, links, placeholders,
unsupported storage and entries with missing identity evidence stay out.
The writer rechecks the library, sync state, entry revisions, paths, destination
file identity, modification time and size under the native writer lock. A stale
selection stops the batch. SQLite rolls back the entire transaction on a write
failure.

Only the selected `djmdContent.FolderPath` values and required change tracking
fields are updated. The operation never moves or deletes files, rewrites
analysis, changes cloud entries or redirects existing Recordbox import
baselines. Review a new desktop import before relying on the new paths in
Recordbox. Preserve local edits before importing. See
[desktop sync](LIBRARY-SYNC.md) for the effects of import and recovery.

## Limits

- The check describes the copy taken at that moment, on this computer. Another computer can find different files present.
- Ownership needs `djmdProperty`. Without it, no entry is called another computer's.
- A placeholder inside an online-only folder is not checked, so its entry is unverified. A placeholder file in a resident folder counts as found and is flagged.
- On Windows, network shares, mapped network drives and optical drives are not checked. A Mac or Linux computer cannot check a Windows path except through the folders you choose, the import's mapping or a mounted volume.
- The Google Drive value of `ServiceID` is not known yet; such entries count as another service unless their path shows a Dropbox or Google Drive folder.
- Behaviour was measured on rekordbox 7.3.0 for Windows with Dropbox. Other versions and Google Drive were not tested. The full field notes are in [Library Workbench's rekordbox library internals](https://github.com/fantuz/rekordbox-migration-helper/blob/main/docs/REKORDBOX-LIBRARY-INTERNALS.md).
