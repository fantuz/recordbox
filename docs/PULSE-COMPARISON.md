# Reading the two pulse positions

Open **Pulse confidence** on a loaded deck. Try a passage with a consistent kick, then a breakdown.

- **A** follows the current beat markers. **B** falls halfway between each pair. At 120 BPM that is +250 ms. In a changing tempo the offset follows the selected interval.
- The underlined block follows the playhead. Each block shows a local vote in a window of up to 16 intervals. The percentage for a position counts its votes divided by all valid intervals. Ties and quiet intervals can leave the total below 100%. A percentage measures local support. It cannot establish the downbeat.
- **B attack** appears only when the window and the selected interval favor B and a nearby onset can be measured. It reports the measured time from A and the difference from halfway. For example, +260 ms with a +250 ms midpoint means the sound started 10 ms after halfway. The estimator searches locally on the first audio channel. It can decline if the sound is weak or ambiguous.

## Listen for the bass line

A louder offbeat bass note can dominate the quieter kick. When both positions have bass energy, a downward pitch sweep near the attack can help identify the kick. The scorer can also look closer to the hit when a previous note overlaps. These extra cues must recur in at least half of the complete pairs before changing votes. Some sustained conflicts receive no vote.

A bending bass, swing or a long drum tail can still be misleading. Check a passage with a clear kick and compare the bar accents before editing anything. The panel leaves the deck grid, tempo, bar labels and exports intact.

## Half-time and double-time

**Pulse rate** checks how often similar attacks recur. At a local 120 BPM the candidates are 60, 120 and 240 BPM. The B click is still a shift by half a beat at the original rate.

Each pair of grid intervals supplies four positions, two markers and their midpoints. A single recurring hit in the same slot can support half rate. Alternating hits support the current rate. Four comparable attacks support double rate. A second check uses sharp broadband onsets when the bass pattern is sparse. Repeated hi-hats, contrasting timbres and unbalanced levels can suppress a vote. The percentages show pattern support after these checks, including quiet pairs in the denominator. Only rates from about 54.5 to 240 BPM are evaluated. A rate hint requires support from every complete pair, with at least four pairs available. The scores measure repeated attacks. Even 100% support cannot establish the musical tempo. Gaps, unstable intervals and missing evidence can suppress the suggestion.

The panel shows how many complete pairs contain an attack. For example, **6/8 active pairs** means that the detector found an attack in six of eight pairs. Percentages still use all eight pairs. With fewer than four complete or active pairs the panel withholds percentages. Uneven spacing can prevent a rate estimate altogether.

When there is enough audio, the panel distinguishes no repeating pattern, partial support for one rate and pairs supporting different rates. Even seven agreeing pairs out of eight leave the choice open. Try a steadier passage or listen across the change. The review keeps the same window and never moves markers.

A kick played every other beat, regular bass subdivisions and syncopation can all suggest a different rate from the intended tempo. Listen across several phrases before adjusting the grid. The panel never applies a tempo change.

## Review the bar

**Accent review** follows A's existing four-beat count. With at least three complete groups, one position can stand out if all four attacks are present, one is clearly stronger than the others, and the same position wins in at least three groups with no conflicting winner. When the pattern has fewer strong kicks, you may instead see four counts. Each is the number of strong bass attacks at that grid position in four complete groups, in order from 1 to 4.

The panel checks marker spacing, label continuity and competing midpoint attacks. It hides uncertain patterns. Bass can accent beat three or a syncopation. Listen for a phrase boundary before treating any accent as beat one. The panel leaves numbering intact.

## Reproduce the checks

The [Beatgrid comparison tools](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/tree/main/tests/recordbox) contain the [release check](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/RELEASES.md), [Classic comparison](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/CLASSIC.md) and [human drum performance test](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/blob/main/tests/recordbox/GROOVE.md). The [workflow](../.github/workflows/compare-grids.yml) pins the tested harness. Run it manually with the full option to cover all 22 synthetic programs. Classic supplies an independent timing estimate for review. It can disagree on bar numbers, half-time or breaks and never overrides the panel.
