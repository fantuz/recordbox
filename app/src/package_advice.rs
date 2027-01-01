//! Which release download suits this computer.
//!
//! Every build knows which download it is from its Cargo features. The checks here read what
//! the operating system and the NVIDIA driver report: the processor architecture, the display
//! adapters, the driver's CUDA version, each NVIDIA GPU's compute capability and whether the CUDA
//! 12.9 runtime libraries can be found. They never create a compute context or allocate GPU
//! memory, so they are safe at startup, from `--package-check` and in every download.
//!
//! The CUDA 12 download delay-loads NVIDIA's libraries on Windows (see `build.rs`), so it starts
//! on any PC. [`cuda_ready`] must succeed before anything calls into CUDA.

use std::sync::OnceLock;

pub const REPOSITORY: &str = "https://github.com/fantuz/recordbox";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// `cuDriverGetVersion` for CUDA 12.9, which the CUDA 12 download's kernels target.
pub const CUDA_DRIVER_MIN: i32 = 12090;
/// The oldest NVIDIA architecture the CUDA 12 download has kernels for (Pascal, SM 6.1).
pub const CUDA_SM_MIN: (i32, i32) = (6, 1);
/// Runtime libraries the Windows CUDA 12 executable imports, from the CUDA Toolkit 12.9.
#[cfg(windows)]
pub const CUDA_RUNTIME: [&str; 5] = [
    "cudart64_12.dll",
    "cublas64_12.dll",
    "cublasLt64_12.dll",
    "curand64_10.dll",
    "nvrtc64_120_0.dll",
];
#[cfg(not(windows))]
#[allow(dead_code)] // Named in Linux messages only.
pub const CUDA_RUNTIME: [&str; 5] = [
    "libcudart.so.12",
    "libcublas.so.12",
    "libcublasLt.so.12",
    "libcurand.so.10",
    "libnvrtc.so.12",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {
    WindowsX64,
    WindowsX64Cuda12,
    WindowsArm64,
    LinuxX64,
    LinuxX64Cuda12,
    MacosArm64,
    MacosX64,
    /// A build from source for another target.
    Other,
}

impl Package {
    pub const fn current() -> Self {
        if cfg!(all(windows, target_arch = "x86_64", feature = "cuda12")) {
            Self::WindowsX64Cuda12
        } else if cfg!(all(windows, target_arch = "x86_64")) {
            Self::WindowsX64
        } else if cfg!(all(windows, target_arch = "aarch64")) {
            Self::WindowsArm64
        } else if cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "cuda12"
        )) {
            Self::LinuxX64Cuda12
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Self::LinuxX64
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Self::MacosArm64
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            Self::MacosX64
        } else {
            Self::Other
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WindowsX64 => "Windows x64",
            Self::WindowsX64Cuda12 => "Windows x64 CUDA 12",
            Self::WindowsArm64 => "Windows Arm64",
            Self::LinuxX64 => "Linux x64",
            Self::LinuxX64Cuda12 => "Linux x64 CUDA 12",
            Self::MacosArm64 => "macOS Apple silicon",
            Self::MacosX64 => "macOS Intel",
            Self::Other => "a build from source",
        }
    }

    fn suffix(self) -> Option<&'static str> {
        Some(match self {
            Self::WindowsX64 => "windows-x86_64.zip",
            Self::WindowsX64Cuda12 => "windows-x86_64-cuda12.zip",
            Self::WindowsArm64 => "windows-arm64.zip",
            Self::LinuxX64 => "linux-x86_64.tar.gz",
            Self::LinuxX64Cuda12 => "linux-x86_64-cuda12.tar.gz",
            Self::MacosArm64 => "macos-arm64.zip",
            Self::MacosX64 => "macos-x86_64.zip",
            Self::Other => return None,
        })
    }

    /// The release asset name, for example `Recordbox-0.10.0-windows-x86_64-cuda12.zip`.
    pub fn asset(self) -> Option<String> {
        self.suffix()
            .map(|suffix| format!("Recordbox-{VERSION}-{suffix}"))
    }

    /// The release page of this version, where the asset and `SHA256SUMS` are listed.
    pub fn release_page() -> String {
        format!("{REPOSITORY}/releases/tag/v{VERSION}")
    }

    fn key(self) -> &'static str {
        self.suffix().unwrap_or("other")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Qualcomm,
    Microsoft,
    Other,
}

impl Vendor {
    pub fn from_pci(id: u32) -> Self {
        match id {
            0x10de => Self::Nvidia,
            0x1002 | 0x1022 => Self::Amd,
            0x8086 => Self::Intel,
            0x5143 | 0x4d4f4351 => Self::Qualcomm,
            0x1414 => Self::Microsoft,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub vendor: Vendor,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CudaDevice {
    pub name: String,
    pub sm: (i32, i32),
    pub mib: u64,
}

/// What the NVIDIA driver reports. `None` in [`Facts::nvidia`] means no driver library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Nvidia {
    /// `cuDriverGetVersion`, for example 12090 for CUDA 12.9. Zero if it could not be read.
    pub driver_cuda: i32,
    pub devices: Vec<CudaDevice>,
    /// Why the driver could not list devices, if it could not.
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The processor is Arm64 while this executable is x64 (it runs under emulation).
    pub emulated_on_arm64: bool,
    pub adapters: Vec<Adapter>,
    pub nvidia: Option<Nvidia>,
    /// CUDA 12.9 runtime libraries that were not found. Empty if all were found or not checked.
    pub cuda_runtime_missing: Vec<&'static str>,
    pub cuda_runtime_checked: bool,
    /// The Windows build number, for example 26100 for Windows 11 24H2.
    pub windows_build: Option<u32>,
    /// This download includes the Windows ML runtime. The advice does not query its
    /// provider catalog or check which provider is installed or selected.
    pub windows_ml: bool,
    /// Only the result of the path check belongs in diagnostics, never the personal path.
    pub translocated: bool,
}

/// Windows 11 24H2, the first build with the Windows ML execution-provider catalog.
pub const WINDOWS_ML_BUILD: u32 = 26100;
/// NVIDIA's TensorRT for RTX provider runs on Ampere and newer (SM 8.0).
pub const TENSORRT_RTX_SM_MIN: (i32, i32) = (8, 0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// This download is the right one.
    Keep,
    CheckMacLocation,
    /// Another download fits better.
    Switch(Package),
    /// This CUDA download needs the CUDA Toolkit 12.9 runtime, or the other download.
    InstallCudaRuntime,
    /// This CUDA download needs a newer NVIDIA driver, or the other download.
    UpdateNvidiaDriver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub current: Package,
    pub action: Action,
    /// The download to use instead, when the action is not a plain switch.
    pub alternative: Option<Package>,
    /// One sentence for the notice title area.
    pub headline: String,
    /// Why, as complete sentences.
    pub reasons: Vec<String>,
    /// Facts about this computer that support the advice, for Preferences and the log.
    pub findings: Vec<String>,
    /// The download cannot use the feature it exists for (a CUDA download without CUDA).
    pub urgent: bool,
}

impl Advice {
    /// Shown once per version and advice until dismissed.
    pub fn key(&self) -> String {
        let action = match &self.action {
            Action::Keep => "keep".to_owned(),
            Action::CheckMacLocation => "mac-translocation".to_owned(),
            Action::Switch(to) => format!("switch:{}", to.key()),
            Action::InstallCudaRuntime => "cuda-runtime".to_owned(),
            Action::UpdateNvidiaDriver => "nvidia-driver".to_owned(),
        };
        format!("{VERSION}|{}|{action}", self.current.key())
    }

    pub fn needs_attention(&self) -> bool {
        self.action != Action::Keep
    }

    /// The download the notice links to, if any.
    pub fn target(&self) -> Option<Package> {
        match self.action {
            Action::Switch(to) => Some(to),
            _ => self.alternative,
        }
    }

    pub fn report(&self) -> String {
        let mut out = format!(
            "Download: Recordbox {VERSION} for {}\n",
            self.current.label()
        );
        match &self.action {
            Action::Keep => out.push_str("Recommendation: keep this download.\n"),
            Action::CheckMacLocation => out.push_str("Recommendation: check the running app's location.\n"),
            Action::Switch(to) => out.push_str(&format!("Recommendation: use the {} download ({}).\n", to.label(), to.asset().unwrap_or_default())),
            Action::InstallCudaRuntime => out.push_str("Recommendation: install the CUDA Toolkit 12.9 runtime libraries.\n"),
            Action::UpdateNvidiaDriver => out.push_str("Recommendation: update the NVIDIA driver to one with CUDA 12.9 support (R575 or newer).\n"),
        }
        if let Some(other) = self.alternative {
            out.push_str(&format!(
                "Or use the {} download ({}).\n",
                other.label(),
                other.asset().unwrap_or_default()
            ));
        }
        out.push_str(&self.headline);
        out.push('\n');
        for line in self.reasons.iter().chain(&self.findings) {
            out.push_str("- ");
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&format!("Downloads: {}\n", Package::release_page()));
        out
    }
}

fn sm(device: &CudaDevice) -> String {
    format!("SM {}.{}", device.sm.0, device.sm.1)
}

fn cuda_version(driver: i32) -> String {
    format!("{}.{}", driver / 1000, driver % 1000 / 10)
}

/// The best GPU the CUDA download can use: highest compute capability, then memory.
fn capable(nvidia: &Nvidia) -> Option<&CudaDevice> {
    nvidia
        .devices
        .iter()
        .filter(|d| d.sm >= CUDA_SM_MIN)
        .max_by_key(|d| (d.sm, d.mib))
}

const SPEED_EXAMPLE: &str = "For comparison, an RTX A2000 Laptop GPU separated a 47 s track in 6.8 s with CUDA, against 93 s on the CPU.";
const WINDOWS_STEMS_STATUS: &str = "Check provider and device status in Preferences → Extensions → STEMS or run --stems-device. The package check only reports hardware and software requirements.";

/// Decide from the facts. Pure, so every case can be tested on any platform.
pub fn advise(current: Package, facts: &Facts) -> Advice {
    if matches!(current, Package::MacosArm64 | Package::MacosX64) && facts.translocated {
        return Advice {
            current,
            action: Action::CheckMacLocation,
            alternative: None,
            headline: "macOS started Recordbox from a temporary location.".into(),
            reasons: vec![
                "The app's path can change between launches. Your library stays in its usual data folder.".into(),
                "After playback, quit Recordbox and open your verified copy from Applications. If this message returns, include the package report in a support request.".into(),
            ],
            findings: vec!["App Translocation detected for the running executable.".into()],
            urgent: false,
        };
    }
    let mut findings = Vec::new();
    if facts.emulated_on_arm64 {
        findings
            .push("The processor is Arm64; this x64 executable runs under emulation.".to_owned());
    }
    for adapter in &facts.adapters {
        findings.push(format!("Graphics: {}", adapter.name));
    }
    match &facts.nvidia {
        None => findings.push("NVIDIA driver: not found.".to_owned()),
        Some(n) => {
            if n.driver_cuda > 0 {
                findings.push(format!(
                    "NVIDIA driver: supports CUDA {}.",
                    cuda_version(n.driver_cuda)
                ));
            }
            for d in &n.devices {
                findings.push(format!(
                    "CUDA device: {} · {} · {} MiB",
                    d.name,
                    sm(d),
                    d.mib
                ));
            }
            if let Some(error) = &n.error {
                findings.push(format!("NVIDIA driver: {error}"));
            }
        }
    }
    if let Some(build) = facts.windows_build {
        findings.push(format!("Windows build {build}."));
    }
    if facts.cuda_runtime_checked {
        if facts.cuda_runtime_missing.is_empty() {
            findings.push("CUDA 12.9 runtime libraries: found.".to_owned());
        } else {
            findings.push(format!(
                "CUDA 12.9 runtime libraries missing: {}.",
                facts.cuda_runtime_missing.join(", ")
            ));
        }
    }
    let keep = |headline: String, findings: Vec<String>| Advice {
        current,
        action: Action::Keep,
        alternative: None,
        headline,
        reasons: Vec::new(),
        findings,
        urgent: false,
    };
    let windows_stems_advice = |headline, findings| Advice {
        reasons: vec![WINDOWS_STEMS_STATUS.into()],
        ..keep(headline, findings)
    };
    let nvidia = facts.nvidia.as_ref();
    let best = nvidia.and_then(capable);
    let driver_ok = nvidia.is_some_and(|n| n.driver_cuda >= CUDA_DRIVER_MIN);
    let old_gpu = nvidia
        .and_then(|n| n.devices.iter().max_by_key(|d| d.sm))
        .filter(|_| best.is_none());
    let runtime_note = || {
        (!facts.cuda_runtime_missing.is_empty()).then(|| format!(
        "The CUDA 12 download also needs NVIDIA's CUDA Toolkit 12.9 runtime libraries, which this PC does not have yet ({}). Install CUDA Toolkit 12.9 Update 1 with Custom setup and leave its display driver unticked.",
        facts.cuda_runtime_missing.join(", ")))
    };

    match current {
        Package::WindowsX64 | Package::WindowsX64Cuda12 if facts.emulated_on_arm64 => Advice {
            current,
            action: Action::Switch(Package::WindowsArm64),
            alternative: None,
            headline: "This PC has an Arm64 processor. Use the Windows Arm64 download.".into(),
            reasons: vec![
                "The x64 download runs under emulation here, which costs processor time during playback, analysis and stem separation.".into(),
                "The Windows Arm64 download runs natively, with the same library, playback and controller features. ASIO and GPU stem separation are x64 only.".into(),
            ],
            findings,
            urgent: false,
        },
        Package::WindowsX64 => match (best, driver_ok) {
            (Some(gpu), _) if facts.windows_ml && gpu.sm >= TENSORRT_RTX_SM_MIN && facts.windows_build.is_some_and(|b| b >= WINDOWS_ML_BUILD) => windows_stems_advice(format!(
                "{} ({}) meets the GPU generation and Windows version requirements to try NVIDIA's TensorRT for RTX provider. The CUDA 12 download is an alternative that needs the CUDA Toolkit 12.9 runtime.", gpu.name, sm(gpu)), findings),
            (Some(gpu), true) => {
                let mut reasons = vec![
                    format!("{} ({}) can separate stems with NVIDIA CUDA in the CUDA 12 download. {}", gpu.name, sm(gpu), if !facts.windows_ml {
                        "This download does not include Windows ML.".to_owned()
                    } else if gpu.sm < TENSORRT_RTX_SM_MIN {
                        format!("NVIDIA's TensorRT for RTX provider needs SM {}.{} or newer.", TENSORRT_RTX_SM_MIN.0, TENSORRT_RTX_SM_MIN.1)
                    } else {
                        "The Windows ML provider catalog needs Windows 11 24H2 or later.".to_owned()
                    }),
                    WINDOWS_STEMS_STATUS.into(),
                    SPEED_EXAMPLE.to_owned(),
                    "Both downloads have the same library, playback, ASIO and controller features.".into(),
                ];
                reasons.extend(runtime_note());
                Advice {
                    current, action: Action::Switch(Package::WindowsX64Cuda12), alternative: None,
                    headline: format!("Faster stem separation on {}: use the Windows x64 CUDA 12 download.", gpu.name),
                    reasons, findings, urgent: false,
                }
            }
            (Some(gpu), false) => keep(format!(
                "{} could use the CUDA 12 download after an NVIDIA driver update (CUDA 12.9, R575 or newer). Until then this download is the right one.", gpu.name), findings),
            (None, _) if old_gpu.is_some() => {
                let gpu = old_gpu.unwrap();
                keep(format!("{} is {}; the CUDA 12 download needs SM {}.{} or newer, so this download is the right one.", gpu.name, sm(gpu), CUDA_SM_MIN.0, CUDA_SM_MIN.1), findings)
            }
            _ if facts.adapters.iter().any(|a| a.vendor == Vendor::Amd) =>
                windows_stems_advice("AMD Radeon graphics detected. A compatible Radeon and driver can use DirectML in the standard Windows download.".into(), findings),
            _ if facts.windows_ml && facts.adapters.iter().any(|a| a.vendor == Vendor::Intel) && facts.windows_build.is_some_and(|b| b >= WINDOWS_ML_BUILD) =>
                windows_stems_advice("Intel graphics detected. A compatible adapter may use OpenVINO through Windows ML.".into(), findings),
            _ => keep("This download is the right one for this PC.".into(), findings),
        },
        Package::WindowsX64Cuda12 => {
            let other = Some(Package::WindowsX64);
            let names = facts.adapters.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            let seen = if names.is_empty() { String::new() } else { format!(" This PC reports: {names}.") };
            let same = "The Windows x64 download has the same library, playback, ASIO and controller features. It supports Windows ML on compatible hardware with Windows 11 24H2 or later, DirectML on compatible AMD Radeon graphics and CPU separation.";
            match (nvidia, best) {
                (None, _) => Advice {
                    current, action: Action::Switch(Package::WindowsX64), alternative: None,
                    headline: "No NVIDIA driver was found. Use the Windows x64 download.".into(),
                    reasons: vec![format!("The CUDA 12 download separates stems on NVIDIA GPUs only, and needs NVIDIA's driver.{seen}"), same.into()],
                    findings, urgent: true,
                },
                (Some(n), None) if n.devices.is_empty() => Advice {
                    current, action: Action::Switch(Package::WindowsX64), alternative: None,
                    headline: "The NVIDIA driver reports no usable GPU. Use the Windows x64 download.".into(),
                    reasons: vec![format!("The CUDA 12 download separates stems on NVIDIA GPUs only.{seen}"), same.into()],
                    findings, urgent: true,
                },
                (Some(_), None) => {
                    let gpu = old_gpu.expect("devices without a capable one");
                    Advice {
                        current, action: Action::Switch(Package::WindowsX64), alternative: None,
                        headline: format!("{} is too old for the CUDA 12 download. Use the Windows x64 download.", gpu.name),
                        reasons: vec![
                            format!("{} is {}. The CUDA 12 download has kernels for SM {}.{} (GeForce 10 series, Quadro P series) and newer.", gpu.name, sm(gpu), CUDA_SM_MIN.0, CUDA_SM_MIN.1),
                            same.into(),
                        ],
                        findings, urgent: true,
                    }
                }
                (Some(n), Some(gpu)) if n.driver_cuda < CUDA_DRIVER_MIN => Advice {
                    current, action: Action::UpdateNvidiaDriver, alternative: other,
                    headline: format!("Update the NVIDIA driver to use CUDA on {}.", gpu.name),
                    reasons: vec![
                        format!("The installed driver supports CUDA {}. This download needs a driver with CUDA 12.9 support (R575 or newer), from NVIDIA or your PC maker.", cuda_version(n.driver_cuda)),
                        "Until then stems separate on the CPU. The Windows x64 download needs no NVIDIA driver update.".into(),
                    ],
                    findings, urgent: true,
                },
                (Some(_), Some(gpu)) if !facts.cuda_runtime_missing.is_empty() => Advice {
                    current, action: Action::InstallCudaRuntime, alternative: other,
                    headline: format!("Install the CUDA 12.9 runtime to separate stems on {}.", gpu.name),
                    reasons: vec![
                        format!("This download uses NVIDIA's CUDA Toolkit 12.9 runtime libraries, and these are missing: {}.", facts.cuda_runtime_missing.join(", ")),
                        "Install CUDA Toolkit 12.9 Update 1. Choose Custom setup and leave its display driver unticked, so the installer keeps your current NVIDIA driver. Then put the toolkit's bin folder on PATH and restart recordbox.".into(),
                        "Until then stems separate on the CPU. The Windows x64 download needs none of this.".into(),
                    ],
                    findings, urgent: true,
                },
                (Some(_), Some(gpu)) => windows_stems_advice(format!("{} ({}) meets the GPU generation and driver requirements for the CUDA 12 download.", gpu.name, sm(gpu)), findings),
            }
        }
        Package::LinuxX64 => match (best, driver_ok) {
            (Some(gpu), true) => {
                let mut reasons = vec![
                    format!("{} ({}) can separate stems with NVIDIA CUDA in the Linux x64 CUDA 12 download.", gpu.name, sm(gpu)),
                    SPEED_EXAMPLE.to_owned(),
                ];
                reasons.push("The CUDA 12 download needs the CUDA 12.9 runtime libraries (cuBLAS, cuRAND, NVRTC, CUDA runtime) registered with the loader.".into());
                Advice {
                    current, action: Action::Switch(Package::LinuxX64Cuda12), alternative: None,
                    headline: format!("Faster stem separation on {}: use the Linux x64 CUDA 12 download.", gpu.name),
                    reasons, findings, urgent: false,
                }
            }
            _ => keep("This download is the right one for this computer.".into(), findings),
        },
        Package::LinuxX64Cuda12 if best.is_none() => Advice {
            current, action: Action::Switch(Package::LinuxX64), alternative: None,
            headline: "No NVIDIA GPU this download can use was found. Use the Linux x64 download.".into(),
            reasons: vec![
                format!("The CUDA 12 download separates stems on NVIDIA GPUs with SM {}.{} or newer.", CUDA_SM_MIN.0, CUDA_SM_MIN.1),
                "The Linux x64 download has the same features and separates stems with Vulkan or on the CPU.".into(),
            ],
            findings, urgent: true,
        },
        _ => keep("This download is the right one for this computer.".into(), findings),
    }
}

// ------------------------------------------------------------------ gathering facts

static ADVICE: OnceLock<Advice> = OnceLock::new();

/// The advice, once [`start`] has finished.
pub fn advice() -> Option<&'static Advice> {
    ADVICE.get()
}

/// Inspect this computer on a background thread. `probe_nvidia` false skips loading the NVIDIA
/// driver library in downloads that do not need it (for example after the notice was dismissed).
pub fn start(probe_nvidia: bool) {
    if ADVICE.get().is_some() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("rb-package-check".into())
        .spawn(move || {
            let advice = assess(probe_nvidia);
            crate::applog::info(format!(
                "package check: {}",
                advice.report().replace('\n', " | ")
            ));
            let _ = ADVICE.set(advice);
        });
}

/// Inspect this computer now (for `--package-check`).
pub fn assess(probe_nvidia: bool) -> Advice {
    advise(Package::current(), &facts(probe_nvidia))
}

fn is_translocated(exe: &std::path::Path) -> bool {
    // Match the mount structure, even if the user has renamed the app bundle.
    exe.ancestors().any(|dir| {
        dir.file_name().is_some_and(|n| n == "d")
            && dir
                .parent()
                .and_then(std::path::Path::parent)
                .and_then(std::path::Path::file_name)
                .is_some_and(|n| n == "AppTranslocation")
    })
}

fn facts(probe_nvidia: bool) -> Facts {
    let adapters = adapters();
    let current = Package::current();
    let cuda_download = matches!(current, Package::WindowsX64Cuda12 | Package::LinuxX64Cuda12);
    // Load the NVIDIA driver only where its answer can change the advice: in the CUDA download,
    // or where the OS lists an NVIDIA adapter (or cannot list adapters at all).
    let worth =
        cuda_download || adapters.is_empty() || adapters.iter().any(|a| a.vendor == Vendor::Nvidia);
    let nvidia = if (probe_nvidia || cuda_download) && worth {
        nvidia()
    } else {
        None
    };
    let check_runtime = nvidia.is_some() && cfg!(windows);
    let cuda_runtime_missing = if check_runtime {
        missing_runtime()
    } else {
        Vec::new()
    };
    let translocated =
        cfg!(target_os = "macos") && std::env::current_exe().is_ok_and(|exe| is_translocated(&exe));
    Facts {
        emulated_on_arm64: emulated_on_arm64(),
        adapters,
        nvidia,
        cuda_runtime_missing,
        cuda_runtime_checked: check_runtime,
        translocated,
        windows_build: windows_build(),
        windows_ml: cfg!(all(windows, feature = "winml")),
    }
}

#[cfg(windows)]
pub(crate) fn windows_build() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let value = wide("CurrentBuildNumber");
    let mut buffer = [0u16; 32];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: NUL-terminated names and a buffer whose size in bytes is passed in.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end]).trim().parse().ok()
}

#[cfg(not(windows))]
pub(crate) fn windows_build() -> Option<u32> {
    None
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn emulated_on_arm64() -> bool {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // IsWow64Process2 arrived in Windows 10 1709. Look it up at run time, so a static import
    // never stops recordbox from starting on an older Windows 10.
    type IsWow64Process2 = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> i32;
    let kernel32 = wide("kernel32.dll");
    // SAFETY: kernel32 is always loaded; the export has the signature above where it exists.
    unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        if module.is_null() {
            return false;
        }
        let Some(function) = GetProcAddress(module, c"IsWow64Process2".as_ptr().cast()) else {
            return false;
        };
        let function: IsWow64Process2 = std::mem::transmute(function);
        let (mut process, mut native) = (0u16, 0u16);
        function(GetCurrentProcess(), &mut process, &mut native) != 0
            && native == IMAGE_FILE_MACHINE_ARM64
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn emulated_on_arm64() -> bool {
    false
}

#[cfg(all(windows, any(feature = "directml", feature = "cuda12")))]
fn adapters() -> Vec<Adapter> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..16 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let adapter: IDXGIAdapter1 = adapter;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end])
            .trim()
            .to_owned();
        let adapter = Adapter {
            vendor: Vendor::from_pci(desc.VendorId),
            name,
        };
        if !out.contains(&adapter) {
            out.push(adapter);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    let Ok(devices) = std::fs::read_dir("/sys/bus/pci/devices") else {
        return out;
    };
    for device in devices.flatten() {
        let path = device.path();
        let attr = |name: &str| {
            std::fs::read_to_string(path.join(name))
                .ok()
                .map(|s| s.trim().to_owned())
        };
        if !attr("class").is_some_and(|c| c.starts_with("0x03")) {
            continue;
        }
        let Some(vendor) =
            attr("vendor").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
        else {
            continue;
        };
        let device_id = attr("device").unwrap_or_default();
        let vendor = Vendor::from_pci(vendor);
        let brand = match vendor {
            Vendor::Nvidia => "NVIDIA",
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            _ => "GPU",
        };
        out.push(Adapter {
            vendor,
            name: format!("{brand} PCI device {device_id}"),
        });
    }
    out
}

#[cfg(not(any(
    target_os = "linux",
    all(windows, any(feature = "directml", feature = "cuda12"))
)))]
fn adapters() -> Vec<Adapter> {
    Vec::new()
}

/// CUDA driver API entry points read with the platform's symbol loader.
struct DriverApi {
    init: unsafe extern "system" fn(u32) -> i32,
    driver_version: unsafe extern "system" fn(*mut i32) -> i32,
    device_count: unsafe extern "system" fn(*mut i32) -> i32,
    device_get: unsafe extern "system" fn(*mut i32, i32) -> i32,
    device_name: unsafe extern "system" fn(*mut std::ffi::c_char, i32, i32) -> i32,
    device_attribute: unsafe extern "system" fn(*mut i32, i32, i32) -> i32,
    total_mem: unsafe extern "system" fn(*mut usize, i32) -> i32,
}

const CU_ATTRIBUTE_SM_MAJOR: i32 = 75;
const CU_ATTRIBUTE_SM_MINOR: i32 = 76;

impl DriverApi {
    /// # Safety
    /// `symbol` must return the address of the named CUDA driver API function or null.
    unsafe fn load(symbol: impl Fn(&std::ffi::CStr) -> *const std::ffi::c_void) -> Option<Self> {
        macro_rules! sym {
            ($name:literal) => {{
                let address = symbol($name);
                if address.is_null() {
                    return None;
                }
                std::mem::transmute::<*const std::ffi::c_void, _>(address)
            }};
        }
        Some(Self {
            init: sym!(c"cuInit"),
            driver_version: sym!(c"cuDriverGetVersion"),
            device_count: sym!(c"cuDeviceGetCount"),
            device_get: sym!(c"cuDeviceGet"),
            device_name: sym!(c"cuDeviceGetName"),
            device_attribute: sym!(c"cuDeviceGetAttribute"),
            total_mem: sym!(c"cuDeviceTotalMem_v2"),
        })
    }

    fn inspect(&self) -> Nvidia {
        let mut out = Nvidia::default();
        // SAFETY: each call passes valid out-pointers, as the CUDA driver API documents.
        unsafe {
            let mut version = 0;
            if (self.driver_version)(&mut version) == 0 {
                out.driver_cuda = version;
            }
            let status = (self.init)(0);
            if status != 0 {
                out.error = Some(format!("cuInit returned error {status}"));
                return out;
            }
            let mut count = 0;
            if (self.device_count)(&mut count) != 0 {
                return out;
            }
            for ordinal in 0..count.clamp(0, 16) {
                let mut device = 0;
                if (self.device_get)(&mut device, ordinal) != 0 {
                    continue;
                }
                let mut name = [0 as std::ffi::c_char; 256];
                let name = if (self.device_name)(name.as_mut_ptr(), name.len() as i32, device) == 0
                {
                    std::ffi::CStr::from_ptr(name.as_ptr())
                        .to_string_lossy()
                        .trim()
                        .to_owned()
                } else {
                    format!("NVIDIA GPU {ordinal}")
                };
                let (mut major, mut minor, mut bytes) = (0, 0, 0usize);
                (self.device_attribute)(&mut major, CU_ATTRIBUTE_SM_MAJOR, device);
                (self.device_attribute)(&mut minor, CU_ATTRIBUTE_SM_MINOR, device);
                (self.total_mem)(&mut bytes, device);
                out.devices.push(CudaDevice {
                    name,
                    sm: (major, minor),
                    mib: (bytes / (1024 * 1024)) as u64,
                });
            }
        }
        out
    }
}

#[cfg(windows)]
fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Load a library by name with the standard search order, as the delay-load helper does.
#[cfg(windows)]
fn load_library(name: &str) -> windows_sys::Win32::Foundation::HMODULE {
    let name = wide(name);
    // SAFETY: a NUL-terminated wide string. A loaded module stays loaded for the process.
    unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(name.as_ptr()) }
}

#[cfg(windows)]
fn nvidia() -> Option<Nvidia> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    static NVIDIA: OnceLock<Option<Nvidia>> = OnceLock::new();
    NVIDIA
        .get_or_init(|| {
            let module = load_library("nvcuda.dll");
            if module.is_null() {
                return None;
            }
            // SAFETY: GetProcAddress returns the export or null for this loaded module.
            let api = unsafe {
                DriverApi::load(|name| {
                    GetProcAddress(module, name.as_ptr().cast())
                        .map_or(std::ptr::null(), |f| f as *const std::ffi::c_void)
                })
            };
            Some(match api {
                Some(api) => api.inspect(),
                None => Nvidia {
                    error: Some(
                        "nvcuda.dll lacks CUDA driver API entry points; update the NVIDIA driver"
                            .into(),
                    ),
                    ..Default::default()
                },
            })
        })
        .clone()
}

#[cfg(target_os = "linux")]
fn nvidia() -> Option<Nvidia> {
    static NVIDIA: OnceLock<Option<Nvidia>> = OnceLock::new();
    NVIDIA
        .get_or_init(|| {
            // SAFETY: dlopen and dlsym with NUL-terminated names; the handle is kept for the process.
            unsafe {
                let handle =
                    libc::dlopen(c"libcuda.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if handle.is_null() {
                    return None;
                }
                Some(
                    match DriverApi::load(|name| {
                        libc::dlsym(handle, name.as_ptr()) as *const std::ffi::c_void
                    }) {
                        Some(api) => api.inspect(),
                        None => Nvidia {
                            error: Some("libcuda.so.1 lacks CUDA driver API entry points".into()),
                            ..Default::default()
                        },
                    },
                )
            }
        })
        .clone()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn nvidia() -> Option<Nvidia> {
    None
}

/// Runtime libraries not found where Windows would look for them. Checks file presence only,
/// so it does not map the large cuBLAS libraries into a download that does not use them.
#[cfg(windows)]
fn missing_runtime() -> Vec<&'static str> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
    {
        dirs.push(dir);
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        let root = std::path::PathBuf::from(root);
        dirs.push(root.join("System32"));
        dirs.push(root);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    CUDA_RUNTIME
        .iter()
        .copied()
        .filter(|name| !dirs.iter().any(|dir| dir.join(name).is_file()))
        .collect()
}

#[cfg(not(windows))]
fn missing_runtime() -> Vec<&'static str> {
    Vec::new()
}

/// Whether this CUDA download may call into CUDA. On Windows the CUDA libraries are
/// delay-loaded, and a missing library or entry point would end the process on first use,
/// so this loads the driver and every runtime library first and checks the driver version.
/// The error explains what to install or which download to use.
pub fn cuda_ready() -> Result<(), String> {
    static READY: OnceLock<Result<(), String>> = OnceLock::new();
    READY.get_or_init(check_cuda).clone()
}

#[cfg(windows)]
fn check_cuda() -> Result<(), String> {
    let standard = Package::WindowsX64.asset().unwrap_or_default();
    let Some(nvidia) = nvidia() else {
        return Err(format!("No NVIDIA driver (nvcuda.dll) was found. This CUDA 12 download needs an NVIDIA GPU; {standard} has the same features"));
    };
    if nvidia.driver_cuda < CUDA_DRIVER_MIN {
        return Err(format!("The NVIDIA driver supports CUDA {}; this download needs a driver with CUDA 12.9 support (R575 or newer)", cuda_version(nvidia.driver_cuda)));
    }
    let missing: Vec<_> = CUDA_RUNTIME
        .iter()
        .copied()
        .filter(|name| load_library(name).is_null())
        .collect();
    if !missing.is_empty() {
        return Err(format!("CUDA Toolkit 12.9 runtime libraries missing: {}. Install CUDA Toolkit 12.9 Update 1 (Custom setup, display driver unticked) and put its bin folder on PATH, or use {standard}", missing.join(", ")));
    }
    Ok(())
}

#[cfg(not(windows))]
fn check_cuda() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(name: &str, sm: (i32, i32)) -> CudaDevice {
        CudaDevice {
            name: name.into(),
            sm,
            mib: 4096,
        }
    }
    fn nvidia(driver: i32, devices: Vec<CudaDevice>) -> Option<Nvidia> {
        Some(Nvidia {
            driver_cuda: driver,
            devices,
            error: None,
        })
    }
    fn adapter(vendor: Vendor, name: &str) -> Adapter {
        Adapter {
            vendor,
            name: name.into(),
        }
    }

    #[test]
    fn mac_translocation_advises_on_the_live_path_without_disclosing_it() {
        let path = std::path::Path::new("/private/var/folders/private-id/T/AppTranslocation/abc/d/Recordbox.app/Contents/MacOS/recordbox");
        let facts = Facts {
            translocated: is_translocated(path),
            ..Default::default()
        };
        for mac in [Package::MacosArm64, Package::MacosX64] {
            let warning = advise(mac, &facts);
            assert!(warning.needs_attention());
            assert_eq!(warning.target(), None);
            assert!(warning.report().contains("App Translocation detected"));
            assert!(!warning.report().contains("private-id"));
            let normal = advise(mac, &Facts::default());
            assert!(!normal.needs_attention());
            assert_ne!(normal.key(), warning.key());
        }
        assert!(!is_translocated(std::path::Path::new(
            "/Applications/Recordbox.app/Contents/MacOS/recordbox"
        )));
        assert!(!is_translocated(std::path::Path::new(
            "/Users/DJ/AppTranslocation/Recordbox.app/Contents/MacOS/recordbox"
        )));
        assert!(!advise(Package::LinuxX64, &facts).needs_attention());
    }

    #[test]
    fn standard_windows_download_points_capable_nvidia_gpus_to_cuda() {
        let facts = Facts {
            adapters: vec![adapter(Vendor::Nvidia, "NVIDIA RTX A2000 Laptop GPU")],
            nvidia: nvidia(12090, vec![gpu("NVIDIA RTX A2000 Laptop GPU", (8, 6))]),
            cuda_runtime_checked: true,
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64, &facts);
        assert_eq!(advice.action, Action::Switch(Package::WindowsX64Cuda12));
        assert!(!advice.urgent && advice.needs_attention());
        assert!(advice.headline.contains("RTX A2000"));
        assert!(!advice
            .reasons
            .iter()
            .any(|r| r.contains("runtime libraries")));

        let missing = Facts {
            cuda_runtime_missing: vec!["cublas64_12.dll"],
            ..facts
        };
        let advice = advise(Package::WindowsX64, &missing);
        assert!(advice
            .reasons
            .iter()
            .any(|r| r.contains("cublas64_12.dll") && r.contains("Custom setup")));
    }

    #[test]
    fn windows_ml_keeps_ampere_and_newer_on_24h2_in_the_main_download() {
        let rtx = |build| Facts {
            windows_ml: true,
            windows_build: Some(build),
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce RTX 3060", (8, 6))]),
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64, &rtx(26100));
        assert_eq!(advice.action, Action::Keep);
        assert!(advice.headline.contains("TensorRT for RTX"));
        let older = advise(Package::WindowsX64, &rtx(22631));
        assert_eq!(older.action, Action::Switch(Package::WindowsX64Cuda12));
        assert!(older.reasons[0].contains("24H2"));
        let turing = Facts {
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce RTX 2070", (7, 5))]),
            ..rtx(26100)
        };
        let advice = advise(Package::WindowsX64, &turing);
        assert_eq!(advice.action, Action::Switch(Package::WindowsX64Cuda12));
        assert!(advice.reasons[0].contains("SM 8.0"));
        let intel = Facts {
            windows_ml: true,
            windows_build: Some(26100),
            adapters: vec![adapter(Vendor::Intel, "Intel(R) Arc(TM) Graphics")],
            ..Default::default()
        };
        assert!(advise(Package::WindowsX64, &intel)
            .headline
            .contains("OpenVINO"));
    }

    #[test]
    fn windows_ml_package_advice_reports_eligibility_without_selecting_a_provider() {
        let rtx = Facts {
            windows_ml: true,
            windows_build: Some(WINDOWS_ML_BUILD),
            nvidia: nvidia(12090, vec![gpu("NVIDIA RTX A2000 Laptop GPU", (8, 6))]),
            ..Default::default()
        };
        let radeon = Facts {
            nvidia: None,
            adapters: vec![adapter(Vendor::Amd, "AMD Radeon RX 7800 XT")],
            ..rtx.clone()
        };
        let arc = Facts {
            nvidia: None,
            adapters: vec![adapter(Vendor::Intel, "Intel Arc")],
            ..rtx.clone()
        };
        for (facts, eligibility) in [
            (&rtx, "to try NVIDIA's TensorRT for RTX provider"),
            (&radeon, "compatible Radeon and driver can use DirectML"),
            (&arc, "compatible adapter may use OpenVINO"),
        ] {
            let advice = advise(Package::WindowsX64, facts);
            assert_eq!(advice.action, Action::Keep);
            assert!(advice.headline.contains(eligibility), "{advice:?}");
            let report = advice.report();
            assert!(report.contains("Preferences → Extensions → STEMS"));
            assert!(report.contains("--stems-device"));
        }

        let old_nvidia_with_radeon = Facts {
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce RTX 2070", (7, 5))]),
            ..radeon
        };
        let advice = advise(Package::WindowsX64, &old_nvidia_with_radeon);
        assert_eq!(advice.action, Action::Switch(Package::WindowsX64Cuda12));
        assert!(advice.report().contains("SM 8.0"));
        assert!(!advice
            .report()
            .contains("this PC separates stems on the CPU"));
    }

    #[test]
    fn standard_windows_download_stays_for_old_gpus_old_drivers_and_radeons() {
        let old = Facts {
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce GTX 750", (5, 0))]),
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64, &old);
        assert_eq!(advice.action, Action::Keep);
        assert!(advice.headline.contains("SM 5.0"));
        let driver = Facts {
            nvidia: nvidia(12020, vec![gpu("Quadro P2000", (6, 1))]),
            ..Default::default()
        };
        assert_eq!(advise(Package::WindowsX64, &driver).action, Action::Keep);
        let radeon = Facts {
            adapters: vec![adapter(Vendor::Amd, "AMD Radeon RX 7800 XT")],
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64, &radeon);
        assert_eq!(advice.action, Action::Keep);
        assert!(advice.headline.contains("DirectML"));
    }

    #[test]
    fn cuda_download_without_a_usable_nvidia_gpu_points_to_the_standard_download() {
        let intel = Facts {
            adapters: vec![adapter(Vendor::Intel, "Intel(R) UHD Graphics")],
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64Cuda12, &intel);
        assert_eq!(advice.action, Action::Switch(Package::WindowsX64));
        assert!(advice.urgent);
        assert!(advice.reasons[0].contains("Intel(R) UHD Graphics"));

        let old = Facts {
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce GTX 750", (5, 0))]),
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64Cuda12, &old);
        assert_eq!(advice.action, Action::Switch(Package::WindowsX64));
        assert!(advice.reasons[0].contains("SM 5.0") && advice.reasons[0].contains("SM 6.1"));

        let none = Facts {
            nvidia: nvidia(12090, vec![]),
            ..Default::default()
        };
        assert_eq!(
            advise(Package::WindowsX64Cuda12, &none).action,
            Action::Switch(Package::WindowsX64)
        );
    }

    #[test]
    fn cuda_download_asks_for_a_driver_or_runtime_and_offers_the_standard_download() {
        let driver = Facts {
            nvidia: nvidia(12020, vec![gpu("Quadro P2000", (6, 1))]),
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64Cuda12, &driver);
        assert_eq!(advice.action, Action::UpdateNvidiaDriver);
        assert_eq!(advice.alternative, Some(Package::WindowsX64));
        assert!(advice.reasons[0].contains("CUDA 12.2"));

        let runtime = Facts {
            nvidia: nvidia(12090, vec![gpu("Quadro P2000", (6, 1))]),
            cuda_runtime_missing: vec!["cudart64_12.dll", "cublas64_12.dll"],
            cuda_runtime_checked: true,
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64Cuda12, &runtime);
        assert_eq!(advice.action, Action::InstallCudaRuntime);
        assert!(advice.urgent);
        assert_eq!(advice.target(), Some(Package::WindowsX64));

        let ready = Facts {
            cuda_runtime_missing: vec![],
            ..runtime
        };
        let advice = advise(Package::WindowsX64Cuda12, &ready);
        assert_eq!(advice.action, Action::Keep);
        assert!(!advice.needs_attention());
    }

    #[test]
    fn x64_downloads_on_arm64_point_to_the_native_download() {
        let facts = Facts {
            emulated_on_arm64: true,
            adapters: vec![adapter(
                Vendor::Qualcomm,
                "Snapdragon X Elite - X1E78100 - Qualcomm Adreno GPU",
            )],
            ..Default::default()
        };
        for current in [Package::WindowsX64, Package::WindowsX64Cuda12] {
            let advice = advise(current, &facts);
            assert_eq!(advice.action, Action::Switch(Package::WindowsArm64));
        }
        assert_eq!(advise(Package::WindowsArm64, &facts).action, Action::Keep);
    }

    #[test]
    fn the_best_gpu_wins_and_the_key_changes_with_the_advice() {
        let facts = Facts {
            nvidia: nvidia(
                12090,
                vec![
                    gpu("GeForce GTX 750", (5, 0)),
                    gpu("GeForce RTX 3060", (8, 6)),
                ],
            ),
            ..Default::default()
        };
        let advice = advise(Package::WindowsX64, &facts);
        assert!(advice.headline.contains("RTX 3060"));
        let other = advise(Package::WindowsX64, &Facts::default());
        assert_ne!(advice.key(), other.key());
        assert!(advice.key().starts_with(VERSION));
        assert!(advice.report().contains("windows-x86_64-cuda12.zip"));
    }

    #[test]
    fn linux_downloads_follow_the_nvidia_driver() {
        let facts = Facts {
            nvidia: nvidia(12090, vec![gpu("NVIDIA GeForce RTX 4070", (8, 9))]),
            ..Default::default()
        };
        assert_eq!(
            advise(Package::LinuxX64, &facts).action,
            Action::Switch(Package::LinuxX64Cuda12)
        );
        assert_eq!(advise(Package::LinuxX64Cuda12, &facts).action, Action::Keep);
        assert_eq!(
            advise(Package::LinuxX64Cuda12, &Facts::default()).action,
            Action::Switch(Package::LinuxX64)
        );
        assert_eq!(advise(Package::MacosArm64, &facts).action, Action::Keep);
    }

    #[test]
    fn asset_names_match_the_release_archives() {
        assert_eq!(
            Package::WindowsX64.asset().unwrap(),
            format!("Recordbox-{VERSION}-windows-x86_64.zip")
        );
        assert_eq!(
            Package::LinuxX64Cuda12.asset().unwrap(),
            format!("Recordbox-{VERSION}-linux-x86_64-cuda12.tar.gz")
        );
        assert!(Package::Other.asset().is_none());
        assert!(Package::release_page().ends_with(&format!("/releases/tag/v{VERSION}")));
    }
}
