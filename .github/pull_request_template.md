## What changed and why

<!-- The behaviour being fixed or added, and the issue it addresses. -->

## Tests

<!-- The regression tests added or run, and anything checked by hand (hardware, listening, platforms). -->

## Real-time checklist

Tick what applies; see [docs/ENGINEERING.md](../docs/ENGINEERING.md). Delete this section when the change touches none of these areas.

- [ ] **Audio callback:** no heap traffic, waiting, I/O or logging is added on the render path. `audio::realtime_tests` passes, and covers any new path.
- [ ] **Locks shared with the callback:** held briefly, never across I/O, allocation or a large drop.
- [ ] **Sound:** new parameters are smoothed, jumps and switches cross-fade, and nothing assumes a sample rate.
- [ ] **MIDI/HID:** performance controls act on the input worker without waiting for an interface frame.
- [ ] **Interface frame:** no file, decode or database work in `update()`; anything slow runs on a worker.
- [ ] **Database:** multi-row writes are one transaction, every result is checked, and locked sections are short.
- [ ] **Memory:** new caches and queues have a limit; large buffers are prepared in advance and allocated fallibly.

## Remaining limitations

<!-- What this change does not cover yet. -->

## Playback and library evidence

Name the affected deck, grid, export, controller or provider. Give the fixture and
baseline, audio continuity or preservation result and any physical or GPU check
still outstanding.

- [ ] I compared the applicable [engineering practices](https://github.com/fantuz/recordbox/blob/main/docs/development-practices.md) with the change and recorded evidence, exceptions and remaining risks for the current revision.
