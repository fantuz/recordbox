# Auto phase recovery

[Issue 251](https://github.com/fantuz/recordbox/issues/251) describes two ways
the initial pulse can mislead the existing phase repair. The new check runs
only after the original repair abstains on a fresh Auto estimate. Dynamic
keeps its existing detector. The save path still checks for a locked grid
and intervening manual edits.

The ordinary fit at 44.1 or 48 kHz needs a rigid estimate with one distinct
attack per marker.
One abrupt change in spacing can signal a shifted passage. A second must
return to the opening clock. Fit each section separately over at least three
bars. Reject a continuing clock, inconsistent slopes, unclear bar accents,
changing instrumentation, missing hits or a competing subdivision. Require
either a near half-beat opening error or measurable cumulative drift. When
the offset is exactly half a beat, both the order of the boundary hits and
the recurring bar accent must support the chosen interpretation.
Within each complete bar in a section the downbeat must be more than 15%
stronger than each other beat. A partial bar at a cut contributes only to
the section averages.

Compare each section's own tempo with a second fit that shares a tempo
across the whole recording and allows a separate offset per section. Each
section contributes in proportion to its time span and number of attacks.
Reject a simultaneous jump and tempo change if the difference in fitted
periods accumulates beyond 12 ms in a section. Require every attack to
fit the common tempo within 6 ms. Extrapolate each clock across the cut.
Three bars of support for the previous pulse continuing or for the new
pulse already present before the edit make the boundary ambiguous.

The ordinary fit moves positions only. It preserves the model's beat count, beat
numbers and BPM metadata, including a small estimation error. Sections
already within 6 ms of the fitted clock stay sample-identical. Replay the
entire saved grid to catch invented beats before or after a shift.

### When rounding masks a straight clock

One full-model Auto run reported 138.86 BPM. Its rounded tempo placed the
last marker 2.21 ms from the predicted time, yet every marker lay within
two frames of the line through the first and last. The opening hit was
about 56 ms early relative to this line, converged on it before the edit
and then stayed separated by much of a beat. The accent fell on the
model's second beat throughout.

A separate check for this type of cumulative drift requires constant BPM
metadata and sequential bars. The tempo from the endpoints must round
to the same hundredth and each marker must follow the line to within
four frames. Only one jump with at least 36 attacks on each side qualifies.
The opening error must shrink by at least 12 ms to within 12 ms of the
reference before the jump. Every subsequent fitted beat must be at least
an eighth of a beat away from that reference. The fitted tempo may differ
by at most 0.25% in period, with the same slope and residual checks as above.

Every sliding group of four attacks must agree on one accent phase and
that attack must be more than 50% stronger than each alternative. Only
then can a fresh Auto estimate rotate all four beat numbers together.
A late shift may discard one terminal estimate if the next fitted beat
lies beyond the recording by over 6 ms and the last 40 ms are quiet
below −60 dBFS. No internal beat may be dropped. Dynamic and varying
tempo results skip this rigid-clock check. Existing saved grids remain
subject to the same lock and manual edit checks.

### When an advance exposes one more complete attack

In the 64-second brush example, a clock starting half a beat late
predicts 114 markers. Advancing the rhythm by a third of a beat leaves
115 audible attacks. Auto can now test one additional final marker after
the other fits decline. This check applies only to a fresh straight
estimate with constant tempo and sequential beat numbers.

There must be exactly one advance with at least 36 attacks on each side.
The opening estimate must be 42–58% of a beat late. Even one attack within
50 ms of any original marker rules out moving the grid. The advance must
lie between an eighth and half a beat with 12 ms of clearance at both
ends. Independent tempo fits and the shared period must support the edit
and rule out a continuing pulse on either side. Every sliding group of
four must agree with the original bar labels by the same 50% accent
margin as the long-drift check.

The preceding model beat must fall more than 6 ms before the start.
The next beat on both the model and fitted clocks must fall more than
6 ms beyond the recording. The first and last 40 ms must be quiet.
Only a measured attack can support the new last beat.
Auto keeps the tempo and bar sequence and
checks that the entire result replays. Ties, changes in instrumentation,
extra subdivisions, gaps and conflicting bar accents leave the estimate
unchanged.

The regression injects a late estimate into four 64-second rhythms at
107.35, 119.83, 127.26 and 138.60 BPM. At each of 44.1 and 48 kHz,
the corrected grids match all 527 programmed attacks, including 309
after the advance, at both 5 and 50 ms. There are no extra markers,
misses or wrong beat numbers. The unshifted counterparts and Dynamic
results stay unchanged. These numbers measure the correction given
that opening estimate. The independent CPU comparison below checks
which estimates the model actually produces.

## When Auto follows the hi-hats

[Issue 272](https://github.com/fantuz/recordbox/issues/272) covers a
different failure. An Auto estimate can follow the tempo accurately while
landing on bright hi-hats between the kicks. For a new Auto result with
changing per-beat BPM, check the existing band envelopes at 44.1 or 48 kHz.
The first predicted kick before the grid must fall outside the recording.
After an optional opening hat, every interval must contain a distinct
decaying low attack within 20 ms of its midpoint and a bright, weaker
attack within 20 ms of the right marker. The full sequence must cover
at least six bars. Each kick must resemble its position four beats earlier.
A consistently brighter position in the four-beat pattern, such as a snare
over the kick, must stand out across the whole track.

Only then can the estimate use the measured kick positions. The model's
tempo and bar numbers stay attached to each retained index. An unmatched
final hat can lose its grid marker only when the next expected kick falls
over 20 ms beyond the recording and the last 40 ms are quiet. A gap,
contradictory accent, additional attack or ambiguous endpoint leaves
the entire estimate in place. Dynamic, fixed-tempo repairs and the
[review panel](PULSE-COMPARISON.md) keep their existing behavior.
Check beat one by ear, since moving onto the kicks can still leave the
bar count out of phase.

## Refining early markers on clean attacks

[Issue 273](https://github.com/fantuz/recordbox/issues/273) describes a
smaller error on isolated drum attacks. After both phase checks abstain,
Auto can refine a new estimate from its adaptive model at 44.1 or 48 kHz.
A quiet lead-in at the first and last marker, at least six bars of markers
and a repeating pattern of low-frequency attacks are required.

For each marker that moves, the measured attack must be 6–20 ms later.
Fit the attack times to an independent straight clock with no more than
2 ms residual error on any attack. Its fitted time must also be 6–20 ms
later than the marker. This allows different corrections for individual
markers when the model rounds a fractional beat period.

A single tempo change can separate two such clocks, each supported for
at least three bars. The periods must differ by at least 5%. Keep the
transition markers untouched, even through a rest, and reject the
refinement if more than three bars lack uninterrupted support. No beat
is added, removed or renumbered. Existing unsupported markers in a break
may still need manual review. The model's tempo values stay unchanged.

## When Auto smooths a sharp edit

The varying model can spread one abrupt change across several intervals.
After the earlier checks decline, reuse the detected attacks. Require one
attack per marker, quiet first and last 40 ms, a single shift with an
optional return, and at least nine bars per section. The independent and
common clocks must explain every attack within 2 ms. The fitted shift must
be between an eighth and half a beat with 12 ms clearance at each end.
The same accent must dominate every sliding group of four by over 50%.

Only the first two markers at a cut may be over 20 ms off. Their error must
follow the direction of the edit, stay below a quarter beat and shrink by
over 12 ms at each step. Move only markers over 50 ms from the fitted clock
plus a 2 ms uncertainty margin. Keep all beat numbers and tempo values.
A repeating accent alone cannot distinguish beat one from a backbeat.

Replaying the Auto predictions from [PR 292](https://github.com/fantuz/recordbox/pull/292)
(Actions artifact `17857862640`) against the identical generated inputs
gave these ordered timing matches before and after this check.

| Edited program | Within 5 ms | Within 50 ms | Wrong beat numbers after, at 50 ms |
| --- | ---: | ---: | ---: |
| Brush advance | 59 → 61 | 113 → 115 | 115 of 115 |
| Brush delay | 56 → 57 | 113 → 114 | 0 of 114 |
| Holdout advance | 4 → 5 | 135 → 136 | 136 of 136 |
| Holdout delay | 4 → 5 | 135 → 136 | 136 of 136 |

Five markers moved. The opening sections stayed identical. One moved at
the start of the restored section of the delayed holdout, from 69.33 ms
late to 0.48 ms late. No existing match was lost. The brush advance and
its unedited control both start on beat four instead of one. This remains
an open bar-label problem. The replay uses saved predictions and synthetic
inputs only. The independent model comparison below also checks recordings.

## Evidence and scope

Run `python packaging/native_checks.py test --nocapture analysis::rb_hp::phase::`
after the native release test build. The fixtures inject a known estimate
and generate audio independently. The logs count ordered matches, extras,
misses and wrong bar labels at 5 and 50 ms, plus unchanged prefix and return
markers. These are tests of the correction stage. They do not measure the
installed model's ability to choose the right starting clock on real songs.

The Windows workflow also checks the two [credited recordings](FX-MUSIC.md)
for unintended changes. Without manual labels, the only claim is whether
any tempo could pass the new interval test. For an independent radio check,
set `RECORDBOX_PHASE_CONTROLS` to a directory containing at least two
permitted 44.1 or 48 kHz recordings, then run
`python packaging/native_checks.py test --ignored --nocapture recorded_controls_have_no_rescue_clock`.
It reads up to 180 seconds per file and logs counts only. A candidate is a
reason to inspect the grid, not proof of a timing error.

Track timing and bar identity separately, as in
[Beatgrid Studio's accent review](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/pull/32).
[Prolink](https://github.com/fantuz/prolink/tree/a551739f9d4cbe49faef36798873f2287b947dd6)
and the released-grid comparison retain their existing reference clocks.

## Independent model comparison

The Linux job in [Compare released grids](../.github/workflows/compare-grids.yml)
runs [phase_acceptance.py](../packaging/phase_acceptance.py) using the
[reconstruction adapter](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/tree/6d179fcfdd0f3fd9fe04f78cca8f2c28102d5bdb/tests/recordbox).
It builds the detector before the second fit and the proposed revision in
separate temporary directories, checks the input tensors for equality and
feeds the same 48 kHz PCM to both Auto and Dynamic. The adapter reports
model use and fallback per run. The installed application is untouched.

The labelled set has eight edits and ten controls of 64 seconds each.
The brush and jitter examples reproduce the reported timing patterns.
Two more rhythms change phase and return. Each has an unshifted control.
Six other controls cover bass on the offbeat, missing kicks, a short
decoy, a genuine tempo change, subdivisions and equal competing pulses.
For every labelled program the JSON artifact records ordered 5 and 50 ms
matches, extras, misses and wrong beat numbers. It separates matches in
the shifted and restored sections and tests exact marker equality before
and after the edit. A corrected opening can legitimately move an offbeat
prefix. Losing a matched onset outside the edit or losing a correct bar
label fails the check. At least one edited Auto case must gain displaced
matches at 50 ms with the model applied on both sides. Review the per-case
results before claiming recovery on either reported rhythm.

For a local check, pass `--radio /path/to/recording.ogg` and make `ffmpeg`
available. The script checks the SHA-256 of the pinned broadcast before
decoding three unlabelled 64-second windows starting at 8, 88 and 168
seconds. CI uses the generated programs. Every control grid, Dynamic grid
and supplied broadcast grid must match the baseline exactly, including
bar positions and tempo metadata. The pinned recording is by Gus Arnheim
& His Orchestra with Loyce Whiteman and Harry Barris. [Recording and provenance](https://commons.wikimedia.org/wiki/File%3AI_Got_The_Ritz_From_The_One_I_Love.ogg)

The temporary CPU probes use [madmom models](https://github.com/CPJKU/madmom_models)
from the Department of Computational Perception, Johannes Kepler University
Linz, and the Austrian Research Institute for Artificial Intelligence
(OFAI), under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/).
The [model data and filter banks](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/tree/6d179fcfdd0f3fd9fe04f78cca8f2c28102d5bdb/models)
are used only by this noncommercial comparison. The artifact contains
measurements and hashes. It excludes recordings, weights and binaries.
