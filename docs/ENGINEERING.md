# Engineering Recordbox's live paths

Audio must keep playing when the window is busy. A responsive window, a responsive controller, and an uninterrupted audio callback are three separate things. Measure each before attributing a stall to the others.

| Area | Current design | Rule for changes |
|---|---|---|
| Audio ([rendering](../app/src/audio.rs), [effects](../app/src/fx.rs)) | The output callback renders decks, sampler and effects. Some shared state still uses time-budgeted lock attempts, with counters and deck recovery fades. | Do not add I/O, allocations or unbounded work to the callback. Build big buffers and DSP state before use; move destruction of large state off the real-time path. Count lock misses rather than waiting longer. |
| Controllers ([MIDI engine](../app/src/midi.rs), [mapping](../app/src/midi_map.rs)) | The worker applies transport, mixer, jog, hot cue, loop, Beat Jump, BEAT SYNC, MASTER and deck COLOR controls directly to the engine, rides Beat FX LEVEL, and hands Beat FX ON, FX MODE, effect, beat and the unit BEAT controls to their owner thread ([below](#controller-presses-without-a-frame-117)); others still go through the UI. Some feedback also runs independently of UI drawing. | Keep transport events ordered and bounded. Coalesce values where only the latest matters, not note-on/off pairs. Treat hardware support, replay tests and physical testing as separate claims. |
| Window ([frame loop](../app/src/main.rs), [frame timing](../app/src/frame_stats.rs)) | An egui frame handles graphics, some commands, and portions of library work. The UI can run late without the audio thread missing its own deadline. | Don't add synchronous disk or network work to a per-frame path. Cache expensive rendering inputs, keep pointer and keyboard interactions working, and test moving input as well as idle frames. |
| Library ([database](../app/src/db.rs)) | SQLite uses WAL, with a background connection handling passive checkpoints. Some library reads and writes still use the UI connection. | Use a transaction or nested savepoint for coupled changes, surface failed writes, and verify rollback by reopening a fixture. Keep review, backups and I/O out of the write transaction where consistency allows. |

After startup and migration the UI connection requests zero wait for SQLite
locks. Reads and admitted writes can still take time. Other connections have
their own timeouts. A preferences save tries immediately, then retries the
latest settings every 100 ms for up to five seconds while the UI is running.
Restore cancels pending retries. A permanent failure is reported through the
library write-error queue. Other edits can still fail when the library is busy.

When saving a playlist from a selection, Tag List, history, Automix, Related
Tracks, a planned mix or a browser list, the UI tries the write immediately.
Recordbox commits the new playlist and its ordered entries together. A busy
library or failed insert leaves the source available for another try. Manual
device history import includes the Histories folder in that transaction. For
playlist files, the first save covers tracks already in the collection. Files
that need importing still arrive in a separate background step.

Play counts and their history entries commit together. Importing a browser
XML tree saves the tracks, folders and ordered playlists in one transaction.
Active Censor only applies an insert or deletion to the deck after the save
succeeds. Edit renders use a fresh filename and never replace an existing
catalog entry. If the library save fails, the audio file remains on disk and
the track, grid, cues, tags and matching links roll back together.

Restoring a removed track rebuilds each affected playlist once. It preserves
the order of repeated entries and places entries beyond the current length
at the end. A failure in any playlist rolls back the whole track restore.
Removed Tracks reuses a snapshot while open and verifies the identities of
selected entries before permanently deleting them.

The [collection import worker](../app/src/app/collection_import.rs) handles
one standalone XML collection or desktop sync at a time ([#65](https://github.com/fantuz/recordbox/issues/65)).
It reopens the existing private library without creating or migrating a file.
Parsing, media inspection and the import transaction run on that worker.
After commit it collects paths, releases the SQLite reader, then checks
file stamps. The UI reloads current rows using those observations, checking
only paths missing from the snapshot. It still reads the collection, cues,
tags, previews and playlists on the UI connection. A refresh failure after a
commit must tell the user that the import was saved.

Until that refresh, even an unlocked database may contain newer metadata
than the displayed rows. Reject whole-track saves during this interval,
restore any optimistic row edits and leave Undo untouched. The
`stale_row_edits_cannot_overwrite_a_commit_before_import_refresh` test
holds a worker on both sides of the commit and retries after refresh.

Regular file imports remain incremental. A failed playlist append leaves
already committed tracks in the collection. Incomplete imports and worker
disconnects report an error. Retrying adds only missing playlist members.

Restoring a library backup also runs on workers ([#65](https://github.com/fantuz/recordbox/issues/65)).
One stages and checks the archive on a private copy. A second opens its own
connection to the active library, writes the copy of the present library
first, then copies the snapshot in as one write transaction. Cancellation,
a failure or another writer busy for 30 seconds rolls it back. Before handing
over, the UI connection switches to `query_only`, so no edit can reach the
restored library before the UI reloads it. Queued edits and saves stay paused,
and the UI lifts `query_only` when the worker reports. The
`restore_worker_tests` trace the UI connection and cancel a held restore.

The checkpoint worker normally runs a passive checkpoint. If it has copied
every frame, the data version has stayed unchanged since the previous tick
and the WAL still exceeds 64 MiB, it attempts a truncating checkpoint with
zero lock timeout. A busy reader or writer can defer this until a later tick.

During collection import, cleanup, desktop write-back or recovery, the UI defers completed
analysis, stem keys and the latest preferences. USB export and stem key
workers can queue four messages each before waiting. Progress labels may
be skipped while completed results stay ordered. When maintenance ends,
the UI restores the remaining retry budget and checks the track and its
protection state again. An expired result remains expired. A different
process holding a database lock cannot extend a retry.

Up to 128 cue edits and play credits can wait in memory. The UI retries one
per frame in a fresh transaction, with a five-second busy budget per entry
once it reaches the front. Known maintenance and active cue drags pause
that budget. The original track path and targeted cue must still match.
Repeated edits to a pad can share one Undo step. Plays retain their dates
and timestamps. Manual cues take priority over automatic analysis cues.
Only committed changes update the deck and Undo. Errors, stale edits and
queue overflow are visible. Replacing the library cancels waiting edits.

The 30,000-row poll regression checks 120 polls against a 50 ms ceiling.
The separate `full_library_frames_keep_edits_and_analysis_through_a_writer`
test runs the egui update and tessellation with pointer motion and 30,001
tracks. A second connection holds a WAL write transaction past the usual
analysis deadline. Each of 122 contended frames must spend less than 50 ms
in profiled UI SQL. The test then reopens the library to check the waveform,
cue, play and preferences. Set `RECORDBOX_LIBRARY_REPORT_DIR` to record
`writer-frames.json` with baseline, held and resumed timings. SQLite profile
times have millisecond resolution. Total frame time also includes non-SQL
work and scheduling. The fixture excludes GPU presentation and simulates
the writer lock without running a native library conversion.

### Queued analysis saves ([#189](https://github.com/fantuz/recordbox/issues/189))

The analysis pool records source size and modification time before decoding.
It prepares the preview after decoding. At most two completed results wait in
the channel, each limited to 32 MiB of allocated payload. Producers blocked
on send retain their working-memory reservations. One further result can be
in flight or waiting to retry. The UI only polls the reply.

The [analysis writer](../app/src/app/analysis_writer.rs) reopens the active
Recordbox `library.db` without creating or upgrading it. Each attempt checks
the audio file before reserving the writer, then checks the current track,
path, grid, lock, manual key and cues in a fresh immediate transaction.
A busy writer waits at most 10 ms per SQLite busy handler on this worker.
The UI schedules retries 25 ms apart for up to 750 ms. Known maintenance
pauses the deadline. Permanent errors roll back and are reported.

Only the acknowledgement publishes measured fields, preview, cues and deck
updates. A new edit of the same track's cues waits for that reply. Full-row
edits during the save are refused visibly to avoid overwriting a fresh
measurement. An unsuccessful track edit restores the visible row and leaves
Undo history unchanged. Quit and restore wait for the admitted transaction
while frames continue. Key-only, direct and USB saves retain separate
admission rules. See the [measurement procedure](FRAME-TIMING.md#check-frame-gaps-after-analysis-saves).

### Live FX handoff ([#171](https://github.com/fantuz/recordbox/issues/171))

The output callback owns the running DSP during playback. Ordinary UI edits
and diagnostics never borrow the live rack. Continuous level, beat value,
fixed TIME and single-mode knob changes use an atomic snapshot. The UI
prepares missing channels, optional cores, Pad FX, Release FX and Merge FX
outside the transfer guard. A route change queues the full settings and
any new storage together. A subsequent knob edit follows the queued route.

At the start of a period the callback makes one nonblocking attempt to
receive a pending edit. If the UI is busy the previous wet route continues
to render. Existing channels keep their delay history. A device-rate
change replaces the whole rack only after preparation succeeds. Allocation
failures back off for five seconds at that rate. Replaced buffers and
sample tables return to the UI for destruction. The callback publishes
diagnostic and Merge FX feedback separately, without waiting for readers.

Eight distinct changes can wait for audio. Continuous rides during a hold
update the last pending state. On overflow the latest complete state
supersedes all pending changes. This can skip short gestures but prevents
an old press replaying after a release. Leaving Performance cancels queued
gestures. Offline players without output consume their own publications.
Panic recovery and repair of quarantined buses still require exceptional
exclusive access to the rack.

The [Echo prototype](FX-OFFLINE-RENDER.md#audio-owned-echo-handoff-test)
is separate from the production tests. Run `audio::live_fx_controls::tests`
to stall a snapshot writer or both transfer guards for 64 callback periods
and then drive 128 control or assignment changes. Each wet period must match
a direct render, differ from the dry render and incur zero heap traffic or
missed rack locks. `fx::live::tests` covers ordered presses, saturation,
retirement, rate failures and audible color tails. `mfx::tests` checks
sample ownership and cancellation across delayed feedback. These are
device-free regression tests. They do not measure driver latency.

### Controller presses without a frame ([#117](https://github.com/fantuz/recordbox/issues/117))

The MIDI and HID workers apply these controls within the message's own handling, with or
without the row's Fast option. They do not wait for a window frame, so they also act while
the window is minimised, hidden, covered or stalled:

| Path | Controls |
|---|---|
| Worker, as before | PLAY/PAUSE, CUE, STOP, hot cues, sampler pads, mixer faders and EQ, TEMPO, master level, jog, drum pads, headphones |
| Worker, new in 0.11.10 | LOOP IN, LOOP OUT, RELOOP/EXIT, RE-TRIGGER, AUTO and 4-BEAT LOOP, BEAT LOOP buttons and pads, LOOP 1/2, x2 and the loop size rotary, Beat Jump pads, pages and banks and fixed jumps (playing, stopped or with a loop), BEAT SYNC with the follower's tempo and its jump onto the master's beat, MASTER, and the COLOR knob of deck channels 1–4 |
| Worker, new in 0.11.11 | Beat FX LEVEL/DEPTH, as a ride the next audio period plays ([below](#beat-fx-level-without-a-frame)) |
| Worker, through the switch owner (from 0.11.14) | Beat FX ON, effect select and beat select; after 0.11.14 also the unit's BEAT buttons and BEAT rotary, FX MODE and an effect chosen directly (`FX1-1Select.ECHO` and similar) ([below](#beat-fx-on-effect-and-beat-without-a-frame)) |
| Interface | TAP and Release FX, COLOR on the master and sampler channels, CFX select, the Beat FX beat target selectors, Q, SLIP, REVERSE, key shift and KEY SYNC, tempo range and reset, PAD FX, SLICER, memory cues, LOAD, library and panel controls |

GRID ADJUST and GRID SLIDE ([#321](https://github.com/fantuz/recordbox/issues/321)) are held
on the worker: while one is held, the deck's jog counts go to [`grid_jog`](../app/src/midi/grid_jog.rs)
instead of the record, so no scratch or bend starts, with or without a frame. The grid edit
writes the library, so the interface applies the counted turn in its next frame with the grid
panel's operations (a hold undoes as one click of the panel's button, a locked grid is refused); a minimised window applies
it when frames resume. A lost release goes through the same momentary hold as CUE.

One code path serves both threads. [`deck_actions`](../app/src/deck_actions.rs) holds the
quantize, loop, jump and sync calculations that the interface's own buttons call. The
interface publishes the inputs those calculations read in each frame's snapshot: Q, the
quantize types and values, REVERSE, the track length and BPM, the loop points, the loop
size, the BEAT SYNC switches and rules, MASTER and whether each deck's COLOR passes. The
engine grid carries each beat's BPM beside its time, so BPM-dependent results are exact.
The worker refuses, and the interface applies the press instead, outside Performance, with
nothing loaded, with a one-beat grid or while a hot cue or loop entry is scheduled.

Interface state a worker press changes, such as the loop points, the loop size, a stopped
deck's cue point, the Beat Jump page, BEAT SYNC and MASTER, waits in the hub with the press's sequence number.
The interface takes it over exactly once before it publishes deck controls, snapshots its
decks or applies its own loop, jump, SYNC or MASTER press (`absorb_worker_state`). Until then the worker reads its own newer values instead of
the snapshot's, and a frame never puts back an older value. A change made for one track is
never taken over onto a deck that has loaded another. The queued event for such a press is
a mirror: the interface does not apply it again, and only shows messages. A deck's COLOR
knob uses the mixer's pending-value overlay, as the faders do. While the master's TEMPO
fader moves, followers take its new tempo on the worker, and the interface publishes the
same pending master tempo.

A press still keeps its order behind an earlier press for the same deck that waits for the
interface, as Beat Jump already did. After 50 ms without a frame that hold no longer
applies, so a loop or sync press is not lost behind an interface-only press, with one
exception. A queued interface press that changes what the worker reads for that deck (Q,
SLIP, REVERSE, TEMPO RESET, a memory cue call, or a Beat Jump page the worker refused) keeps
the deck's worker presses behind it whether or not frames run. Otherwise they would act on
the old value. The `midi-leds` thread drains the interface queue every 33 ms while no frame
runs (`drain_hidden`). It applies a held-back worker press while that press is still within
the 500 ms transport age and nothing above holds it, drops stale presses as the interface
would, coalesces superseded tempo, COLOR and FX level positions, and puts everything else
back in order before any newer press can be queued. It also refreshes BEAT SYNC followers,
so a master on a tempo-changing grid keeps carrying them.

Interface-only performance presses wait for a frame and expire after 500 ms: loop, jump,
sync and FX presses as before, and also Q, SLIP, MASTER TEMPO, tempo range and reset,
memory cues, hot cue delete, LOAD and track search, pad modes, grid halve and double, the
STEMS buttons and the FX mode, AUTO and assign buttons. None of them replays when frames
resume. Releases, switch positions such as the FX assign switches, CUE, library browsing
and continuous controls are kept until the interface applies them.

`midi::hidden_replay_tests` replays a two-deck controller capture for 1.2 s with no frame
and checks every loop, sync, jump and COLOR result as each message returns, then that
resuming frames changes nothing. `midi::worker_actions_tests` compares the interface and
worker results on a grid with tempo changes, with Q on and off, playing and stopped, and
checks the drain, its coalescing and that a mirrored press is not applied twice.
`midi::hidden_order_tests` checks a page press before a jump pad, a Q press before LOOP IN
and stale Q and SLIP presses with no frame, and that the drain keeps the queue's order
while another thread routes presses.
`deck_actions::tests` covers the shared calculations. These are device-free tests. Pad to
sound latency, lamps and real controllers need a physical check.

#### Beat FX LEVEL without a frame

The interface remains the only writer of the other live Beat FX settings (`live_fx_controls`), so a
controller's LEVEL/DEPTH knob rides on top of them instead. The worker works out the knob's
row as the interface would (in single mode only the first knob counts) and stores the level
with the message's number (`Controls::ride`). Each audio period applies every ride newer than
the newest controller message the settings it has include: the interface publishes that
number inside the same revision as its rows, and a route carries it too (`Route::absorbed`).
Once the interface has handled the message, its own rows rule again, a later mouse edit
included. Rides are tied to their controller hub: settings published for no hub or another
one never take them, and a new hub has the settings published again. Outside Performance,
with an external mixer or while a Numark controller routes FX1, the interface applies the
knob as before. Beat FX ON, select and beat have their own owner ([below](#beat-fx-on-effect-and-beat-without-a-frame)). `audio::live_fx_controls::tests` covers rides,
retirement and the hub check; `midi::hidden_replay_tests` turns the knob and the headphone
CUE, LEVEL and MIX with no frame and checks the level the next audio period applies and the
cue gains, then that resuming frames changes nothing and that the interface's next edit rules
again.

#### Beat FX ON, effect and beat without a frame

Each Beat FX slot's ON, effect and beat (with single mode, the hardware ON marks, the beat
index each effect was left at and single mode's snapshots) belong to one owner, the
`fx-switches` thread (`fx::switches`). LEVEL stays with the interface and its rides.

- A controller's Beat FX ON, effect select, beat select, unit BEAT button or BEAT rotary
  (relative or absolute, on the slot a beat target selector chose, all three multi slots
  without one, or the single-mode effect), FX MODE or effect chosen by name goes from the
  MIDI or HID worker to the owner through a bounded, preallocated channel (`try_send`): the
  worker never waits. The
  owner applies it, composes the interface's last route with its switches and submits it to
  the live mailbox itself, preparing a new effect's cores on its own thread. The next audio
  period plays it, also while the window is minimised, covered or stalled, and also with the
  FX panel hidden, where the slot's hardware ON mark brings its assignment in. The press's
  queued interface event is a mirror: the interface does not apply it again.
- The interface sends every edit of these fields to the owner too, as the absolute values of
  the fields that changed, in order (`exchange`), and shows the owner's state. Until the owner
  has taken an edit, the interface's own submissions put it on top, so its frames stay as
  immediate as before. One channel, consumed in order, gives one order: a controller edit and
  an interface edit are both kept, in the order they reach the owner; on the same field the
  later arrival wins. Interface edits leave at the next frame's `exchange`, so a mouse change
  and a controller press on the same field within one frame end with the mouse's value.
  While the owner's channel refuses edits (the owner busy or gone), the interface folds its
  unsent edits into one per unit, each still carrying only the fields it changed, so a
  controller press queued ahead of them keeps its own (#324). The backlog is what the channel
  holds plus one edit per unit; a whole-state edit is sent only to start over after another
  interface instance took the owner (tests open several).
- FX MODE and the presses after it reach the owner in the order pressed, so FX MODE followed
  by FX ON toggles the single-mode effect, also without a frame (#324). A LEVEL knob turned
  next follows the owner's mode (`Switches::single`, read without a lock); a knob message in
  the microseconds before the owner has taken FX MODE can still ride the old mode's row
  until the interface handles it, and the interface then puts the level in the mode the
  sound has (`ui_fx::switch_view`).
- What still goes through the interface holds that unit's later worker FX presses
  (`Routing::fx_hold`), which then go to the interface behind it, until the interface has
  applied it and sent the owner what it changed (`Hub::fx_ack`, set by `exchange`): the beat
  target selectors, which change what the unit BEAT controls step, and FX presses the worker
  refused (outside Performance, with an external mixer, while a Numark controller routes
  FX1, or with the owner's channel full), which must not be overtaken by a later press the
  owner takes. The hidden-window drain rebuilds these holds from the presses still queued, so
  one that expired unheard holds nothing.
- The mailbox has two producers. The owner takes the producer lock only after a controller
  press, and may wait for the interface's brief turn; the interface waits at most 2 ms each
  time it needs the lock (collect, then submit, idle or knobs: up to 4 ms in one frame) and
  otherwise submits again with its next frame. With Beat FX idle, the interface sends idle
  again only when something other than the channel tempos changed: those reach the callback
  through `fx::TEMPO` every period, so a nudged or pitch-bent deck costs no producer pass
  (#324). `knobs` copies the interface's pending edits before it takes the stage lock, which
  the callback only tries. A MERGE FX drop seen in a frame whose
  submission waits still stops its deck in that frame. Every submission composes under that
  lock from the owner's latest state, so a route never carries an older switch than one
  already queued, and the stored route keeps the interface's edits the owner has not taken
  yet, so composing a press never drops one. A repair that finds the stage away with
  the owner is applied when the owner hands it back, so the repair never waits with the rack
  held. The audio callback is unchanged: one non-blocking receive per period.
- The worker refuses, and the interface applies the press as before, outside Performance, with
  an external mixer, while a Numark controller routes FX1, before the interface has sent its
  state, behind a held FX unit press, or if the channel is full.
- The FX ON and FX MODE lamps and the DDJ-GRV6 FX beat indicator show the owner's state: a
  frame's `leds` reads it with the interface's own newer edits on top
  (`ui_fx::switch_view`), and while no frame runs the `midi-leds` thread refreshes them from
  the owner every 33 ms (`fx_switch_lamps`). Lamps that other code draws from the
  interface's FX state (the beat target lamps, HID controllers) still refresh only with
  frames.

`fx::switches::tests` covers the field masks, the order of interface and controller edits,
sessions, the unit BEAT steps and the composed routing with the panel hidden;
`midi::hidden_replay_tests::minimised_beat_fx_on_effect_and_beat_apply_without_a_frame_and_replay_nothing`
presses FX1's ON, effect select, ON and BEAT with no frame and the panel hidden, checks what
the next audio periods play, that resuming frames shows it and applies nothing twice, and that
a mouse edit followed by a controller press keeps both. The test fails with the worker path
disabled. In the same file, `minimised_unit_beat_buttons_and_rotary_apply_without_a_frame`
does the same for BEAT >, the relative and absolute BEAT rotary and a beat target;
`minimised_fx_mode_and_a_directly_chosen_effect_apply_without_a_frame` does it for FX MODE
and effects chosen by name in both modes;
`fx_mode_then_fx_on_within_one_frame_apply_in_the_order_pressed` checks their order without a
frame; `an_fx_level_knob_follows_a_mode_change_made_without_a_frame` checks the LEVEL row;
`a_beat_target_press_then_beat_within_one_frame_apply_in_the_order_pressed` checks the hold;
`an_fx_backlog_never_overwrites_a_controller_press_queued_ahead_of_it` stalls the owner for 70
interface frames; `idle_fx_goes_out_only_on_a_real_change_while_the_tempo_moves` counts the
mailbox's producer passes while a deck's tempo changes every frame; and
`fx_lamps_follow_the_switch_owner_while_hidden_and_through_the_first_frame` checks the lamps.
Each of them fails with its fix taken out. These are device-free tests: lamps on a physical
controller and pad-to-sound latency are **NOT RUN**.

## Measuring waveform copies on removal

The private library and collection import connections cache up to 48
prepared statements each. Run
`db::schema_tests::cached_bulk_edits_reuse_the_same_programs_and_match_an_uncached_library`
with `--nocapture` for a disposable 32-track save, removal and restore
comparison. SQLite counts trigger subprograms in each statement's execution
counter. The test compares the batch with 32 times the count for one track
on the same schema. It also checks playlist order and waveform bytes
against a cache-disabled run.
Elapsed times are diagnostic.

For [#127](https://github.com/fantuz/recordbox/issues/127), schema 6 stores
each new analysis in `wave_payloads`. Its `wave_owners` row must point to
exactly one live track or Removed Tracks entry. Removal and restore change
that reference inside the existing savepoint. The payload keeps its ID
even if restore assigns the track a new one. A permanent deletion cascades
through the owner to the payload. The browser still reads `wave_previews`
for live tracks only.

Before upgrading, Recordbox takes its usual dated database backup. The
upgrade transaction renames `waves.data` to `legacy_data` so that an
already-open v5 connection's waveform save, removal and restore statements
fail when recompiled. Older versions refuse a fresh open. Close other copies
before upgrading. This safeguard does not support mixed-version writers.
The upgrade leaves the existing inline bytes in place. Each old live row
is copied once on first removal, and each old inline Removed Tracks entry
once on first restore. Reanalysis replaces the old data outright.
Portable backups upgrade in the restore staging directory. The original
archive keeps its schema. Run `db::wave_storage::tests` and
`collection_cleanup::store::tests` for the migration and recovery cases.

An isolated Windows SQL probe compared the v5 statements at `95b3cd2a`
with [the owner transfers](../app/src/db/wave_storage.rs) using Python
3.12.16 and SQLite 3.55.0. One warm-up and five measured fresh databases
per case, rotating case order, gave these medians and ranges.

| Ten tracks | Remove ms (range) | Restore ms (range) | Median WAL bytes, remove / restore |
|---|---:|---:|---:|
| v5 inline | 82.13 (72.85–95.22) | 91.05 (83.27–107.81) | 5,351,912 / 5,380,752 |
| v6 first removal of legacy waves | 84.08 (79.44–111.34) | 2.95 (2.64–3.70) | 5,368,392 / 74,192 |
| v6 existing references | 2.53 (2.32–94.62) | 2.44 (2.18–64.56) | 41,232 / 70,072 |
| v6 no waveform | 1.83 (1.74–1.93) | 1.86 (1.69–1.97) | 8,272 / 8,272 |

To reproduce, use disposable WAL databases with synchronous NORMAL,
foreign keys on and automatic checkpoints off. Include an integer-key
`tracks` table, `waves`, `trash`, the preview table and triggers, and the two
owner and payload tables. Seed ten tracks with 512 KiB of constant detail
and 3 KiB of constant preview each, or no waveforms for the control.
Use one transaction for all removals and one for all restores, truncating
the WAL immediately before each. Time BEGIN through COMMIT with constant
metadata and `{}` JSON. Include deletion of the old rows, measure the WAL
before closing, then verify the bytes, previews and foreign keys.
The reference case still had a slow outlier. These SQL figures exclude the
upgrade backup, the rest of the catalog and UI frame time.

## Audio and controller review checklist

- Check different output rates and buffer sizes, including a rate change. Allocate delays for their wall-clock duration, cap memory explicitly, and test the emitted signal; checking buffer length alone isn't enough.
- Check idle, play, seek, pause, loop wrap, and stop. Run a stepped knob sweep and reverse direction mid-sweep. Separate intentional chopping or pitch changes from unintended clicks.
- For a realtime change, measure lock misses and callback overruns with a busy library or UI. A smooth offline render does not prove the driver and real devices keep their deadlines.
- MIDI tests should replay raw packets, including first messages, reversals and missing messages where relevant. Check paused and playing states, both decks, and the hidden window. A saved mapping round trip and an on-device timing test prove different things.
- For an app-wide design change, identify which thread owns each state, which channel carries it, and what happens if the producer or consumer stops. Treat engine/window lifetime separation and full UI-independent control as open work ([#130](https://github.com/fantuz/recordbox/issues/130); [#117](https://github.com/fantuz/recordbox/issues/117) covers loop, jump, sync, COLOR, the headphones, Beat FX LEVEL, ON, effect and beat select; controller lamps still refresh from interface state), not as current guarantees.

### Unattended four-deck replay

Run this test from the repository root to exercise the live stereo mixer
without opening an audio device, a library or a controller.

```sh
cargo test --locked --release --manifest-path app/Cargo.toml --bin recordbox four_deck_mix_session -- --nocapture --test-threads=1
```

At 48 kHz the 512-frame case uses the four original demo tracks. The
128-frame case rearranges slices of those tracks into swung, broken,
half-time and fast patterns at 76, 96 (drifting by up to 4), 140 and 174 BPM.
The release build continues the short-buffer effects pass for 37 rounds
of 8.192 seconds on one stream. A debug run uses one round per case.
The matched passes compare headphone CUE, master output and REC OUT
while exercising key lock, scratching, crossfader cuts, EQ, filters,
channel fades, Echo and Reverb. The recorder ring is drained in memory.

Read the `MIX_SESSION` lines for callback durations, peaks and the largest
adjacent sample change. Inspect outliers against a repeat on the same host.
Shared runners can be descheduled and these offline measurements cannot
establish device latency, audible clicks, disk throughput or driver underruns.
The test fails on lost jog travel, a missed key lock recovery, unexpected
32 ms silences outside the fades, missing tails, callback heap activity
after warm-up, recorder losses or contained faults.

#### Stops, phase and sustained load

The click test sends a 43 Hz quadrature signal through the master bus and
checks the change between adjacent samples and the second difference on
each channel, including across callback boundaries. Its 0.02 threshold is
specific to that probe. Positive controls include an abrupt unsmoothed
stop and an injected one-frame impulse. At the end of a counted scratch
the source stops exactly at the requested position. Smooth decks fade
that sample to zero over the existing envelope. A paused deck can finish
the fade even if the last count landed on the last frame of a callback.

The Echo tests compare the two settings of **LEVEL also shortens echo
repeats** using an impulse, the Windows comparison tones and a tone
aligned with both delay lengths. Changing the feedback can either lower
or raise the settled level depending on phase. Check the repeat spacing
and the first tap before considering gain changes.

For a longer unattended run, include `[mix-endurance]` in a same-repository
draft PR description before pushing the test commit. Only the native
Linux x64 and Windows x64 package jobs opt in. They use software Vulkan
and DirectML WARP respectively, with the pinned HTDemucs model. The jobs
run the ignored test in an isolated process and use generated audio.
The Windows test executable and its runtime are available as a separate
one-day artifact for an offline run. These jobs do not upload test
recordings or package the test executable with the application.

To run locally, use a disposable absolute `PREPDECK_DATA` directory with
the verified 955717e8 checkpoint under `models`. Set `RECORDBOX_MIX_ADAPTER`
to `physical` to require a real supported device. With the Windows test
artifact run the following from its directory.

```powershell
./mix-test.exe --ignored --exact audio::realtime_tests::mix_session::endurance::unattended_mix_with_separation --nocapture --test-threads=1
```

Optionally set all four variables `RECORDBOX_MIX_TRACK_1` through
`RECORDBOX_MIX_TRACK_4` to absolute paths to local music files with at
least 45 seconds of audio. Keep these paths local. Each deck reads
a 32-second excerpt starting ten seconds in. The test reports silent
intervals in private recordings because they can be intentional.

By default 90 rounds give 737.28 seconds of mixed audio, paced up to
four times real time. `RECORDBOX_MIX_ROUNDS` accepts 3 to 180. A background
worker analyses audio and verifies writes through another connection
and after reopening. The real disk writer must finalize a stereo 44.1 kHz
WAV with exactly the expected frame count, zero clips and zero drops.
Up to four separation passes on a three-second excerpt compare each
stem with CPU output. The test requires callbacks during the separation
phase and reports timing outliers separately from actual recording loss.
The generated WAV and database live in temporary directories.

## Deck identity and work budgets

A deck's mixer slot is its identity even when a layout hides it. A UI layout
decides which controls to show, not which audio slot owns an effect's state.
The audio callback must use the slot it is visiting for routing, effect
scratch space and activity reporting. A lock miss must not renumber the
remaining slots. Keep global output controls separate from per-deck decisions:
for example, a per-deck silence gate must still hold when its controller is
temporarily busy, even when master gain is bypassed for recording.

For changes to these paths, compare a clean two-deck startup, four visible
decks and a four-to-two layout change. Check each deck and Master separately
at the same level with a single source. Exercise empty slots and active
effect tails, unavailable locks, and playing versus paused transports.
Keep any callback wait budget shared across decks and subsystems, rather
than giving each feature its own full allowance.

For UI changes, compare idle and mouse-motion frame captures with playback,
using both small and large libraries. Include sampler banks with saved
sequences and both horizontal and vertical cue dragging. Measure frame gaps,
UI CPU, audio overruns and lock misses independently. In particular, a menu
redraw should not rehash an unchanged library, and painting sampler controls
should not copy the samples' settings and saved sequence events. Keep display
snapshots small and do not hold an audio lock while painting or handling input.
A per-frame hand-off to the engine compares first and locks only for a change
(`publish_deck_controls`, [#60](https://github.com/fantuz/recordbox/issues/60)); anything
it only refreshes, it refreshes with a lock attempt that cannot wait.

What painting shows of a deck every frame (whether it plays, its STEMS parts and whether
STEMS are loaded, SLIP and a held pad) comes from the output callback's last publication
through `Player::deck_display`, so while the stream renders, painting four playing decks
takes no deck lock. Only when a deck has published nothing for 100 ms does painting try its
lock, without waiting, and a busy deck then shows what it showed last. With no stream it reads
the deck, which nothing else renders then. The
check that ends a held pad reads the deck only while SLIP is on. Decisions still read the
deck itself (`App::playing`). `audio::display_lock_tests` renders four decks on a callback
thread while the interface reads them as fast as it can, and requires that the callback never
found a deck held and that four decks held elsewhere never make painting wait.

Diagnostics never hold an audio lock while they print. The benchmark's closing report held
the active deck's lock inside `eprintln!`, so the callback could miss that deck while stderr
was written (milliseconds on a Windows console or a redirected file). That matches the one deck
lock timeout seen in every forced 900-frame bench of [#317](https://github.com/fantuz/recordbox/issues/317)
and none in paced runs, which end before the report; the Windows benches have not been run
again since. The report now reads each value first (`feel_selftest::bench_report_tests` fails
if a deck is locked during any write).

## Reproducing and recording results

Use the repository's [build and packaging guide](BUILD-AND-PACKAGING.md) and [playback performance guide](PLAYBACK-PERFORMANCE.md). Record the exact commit or ZIP, OS, output backend, device rate and buffer, graphics renderer, and controller/driver where applicable. Use synthetic audio and a disposable library for portable regressions. For loud-signal tests, use a synthetic render or a low hardware monitoring level. When sharing frame statistics or logs, exclude library paths and other personal data. Distinguish a failed local check, a failing CI job, missing hardware coverage, and a verified regression.

## Rules by area

The rules below are a review checklist for changes that touch the audio callback, MIDI/HID input, the interface frame or the library database. Background, and the issues that apply each rule, are in [#132](https://github.com/fantuz/recordbox/issues/132).

### 1. Threads and what they may wait on

| Thread | Priority | May block? | Exchanges data through |
|---|---|---|---|
| Audio callback (cpal) | Real-time: MMCSS "Pro Audio" on Windows (also for WASAPI exclusive and low-latency shared output) and the CoreAudio I/O thread on macOS. On Linux the ALSA worker asks for `SCHED_FIFO` on its first callback, then RealtimeKit, and otherwise stays at normal priority. It asks only on hardware-like PCMs: on PipeWire's or PulseAudio's `default` device the callback runs at `SCHED_OTHER`, nice 0 ([#131](https://github.com/fantuz/recordbox/issues/131), [#317](https://github.com/fantuz/recordbox/issues/317)) | **Never** | Commands in through lock-free queues or atomics; state out through atomics and seqlocks |
| MIDI and HID input/output | Above normal, below audio. On Linux this includes midir's ALSA input thread, raised on its first message | Never on anything the UI or a worker holds | Engine commands; published snapshots |
| Interface (egui) | Normal | Never on file, network or database I/O; locks shared with audio only with a time limit | Commands to the engine and workers; reads published state |
| Workers (decode, analysis, STEMS, artwork, database writes, backups) | Below normal (`jobs::lower_background_priority`). Analysis and background separation (key detection) use `lower_compute_priority`, which adds EcoQoS on Windows. A separation started from a deck holds `jobs::deck_compute`: below normal without EcoQoS, for its thread and its STFT helpers. Rayon's global pool and Candle's workers, which run CPU STEMS, are bounded and lowered; they leave EcoQoS while a deck separation runs | Yes | Channels whose results the interface polls within a time budget |

- **A thread waits only on threads of equal or higher priority, and never on the interface.**
  - Sound and controllers must behave the same while the window is hidden, minimised,
    covered or stalled.
  - The interface mirrors engine state; it is never a step between a controller and the
    sound.
- **The audio engine and MIDI hub outlive the window.** A renderer failure or restart must
  not stop playback.

### 2. The audio callback

Everything reachable from the output callback (`render_cue` in `audio.rs` and what it calls:
decks, mixer, Beat FX and Sound Color FX, sampler, MPL, recorder tap, limiter) follows these
rules.

**Memory**
- [ ] **No heap traffic.** That covers allocations, frees and reallocations: `Vec` growth,
  `Box`, `String`, `format!`, `collect()`, and dropping the last `Arc` of a buffer.
  - The one exception is unwinding a caught panic: the panic payload (and its message) is
    boxed and freed, up to 8 heap calls per panic (`UNWIND_HEAP_CALLS`). It is bounded by
    the 8-panic take-out per source, after which that source costs nothing until the DJ
    restarts it (`audio/fault_tests.rs` measures it under `forbid_alloc`).
  - Size buffers when the stream opens or its rate changes.
  - Prepare large structures (decoded audio, stems, FX cores) on a worker and swap them in.
  - Drop the old ones after unlocking or on another thread (see `load_track_to`,
    `prepare_box`, `lock_prepared_at`).
- [ ] **No large drops inside a lock the callback also takes.** Use `Option::take()` or
  `std::mem::take` under the lock, then drop after unlocking.

**Locks and waiting**
- [ ] **Prefer lock-free hand-off:**
  - atomics for scalars;
  - a seqlock (`DeckActivity`, `DECK_FEEDBACK`) for state the callback publishes;
  - SPSC queues for commands.
- [ ] **When the callback must take a lock**, use the shared `lock_for_audio` budget, count
  each miss, and fade (`DeckRecovery`) instead of leaving a gap. Other code holds these
  locks only briefly, and never across I/O, allocation or a large drop.
- [ ] **No waiting**: no blocking channel receives, condition variables, sleeps or
  joins.

**System calls and logging**
- [ ] **No file I/O, logging, `println!`, symbol resolution or other system calls.**
  Record events in atomics or a preallocated ring, and let another thread write them.

**Work per buffer**
- [ ] **Work is bounded by the buffer length.** No searches or loops that depend on the size
  of the library, the track or a queue. Known exception: keylock's grain search runs once per
  20 ms hop inside the callback it lands in, so it is bounded per hop, not per buffer. Since
  [#317](https://github.com/fantuz/recordbox/issues/317) its work is capped near the 48 kHz
  search's at every rate (coarse first, then fine above it): about 0.1–0.3 ms per grain on a
  shared 2-core VM's test build, where a 192 kHz grain took 1.6 ms before. Four key-locked
  decks whose grains meet in one callback still take 1.5–2.6 ms (p99) at 192 kHz: more than a
  64-frame period there (0.33 ms), and up to the whole of a 512-frame one (2.67 ms) on a
  loaded machine ([figures](PLAYBACK-PERFORMANCE.md)).

**Numbers**
- [ ] **Every result is finite.** Sanitise samples where they enter (decode, STEMS, effect
  outputs), and keep delay lines and filter state finite even when the input is not.
- [ ] **Subnormals are not a CPU risk.** The output callback runs under
  `rt_fp::DenormalsFlushed` (flush-to-zero), so new filter and feedback state is covered
  if it runs inside the callback. Offline renders that need the same speed take the same
  guard.
- [ ] **No assumed sample rate.** Size buffers and derive times from the stream's rate,
  and express fades and ramps in milliseconds rather than frames.

**Sound**
- [ ] **Every audible parameter is smoothed.** Gains, EQ and filter coefficients, and FX
  level, depth, time and feedback change per sample or per small block, never once per
  buffer.
- [ ] **Jumps and switches cross-fade.** That includes position jumps, loop wraps, effect
  on/off and wet/dry switches.

**Failures**
- [ ] **The device never receives an over.** In every mode the master and the headphone
  bus each have a peak limiter, so an over is turned down instead of squared off. Below full
  scale it leaves the signal untouched, and after an over it holds for 50 ms, then returns to
  unity, where the audio is bit-identical again. The final stage (`soft_limit` in `audio.rs`)
  then rounds anything above -0.45 dBFS towards full scale as a backstop. New output paths go
  through both.
  - On a live output the master looks 1 ms ahead (`mixer::LookAhead`, [#120](https://github.com/fantuz/recordbox/issues/120)):
    it delays the master by 1 ms (at most 255 frames, in fixed storage sized for 192 kHz) and
    brings the gain down in an S-shaped ramp before an over arrives. rekordbox's law
    (`mixer::Limiter`) corrected each over frame on its own, squaring off the first 0.6 ms of
    every new over (27 to 117 samples flat, harmonics at -47 dB in the test bursts). With
    rekordbox parity on (Preferences → Controller → Effect) the master keeps that law with no
    delay. A change between the two crossfades over 10 ms.
  - The headphone bus mixes the master with the cued decks, so the cued decks take exactly the
    master's delay and crossfade first (`MasterLimiter::delay_cue`); a deck heard both ways
    does not comb-filter, and the headphones stay aligned with the master. The headphone
    limiter keeps rekordbox's law and adds no delay. The post-master recorder tap records the
    master as it leaves, delay included; REC OUT is taken before it.
  - Offline renders and the tests' default master section keep rekordbox's law with no delay.
    `MasterGain::for_stream` is the live one; the real-time and page-fault tests use it.
- [ ] **A failure is contained.** A panic silences only what failed, is counted, and is
  reported to the DJ from the interface thread. Each deck, the sampler, MIX POINT LINK and
  the EDIT audition render inside their own `catch_unwind` into preallocated isolation
  buffers (`StreamDecks`), so a panic leaves nothing of that source in the mix. The
  recorder's tap is contained the same way: a panic there loses that block of the
  recording, never the master. A source that panics in 8 callbacks in a row is taken out of
  the mix; the interface stops it once, tells the DJ, and keeps it out until the DJ restarts
  or reloads the deck, presses a sampler pad, starts a new link, plays EDIT again or starts
  a new recording. A recording stopped this way keeps what was written before the fault.
  The MIDI, X1 and Rmx HID feedback threads restart after a contained panic, at most 8
  times (`guard_feedback`).
  A Mix Point Link fault keeps the last SILENT mask until the link is cancelled. A panic in one effect
  bus quarantines only that bus (`fx_health::process_bus`), and the interface rebuilds faulted
  effects on its own, at most three times a minute (`fx_health::AutoRecovery`). The panic hook
  does no heavy work on the audio thread.

#### How this is checked

- **Test allocator.** Test builds install a counting allocator (`app/src/rt_guard.rs`).
  `rt_guard::forbid_alloc` runs a closure with the current thread marked real-time and
  returns how many heap calls it made.
- **Tests in `app/src/audio/realtime_tests.rs`** run the real render path after a short
  warm-up and require zero heap calls:
  - four decks (resampling, tempo, keylock, a loop, EQ, Sound Color FX, headphones CUE);
  - hot cue jumps and pauses;
  - every Beat FX in multi and single mode, prepared the way the interface prepares them.
  - sampler loop playback and both output sends, and the recorder tap through preroll and capture.
- **Where they run.** The tests are part of the full Linux suite and run serially in the
  native release test executables on macOS (Intel and Apple Silicon), Linux, and Windows
  (x64 and Arm64). This covers the selected render paths without requiring physical audio
  hardware; it does not replace device testing or a long-running soak.

- **Fault and output tests in `app/src/audio/fault_tests.rs`** inject a panic into one deck
  or the sampler and require the other deck to stay bit-identical to rendering it alone,
  with Beat FX still on. They also render two full-scale decks at the centre and require
  the master and headphones to stay at or below full scale before the device knee, still
  shaped like a sine.

- **Beat FX quality baseline.** `fx_quality_matches_the_committed_baseline` renders every
  Beat FX and fails if a click grows, a tail is cut, the wet level moves or the output
  starts to depend on the buffer size. A separate test fails if the output callback stops
  flushing denormals. See [FX-QUALITY-BASELINE.md](FX-QUALITY-BASELINE.md).
- **FX and playback sound report.** A Linux CI step renders every Beat FX from an impulse,
  a sweep, noise and a click track, measures clicks at switch-on, switch-off, bypass and
  parameter changes, overs, decay and tail times, high rates and CPU per buffer, plus deck
  resampling, key lock and the recorder's conversion, and fails on new clicks or overs. See
  [FX-SOUND-REPORT.md](FX-SOUND-REPORT.md).

When adding a path to the callback, add it to these tests. If something must allocate on
first use, do it during preparation, not lazily in `process`.

### 3. MIDI and HID

- **Every performance control is applied on the input worker.** The worker parses the
  message, looks it up in O(1), and changes the engine directly. The interface only mirrors
  the result.
- **High-rate input is not forwarded to the interface message by message.** This covers jog
  ticks and fader moves; keep the latest value per control instead.
- **Controller feedback runs on its own fixed timer** (30–60 Hz) from published state. It
  sends only values that changed, and is coalesced by address.
- **A control does the same thing from a controller and from the screen,** including
  Quantize, sync and SLIP. There is one engine code path, not two.
- **Partial 14-bit values are unknown, not zero.**

### 4. The interface frame (egui)

- **Frame work is proportional to what is visible.** Cache expensive geometry such as
  waveforms, and rebuild it only when the zoom or the track changes.
- **The frame rate is capped in Performance mode.** Use `request_repaint_after` for
  animation instead of repainting continuously.
- **`update()` does no file, decode or database work.** Workers do it, and the interface
  polls their results within a per-frame budget (the analysis and import pollers use
  6–8 ms).
- **Frame times are measurable.** Keep the frame statistics and add profiling scopes when
  investigating stalls.

### 5. Library database

- **Multi-row changes are a single transaction or savepoint.** Check or log every write
  result (`db::logged`), and never discard one with `let _ =`.
- **Locked sections are short.** Do file copies, backups and process checks before
  `BEGIN IMMEDIATE`, then check again under the lock that nothing changed.
- **Long operations run on a worker with its own connection** (imports, merges, restores),
  in chunks with progress. The interface never waits seconds on a database lock.
- **Paths are canonicalised once, where they enter.**
- **Index every foreign key.** Use `prepare_cached` in loops, and keep the WAL file
  bounded.
- **Write-back to rekordbox keeps its safeguards:** snapshot reads, integrity checks,
  refusing to write while rekordbox runs, backups first, `synchronous=FULL`, and a recovery
  journal.

### 6. Memory

- **Budget and limits.** Follow [Memory during playback](MEMORY.md). Every cache and queue
  has a limit and a consumer that runs without the interface.
- **Prepare memory in advance, outside the callback.** Allocating up front (FX lines for
  the device rate, deck buffers before playback) is preferred to allocating on first use.
  Using more RAM for stability is acceptable.
- **Allocate large, user-driven buffers fallibly** (`try_reserve`), so a load that does not
  fit fails with a message instead of ending the process. Admit interactive loads (deck audio,
  STEMS, separation) through `memory_budget::LOADS` first, so a refusal names the sizes.
- **Keep the tally.** A new buffer on the deck, STEMS or Beat FX paths updates
  `app/src/memory_budget.rs` and the table in [MEMORY.md](MEMORY.md); tests compare both
  with what loading and preparing allocate. `audio::prefault_tests` (Linux) requires the
  steady render path to fault on no new page.

### 7. Code conventions

- **Mark real-time-safe functions.** Keep allocating helpers out of them.
- **Keep `unsafe` small, with a `// SAFETY:` comment,** and inside the platform modules
  (MMCSS, IOKit, DXGI, USB).
- **No `unwrap()` or `expect()` on the audio, MIDI or database-write paths.** Return or
  count the failure instead.
- **Use `parking_lot` locks,** which are not poisoned by a panic. Never hold a guard across
  I/O or a large drop.
- **Test DSP offline at more than one rate.** Render at 44.1, 48, 96 and 192 kHz and compare
  with reference output, and add a regression test for each fixed click, dropout or stall.

### Recording source and output ceiling

In Preferences → Recordings, **Record after master volume, mute and limiter**
takes the limited software master before the device format conversion and
final soft knee. Leave it off for REC OUT, which remains independent of
master volume and mute. Recording level, recording overload protection,
resampling and optional normalization apply to either source. The setting
locks during standby and recording. Switching inputs clears old pre-roll
and does not reroute headphones or an external mixer.

The offline output test drives both software strips with two full-scale
square waves, compares float and integer output, and checks the recording
against the same master before device conversion. The ceiling applies to
samples. It does not guarantee intersample peak control.
