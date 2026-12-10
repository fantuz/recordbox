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

## Check frame gaps after analysis saves

To investigate batch analysis, repeat the same workload on the same machine
with matching audio, renderer, playback cap and pointer activity. Use a
disposable Recordbox library. Compare a quiet run with the same batch while
playing, or compare two builds with the same batch started at the same point.

```sh
python packaging/analyze_frame_stats.py candidate.csv --baseline baseline.csv --analysis-saves
```

An analysis save is reported in the update that attempted it. Its potential
effect on pacing appears in the **following** interval, not the one before it.
The report groups those following intervals by playback mode, redraw cap and
pointer activity, then separates updates with and without an attempt. It
excludes dropped-row gaps and changes in the measured conditions. An attempt
does not mean a successful commit; the longest reported save and commit times
are shown separately. Treat small groups as observations, not evidence of a
regression. Use the lock and audio counters and separate traces to investigate
why a particular update ran late.

`--analysis-saves --json` adds aggregate statistics under each capture's
`analysis_saves` key. Older CSVs that lack the analysis columns can still use
the ordinary report. Neither output includes filenames or raw capture rows.
