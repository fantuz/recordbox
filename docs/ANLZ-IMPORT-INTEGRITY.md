# ANLZ import integrity

The importer materializes effective PQTZ beat times by adding the signed
big-endian 16-bit header shift at section offset `0x12` to each raw millisecond
timestamp exactly once. Negative shifts are supported when the resulting beat
times fit the unsigned 32-bit millisecond field. Reject the entire grid on
overflow. A grid with any effective timestamp before zero is
left unimported: the audible grid model drops preroll beats, which would change
native PSSI's positional beat indices. It is not clamped or wrapped into an
incorrect imported grid. Supporting that case requires explicit preservation
of the source beat indexing. Workbench can still report those signed times as
read-only evidence. Classic USB import additionally checks the paired DAT and
EXT paths, anchors, count and checksum before using the PQT2 revision
`0x01000002` microsecond fractions. A newly generated PQTZ can continue
to write a zero shift because its timestamps are already materialized.

For a populated fractional mirror, validate the anchors and checksum against
the **raw** DAT records. Apply the signed millisecond shift once, then add the
matching microsecond remainder. An edited 56-byte header with cleared anchors,
count and checksum supplies no fractions. Bytes 48–51 store the one-based beat
index of an explicit bar origin, or zero for automatic numbering. Reject an
out-of-range origin. Desktop write-back preserves this field for whole-grid
nudges and blocks rebuilding a grid with an explicit origin or a cleared
mirror. USB export rechecks the cached DAT and EXT that will supply the
actual sections, including when a legacy segment grid matches DAT alone.
A conflicting path or stale mirror disqualifies the native grid and its
phrases. A legacy EXT can omit the mirror. Only DAT supplies PQTZ and
only EXT supplies PQT2 and PSSI. A newly generated USB grid uses automatic
bar numbering.

The [pinned public P016 and P053 pairs](https://github.com/Holzhaus/rekordcrate/tree/68cd702e9c78bde4b9eab477e0a7547a0cb69768/data/complete_export/demo_tracks/PIONEER/USBANLZ)
provide 368 and 257 unshifted beats. The originals and the reconstructed
sections cover the same two lists. The container test imports copies,
reopens the catalogue and checks every beat in a fresh export. It then
changes only the signed header in the copies. A +414 ms edit retains the
validated fractions. A -166 ms edit would put the first beat of each
track before zero, so neither list is imported and the raw cache survives.
Restoring zero must reproduce both timing sections byte for byte.
Other generated controls cover negative edits that stay in range and
the cleared desktop mirror. No physical player or music is required.

To reproduce the container check, set `RECORDBOX_TEST_ORACLES` to the
pinned checkout root containing the two DAT and EXT pairs under
`data/complete_export/demo_tracks/PIONEER/USBANLZ`. Run the following
command from the Recordbox repository root.

```sh
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox export::public_device_tests::public_dat_ext_pairs_survive_header_edits_and_catalogue_reload -- --exact --ignored --nocapture --test-threads=1
```

A synthetic 12-beat test takes a variable-tempo grid through the same
import, catalogue reload and fresh export. It starts on beat three,
resets the bar, steps from 120 to 128 to 112.50 BPM and applies a signed
−1 ms edit. It verifies the fractional timing, beat numbers and tempo of
every row. This checks the file representation. Confirmation of how
rekordbox itself writes an edited fractional mirror still needs a paired
capture from that application.

## Cross-project beatgrid checks

Use the same beat index when comparing the three projects. For example, a
100 ms DAT record with a +414 ms edit and a validated 999 µs remainder has
a playback time of 514,999 µs. The raw record still says 100 ms.

- [Prolink's full reply test](https://github.com/fantuz/prolink/pull/51)
  checks the raw DAT records in `0x4602`, including signed edits and a cleared
  mirror. The [long-session check](https://github.com/fantuz/prolink/pull/63)
  bounds the uptime counter separately. The [pinned companion](https://github.com/fantuz/prolink/commit/5bf59ade020f21931417005f2152b6fe65542e6e)
  keeps both checks and includes [Test Deck file isolation and RX3 session fixes](https://github.com/fantuz/prolink/pull/70)
  added after v0.8.3. [Hardware capture](https://github.com/fantuz/prolink/issues/49)
  remains a separate check.
- [Beatgrid Reconstruction](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/pull/22)
  reports raw and edited times separately. Its
  [native-clock tests](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/50f430774b3d9aa11086390b00026c27075a0c80/tests/test_native_clocks.py)
  cover the two public lists. The
  [shared scorer check](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/pull/29)
  detects differing implementations across repositories.
- Recordbox checks the complete classic import, catalogue reload and export
  in `public_classic_grids_survive_import_catalogue_reload_and_export`.
  The detector comparison below checks the playable output of the application
  decoder. Matching a saved list or the shared scorer alone cannot establish
  the correct musical phase or downbeat on new audio.

Native phrase reuse also requires every source PQTZ record to match the
audible grid at the same positional index, including bar beat and tempo,
within the documented millisecond quantization tolerance. A valid positive
shift can make the player extrapolate an additional audible beat before the
first source record. Its corrected grid is still imported, but native phrases
are then held rather than attached to the wrong beats; the existing phrase
analysis fallback remains available. Anchor equality alone is insufficient.

### Synthetic detector boundary checks

The `issue_234_` tests extend the [#222](https://github.com/fantuz/recordbox/issues/222)
clock checks to the fixes adapted from [Adam Sardo’s work](https://github.com/adamsardo/recordbox/tree/0a739b62f3a46dc28c3bf7fea891a5bfdfeee6e7)
in [f20e290](https://github.com/fantuz/recordbox/commit/f20e290fba82d4f5152896d3698f74b2a3d56f45).
Overlapping detections and a quiet tail exercise both directions of beat-list
extension. Extrapolated beat timestamps now use milliseconds throughout.
The test checks the sample positions, indices, tempos, bar numbers and phrase
starting point for 105 lists with 20,100 beats. The CI report
`issue-234-clocks.json` records skips, errors and drift.

A separate test moves a half-beat forward and backward around the 60, 61,
89, 90, 150 and 200 second boundaries at 44.1 and 48 kHz. MP3 fixtures
exercise the optional comparison reader’s APEv2 checks with Info, Xing,
VBRI and no lead frame. They verify stream timing and rejection of damaged
metadata without requiring the macOS decoder or any proprietary recording.

## Recovering a shifted beat in new analyses

A cut in a recording can move the kick while leaving the tempo unchanged.
After high-precision Auto or Dynamic analysis, Recordbox checks for one
sustained shift on an otherwise regular four-beat grid. It compares the
level and frequency balance of the attacks at each position in the bar.
At least three bars must support the old position and at least three must
support the new one. A section can return to its original timing.

The check leaves the model result alone when attacks compete, the tempo
varies, the break is brief or the evidence is weak. It keeps the measured
tempo, beat numbering and the model's usual delay relative to the attack.
A late shift can drop a final predicted beat at a quiet file boundary.
A complete replay verifies the adjusted list before use. Normal and
Classic skip this step. It runs on newly estimated grids, outside playback.
Import, manual grid edits and lock handling have no new write path.

## Beat timing and phrase boundaries

To compare a detector with a local reference, set `PREPDECK_GT` to a TSV
with one audio path, a tab and a semicolon-separated list of
`bar,centi-BPM,time` triples per track. Set `PREPDECK_GT_UNIT` to `ms` or
`us`, `PREPDECK_GT_MP3` to `legacy` or `rekordbox` and `PREPDECK_HP_MODE`
to 2 (Auto), 3 (Normal) or 4 (Dynamic). Run from the repository root with
the local models available.

```sh
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox hp_reference_grids -- --ignored --nocapture
```

A comparison requires at least one pair and fails if any pair is skipped
or disagrees. Supply strictly increasing nonnegative timestamps. The report
gives source and analysis rates, decoder skip and lead in frames, per-track
residuals at the chosen resolution, and maximum absolute error and drift
across the run. End-to-end drift is the last residual minus the first.
Missing or extra beats and invalid times make that drift unavailable for
the affected pair. Keep private audio, local library paths and captures
out of published logs.

The regular tests replay programmed sample positions at 44.1 and 48 kHz.
They check all 40 beats in each pickup variant and include a 128 to 86 BPM
step, a ramp and a four-second rest at 60, 61, 89, 90, 150 and 200 seconds.
These tests cover conversion and scoring. Measuring onset and downbeat
accuracy from audio still requires the separate detector comparison.

AlphaTheta exposes BPM/Grid and Phrase as separate analysis choices. Its Normal
mode targets tracks with relatively consistent tempo, Dynamic targets significant
tempo changes, and high-precision analysis enables Auto. Phrase analysis
identifies sections such as intro, buildup, breakdown and outro. The phrase
editor lets the DJ split a section or change its type.
[rekordbox 7.2.18 manual, pp. 14 and 237](https://cdn.rekordbox.com/files/20260807093645/rekordbox7.2.18_manual_EN.pdf#page=14)
· [PHRASE EDIT guide, pp. 2–5](https://cdn.rekordbox.com/files/20241203210634/rekordbox7.0.5_Phrase_Edit_operation_guide_EN.pdf#page=2)

Recordbox's beat engine estimates tempo, beat positions and downbeats. Its
high-precision path combines the legacy beat estimate with a downbeat network
and a bar-position decoder when the required models are available. The phrase
analyser then uses the audio and the resulting grid. Its regular-grid path
uses the first beat, bar phase and tempo. Changing tempo or resetting the
bar phase selects a fallback that compares energy in three frequency bands
across groups of bars. Reusing a compatible imported PSSI avoids running
either phrase estimator.

PQTZ gives each beat a time in milliseconds, tempo in hundredths of a BPM,
and position in the bar. A PSSI boundary refers to a **one-based position in
that list**. During DAT import, Recordbox adds a grid anchor when the bar
phase changes or the recorded timing diverges from the current tempo segment
by more than 1.1 ms. A gap large enough to insert or drop a beat during
segment expansion uses the finite source list. The display and editor start
the first phrase at its recorded beat, including tracks with a pickup before
that point. [Observed ANLZ beat-grid and song-structure fields](https://djl-analysis.deepsymmetry.org/rekordbox-export-analysis/anlz.html)

Changing the playing deck's grid supplies the exact new beat times to sync
and the metronome, including interior edits that leave the count, first beat
and last beat intact. The deck also retires an in-flight phrase result and
checks the native source against the new grid before analysing the audio.
Rapid edits share one pending refresh. A saved DJ phrase edit keeps its
assigned beat numbers and takes precedence over automatic results.

The eight-beat regression uses 120 BPM, a 17 ms global offset, a 40 ms timing
edit on beat 4 and a new downbeat on beat 6. It checks all eight timestamps and
bar numbers and places the masked PSSI chorus at **2.557 s**. Rebuilding the
same grid from BPM alone placed it at 2.517 s. A second fixture places four
beats at 0.1, 0.6, 2.1 and 2.6 s and checks that a six-second track retains
exactly four entries. These fixtures measure format and playback-grid fidelity.
Musical boundary detection needs audio with independently labelled phrases
to measure accuracy.

## PSSI framing

PSSI parsing recognizes versions 0 and 1 with 24-byte entries, validates the
declared section bounds and entry count, and rotates the XOR mask by the
version before interpreting masked payloads. Invalid framing or mood values
are rejected rather than becoming plausible phrase/cue metadata. Unsupported
sections retain the existing raw-section preservation behavior; this does not
add a writer for a new native format or establish native STEMS readiness.

The regressions use independently generated binary layouts. They cover
positive and negative grid shifts, zero-time boundaries, unsupported preroll,
unchanged zero-shift behavior, phrase-index mismatches after extrapolation,
masked and unmasked phrase versions, and malformed or unsupported headers.
They exercise the application parsers, not just a second copy of the masking
arithmetic. The complete application-test policy and remaining dependency
advisory baseline are described in [build checks](BUILD-AND-PACKAGING.md).

Public sources inspected on 19 November 2026:

- [Signed PQTZ shift discovery](https://github.com/teknopaul/vdj-ui/commit/7b33c57344c4cb6bb745d8f84dea445c732bc2a1)
  and [public timing regression](https://github.com/teknopaul/vdj-ui/blob/01a81a475ef1c4cebeba55325862741a82234891/tests/test_trakcrate_deckedits.cpp#L68-L77).
- [PSSI version/stride schema](https://github.com/dylanljones/pyrekordbox/blob/50b4604d98dfd52740aa9e76d80c3a32dfa451ba/pyrekordbox/anlz/structs.py#L246-L260)
  and [version-dependent mask](https://github.com/dylanljones/pyrekordbox/blob/50b4604d98dfd52740aa9e76d80c3a32dfa451ba/pyrekordbox/anlz/file.py#L123-L142).

Only format facts informed the independently written implementation. No
external implementation, proprietary executable, personal library or audio
fixture was copied. These tests do not certify every device or firmware.
