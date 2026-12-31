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
to measure when frames reach the screen. The `repaint_causes` column lists the
repaint requests before each update ([below](#find-what-asks-for-a-redraw)).

With `--json`, each capture's `gap_breakdown` contains aggregate statistics
for groups with long gaps. Unrecognized step labels appear as `other`.
Older captures missing these timing columns still work with the ordinary
interval report.

## Find what asks for a redraw

From 0.11.10 each row also has `input_events`, the number of egui input events
delivered to that update, and `repaint_causes`, the source locations that asked
egui for a repaint since the previous update. A label is `file:line` in the
build that wrote the CSV: `src/...` for Recordbox, `egui-0.31.1/src/...` for egui
itself. Requests from the detached library window start with `library:`. A site
that asked several times shows `*n`. `follow-up` marks egui's second update after
an immediate request, when nothing new asked. No paths, positions or keystrokes
are recorded.

Several labels can share a row. The one with the shortest delay woke the update.
The labels don't record the delays. An update with input events can run with no
request at all, and so can one the window system asks for, such as an expose.

```sh
python packaging/analyze_frame_stats.py capture.csv --repaint-causes
python packaging/analyze_frame_stats.py capture.csv --repaint-causes --max-idle-fps 2
```

The report separates **idle** updates (transport stopped, no input events),
**input** updates and **playing** updates. For each it gives the updates per
second over the intervals ending in those updates, the most frequent labels with
their share of updates, and the updates with neither a request nor input. It also
lists the labels on the rows that end continuous playback gaps longer than
`--long-gap-ms`. Labels that are not source locations are counted as `other`.
`--max-idle-fps` exits with status 1 when idle updates per second exceed the
limit, and with status 2 when the capture has no idle updates. `--json` adds the
same aggregates under `repaint_causes`. Older captures without these columns
still work without `--repaint-causes`.

Screenshot runs (`--screenshot`) ask for a frame on every update, from
`src/feel_selftest.rs`. The report counts an update without input or playback
that such a request woke as **forced**, not idle, and gives the count as
`forced_updates`. `--max-idle-fps` says how many it left out, and exits with
status 2, saying why, when a capture has forced updates and no idle ones.
Captures from 0.11.14 and earlier label that request with its line in
`src/main.rs` (`src/main.rs:1252` in 0.11.14): add `--forced-cause` with that
label (repeatable; a file name alone, such as `src/main.rs`, matches every line
of it) to count those as forced too
([#317](https://github.com/fantuz/recordbox/issues/317)).

```sh
python packaging/analyze_frame_stats.py shot.csv --repaint-causes --max-idle-fps 2
python packaging/analyze_frame_stats.py old-shot.csv --repaint-causes --max-idle-fps 2 --forced-cause src/main.rs:1252
```

Inside a screenshot run, `PREPDECK_IDLE_PROBE=<seconds>` stops forcing frames at
frame 150, counts the frames drawn with nothing asking for that many seconds,
prints `idle: N frames drawn in S s …` with the last repaint causes and exits.
It accepts 0 to 60 seconds. Another value, such as `120` or `25s`, is refused at
the first frame with a warning on stderr and in the app log, and the run keeps
forcing frames, so it measures forced redraws instead of idle.

`egui-0.31.1/src/context.rs` after input is egui's own request for one more
update after any input event. A label in `src/app.rs` near `repaint_playback` is
the playback schedule, which asks once per frame at the redraw cap.

The `idle_window_stays_under_the_repaint_limit` test checks the idle rate without
a window. It loads four synthetic tracks on four stopped decks with the library
at 1512×921 in Performance mode. It follows egui's repaint requests like eframe
for six seconds without input. On a 2-core Linux VM no update ran in those six
seconds. The test fails above 2 updates per second, which leaves room for late
background work and catches a timer of 4 Hz or faster. A status message then
checks that the schedule and the labels see real requests. Set
`RECORDBOX_FRAME_UPLOADS_REPORT` to a folder to keep `idle-repaints.json` with
the rate and the top labels:

```sh
RECORDBOX_FRAME_UPLOADS_REPORT=reports cargo test --locked --manifest-path app/Cargo.toml --bin recordbox frame_upload_tests -- --test-threads=1
```

The test doesn't cover window-system redraws, the display rate or a real GPU.

## Check idle redraws and #134 in Windows Sandbox

Run this on TIM-N683, or on LENOVO-MAX if Windows Sandbox is unavailable there.
Windows Sandbox needs Windows 10/11 Pro or Enterprise with the optional feature
**Windows Sandbox** enabled. Each start is a clean Windows without your library.

1. Download the **Windows x86-64 ZIP** artifact for the release candidate from the
   CI run of the commit under test (the standard build, not CUDA 12). On the host,
   create `C:\rb-sandbox`, extract the ZIP into `C:\rb-sandbox\app` and create
   `C:\rb-sandbox\out`.
2. Save this as `C:\rb-sandbox\recordbox.wsb` and open it:

   ```xml
   <Configuration>
     <VGpu>Enable</VGpu>
     <Networking>Disable</Networking>
     <AudioInput>Disable</AudioInput>
     <MappedFolders>
       <MappedFolder>
         <HostFolder>C:\rb-sandbox</HostFolder>
         <SandboxFolder>C:\rb</SandboxFolder>
         <ReadOnly>false</ReadOnly>
       </MappedFolder>
     </MappedFolders>
   </Configuration>
   ```

3. In the sandbox, open PowerShell. Record the **idle** capture first: start
   Recordbox with a new CSV path, wait for the demo tracks, load one onto a
   deck, then leave the pointer outside the window and don't touch anything
   for 60 seconds. Press **Ctrl+Alt+Shift+F12** and wait for **Frame stats saved**.

   ```powershell
   cd C:\rb\app
   $env:PREPDECK_DATA = 'C:\rb\out\data'
   $env:RECORDBOX_FRAME_STATS = 'C:\rb\out\idle-d3d12.csv'
   .\recordbox.exe --renderer d3d12
   ```

4. Restart with a new path (`play-30fps-d3d12.csv`) and record the #134 workload:
   play the demo track, keep the pointer still for 10 s, sweep it over the
   waveform and library for 10 s, then keep it still for 10 s. Repeat at
   **Display rate** (`play-display-d3d12.csv`). In **Performance** mode, repeat both.
5. For each playing capture, take one more with mesh joining switched the other
   way. Direct3D 12 leaves it off by default: set `$env:RECORDBOX_MESH_BATCHING = '1'`
   (names ending `-joined`). OpenGL joins by default: set it to `'0'` (names ending
   `-nobatch`). Remove the variable afterward. The log line `graphics: mesh joining`
   confirms the setting.
6. If OpenGL starts in the sandbox, repeat steps 3–5 with `--renderer opengl`,
   with `opengl` in place of `d3d12` in the file names.
   The `renderer:` lines in `C:\rb\out\data\logs\recordbox.log` name the
   adapter. It is often the sandbox's virtual GPU or Microsoft Basic Render
   Driver, not the host's GPU. The log stays in the mapped folder after the
   sandbox closes.

On the host, from a Recordbox checkout:

```sh
python packaging/analyze_frame_stats.py C:\rb-sandbox\out\idle-d3d12.csv --repaint-causes --max-idle-fps 2
python packaging/analyze_frame_stats.py C:\rb-sandbox\out\play-display-d3d12.csv --repaint-causes --gap-spacing --gap-breakdown
python packaging/analyze_frame_stats.py C:\rb-sandbox\out\play-display-d3d12-joined.csv --baseline C:\rb-sandbox\out\play-display-d3d12.csv --gap-spacing
python packaging/analyze_frame_stats.py C:\rb-sandbox\out\play-display-opengl.csv --baseline C:\rb-sandbox\out\play-display-opengl-nobatch.csv --gap-spacing
```

How to read the result:

- **Idle:** the idle line gives updates per second and the labels behind them.
  The limit of 2 matches the CI test. Above it, the top label is the site to
  change. Many idle updates without a request or input point to the window
  system rather than to Recordbox.
- **#134:** `--gap-spacing` shows whether gaps above 40 ms still recur about
  every 167 ms. Compare the labels before those gaps with the playing labels. If
  they show only the playback schedule, nothing else asked for that update, so
  look after the request: waiting, presenting or the driver. If another label appears
  before most gaps, that site joins the schedule at the gap, for example a timer
  or a controller wake-up. Check that label in the source of the tested commit. A
  recurrence near 167 ms that disappears with mesh joining on, or appears only
  with it off, points to the per-mesh draws and uploads (#97). With Direct3D 12 a
  difference would come from draw calls alone. Joining on costs one extra
  tessellation per frame after the update, so compare `prev_cpu_ms` as well.
- Report the renderer line, refresh rate, redraw setting, Performance mode,
  pointer polling rate if known, and the summary lines. Keep raw CSVs private.
  The Sandbox adapter is not the host GPU, so treat a missing recurrence there as
  that adapter's result.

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
