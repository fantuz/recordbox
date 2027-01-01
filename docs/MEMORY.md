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
| Deck audio | 879 MiB | 4 decks × 10 min at 48 kHz, stereo f32: 220 MiB each. One deck holds at most 1024 MiB by default, a setting of up to 4096 MiB |
| STEMS | 3230 MiB | 4 tracks × 4 stereo parts at 44.1 kHz, f32: 808 MiB each |
| STEMS separation in progress | 512 MiB | The live separator's buffer for one track, at most. The model's own working set is not counted |
| Beat FX | 352 MiB | Rack at 48 kHz, both units on all six channels with the largest effect in every slot (an upper bound). Above 48 kHz it may add up to 192 MiB |
| Sampler | 94 MiB | 4 banks × 16 pads × 4 s at 48 kHz, stereo f32 |
| Analysis job | 1543 MiB | One 10-minute track at 48 kHz with the beat and key models resident |
| Resampling tables | 13 MiB | One set shared by the decks and sampler, rounded up |
| Recorder pre-roll | 2 MiB | 192,000 stereo f32 frames |
| Recorder handoff | 2 MiB | 524,288 f32 samples queued for the writer |
| **Total** | **6626 MiB** | Target: 7168 MiB |
<!-- end budget table -->

The deck and sampler share one resampling table set. The budget rounds up
its retained heap after construction and excludes the temporary prototypes.
A fresh build in the memory test checks the line even if the player has
already prepared its own tables.

The recorder prepares both its pre-roll and writer buffers before playback
can use them. A heap check measures the whole recorder engine against both
rows. A Linux regression records the thread page faults while filling the
buffers at 192 kHz. It permits fewer than 16 incidental faults. This checks
first use and cannot guarantee that the OS will keep every page resident.

The graphics driver, the STEMS model's own working set (see
[STEMS benchmarks](STEMS-BENCHMARKS.md)), the library database and the interface are not in
this table. Leave headroom for them and for other applications.

### Loads are admitted with their size

A deck's audio, STEMS from the cache and a separation are admitted before they allocate,
against the memory the operating system says is available now, less a safety margin of
512 MiB for the system and other applications, less what loads in progress still need.
(Batch analysis keeps its stricter half-of-available rule.) "Available" is, by system:

- **Linux:** `MemAvailable`, as `free` shows it. Under a cgroup v2 `memory.max` (a systemd
  service, a container), the group's headroom if smaller: the limit less `memory.current`,
  not counting the group's `inactive_file` page cache, which the kernel reclaims under the
  limit (as Kubernetes' working set). cgroup v1 and hybrid hierarchies are not read; the host
  figure applies there.
- **Windows:** the smaller of Task Manager's Available and the remaining commit.
- **macOS:** macOS keeps little memory free: it caches files, and compresses and swaps idle
  memory before it refuses any. The figure is the pages it can hand out without that (free,
  inactive, speculative, purgeable and file-backed, from `host_statistics64`), at most the
  installed memory. While `kern.memorystatus_vm_pressure_level` reports normal pressure, at
  least a quarter of installed memory counts as available, since the compressor absorbs that
  much unnoticed; under warning or critical pressure only the page figure counts. On an 8 GB
  Mac under normal pressure that is at least 2 GiB, so a 7-minute track (160 MiB) and its
  STEMS (565 MiB) load even with a busy browser.

Each load promises an estimate:

- a deck its duration × rate × 2 channels × 4 bytes, plus 5 % and 8 MiB for the decoder, at
  most the deck limit, **Longest track a deck may load** (a longer track stops there with its
  size and the setting's name, rather than being refused for memory);
- STEMS their exact size from the cache header;
- a separation its peak: with one f32 plane at 44.1 kHz as the unit, the planar input (2),
  the result (8), one source's channel pair (2) and the overlap-add sums (1), 13 planes, plus
  the live preview's blocks. The model's own working set is not counted here.

As a load takes its memory, the system's figure counts it instead, so the promise shrinks by
what the load has taken, and nothing counts twice. Windows charges commit when memory is
reserved, so there the promise shrinks by what is reserved; Linux and macOS count a page once
it is written, so there by what is written. The deck decoder and the STEMS reader note their
progress as they go; a separation notes its input, then its progress through the result and
the preview. A deck decode may grow to the memory that was free for it when it was admitted,
at most the deck limit. On an 8 GB Mac with 4 GiB available, two 7-minute decks decoding at once
promise about 315 MiB, which leaves room for 7-minute STEMS.

A refusal names the sizes, for example *Not enough memory to load STEMS for this track: they
need 808 MiB, 1024 MiB is available now and Recordbox keeps 512 MiB free for the system.* It
stops there: saved STEMS that do not fit are not separated again instead, and a separation is
admitted the same way before it loads a model. This replaces Linux overcommit, where a
reservation could succeed and the process be stopped later.

### The callback faults on no page

`audio::prefault_tests` (Linux) renders four playing decks for four passes of about 2.7 s
after the first callbacks and counts the output thread's page faults. Each pass reads about
230 new pages per deck, so a path that needed new pages would fault hundreds of times in
every pass; at most one pass may show a few (no more than 8), which the kernel can cause on
resident pages (NUMA balancing, huge-page collapsing). A control deck whose pages were
discarded must fault, which shows the count works. The
allocation tests in `audio::realtime_tests` still require zero heap calls on the same path.

The sampler writes its mix scratch before the engine is installed, outside the
audio callback and its lock. A Linux test checks those scratch pages before the
first render. They follow the system's usual memory reclamation rules.

The growth warning runs on Windows, Linux and macOS (macOS since 0.11.11, from the physical
footprint).

### Seeing it, limiting it and keeping it (0.11.11)

**Preferences → Audio → Memory** shows Recordbox's own memory as the system's monitor counts
it (Windows private bytes, macOS physical footprint, Linux anonymous resident memory), what
is available now, the budget above and the largest consumers: the distinct deck audio, loaded
STEMS and live previews, the Beat FX rack's upper bound at the device rate, the working memory
of running analysis jobs and what admitted loads still need. The app log's thread reads the
process and system figures once a second; the page adds the rest from memory it already holds,
at most once a second, reading each deck with `try_lock` and skipping a busy one. Recordbox's
figure includes what the consumers leave out: the STEMS model, graphics, the library and the
interface.

**Longest track a deck may load** is the deck limit: 1 GiB of decoded audio by default (about
50 minutes at 44.1 kHz, 23 at 96 kHz), in whole GiB up to 4 GiB or a quarter of installed
memory, whichever is lower. A load reads it once when it starts. The budget table keeps the
default. Batch analysis, a full-track STEMS decode and other whole-file decodes keep their own
fixed limits.

**Keep loaded tracks in memory** locks each deck's decoded audio in RAM after it is decoded
and before the deck can play it, and each sampler pad's audio as it loads (a pad pressed late
in a set then never waits for pages the system reclaimed), at most a quarter of installed
memory in all. Windows raises
the process's working-set minimum by the track's size (`SetProcessWorkingSetSizeEx`, soft
limits) and calls `VirtualLock`; Linux calls `mlock` after raising `RLIMIT_MEMLOCK`'s soft
limit to its hard limit, which is often only 8 MiB for a desktop user, so full tracks stay
unlocked unless the limit is raised (`memlock` in `/etc/security/limits.conf`, or
`LimitMEMLOCK=` for a systemd unit). macOS does nothing more: the decoder has written every
page. A refusal is logged once and the load goes on. The audio is unlocked before it is freed,
and switching the setting off unlocks what it locked. It is off unless the user turns it on:
the Windows calls have not run on a Windows machine yet, and a large lock holds the list of
locked regions while a deck being unloaded may wait for it. The intended default, once
measured, is on from 16 GB of RAM (13 GiB reported, to allow for integrated graphics). `audio::prefault_tests` checks on Linux
that the kernel refuses to reclaim a locked deck (`MADV_PAGEOUT`) and that playing it faults
on no page; `memory_pin::tests` that the lock ends with the last reference, and
`ui_sampler::tests::kept_in_memory_a_loaded_pad_is_locked_until_its_audio_is_freed` the same
for a sampler pad. The Windows calls
are compiled only by CI's Windows jobs and have not been run on a Windows machine yet.

On LENOVO-MAX (Radeon Vega 8, 26 Dec, 0.11.10) private memory stayed flat while a deck
played, on both renderers: within ±0.03 MiB/s over 50–70 s of forced redraws and 50 s of
capped playback. Direct3D 12 held about 520–580 MiB against about 200–230 MiB for OpenGL,
and took 950–4,900 page faults a second where OpenGL took almost none. The startup line
read `expected set 6626 MiB … available now 4590 MiB`: on that machine the expected set does
not fit, so the admission checks, not the target, decide what loads.

On TIM-N683 (Quadro P2000, 27 Dec, 0.11.10) OpenGL on the Quadro grew by 1.5–1.6 MB/s while
drawing (about 28 KB a frame; 5 times that with mesh joining off), and Direct3D 12 stayed
flat at about 800 MB private, 250 MB resident. Intel OpenGL on the same laptop stayed flat at
83 MB. See [Direct3D 12 on Windows](PLAYBACK-PERFORMANCE.md#direct3d-12-on-windows-97).

## What each consumer holds

Recordbox holds each loaded deck's decoded audio as stereo float PCM. This costs about
20 MiB/min at 44.1 kHz, 44 MiB/min at 96 kHz, and 88 MiB/min at 192 kHz. Deck loads stop
before adding a packet that would take the decoded PCM over the deck limit (1 GiB by default,
about 23 minutes at 96 kHz); other whole-track decodes stop at 1 GiB. For supported fixed-width AIFF/AIFC and classic PCM/IEEE-float WAV,
the load worker can refuse an oversized payload backed by the file’s recorded byte length before
allocating deck PCM. Unverified headers and compressed formats still use the packet
limit, not a guess from an imported duration. Sampling a short prefix is unaffected.
A full-track STEMS decode keeps the fixed 1 GiB limit; a split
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
does not lock its pages in RAM ("Keep loaded tracks in memory" covers deck and sampler audio only). The above is not a single process-wide budget and
cannot guarantee against system memory exhaustion caused by several large decks, stems,
driver memory or other applications. Leave system headroom before preparing a set.
