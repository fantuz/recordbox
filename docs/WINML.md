# Windows ML STEMS

> **From 0.10.0 Windows ML is part of the Windows x64 ZIP.** It replaces the separate DirectML ZIP: the classic Radeon DirectML path is one step of its device order, and the CPU is the last. CI compiles it, runs its unit tests, runs the DirectML suites on Microsoft's WARP software adapter against Windows ML's runtime, and starts the extracted ZIP on Windows Server 2022 (build 20348), where no execution-provider catalog exists, to check the fallback. GitHub's hosted runners have no GPU, so CI does not validate GPU execution; reports from real Radeon, Intel Arc and RTX machines are welcome ([how to test](STEMS-BENCHMARKS.md), [#88](https://github.com/fantuz/recordbox/issues/88)).
>
> **Privacy.** recordbox turns off ONNX Runtime's telemetry events when it loads the runtime. The Windows ML runtime's licence (`runtime-notices/WindowsML-LICENSE.txt`) still says the runtime may send usage data to Microsoft, and its execution-provider catalog is not covered by that switch. Execution-provider downloads from Microsoft always ask first.

Microsoft has put DirectML in maintenance mode and moved new work to **Windows ML**. Windows ML ships its own ONNX Runtime and installs each hardware vendor's execution provider:

- AMD: MIGraphX for GPUs, VitisAI for NPUs
- NVIDIA: TensorRT for RTX
- Intel: OpenVINO
- Qualcomm: QNN

The `winml` build runs the same HTDemucs ONNX network as the Radeon DirectML build. Instead of binding DirectML to a Radeon's D3D12 queue, it asks Windows ML for a device. One Windows package could then accelerate AMD, Intel and NVIDIA GPUs, and possibly NPUs.

## How a device is chosen

1. **Driver guard first.** recordbox lists the GPUs with DXGI before touching Windows ML. If a Radeon uses the driver the Vega 8 guard holds (see [DIRECTML.md](DIRECTML.md)), no AMD device is used through Windows ML.
2. **Load the runtime.** recordbox loads Windows ML's `onnxruntime.dll` from beside `recordbox.exe`. It opens the execution-provider catalog in `Microsoft.Windows.AI.MachineLearning.dll` through its flat C API, `WinMLEpCatalog.h`.
3. **Register only what this computer can use.** Only certified providers for a GPU vendor present in this computer are considered: AMD MIGraphX, NVIDIA TensorRT for RTX, Intel OpenVINO. NPU-only providers (AMD VitisAI, Qualcomm QNN) are considered only when `RECORDBOX_WINML_NPU` is exactly `1`; `0` or any other value leaves NPUs off. Installed providers are registered. One that isn't installed is **never downloaded by the device check**; it's listed for you to approve (below).
4. **Try devices in order.** Each is checked with a small calculation, with CPU fallback disabled, so it has to run the whole check on the device:
   1. dedicated GPUs, then integrated GPUs. Within each of the two groups:
      1. vendor GPU providers;
      2. **the classic Radeon DirectML path**, with its guard, explicit D3D12 queue and settings, in Windows' adapter order;
      3. Windows ML's own DirectML provider, only on a physical Intel or NVIDIA adapter that ONNX Runtime identifies by DXGI adapter number, with the same settings as the Radeon path;
   2. NPUs, if allowed;
   3. then the CPU.

   A GPU counts as dedicated when it reports more than 512 MB of video memory. So an integrated GPU never wins over a Radeon or NVIDIA card, even with a vendor provider such as OpenVINO installed. A Radeon can use AMD's MIGraphX provider or the classic Radeon path, never Windows ML's DirectML.

During separation a vendor provider may run the operators it lacks on the CPU, inside the same session. The device check doesn't allow this.

NVIDIA devices get the single-pass, discrete-GPU profile. Other GPUs use the bounded, staged profile, because they may share system memory. ONNX Runtime's position for a device tells identical GPUs apart.

A click approves only the providers the prompt showed, by exact package identity: name, version and package family. One the device check adds afterwards is asked about separately. When the download starts, each provider must still match that identity and still be certified, or it isn't installed.

A Radeon on a driver the Vega guard holds is skipped, but doesn't pause GPU work while an Intel or NVIDIA GPU can still be tried. The pause applies only when no other device passes, as in the Radeon DirectML build.

**A lost device.** If Windows reports during separation that the chosen GPU was removed, hung, reset or hit an internal driver error, recordbox pauses GPU separation for the rest of the session and names the device and the cause. Otherwise every later track would fail on the same device first. Manual CPU separation stays available, and the next start tries the GPU again.

## Requirements

- Windows 11 24H2 (build 26100) or later, for the Windows ML execution-provider catalog. On older Windows 10 and 11 the ZIP falls back to DirectML on Radeon GPUs and to the CPU otherwise; CI starts the extracted ZIP on build 20348 to check this. NVIDIA GPUs that Windows ML does not serve (before Ampere, or on older Windows) can use the CUDA 12 ZIP; the app tells you when that applies.
- The runtime files beside `recordbox.exe`:
  - `onnxruntime.dll`
  - `Microsoft.Windows.AI.MachineLearning.dll`
  - `DirectML.dll`

  They come from the pinned NuGet package `Microsoft.Windows.AI.MachineLearning` 2.6.93.

## Build and check

In the usual Windows x64 MSVC build environment:

```powershell
python packaging/winml_runtime.py app/target/release
cargo build --release --locked --manifest-path app/Cargo.toml --features winml
.\app\target\release\recordbox.exe --stems-status
.\app\target\release\recordbox.exe --stems-device
```

`--stems-status` reports `Windows ML runtime files: present`. `--stems-device` prints the chosen provider and device, for example `Windows ML · AMD GPU · MIGraphXExecutionProvider`, or the reasons it chose the CPU. `--compare-stems FILE` compares the selected device with the CPU, as in [DIRECTML.md](DIRECTML.md).

## Downloads ask first

Making a provider ready can download it from Microsoft. recordbox never does that on its own:
- **The device check** skips providers that aren't installed and carries on with what is present.
- **The question.** The app asks: **Download from Microsoft**, **Not now** or **Don't ask again**.
- **Approval is one-off.** **Download from Microsoft** approves exactly the providers listed, once. No saved setting allows later downloads, so a provider that appears later is asked about again.
- **After a download.** It runs in the background, and the provider is used from the next start.
- **Partial installs.** If only some approved providers install, the message names each one and why the others failed. A provider that failed for a reason that may pass, such as a network error, stays listed for **Download now**. One that is no longer certified, or no longer offered with the approved identity, is dropped.
- **Preferences.** **Preferences → Extensions → STEMS** lists pending providers. **Download now** fetches them. **Don't ask again** / **Ask again from next start** switch the prompt off or on.

A provider that is installed but not yet attached to recordbox needs no download, so the device check attaches it without asking.

## Decisions

- **Licence.** The maintainers accept the Windows ML runtime licence (`WindowsML-LICENSE.txt`) for redistributing its files with recordbox. Section 5 asks distributors to:
  - add significant functionality;
  - require users to accept terms that protect Microsoft at least as much as that licence;
  - indemnify Microsoft.

  That is the same position as the DirectML runtime already shipped. Release notes for a Windows ML ZIP should name the licence and mention that the runtime may send usage data to Microsoft.
- **Hardware.** Measurements will follow. The working estimate is that a mid-range modern laptop or desktop GPU benefits. `--compare-stems` timings and accuracy on Radeon (RDNA 3/3.5), Intel Arc and RTX machines will decide defaults and the default device order.

## Still to do

- Physical-hardware validation of provider selection and fallback (#88).
