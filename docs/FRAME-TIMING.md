# Compare playback frame timings

Recordbox’s opt-in frame stats capture is useful for [Windows mouse-motion stutter (#134)](https://github.com/fantuz/recordbox/issues/134). It measures time between application updates, not display presentation timestamps or an exact cause of a redraw.

1. On the same device, executable and renderer, play the same track and leave the waveform zoom, window layout, refresh rate and redraw setting unchanged. For a focused comparison, leave FX and STEMS off.
2. Toggle frame capture with **Ctrl+Alt+Shift+F12** (Command+Option+Shift+F12 on Mac), or set `RECORDBOX_FRAME_STATS` to a new CSV path before launch. Keep the pointer still for ten seconds, sweep it for ten seconds, then keep it still for ten seconds. Stop capture with the same shortcut and wait for the save confirmation.
3. From a Recordbox source checkout, run:

   ```sh
   python packaging/analyze_frame_stats.py /path/to/recordbox-frame-stats.csv
   ```

   Use `--long-gap-ms 50` to change the threshold from the default of 40 ms. The comparison excludes dropped-row gaps, changes in transport or redraw setting, and intervals without a visible playing-deck schedule. It separates frames with window-relative movement, raw movement, both, or neither. Report the row counts and the renderer, redraw mode, refresh rate, and mouse polling rate if known.

Rows with pointer activity do not prove that the pointer triggered a redraw. Treat Display rate and capped runs separately; for any comparison that changes the renderer, use separate captures and change only that one variable. The report does not inspect audio or record mouse positions.

To compare two builds or settings, take a baseline and a candidate recording
on the same Windows PC. Keep the renderer, track, window size, output device,
sample rate and audio buffer fixed unless one of those is the variable under
test. No CDJ is required. Match the still/sweep/still workload and repeat both
runs if results are close. Do not mix captures from different PCs or tracks.

```sh
python packaging/analyze_frame_stats.py candidate.csv --baseline baseline.csv
```

This compares p95 update interval and the share of long gaps only within the
same playback mode, redraw rate and pointer-event group. Unmatched or sparse
groups are shown without a delta (default: at least 120 intervals in each
capture). A negative delta means the candidate took less time or had fewer
long gaps; it is not proof of what caused the difference.

Add `--json` to export a versioned summary for comparison in scripts. It contains
aggregate interval counts, matched deltas and exclusions, not filenames or raw
frame rows. `redraw_fps: null` means Display rate. The measurement is time between
application updates, not frames presented by the GPU.

## Investigate slow playback redraws

Take separate still, sweep and still-again captures at 30, 40 and 60 fps and at
Display rate. Record the renderer shown at startup, the monitor refresh rate
and the mouse polling rate. Repeat under the other renderer with the same
build. For each matched pair, run

```sh
python packaging/analyze_frame_stats.py candidate.csv --baseline baseline.csv --gap-breakdown --gap-spacing
```

`--gap-breakdown` examines gaps longer than 40 ms by default in both captures.
An interval ends when an update starts. To investigate a 50 ms gap, subtract
the **preceding** row's `update_ms`. If that row spent 3 ms updating, 47 ms
remains outside the measured update. That time can include normal pacing,
event-loop waits and rendering. The report also counts the longest measured
step in each preceding update, such as MIDI or recorder polling. A longest
step can still be short. The ending row's `prev_cpu_ms` estimate overlaps the
update, so it is reported separately.

Compare the groups with and without pointer motion. Pointer transitions count
gaps where the two rows have different activity categories. Audio timeout
and over-budget counts are the ending rows' counter deltas. The counters
are sampled during updates and cannot establish exact callback timing.
`--gap-spacing` shows whether the roughly 167 ms recurrence in #134 returns
under steady conditions in the candidate. Use a separate presentation trace
to measure when frames reach the screen. Identifying a redraw trigger needs
additional event-loop instrumentation.

With `--json`, each capture's `gap_breakdown` contains aggregate statistics
for groups with long gaps. Unrecognized step labels appear as `other`.
Older captures missing these timing columns still work with the ordinary
interval report.

## Measure display intervals independently

For #134, use a tracing tool that records when new frames reached the display.
Choose a continuous stretch of steady playback in the external trace. Filter
to **one Recordbox process and one main-window swap chain**. Exclude submissions
that never reached the screen. Keep idle or resumed playback, pointer sweeps,
other windows and changes of refresh setting in separate captures. An app
update, a render duration or a request to present cannot supply this timestamp.

Export a UTF-8 CSV with the single header `display_time_ms`. Use one absolute
or elapsed timestamp in milliseconds per displayed frame from the same clock.
To let the analyzer check the process and swap chain, retain both identifiers
as in this synthetic example.

```csv
display_time_ms,process_id,swap_chain
8000.000,42,main
8016.667,42,main
8066.667,42,main
```

Use non-negative decimal milliseconds with up to six fractional digits.
At least two timestamps must increase strictly, in capture order. Extra columns,
duplicate times, changing identifiers and captures over one million rows
are rejected. With a single column, the operator must verify stream identity.

```sh
python packaging/analyze_frame_stats.py app.csv --display-times display.csv
python packaging/analyze_frame_stats.py app.csv --baseline old-app.csv --display-times display.csv --baseline-display-times old-display.csv --json
```

The example yields two display intervals of 16.667 and 50 ms, with one over
the default 40 ms threshold. The separate `external_display` report gives
percentiles, maximum interval, gap count and median spacing between successive
long gaps when at least two occur. It omits identifiers and raw timestamps.
The app and display clocks are independent. No rows are paired across traces,
and the app's transport and pointer filters apply only to the app CSV.
Differences between these distributions cannot identify a renderer fault
or a redraw cause.

## Check frame gaps after analysis saves

To investigate batch analysis, repeat the same workload on the same machine
with matching audio, renderer, playback cap and pointer activity. Use a
disposable Recordbox library. Compare a quiet run with the same batch while
playing, or compare two builds with the same batch started at the same point.

```sh
python packaging/analyze_frame_stats.py candidate.csv --baseline baseline.csv --analysis-saves
```

Queued full-track saves report the worker's save and commit duration in the
update that receives its reply. Those durations can overlap earlier frames.
The frame analyzer groups the **following** intervals by playback mode,
redraw cap and pointer activity and separates updates with and without
attempts. It excludes dropped rows and changes in the measured conditions.
Check the UI step, lock and audio timeout counters independently. A long
worker commit alone does not establish a display delay.

For a repeatable software check, the
`hundred_track_queued_saves_match_direct_results_and_report_ui_time` test
compares two sets of 100 synthetic saves. Set
`RECORDBOX_LIBRARY_REPORT_DIR` to write `analysis-writer.json` with p95
and longest direct calls and UI polls. Direct calls include preview creation.
Polls include both submission and acknowledgement samples. These measure
individual calls. For end-to-end pacing, collect separate traces on each
storage type with playback, scrolling and the same 100-track batch on both
builds.

`--analysis-saves --json` adds aggregate statistics under each capture's
`analysis_saves` key. Older CSVs that lack the analysis columns can still use
the ordinary report. Neither output includes filenames or raw capture rows.
