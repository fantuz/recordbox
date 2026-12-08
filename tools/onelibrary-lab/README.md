# OneLibrary write-safety lab (synthetic fixtures only)

This tests the staging boundary for [Recordbox #144](https://github.com/fantuz/recordbox/issues/144).
It does not implement OneLibrary encoding, encryption, or hardware support.
It is not built into the app or linked to an Export or Device Sync action. Its
filename and SQLite schema are lab-only and are not recognised by rekordbox or
a player. It rejects the actual `exportLibrary.db` filename, unsupported schema
versions, nonregular files and fixtures with SQLite sidecars.

## Run

Use a temporary directory on your computer; do not use a USB or a real catalog.
Paths below are names for new directories.

```sh
cd tools/onelibrary-lab
python3 stage_fixture.py fixture lab-source
python3 stage_fixture.py stage lab-source/recordbox-onelibrary-fixture.sqlite3 lab-output \
  --folder Set --name Demo --track 2 --track 1 --track 2
python3 -m unittest -v
```

The source is read only. The lab makes a private bounded snapshot, applies one
playlist addition transactionally, checks SQLite integrity and foreign keys,
and reopens the result to verify order and repeated tracks. It refuses sibling
name collisions and missing references. It does not replace existing output.
Existing content is checked with synthetic metadata sentinels, not real cues or
history fields. An interrupted copy is not published under the final name.
There is no publish-to-device operation.

## Before adding a real adapter

1. Use minimal, disposable exports made by official rekordbox and record the
   app version. First compare catalog, auxiliary files and media references
   with an independent reader. Do not redistribute private media or secrets.
2. Document a version-specific, appropriately licensed writer basis. Identify
   which fields must be carried forward, including order, repeated tracks,
   cues, analysis references and history. Treat matching names and mixed
   formats as conflicts to review, not permission to overwrite a catalog.
3. Open a staged copy in official rekordbox, then test browse, load and play on
   a named OneLibrary-compatible player and firmware. Re-verify the input
   classic and OneLibrary catalogs and test interrupted writes on copies
   before considering an opt-in device-writing workflow.

[AlphaTheta’s USB export guide](https://cdn.rekordbox.com/files/20251021171528/USB_export_guide_en_251007.pdf)
documents the two formats and the risk of replacing an existing OneLibrary
when converting a classic export. [pyrekordbox’s OneLibrary format notes](https://pyrekordbox.readthedocs.io/en/latest/formats/onelibrary.html)
describe the real SQLCipher database. No upstream code, schema or credentials
are copied by this lab.
