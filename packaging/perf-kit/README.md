# Windows performance kit

Unattended frame-timing, memory and CPU captures of a released Windows x86-64 ZIP, with
Direct3D 12 and OpenGL, in Windows Sandbox or on the PC itself ([#330](https://github.com/fantuz/recordbox/issues/330)).
It measures what [Check memory kept per drawn frame](../../docs/PLAYBACK-PERFORMANCE.md#check-memory-kept-per-drawn-frame)
describes ([#97](https://github.com/fantuz/recordbox/issues/97)), for several renderers and
settings in one go, and leaves one results folder to attach to an issue.

It uses only Recordbox's own automation: screenshot mode, the bench (`PREPDECK_BENCH`), the idle
probe (`PREPDECK_IDLE_PROBE`) and `RECORDBOX_FRAME_STATS`, as in
[frame timing](../../docs/FRAME-TIMING.md) and [`memory_growth.py`](../memory_growth.py). Nothing
needs typing: each variant starts with a double-click.

## 1. Put the files in one folder

Copy this folder (`packaging/perf-kit`) to `C:\rb-perf` and add the release files:

| File | What it is |
|---|---|
| `rb-perf.wsb` | double-click: the run in Windows Sandbox |
| `run-host.cmd` | double-click: the run on this PC |
| `run-host-nvgl.cmd` | double-click: OpenGL on an Optimus laptop's NVIDIA GPU, on this PC |
| `run-nvgl-followup.cmd` | double-click: the paced follow-up on the NVIDIA GPU, shown and minimised (#97) |
| `kit\run-perf.ps1` | the script every variant runs |
| `Recordbox-<version>-windows-x86_64.zip` | from the GitHub release, as it is. Use the standard ZIP, not `-cuda12.zip` or `-setup.exe` |
| `SHA256SUMS` | from the same release (recommended: the kit then refuses a ZIP whose hash differs) |

`analyze_kit.py` stays in the Recordbox checkout; it is not needed on the PC.

Keep one `Recordbox-*-windows-x86_64.zip` in the folder. With several, the newest is used and the
choice is noted in `status.txt`. The kit extracts the ZIP into `app\Recordbox-<version>-windows-x86_64\`
and reuses that extraction while the ZIP's SHA-256 is unchanged. It never deletes anything outside
its own output: a stale extraction is renamed, and an earlier `out-*` folder is renamed
`out-*-prev-<time>`.

`rb-perf.wsb` maps `C:\rb-perf` to `C:\rb` in the sandbox (writable, the only mapped folder),
with the virtual GPU on and networking, microphone, camera, clipboard and printer off. If you keep
the kit in another folder, change `<HostFolder>` in `rb-perf.wsb`.

## 2. Run it

Run the variants one after the other, never at the same time, with rekordbox and other heavy
programs closed, on AC power, and without using the PC during a run.

**Windows Sandbox:** double-click `rb-perf.wsb` (Windows 10 or 11 Pro or Enterprise with the
optional feature *Windows Sandbox*). The sandbox starts in 30–60 s, its logon command runs
`kit\run-perf.ps1 -Mode sandbox` in a console window, and Recordbox windows open and close by
themselves. About 8–9 minutes after the desktop appears, `out-sandbox\done.txt` is written and
the sandbox shuts down 20 s later. To keep it open, create an empty `keep-sandbox-open.txt` in the
folder first. A first run also spends about a minute extracting the ZIP.

**On this PC:** double-click `run-host.cmd`. If Windows shows *Open File – Security Warning* or
SmartScreen, choose *Run* or *More info → Run anyway*. A console window shows progress. About 7
minutes later (plus a minute to extract the ZIP if no earlier run did) it prints `done.txt` and
closes after 60 s.

**NVIDIA OpenGL on an Optimus laptop (#97):** double-click `run-host-nvgl.cmd`. It sets
`SHIM_MCCOMPAT=0x800000001` in Recordbox's own environment only, which on an Optimus laptop draws
OpenGL on the NVIDIA GPU. No system, driver or NVIDIA Control Panel setting changes; on a PC whose
display already runs on the NVIDIA GPU it changes nothing. It runs OpenGL only: idle, then for
each NVIDIA OpenGL memory workaround mode (`RECORDBOX_GL_DEBUG_OUTPUT` = `off`, `unfiltered`,
`muted`) a 60 s paced playback and the forced 900-frame bench. About 7 minutes; results in
`out-host-nvgl\`. Check the `renderer:` line in each run's `stderr.txt`: it must name NVIDIA, or
the run measured another GPU.

For other combinations, call the script from a `.cmd` file like `run-host-nvgl.cmd` does:

| Option | Effect |
|---|---|
| `-OutName <name>` | results in `out-<name>\` |
| `-ExtraEnv "NAME=VALUE;NAME2=VALUE2"` | extra environment for every run. The kit refuses `PREPDECK_*`, `RECORDBOX_FRAME_STATS`, `TEMP` and `TMP`, which it sets itself |
| `-Renderers d3d12` or `-Renderers opengl` | one renderer (default both) |
| `-PlaySeconds 20` … `60` | length of each paced playback (default 35). Recordbox ignores `PREPDECK_IDLE_PROBE` above 60 s, which would silently turn the run into a forced redraw, so the script refuses longer runs |
| `-GlModes` | OpenGL: one paced run and one bench per workaround mode instead of the mesh-joining comparison |
| `-PlayOnly` | only the paced `play-*` runs: no idle run, no forced bench and no normal start |
| `-MinimizeAfterS 0` … `60` | minimise the Recordbox window that many seconds after its start (default 0, never). `run.json` records when it was minimised as `minimized_s` (`null` if the window never was) |

Progress is in `out-*\status.txt` at any time; `done.txt` appears only at the end.

**NVIDIA OpenGL follow-up (#97):** double-click `run-nvgl-followup.cmd` after `run-host-nvgl.cmd`.
With OpenGL on the NVIDIA GPU (`SHIM_MCCOMPAT=0x800000001` as above) it makes only paced runs of
60 s, one results folder per question. About 9 minutes; the window closes 30 s after the end.

| Folder | Runs | Question |
|---|---|---|
| `out-host-nvgl-paced` | one per workaround mode (`-GlModes`) | does a workaround mode change the memory kept per frame during playback? |
| `out-host-nvgl-join` | mesh joining on and off | does joining meshes change it? |
| `out-host-nvgl-min` | the same two, minimised 20 s after the start (`-MinimizeAfterS 20`) | does the memory keep growing while the window draws few frames? |

## 3. What each variant runs

For each renderer, `--renderer d3d12` then `--renderer opengl`, in the PERFORMANCE view, each run
with its own new profile:

| Run | Kind | What it measures | Length |
|---|---|---|---|
| `idle-<r>` | idle | No deck loaded. From frame 150 nothing forces frames for 25 s (idle probe); the app prints `idle: N frames drawn in 25.0 s` | ~40 s |
| `play-<r>` | paced | A 150 s synthetic track (124 BPM kick and chord, the signal of `memory_growth.py`) plays muted. From frame 150 only the playback redraw cap draws, for `-PlaySeconds` | ~50 s |
| `play-d3d12-joined`, `play-opengl-nobatch` | paced | The same with mesh joining the other way (`RECORDBOX_MESH_BATCHING=1` or `0`) | ~50 s |
| `bench-<r>` | forced | A redraw every frame for 900 frames while the track plays | ~30–45 s |
| `normal-start-d3d12` (Sandbox only) | normal | A normal start in a front window: demo import, background analysis, then idle; closed with `CloseMainWindow` after 50 s | ~60 s |

Every run records, in `out-*\runs\<run>\`: `frame-stats.csv` (every main-window update),
`memory.csv` (once a second: private bytes, working set, page faults, process CPU time, handles,
threads, read with `GetProcessMemoryInfo`), `stderr.txt` and `stdout.txt` (the app's `bench:`,
`idle:` and `renderer:` lines, and the startup time as `bench: ready to draw N ms after launch`),
`logs\recordbox.log` (renderer and adapter, mesh joining, the `Performance mode power:` line),
`window.png` and `run.json`. `system.json` names the OS build, CPU, memory, every GPU with its
driver and refresh rate, the ZIP, its SHA-256 and the commit from the runtime manifest.

Screenshot-mode runs end by themselves: the bench exits after its picture and saves the frame
statistics, the idle probe exits after its time, and the CSV is flushed every second. The normal
start is closed with `CloseMainWindow`, so its frame statistics are saved on exit. A run that hangs
gets `CloseMainWindow` at its time limit and is stopped 15 s later (`forced_stop` in `run.json`).
The kit stops starting new runs after 13 minutes (longer with `-PlaySeconds` above 35 or
`-GlModes`).

## 4. What the run on this PC does and does not do

The host run is test-scoped and reversible: deleting the folder removes everything it made.

- It runs the portable ZIP from the kit folder. Nothing is installed or registered.
- `PREPDECK_DATA` is a new throwaway profile per run under `out-host\data\<run>`, and the app's
  `TEMP` and `TMP` point to `out-host\tmp`. The large WAVs are deleted after each run.
- Screenshot mode only (no normal start on the host): no library sync, no rekordbox import or
  discovery (the startup import is off on a new profile), no STEMS model download, no network.
  `PREPDECK_MIDI=off`: no MIDI or HID device is opened.
- It never reads or writes rekordbox files or `%APPDATA%\Pioneer`, and changes no GPU preference,
  power plan, registry key or system setting. PERFORMANCE mode's own measures are per process and
  end with it (power-throttling opt-out, keep-awake request, MMCSS for the audio thread).
- Audio goes muted to the default output in shared mode. The only things left outside the folder
  are what any GPU program leaves: the graphics drivers' shader caches.
- It records which GPU each renderer used, from the app's `renderer:` lines, without changing it.
  On an Optimus laptop Direct3D 12 and OpenGL can land on different GPUs. Only
  `run-host-nvgl.cmd` picks a GPU, through `SHIM_MCCOMPAT` in Recordbox's own environment.

If the folder is synced by OneDrive, the output (a few MB) syncs too.

## 5. What to attach

Attach the whole `out-sandbox\`, `out-host\` or `out-host-nvgl\` folder **without** its `data\`,
`tmp\` and `cache\` folders, for example as a ZIP on [#97](https://github.com/fantuz/recordbox/issues/97):

- `done.txt`, `status.txt`, `summary.json`, `system.json`
- `runs\*\frame-stats.csv`, `memory.csv`, `run.json`, `stderr.txt`, `stdout.txt`,
  `logs\recordbox.log` (and `window.png` if you like)

In these files the kit writes `<kit>` for its folder and replaces your user profile folder, user
name and computer name. Look through them before you publish them anyway: a driver or system
message can name something else. The throwaway profiles in `data\` are not cleaned.

## 6. Analysis

On Linux, macOS or Windows with Python 3, from a Recordbox checkout:

```sh
python3 -I packaging/perf-kit/analyze_kit.py out-sandbox out-host --json kit-summary.json
```

It prints one Markdown table per results folder: the kind of each run, startup time, frame
interval p50/p95/max, gaps over 40 ms, update p95, frame CPU p50/p95 from `prev_cpu_ms`, the idle
probe's count, audio load p95, over-budget callbacks and lock timeouts, private memory, its growth
in MB/s, frames per second and **KB per drawn frame**, page faults per second and CPU % of one
core. Growth and KB per frame are computed as [`memory_growth.py`](../memory_growth.py) does: a
least-squares line through the private memory from 15 s on, divided by the frame rate from the
app's frame statistics. Then, unless `--brief`, it runs [`analyze_frame_stats.py`](../analyze_frame_stats.py)
on each run:

- idle runs: `--repaint-causes --max-idle-fps 2` on the rows from frame 150 on. Without trimming,
  the analyser would count screenshot mode's own frames as idle and report a false failure.
- paced and forced runs: `--repaint-causes --gap-spacing --gap-breakdown`, and each `-joined` or
  `-nobatch` run with `--baseline` its default run.

It writes nothing into the results folders and replaces user folders it finds in them
(`C:\Users\<name>`, `/home/<name>`) in what it prints and in the JSON file.

How to read it:

- **Minimised** runs are listed as `paced, minimised at N s`, and their growth, frame rate and KB
  per frame are measured from two seconds after the window was minimised. Compare them with each
  other, not with shown-window runs. For #97 the question is whether memory follows the frames
  drawn: if MB/s falls with the frame rate while minimised, the growth is per frame; if MB/s stays
  high at a few frames a second, it has another cause. On one NVIDIA laptop an earlier build grew
  24 MB/s minimised at about 4 frames a second; 0.11.13 grew 0.02 MB/s with mesh joining and
  0.44 MB/s without. A run
  listed as `not minimised` asked to be minimised but its window never was; it measured a shown
  window.
- Compare KB per frame only between runs of one kind, one renderer and one GPU. **Forced** runs
  (`bench-*`) redraw every frame as fast as the driver allows; on OpenGL two drivers busy-waited a
  whole core in the vsync swap (30 Dec 2026), so read their CPU and memory as the bench's.
  **Paced** runs (`play-*`) draw on the app's own schedule, as during a set. A run whose idle
  probe was over 60 s is listed as `forced (idle probe ignored)`.
- Windows Sandbox presents at about 32 Hz, so its intervals do not show CPU differences; use
  `prev_cpu_ms`. The process CPU time read inside the Sandbox is not usable (0–3 % of a core for
  runs that draw 32 frames a second), so compare CPU % on the host only. The Sandbox's adapter is
  not the host GPU.
- `memory.csv`'s page faults include all soft faults of the process.
- A single deck-lock timeout in the last frames of a `bench-*` run is most likely the bench's own
  final print, which holds the deck lock while it writes to stderr, not playback.

## Checks

`packaging/test_perf_kit.py` tests the analyser on synthetic results (KB per frame, run kinds, the
idle probe limit, trimming, PowerShell 5.1 output and the scrubbing of user folders) and checks
the kit's files for machine names and user paths. It also checks that the brackets, braces and
quotes of `run-perf.ps1` balance; that is not a PowerShell parse, and the script itself runs only
on Windows.
