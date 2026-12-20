# Auto phase recovery

[Issue 251](https://github.com/fantuz/recordbox/issues/251) describes two ways
the initial pulse can mislead the existing phase repair. The new check runs
only after the original repair abstains on a fresh Auto estimate. Dynamic
keeps its existing detector. The save path still checks for a locked grid
and intervening manual edits.

A rigid estimate at 44.1 or 48 kHz must have one distinct attack per marker.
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

The fit moves positions only. It preserves the model's beat count, beat
numbers and BPM metadata, including a small estimation error. Sections
already within 6 ms of the fitted clock stay sample-identical. Replay the
entire saved grid to catch invented beats before or after a shift.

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
