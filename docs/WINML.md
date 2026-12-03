# Windows ML STEMS (draft)

> **Status: draft, not released.** CI compiles this build, runs its unit tests and reports what Windows ML offers on GitHub's hosted Windows runner. No release ZIP is published yet. Tracking issue: [#86](https://github.com/fantuz/recordbox/issues/86).

Microsoft has put DirectML in maintenance mode and moved new work to **Windows ML**. Windows ML ships its own ONNX Runtime and installs each hardware vendor's execution provider:

- AMD: MIGraphX for GPUs, VitisAI for NPUs
- NVIDIA: TensorRT for RTX
- Intel: OpenVINO
- Qualcomm: QNN

The `winml` build runs the same HTDemucs ONNX network as the Radeon DirectML build. Instead of binding DirectML to a Radeon's D3D12 queue, it asks Windows ML for a device. One Windows package could then accelerate AMD, Intel and NVIDIA GPUs, and possibly NPUs.

## How a device is chosen

1. recordbox loads Windows ML's `onnxruntime.dll` from beside `recordbox.exe`.
2. It opens the execution-provider catalog in `Microsoft.Windows.AI.MachineLearning.dll` through its flat C API, `WinMLEpCatalog.h`.
3. Each **certified** provider is made ready and registered with ONNX Runtime. Making a provider ready can download it from Microsoft on first use.
4. The devices ONNX Runtime then lists are tried in this order, using the same small calculation check as the DirectML build:
   1. vendor GPU providers;
   2. Windows ML's own DirectML provider;
   3. NPUs, only when `RECORDBOX_WINML_NPU=1` is set, because their HTDemucs operator coverage is unmeasured.
5. If Windows ML offers nothing usable, the classic DirectML path for Radeon adapters is tried next, then the CPU.

Unlike the DirectML build, a vendor provider may run operators it doesn't support on the CPU, inside the same session.

NVIDIA devices get the single-pass, discrete-GPU profile. Every other GPU uses the bounded, staged profile that integrated Radeon graphics use, because it may share system memory.

## Requirements

- Windows 11 24H2 (build 26100) or later, for the Windows ML execution-provider catalog. On older Windows the build falls back to DirectML (Radeon) or the CPU.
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

## Open before a release

- **Licence.** The Windows ML runtime licence (`WindowsML-LICENSE.txt`) allows redistributing the runtime files with an application. Section 5 also requires distributors to:
  - add significant functionality;
  - require users to accept terms that protect Microsoft at least as much as that licence;
  - indemnify Microsoft.

  The maintainers need to accept that for a public ZIP, as for the existing DirectML runtime.
- **Data collection.** The licence states that the runtime may send usage data to Microsoft. The ZIP's notes would need to say so.
- **Downloads on first use.** Making a provider ready can download it. The device check should say so, or ask, before doing it.
- **Hardware results.** `--compare-stems` timings and accuracy are needed on Radeon (RDNA 3/3.5), Intel Arc and RTX laptops before choosing defaults or retiring the DirectML ZIP.
- **Packaging.** `build_archive.py` support for a `-windows-x86_64-winml.zip`.
