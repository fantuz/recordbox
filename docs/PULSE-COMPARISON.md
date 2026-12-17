# Reading the two pulse positions

Open **Pulse confidence** on a loaded deck. Try a passage with a consistent kick, then a breakdown.

- **A** follows the current beat markers. **B** falls halfway between each pair. At 120 BPM that is +250 ms. In a changing tempo the offset follows the selected interval.
- The underlined block follows the playhead. Each block shows a local vote in a window of up to 16 intervals. The percentage for a position counts its votes divided by all valid intervals. Ties and quiet intervals can leave the total below 100%. A percentage measures local support. It cannot establish the downbeat.
- **B attack** appears only when the window and the selected interval favor B and a nearby onset can be measured. It reports the measured time from A and the difference from halfway. For example, +260 ms with a +250 ms midpoint means the sound started 10 ms after halfway. The estimator searches locally on the first audio channel. It can decline if the sound is weak or ambiguous.

## Listen for the bass line

A louder offbeat bass note can dominate the quieter kick. When both positions have bass energy, a downward pitch sweep near the attack can help identify the kick. The scorer can also look closer to the hit when a previous note overlaps. These extra cues must recur in at least half of the complete pairs before changing votes. Some sustained conflicts receive no vote.

A bending bass, swing or a long drum tail can still be misleading. Check a passage with a clear kick and compare the bar accents before editing anything. The panel leaves the deck grid, tempo, bar labels and exports intact.

## Reproduce the checks

The [Beatgrid comparison tools](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/tree/main/tests/recordbox) contain the [release check](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/RELEASES.md), [Classic comparison](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/CLASSIC.md) and [human drum performance test](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/GROOVE.md). The [workflow](../.github/workflows/compare-grids.yml) pins the tested harness. Run it manually with the full option to cover all 22 synthetic programs. Classic supplies an independent timing estimate for review. It can disagree on bar numbers, half-time or breaks and never overrides the panel.
