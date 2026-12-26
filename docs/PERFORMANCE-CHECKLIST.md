# Maximum performance checklist

This checklist helps you get glitch-free playback and a smooth interface from
recordbox on Windows, macOS and Linux. Each section has a short list for
**before every set**, deeper **maximum performance** settings with what each one
costs and how to undo it, **what recordbox already does for you**, and **how to
verify** the result.

Two rules apply everywhere:

- **A glitch is worse than a few milliseconds of latency.** Everyone in the room
  hears a dropout. A steady delay of 10 ms is about what you hear standing
  3.4 m from a speaker. Choose the smallest buffer that never glitches through a
  whole practice set, plus one step of margin.
- **Change one thing at a time.** Play a full practice set after each change,
  keep what helps, and write down what you changed so you can undo it. Many
  tweaks do nothing on a given machine, and a few make it worse.

None of these steps changes your library or your music files. System settings
stay as you leave them: recordbox only asks for sleep prevention and, where
noted, a power profile while it runs.

Contents: [Every system](#every-system) · [Windows 11](#windows-11) ·
[macOS](#macos) · [Linux](#linux) · [Sources](#sources)

## Every system

### Before every set

- [ ] Plug a laptop into its power adapter. On battery, many laptops lower their
      clock speeds whatever the settings say.
- [ ] Restart the computer before a gig, then start recordbox and enter
      **Performance** mode, which keeps the screen and computer awake.
- [ ] Quit what you don't need: browsers, streaming and chat apps, game
      launchers, cloud-sync clients and updaters.
- [ ] Connect the controller or audio interface straight to the computer with a
      short cable, not through an unpowered hub.
- [ ] Cue with wired headphones. Standard Bluetooth adds far too much delay for
      cueing; it is fine only for listening.
- [ ] Keep the set's tracks on a local drive. A cloud file that exists only
      online has to download before it can load.
- [ ] Analyse tracks and separate STEMS before the set, not during it. Set
      **Analysis workers** (Preferences → Analysis → Track Analysis) to **1** if
      you have to analyse during a set.
- [ ] Don't update the operating system, drivers or recordbox on the day of a
      gig. Update a few days before and play a practice set.

### Maximum performance inside recordbox

These settings work the same way on every system and change only recordbox.

- **Buffer size** (Preferences → Audio). A smaller buffer reacts sooner and
  gives the computer less time for each block. At 48 kHz, 128 frames gives the
  mixer 2.7 ms per block, 256 frames 5.3 ms and 512 frames 10.7 ms. Use
  **Check buffer size…** on the same page to find the smallest clean size for
  your machine while you practise (below). Undo: choose the previous size, or
  **Device setting**.
- **Sample Rate** (Preferences → Audio). Use 44.1 or 48 kHz. Higher rates cost
  more CPU for every deck and effect and add nothing audible in a club. When a
  file's rate matches the output and the deck plays at its own speed, recordbox
  reads it with no resampling at all ([measured costs](PLAYBACK-PERFORMANCE.md#deck-resampling-and-recordings)).
- **Playback animation** (Preferences → View → Waveform). 30 or 15 frames per
  second instead of the display rate cuts redraws while decks play. Audio,
  MIDI and effects keep their own timing.
- **Scrolling waveform detail** (same page). **Balanced** or **Fast** draws
  wider columns. Audio and exported waveforms are unchanged.
- **Interface motion** (Preferences → Advanced → Others → recordbox). **Reduced**
  or **Off** removes animations.
- **STEMS.** Separating a track before the set lets playback use its cached
  parts. A separation running during a set competes with playback for the CPU
  or GPU.

### What recordbox already does on every system

- Controller loops, Beat Jump, BEAT SYNC, MASTER and each deck's COLOR knob act
  when the controller message arrives, without waiting for the next screen
  frame. They keep working while the window is hidden or busy.
- With OpenGL, the default renderer, the interface joins its drawing into far
  fewer GPU draw calls per frame, except on AMD graphics, where that costs more
  than it saves. It also skips redraws while nothing plays and nothing on screen
  changes ([details](PLAYBACK-PERFORMANCE.md#fewer-meshes-per-frame-01110)).
- CPU STEMS separation and analysis run on a limited number of lower-priority
  threads, so playback, controllers and the interface keep their share of the
  CPU.
- When Performance mode starts, the log records the power source and the
  system's power settings in one `Performance mode power:` line.

### How to verify on every system

- **The timing line** under Buffer size in Preferences → Audio shows the audio
  path, the buffer you asked for, what the output delivers and the latency the
  driver reports.
- **The audio-load bar.** In Export and Performance, the small bar to the right
  of the master meters shows the time spent in the latest audio callback as a
  share of one buffer period. Hover it to see the latest load, the peak since
  the output opened and how many callbacks took longer than their period
  ([details](PLAYBACK-PERFORMANCE.md#diagnosing-interruptions-when-enabling-effects)).
- **Check buffer size…** (Preferences → Audio). Use it while practising, not at
  a gig. Start it and play as usual. It steps down from the current size
  through the sizes your output accepts, about 60 seconds each, and reopens the
  output at each step, so you hear a short gap. It reads recordbox's XRUN and
  over-budget counters and the callback load, stops at the first step with
  XRUNs or high load, and recommends the smallest clean size plus one step of
  margin. Nothing changes until you confirm. After a session with XRUNs, the
  Audio page also suggests one size up.
- **The log.** **Help → Open the App Log Folder** opens the folder with
  `recordbox.log` ([where it is](../README.md#app-log)). Two kinds of line
  matter:
  - `Audio output timing · delivered frames 256 · driver XRUNs 0 · over-budget callbacks 0`
    appears once the output delivers its first blocks, and again when the
    counts change, at most every 10 seconds. **Driver XRUNs** are gaps the
    driver reported. **Over-budget callbacks** took longer than one buffer
    period inside recordbox.
  - While anything plays, a `state:` line every 30 seconds lists the playing
    decks, the output's rate and buffer, and the over-budget callbacks and lock
    timeouts since the previous line.
- **Frame timing.** **Ctrl+Alt+Shift+F12** (on a Mac **Cmd+Option+Shift+F12**)
  records interface frame times to a CSV file while you play, with what asked
  for each redraw
  ([how to read it](PLAYBACK-PERFORMANCE.md#capture-frame-timing-during-playback)).

A clean result is zero driver XRUNs and zero over-budget callbacks across a
whole practice set at your usual number of decks and effects.

## Windows 11

### Before every set (Windows)

- [ ] **Power mode: Best performance**, in Settings → System → Power & battery →
      Power mode. If your laptop maker's app has its own performance or cooling
      mode (Lenovo Vantage, MyASUS, Armoury Crate and others), choose the
      performance mode there too: some of them overwrite the Windows choice.
- [ ] **Do Not Disturb on.** Press Windows + N and select the bell marked "zZ".
- [ ] **No restart pending.** Install updates days before a gig. In Settings →
      Windows Update, **Pause updates** for the gig and set **Active hours**
      (Advanced options) to cover it.
- [ ] **No antivirus full scan.** Keep real-time protection on, but don't start a
      full scan before or during a set.
- [ ] **Turn off Wi-Fi and Bluetooth if you don't need them.** Keep a network
      adapter you use for Pro DJ Link.
- [ ] **Pick the output.** In Preferences → Audio choose your interface's own
      ASIO driver (`ASIO: <driver>`) or its WASAPI output with **Exclusive mode
      (WASAPI)** on. If other applications must stay audible on the same
      device, try **Low-latency shared mode (WASAPI)** instead. Leave a built-in
      device, not the controller, as the Windows default output, so system
      sounds don't go to the controller.

### Maximum performance (Windows)

Each setting lists what it costs and how to undo it. Several apply only to the
shared WASAPI path; ASIO and exclusive mode bypass the Windows audio engine.

- **Audio driver.** In order of preference: the interface maker's own ASIO
  driver; recordbox's **Exclusive mode (WASAPI)**; **Low-latency shared mode
  (WASAPI)**; standard shared WASAPI. Generic
  wrappers such as ASIO4ALL and FlexASIO are third-party layers over the same
  Windows device drivers that recordbox's exclusive mode opens directly. Try one only
  if neither the maker's driver nor exclusive mode works, and compare the two
  with **Check buffer size…**. Install the interface's driver and firmware from
  its maker: for the lowest latency, Microsoft's music developer blog
  recommends the maker's ASIO driver over Windows' built-in USB audio driver.
  *Cost:* ASIO and exclusive mode hold the device, so other
  applications and system sounds can't play through it, even while paused.
  *Undo:* choose a WASAPI output or turn exclusive mode off.
- **Allow exclusive control.** Exclusive mode needs **Allow applications to take
  exclusive control of this device** ticked: Settings → System → Sound → More
  sound settings → Playback → your device → Properties → Advanced. If it's
  off, recordbox opens the device in shared mode and the Audio page says why.
  Focusrite's guide advises unticking it; that matters only for recordbox's
  exclusive mode, not for ASIO. *Cost:* none. *Undo:* untick it.
- **Low-latency shared mode.** Preferences → Audio → **Low-latency shared mode
  (WASAPI)** asks the Windows audio engine for a period shorter than its usual
  10 ms while other applications keep playing on the device. It plays at the
  device's Windows format, so set recordbox's Sample Rate to that rate or
  **Device setting**. If another application started the engine first, the
  stream joins it at that application's period, and the timing line says so.
  When the driver offers nothing shorter, recordbox uses standard shared mode
  and the Audio page says why
  ([details](PLAYBACK-PERFORMANCE.md#wasapi-low-latency-shared-mode)).
  *Cost:* the Windows audio engine wakes more often for every application on
  that device, which uses a little more CPU and battery. *Undo:* turn it off.
- **Match the default format.** In Settings → System → Sound, select your device
  and set its **Format** to the rate you use in recordbox, 44.1 or 48 kHz. In shared
  mode a different rate makes the Windows audio engine resample everything.
  AlphaTheta warns that 96 or 192 kHz can stop playback on a busy computer.
  *Cost:* other applications also play at that rate. *Undo:* choose the
  previous format.
- **Audio enhancements off.** Settings → System → Sound → your device →
  **Audio enhancements** → Off. Processing in the audio engine adds delay and
  can crackle. *Cost:* you lose the maker's effects (equaliser, virtual
  surround) on that device. *Undo:* turn them back on.
- **High performance power plan.** Control Panel → Hardware and Sound → Power
  Options → **High performance** (under "Show additional plans"). Then in
  Change plan settings → Change advanced power settings:
  - **Processor power management → Minimum processor state: 100%**, so the CPU
    doesn't have to clock up when a busy passage starts;
  - **USB settings → USB selective suspend setting: Disabled**, so Windows
    doesn't put idle USB ports to sleep;
  - **PCI Express → Link State Power Management: Off**, so PCIe and Thunderbolt
    devices and drives don't wake from low-power link states.

  Many newer laptops offer only the Balanced plan or hide these options; use the
  power mode and the maker's app there. *Cost:* more heat, fan noise and much
  shorter battery life. Microsoft designs selective suspend to save battery and
  keeps it on by default. *Undo:* **Restore default settings for this plan**,
  or switch back to Balanced.
- **USB hubs stay awake.** Device Manager → Universal Serial Bus controllers →
  each **USB Root Hub** and **Generic USB Hub** → Properties → Power Management
  → untick **Allow the computer to turn off this device to save power**.
  *Cost:* slightly more battery use. *Undo:* tick it again.
- **Wireless drivers.** Wi-Fi and Bluetooth drivers are common sources of long
  driver delays (DPCs). If LatencyMon (below) blames `ndis.sys`, `tcpip.sys` or
  a Wi-Fi driver, turn Wi-Fi off and use Ethernet, or update the driver from
  the computer or chip maker. *Cost:* no wireless network, mouse, keyboard or
  Bluetooth MIDI while off. *Undo:* turn them back on, or re-enable the device
  in Device Manager (use **Disable device**, never Uninstall).
- **Graphics driver.** Install it from NVIDIA, AMD or Intel rather than relying
  on Windows Update. In the NVIDIA Control Panel, **Power management mode:
  Prefer maximum performance** reduced driver delays on one PC in Microsoft's
  music blog guide and made little difference on others. *Cost:* heat and fan noise. *Undo:* set it back to
  Normal or Optimal. On an NVIDIA PC, recordbox can also draw with
  [Direct3D 12](PLAYBACK-PERFORMANCE.md#direct3d-12-on-windows-97) instead of
  OpenGL (Preferences → View → Graphics), which avoids the
  [NVIDIA OpenGL memory growth](PLAYBACK-PERFORMANCE.md#check-memory-kept-per-drawn-frame).
- **Hardware-accelerated GPU scheduling.** Settings → System → Display →
  Graphics → default graphics settings. Microsoft describes it as invisible for
  most users. Leave it as your PC came, and try the other setting only if
  LatencyMon points at the graphics driver (`dxgkrnl.sys`, `nvlddmkm.sys` and
  similar). *Cost:* needs a restart. *Undo:* switch it back and restart.
- **Laptop maker's utilities.** Lenovo's cooling modes follow the Windows power
  mode. ASUS can synchronise the Windows power mode with MyASUS, Armoury Crate
  or ProArt Creator Hub and overwrite your choice. Choose their performance
  mode while plugged in. *Cost:* heat and fan noise. *Undo:* choose the
  balanced or quiet mode again.
- **Windows Update.** Pause updates for up to 35 days (Settings → Windows Update
  → Pause updates), and set **Active hours** manually to cover your sets.
  Updates that need a restart then wait. *Cost:* security fixes wait too.
  *Undo:* **Resume updates** after the gig, and install them.
- **Notifications.** Settings → System → Notifications → **Turn on do not
  disturb automatically**: during set times, or when an app is full screen
  (try it with recordbox's F11 full screen). *Cost:* you miss notifications.
  *Undo:* untick the rules.
- **Efficiency mode for background hogs.** In Task Manager → Processes, select a
  background program that keeps using CPU and choose **Efficiency mode**. It
  lowers that program's priority and runs it on slower, power-saving cores
  where the CPU has them. Windows doesn't keep it after a restart. Never apply
  it to recordbox. *Undo:* select the program and choose Efficiency mode again.
- **Antivirus.** Keep Microsoft Defender's real-time protection on. Scheduled
  scans can be set to run when the PC isn't in use. Third-party antivirus
  products have caused audio glitches with some interface drivers; if you use
  one and hear glitches, test with Defender instead.

  **Security caveat:** adding your music folder to Defender's exclusions stops
  it scanning files there, so loading tracks doesn't trigger scans. It also
  means a harmful file in that folder isn't caught. Do it only for files you
  trust, and only after you have measured a problem. *Undo:* remove the
  exclusion in Windows Security → Virus & threat protection → Manage settings
  → Exclusions.
- **Memory integrity (core isolation).** It is on by default on new Windows 11
  PCs. It helps stop attackers injecting malicious code and checks that drivers
  are signed. Microsoft says it
  can reduce performance in some gaming configurations, and that a device with
  it off may be vulnerable to threats. Recordbox has not measured any effect on
  audio. **Leave it on.** If LatencyMon and the guided check still show a
  problem after everything else, you can test with it off (Windows Security →
  Device security → Core isolation → Memory integrity, then restart) and must
  turn it back on afterwards. Don't keep it off as a routine setting.
- **Last resort: firmware settings.** Some interface and DJ software makers
  suggest turning off deep CPU sleep states (C-states) in the BIOS or UEFI, and
  updating the BIOS. Ask the computer maker first: a wrong setting or an
  interrupted update can damage the computer. *Cost:* more heat and power.

**Tweaks to skip.** In limited tests reported on Microsoft's music developer
blog, Game Mode didn't help audio workstations and often made them slower. **Processor scheduling: Background services**
rarely helps, and recordbox's audio thread is scheduled by the multimedia
service whichever option you choose. Don't run recordbox as administrator,
switch off the firewall or real-time antivirus, or turn off hyper-threading
unless you have measured a benefit.

### What recordbox already does (Windows)

- **Performance mode** asks Windows to keep the system and display awake, and
  releases the request when you leave Performance mode or quit. The log says
  `Performance mode: OS accepted Recordbox's idle-sleep inhibition request`.
  Company policy can still lock the screen
  ([details](PLAYBACK-PERFORMANCE.md#performance-mode-and-sleep)).
- Performance mode also opts recordbox out of Windows power throttling, so
  Windows 11 doesn't move a hidden or minimised recordbox to efficiency cores or
  ignore its timer requests. The log says `Performance mode: Windows power
  throttling off`. Leaving Performance mode hands the decision back to Windows.
- The audio callback joins the Multimedia Class Scheduler Service (MMCSS) "Pro
  Audio" task, which gives it realtime priority. Controller (MIDI and HID)
  threads run above normal priority; analysis runs below normal, and analysis
  and background STEMS work ask Windows for efficiency mode (EcoQoS). A STEMS
  separation started from a deck runs below normal without efficiency mode, as
  before 0.11.10. The recordbox process itself is never put in efficiency mode.
- **Exclusive mode (WASAPI)** opens the device event-driven at exactly the chosen
  buffer, and falls back to shared mode with the reason on the Audio page
  ([details](PLAYBACK-PERFORMANCE.md#wasapi-exclusive-mode)). **Low-latency
  shared mode** falls back to standard shared mode the same way. Windows x64
  downloads list ASIO drivers as `ASIO: <driver>`.
- While playback redraws are capped, recordbox asks Windows for 1 ms timer
  resolution so the cap stays accurate, and releases it afterwards.
- After a missed audio deadline, the next two seconds of playback redraws run
  at up to 30 frames per second.
- **Direct3D 12** is available as an alternative to OpenGL, and recordbox warns
  when its private memory rises steadily.

### How to verify (Windows)

- **The timing line** under Buffer size in Preferences → Audio shows the path
  (`WASAPI`, `WASAPI exclusive`, `WASAPI low-latency shared` or `ASIO`), the
  requested buffer, the engine period in low-latency shared mode, the latest
  callback's size and duration, the range seen since opening and the driver's
  latency estimate
  ([details](PLAYBACK-PERFORMANCE.md#measure-windows-output-buffers-and-redraw-pacing)).
- **The load bar, Check buffer size… and the log**, as [above](#how-to-verify-on-every-system).
- **LatencyMon** (Resplendence, free for home use) measures how long drivers
  hold the CPU. Close other programs, play in recordbox, start LatencyMon and
  let it run for at least 10 minutes. The verdict on its main page is a
  starting point; the vendor calls its thresholds arbitrary. Check:
  - the drivers with the highest DPC and ISR execution times. Native
    Instruments treats values above 1 ms as a problem, and smaller buffers
    tolerate less;
  - **hard pagefaults** in the Processes tab, sorted by count. They matter only
    if `recordbox.exe` is affected and you hear the dropouts when they happen.
- **Task Manager.** The Status column shows "Efficiency mode" for throttled
  processes; make sure recordbox isn't one. The Performance tab shows whether
  the CPU runs at its rated speed.
- **The power line in the log.** `Performance mode power: …` shows AC or
  battery, battery saver, the power plan and the power mode when Performance
  mode started.
- **`powercfg /requests`**, in a terminal run as administrator, lists the
  programs that keep the display and system awake; recordbox appears while in
  Performance mode.

## macOS

These steps apply to macOS 15 Sequoia, 26 Tahoe and 27 on Apple silicon, and to
Intel Macs up to macOS 26, the last release for Intel Macs. Menu names are from
System Settings in those versions.

### Before every set (Mac)

- [ ] **Power adapter connected**, and Energy Mode on power adapter not set to
      **Low Power** (System Settings → Battery; Energy on desktops).
- [ ] **Focus on.** Turn on Do Not Disturb or a Focus of your own from Control
      Center.
- [ ] **Backups and sync quiet.** Let Time Machine finish before the set or set
      it to back up manually for the day. Quit Dropbox, OneDrive, Google Drive
      and similar clients.
- [ ] **Accessories approved.** On Mac laptops with Apple silicon, macOS asks
      before a new USB or Thunderbolt accessory can connect. Plug in the
      controller and interface and approve them before the set. After the Mac
      has been locked for three days or more, unlock it again before a
      previously approved accessory works.
- [ ] **Sample rate.** In Audio MIDI Setup (the **Driver** button in recordbox's
      Preferences → Audio opens it), set the output device's Format to 44.1 or
      48 kHz and use the same rate in recordbox.
- [ ] **Bluetooth off** unless you need a wireless keyboard or mouse. Never cue
      over Bluetooth.
- [ ] **Room to breathe.** Use the Mac on a hard surface with air around it, out
      of direct sun and stage lights. Apple specifies 10–35 °C ambient.

### Maximum performance (Mac)

- **Energy Mode.** System Settings → Battery (Energy on desktops) → Energy Mode,
  separately for battery and power adapter. **Low Power Mode** lowers
  performance to save energy: keep it off during sets. **High Power Mode**, on
  some MacBook Pro, Mac mini and Mac Studio models, lets the fans run faster so
  the Mac can sustain heavy work. *Cost:* fan noise; on a 14-inch MacBook Pro
  with M4 Pro or M5 Pro, Apple recommends the 96 W adapter for High Power Mode
  while charging.
  *Undo:* choose **Automatic**.
- **Sleep on the adapter.** On a laptop, System Settings → Battery → Options →
  **Prevent automatic sleeping on power adapter when the display is off** keeps
  the Mac awake outside Performance mode too. *Cost:* more energy use.
  *Undo:* turn it off.
- **One clock, no aggregate if you can.** Play through a single device that has
  the outputs you need. If you combine devices in an aggregate device, make the
  main output device the clock source and turn on **Drift Correction** only for
  the other devices. Drift correction resamples those devices to follow the
  clock source, which adds processing. Set every device in the aggregate to the same
  sample rate. *Undo:* select a single device in recordbox, and delete the
  aggregate in Audio MIDI Setup.
- **Spotlight.** Spotlight indexes new files in the background, for example
  after you copy in a large folder of music. System Settings → Spotlight → **Search Privacy** can exclude your music folder
  or drive. *Cost:* Spotlight can't find files there. *Undo:* remove it from
  the list.
- **Time Machine.** System Settings → General → Time Machine → Options →
  **Backup frequency: Manually** on gig days. *Cost:* no automatic backups.
  *Undo:* set it back to automatic after the gig, and back up.
- **iCloud Drive.** With **Optimize Mac Storage** on, macOS can move older files
  to iCloud when the disk fills up. If your music lives in iCloud Drive,
  Control-click its folder and choose **Keep Downloaded**. *Cost:* the files use
  disk space. *Undo:* choose Keep Downloaded again.
- **A Focus for sets.** System Settings → Focus → Add Focus, then Set a Schedule
  → App → recordbox turns the Focus on when recordbox opens and off when you
  switch to another app. Turn it on by hand instead if you switch apps during a
  set. Allow only the notifications you need. *Undo:* delete the Focus.
- **Updates and background items.** System Settings → General → Software
  Update → the information button next to Automatic Updates lets you stop
  automatic installs around gigs. System Settings → General → Login Items &
  Extensions lists apps that open at login or run in the background. *Cost:*
  security updates wait. *Undo:* turn automatic updates back on and install
  them after the gig.
- **The native Apple silicon build.** Download the Apple Silicon ZIP or disk
  image for an Apple silicon Mac. The Intel build would run translated by
  Rosetta, which is slower, and Apple limits Rosetta from macOS 28. Select
  Recordbox in Finder and choose File → Get Info: **Kind** should say Apple
  silicon. On macOS 27, System Settings → General → About → Intel-based Apps
  lists apps that still need Rosetta.
- **Fanless MacBook Air.** A MacBook Air has no fan. Sustained heavy work, such
  as STEMS separation or batch analysis, heats it up, and macOS lowers
  performance to cool it. Separate stems and analyse before the set, keep the
  Mac ventilated, and watch the thermal state (below).
- **USB.** Connect the interface and controller directly to the Mac. If you
  need a hub, use one with its own power supply, and keep the interface on a
  port of its own. Use a short cable (under 2 m).
- **Displays.** Every extra display, and a high refresh rate, means more pixels
  to draw for each frame. If the frame timing shows long frames, lower
  **Playback animation** to 30 or 15 frames per second before removing a
  display.

### What recordbox already does (Mac)

- **Native builds** for Apple silicon and Intel Macs, as separate downloads.
- **Performance mode** begins a latency-critical, user-initiated activity that
  stops App Nap from slowing recordbox while its window is hidden and keeps
  the display awake, and runs `caffeinate` alongside it. Both end when you
  leave Performance mode or quit
  ([details](PLAYBACK-PERFORMANCE.md#performance-mode-and-sleep)).
- Audio is rendered on Core Audio's own realtime I/O thread, which macOS
  already places in the audio device's workgroup. Device overloads reported by
  Core Audio count as driver XRUNs.
- Controller threads run at the highest (user-interactive) quality of service;
  analysis runs at the lower utility level.
- STEMS separation uses Metal when available.
- New installs start at a 256-frame buffer.
- If Low Power Mode is on when Performance mode starts, or is turned on during
  the set, recordbox shows a notice once. Changes in the thermal state during
  Performance mode go to the log as `macOS thermal state: serious (was fair)`,
  next to the XRUN lines, so a thermal slowdown can be told apart from other
  drop-outs.

### How to verify (Mac)

- **The load bar, Check buffer size… and the log**, as [above](#how-to-verify-on-every-system).
- **Activity Monitor** (Applications → Utilities). The CPU tab shows recordbox's
  share of the CPU. In the Energy tab, recordbox should show App Nap **No**;
  in Performance mode, recordbox or its `caffeinate` helper shows Preventing
  Sleep **Yes**.
- **The power lines in the log.** `Performance mode power: …` shows AC or
  battery, Low Power Mode and the thermal state when Performance mode started;
  `macOS thermal state:` lines show changes during the set.
- **`pmset -g assertions`** in Terminal lists what is keeping the Mac awake.
- **`sudo powermetrics --samplers thermal,cpu_power -i 1000`** prints the thermal
  pressure and CPU power every second; press Control-C to stop. Rising thermal
  pressure during a set warns that the Mac may slow down to cool off.

## Linux

The [Linux low-latency guide](LINUX-LOW-LATENCY.md) covers each step in depth,
with its downsides and the Debian and Ubuntu packages.

### Before every set (Linux)

- [ ] Plug the laptop in. Turn on **Use the performance power profile in
      Performance mode** in recordbox's preferences, or start recordbox with
      `powerprofilesctl launch -p performance -r "DJ set" ./recordbox`.
- [ ] Use the buffer you found with **Check buffer size…**. New installs start
      at 256 frames; on a sound-server output left at the device default, the
      Audio page offers **Use 256 frames**.
- [ ] Decide between the shared output and **Exclusive mode (direct to the sound
      card)**. While exclusive mode is on, other applications and system sounds
      can't play through that card, and Bluetooth outputs aren't available.
- [ ] Run `./tools/recordbox-linux-audio-check.sh` from the extracted archive
      after installing or after a system update. It is read-only.
- [ ] Turn off Wi-Fi and Bluetooth if you don't need them, and cue with wired
      headphones.

### Maximum performance (Linux)

Try one at a time; each has a downside described in the guide.

- [Exclusive mode](LINUX-LOW-LATENCY.md#shared-output-or-exclusive-mode): the
  lowest-latency path, at the cost of other applications' sound and Bluetooth
  on that card.
- [Realtime access](LINUX-LOW-LATENCY.md#realtime-access-rtkit-or-an-rtprio-limit):
  rtkit, or an rtprio limit for the `audio` group.
- [Power profile](LINUX-LOW-LATENCY.md#power-profile): power-profiles-daemon or
  tuned; more heat and battery use.
- [Kernel options](LINUX-LOW-LATENCY.md#optional-system-wide-steps):
  `preempt=full`, Ubuntu's low-latency kernel, PREEMPT_RT, `threadirqs` with
  rtirq, transparent huge pages and USB audio settings.

### What recordbox already does (Linux)

- The audio thread of a direct hardware output asks for realtime scheduling,
  through rtkit when your limits don't allow it directly, and drops back to
  normal priority instead of being stopped if a sustained overload reaches the
  realtime CPU limit. Controller threads ask for a higher priority, including
  the thread that first receives controller messages, and analysis threads run
  at a lower one
  ([details](PLAYBACK-PERFORMANCE.md#linux-deck-loading-and-playback)).
- Performance mode runs `systemd-inhibit` and asks the desktop's screen saver
  not to blank or lock the screen. With **Use the performance power profile in
  Performance mode** on (off by default), it also holds power-profiles-daemon's
  performance profile and releases it when you leave Performance mode or quit.
- A direct card output (`hw:`, `plughw:`) can be open only once, so when you
  change its buffer size or rate, or run **Check buffer size…**, recordbox
  closes it before reopening it. You hear a short gap at each change.
- Playback animation defaults to 30 frames per second on Linux, and new installs
  default to a 256-frame buffer.
- Exclusive mode reserves the card through the desktop's device reservation
  protocol and gives it back when you turn it off, change output or quit.

### How to verify (Linux)

- **The load bar, Check buffer size… and the log**, as [above](#how-to-verify-on-every-system).
  The log also records the realtime outcome once, for example
  `Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit`.
- **The check script** reports the last output from the log, its XRUNs and
  suggested buffer sizes ([reading the result](LINUX-LOW-LATENCY.md#read-the-result)).
- **`pw-top`** shows each PipeWire client's quantum and rate, and an ERR column
  that counts xruns, on a shared output.
- **`powerprofilesctl list-holds`** shows recordbox's hold on the performance
  profile, and `systemd-inhibit --list` its sleep inhibitor.
- **The power line in the log.** `Performance mode power: …` shows AC or
  battery and the active power profile when Performance mode started.

## Sources

The advice above is paraphrased from these pages, read in December 2026, and
from recordbox's own documentation and code.

**Microsoft**

- [Low latency audio](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio) (audio engine, buffer sizes, processing and latency)
- [Exclusive-mode streams](https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams)
- [Fix distorted or crackling audio in Windows](https://support.microsoft.com/windows/fix-distorted-or-crackling-audio-in-windows-5304e452-38a6-4f3b-83cd-664beb3e68aa) (audio enhancements, default format)
- [Power settings in Windows 11](https://support.microsoft.com/topic/0d6a2b6b-2e87-4611-9980-ac9ea2175734)
- [USB selective suspend](https://learn.microsoft.com/windows-hardware/drivers/usbcon/usb-selective-suspend)
- [PCI Express link state power management](https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/pci-express-settings-link-state-power-management)
- [Quality of Service](https://learn.microsoft.com/en-us/windows/win32/procthread/quality-of-service) and [SetProcessInformation](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-setprocessinformation) (EcoQoS, timer resolution)
- [Reduce process interference with Task Manager Efficiency mode](https://devblogs.microsoft.com/performance-diagnostics/reduce-process-interference-with-task-manager-efficiency-mode/)
- [Hardware-accelerated GPU scheduling](https://devblogs.microsoft.com/directx/hardware-accelerated-gpu-scheduling/)
- [Options to optimize gaming performance in Windows 11](https://support.microsoft.com/en-us/windows/options-to-optimize-gaming-performance-in-windows-11-a255f612-2949-4373-a566-ff6f3f474613) (memory integrity)
- [Pause updates in Windows](https://support.microsoft.com/en-us/help/4026834/) and [active hours](https://support.microsoft.com/windows/get-updates-when-you-re-away-from-your-pc-with-active-hours-in-windows-09b5376c-7647-4361-1423-c29aa692a8c4)
- [Notifications and Do Not Disturb in Windows](https://support.microsoft.com/en-us/help/4014934)
- [Configure scheduled Microsoft Defender Antivirus scans](https://learn.microsoft.com/en-us/defender-endpoint/schedule-antivirus-scans)
- [Powercfg command-line options](https://learn.microsoft.com/en-us/windows-hardware/design/device-experiences/powercfg-command-line-options)
- [OneDrive Files On-Demand](https://support.microsoft.com/en-us/office/save-disk-space-with-onedrive-files-on-demand-for-windows-0e6860d3-d9f3-4971-b321-7092438fb38e)
- Pete Brown (Microsoft), *Unofficial Windows audio workstation build and tweak guide*, [part 1](https://devblogs.microsoft.com/windows-music-dev/?p=163), [part 2](https://devblogs.microsoft.com/windows-music-dev/?p=269) and [part 3](https://devblogs.microsoft.com/windows-music-dev/unofficial-windows-10-and-11-audio-workstation-build-and-tweak-guide-part-3/)

**Apple**

- [About Power Modes on your Mac](https://support.apple.com/101613) and [Battery settings](https://support.apple.com/guide/mac-help/mchlfc3b7879/mac)
- [Aggregate device settings in Audio MIDI Setup](https://support.apple.com/guide/audio-midi-setup/ams094c7edb4/mac) and [setting up audio devices](https://support.apple.com/en-gb/guide/audio-midi-setup/ams59f301fda/3.6/mac/26)
- [Spotlight settings (macOS 26)](https://support.apple.com/guide/mac-help/spotlight-settings-on-mac-mchl54d95e8a/26/mac/26)
- [Time Machine settings](https://support.apple.com/guide/mac-help/mh14037/mac)
- [Work with files in iCloud Drive (macOS 26)](https://support.apple.com/en-am/guide/mac-help/mchl1a02d711/26/mac/26)
- [Set up a Focus (macOS 26)](https://support.apple.com/guide/mac-help/set-up-a-focus-on-mac-mchl613dc43f/26/mac/26)
- [Allow USB and other accessories to connect](https://support.apple.com/102282)
- [Using Intel-based apps on a Mac with Apple silicon](https://support.apple.com/102527) (Rosetta)
- [Keep your Mac laptop within acceptable operating temperatures](https://support.apple.com/102336), [MacBook Air with M5](https://apple.com/newsroom/2026/03/apple-introduces-the-new-macbook-air-with-m5) (fanless design) and [ProcessInfo.ThermalState](https://developer.apple.com/documentation/foundation/processinfo/thermalstate-swift.enum)
- [Activity Monitor Energy pane](https://support.apple.com/HT203184) and [powermetrics(1)](https://keith.github.io/xcode-man-pages/powermetrics.1.html)
- [Understanding audio workgroups](https://developer.apple.com/documentation/audiotoolbox/understanding-audio-workgroups)

**Audio and DJ software makers**

- AlphaTheta, [rekordbox troubleshooting for Windows, version 1.6](https://www.pioneerdj.com/-/media/pioneerdj/downloads/other/troubleshooting/troubleshooting_001_e_v016.pdf) (default device, 44.1/48 kHz, AC power) and [HDJ-F10 wireless headphones](https://alphatheta.com/en/information/meet-the-hdj-f10-professional-wireless-dj-headphones/) (Bluetooth delay)
- Native Instruments, [Windows tuning tips](https://support.native-instruments.com/support/solutions/articles/69000880009-windows-tuning-tips-for-audio-processing), [Mac tuning tips](https://support.native-instruments.com/support/solutions/articles/69000880020-mac-tuning-tips-for-audio-processing) and [Bluetooth speakers and headphones](https://support.native-instruments.com/support/solutions/articles/69000880004-notes-on-using-bluetooth-speakers-headphones-with-ni-products)
- Serato, [Optimization guide for Windows](https://support.serato.com/hc/en-us/articles/203057850) and [Troubleshoot USB dropouts](https://support.serato.com/hc/en-us/articles/202310764-Troubleshoot-USB-dropouts-audio-glitches-Windows)
- Focusrite, [Optimising Windows for audio](https://support.focusrite.com/hc/en-gb/articles/207355205), [Optimising macOS for audio](https://support.focusrite.com/hc/en-gb/articles/207546515) and [Troubleshooting USB audio interfaces](https://support.focusrite.com/hc/en-gb/articles/207547015)
- Ableton, [Optimizing Windows for audio](https://help.ableton.com/hc/en-us/articles/209071469)
- Sweetwater, [macOS Tahoe 26 audio optimization guide](https://www.sweetwater.com/sweetcare/articles/macos-tahoe-26-audio-optimization-guide/)
- ASUS, [Change power mode and plan](https://www.asus.com/us/support/faq/1044699/); Lenovo, [Intelligent cooling](https://download.lenovo.com/manual/x1_carbon_gen11/user_guide/en/explore_intelligent_cooling.html)

**Tools**

- Resplendence, [LatencyMon](https://www.resplendence.com/latencymon) and [using LatencyMon](https://resplendence.com/latencymon_using)
- PipeWire, [pw-top(1)](https://docs.pipewire.org/page_man_pw-top_1.html)
- power-profiles-daemon, [powerprofilesctl(1)](https://manpages.debian.org/trixie/power-profiles-daemon/powerprofilesctl.1.en.html)

Device behaviour differs between machines, drivers and interfaces. Recordbox's
continuous integration checks the software, not these system settings on real
hardware.
