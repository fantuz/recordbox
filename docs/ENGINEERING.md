# Engineering Recordbox's live paths

Audio must keep playing when the window is busy. A responsive window, a responsive controller, and an uninterrupted audio callback are three separate things. Measure each before attributing a stall to the others.

| Area | Current design | Rule for changes |
|---|---|---|
| Audio ([rendering](../app/src/audio.rs), [effects](../app/src/fx.rs)) | The output callback renders decks, sampler and effects. Some shared state still uses time-budgeted lock attempts, with counters and deck recovery fades. | Do not add I/O, allocations or unbounded work to the callback. Build big buffers and DSP state before use; move destruction of large state off the real-time path. Count lock misses rather than waiting longer. |
| Controllers ([MIDI engine](../app/src/midi.rs), [mapping](../app/src/midi_map.rs)) | The worker applies selected controls directly to the engine; others still go through the UI. Some feedback also runs independently of UI drawing. | Keep transport events ordered and bounded. Coalesce values where only the latest matters, not note-on/off pairs. Treat hardware support, replay tests and physical testing as separate claims. |
| Window ([frame loop](../app/src/main.rs), [frame timing](../app/src/frame_stats.rs)) | An egui frame handles graphics, some commands, and portions of library work. The UI can run late without the audio thread missing its own deadline. | Don't add synchronous disk or network work to a per-frame path. Cache expensive rendering inputs, keep pointer and keyboard interactions working, and test moving input as well as idle frames. |
| Library ([database](../app/src/db.rs)) | SQLite uses WAL, with a background connection handling passive checkpoints. Some library reads and writes still use the UI connection. | Use a transaction or nested savepoint for coupled changes, surface failed writes, and verify rollback by reopening a fixture. Keep review, backups and I/O out of the write transaction where consistency allows. |

## Audio and controller review checklist

- Check different output rates and buffer sizes, including a rate change. Allocate delays for their wall-clock duration, cap memory explicitly, and test the emitted signal; checking buffer length alone isn't enough.
- Check idle, play, seek, pause, loop wrap, and stop. Run a stepped knob sweep and reverse direction mid-sweep. Separate intentional chopping or pitch changes from unintended clicks.
- For a realtime change, measure lock misses and callback overruns with a busy library or UI. A smooth offline render does not prove the driver and real devices keep their deadlines.
- MIDI tests should replay raw packets, including first messages, reversals and missing messages where relevant. Check paused and playing states, both decks, and the hidden window. A saved mapping round trip and an on-device timing test prove different things.
- For an app-wide design change, identify which thread owns each state, which channel carries it, and what happens if the producer or consumer stops. Treat engine/window lifetime separation and full UI-independent control as open work ([#130](https://github.com/fantuz/recordbox/issues/130), [#117](https://github.com/fantuz/recordbox/issues/117)), not as current guarantees.

## Reproducing and recording results

Use the repository's [build and packaging guide](BUILD-AND-PACKAGING.md) and [playback performance guide](PLAYBACK-PERFORMANCE.md). Record the exact commit or ZIP, OS, output backend, device rate and buffer, graphics renderer, and controller/driver where applicable. Use synthetic audio and a disposable library for portable regressions. For loud-signal tests, use a synthetic render or a low hardware monitoring level. When sharing frame statistics or logs, exclude library paths and other personal data. Distinguish a failed local check, a failing CI job, missing hardware coverage, and a verified regression.
