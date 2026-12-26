# Low-latency playback on Linux

This guide explains the recordbox settings that decide how quickly sound reaches
your speakers on Linux, what each one costs, and the optional system changes
that can help further. Start with recordbox's own settings. The system changes
are optional, and each one has a downside.

Linux archives include a read-only check script that suggests settings for your
machine: [Run the check script](#run-the-check-script).

## What latency is, and why a glitch is worse

Recordbox prepares audio in small blocks called the **buffer** and hands them to
the sound card. While you hear one block, the next one is being prepared. A
smaller buffer means less delay between moving a fader or pressing a pad and
hearing the result. It also leaves the computer less time to prepare each block.

If the next block isn't ready in time, the card has nothing to play. You hear a
click or a short gap. Linux calls this an **XRUN**. Everyone in the room hears a
glitch. A steady delay of a few milliseconds is much less noticeable: 10 ms is
about the delay you hear 3.4 m from a speaker. So choose the smallest buffer that
never glitches during a whole set, plus one step of margin.

## Buffer sizes at 48 kHz

Choose the size under **Preferences → Audio → Buffer size**. A buffer of N frames
is one period of N frames. Two periods are queued at the card, so the delay you
hear is roughly two periods.

| Buffer | One period | Two queued (roughly what you hear) | Typical use |
| --- | --- | --- | --- |
| 64 frames | 1.3 ms | 2.7 ms | Direct output on a well-tuned machine |
| 128 frames | 2.7 ms | 5.3 ms | Direct output; scratching and pad drumming |
| 256 frames | 5.3 ms | 10.7 ms | Default for new Linux installs; most DJing |
| 512 frames | 10.7 ms | 21.3 ms | Older or busy machines, laptops on battery |

At 44.1 kHz each figure is about 9% longer. The sound card's converter adds a
little more, usually well under a millisecond, and USB interfaces add a
millisecond or two.

New Linux installs start at **256 frames**. Settings saved by earlier versions
keep their value, including **device default**. Through PipeWire, device default
leaves the size to PipeWire, which then runs at its default quantum, usually
1024 frames (about 21 ms per cycle). An explicit size asks PipeWire for that
latency instead: recordbox's period becomes PipeWire's `node.latency`, down to
64 frames at 48 kHz.

When the output goes through a sound server and the buffer is on device default,
**Preferences → Audio** shows a hint with a **Use 256 frames** button.

## Shared output or Exclusive mode

Recordbox can play through the desktop's sound server or straight to the card.

**Shared output** (`default` or `pipewire`) goes through PipeWire or PulseAudio.

- Other applications, system sounds and Bluetooth headphones keep working.
- The desktop's volume control applies.
- PipeWire runs its whole graph at the smallest latency an application asks for,
  so a small recordbox buffer makes every application's audio wake up more often.
  That costs some CPU time.
- PipeWire's own realtime threads drive the card. Recordbox's audio thread stays
  at normal priority, because a sound-server plugin can wait on the server.
- Through PipeWire the delay is close to the table above, plus PipeWire's own
  margin at the card. PulseAudio adds more buffering; prefer a direct output
  there.

**Exclusive mode (direct to the sound card)** applies to direct card outputs, the
`hw:` and `plughw:` entries in Preferences → Audio. Turn it on under
**Preferences → Audio**; it is off by default.

- Recordbox reserves the card through the desktop's device reservation protocol,
  as JACK does. WirePlumber, PipeWire or PulseAudio then let go of the card, and
  recordbox opens it directly.
- Recordbox releases the card when you turn the option off, choose another output
  or quit. While it plays, it refuses release requests from other applications.
- **While it's on, other applications and system sounds can't play through this
  card, and Bluetooth outputs aren't available.** They return when you turn it
  off or quit. Bluetooth audio only exists through the sound server.
- This is the lowest-latency path. On a `hw:` output recordbox can also run its
  audio thread at realtime priority (below). `plughw:` converts the sample rate
  or format for cards that need it, and stays at normal priority.
- Choose a sample rate the card supports, and set its level on the card or in
  `alsamixer`: the desktop's volume control doesn't apply.

Without Exclusive mode, a sound server that manages the card keeps it busy and a
`hw:` output fails to open. You can release the card yourself: turn the card's
profile **Off** in **pavucontrol → Configuration**, or find its name with
`pactl list short cards` and run `pactl set-card-profile <name> off`. Turn the
profile back on afterwards.

## Realtime priority

Recordbox already asks Linux to run its audio thread ahead of other programs.
This guide changes nothing about that; the full description is in
[Linux deck loading and playback](PLAYBACK-PERFORMANCE.md#linux-deck-loading-and-playback).

- On its first callback, the audio thread of a hardware output (`hw:`) asks for
  `SCHED_FIFO` priority 70, or lower to stay within your rtprio limit. This works
  for users with an rtprio allowance, such as the `audio` group on many
  distributions.
- Otherwise recordbox asks RealtimeKit (`rtkit-daemon`) over D-Bus, within its
  limits (usually priority 20).
- Outputs through PipeWire or PulseAudio (`default`), `plughw:`, `dmix` and other
  plugins stay at normal priority. The sound server's own realtime threads do
  the time-critical work there.
- If a sustained overload reaches the realtime CPU-time limit, recordbox puts the
  audio thread back to normal priority and logs it, instead of being stopped by
  the kernel. The buffer is then too small for the machine's load.
- Controller threads ask for `nice -5`, or rtkit's high-priority call when the
  niceness limit refuses it, never a realtime class. These are the MIDI and HID
  workers and, since 0.11.10, midir's "ALSA input handler" thread, which receives
  each controller message first. It is raised once, on the first message from
  its port.
- Analysis and STEMS threads run five steps nicer than the interface. CPU STEMS
  uses a bounded thread pool that leaves one or two CPUs free for audio and the
  interface; see [STEMS benchmarks](STEMS-BENCHMARKS.md#cpu-threads-during-playback).
- The log records the outcome once, for example
  `Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit`.
  `RECORDBOX_NO_REALTIME=1` turns the audio and controller requests off.

## Power profile

Power saving lowers clock speeds and lets the CPU sleep deeply. Waking it takes
time, which shows up as XRUNs at small buffers.

- **Use the performance power profile in Performance mode**, in recordbox's
  preferences, is off by default. When it's on, recordbox asks
  power-profiles-daemon to hold the `performance` profile while you're in
  Performance mode, and lets go when you leave it. The daemon also drops the
  hold if recordbox exits. Without power-profiles-daemon the option does nothing
  and writes one line to the log.
- From a terminal, `powerprofilesctl launch -p performance -r "DJ set" ./recordbox`
  holds the profile for the whole session instead.
- With tuned instead of power-profiles-daemon,
  `sudo tuned-adm profile latency-performance` keeps the CPU out of deep sleep
  states, and `sudo tuned-adm profile balanced` undoes it.

Downside: more heat, fan noise and battery use. Plug a laptop in for a set:
on battery many laptops lower their clocks whatever the profile.

## Find your buffer size with the guided check

**Preferences → Audio → Check buffer size…** finds the smallest size that plays
cleanly on your machine. Use it while practising, not at a gig.

1. Start it and play as you usually do, with your usual number of decks and
   effects.
2. It starts at the current size and steps down through the sizes the output
   accepts, for about 60 seconds each. Each step reopens the output, so you hear
   a short gap.
3. It reads recordbox's XRUN and over-budget counters and the callback load. It
   stops at the first size with XRUNs or high load.
4. It recommends the smallest clean size plus one step of margin. Nothing changes
   until you confirm.

After a session with XRUNs, the Audio page also suggests one size up.

## Run the check script

`recordbox-linux-audio-check.sh` looks at your system and recordbox's log and
suggests settings. It is read-only: it changes nothing and needs no `sudo`.

| Where | Command |
| --- | --- |
| Extracted Linux archive | `./tools/recordbox-linux-audio-check.sh` |
| Debian package preview | `/usr/lib/recordbox/tools/recordbox-linux-audio-check.sh` |
| Source checkout | `packaging/linux/recordbox-linux-audio-check.sh` |

Run it as your normal user, not as root: the realtime limits that matter are your
user's. Run it after playing a track at least once, so the log shows your output.

- `--latency-test` also measures how quickly Linux wakes a realtime thread, for
  60 seconds, with `cyclictest` from the `rt-tests` package. `--latency-test=300`
  measures for 5 minutes. For a realistic figure, run it while recordbox plays
  with effects on. It needs a realtime allowance; otherwise it says so.
- `--no-color` prints plain text, for example to save it to a file.

It reads the log from `$PREPDECK_DATA/logs`, or `~/.local/share/Recordbox/logs`.

### Read the result

Each line starts with a marker: `[ ok ]` is fine, `[info]` is for information,
`[warn]` may cost you glitches and `[fix ]` is worth fixing.

- **System, Memory, Realtime permissions, Audio stack and Graphics** describe the
  machine: kernel preemption, CPU and power profile, realtime access, PipeWire's
  quantum, sound cards and USB audio.
- **recordbox** shows the last output from the log: device, sample rate, buffer and
  period, realtime priority, and the XRUNs and over-budget callbacks counted since
  that output opened.
- **Suggested recordbox settings** gives a buffer size for a shared output and for
  a direct output with Exclusive mode. A readiness score (kernel, CPU, power,
  realtime access, latency test) decides the starting size. After XRUNs it
  suggests one size above the one that had them.
- **Recommendations** lists recordbox settings and optional system changes, with
  their cost. **Useful packages** lists Debian and Ubuntu packages for the tools
  it mentions.

The output names your distribution, kernel, CPU and sound cards. Review it before
you share it.

## Optional system-wide steps

These go beyond recordbox. Try them one at a time, play a full set after each,
and keep the ones that help. Each has a downside.

### Realtime access: rtkit or an rtprio limit

- **rtkit** (`sudo apt-get install rtkit`) lets recordbox's audio thread run at
  realtime priority through RealtimeKit, usually priority 20. Many desktops
  already run it for PipeWire. Downside: little; rtkit limits the priority and
  CPU time it grants.
- **An rtprio limit** gives your user priority up to 70 directly. Create
  `/etc/security/limits.d/95-audio.conf` containing `@audio - rtprio 90`, add
  yourself with `sudo usermod -aG audio $USER`, then log out and in. Downside:
  every program you run can take realtime priority, and a faulty one can make the
  desktop sluggish. Recordbox doesn't lock its memory, so it needs no
  `memlock unlimited`. Undo: delete the file and leave the group.

### Full kernel preemption: `preempt=full`

Most distribution kernels are built with `PREEMPT_DYNAMIC` and run with voluntary
preemption. `preempt=full` lets the kernel switch to the audio thread sooner.
Add `preempt=full` to `GRUB_CMDLINE_LINUX_DEFAULT` in `/etc/default/grub`, run
`sudo update-grub` and reboot. Downside: slightly lower throughput for heavy
workloads such as compiling. Undo: remove the word and run `sudo update-grub`
again.

### Ubuntu's low-latency kernel: `linux-lowlatency`

`sudo apt-get install linux-lowlatency` adds a kernel tuned for low latency;
choose it in the boot menu. On Ubuntu 24.04 it is a separate kernel build for the
original 6.8 kernel. With the newer hardware-enablement kernels it installs the
generic kernel with the `lowlatency-kernel` boot settings, which add
`preempt=full rcu_nocbs=all` to GRUB. Downside: out-of-tree drivers built by DKMS,
such as NVIDIA's or VirtualBox's, have to build for it. Keep your current kernel
in the boot menu.

### Real-time (PREEMPT_RT) kernels

A PREEMPT_RT kernel gives the most predictable wake-up times. It is part of
mainline Linux since 6.12. Debian ships it as `linux-image-rt-amd64`, and Ubuntu
through Ubuntu Pro (`sudo pro enable realtime-kernel`). Downsides: lower
throughput, and out-of-tree modules may refuse to build or aren't supported:
NVIDIA's proprietary driver (only with `IGNORE_PREEMPT_RT_PRESENCE=1`, and
unsupported), VirtualBox's host modules and OpenZFS. Check these before
switching, and keep your current kernel in the boot menu. Most DJ set-ups don't
need an RT kernel.

### Threaded interrupts and rtirq: `threadirqs` with `rtirq-init`

The `threadirqs` boot option runs interrupt handlers as threads, so their
priority can be set per device. `rtirq-init` (`sudo apt-get install rtirq-init`)
then raises the sound card's and USB controller's interrupt threads above other
programs and above recordbox's audio thread. Check that `RTIRQ_NAME_LIST` in
`/etc/default/rtirq` names your card's interrupt as `/proc/interrupts` shows it,
for example `snd_hda_intel`, or `xhci_hcd` for a USB interface. PREEMPT_RT kernels
thread interrupts already. Downside: a little throughput, and a wrong priority
order can make things worse. Undo: remove `threadirqs` from GRUB and the package.

### Transparent huge pages

When `/sys/kernel/mm/transparent_hugepage/enabled` shows `[always]`, memory
compaction can briefly stall programs that allocate memory. Recordbox's audio
thread doesn't allocate, so this mainly helps the interface.
`echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled` lasts until
the next reboot. Downside: some databases and virtual machines run slightly
slower without huge pages.

### USB audio interfaces

- Plug the interface straight into the computer, not through a hub. Keep busy USB
  disks and webcams on another port or controller.
- Since kernel 5.15, `snd-usb-audio` has a low-latency playback mode, on by
  default. If the check script reports it off, add
  `options snd-usb-audio lowlatency=1` to `/etc/modprobe.d/snd-usb-audio.conf`,
  then replug the interface or reboot. Downside: some interfaces crackle in this
  mode, which may be why it was turned off; remove the line if yours does.

## Debian and Ubuntu packages

Confirmed on Ubuntu 24.04:

| Package | What it gives you |
| --- | --- |
| `rtkit` | RealtimeKit, for realtime priority without an rtprio limit |
| `rt-tests` | `cyclictest`, for the script's `--latency-test` |
| `alsa-utils` | `aplay -l` and `alsamixer`, to list cards and set their levels |
| `pipewire-bin` | `pw-top` (each client's quantum and errors live) and `pw-metadata` |
| `wireplumber` | PipeWire's session manager, which handles device reservation |
| `power-profiles-daemon` | Power profiles, for recordbox's performance profile option |
| `tuned` | An alternative power manager; use it or power-profiles-daemon |
| `rtirq-init` | Interrupt thread priorities, with `threadirqs` |
| `stress-ng` | Extra load while you test |
| `linux-lowlatency` | Ubuntu's low-latency kernel |
| `linux-tools-generic` | `cpupower` on Ubuntu, to inspect CPU frequency and idle states |

Debian names, not verified here: `linux-cpupower` (`cpupower`) and
`linux-image-rt-amd64` (the PREEMPT_RT kernel).

`power-profiles-daemon` and `tuned` both manage CPU power settings, so pick one.
Both conflict with TLP and laptop-mode-tools.

## What isn't tested automatically

Continuous integration runs the check script against synthetic logs and a
simulated PipeWire. A real card under PipeWire, WirePlumber releasing it, a USB
interface and a laptop on battery are checked by hand.
