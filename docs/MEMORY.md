# Memory during playback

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
