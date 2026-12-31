# Benchmarking STEMS acceleration

What's measured so far:
- **Vulkan:** produces the same stems as the CPU, within 0.002% RMS on the public HTDemucs checkpoint, on Mesa's software driver, with GPU convolutions on.
- **Windows ML:** CI only checks its DirectML fallback, on Microsoft's software adapter, within the 3% tolerance. The vendor providers (MIGraphX, OpenVINO, TensorRT for RTX) have never run.

So **accuracy on real Windows ML providers is part of what to report**, along with speed. Results from these steps decide the defaults:
- whether Vulkan convolutions should also run on integrated GPUs;
- which Windows ML providers to prefer;
- when the Radeon DirectML ZIP can retire.

Tracking issue: [#86](https://github.com/fantuz/recordbox/issues/86).

## What to run

You need one local audio file of 3 to 6 minutes, WAV or FLAC, with drums, bass and vocals. Use the **same file** for every run and every machine you report.

Close other GPU-heavy programs, plug in the laptop, and use its high-performance power mode.

### macOS Metal eligibility

For [#263](https://github.com/fantuz/recordbox/issues/263), run each command in a
fresh process with the same build.

```sh
/Applications/Recordbox.app/Contents/MacOS/recordbox --stems-status
/Applications/Recordbox.app/Contents/MacOS/recordbox --stems-device
```

The status check lists eligible devices without starting inference. The matrix
kernels require macOS 15 or newer and [Apple GPU family 7 SIMD matrix
operations](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf#page=4).
An Intel Iris Plus 645 should report CPU and the missing capability. On a compatible
device, the first explicit device check or new separation in a process verifies
a small matrix product before loading model weights. A failed check selects CPU
for the session. Record the device label and the failure reason in the app log.

#### Physical Intel and Apple silicon check

In a Mac build containing this change, install the **Prioritize speed** model
in STEMS preferences first. Quit the app and allow several minutes per run,
especially on Intel. Run the automatic selection and forced CPU control in
separate processes.

```sh
/Applications/Recordbox.app/Contents/MacOS/recordbox --stems-demo-check
/Applications/Recordbox.app/Contents/MacOS/recordbox --stems-cpu --stems-demo-check
```

Both check the existing HTDemucs file against its full pinned SHA-256,
generate and decode **Demo Loop 1 – Night Drive**, separate all four stereo
parts and reopen a temporary PCM16 cache. They make no downloads and leave
the real library and cached tracks alone. The JSON includes the model hash,
backend, elapsed setup and inference times, and reconstruction error. Expect
2,092,616 frames at 44.1 kHz, 33,481,872 temporary cache bytes and
`pcm16_round_trip: true`. Invalid output, relative RMS reconstruction error
of 10% or more, and a failed cache round trip cause a nonzero exit.

On the reported Iris Plus 645, expect CPU twice with `forced_cpu` false
then true. On a supported Mac, expect Apple Metal first and CPU second.
Share both reports with the OS, GPU and device-check result. Comparing
the recombined mix with the source cannot establish per-stem GPU accuracy.
Run `--compare-stems` on the same audio for that comparison.

For the UI follow-up, separate a fresh demo track in a disposable profile,
relaunch normally and toggle VOCAL on the same track. Check that the saved
parts load without another separation. A Metal pipeline failure now names
the operation and retains the driver detail supplied by Candle. Some nested
errors only expose a generic message.

A pipeline that still fails during a separation, after the Apple7 gate and the
matrix check, pauses Metal for the rest of the session, as a DirectML or
Vulkan failure does. The deck reads **GPU separation failed**; its details
name the segment and the pipeline and say that separating again runs the same
model on the CPU. Until Recordbox restarts Metal is not tried again: a GPU
request gets the same reason, the separate button uses the CPU, and key
analysis falls back to the full mix. This is unit-tested with a simulated
failure on Linux only; it has **not been run on a Mac**, Intel or Apple
silicon (#263). When reporting, include the app log line
`stems: ended without stems: …` and the copied STEMS details.

### Linux: Vulkan

Use the release `Recordbox-<version>-linux-x86_64.tar.gz` (0.10.0 or later), or the `recordbox-linux-x86_64-<commit>` artifact from a recent CI run. Extract it, then run each of these:

```sh
./recordbox --stems-status
```

```sh
./recordbox --stems-device
```

```sh
./recordbox --compare-stems "/path/to/track.wav"
```

```sh
RECORDBOX_VULKAN_CONV=1 ./recordbox --compare-stems "/path/to/track.wav"
```

```sh
RECORDBOX_VULKAN_CONV=0 ./recordbox --compare-stems "/path/to/track.wav"
```

The last two runs force convolutions onto the GPU or the CPU. They answer the open question: on **integrated** GPUs (Radeon Vega, Intel Iris Xe), is moving convolutions to the GPU worth it? By default only dedicated GPUs do it.

### Windows: Windows ML

Use the release `Recordbox-<version>-windows-x86_64.zip` (0.10.0 or later), or the `recordbox-windows-x86_64-<commit>` artifact from a recent CI run.
1. Check it against `SHA256SUMS` (or its `.sha256` file).
2. Extract the ZIP and read `WINML.md`.
3. In PowerShell, in the extracted folder, run each of these:

```powershell
.\recordbox.exe --stems-status
```

```powershell
.\recordbox.exe --stems-device
```

```powershell
.\recordbox.exe --compare-stems "C:\Music\track.wav"
```

`--stems-device` lists every execution provider Windows ML offers, on `Windows ML provider:` lines, and says which one needs a download. **Nothing is downloaded from the command line.**

recordbox only checks the GPU when a separation first needs it, so the download question appears after one GPU separation, not at startup. To approve a provider download:
1. Start `recordbox.exe` normally.
2. In **Preferences → Extensions → STEMS**, select **Prioritize speed**, and download the model if it isn't there yet.
3. Load a local track and choose **STEMS → Separate** (not **Separate on CPU**). This first GPU job checks the device and lists any provider that needs a download.
4. Answer **Download from Microsoft** when asked, or use **Download now** in the same Preferences page.
5. Restart recordbox, then run the three commands again.

For a Radeon, also run the [Radeon DirectML ZIP](DIRECTML.md) with the same `--compare-stems` command, so the two paths can be compared on the same machine.

### The Quality model

`--compare-stems` times the **Prioritize speed** model (one checkpoint). For **Prioritize sound quality** (four checkpoints), time a deck separation. Saved parts load instantly, so clear them before each timed run, or the second run measures nothing:
1. In **Preferences → Extensions → STEMS**, select **Prioritize sound quality**, download it if needed, and turn off **Separate tracks when they are loaded**.
2. In the **Saved stems** card, click **Clear separated stems**, then **Clear saved parts**.
3. Load the track on deck 1. Keep **Preferences → Extensions → STEMS** open, then click **Separate · Deck 1** and time until it says **Separated parts are ready on the active deck.**
4. Quit, start recordbox with `--stems-cpu`, clear the saved parts again as in step 2, and repeat step 3. The button reads **Separate on CPU · Deck 1**.

### Playback while separating

Separation must not disturb playback. While a deck separates, play the other deck for the whole separation and listen for clicks, dropouts or UI stalls. Note anything you hear.

### CPU threads during playback

Since 0.11.10 ([#297](https://github.com/fantuz/recordbox/issues/297)) CPU separation runs on threads that are bounded and below normal priority:

- **Rayon's global pool** (`rb-compute-N` threads), which Candle uses for matrix products and convolutions, is built once at startup. Its size is the number of logical CPUs minus one (up to four CPUs) or minus two (more than four), never more than Candle's own default (physical cores, or performance cores on Apple silicon) and never fewer than one. Recordbox sets `RAYON_NUM_THREADS` to that size, so Candle splits each matrix product into as many pieces and sizes its element-wise worker pool to match. An existing `RAYON_NUM_THREADS` is kept as the user's choice.
- **Priority:** below normal on Windows, plus EcoQoS (efficiency cores on hybrid CPUs); the utility QoS class on macOS; five steps nicer than the interface on Linux. The same applies to Candle's element-wise workers (`candle-bp-N`, which start at normal priority on Windows and raise themselves on macOS; they are lowered before the first CPU separation), the separation thread and the STFT threads of the accelerated paths.
- `--stems-status` prints the result, for example `CPU separation threads: 6 of 8 logical CPUs, below normal priority (Candle default 8)`.

The cost is separation time on machines with few cores: a two-CPU machine separates on one thread instead of two. Set `RAYON_NUM_THREADS` before starting recordbox to compare.

**Playback soak.** `audio::stems_playback_soak` plays the real stereo callback at its buffer period on one thread, runs a fixed interface workload every 16.7 ms on another and separates on a lowered thread, all at once and without a device. It reports callbacks over budget, *late completions* (a buffer not ready one period after it was due, which a device would play as an XRUN), callback wake-up delay, interface frame p95 and the separation time. Rayon's pool can be built once per process, so run one mode per process, alone:

```sh
for mode in idle default bounded; do
  RECORDBOX_STEMS_SOAK=$mode cargo test --manifest-path app/Cargo.toml --locked --release --bin recordbox \
    audio::stems_playback_soak -- --ignored --nocapture --test-threads=1
done
```

`default` leaves Rayon and Candle at their own defaults, as before 0.11.10; `bounded` configures them as recordbox does. Without a model the workload is a fixed stand-in for HTDemucs's three kinds of CPU work (a transformer-sized matrix product, an encoder convolution and large element-wise operations). `RECORDBOX_STEMS_SOAK_MODEL=/path/to/htdemucs.th` separates generated audio with a real checkpoint instead; Candle's element-wise workers are then lowered in both modes. `RECORDBOX_STEMS_SOAK_FRAMES`, `_DECKS`, `_ROUNDS` and `_SECONDS` change the buffer (256), decks (2), stand-in rounds (60) and generated or idle seconds. The callback thread keeps normal priority, as on a Linux `default` (PipeWire) output; a `hw:` output's realtime thread is not modelled.

First figures, 26 Dec 2026: a shared two-vCPU Linux VM (Xeon, 2.1 GHz, no SMT) while other builds ran on it (load average 1.6–3.2), test profile (`opt-level` 2), stand-in workload of 100 rounds, two decks. Modes alternated to spread the background load. On this VM both modes ran their threads at nice 5, because Linux threads inherit the separating thread's niceness, so only the thread count differed (two Rayon threads and a two-way split before, one after). Windows threads did not inherit it before 0.11.10, so the priority change matters more there; that has not been measured. Treat these as indicative, not as a gate.

| Buffer | Mode | Runs | Separation (s) | Late completions / buffers | Worst wake-up delay (ms) | Interface frame p95 (ms) |
|---|---|---|---|---|---|---|
| 256 | idle | 2 | — | 1 / 8,230 | 5.6, 5.0 | 1.44, 4.34 |
| 256 | default | 4 | 19.3, 21.3, 17.4, 17.5 | 122 / 15,629 | 12.3, 15.0, 4.5, 8.8 | 4.90, 6.23, 4.56, 4.84 |
| 256 | bounded | 4 | 21.8, 21.9, 19.6, 19.8 | 26 / 17,050 | 9.7, 7.3, 8.1, 5.2 | 4.15, 4.51, 3.96, 4.06 |
| 128 | default | 1 | 18.4 | 109 / 7,630 | 9.6 | 3.99 |
| 128 | bounded | 1 | 20.7 | 21 / 8,494 | 6.5 | 3.89 |

Separation took about 13% longer with the bounded pool (median 20.8 s against 18.4 s at 256 frames). Late completions fell from 0.8% to 0.15% of buffers at 256 frames and from 1.4% to 0.25% at 128. The callback itself stayed far below budget in every run (p99 under 0.07 ms), so the late completions are scheduling delay, not callback work. Still to measure: a real checkpoint, a release build, a Windows hybrid laptop (EcoQoS) and a Mac.

## What to report

Comment on [#86](https://github.com/fantuz/recordbox/issues/86) with one block per machine:

```text
Machine:        laptop/desktop model, CPU, RAM
GPU:            model, dedicated or integrated, driver version
OS:             Linux distribution + kernel + Mesa, or Windows build (winver)
Build:          artifact name or release, commit
--stems-device: the "STEMS backend:" line
--compare-stems output (all lines), per run:
  default / RECORDBOX_VULKAN_CONV=1 / RECORDBOX_VULKAN_CONV=0 (Linux)
  Windows ML / Radeon DirectML ZIP (Windows, Radeon)
Quality model:  seconds accelerated vs --stems-cpu
Playback:       clean / clicks / dropouts / UI stalls (what and when)
```

`--compare-stems` prints:
- the elapsed time and real-time factor for both runs;
- the CPU-to-accelerated speed ratio (**above 1 means the GPU is faster**);
- each stem's relative RMS difference from the CPU. Above 3% is a failure: please report it even when the speed looks good.

## Machines we most need

- **AMD Radeon Vega 8** (Ryzen 3000/4000/5000 laptops): Vulkan with and without `RECORDBOX_VULKAN_CONV=1`, and the Radeon DirectML ZIP.
- **AMD RDNA 3 / 3.5** (Radeon 7000 series, Ryzen AI 300 laptops): Windows ML (MIGraphX), the Radeon DirectML ZIP, and Vulkan.
- **Intel Arc and Core Ultra graphics:** Windows ML (OpenVINO or DirectML) and Vulkan.
- **NVIDIA RTX:** Windows ML (TensorRT for RTX or DirectML), and the [CUDA 12 build](CUDA12.md) for comparison.

For PRs changing `app/src/stems`, the macOS package jobs use this command
on both extracted apps with a temporary profile and a SHA-256 checked copy
of the public validation checkpoint. The model stays outside the package.
Inspect `stems_demo` in `smoke.json` for the actual backend.
Intel must return CPU without an override. A virtual GPU exercising fallback
cannot establish hardware Metal performance or the result on Iris Plus 645.
