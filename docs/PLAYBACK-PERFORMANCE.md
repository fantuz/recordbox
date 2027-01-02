# Playback CPU and repeatable checks

Playing a track runs both the audio callback and an animated interface. Loading
an unprepared track can also queue analysis before Play is pressed. These costs
need separate measurements: a fast audio callback does not establish low CPU
usage for the window, graphics driver, decoder or background jobs.

For operating-system settings that keep playback glitch-free on Windows, macOS
and Linux, see the [maximum performance checklist](PERFORMANCE-CHECKLIST.md).

The waveform, library and mixer share these optimizations.

- Each deck caches the overview waveform's static display data. Track loading,
  analysis replacement, width, display style and native waveform changes
  invalidate it. Playhead position, played shading, cues and markers stay live.
- Waveform layers use a small stack array rather than a heap allocation for
  every displayed column, including the moving detail view.
- A settled play/pause fade skips its unity-gain cosine; moving fades and jump
  transitions retain the original processing.
- Gate Comp reuses coefficients while its side, PARAM and device rate stay
  unchanged. This helps that optional effect; it is not an explanation for
  default playback with effects bypassed.
- Expanded Collection categories reuse their grouped counts until library
  metadata changes. Rows outside the scroll viewport skip painting and text
  layout while retaining their widget IDs and keyboard-focus registration.
- Smoothed channel/crossfader, trim and isolator gains targeting zero clear a
  subnormal tail at the end of the buffer. Normal gain values and the audible
  fade remain unchanged. This avoids repeatedly processing a tiny, silent gain
  on older Intel processors without changing the floating-point mode.

RustFFT and Candle's matrix backend already select supported SIMD at runtime.
Public builds retain their existing CPU compatibility, dependencies and
numerical backends. The changes keep the existing floating-point mode.

## Live deck rendering

In PERFORMANCE, knobs, lists and panels respond immediately. The waveform, transport position and meters continue to follow the deck signal. EXPORT and EDIT use the motion preference saved in the active library.

Playback follows the drawing rate in **Preferences → View → Waveform**. When the audio callback misses its buffer period, the next two seconds of scheduled playback redraws run at up to 30 frames/s. Another missed period extends that interval. A lower selected rate still applies. Normal drawing resumes after the interval. This changes the display schedule only. MIDI delivery, audio sample rate, buffer configuration and effect processing continue on their existing clocks.

The detailed waveform renderer reuses fitted time ranges and batches neighboring pixels with the same contour. Its tests compare each rendered pixel column and color layer with the previous calculation, including track edges and zoom changes. The native `measure_four_playing_detail_waveforms` benchmark measures four moving graphs at different zoom levels. Audio-interface latency and the full window frame time require separate measurements.

In a Linux dev build, a replay of four 1,440-pixel deck waveforms measured the CPU time to construct each frame. Median per-frame time for three repeat runs went from 0.793 to 0.334 ms in 3Band at 2 seconds, 0.751 to 0.343 ms for native PWV7 at 4 seconds, and 1.002 to 0.206 ms for RGB at 1 second. At 16 seconds the direct path measured 0.837 and 0.847 ms, with 16,765 quads in both versions. These are waveform geometry measurements. A separate software-rendered desktop run with one playing deck, routed delay and a 48 kHz stereo sink recorded no missed callback deadlines in either version. With four decks playing, both candidate trials had lower median UI build time, a higher 95th percentile and one callback over budget each. The two baseline trials had zero overruns. Each trial measured 239 UI builds on a shared Linux VM. This test does not establish a four-deck latency improvement on DJ hardware.

A two-deck callback replay also compared an FX rack switched off after use with an unopened rack. At 48 kHz the processed audio was bit-identical and the bypassed rack skipped the FX processor across all 728 warm-up and timed callbacks at 128 and 512 frames. Physical MIDI and audio-interface latency depend on the controller, driver and buffer size.


## Deck resampling and recordings

The decks read decoded audio at fractional positions whenever the file's rate differs from
the device's or the tempo, key or a bend moves it. `sinc::read` interpolates with a
Kaiser-windowed sinc (32 zero crossings each side, about 100 dB of stopband) whose cutoff
follows the read rate: the file's Nyquist frequency when the deck reads at most one source
frame per output frame, the output's when it reads faster, down to an eighth of the file's
(a 192 kHz file on 44.1 kHz up to +60 %) ([#123](https://github.com/fantuz/recordbox/issues/123)).
The kernel's transition band is the top tenth below the lower Nyquist frequency, so images
and aliases are at least 90 dB down unless they land there (above 19.8 kHz for a 44.1 kHz
file, above 21.6 kHz on a 48 kHz output). The time stretcher and the sampler and Groove
Circuit clips read through it too, and since 0.11.11 so do stem parts (below).

- The tables hold 32 cutoffs per octave (about 12 MB, built in 50–80 ms). The player builds
  them when it starts and before each output stream, and every decode (deck loads, sampler
  pads, analysis) builds them first on its own worker thread; the audio thread never does.
  A read takes the nearest step and blends two steps' weights across the middle of each, so
  sweeping the tempo or bending never switches the filter abruptly.
- When the output is at least twice the file's rate and the file plays at about its own speed
  (its frames arrive at 42 kHz or more in output time), every image is ultrasonic and a 34-tap
  kernel is used instead of 64 (images of everything up to 16 kHz in a 44.1 kHz file stay
  75 dB down). Its weights blend into the full kernel's between read rates of 0.47 and 0.5
  and as the frames slow from 42 to 40 kHz, so neither switches abruptly either.
- A deck at the file's own rate and speed reads samples directly, with no kernel. A move
  while playing lands on a whole frame. A paused deck keeps the position it is moved to (rim
  and jog moves keep their fractions); once it plays, and after a start ramp, a bend or a loop
  wrap, it glides onto a whole frame, at most 0.2 % fast or slow (3.5 cents) for at most 250
  frames. A whole frame at exactly half rate (44.1 kHz on 88.2 kHz) is read directly too. A
  constant reads back exactly anywhere.
- The kernel adds no latency: the track is in memory, so it is centred on the position.
- A separated track's parts are read with the same kernel at the parts' own rate (44.1 kHz),
  each channel from its own plane, with the same partial sums in the same order. Before 0.11.11
  they were read with the cubic while the original used the kernel. The instruments are the
  original less the other parts, so the two interpolations' difference stayed in them: with a
  44.1 kHz track at +3 % on a 48 kHz output, a muted vocal's 15 kHz came back at -15.2 dB. It
  is now below -60 dB (`audio::stem_mix_tests::a_muted_part_leaves_no_treble_at_fractional_reads`;
  for 44.1 kHz files the parts and the original read bit for bit alike). Parts are read only
  while one is muted or off unity, so the extra cost (three parts' kernels besides the
  original's) applies then. A progressive separation's parts are read from one slab where the
  kernel's span fits, frame by frame across two slabs, and they fade into the original
  before the kernel's reach first needs an unfinished frame.

| Measured (#123, the sound report's measures) | 4-point cubic | Band-limited |
|---|---|---|
| 44.1 kHz file on 48 kHz: 16 kHz gain / its image | -2.07 dB / -13.8 dB | 0.00 dB / -110 dB |
| 96 kHz file on 48 kHz: 30 kHz folded to 18 kHz | -0.0 dB | -113 dB |
| 192 kHz file on 44.1 kHz at +16 %: 22 kHz folded to 18.6 kHz | 0 dB | -103 dB |
| 20 kHz from a 96 kHz file on 44.1 kHz | | -0.003 dB |
| 997 Hz THD+N, 44.1 kHz file on 48 kHz | -89.6 dB | below -100 dB |

Cost per stereo read on a shared 2-core VM (release; figures move by up to half with the
machine's load): cubic 10–15 ns; band-limited 88–142 ns at up to one source frame per output
frame, 94–118 ns at 1.06, 150–200 ns at 2.1, 314–430 ns at 5 (192 kHz files on 44.1 kHz),
62–86 ns with the short kernel. A read that blends two kernels costs about 1.3 times a full
one near unit rate (114–136 ns between the short and full kernels, 130–134 ns between two
cutoff steps at 1.06) and 1.45 times at 2.3 (239–253 ns), because across the narrower kernel
it interpolates both. A deck playing at the file's own rate and speed costs what the cubic
did.

| Worst case: four key-locked decks (two reads a frame while grains cross-fade) and four sampler pads | Cubic | Band-limited |
|---|---|---|
| 48 kHz, 44.1 kHz files | 0.6–0.8 % of a core | 5.2–5.7 % |
| 48 kHz, 48 kHz files, key up about 0.9 semitone (blending two cutoff steps) | 0.8 % | 6.7 % |
| 44.1 kHz, 96 kHz files on the decks | 0.6–0.8 % | 7.5–10.7 % |
| 44.1 kHz, 96 kHz files, key up (blending two cutoff steps at 2.3) | 0.7 % | 10.7 % |
| 96 kHz, 44.1 kHz files | 1.2–1.7 % | 7.4–7.6 % |
| 96 kHz, 44.1 kHz files at +2.4 to +8.9 % or the key up 0.4 to 1.5 semitones (short and full kernels blending) | 1.6 % | 11.2 % |
| 192 kHz, 44.1 kHz files | 2.4–3.3 % | 14.7–16 % |

The table counts the resampling reads only. Keylock's grain search (`Stretch::pick`) comes on
top: it runs once per 20 ms hop inside the callback it lands in. Until
[#317](https://github.com/fantuz/recordbox/issues/317) its work grew with the file's rate times
the output's: 79–190 µs per grain at 48 kHz and 2.2–2.7 ms at 192 kHz on CI's x86 runners, so
at 192 kHz with 512-frame buffers (2.67 ms) one grain could fill most of the callback it landed
in. The search is now capped near the 48 kHz search's work at every rate: above it, the best
lag on a coarse grid first, then every lag around it at full resolution. 44.1 and 48 kHz
outputs with files up to 48 kHz keep the full search and their output. Measured with
`keylock_alignment_timing` and `keylock_callback_timing` (ignored tests in
`audio::resample_tests`) in the test build on a shared 2-core Linux VM, in two sessions
alternating the builds (the VM's load moved the second session's figures up to twice the first's;
the ranges cover both):

| Per grain, median (multiply-adds) | Before | After |
|---|---:|---:|
| 48 kHz file on 48 kHz | 137–139 µs (155,890) | 128–137 µs (the same search) |
| 96 kHz file on 96 kHz | 453–465 µs (588,274) | 172–184 µs (179,074) |
| 44.1 kHz file on 192 kHz | 353–366 µs (515,541) | 108–126 µs (133,151) |
| 192 kHz file on 192 kHz | 1.63–1.67 ms (2,282,482) | 0.27–0.28 ms (229,610) |

| Four key-locked decks with their grains in one callback, 512 frames | Period | p99 before | p99 after |
|---|---:|---:|---:|
| 48 kHz, 48 kHz files (second session) | 10.7 ms | 1.44–1.45 ms | 1.39–1.50 ms (same search) |
| 96 kHz, 96 kHz files | 5.3 ms | 2.2–4.8 ms | 1.2–1.6 ms |
| 192 kHz, 44.1 kHz files | 2.67 ms | 1.7–3.2 ms | 0.74–1.3 ms |
| 192 kHz, 192 kHz files | 2.67 ms | 7.3–15.1 ms | 1.5–2.6 ms |

The worst callback of 192 kHz files at 512 frames went from 10.5–18.6 ms to 1.8–4.7 ms. With
64-frame buffers at 192 kHz (0.33 ms) four coinciding grains still overrun (p99 1.1–1.8 ms,
6.5–6.6 ms before); spreading a search over the hop's callbacks would be the next step. STEMS
decks are not counted.

Recordings are converted to 16 bits by rounding to nearest with TPDF dither of ±1 LSB
(`recorder::Pcm16`): no offset (JUCE's conversion, which rekordbox uses, sat half an LSB
low), a noise floor of -96.3 dBFS, and tones below one LSB kept (a -100 dBFS tone came out
5.8 dB louder as a square wave). Samples already on the 16-bit grid, such as digital silence,
are written unchanged. The recorder's resampler passes 20 kHz flat and stops at the file's
Nyquist frequency, so from a 48 kHz device a 23 kHz tone no longer folds to 21.1 kHz
(-32.5 dB before, below -110 dB now).

## Auditioning Rekordbox MP3 timing

A cue stores a time into a track. MP3 encoders can put a short lead-in before
the music. Two players can therefore read the same cue time and start on
slightly different sounds. For example, we encoded a click at 1.000 s. With
one 44.1 kHz MP3 it played at 1.000 s using the usual recordbox timing and
at 1.025 s using the timing traced from AlphaTheta Rekordbox 7.2.19. A cue
at 1.000 s in the second case starts about 25 ms before the click. The amount
depends on the file. A timing difference of this kind persists even when both
players show exactly the same BPM.

**Which timing should I use?** Open recordbox normally for cues you placed
by ear in your usual collection. If a cue imported from AlphaTheta sounds
early or late, use the separate Rekordbox timing collection to compare it.
In Preferences, search for **MP3 cue timing** to see which timing is active.

1. In your usual collection, pick an MP3 with an imported cue on a clear
   kick or snare. Note its timestamp and listen to the start of the cue.
2. Quit recordbox and open the timing trial using the command for your build
   below. The footer shows a library path ending in
   `mp3-timeline-rekordbox/library.db`. A fresh trial starts with its own
   collection. Import the same AlphaTheta library snapshot, or add the same
   MP3 and seek to the timestamp you noted.
3. Play the cue or seek point and listen for the attack. You can do the whole
   comparison locally without writing back to AlphaTheta. Quit and open
   recordbox normally to return to your usual collection. Launch the trial
   again to keep working in its collection.

| How you installed recordbox | Start the timing trial |
| --- | --- |
| Windows portable ZIP | In PowerShell in the extracted folder, run `.\recordbox.exe --mp3-timeline rekordbox`. |
| Linux archive | In the extracted folder, run `./recordbox --mp3-timeline rekordbox`. |
| macOS app in Applications | In Terminal, run `open -a /Applications/Recordbox.app --args --mp3-timeline rekordbox`. |
| Homebrew | In Terminal, run `recordbox --mp3-timeline rekordbox`. |

The launcher's `--help` lists `--mp3-timeline` on builds that include the
trial. The choice lasts for that launch. Both collections read the same
source audio and keep their own cues, grids, waveforms and preferences.
They share downloaded STEMS models. The trial saves fresh MP3 separations
on its own clock. Other formats can reuse compatible separations. Each
collection clears or prunes its own cache. Backups restore into the
collection with the matching clock.

For a technical comparison, the Rekordbox clock retains encoder delay and
counts a leading MP3 info frame when its header matches the following audio
frames. Other formats decode as usual. Both collections live under your
recordbox data folder, or under `PREPDECK_DATA` if you set it.

Both clocks keep the sample positions that grids, cues and analyses were
made on when the decoder library changes. Symphonia 0.6.1 decodes MP3, FLAC,
WAV, AIFF and ALAC to the same samples as 0.5.5, and AAC and Ogg Vorbis
within float rounding. Recordbox restores 0.5.5's positions where 0.6
differs. It decodes the CRC-protected Info frame that LAME writes with `-p`
as audio, as 0.5.5 did. It drops the half block that 0.6 returns for the
first Vorbis packet. A damaged MP3 frame still becomes silence of its frame
length. 0.6 decodes silent MP3 granules that 0.5.5 counted as damaged
packets. It also reads the length of CRC-protected VBR files from their Info
tag, where 0.5.5 estimated it and reported them as cut short. The
`audio::decode_positions` tests pin these positions. The ignored
`audio::decode_snapshot` probe compares every decode path between two
builds.

## Performance mode and sleep

Recordbox requests protection from idle sleep during Performance mode. Windows
applies the system and display request on the window thread. macOS combines a
latency-critical App Nap activity with `caffeinate`. Linux asks the desktop
screen saver and runs `systemd-inhibit` separately. The requests end on leaving
Performance mode or quitting. Local policy can still lock the desktop or put
the computer to sleep. Check power and lock settings before a set: the
[maximum performance checklist](PERFORMANCE-CHECKLIST.md) lists them for each system.

The Linux and macOS helper runs on a worker. After a 250 ms startup check,
the worker checks every five seconds even when the window is hidden. A failed
launch or unexpected exit gets one delayed retry per session. Look for the
result in `recordbox.log`. A running helper reports best effort. Desktop bus
errors and the helper's status are separate. Linux closes a pipe to stop the
inhibitor's child on each mode change, including when the app exits abruptly.

On Linux, **Use the performance power profile in Performance mode**
(Preferences > Audio > Configuration, off by default) also asks
power-profiles-daemon on the system bus to hold its `performance` profile
while Performance mode is on. Recordbox calls `HoldProfile` on
`org.freedesktop.UPower.PowerProfiles` first, then on the older
`net.hadess.PowerProfiles`. A third worker keeps the bus connection and the
hold's cookie. It calls `ReleaseProfile` on leaving Performance mode, turning
the option off or quitting; quitting waits at most 250 ms for that. The daemon
also drops the hold when Recordbox exits or crashes, and when you choose
another profile. Recordbox then leaves the profile alone until Performance
mode or the option turns it on again. The daemon's reply confirms the hold, so
there is no startup check; while the hold lasts, the worker checks every five
seconds that the daemon still lists it. A missing daemon, a machine without a
performance profile or a refusal is one line in `recordbox.log`, with one
delayed retry per session and no message on screen. The profile costs battery
life and heat, and a hot laptop may throttle and lose the gain. Realtime
scheduling does not change.

None of these workers changes saved settings or requires elevated permissions;
polkit lets the active local session hold a power profile.

**Power state (#297).** A quarter of a second after entering Performance mode,
a worker writes one line to `recordbox.log`, for example
`Performance mode power: battery 54% · plan Balanced · power mode balanced`.
It starts with AC, battery (with the charge when known), `AC (no battery)`
for a desktop, or `power source unknown`. The rest depends on the system:

- **Windows:** `battery saver on` when it is on, the active power plan's name
  and the effective power mode (the Settings power mode slider and battery
  saver together; Windows 10 1809 and later). None of them needs administrator
  rights.
- **macOS:** Low Power Mode on or off (macOS 12 and later) and the thermal
  state: nominal, fair, serious or critical. AC or battery comes from
  `pmset -g batt`.
- **Linux:** the computer's own supplies in `/sys/class/power_supply` (a
  mouse or headset battery does not count) and power-profiles-daemon's active
  profile, or `profile unavailable` without the daemon.

On Windows, Performance mode also opts recordbox out of power throttling, so
Windows 11 cannot move a minimised or hidden window's process to efficiency
cores or ignore its timer requests. MMCSS already protects the audio callback;
this keeps the interface and MIDI threads at full speed. Leaving Performance
mode hands the decision back to Windows. The log records the outcome, for
example `Performance mode: Windows power throttling off (execution speed and
timer resolution)`. Windows 10 has no timer-resolution setting, so there it
reads `execution speed only`.

On macOS the worker reads Low Power Mode and the thermal state again every
five seconds while Performance mode lasts. A change is logged, such as
`macOS thermal state: serious (was fair)`, next to the
`Audio output timing … driver XRUNs` lines, so a thermal slowdown can be told
apart from other drop-outs. When Performance mode starts with Low Power Mode
on, or it is turned on during the set, recordbox shows a notice once: "Low
Power Mode is on: macOS lowers performance, and audio may drop out. Turn it off
in System Settings → Battery." The notice does not stop anything. Thermal
changes are only logged in Performance mode.

## Linux deck loading and playback

**Realtime scheduling (#131).** On its first callback the performance output's ALSA thread asks for `SCHED_FIFO` (priority 70, or lower to stay within your rtprio limit). That works for root, for `CAP_SYS_NICE` and for users with an rtprio allowance such as the `audio` group on most distributions. Otherwise recordbox asks RealtimeKit (`rtkit-daemon`) over the system D-Bus, within its limits (usually priority 20). Only outputs that CPAL itself would promote are asked for: hardware PCMs such as `hw:` and simple conversions on top of them. A `default` that goes through PipeWire or PulseAudio (an ioplug), `null`, `plughw:`, `dmix` and other plugins stay at normal priority, because a plugin can spin or wait on a sound server; the log says why. rtkit requires a CPU-time limit for the process's realtime threads, so recordbox lowers `RLIMIT_RTTIME` to rtkit's maximum as the hard limit and half of it as the soft limit. At the soft limit the kernel sends SIGXCPU, and recordbox puts the audio thread back to normal priority (keeping the reset-on-fork flag, which only `CAP_SYS_NICE` may clear) and logs it. Without that, a sustained callback overload would reach the hard limit, where the kernel kills the whole program. recordbox only asks rtkit when SIGXCPU still had its default action at startup: an inherited "ignore" or another handler would let that kill happen, so the thread then stays at normal priority. A SIGXCPU with no realtime audio thread registered, for example from a CPU-time limit (`ulimit -t`), keeps its default action and ends the program as before. If both requests refuse, playback continues at normal priority. Controller workers ask for `nice -5` and fall back to rtkit's high-priority call. So does midir's ALSA input thread, which receives each controller message before recordbox's `midi-in` worker does: the first message on each port's thread raises it once (#297). None of these use a realtime class. The log records the outcome once, for example `Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit`. `RECORDBOX_NO_REALTIME=1` skips the audio thread's request and the controller threads' `nice -5` and rtkit requests. In Performance mode recordbox also asks the desktop's `org.freedesktop.ScreenSaver` service (GNOME, KDE) not to blank or lock the screen, in addition to `systemd-inhibit`.

**Buffer size ([#296](https://github.com/fantuz/recordbox/issues/296)).** A new Linux install starts at 256 frames (5.3 ms at 48 kHz) in **Preferences → Audio → Buffer size**, as a new macOS install does ([#297](https://github.com/fantuz/recordbox/issues/297)); Windows keeps the device's own setting. Preferences saved by an earlier version keep their size, including **Device setting**; **Reset to defaults** goes to 256 frames on Linux and macOS. With CPAL 0.18 a fixed size of N frames is one ALSA period of N frames with two periods queued. Through PipeWire's ALSA plugin the period becomes the plugin's `node.latency` (N/rate, at least 64 frames at 48 kHz), so PipeWire runs that small. With **Device setting**, CPAL leaves the period to the plugin, which takes PipeWire's default quantum, usually 1024 frames (21.3 ms). When the output goes through a sound server (`default`, `pipewire`, `pulse`, `sysdefault`, or any other output that opened as an ALSA ioplug) and the size is **Device setting**, the Audio page says so in one sentence and offers **Use 256 frames**. A smaller buffer reacts sooner but leaves each callback less time. After the open output reports driver XRUNs, the Audio page suggests one size up instead, without a pop-up. To find the smallest size your computer holds, use the [guided buffer check](#check-the-buffer-size-with-your-busiest-layout).

**Lower latency.** Buffer sizes and their delay, shared output versus **Exclusive mode (direct to the sound card)**, the performance power profile option, **Check buffer size…** and optional system settings, each with its downside, are in the [Linux low-latency guide](LINUX-LOW-LATENCY.md). Linux archives include its read-only check script, `tools/recordbox-linux-audio-check.sh`.

The published 0.5.3 Linux build can start HTDemucs when an already-analyzed
track is loaded and the model has been downloaded. Ejecting the track previously
left the separation worker running. In the Linux build, the model runs on the
CPU even when the window uses an accelerated OpenGL driver.

Ordinary deck loads now reuse cached stems. To split an uncached track, press a
stem part button. To do that automatically on a CPU, turn on both **Separate
tracks when they are loaded** and **Allow automatic separation on CPU** in
**Preferences → Extensions → STEMS**. This opt-in also applies to preferences
saved by older versions. When the last deck releases a track, the worker checks
for cancellation between model layers. A tensor operation already underway
finishes first. A second deck holding the same track can keep using the job.
Explicit library analysis has its own queue.

The blue dial next to Preferences sets the master volume. Drag it, scroll over it
or use the default keyboard shortcuts `=` and `-`. Double-click restores the default level.
The two bars beside it read the live stereo output. The small bar farther right
shows the time spent in the most recent audio callback as a percentage of one
buffer period. A tooltip shows the value. The footer identifies a model download,
separation or cancellation while it is underway. These controls work in Export
and Performance. See the setting-panel diagrams on pages 70 and 128–129 of the
[rekordbox 7.2.18 manual](https://cdn.rekordbox.com/files/20260807093645/rekordbox7.2.18_manual_EN.pdf).

The standalone launcher accepts these session options. Running `./recordbox`
again restores ordinary loading and playback.

| Command | Use |
| --- | --- |
| `./recordbox --disable-load` | Browse, import, analyze and audition in the library. Deck Load, including Return, double-click, drag and Sequence Load, is disabled. |
| `./recordbox --disable-play` | Load and inspect tracks, waveforms and cues with audio output and library previews disabled. |
| `./recordbox --disable-load --disable-play` | Work on the library with both deck loading and audio disabled. |

Linux defaults to 30 frames per second during playback. Choose 15 fps, 30 fps or
the display rate under **Preferences → View → Display Type → Waveform → Playback
animation**. Export mode releases idle audio output after two seconds and
reopens it on demand. Performance mode and an initialized sampler keep their
output clock ready; library preview releases its own output on Stop or completion.

The sampler starts with its built-in metronome click. Where an installed
rekordbox click is available, the sampler loads it in the background and uses
it when ready. A missing or unreadable file leaves the built-in click active.

**Reopening a direct card output.** Recordbox normally opens the replacement stream before it closes the current one. ALSA opens a direct card output (`hw:`, `plughw:`) only once, though, and so does `sysdefault:` or `front:` on a card without dmix. When the buffer size, rate, channel pair or output changes and the current or the new output is one of these, Recordbox closes the current stream first. The change, and each step of **Check buffer size…**, then makes a short gap instead of failing as busy. For `sysdefault:`, `front:` and other card configurations, a test open without waiting tells whether ALSA would refuse the second stream. PipeWire and PulseAudio outputs (`default`, `pipewire`, `pulse`), `jack` and `dmix` still open the replacement first. If the card refuses the new setting after the old stream closed, Preferences restores the last working setting. Otherwise Recordbox keeps trying the selected output, as after a disconnect. The scripted-card tests in `app/src/audio/linux_reopen_tests.rs` check this order; check it on a real card by changing the buffer size and rate on its `hw:` output and running the buffer check.

### Linux exclusive mode

**Preferences → Audio → Exclusive mode (direct to the sound card)** is off by default and applies to direct card outputs: `hw:CARD=…` and `plughw:CARD=…` ([#296](https://github.com/fantuz/recordbox/issues/296)). For `default`, `pipewire`, `pulse` and other plugins the switch is disabled; choose the card's `hw:CARD=…` output to use it. Saved preferences do not change.

Before it opens the card, Recordbox reserves it with the D-Bus device reservation protocol on the session bus, as JACK does. It takes the name `org.freedesktop.ReserveDevice1.Audio<N>`, where N is the ALSA card index. WirePlumber (PipeWire) and PulseAudio own that name for each card they manage. Recordbox asks the owner to release the card at priority 10. WirePlumber holds its cards at priority -20 and PulseAudio at 0, so both release the card and remove its outputs. JACK holds its cards at the highest priority and keeps them. The card then opens directly through ALSA, without the sound server's buffering.

While exclusive mode is on, other applications and system sounds can't play through this card. Bluetooth outputs aren't available, because they only exist inside the sound server. Everything comes back when you turn exclusive mode off, choose another output or quit: Recordbox closes the card, gives the name up and the sound server takes the card back. Changing the rate, buffer size or channel pair keeps the reservation and reopens the card with a short gap. While Recordbox's output is open, it refuses every request to release the card. Export mode closes an idle output after two seconds but keeps the reservation. While the output is closed, an application with a higher priority, such as JACK, can take the card, and the next playback asks for it again.

If the owner refuses, nothing closes: the current output keeps playing and exclusive mode stays off. The message names the owner from its reservation, for example `Jack audio server`. If the owner does not answer within 3 seconds, the card opens without a reservation and the Audio page names the owner. If the card is still busy after it was reserved, for example because an application opened `hw:` without reserving it, the message names the process from ALSA's substream status (`/proc/asound/card<N>/pcm<D>p/sub*/status`), the reservation is given back and exclusive mode stays off. Recordbox then keeps trying the selected output, as after a disconnect. In both cases Recordbox does not ask for that card's reservation again, and opens it without one, until you choose another output or turn exclusive mode off and on. Waiting for the owner, and for a sound server to close the card after a takeover, holds up the window. An owner that never answers therefore costs one pause of up to 3.5 seconds, not one at every recovery retry. Audio keeps playing meanwhile. A session bus that does not answer when Recordbox connects holds up only that request, not later ones. Without a session D-Bus (some minimal sessions and containers), the card opens directly without a reservation and the Audio page says so. A sound server that holds the card then keeps it, and the open fails as busy.

The Audio page shows whether the card is reserved, and the log records `Exclusive mode: reserved sound card 1 (Audio1) from WirePlumber`. To see who holds a card, run `busctl --user list | grep ReserveDevice1`. Realtime scheduling is unchanged: `hw:` outputs already ask for it, and `plughw:` stays at normal priority (see above).

The protocol details follow the Device Reservation Spec 1.0, JACK2's `dbus/reserve.c` and `dbus/audio_reserve.c`, PulseAudio's `src/modules/reserve.c`, `reserve-wrap.c` and `alsa-util.c`, and WirePlumber's `modules/module-reserve-device` and `src/scripts/monitors/alsa.lua`. The scripted-bus tests in `app/src/audio/linux_reserve_tests.rs` and the private `dbus-daemon` tests in `app/src/audio/linux_reserve_bus_tests.rs` check the protocol, not a sound card. Qualify each setup by hand before relying on it: an onboard card held by WirePlumber, a USB interface, a PulseAudio-only system and a card JACK holds. Check playback, pause in Export mode, turning exclusive mode off, choosing another output, quitting, and unplugging during playback.

## STEMS across decks and windows

In **Export → 2 Players** and **Dual Player**, use **STEMS · SEPARATE** on one deck and **STEMS · QUEUE** on the other. Enable the STEMS button in the player layout options if the controls are hidden. Each deck has its own part switches. In Performance, hover the deck overview for its separation status. The footer identifies the active track.

recordbox runs one full deck separation at a time. The deck reports when it is reading audio, checking the device, waiting for another GPU job, loading the model or saving. The first segment can take some time on older hardware. The percentage begins when the model reports measured progress. A queued track can play its original audio. Canceling that request leaves the running track alone. If both decks request the same track and model, they share one job.

Switching layouts, entering Edit or Full Browser, and detaching or closing the library window let an existing job continue while its track stays on a deck. Ejecting or replacing the last copy requests cancellation. Completed parts load from cache on later deck loads and application launches, subject to the storage limits in Preferences. The Linux Vulkan build requires a manual request to start a new separation. [STEMS storage and backups](LIBRARY-SYNC.md#how-much-separation-is-saved)

## MIDI after a window stall

In Performance mode with the internal mixer and a headphone output, mapped
channel CUE, MASTER CUE, headphone MIX and LEVEL update the monitor signal
on the MIDI worker. MIX and LEVEL also follow the sampler's cue switch.
A knob sweep leaves at most one headphone notification for the interface.
The next frame shows the final settings without playing back the sweep.
Fast channel faders, trim, EQ and crossfader still reach the engine on every
packet. Once 128 events are waiting, an uninterrupted sweep keeps only the
last pending value per control in addition to that first batch. EQ and stem
levels remain separate. A button, relative turn or port change starts a new
batch so it keeps its place between sweeps.

Master volume and mute now update all four decks on each edit, including
parked decks, so routine redraws skip a separate pass over the deck locks.
During ordinary playback, controller lamps can use the audio callback's last
sample for the same track, including the slip switch, search direction and
stem mutes. Stopped decks, loop pad details and stale samples use a
nonblocking read. An unavailable deck keeps its previous lights.

Each frame's deck hand-off ([#60](https://github.com/fantuz/recordbox/issues/60))
compares what it would write (about 30 controls per deck: tempo, bend, faders, EQ, COLOR,
CUE level, sync state and so on) with what it last handed over for the same loaded audio.
When nothing changed it takes no deck lock at all, so a frame never waits for the audio
callback or a controller worker, and the callback never waits for the frame. A change takes
the lock and writes every control, as before. The positions it reads for MASTER handover come
from the callback's published record; without a running output a busy deck keeps its last
reading instead of being waited for. Every 250 ms an unchanged deck is handed over
again, only if its lock is free, in case another writer replaced a value. Hand-offs after an
interface action (a button, a menu) still write every deck. Decks the layout hides are put
away only when their lock is free, on a later frame otherwise. The Performance pads and SEQ.
CALL read the sampler's state from a snapshot the audio callback publishes after each period,
without the sampler's lock. Without a running output they take the lock only if it is free.
`player_ext::frame_publish_tests` holds a deck, a hidden deck and the sampler from another
thread for 300 ms: before, a frame waited 300 ms for each and 100 unchanged frames took 200
deck locks; now they take none and the frame does not wait.

In debug builds, the player and MIDI control paths log deck locks held longer
than 100 microseconds. Timing starts after acquisition. The lock is released
before logging, and repeated warnings are limited to counts 1, 2, 4, 8 and so
on. These messages are separate from audio callback timeout counters.

Recordbox discards deferred gestures that are at least 500 ms old for search,
pitch bend, reverse buttons, tempo taps, Pad FX beat changes, slicer adjustments
and Release FX presses and turns. Button releases still reach the original
control. Persistent direction switches, faders and controls already handled by
the engine retain their usual behavior.

Fast Beat Jump pads and dedicated whole-beat jump buttons can seek on the
MIDI worker while a deck plays on a valid grid, even with a shared FX command
waiting on the window. They preserve phase across tempo changes. Stopped decks,
loops, fixed half-beat buttons and pending deck commands still use the UI path.
When redraws stop, a worker checks engine feedback roughly every 33 ms.
This timer covers transport, jog rings and meters. UI-owned effects and their
lamps can still wait for a redraw.

## Hardware setup

On the first GUI launch of a new recordbox version or acceleration build, recordbox reads the CPU architecture and available instructions, usable logical CPUs, system memory and the GPU information available to that build. It checks for local beat-model and STEMS files. The setup record belongs to the active recordbox library. Changing the adapter or its reported driver can refresh the recommendation. On a later launch with the same hardware and version, recordbox reuses the saved setup and checks current eligibility. Running an actual separation exercises the selected backend.

## Track analysis workers

In **Preferences → Analysis → Track Analysis**, **Automatic** reserves one logical CPU where possible, caps the pool at twelve workers and reduces the count when RAM is limited. A four-core machine can use up to three automatic workers. **Preferences → Extensions → STEMS** shows which backend the package supports and why a control is unavailable. An eligible adapter still needs to pass its first-use device check. A saved manual worker count or STEMS model selection carries across upgrades, subject to runtime safety checks.

Pick one worker to limit CPU usage during a set. A single track can overlap
waveform and loudness measurement with tempo and key detection. Key detection
follows the beat grid. Several tracks share the same worker limit.

Analysis and STEMS threads run below normal priority on every platform: below
normal on Windows, the utility QoS class on macOS and five steps nicer than the
interface on Linux. On Windows, analysis and background separation (key
detection) also ask for EcoQoS, which places them on the efficiency cores of a
hybrid CPU and lets Windows lower their clock, so a batch can take longer there,
especially on battery. A separation started from a deck keeps the lower priority
but not EcoQoS, and Rayon's and Candle's shared workers leave EcoQoS while it
runs, so a DJ waiting for STEMS is not slowed by efficiency cores. Windows can refuse EcoQoS
on older builds; the lower priority still applies. Database saves and the
recordings list keep only the lower priority, because SQLCipher encrypts pages
on the CPU while it holds the write lock. CPU STEMS has its own bounded pool:
[CPU threads during playback](STEMS-BENCHMARKS.md#cpu-threads-during-playback).

**Add New Analysis Data** uses the CPU for collection analysis in both the
standard Windows build and the Radeon DirectML build. DirectML accelerates
STEMS separation. The worker setting limits CPU concurrency. The batch also
budgets memory for the tracks it decodes together. On Windows it takes half
the smaller of available physical memory and the memory Windows can still
commit to the process. Tracks with an unknown duration run alone. If a track
outgrows its share, it can retry once with the full batch budget. If that
still falls short, recordbox reports the failure and keeps the track’s prior
analysis.

On Linux, the log worker checks anonymous resident memory once a second; on
macOS, the process's physical footprint (Activity Monitor's Memory figure)
against the memory an interactive load may count on (#110). Recordbox warns
after three consecutive increases of at least 16 MiB per second when the
slowest rate would use the remaining headroom within 90 seconds. A single large load or growth in file-backed pages alone does not
trigger the warning. The warning does not unload tracks or stop playback.

**For recordbox 0.9.0**, if a large selection closes the app, reopen it, set
**Analysis workers** to **1** before starting another batch, select a small
group of tracks and run **Add New Analysis Data** from their context menu.
Wait for that group to finish before selecting the next one.

To time a local collection, put one audio path per line in `tracks.txt` and run
from the repository root on an otherwise idle machine.

```sh
PREPDECK_PATHS="$PWD/tracks.txt" PREPDECK_N=1 cargo test --manifest-path app/Cargo.toml --locked --release jobs::throughput_probe::analysis_workers -- --ignored --nocapture
PREPDECK_PATHS="$PWD/tracks.txt" PREPDECK_N=3 cargo test --manifest-path app/Cargo.toml --locked --release jobs::throughput_probe::analysis_workers -- --ignored --nocapture
```

## High-precision beat grids

Turn on **Preferences → Analysis → Track Analysis → High precision: refine beat timing**
to refine beat times and fractional BPM using repeated attacks in the audio. **Normal** fits a steady tempo. **Dynamic** refines each detected tempo
segment and preserves the beat numbering across changes. The option starts off,
including when upgrading from a version that showed an inactive switch.

**Use installed beat grid model** is a separate option in the same panel. It uses compatible local beat-model files and the CPU. On eligible tracks up to 15 minutes, Normal can recognize changes in tempo and Dynamic follows changing tempo throughout. If the model files or a usable result are unavailable, recordbox uses the selected ordinary estimator. To use an existing model installation outside the default macOS path, set `PREPDECK_RB_MODELS` to its `detect_beat` directory before starting recordbox. The application does not download these files. This option works independently of the GPU backend selected for STEMS.

New analyses use the setting immediately. For an already analyzed track, select
**BPM / Grid** and choose **Track → Analyze Track**. Automatic analysis preserves
imported grids. Explicit reanalysis replaces an unlocked grid only when a new
grid is available and the saved grid still matches the one that was queued.
USB export writes refined beat times across the DAT and EXT analysis files,
including the fraction of a millisecond in the EXT beat grid.

The Rust pass samples up to 128 predicted beats per segment and looks for
consistent attacks within 40 ms of each beat. Sparse or conflicting evidence
leaves the initial estimate in place. The pass uses the already decoded audio
and works offline. Its focus is timing and small tempo corrections. A wrong
half-time choice or first downbeat still needs the grid editor.

On two 64-second generated tracks with known kick and offbeat timings, the
95th-percentile error went from 4.34 to 0.44 ms at 44.1 kHz and from 4.84 to
0.46 ms at 48 kHz. On the four bundled demo tracks, three workers took a
median of 0.779 seconds with standard analysis and 0.790 seconds with refinement
on the cloud Linux machine. The seven timed runs per setting had overlapping
ranges. To compare your collection, add `PREPDECK_PRECISE=1` to the worker
timing command above and repeat it with the same files and workers.

## Compare two pulse positions

Open **GRID → PULSE A/B** on a loaded deck, including in Performance.
Use **Compare pulses** in the enlarged waveform's context menu to inspect
a specific position. The narrow GRID strip puts it in the strip menu.
This read-only view works on locked grids. It leaves the metronome, stored
grid, undo history and export untouched.

**A** is the current grid. **B** is halfway from each beat to the next.
At 120 BPM that is 250 ms later. As the tempo changes, the offset follows
each local interval. The strip shows up to 16 intervals near the playhead
or selected time. Its underline marks the current interval.

The percentages show the share of complete intervals with a clearly
stronger bass attack on each side. The [scorer](../app/src/ui_player2/pulse.rs)
compares short first-channel windows and needs a 2.25× energy advantage
to cast a vote. Tied and quiet intervals support neither choice. Gaps and
incomplete windows are excluded. Scores require at least eight complete
intervals and four with attacks. Strong support starts at 75%. A weaker
preference needs at least 50% and a lead of 25 percentage points.

Check by ear even at 100%. A strong bass note can land between the kicks.
Neither score establishes the tempo octave, downbeat or exact alignment.
For an audible A/B test, open the same audio and markers in
[Beatgrid Studio](https://github.com/fantuz/rekordbox-beatgrid-reconstruction/pull/26).
Its `web/pulse.rs` is the matching implementation. Compare both files and
run the synthetic pulse tests in each project when changing these rules.

## Simulate one deck without music or audio hardware

From the source checkout, after installing the normal native build dependencies:

```sh
cargo test --manifest-path app/Cargo.toml --release --locked cpu_playback_cost -- --ignored --nocapture --test-threads=1
cargo test --manifest-path app/Cargo.toml --release --locked cpu_overview_cost -- --ignored --nocapture --test-threads=1
cargo test --manifest-path app/Cargo.toml --release --locked cpu_zero_gain_cost -- --ignored --nocapture --test-threads=1
cargo test --manifest-path app/Cargo.toml --release --locked cpu_collection_categories_cost -- --ignored --nocapture --test-threads=1
```

These opt-in reports have no timing pass/fail threshold. Ordinary CI exercises
audio behavior, cache invalidation and exact waveform geometry separately.

The callback benchmark generates stereo PCM in memory and calls the actual
renderer. It measures five repetitions of 20 simulated seconds, using 512-frame
buffers. The first cases are one deck with default controls, including a
44.1 kHz file on a 48 kHz output. Additional cases cover multiple decks and
effects. It excludes decoding, device/driver scheduling and the window.

The waveform benchmark measures the original and cached overview preparation
and mesh generation at changing playback positions. It distinguishes the first
cache build from later frames. It excludes GPU submission and display-driver
work. The correctness tests compare vertices, indices, colors and heights
against the original drawing path, including source changes and resizing.

## Interpret the measurements

Portable release measurements on an Intel Xeon Platinum 8573C used five-run
medians from adjacent matched runs. The unchanged renderer control varied by
less than 1%.

| Measured component | Before | After |
| --- | --- | --- |
| Default one-deck callback, 44.1 → 48 kHz, 512 frames | 17.93 µs | 14.83 µs |
| Default 3Band overview preparation and mesh, 180-second track, 1,126 columns | 0.194 ms/frame | 0.075 ms/frame |

The callback took 17% less elapsed time; the overview component was 2.60 times
faster. At 48 kHz the 512-frame playback deadline is 10.67 ms, so the callback
already used a small part of that budget. These wall-time measurements on a
shared cloud server exclude GPU/driver work and do not measure total
application CPU utilization. They cannot establish that a large process-wide
CPU increase has been reproduced or eliminated.

The original overview rebuilt whole-track columns and display transforms on
each repaint. Playback used to request a repaint every frame. The playback animation setting
now controls its cadence. Caching this unchanged work addresses a cost
that exists even with one deck and no effects. It does not slow the interface
or promise that every graphics driver will use less CPU by the same amount.

For a local comparison, use the same track, window size, display refresh rate,
device sample rate and controls. Measure after decoding and initial analysis
settle, then compare again immediately after loading an unprepared track.
Keep the worker setting and CPU power mode consistent between runs.
Containers, hybrid Intel CPUs and laptops under thermal limits can behave
differently from the cloud Xeon. Model inference was not measured here.

The follow-up reports use the same portable release toolchain on that Xeon,
pinned to one logical CPU. The category report generates 100,000 tracks and
compares the former row painter/count grouping with the cached implementation,
including actual egui widgets and tessellation. Three runs of five warm frames
follow the separately measured cold frame. Every row still participates in
keyboard focus; this is painting culling rather than widget virtualization.

| Measured component | Before | After |
| --- | --- | --- |
| Expanded Artist category, warm frame | 275.934 ms | 74.730 ms |
| All Collection categories expanded, warm frame | 570.498 ms | 114.116 ms |
| Zero channel fader, four-state callback, 20 simulated seconds, 44.1 → 48 kHz | 0.292 s | 0.031 s |

The category component was 3.7–5 times faster. The muted callback case used
about nine times less elapsed time after two seconds of warmup; ordinary unity
controls produced identical output checksums. Its absolute compute cost was
about 1.46% of one core before and 0.16% after, excluding the device and window.
This silent-gain case does not establish a cause for high CPU with untouched
controls. Category savings depend on the expanded groups and library contents;
100,000 distinct artists is a scaling stress case.

### Diagnosing interruptions when enabling effects

In Performance mode, hover the small audio-load bar beside the master meters. It shows the latest callback load, the peak since the audio output opened, and how many callbacks took longer than their buffer period. Compare the counter over the same passage with STEMS idle and then separating. The counter measures time spent inside recordbox's output callback. A driver can also deliver a callback late, so its underrun counter provides a second observation.

At 48 kHz a 128-frame buffer gives the mixer 2.67 ms. A 256-frame buffer gives it 5.33 ms and a 512-frame buffer 10.67 ms. If the counter climbs during separation, try the next supported buffer size in **Preferences → Audio** and compare the count again. A larger buffer adds latency. Separating a track before the set lets playback use the four cached parts.

### Check the buffer size with your busiest layout

Under the Buffer size slider, every platform shows the timing line: the audio path, the requested size, the latest delivered callback and the driver's latency estimate, for example `ALSA · Requested device default · Latest callback 1024 frames at 48000 Hz (21.33 ms)`. Windows adds the reason when exclusive mode fell back to shared mode.

**Preferences → Audio → Buffer size → Check buffer size…** (all platforms, [#296](https://github.com/fantuz/recordbox/issues/296)) steps the buffer down from the size the output runs at, through the slider's sizes (64 to 2048 frames) that the device accepts. With **Device setting**, the first step is the smallest slider size that holds the callbacks the device delivers: 1024 frames for PipeWire's usual quantum, 512 for WASAPI's 480-frame blocks. Before it starts, the page lists the sizes and explains that each step reopens the output the way the slider does, which makes a short gap. Use it while practising with your busiest layout, never during a gig.

Each size plays for about a minute while you play as usual. The first two seconds after a reopen are left out, since a fresh stream's first callbacks run with cold caches. A step is clean when the output reports no new driver XRUNs and no callback over its time budget, and the busiest callback stays under 70% of the period. The load is recordbox's own time in the callback. The rest of the period absorbs the scheduler's wake-up delay, the driver's or sound server's work in the same cycle and moments busier than the practice run.

The check stops at the first step that is not clean. It recommends the smallest clean size plus one slider step of margin, within what the device accepts. If even the first step was not clean, it recommends keeping the current size. A table shows each step's driver XRUNs, over-budget callbacks, peak load and result. Nothing changes until you press **Apply**.

A step counts only if the output delivers it. The check compares the callbacks the output delivers with the step's size. Larger callbacks mean the sound server or driver keeps its own period, for example PipeWire with `clock.force-quantum`, standard shared WASAPI's 480-frame blocks below 512 frames, or a low-latency WASAPI period another application holds. That step shows as **not delivered** with its callback size, the check stops there, and the result says why. It recommends only sizes that were delivered. If the first size isn't delivered, the current setting stays.

- The check keeps going with the Preferences window closed, and announces the result.
- It never reopens the output during a recording or recording standby. The button is unavailable then, and a step that ends during a recording waits for it to stop.
- **Cancel** puts the output back at the saved size. Sizes under test are never saved.
- Choosing another size, output, rate or channel pair, switching to an external mixer, or losing the output stops the check without reopening anything.
- The check needs the window: it advances from the window's frames. Minimising the window cancels it and puts the output back at the starting size at once. If the window stops drawing for more than two seconds (on some systems a minimised or covered window draws nothing), the check is cancelled as soon as drawing resumes, and the output goes back to the starting size then.
- The log records each step and the recommendation, for example `Buffer check · 256 frames · clean · driver XRUNs 0 · over-budget callbacks 0 · peak load 41% · 60 s`.

After the open output reports driver XRUNs, the Audio page suggests one size up, without a pop-up. Counters start over whenever the output reopens. `audio::buffer_check::tests` drive the check with simulated readings. They do not measure a device.

Live FX run on the CPU. Delays, filters and feedback use samples from the preceding frames, and the mixer needs the result in the current audio buffer. Sending each short block to the GPU would add a submission and a wait, competing with STEMS on a shared adapter. A long convolution rendered ahead of playback would have a different latency budget.

In a device-free comparison on one Linux Xeon core, Echo's median processing time at 48 kHz and 128 frames went from 22.82 to 20.43 µs. Reverse Delay went from 17.14 to 15.74 µs. At 512 frames the corresponding times were 87.47 to 80.24 µs and 60.10 to 56.27 µs. Reverb Up stayed about the same. The comparison interleaved the same input across the revisions and verified the output samples. These rack timings exclude the driver and OS scheduling.

When you first assign Beat FX to a channel, enable PAD FX, master RELEASE FX,
or MERGE FX, the interface prepares the requested audio buffers with the
effects rack mutex released. The audio callback can keep using the previous
settings during setup. Later assignments reuse the prepared buffers and their
delay history.

Tempo reaches the effects without the rack mutex: the interface publishes each
unit's channel tempos, the master RELEASE FX tempo and each PAD FX tempo every frame
(`fx::TEMPO`), and the callback copies them into the rack it already holds. Riding a
tempo fader therefore no longer turns each frame into a blocking rack update (#171).

An idle master RELEASE FX preference reuses the last fully prepared rack
settings. Pressing or releasing the control still reaches the rack. Changes
to the sample rate or effect settings invalidate the cached values.
Active PAD FX and MERGE FX retain their per-frame updates.

With a test track loaded, the screenshot benchmark can report how often the
audio callback timed out waiting for the sampler, a deck, or the effects rack.
On Linux, run `PREPDECK_BENCH=240 ./recordbox --screenshot fx-check.png`
from the portable folder. The benchmark attempts muted playback and prints the
counters to the terminal. A rack timeout can bypass effects for that callback.
Several lock attempts can time out in the same callback. For audible dropouts,
compare the counters with the audio driver's underrun report.

## Capture frame timing during playback

Press **Ctrl+Alt+Shift+F12** in the main window to start or stop a frame timing capture. On macOS, use **Cmd+Option+Shift+F12**. The status message shows the CSV path in your system temporary directory. You can also start a capture at launch by setting `RECORDBOX_FRAME_STATS=1` or using a new CSV path as the value. The capture opens a new file and reports an error if that path already exists.

To investigate mouse-motion stutter on Windows, play the same track on the same renderer and layout. Record about ten seconds with the pointer still, ten seconds sweeping it across the waveform and library, then ten seconds still again. Check pointer drag and wheel controls separately. The `pointer_moves` and `raw_mouse_moves` CSV columns count normal pointer movement events and raw mouse movement events delivered to each UI update; they contain no positions or motion deltas. Compare the frame intervals, not just the update CPU time. By default the Windows client does not subscribe to raw mouse reports, since it handles pointer interaction through the usual window events. To compare against the old input path, set `RECORDBOX_RAW_MOUSE=1` in the shell for one launch and repeat the test with the same renderer; remove it afterward.

Repeat the same actions with and without background analysis. Stop the capture and wait for **Frame stats saved** before collecting the CSV. File writing runs on a worker with a bounded queue. If the destination falls behind, `skipped_rows` shows the number of missing samples before the next row. The stop message summarizes up to 100,000 uninterrupted intervals. When a capture includes steady playback, the summary uses successive playback frames from the same mode and redraw cap. Use separate captures to compare different caps. The CSV retains idle frames and transitions.

- `interval_ms` is the time between recorded updates. Idle time and skipped rows can lengthen it. `update_ms` measures the main UI update, and `prev_cpu_ms` is eframe's previous-frame CPU estimate.
- `playback_redraw_fps` records the rate scheduled by the deck transport in that update, including an automatic cap after an audio overrun. The value is `0` at display rate and empty when the decks are idle or hidden.
- `slowest_step` identifies the longest timed UI step for that update. Work outside those steps also contributes to `update_ms`.
- `analysis_save_count` counts analysis results whose SQLite save was attempted in the update. `analysis_save_total_ms` and `analysis_save_max_ms` show the combined and longest save times. For queued analysis, save timing includes the attempt to reserve the write lock, any transaction and any rollback. Worker preview and file-stamp preparation are outside that timer, and deck refresh counts only in the overall UI update. `analysis_commit_max_ms` shows the longest explicit SQLite commit attempt and is empty on updates without one.
- The lock columns count audio callback contention and timeouts since the previous recorded row. The totals include Groove Circuit and EDIT alongside the separate deck, sampler and rack counts. All five share the same retry budget. A rack timeout can bypass FX for a buffer, a missed deck lock can involve an idle deck, and an EDIT timeout skips only the editor's contribution.
- `audio_load_pct` estimates how much of the buffer period the latest callback spent processing. `audio_over_budget` counts callbacks that exceeded their budget. That counter starts over when the output stream changes. Callbacks that arrive late can still finish within budget.
- `audio_requested_frames` records the fixed buffer size sent to the backend for the active stream. It is empty when the stream uses the device default, including if the selected size fell outside the device's supported range. `audio_callback_frames` records the most recent block delivered to recordbox, in frames per channel. Divide it by `audio_sample_rate_hz` to get the duration in seconds. Callback measurements are empty before the stream delivers its first block, and all three fields are empty when there is no stream.
- `master_nonfinite_samples` is the number of individual non-finite samples replaced with silence by the master FX and pre-recorder safety checks since the previous saved row. It does not count samples already cleaned in deck, effect-internal or device stages. This column is appended in 0.10.7; older captures do not include it.
- `audio_callback_min_frames` and `audio_callback_max_frames` show the smallest and largest blocks delivered since the active stream opened. They cover callbacks between UI updates and reset when the stream reopens.
- `input_events` counts all input events delivered to the update. `repaint_causes` lists the source locations (`file:line`) that asked for a repaint since the previous update, with `library:` for the detached library window and `follow-up` for egui's second update after an immediate request. Both columns are appended in 0.11.10. [Find what asks for a redraw](FRAME-TIMING.md#find-what-asks-for-a-redraw) explains how to summarise them.

To investigate pauses during batch analysis, run the same batch in fresh test libraries on internal storage and on the storage where you noticed the pauses. Save both timing CSVs and compare the updates with high `analysis_save_max_ms` and `analysis_commit_max_ms`. SQLite can checkpoint during a commit, so a long commit identifies where time was spent and calls for a separate checkpoint measurement. [Group the intervals after save attempts](FRAME-TIMING.md#check-frame-gaps-after-analysis-saves) with the frame analyzer.

Compare the timestamps of audible gaps, long updates and audio counter changes. Activity in the same interval helps narrow the search. It takes a lock trace or playback test to identify the holder of a contested lock or confirm an underrun.

## Measure Windows output buffers and redraw pacing

In **Preferences → Audio → Buffer size** (shown on every platform), check the active stream's request and latest callback size, sample rate, and block duration. If callback sizes vary, the panel shows their observed range since opening. After reopening a stream, the readout waits for its first observed callback. The values update when the panel redraws.

The Windows package uses shared-mode WASAPI unless exclusive mode or low-latency shared mode is selected (below). CPAL 0.18.2 converts the fixed frame request to a buffer duration, rounded to the nearest 100 ns, at stream initialization. With the device default it passes no duration, and Windows chooses one. On each event it asks the audio engine for available frames, so the delivered block size can differ from the request and vary between callbacks. Compare the requested and observed columns in steady captures at two supported buffer settings on the same device and sample rate. The CSV samples the latest callback at each UI update. A block's duration is one part of the output path, and end-to-end latency needs a separate loopback measurement. [CPAL WASAPI stream creation](https://docs.rs/crate/cpal/0.18.2/source/src/host/wasapi/device.rs) · [CPAL WASAPI callbacks](https://docs.rs/crate/cpal/0.18.2/source/src/host/wasapi/stream.rs)

`.\recordbox.exe --audio-devices` prints the outputs recordbox can open, with the names **Preferences → Audio** uses, and exits. Windows x64 downloads (from 0.10.0) also list ASIO drivers as `ASIO: <driver>`. They bypass WASAPI, so the notes above do not apply to them.

### WASAPI exclusive mode

**Preferences → Audio → Exclusive mode (WASAPI)** (off by default, Windows only) opens the selected WASAPI output exclusively and event-driven, without the Windows audio engine's mixing and buffering ([#61](https://github.com/fantuz/recordbox/issues/61)). Each device event asks for exactly one period, so the callback size is fixed: the buffer size chosen above, or the device's default period for **Device setting**, and never less than the device's minimum period. If Windows reports that the period is not aligned, recordbox asks again for the aligned period Windows proposes. Recordbox tries 32-bit float, 32-bit integer, 24 bits in a 32-bit container and 16-bit integer PCM at the chosen rate, in that order. Outputs that accept only packed 24-bit samples stay in shared mode.

If the device is busy, exclusive mode is disabled in Windows Sound settings or the selected format is unavailable, Recordbox tries shared mode on the same device. It also does this if the exclusive stream cannot queue its first silent buffer or start in time. The log records the reason. When shared mode succeeds, the Audio page shows why exclusive mode was unavailable.

Exclusive mode reserves the output even when playback is paused. To let other apps use it, turn off exclusive mode, select another device or exit Recordbox. ASIO drivers already hold the output exclusively, so this setting only applies to WASAPI.

Changing the buffer size, rate, channel pair or output can cause a short gap. If either stream is exclusive, Recordbox closes the current stream before opening the replacement. If a setting fails, it restores the last working settings, then tries the device defaults. If another output refuses to open, it tries the previous one again. Recordbox remembers successful format and period probes for the session and clears them after a configuration refusal.

If a named output is missing at startup, Recordbox waits for that output. When a device is unplugged during playback, Recordbox pauses playback and retries the selected output every two seconds. After a sample-rate change or driver reset, Recordbox tries to reopen the selected output.

The Audio page shows the path (`WASAPI`, `WASAPI exclusive`, `WASAPI low-latency shared`, `ASIO`), requested buffer and delivered period. When available, **Output latency** is the difference between CPAL’s playback and callback timestamps. For WASAPI exclusive it includes the endpoint’s stream latency plus one period. Use a loopback measurement to check actual end-to-end latency. The `audio output opened` log entry records the path, sample format, requested buffer and any period reported at open.

Before relying on exclusive mode, test an onboard codec and a USB interface at 44.1 and 48 kHz. Check playback, pause, switching back to shared mode, a second app holding the device, exclusive mode disabled in Windows and unplugging during playback. Compare the smallest buffer that stays free of dropouts with shared mode and ASIO on the same hardware. Measure jog-to-sound delay with the [MIDI replay tooling](studies/midi-replay/README.md).

### WASAPI low-latency shared mode

**Preferences → Audio → Low-latency shared mode (WASAPI)** (off by default, Windows only, from 0.11.10) keeps the output shared, so other applications stay audible, but asks the Windows audio engine for a smaller period than its usual 10 ms ([#297](https://github.com/fantuz/recordbox/issues/297), item 7). It uses `IAudioClient3`. `GetSharedModeEnginePeriod` reports the engine's default, fundamental, minimum and maximum periods for its mix format. `InitializeSharedAudioStream` then opens an event-driven stream at the buffer size chosen above, rounded up to a multiple of the fundamental period and kept between the minimum and the maximum. **Device setting** asks for the minimum. The maximum is usually the default, so buffer sizes above about 10 ms give the default period. The driver decides the smallest period: Microsoft's inbox HD Audio driver allows 128 to 480 frames at 48 kHz (2.67 to 10 ms), and drivers without small-buffer support offer 10 ms only. CPAL's shared streams call `IAudioClient::Initialize` with `AUTOCONVERTPCM` and always get the engine's default period ([CPAL WASAPI stream creation](https://docs.rs/crate/cpal/0.18.2/source/src/host/wasapi/device.rs)). [Low Latency Audio](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio) · [InitializeSharedAudioStream](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient3-initializesharedaudiostream)

The stream plays the engine's mix format as it is, because Windows converts nothing for it. That format is normally 32-bit float. The channel count and rate are the ones set for the device in Windows Sound settings. Each device event writes what fits in the stream's buffer, at most one period, so the callback size is the engine period. It is shorter only when the buffer is still partly full. The render thread, MMCSS "Pro Audio" registration and device-loss handling are exclusive mode's. Exclusive mode and low-latency shared mode exclude each other: turning one on turns the other off. Neither applies to ASIO drivers.

Recordbox opens the standard shared stream instead, logs the reason and shows it on the Audio page (**Low-latency shared mode unavailable, using standard shared mode: …**) when:
- Windows has no `IAudioClient3` (before Windows 10);
- the driver offers no period shorter than the default;
- the mix format is not 32-bit float or 16-, 24-in-32- or 32-bit PCM;
- the sample rate chosen on the Audio page is not the engine's (choose the engine's rate or **Device setting**);
- the stream cannot open, queue its first silent buffer or start in time.

The engine runs at the period of the first stream on the endpoint, and every later stream gets that period. If another application already holds the engine at 10 ms, the stream opens at 10 ms. When Windows answers `AUDCLNT_E_ENGINE_PERIODICITY_LOCKED`, Recordbox joins the engine at its current period. Once the stream has started, Recordbox reads the period the engine actually runs at (`GetCurrentSharedModeEnginePeriod`); if it is longer than the period asked for, each event takes the engine's whole period. The Audio page shows it after the requested buffer, for example `Engine period 128 frames (2.67 ms)`. It also says what decided the period: the driver's smallest, the engine's largest, the next multiple of the fundamental period, or **held there by another application (asked for … frames)**. In that last case, close the other application and reopen the output. When the buffer size, rate, channel pair or output changes, Recordbox closes its own low-latency stream before opening the replacement, so it never holds the engine at its old period itself. If low-latency shared mode is on but unavailable for the output, because the driver offers no period shorter than the standard one, the standard shared stream opens its replacement first, as without the option, so the change makes no extra gap. **Output latency** includes the stream latency the engine reports plus one period.

Qualification is manual, on a real Windows 10 or 11 machine and in Windows Sandbox, with a USB interface and an onboard Realtek device, at 44.1, 48 and 96 kHz:
- compare the engine period shown with the buffer size chosen, at **Device setting** and at 64, 128 and 256 frames;
- play a browser or media player through the same output and check that both stay audible;
- start that application first, then Recordbox, and check that the readout says the period is held;
- set a rate the engine does not run at, and an older driver if one is at hand, and check the fallback reason;
- switch between exclusive mode, low-latency shared mode and ASIO, pause, and unplug during playback;
- compare the smallest dropout-free buffer and the jog-to-sound delay ([MIDI replay tooling](studies/midi-replay/README.md)) with standard shared mode, exclusive mode and ASIO.

In Windows Sandbox the output is the host's audio, redirected through a virtual device. A Sandbox run checks the switches, the readout and the fallback path, not the latency of the host's hardware.

For frame pacing, capture steady playback at each redraw cap and at display rate. Keep the display refresh rate and workload fixed. Compare each `interval_ms` with the previous row's `playback_redraw_fps`. Use uninterrupted rows with `skipped_rows` at zero and check the nominal periods of 66.7, 33.3, and 25 ms for 15, 30, and 40 fps. Capped frames follow a fixed schedule, so their mean interval should equal the nominal period. Before 0.9.20 each period was counted from the frame before it, which added that frame's update time and the wake-up delay: a 30 fps cap measured 35.7 ms, 28.0 fps, on one Windows PC, and 33.3 ms, 30.0 fps, from 0.9.20. A cluster near 15.6 ms can also reflect redraw events, display synchronization, or scheduling under load. The pinned winit already attempts a high-resolution waitable timer for deadline waits on supported Windows versions, with a fallback when unavailable. [winit Windows event loop](https://docs.rs/crate/winit/0.30.13/source/src/platform_impl/windows/event_loop.rs)

For jog timing, launch with `RECORDBOX_MIDI_LOG=1`. Each input row's `backend_ms` is the timestamp reported by the MIDI backend in milliseconds. WinMM uses whole milliseconds, so several packets can share that value. Use those rows to compare jog counts and platter motion during a fast scratch. [MIDI replay notes](studies/midi-replay/README.md)

## Check memory kept per drawn frame

On Windows, NVIDIA's OpenGL driver can keep memory for every frame recordbox draws (#97). On one laptop with driver 621.47 (RTX A2000 Laptop GPU), private memory grew by about 0.11 MB per frame with an empty library, and by about 0.6 MB per frame with a deck playing in PERFORMANCE: 35 MB/s at 60 frames/s. A run left playing crashed with an access violation (`0xC0000005`) when its private memory reached about 36 GB, the commit limit on that laptop. On the same laptop, Intel's OpenGL driver kept nothing per frame for the same builds.

The growth is process memory, not GPU memory. It follows the number of frames drawn, not playback: a paused deck grows too while the pointer moves over the window. CUDA is not involved: the standard and CUDA12 builds grew by the same amount per frame on the NVIDIA GPU, and the CUDA12 build kept nothing while Intel graphics drew its window and CUDA still loaded. A standalone WGL program using egui's pattern of buffer uploads, textures, scissoring and context switches kept nothing on the same driver.

What recordbox asks of the driver each frame was counted on Linux (0.11.4, Mesa, 1280 × 960, a demo track playing): about 300 `glBufferData` calls carrying 0.9–1.0 MiB of vertices and indices, about 150 draws, and no texture uploads or new textures. egui re-specifies one vertex buffer and one index buffer for every mesh. From 0.11.10 Recordbox joins most of those meshes ([fewer meshes per frame](#fewer-meshes-per-frame-01110)). The memory kept per frame on the NVIDIA laptop (0.11 MB with an empty library, 0.6 MB playing in PERFORMANCE) is of the same order as these uploads. NVIDIA's forum has reports of the same leak in `nvoglv64.dll` under per-frame buffer uploads on workstation GPUs, the RTX A2000 Laptop among them, from driver 572.83 on, still present on 595.97; creating a debug context or enabling debug output stops it there ([NVIDIA developer forum](https://forums.developer.nvidia.com/t/quadro-card-memory-leak-under-per-frame-vbo-churn/349313)).

That does not settle #97: the standalone WGL program above kept nothing. An earlier build on the A2000 laptop grew by 24 MB/s while minimised at about 4 frames a second, which per-frame uploads could not explain. With 0.11.13 (30 Dec 2026, driver 621.47) that did not reproduce: minimised at about 4 frames a second the same laptop grew by 0.02 MB/s with mesh joining and 0.44 MB/s without, so the growth followed the frames drawn. Playing in the window it kept 27.6–27.8 KB per frame (2.0 MB/s at 73 frames/s), about a fifth of the 0.6 MB per frame seen before; the difference is not explained (older build, other deck content).

**The NVIDIA OpenGL memory workaround** is therefore off by default. On Windows, **Preferences → View → Graphics → NVIDIA OpenGL memory workaround** chooses it from the next start; `RECORDBOX_GL_DEBUG_OUTPUT` (any case) overrides the saved choice for one session:

| Choice | `RECORDBOX_GL_DEBUG_OUTPUT` | What it does |
|---|---|---|
| Off (default) | `off`, `0`, `false` | Nothing |
| Debug output, unfiltered | `unfiltered`, `on`, `1`, `true` | `glEnable(GL_DEBUG_OUTPUT)` with no filter and no callback: what the forum reports |
| Debug output, notifications muted | `muted` | Debug output with notifications disabled and a callback that counts errors and warnings; the app log reports new counts once a minute |

Either mode applies only when GL_VENDOR or GL_RENDERER names NVIDIA; on another driver the log says it was not applied. When the environment variable sets the mode, Preferences shows the choice disabled with "Set by RECORDBOX_GL_DEBUG_OUTPUT for this session". CI runs the muted mode once on Mesa with `RECORDBOX_GL_WORKAROUND_ANY_DRIVER=1`, a switch for that check only, so the callback setup stays covered. The startup log names the choice (`renderer: NVIDIA OpenGL memory workaround on: …`). When the private-memory growth warning fires while NVIDIA's OpenGL driver draws the window and the workaround is off, the warning points to this setting and to Direct3D 12. Measured on two NVIDIA laptops with 0.11.13, neither mode reduced the growth (table below). On the RTX A2000 Laptop neither had a visible CPU cost: 25, 22 and 24 % of a core with off, unfiltered and muted during paced playback.

**Measuring it on the A2000 laptop** (same extracted build, same frame cap, pagefile on, nothing else running):

```bat
set exe=<folder>\recordbox.exe
python packaging\memory_growth.py --executable %exe% --output off        --warmup 20 --measure 120 --playback-seconds 400 --max-mb-per-s 1 --env RECORDBOX_GL_DEBUG_OUTPUT=off
python packaging\memory_growth.py --executable %exe% --output unfiltered --warmup 20 --measure 120 --playback-seconds 400 --max-mb-per-s 1 --env RECORDBOX_GL_DEBUG_OUTPUT=unfiltered
python packaging\memory_growth.py --executable %exe% --output muted      --warmup 20 --measure 120 --playback-seconds 400 --max-mb-per-s 1 --env RECORDBOX_GL_DEBUG_OUTPUT=muted
```

Then run the three again with the window minimised: start the command, wait for the deck to play (the report's `playback_started_s`), minimise the window, and leave it minimised until the command ends. Use `--output off-min` and so on. For each run keep `memory-growth.json` (MB/s, KB per frame, frames per second) and the two `renderer:` lines from `application.log`. If a mode stops the growth with the window shown but not when minimised, the minimised growth has another cause.

| Setup | Result |
|---|---|
| Windows, NVIDIA OpenGL driver | Measured: grows per frame, standard and CUDA12 builds |
| Windows Optimus laptop, CUDA12 build | Draws on the NVIDIA GPU by default, so it grows |
| Windows Optimus laptop, standard build | Drew on Intel graphics by default |
| Windows, Intel OpenGL driver | Measured: no growth |
| Windows, NVIDIA OpenGL with the workaround on (either mode) | Measured, no effect. Paced KB per frame, off / unfiltered / muted: Quadro P2000 (582.99) 30.9 / 31.5 / 31.3; RTX A2000 Laptop (621.47) 27.7 / 27.8 / 27.7 (0.11.13) |
| Linux, Mesa llvmpipe, a deck playing | Measured: no growth (0.9.20 and 0.11.4, 120 s; CI checks each build) |
| Windows AMD, Windows on Arm, Linux NVIDIA | Not measured |
| macOS | No NVIDIA OpenGL driver |

recordbox prints the OpenGL driver to standard error at startup, for example `renderer: OpenGL 4.6.0 NVIDIA 621.47 | NVIDIA Corporation | NVIDIA RTX A2000 Laptop GPU/PCIe/SSE2`.

Fewer frames keep less memory. During playback the drawing rate in **Preferences → View → Waveform** limits frames. In 0.9.21 and earlier, the REC panel's level meter asked for a frame every 36 ms, and egui shortened that by its predicted frame time to about 20 ms. So 15 fps playback drew about 60 frames a second whenever the REC panel showed a level, also while minimized. The meter now follows the playback rate while decks play, and keeps its own 36 ms when they are stopped.

On an Optimus laptop, Intel graphics can draw the window while CUDA keeps using the NVIDIA GPU. The measurements chose the GPU by setting `SHIM_MCCOMPAT=0x800000000` (integrated) or `0x800000001` (NVIDIA) in recordbox's environment. The NVIDIA Control Panel's per-program **Preferred graphics processor** setting makes the same choice, but it was not measured.

On Windows, recordbox also warns if its own private memory is rising steadily and could consume the remaining system commit in roughly 90 seconds. Brief allocation spikes such as loading a track do not trigger this check. The warning asks you to pause and save; it does not stop playback automatically or fix the driver. The separate system-wide low-commit warning still applies.

To measure a build, run the check with the recordbox executable:

```sh
python packaging/memory_growth.py --executable <folder>/recordbox.exe --output memory-report
```

The check starts the screenshot benchmark on a new data folder, waits 15 seconds, samples memory for 30 seconds, and divides the growth by the frame rate from the app's frame statistics. It fails above 32 KB per frame, and writes `memory-growth.json` and the application log to the output folder. Windows measures private bytes (the commit charge), Linux anonymous resident plus swapped memory, and macOS resident memory. Add `--env SHIM_MCCOMPAT=0x800000001` to draw on an Optimus laptop's NVIDIA GPU. The benchmark draws as fast as the driver allows, so compare KB per frame between drivers rather than MB per second. CI tests the check against a stand-in process; CI runners have no NVIDIA GPU, so the driver measurement is manual.

### Measure while a deck plays

The leak in #97 showed while the transport ran. `--playback-seconds` writes a synthetic demo track of that length (a 124 BPM kick and chord) into the new data folder, waits until the benchmark's deck is playing, starts the warm-up from there, and fails if the transport stops before the measurement ends. `--max-mb-per-s` adds a limit in MB per second beside the one per frame. The report lists every sample in `series_mb`.

```sh
python packaging/memory_growth.py --executable <folder>/recordbox.exe --output playing \
  --warmup 20 --measure 120 --playback-seconds 400 --max-mb-per-s 1
```

A machine without a sound card cannot run the output callback, and ALSA's `null` device takes audio millions of times faster than real time. On Linux, `--paced-alsa` builds `packaging/alsa_paced_output.c` (needs `cc` and the ALSA headers) and selects it through `ALSA_CONFIG_PATH` for recordbox only: a test output that takes 48 kHz audio at the wall-clock rate in periods of up to 1024 frames. CI runs this on every Linux archive under Xvfb and Mesa (`--warmup 20 --measure 90 --playback-seconds 240 --max-mb-per-s 1`) and keeps the report as an artifact. It covers recordbox's own memory and Mesa, not NVIDIA's driver.

On a 2-core Linux VM with Mesa llvmpipe, 0.11.4 and 0.9.20 both played the synthetic track for 120 s at 48 kHz with 1024-frame callbacks and kept their anonymous memory flat (+0.02 MB, 0.02 KB per frame at about 9 drawn frames per second).

### Measure several renderers and settings at once (Windows)

The [Windows performance kit](../packaging/perf-kit/README.md) runs these measurements unattended from a released Windows ZIP, in Windows Sandbox or on the PC itself, with a double-click: idle, paced playback (only the app's own redraw schedule, 20–60 s) and the forced 900-frame bench, for Direct3D 12 and OpenGL, with and without mesh joining. `run-host-nvgl.cmd` draws OpenGL on an Optimus laptop's NVIDIA GPU (`SHIM_MCCOMPAT=0x800000001` in Recordbox's environment only) and measures each NVIDIA OpenGL memory workaround mode; `run-nvgl-followup.cmd` then repeats the paced runs per workaround mode and with mesh joining on and off, with the window shown and minimised. `packaging/perf-kit/analyze_kit.py` reports MB/s and KB per drawn frame as `memory_growth.py` does, frame pacing through `analyze_frame_stats.py`, and CPU. The kit replaces your user folder, user name and computer name in the files it writes; attach the one results folder (without `data`, `tmp` and `cache`) to [#97](https://github.com/fantuz/recordbox/issues/97). An earlier copy of the kit made the 30 Dec 2026 measurements on two NVIDIA laptops. The copy in the repository adds those replacements and has not yet run on Windows; its analyser is tested on synthetic results.

### Compare renderers during the Windows crash investigation

Use the same extracted build on the Intel renderer and on NVIDIA OpenGL, and
check the recorded renderer in each report. Run the bounded empty-library
benchmark first. The helper stops at 512 MiB of measured growth by default,
including during warm-up. Use `--max-growth-mib` to choose a smaller budget.
An early stop leaves the JSON report, startup log and any frame statistics
written before it stopped.

To compare playback with FX off and on, keep the renderer, version, audio
output, buffer, and frame cap the same. Record the private memory trend and
frame statistics over equal short windows. Save the app log so the FX changes,
GPU driver, audio settings, and any low system commit warning can be lined up
by time. Leave the Windows pagefile enabled and stop after a low commit warning
or a clear upward trend. Keep any existing Windows event or dump for a separate
crash diagnosis.

The earlier measurements linked growth to the NVIDIA OpenGL renderer and the
number of frames. The kernel crash in #93 still has no confirmed faulting
module. [Windows crash report](https://github.com/fantuz/recordbox/issues/93) ·
[Memory investigation](https://github.com/fantuz/recordbox/issues/97)

### Fewer meshes per frame (0.11.10)

egui starts a new mesh whenever the clip rectangle or the texture changes, and Recordbox clips most widgets, list cells and waveforms to their own rectangles. From 0.11.10 Recordbox joins those meshes at the end of each egui pass, before eframe draws them (`app/src/frame_uploads.rs`, #297 item 6). A mesh joins another draw only when every pixel it can cover passes both scissor rectangles, as egui_glow and egui-wgpu round them. It moves back past earlier draws only when it cannot touch their pixels. Meshes that cannot draw a pixel are dropped. The same triangles reach each pixel in the same order. A software coverage check confirms this on random frames at 100, 125, 150 and 200 % scale and on the benchmark frame below. Vertices, indices and textures stay the same; only the number of draws and buffer uploads falls.

Joining is on by default only when OpenGL draws the window: the default on Windows, macOS and Linux. egui_glow uploads a vertex and an index buffer for every mesh, so each joined mesh saves two `glBufferData` calls and a draw. egui-wgpu, which draws Direct3D 12 on Windows, already writes all of a frame's vertices in one staging upload; there a joined mesh saves only a draw call and a scissor change, while the extra tessellation remains. Joining therefore stays off with Direct3D 12 unless `RECORDBOX_MESH_BATCHING=1` (also `on`, `true`). From 0.11.11 it also stays off when OpenGL runs on AMD's driver: Recordbox reads `GL_VENDOR` and `GL_RENDERER` when the window opens and treats "ATI Technologies", "AMD", "Radeon" and "radeonsi" as AMD. `RECORDBOX_MESH_BATCHING=0` (also `off`, `false`) turns it off with any renderer, and `=1` turns it on with any. Each start, and each renderer change after a graphics error, decides again for its new window; the log says `graphics: mesh joining on (Glow)`, `off (GlowAmd)` or `off (Wgpu)`.

Measured on bare-metal Windows 11 with the released 0.11.10, in bench mode (Performance view, one deck playing, about 950 frames per run), median frame CPU with joining off and on:

| Renderer and GPU | Off | On |
|---|---:|---:|
| OpenGL, Intel UHD 630 | 3.66 ms | 2.96 ms |
| OpenGL, NVIDIA Quadro P2000 | 2.25 ms | 2.10 ms |
| OpenGL, AMD Radeon Vega 8 (mean of three alternating pairs) | 3.02 ms | 3.48 ms |
| Direct3D 12, NVIDIA Quadro P2000 | 1.63 ms | 2.30 ms |
| Direct3D 12, AMD Radeon Vega 8 | 4.13 ms | 5.90 ms |

Each vendor was measured on one GPU model, so the AMD rule rests on one integrated GPU; [#297](https://github.com/fantuz/recordbox/issues/297) has the captures. The 0.11.11 build was checked on the same Vega 8, alternating with 0.11.10 in one session: it logs `off (GlowAmd)`, and its default frame CPU was 3.21 ms against 3.52 ms for 0.11.10's joined default ([#299](https://github.com/fantuz/recordbox/pull/299)). AMD's OpenGL drivers on Linux and macOS follow the same rule but weren't measured. In Windows Sandbox, where the host GPU is virtualised, joining cost 0.15 to 0.37 ms on both renderers, so measure on the real machine.

Screenshots at 1512 × 921 with Mesa llvmpipe under Xvfb, with and without `RECORDBOX_MESH_BATCHING=0`, from the same synthetic profile: the default layout matched pixel for pixel. The four-deck Performance layout with the browser matched except for the same three anti-aliased glyph-edge pixels in both pairs of captures, each one level of 255 apart. The coverage check rules out a change of coverage or order on the benchmark frame. The likely cause is llvmpipe's arithmetic for a mesh drawn under a different scissor, but that wasn't proven for the screenshot frame. Repeated captures with the same setting matched apart from the header clock and, in one capture, an audio-output status message.

The headless benchmark `app::frame_upload_tests::four_decks_and_library_frame_uploads` draws four stopped decks with synthetic tracks and the library in Performance mode at 1512 × 921 points and 100 % scale. It counts what egui_glow would upload in each of 30 steady frames (2-core Linux VM, test profile):

| Per frame | egui's own meshes | Joined |
|---|---:|---:|
| Meshes (draws; two buffer uploads each in egui_glow) | 837 | 149 |
| Meshes started by a clip change / a texture change | 624 / 2 | 146 / 2 |
| Vertices / indices | 63,398 / 150,687 | 63,398 / 150,687 |
| Vertex and index bytes | 1.87 MB | 1.87 MB |
| Texture updates after the first frame | 0 | 0 |
| Tessellation time, median of three runs | 1.07–1.13 ms | 2.08–2.65 ms |

The test fails above 225 joined meshes, or if a steady frame uploads a texture. Set `RECORDBOX_FRAME_UPLOADS_REPORT` to a folder to keep `frame-uploads.json` and the primitives of the last frame. Most remaining draws are list rows: a cell whose background reaches half a pixel past its clip still needs that clip. Joining costs about 1–1.5 ms per frame in the test profile (opt-level 2 with debug assertions, which check every mesh) on a shared 2-core VM. A release build was not measured. With Mesa llvmpipe, where a draw costs little, the median interval of 300 playing frames stayed within run-to-run noise: 61.7–63.9 ms joined, 60.6–70.6 ms not joined (three runs each, load average 3–4). With OpenGL this replaces about 690 draws and 1,380 `glBufferData` calls. Neither a release build nor Direct3D 12 was measured. On the NVIDIA laptop, compare the memory kept per frame with OpenGL and `RECORDBOX_MESH_BATCHING=0`.

## Check sustained Linux process CPU

In the usual Linux `top` display, 100% means one logical CPU. On a four-core
machine, a process at 80% uses roughly 0.8 of one core; monitors using a
whole-machine percentage have a different scale.

Let loading and initial analysis settle, then compare the same track and audio
settings with a smaller window, the Simple Player, and expanded versus collapsed
Collection categories. These comparisons distinguish display and library work
from the audio callback. Keep screen refresh and CPU power settings fixed.

`glxinfo -B` identifies the renderer. `llvmpipe` or `softpipe` indicates software
graphics; an `NVE4` renderer identifies the Nouveau NVIDIA hardware path. Graphics
driver CPU time belongs to Recordbox's process too, so high process CPU alone
does not identify which part of the application is busy.

Inspect threads during playback with:

```sh
top -H -p $(pgrep -n -x recordbox)
```

The main thread has the same thread ID as the process ID. Sample before Load,
after Load while paused, during Play, and several seconds after Eject. Compare
`rb-stems`, Candle's matrix workers and `rb-analysis-*` with `cpal_alsa_out`
and any `llvmpipe-*` workers. A busy main thread points toward
interface or driver work; a busy ALSA output thread needs device/callback
investigation. This is a diagnostic distinction, not an automatic diagnosis.

The screenshot benchmark requests continuous repaint itself. Its update timings
exclude GPU/driver work and cannot establish idle CPU usage. Whole-process tests
on a virtual display with software graphics also do not reproduce an older
physical GPU or its driver. Collection and zero-gain reports measure specific
components, not a promised reduction in total process CPU.

## Direct3D 12 on Windows (#97)

From 0.10.0, **Preferences → View → Graphics** can draw the window with Direct3D 12 instead of OpenGL, from the next start. The choice is saved in `renderer.txt` in the data folder because it is needed before the library opens. A new choice starts as a trial (`d3d12-trial`, then `d3d12-starting`); three UI updates confirm it as `d3d12`. Closing cleanly before confirmation leaves the trial pending. After an interrupted trial or a reported Direct3D 12 window error, the next normal launch uses OpenGL and explains the fallback. This does not recover a running window or keep audio playing through a window failure. `--renderer opengl` or `--renderer d3d12` (or `RECORDBOX_RENDERER`) applies only to that session and does not change the saved choice, even if the window fails. The app log names the renderer: `renderer: OpenGL …` or `renderer: Direct3D 12 | Dx12 | <adapter> | driver …`, which `packaging/memory_growth.py` reports beside its measurement. To compare, run the playback memory measurement once with each renderer on the same NVIDIA PC.

**First start on NVIDIA's OpenGL driver (0.11.11).** The driver is only known once the OpenGL window exists. When it is NVIDIA's and `renderer.txt` does not exist yet (no renderer was ever chosen), Recordbox writes `d3d12-trial`, logs `renderer: NVIDIA's OpenGL driver draws this window and no renderer was chosen; Direct3D 12 starts as a trial from the next start (#97)` and shows a note once. The next start is an ordinary Direct3D 12 trial, with the fallback above. A saved choice (including `opengl` after a fallback), `--renderer`, `RECORDBOX_RENDERER`, screenshot and benchmark runs and replacement windows never trigger it.

Measured on TIM-N683 (Quadro P2000, driver 582.99, Windows build 26300, released 0.11.10, 27 Dec 2026), with OpenGL put on the Quadro through Windows' per-app GPU preference and memory sampled each second:

| Run | Private memory | Per frame |
|---|---:|---:|
| OpenGL, Intel UHD 630, forced redraws (200 s) | −0.01 MB/s, 83 MB | 0 |
| OpenGL, Quadro, forced redraws (200 s, ×2) | +1.61 MB/s | +27.6 KB |
| OpenGL, Quadro, a deck playing, capped redraws (60 s, ×2) | +1.47 MB/s | +35.5 KB |
| OpenGL, Quadro, debug output unfiltered (×2) or muted | +1.63 to +1.66 MB/s | +28 to +30 KB |
| OpenGL, Quadro, mesh joining off | +8.05 MB/s | +137 KB |
| Direct3D 12, Quadro, every run above | flat (±0.02 MB/s), about 800 MB | 0 |
| Either renderer, normal start left idle | flat | (no frames) |

So on this driver the growth follows the buffer uploads per frame, mesh joining divides it by five, and the debug-output workaround does not help. Direct3D 12 commits about 800 MB (about 250 MB resident) but does not grow.

Measured again with the released 0.11.13 on 30 Dec 2026, OpenGL put on the NVIDIA GPU for Recordbox's process only (`SHIM_MCCOMPAT=0x800000001`), a deck playing at the display rate for up to 60 s:

| Laptop | OpenGL on NVIDIA, paced | Workaround on (either mode) | Direct3D 12 |
|---|---|---|---|
| TIM-N683, Quadro P2000, driver 582.99, 60 Hz | 30.9–31.5 KB per frame, 1.8 MB/s | no change | flat, 780–830 MB private |
| TIM-N785, RTX A2000 Laptop, driver 621.47 | 27.6–27.8 KB per frame, 2.0 MB/s at 73 frames/s | no change | flat, 626 MB private while playing |

Forced redraws keep the same amount per frame (30.5–31.3 KB on the P2000). OpenGL on either laptop's Intel graphics kept nothing. Left playing for an hour, NVIDIA's OpenGL driver would keep about 6.5–7 GB, so Direct3D 12 remains the advice on these GPUs.
