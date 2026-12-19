# rekordbox library health and file locations

Recordbox can check an AlphaTheta rekordbox desktop library without changing it. Open **File → Review desktop library sync…**, choose **Import · AlphaTheta Rekordbox → recordbox**, select the library under **Read from** and choose **Check library health and file locations**. The check runs on a worker and is available with Library Protection enabled. It does not import anything. [Health reader](../app/src/rbimport/audit/health.rs) · [Location audit](../app/src/rbimport/audit/locations.rs) · [Panel](../app/src/ui_sync/health.rs)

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
| `quick_check` | SQLite's result and how long it took on the copy. The full `integrity_check` has already passed when the panel shows anything. |
| Encryption | The SQLCipher settings the copy opened with, and whether they are the ones rekordbox 6 and 7 use: page size 4096, `PBKDF2_HMAC_SHA512`, 256,000 iterations, `HMAC_SHA512`. A plain SQLite file is reported as unencrypted. |
| Planner statistics | Present or absent, the statistics tables, how many indexes `sqlite_stat1` describes, the flag indexes and how many of them the statistics describe, and how many of the five indexes that the helper's `targeted` profile covers have a row. |

A **flag index** has at most 20 distinct values in its leading column, on a table of 100 rows or more. Recordbox counts the distinct values itself, as `rekordbox-db-helper status` does, so the count does not depend on statistics.

Planner statistics are reported as a fact about the file, never as a problem, and the panel does not suggest optimizing. In a measured test, statistics for every flag index made rekordbox's Cloud Library Sync and startup slower (#197). The five `targeted` rows made rekordboxAgent read much less (#217). When a rekordbox update removes statistics that the helper applied, the targeted count drops to zero. See [Measured effect](REKORDBOX-DB-HELPER.md#measured-effect).

## Cloud Library Sync and computers

- Whether the library records Cloud Library Sync, the last sync time, the highest cloud change received (`lastUpdateCount`) and the local change counter (`localUpdateCount`).
- The devices recorded in `djmdDevice`, the active entries per owning device (`djmdContent.DeviceID`, with this library's own device marked) and per `ServiceID` (`0` local files, `2` rekordbox cloud on Dropbox).
- How many removed entries the library keeps as sync tombstones (`rb_local_deleted = 1`).

A snapshot cannot show whether sync is running now. A computer set up as a clone of another shares its identifiers, so it is not listed separately. Rows not yet uploaded are counted by the write-back preflight; the panel will show that count once the preflight is merged (#256).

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
| **Missing here** | A local entry of this computer whose file is not on this computer. rekordbox's **File → Display All Missing Files** lists this kind of entry. |
| **Another computer's entry** | A local entry created on another computer or in another database (`DeviceID` or `MasterDBID` differs from this library's `djmdProperty`), whose file is not here. Decide whether it is missing on the computer that owns it. |
| **Unverified** | A path this computer cannot check: a path of another operating system, a network share or mapped network drive, a linked or online-only folder, or an unusual path. |
| **Cloud twin** | A cloud entry whose `OrgFolderPath` is the `FolderPath` of another active local entry: two entries for one file. On the computer that holds the file, a deck opens the local entry. An XML import or a removal by path reaches the older one. |
| **Cloud, local copy here** | A cloud entry whose original file, or the same path in this computer's Dropbox folder, is on this computer. |
| **Cloud only** | A cloud entry without a local copy here. It plays from the cloud. rekordbox can analyse it only after downloading it. |
| **rekordbox demo content** | rekordbox's own demo tracks, such as `/Contents/Loopmasters/UnknownAlbum/Demo Track 1.mp3`. They are not missing files. |

Flags add detail to a class: **Has a cloud twin** (the local entry of a twin pair), **Path shared with another entry**, **Sampler slot** (used by a `djmdSongSampler` slot), **Sampler capture** (`FileType` 64), **Online-only placeholder** and **No recorded size to compare**.

### Cloud path forms

rekordbox 7.3.0 records cloud entries (`ServiceID = 2`) in two forms (#200):

- `/contents_<DBID>/<artist>/<album>/<file>` for files rekordbox uploaded. The name is lowercased, cut to 44 characters and given `(2)`, `(3)` when it is taken, so a `(n)` does not mark a copy. `OrgFolderPath` holds the uploaded file's path on the computer that uploaded it.
- A path relative to the Dropbox root, such as `/Album folder/Track.flac`, for tracks added from inside the Dropbox folder. `OrgFolderPath` holds the local Dropbox path of the computer that added it. These entries are cloud entries, never missing local files. The local copy is looked for at `OrgFolderPath` and under this computer's Dropbox and Google Drive folders.

### How paths are compared

Entries are grouped by the file they name, the way rekordbox's computers spell paths. A Windows drive or share path ignores letter case and slash direction, accepts a `/` before the drive letter (`/C:/Music/…`) and the `\\?\` and `\\?\UNC\` forms, and compares Unicode names in NFC. `Straße` and `STRASSE` stay distinct. A POSIX path keeps its case; only its Unicode form is normalized. A backslash inside a POSIX name is part of the name. Stored paths and identities are never changed.

A **path shared with another entry** is one that more than one active entry answers to, by a local entry's `FolderPath` or any entry's `OrgFolderPath`. An XML import or a removal by path reaches only one of them (#211, #212).

### Finding moved files

The audit looks for a missing local file, and for a cloud entry's original, in this order:

1. the import's music folder mapping, with the import's own rules;
2. the folders under **Also look under these folders**. Each pairs a recorded drive, share, volume or folder (`D:`, `\\NAS\Music`, `/Volumes/Music`, `/Users/old/Music`) with a folder on this computer. Unlike the import's mapping, a whole drive or share may be the recorded root, because the audit only reads metadata. The whole POSIX file system (`/`) is refused;
3. for a path recorded on a drive letter or a macOS volume, the same path on the other local drive letters (Windows) or mounted local volumes (`/Volumes` on macOS, `/media/$USER` and `/run/media/$USER` on Linux). This finds an external disk that was `D:` and is now `E:`, or a Windows disk now mounted on a Mac.

A file found at another place must have the recorded size when rekordbox recorded one. A matching size cannot prove that two files hold the same audio.

**Missing, unverified and other computers' entries by recorded location** groups those entries by drive, share, volume or account folder (`C:\Users\Old`), and says whether that drive or volume is connected. **Look under a folder…** next to a group adds it to the folders with the local folder you choose. Changing the folders marks the result as out of date until you check again; changing the import's mapping clears it.

### Filter and export

Choose classes to show (none selected shows all) and type in the filter to search IDs, titles, artists, paths, classes and flags. **Export as CSV…** and **Export as JSON…** save the entries shown.

- CSV is UTF-8 with a byte-order mark and CRLF line ends (RFC 4180). Columns: `ID`, `Class`, `Title`, `Artist`, `Path`, `Original path`, `Found at`, `Cloud form`, `Twin entry`, `Shared path`, `Sampler slot`, `Sampler capture`, `Online-only`, `Recorded size`, `Device`, `Database`, `Root`.
- JSON (`"report": "Recordbox location audit"`, `"schema": 1`) holds the counts of the whole audit, the twin statistics, the shared-path count, the unresolved locations, `entries` (how many rows the file holds) and the rows. Class names are `present`, `relocatable`, `missing`, `other_computer`, `unverified`, `cloud_twin`, `cloud_local_copy`, `cloud_only` and `bundled`; cloud forms are `uploaded`, `provider_relative` and `service`.

A report is written by a worker to a temporary file beside the chosen name and renamed when complete. Recordbox refuses a location inside the library folder or its analysis folder, and a name ending in `.db`, `-wal`, `-shm` or `-journal`. Reports hold your library's titles and paths. Keep them private.

## Limits

- The check describes the copy taken at that moment, on this computer. Another computer can find different files present.
- Ownership needs `djmdProperty`. Without it, no entry is called another computer's.
- A placeholder inside an online-only folder is not checked, so its entry is unverified. A placeholder file in a resident folder counts as found and is flagged.
- On Windows, network shares and mapped network drives are not checked. A Mac or Linux computer cannot check a Windows path except through the folders you choose, the import's mapping or a mounted volume.
- The Google Drive value of `ServiceID` is not known yet; such entries count as another service unless their path shows a Dropbox or Google Drive folder.
- Behaviour was measured on rekordbox 7.3.0 for Windows with Dropbox. Other versions and Google Drive were not tested. The full field notes are in [Library Workbench's rekordbox library internals](https://github.com/fantuz/rekordbox-migration-helper/blob/main/docs/REKORDBOX-LIBRARY-INTERNALS.md).
