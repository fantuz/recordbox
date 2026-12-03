# Benchmarking STEMS acceleration

The Vulkan (Linux) and Windows ML (Windows) STEMS backends produce the same stems as the CPU within 0.002% on the software test drivers. What's still unknown is **whether they're faster on real hardware**, and by how much. Results from these steps decide the defaults:
- whether Vulkan convolutions should also run on integrated GPUs;
- which Windows ML providers to prefer;
- when the Radeon DirectML ZIP can retire.

Tracking issue: [#86](https://github.com/fantuz/recordbox/issues/86).

## What to run

You need one local audio file of 3 to 6 minutes, WAV or FLAC, with drums, bass and vocals. Use the **same file** for every run and every machine you report.

Close other GPU-heavy programs, plug in the laptop, and use its high-performance power mode.

### Linux: Vulkan preview

Use the `vulkan-preview-linux-x86_64-<commit>` artifact from a recent CI run, or a release `-vulkan.tar.gz`. Extract it, then run each of these:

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

### Windows: Windows ML preview

Use the `winml-preview-windows-x86_64-<commit>` artifact from a recent CI run.
1. Check its `.sha256` file.
2. Extract the ZIP and read `PREVIEW.txt`.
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

`--stems-device` lists every execution provider Windows ML offers, and says which one needs a download. **Nothing is downloaded from the command line.** To approve a provider download:
1. start `recordbox.exe` normally;
2. answer **Download from Microsoft** when asked, or use **Preferences → Extensions → STEMS → Download now**;
3. restart recordbox;
4. run the three commands again.

For a Radeon, also run the [Radeon DirectML ZIP](DIRECTML.md) with the same `--compare-stems` command, so the two paths can be compared on the same machine.

### The Quality model

`--compare-stems` times the **Prioritize speed** model (one checkpoint). For **Prioritize sound quality** (four checkpoints):
1. Select it in **Preferences → Extensions → STEMS**.
2. Load the same track.
3. Time **STEMS → Separate** from the click to "Separated parts are ready". Do this once with the accelerated backend, and once after starting with `--stems-cpu`.

### Playback while separating

Separation must not disturb playback. While a deck separates, play the other deck for the whole separation and listen for clicks, dropouts or UI stalls. Note anything you hear.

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
