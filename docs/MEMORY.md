# Memory during playback

## Budget (#110)

Recordbox is written for this set: four decks with 10-minute tracks at 48 kHz, STEMS on all
four, one more track being separated, Beat FX at 48 kHz, a full sampler, one analysis job
and the recorder. Spending more memory for stability is preferred: audio is decoded and
effect lines are filled before they play, so their pages are already in memory when the
output callback reads them. The figures come from `app/src/memory_budget.rs`, and tests keep
the code, the allocations and this table in step:

- the deck, STEMS and Beat FX lines are compared with what loading a track, loading STEMS and
  preparing a rack at 48 kHz actually allocate (`memory_budget::tests`). A rack with any
  effect on both units and all six channels holds 185 MiB; REV DELAY in every slot is the
  largest, 352 MiB. A decoded deck now gives back the decoder's growth slack, up to half again
  the audio (35 % more on a 3-second test track);
- this table must be the one `memory_budget::markdown_table` prints;
- the expected set must stay under the target.

<!-- budget table: memory_budget::markdown_table -->
| Consumer | Expected set | How it is sized |
| --- | ---: | --- |
| Deck audio | 879 MiB | 4 decks × 10 min at 48 kHz, stereo f32: 220 MiB each. One deck holds at most 1024 MiB |
| STEMS | 3230 MiB | 4 tracks × 4 stereo parts at 44.1 kHz, f32: 808 MiB each |
| STEMS separation in progress | 512 MiB | The live separator's buffer for one track, at most. The model's own working set is not counted |
| Beat FX | 352 MiB | Rack at 48 kHz, both units on all six channels with the largest effect in every slot (an upper bound). Above 48 kHz it may add up to 192 MiB |
| Sampler | 94 MiB | 4 banks × 16 pads × 4 s at 48 kHz, stereo f32 |
| Analysis job | 1543 MiB | One 10-minute track at 48 kHz with the beat and key models resident |
| Recorder pre-roll | 2 MiB | 192,000 stereo f32 frames |
| **Total** | **6611 MiB** | Target: 7168 MiB |
<!-- end budget table -->

The graphics driver, the STEMS model's own working set (see
[STEMS benchmarks](STEMS-BENCHMARKS.md)), the library database and the interface are not in
this table. Leave headroom for them and for other applications.

### Loads are admitted with their size

Deck audio and STEMS are admitted against a loading budget before they are read: half of the
memory the operating system reports as available (on Windows also half of the remaining
commit; on Linux within cgroup limits) or a quarter of installed memory on macOS, minus loads
still in flight. A deck decode may take what is left, up to its 1 GiB ceiling, and stops
there. STEMS need their exact size, known from the cache header. A load that does not fit is
refused with both sizes, for example *STEMS for this track need 612 MiB, and 410 MiB is
available for loading now*, or *This track needs 1240 MiB of decoded audio, and 830 MiB is
available for loading a deck now*. This replaces Linux overcommit, where a reservation could
succeed and the process be stopped later.

### The callback faults on no page

`audio::prefault_tests` (Linux) renders four playing decks for several seconds after the first
callbacks and counts the output thread's page faults: a steady pass must have none, and a
control deck whose audio was never written must fault, which shows the count works. The
allocation tests in `audio::realtime_tests` still require zero heap calls on the same path.

Not done yet: pinning loaded audio in RAM (`mlock`, or a raised working-set minimum on
Windows) so the operating system cannot page it out under pressure, a cap that is a setting,
and a memory figure in the interface.

## What each consumer holds

Recordbox holds each loaded deck's decoded audio as stereo float PCM. This costs about
20 MiB/min at 44.1 kHz, 44 MiB/min at 96 kHz, and 88 MiB/min at 192 kHz. Whole-track
loads stop before adding a packet that would take the decoded PCM over 1 GiB (about 23
minutes at 96 kHz). For supported fixed-width AIFF/AIFC and classic PCM/IEEE-float WAV,
the load worker can refuse an oversized payload backed by the file’s recorded byte length before
allocating deck PCM. Unverified headers and compressed formats still use the packet
limit, not a guess from an imported duration. Sampling a short prefix is unaffected.
Deck loading and a full-track STEMS decode use the same limit; a split
copy of a long recording can be loaded without modifying the original. Decoder scratch
space, allocator overhead and the separate pipeline limits are not part of this number.

Use **Sample loaded decks** in Preferences to see the decoded PCM held by
each deck. A shared buffer counts once in the total. A busy deck is marked
and excluded from the estimate. Sample again after the load finishes.
This snapshot does not measure STEMS, graphics or the rest of the process.

On Linux, batch analysis and USB preparation use half the available memory
after accounting for cgroup v2 limits. Recordbox checks the process's own
group and its parent slices. A busy sibling can reduce the parent slice's
remaining memory even when the process itself has no explicit cap.

| Consumer | Scope |
| --- | --- |
| Four loaded decks | Up to four independently bounded PCM buffers, shared with downstream readers where possible. |
| STEMS | Four stereo parts at 44.1 kHz, about 81 MiB/min plus the separation worker’s own working set. |
| Beat FX channel | Four stereo 4-second lines, four stereo 1-second lines, and one stereo 15-second history. Base lines alone cost about 13 MiB at 48 kHz or 51 MiB at 192 kHz per initialized unit/channel; reverb and selected echo cores add memory. |
| PAD FX, MERGE FX and master releases | Additional history is allocated only when the corresponding path is prepared. |
| Batch analysis | Separate per-job limits; not a reservation against the deck limit. |

The main Beat FX rack prepares larger buffers outside its audio lock when the selected
output rate grows above 48 kHz, up to 192 kHz. It drops old tails when changing capacity.
Across the rack’s 12 possible Beat FX unit/channel combinations, four pad paths, the
master and MERGE FX, persistent sample-buffer growth above 48 kHz is capped at 192 MiB.
This is incremental, not the entire rack size: the 48 kHz baseline and its selected cores
also remain in the budget. Channels and optional cores that cannot fit the remaining
high-rate budget can keep smaller storage, so their longest taps can
still shorten on faster devices rather than using unbounded memory. In FX Preferences,
the capacity notice shows the requested and prepared sizes for the same most-limited
path. They're reported in rate-equivalent Hz, not as changes to your audio device. At device-rate
changes a new rack is prepared before replacing the old one, which can briefly retain
both; failed reservations keep the old rack or the baseline fallback active. The rack
does not pin its pages in RAM. The above is not a single process-wide budget and
cannot guarantee against system memory exhaustion caused by several large decks, stems,
driver memory or other applications. Leave system headroom before preparing a set.
