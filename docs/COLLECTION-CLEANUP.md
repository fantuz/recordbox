# Review collection cleanup

In the sidebar, right-click **All** under **Collection** and choose **Review collection cleanup…**. On macOS the command is also in the **File** menu. Begin with the drive summary. A DJ who used two computers might see hundreds of entries under `D:` and `/Volumes/DJ-SSD`. Those counts help identify which disk to reconnect.

The report classifies recorded paths as Windows, macOS or unclassified. A drive letter, UNC share or macOS volume is a recorded location. The computer running the review can be different from the computer that recorded it. On Linux the entire operation is review-only, including when a Windows partition is mounted and readable.

| Evidence | How to interpret it |
| --- | --- |
| Known cloud or streaming location, online-only placeholder, or redirected folder | Protected. An audio file may still be in the provider’s account. Check the provider or its sync client before considering manual cleanup. |
| External disk, network share, another operating system’s path, unavailable parent or access error | Protected. Reconnect the disk or review from the computer that owns the path. |
| File absent from a reachable parent in the current user’s local Music folder | A possible dead reference. Only a supported host can confirm absence. The catalog record must also pass the origin and preparation checks below. |
| Two records with the same filename, title, duration or file size | These clues can also describe different edits of a track. They are insufficient to authorize a move. |
| Two eligible local references proven to point to the same file, or to files with identical verified contents | Review the proposed keeper and both paths. Cleanup moves the selected redundant catalog reference. Audio files remain on disk. |

### Review path spellings

On Windows and macOS, open the complete collection review and choose **Review path spellings…**. This separate action looks for existing catalogue entries that use different spellings of a single verified local file. It starts with nothing selected. Ordinary cleanup and imports never merge existing entries automatically.

- Windows checks drive-letter case, separators and an old XML slash before the drive. Folder and filename case stays significant. UNC shares, device paths, external drives, sync folders and files outside the verified Music folder stay protected.
- On macOS the spelling review considers NFC and NFD names only when both paths resolve to the same local file. During import, an exact path wins. A Unicode alternative must have the same device and file ID. Two distinct files with identical bytes remain separate.
- Select entire groups of up to 25 entries in total, including the keepers. **Review merge…** shows the retained ID and usable path, the other IDs, cue counts, play counts, playlist positions and history totals. A prepared or grid-locked entry keeps its identity. Compatible cues, My Tags and the Tag List position move to the keeper. Every playlist occurrence and history entry stays in order. The earliest date added wins and play counts add together.
- Conflicting metadata, analyses, hot cue slots, active loops, native associations and links to other features can block a group. Leave it separate until you have checked the conflicting data. Library Protection, loaded decks and pending library work disable the action.
- Confirm the local files and type the displayed `MERGE` phrase. Recordbox checks the selection and verifies a recovery archive before reserving the private library for the change. The app checks the device and file IDs of the private database and audio before and after backup. A replaced file, intervening library edit or failing write cancels the whole batch. After a successful merge, the app discards old Undo and Redo entries for those specific track IDs. **Restore Library** with the displayed archive is the undo path. It also rolls back later edits. Removed Tracks cannot undo a merge.

### What stays protected

Windows imports and relinks check for an exact path first. If it is absent, Recordbox also checks drive-letter case, a leading slash before the drive, and mixed separators in drive and UNC paths. One matching record keeps its identity. If several records match, choose an exact path. Only the separately confirmed spelling migration can consolidate existing entries. Ordinary import preserves folder and file names, including their case and Unicode spelling.

Recordbox looks for evidence that the reference was added by direct file import. Older records without that evidence, and records associated with other libraries, stay available for inspection. Preparation and library relationships such as cues, beat grids, ratings, playlists and play history also protect a record from the ordinary move to Removed Tracks. This matters even when two files contain identical audio.

recordbox creates a dated database backup before upgrading an older collection. Schema 5 indexes saved native ANLZ paths and still uses them to protect tracks during cleanup. If the older path data cannot be read, cleanup stops. Restoring a portable backup clears the restored tracks’ eligibility for automatic cleanup, since the backup may have come from another computer.

**Before upgrading to schema 6**, close other Recordbox windows and leave room beside the library for a full backup. New analyses keep a single waveform when a track moves to Removed Tracks and back. Existing waveforms convert on their first move or restore. Cleanup protects either format even if its browser preview is missing. Older Recordbox versions cannot open the upgraded library. Retain the pre-upgrade backup if you need to return to the older version. Restore Library can still read earlier cleanup archives and upgrades the extracted copy.

Cloud software can sync folders with ordinary names. Confirm that the Music folder is always local and outside any custom sync setup before requesting a content comparison or applying a selection. Start with the default review if you are unsure. A content comparison reads eligible files of matching size, up to 8 GiB per scan. Files left unverified by the scan cannot qualify based on their contents.

### Review, apply and recover

1. Review the drive counts and protection reasons. If a disk or provider is missing, use **Relocate** or reopen the collection on its original computer.
2. Select individual candidates. The selection starts empty. Review the exact count, paths and duplicate keepers. Each operation accepts at most 25 references.
3. Confirm you are reviewing the computer and local Music folder used for these imports and type the displayed confirmation. Recordbox rechecks the selection and creates a verified backup of its library before moving any selected reference. A stale selection or failed backup stops the operation.
4. To undo a move within 30 days, right-click **All** under **Collection** and choose **Restore Removed Tracks…**. For a full rollback, open **Preferences → Advanced → Database → Restore Library** and select the backup shown by the cleanup operation. Restoring a complete backup also rolls back subsequent library edits.

To open a separate audit of an AlphaTheta library, choose **Review rekordbox file locations…**. This closes Collection Cleanup. The audit and its separate write-back review are described in [Library health](LIBRARY-HEALTH.md).

Cleanup changes the current Recordbox collection. AlphaTheta Rekordbox’s native library, USB exports, provider accounts and audio files remain outside this operation.
