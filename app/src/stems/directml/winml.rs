//! Windows ML (#86): the ONNX Runtime that ships with the Windows App SDK, plus the vendor
//! execution providers (AMD MIGraphX/VitisAI, NVIDIA TensorRT for RTX, Intel OpenVINO,
//! Qualcomm QNN) that Windows ML installs and keeps current. The HTDemucs network and its
//! passes are the DirectML build's; only the device each session runs on differs.
//!
//! The provider catalog is the flat C API in `WinMLEpCatalog.h`
//! (`Microsoft.Windows.AI.MachineLearning.dll`, NuGet `Microsoft.Windows.AI.MachineLearning`).
//! It is loaded at run time, so a machine without it (Windows 10, a stripped ZIP) falls back
//! to the classic DirectML path for Radeon adapters, then to the CPU.
use anyhow::{bail, ensure, Context, Result};
use ort::{memory::DeviceType, session::builder::SessionBuilder};
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

pub(super) const CATALOG_DLL: &str = "Microsoft.Windows.AI.MachineLearning.dll";
/// Runtime files the Windows ML ZIP carries beside recordbox.exe.
pub(in crate::stems) const RUNTIME_FILES: [&str; 3] =
    ["onnxruntime.dll", CATALOG_DLL, "DirectML.dll"];

// ---------------------------------------------------------------- WinMLEpCatalog.h
type Hresult = i32;
type Handle = *mut c_void;

// WinMLEpReadyState
const READY: i32 = 0;
const NOT_PRESENT: i32 = 2;
// WinMLEpCertification
const CERTIFIED: i32 = 1;

#[repr(C)]
struct EpInfo {
    name: *const c_char,
    version: *const c_char,
    package_family_name: *const c_char,
    library_path: *const c_char,
    package_root_path: *const c_char,
    ready_state: i32,
    certification: i32,
}

type EnumCallback =
    unsafe extern "system" fn(ep: Handle, info: *const EpInfo, context: *mut c_void) -> i32;
type CatalogCreate = unsafe extern "system" fn(catalog: *mut Handle) -> Hresult;
type CatalogRelease = unsafe extern "system" fn(catalog: Handle);
type CatalogEnum = unsafe extern "system" fn(
    catalog: Handle,
    callback: EnumCallback,
    context: *mut c_void,
) -> Hresult;
type EnsureReady = unsafe extern "system" fn(ep: Handle) -> Hresult;
type PathSize = unsafe extern "system" fn(ep: Handle, size: *mut usize) -> Hresult;
type PathGet = unsafe extern "system" fn(
    ep: Handle,
    size: usize,
    buffer: *mut c_char,
    used: *mut usize,
) -> Hresult;

fn check(hr: Hresult, what: &str) -> Result<()> {
    ensure!(hr >= 0, "{what} failed (HRESULT 0x{:08X})", hr as u32);
    Ok(())
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// The catalog stays loaded for the process: providers made ready through it remain in the
/// process's package graph, and registered libraries keep running from their packages.
struct Catalog {
    _module: HMODULE,
    handle: Handle,
    release: CatalogRelease,
    enumerate: CatalogEnum,
    ensure_ready: EnsureReady,
    path_size: PathSize,
    path: PathGet,
}

// SAFETY: the catalog and the provider handles it returns are only used while holding
// CATALOG's mutex, so one thread at a time; the handles are plain pointers into the DLL.
unsafe impl Send for Catalog {}

impl Drop for Catalog {
    fn drop(&mut self) {
        unsafe { (self.release)(self.handle) };
    }
}

impl Catalog {
    fn open(dir: &Path) -> Result<Self> {
        let path = dir.join(CATALOG_DLL);
        ensure!(path.is_file(), "{CATALOG_DLL} is not beside recordbox.exe");
        let wide: Vec<u16> = path.as_os_str().encode_wide_nul();
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        };
        ensure!(
            !module.is_null(),
            "Loading {CATALOG_DLL} failed: {}",
            std::io::Error::last_os_error()
        );
        let symbol = |name: &CStr| -> Result<unsafe extern "system" fn() -> isize> {
            unsafe { GetProcAddress(module, name.as_ptr().cast()) }
                .with_context(|| format!("{CATALOG_DLL} has no {}", name.to_string_lossy()))
        };
        let loaded = (|| -> Result<Self> {
            // SAFETY: the signatures follow WinMLEpCatalog.h (STDAPI = __stdcall, the x64 C ABI).
            unsafe {
                let create: CatalogCreate = std::mem::transmute(symbol(c"WinMLEpCatalogCreate")?);
                let mut handle = std::ptr::null_mut();
                check(create(&mut handle), "WinMLEpCatalogCreate")?;
                ensure!(
                    !handle.is_null(),
                    "WinMLEpCatalogCreate returned no catalog"
                );
                Ok(Self {
                    _module: module,
                    handle,
                    release: std::mem::transmute(symbol(c"WinMLEpCatalogRelease")?),
                    enumerate: std::mem::transmute(symbol(c"WinMLEpCatalogEnumProviders")?),
                    ensure_ready: std::mem::transmute(symbol(c"WinMLEpEnsureReady")?),
                    path_size: std::mem::transmute(symbol(c"WinMLEpGetLibraryPathSize")?),
                    path: std::mem::transmute(symbol(c"WinMLEpGetLibraryPath")?),
                })
            }
        })();
        if loaded.is_err() {
            unsafe { FreeLibrary(module) };
        }
        loaded
    }

    fn providers(&self) -> Result<Vec<Provider>> {
        unsafe extern "system" fn collect(
            ep: Handle,
            info: *const EpInfo,
            context: *mut c_void,
        ) -> i32 {
            // SAFETY: `context` is the Vec passed below; `info` is valid for this call only.
            let (list, info) = unsafe { (&mut *context.cast::<Vec<Provider>>(), &*info) };
            list.push(Provider {
                handle: ep,
                name: text(info.name),
                version: text(info.version),
                package_family: text(info.package_family_name),
                ready: info.ready_state == READY,
                present: info.ready_state != NOT_PRESENT,
                certified: info.certification == CERTIFIED,
            });
            1
        }
        let mut list: Vec<Provider> = Vec::new();
        check(
            unsafe { (self.enumerate)(self.handle, collect, std::ptr::from_mut(&mut list).cast()) },
            "WinMLEpCatalogEnumProviders",
        )?;
        Ok(list)
    }

    /// Install the provider's package, or add an installed one to this process. For a provider
    /// that is not installed this downloads it from Microsoft: callers ask the user first.
    fn ensure_ready(&self, provider: &Provider) -> Result<()> {
        check(
            unsafe { (self.ensure_ready)(provider.handle) },
            "WinMLEpEnsureReady",
        )
    }

    /// The library path of a provider that is ready (see `ensure_ready`).
    fn prepare(&self, provider: &Provider) -> Result<PathBuf> {
        if !provider.ready {
            self.ensure_ready(provider)?;
        }
        let mut size = 0usize;
        check(
            unsafe { (self.path_size)(provider.handle, &mut size) },
            "WinMLEpGetLibraryPathSize",
        )?;
        ensure!(size > 1, "{} reported an empty library path", provider.name);
        let mut buffer = vec![0u8; size];
        let mut used = 0usize;
        check(
            unsafe { (self.path)(provider.handle, size, buffer.as_mut_ptr().cast(), &mut used) },
            "WinMLEpGetLibraryPath",
        )?;
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        let path = PathBuf::from(
            String::from_utf8(buffer[..end].to_vec()).context("library path is not UTF-8")?,
        );
        ensure!(
            path.is_file(),
            "{} library not found at {}",
            provider.name,
            path.display()
        );
        Ok(path)
    }
}

trait WideNul {
    fn encode_wide_nul(&self) -> Vec<u16>;
}
impl WideNul for std::ffi::OsStr {
    fn encode_wide_nul(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(Some(0)).collect()
    }
}

struct Provider {
    handle: Handle,
    name: String,
    version: String,
    /// The MSIX package family the catalog would install it from.
    package_family: String,
    ready: bool,
    /// Installed on this computer (Ready or NotReady); NotPresent needs a download.
    present: bool,
    certified: bool,
}

impl Provider {
    fn label(&self) -> String {
        format!("{} {}", self.name, self.version).trim().to_owned()
    }

    /// The exact package a user approves: name, version and package family (#87).
    fn identity(&self) -> crate::stems::provider_downloads::Pending {
        crate::stems::provider_downloads::Pending {
            name: self.name.clone(),
            version: self.version.clone(),
            package_family: self.package_family.clone(),
        }
    }
}

// ---------------------------------------------------------------- device choice

/// PCI vendor ids.
pub(super) const AMD: u32 = 0x1002;
pub(super) const NVIDIA: u32 = 0x10DE;
pub(super) const INTEL: u32 = 0x8086;

/// The vendor whose hardware a catalog provider drives, and whether it targets NPUs only.
/// Unknown providers return None and are skipped (#87: only download what this PC can use).
fn provider_vendor(name: &str) -> Option<(u32, bool)> {
    let n = name.to_ascii_lowercase();
    if n.contains("migraphx") {
        Some((AMD, false))
    } else if n.contains("vitisai") {
        Some((AMD, true))
    } else if n.contains("nv") && n.contains("tensorrt") {
        Some((NVIDIA, false))
    } else if n.contains("openvino") {
        Some((INTEL, false))
    } else if n.contains("qnn") {
        // Qualcomm's provider serves the Hexagon NPU (and Adreno on Arm64, which recordbox
        // does not ship for).
        Some((0x5143, true))
    } else {
        None
    }
}

/// One DXGI adapter, as `EnumAdapters1` numbers it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Adapter {
    pub(super) number: u32,
    pub(super) vendor: u32,
    pub(super) device: u32,
    pub(super) dedicated_bytes: u64,
    pub(super) software: bool,
}

/// Integrated GPUs report little or no dedicated video memory (they borrow system RAM), so
/// more than 512 MiB marks a dedicated GPU. Used for Windows ML devices and classic Radeons.
pub(super) fn is_discrete(dedicated_bytes: u64) -> bool {
    dedicated_bytes > 512 << 20
}

impl Adapter {
    fn discrete(&self) -> bool {
        is_discrete(self.dedicated_bytes)
    }
}

/// `RECORDBOX_WINML_NPU`: NPUs are tried only when it is exactly "1" (as documented);
/// "0", empty or anything else leaves them off (#87).
pub(super) fn npu_opt_in(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// What the device check learned about this computer before asking Windows ML.
#[derive(Clone, Debug, Default)]
pub(super) struct Hardware {
    /// Every DXGI adapter, software ones included (they are never used).
    pub(super) adapters: Vec<Adapter>,
    /// Vendors whose GPUs must not be used (an AMD driver the Vega guard holds).
    pub(super) held: Vec<u32>,
    pub(super) allow_npu: bool,
}

impl Hardware {
    fn has_vendor(&self, vendor: u32) -> bool {
        self.adapters
            .iter()
            .any(|a| !a.software && a.vendor == vendor)
    }

    fn wants(&self, provider: &str) -> bool {
        match provider_vendor(provider) {
            Some((vendor, npu_only)) => {
                (!npu_only || self.allow_npu)
                    && self.has_vendor(vendor)
                    && !self.held.contains(&vendor)
            }
            None => false,
        }
    }

    /// The physical adapter an ORT device runs on: by the DXGI adapter number ORT reports, else
    /// by a unique vendor and device id match (vendor providers only; see `rank`).
    fn adapter_for(&self, d: &Listed, by_id: bool) -> Option<&Adapter> {
        let found = match d.adapter_number {
            Some(n) => self.adapters.iter().find(|a| a.number == n),
            None if by_id => {
                let mut matches = self
                    .adapters
                    .iter()
                    .filter(|a| a.vendor == d.vendor_id && a.device == d.device_id);
                let first = matches.next();
                if matches.next().is_some() {
                    None
                } else {
                    first
                }
            }
            None => None,
        };
        found.filter(|a| !a.software)
    }
}

/// One device ONNX Runtime lists after registration.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listed {
    pub(super) index: usize,
    pub(super) ep: String,
    pub(super) vendor_id: u32,
    pub(super) device_id: u32,
    /// ORT's `DxgiAdapterNumber` device metadata: the adapter DirectML opens.
    pub(super) adapter_number: Option<u32>,
    pub(super) vendor: String,
    pub(super) ty: DeviceType,
}

/// Order in which the device check tries devices; the classic Radeon path runs between
/// `VendorGpu` and `DirectMl` (device.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::stems) enum Tier {
    /// A vendor's own provider on a GPU (MIGraphX, TensorRT for RTX, OpenVINO).
    VendorGpu,
    /// Windows ML's DirectML on an Intel or NVIDIA GPU.
    DirectMl,
    Npu,
}

/// A device that one registered execution provider offers.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::stems) struct Target {
    /// Position in ONNX Runtime's device list. Identical GPUs share a PCI device id, so the
    /// position is what tells them apart; the list only changes when a provider is registered.
    pub(super) index: usize,
    /// Execution provider name, e.g. "MIGraphXExecutionProvider".
    pub(super) ep: String,
    pub(super) vendor_id: u32,
    pub(super) vendor: String,
    pub(super) kind: &'static str,
    pub(super) tier: Tier,
    pub(super) discrete: bool,
    // Keep this for diagnostics only. It must not change the device selection.
    confirmed_adapter: Option<u32>,
}

impl Target {
    pub(super) fn describe(&self) -> String {
        format!(
            "Windows ML execution provider {} · {} {} (device {})",
            self.ep, self.vendor, self.kind, self.index
        )
    }

    pub(super) fn selected_label(&self) -> String {
        let mut label = format!(
            "Windows ML · {} {} · {} · ORT device {}",
            self.vendor, self.kind, self.ep, self.index
        );
        if let Some(number) = self.confirmed_adapter {
            label.push_str(&format!(" · DXGI adapter {number}"));
        }
        label
    }

    /// Windows ML's own DirectML provider: sessions get the classic DirectML settings.
    pub(super) fn is_directml(&self) -> bool {
        self.ep == DIRECTML_EP
    }

    /// Add this device to a session.
    pub(super) fn attach(&self, builder: SessionBuilder) -> ort::Result<SessionBuilder> {
        let env = super::environment()?;
        let device = env
            .devices()
            .nth(self.index)
            .filter(|d| d.ep().is_ok_and(|ep| ep == self.ep) && vendor_id(d) == self.vendor_id)
            .ok_or_else(|| {
                ort::Error::new(format!("{} is no longer registered", self.describe()))
            })?;
        Ok(builder.with_devices([device], None)?)
    }
}

fn vendor_id(device: &ort::device::Device<'_>) -> u32 {
    use ort::AsPointer;
    // SAFETY: the device belongs to the live environment; these are plain getters of ORT's C API.
    unsafe {
        let hardware = (ort::api().EpDevice_Device)(device.ptr());
        (ort::api().HardwareDevice_VendorId)(hardware)
    }
}

/// A hardware-device metadata value ORT sets, e.g. `DxgiAdapterNumber`.
fn metadata(device: &ort::device::Device<'_>, key: &CStr) -> Option<String> {
    use ort::AsPointer;
    // SAFETY: plain getters of ORT's C API on a device of the live environment; the returned
    // strings belong to ORT and are copied before the call returns.
    unsafe {
        let hardware = (ort::api().EpDevice_Device)(device.ptr());
        let pairs = (ort::api().HardwareDevice_Metadata)(hardware);
        if pairs.is_null() {
            return None;
        }
        let value = (ort::api().GetKeyValue)(pairs, key.as_ptr());
        (!value.is_null()).then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
    }
}

const DIRECTML_EP: &str = "DmlExecutionProvider";

/// Rank the listed devices: by tier, then dedicated GPUs before integrated ones, then ORT's
/// order. NPUs only when allowed (their HTDemucs coverage is unmeasured, #86).
/// Windows ML's DirectML is only used on a physical Intel or NVIDIA adapter that ORT names
/// (DxgiAdapterNumber): never on a Radeon, which keeps the classic path's driver guard,
/// explicit queue and settings (#87), and never on an adapter it cannot identify.
/// Held vendors are left out entirely.
pub(super) fn rank(devices: &[Listed], hardware: &Hardware) -> Vec<Target> {
    let mut ranked: Vec<Target> = devices
        .iter()
        .filter_map(|d| {
            if hardware.held.contains(&d.vendor_id) {
                return None;
            }
            let (tier, adapter) = match d.ty {
                DeviceType::CPU | DeviceType::FPGA => return None,
                DeviceType::NPU if !hardware.allow_npu => return None,
                DeviceType::NPU => (Tier::Npu, None),
                DeviceType::GPU if d.ep == DIRECTML_EP => {
                    let adapter = hardware.adapter_for(d, false)?;
                    if !matches!(adapter.vendor, INTEL | NVIDIA)
                        || adapter.vendor != d.vendor_id
                        || hardware.held.contains(&adapter.vendor)
                    {
                        return None;
                    }
                    (Tier::DirectMl, Some(adapter))
                }
                DeviceType::GPU => (Tier::VendorGpu, hardware.adapter_for(d, true)),
            };
            let kind = if d.ty == DeviceType::NPU {
                "NPU"
            } else {
                "GPU"
            };
            Some(Target {
                index: d.index,
                ep: d.ep.clone(),
                vendor_id: d.vendor_id,
                vendor: d.vendor.clone(),
                kind,
                tier,
                discrete: adapter.is_some_and(Adapter::discrete),
                confirmed_adapter: adapter
                    .filter(|a| a.vendor == d.vendor_id && a.device == d.device_id)
                    .map(|a| a.number),
            })
        })
        .collect();
    ranked.sort_by_key(|t| (t.tier, !t.discrete, t.index));
    ranked
}

/// One device the check probes: a Windows ML target, or an eligible Radeon on the classic
/// DirectML path (by position in its list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    WinMl(usize),
    Radeon(usize),
}

/// The order the device check probes devices in (#87). Every dedicated GPU comes before every
/// integrated one, whichever path it uses, so an integrated GPU with an installed vendor
/// provider never wins over a Radeon or NVIDIA card. Among dedicated GPUs, and then among
/// integrated ones: vendor GPU providers, then Radeons on the classic DirectML path, then
/// Windows ML's DirectML on Intel or NVIDIA. NPUs come last. `radeons` holds whether each
/// eligible Radeon is dedicated, in Windows' adapter order; within a tier `targets` is already
/// ranked.
pub(super) fn plan(targets: &[Target], radeons: &[bool]) -> Vec<Step> {
    let tier = |t: Tier| {
        targets
            .iter()
            .enumerate()
            .filter(move |(_, x)| x.tier == t)
            .map(|(i, x)| (x.discrete, Step::WinMl(i)))
    };
    let mut gpus: Vec<(bool, Step)> = tier(Tier::VendorGpu)
        .chain(
            radeons
                .iter()
                .enumerate()
                .map(|(i, &discrete)| (discrete, Step::Radeon(i))),
        )
        .chain(tier(Tier::DirectMl))
        .collect();
    // Stable: the path order above is kept within the dedicated and the integrated group.
    gpus.sort_by_key(|&(discrete, _)| !discrete);
    gpus.into_iter()
        .chain(tier(Tier::Npu))
        .map(|(_, step)| step)
        .collect()
}

/// Probe the steps in order and return the first device that passes. When none passes and the
/// Vega guard held a Radeon, the hold reason comes back so GPU work is paused, as in the Radeon
/// build; a held Radeon never pauses a device that passed later in the order (#87).
pub(super) fn first_passing<T>(
    steps: &[Step],
    held: Option<String>,
    mut attempt: impl FnMut(Step) -> Option<T>,
) -> Result<T, Option<String>> {
    for step in steps {
        if let Some(found) = attempt(*step) {
            return Ok(found);
        }
    }
    Err(held)
}

static CATALOG: OnceLock<std::sync::Mutex<Catalog>> = OnceLock::new();

fn catalog() -> Result<std::sync::MutexGuard<'static, Catalog>> {
    let cell = match CATALOG.get() {
        Some(c) => c,
        None => {
            let exe = std::env::current_exe()?;
            let opened = Catalog::open(exe.parent().context("recordbox.exe has no folder")?)?;
            CATALOG.get_or_init(|| std::sync::Mutex::new(opened))
        }
    };
    Ok(cell.lock().unwrap_or_else(|p| p.into_inner()))
}

/// Download exactly the providers the user approved. Each must still match the approved
/// package identity (name, version and package family) and still be certified when the
/// install starts (#87). They are registered on the next start, by `targets`. Every approved
/// provider gets an outcome, so a partial install names what failed and why (#88); only a
/// catalog that cannot be read is an error.
pub(in crate::stems) fn download(
    approved: &[crate::stems::provider_downloads::Pending],
) -> Result<crate::stems::provider_downloads::Outcome> {
    use crate::stems::provider_downloads::{Failure, Outcome};
    let catalog = catalog()?;
    let mut outcome = Outcome::default();
    for provider in catalog.providers()? {
        let identity = provider.identity();
        if !approved.contains(&identity) {
            continue;
        }
        if !provider.certified {
            outcome.failed.push(Failure {
                provider: identity,
                reason: "no longer certified".into(),
                retry: false,
            });
            continue;
        }
        match catalog.ensure_ready(&provider) {
            Ok(()) => outcome.installed.push(identity),
            // A network or install failure: Download now tries again, with the same checks.
            Err(error) => outcome.failed.push(Failure {
                provider: identity,
                reason: format!("{error:#}"),
                retry: true,
            }),
        }
    }
    for missing in approved {
        if !outcome.installed.contains(missing)
            && !outcome
                .failed
                .iter()
                .any(|failure| &failure.provider == missing)
        {
            outcome.failed.push(Failure {
                provider: missing.clone(),
                reason: "no longer offered with the approved identity".into(),
                retry: false,
            });
        }
    }
    Ok(outcome)
}
/// One line per catalog provider from the last device check, for --stems-device.
static NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// What the last device check found in the Windows ML catalog: registered, needing a
/// download, uncertified or not matching this computer's GPUs.
pub(in crate::stems) fn provider_notes() -> Vec<String> {
    NOTES.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Whether this package carries the Windows ML runtime (for --stems-status and the inventory).
pub(in crate::stems) fn packaged() -> Result<String> {
    let exe = std::env::current_exe()?;
    let missing: Vec<_> = RUNTIME_FILES
        .into_iter()
        .filter(|f| !exe.with_file_name(f).is_file())
        .collect();
    ensure!(
        missing.is_empty(),
        "Missing Windows ML runtime files: {}",
        missing.join(", ")
    );
    Ok("Windows ML · execution providers are checked on first use".into())
}

/// Register the installed, certified providers that match this computer's GPUs and return
/// the devices to try in order, with a line per provider for diagnostics. Never downloads:
/// a matching provider that is not installed is recorded for the user to approve (#87).
pub(super) fn targets(hardware: &Hardware) -> Result<(Vec<Target>, Vec<String>)> {
    let env = super::environment()?;
    let mut notes = Vec::new();
    {
        let catalog = catalog()?;
        for provider in catalog.providers()? {
            let label = provider.label();
            if !provider.certified {
                notes.push(format!("{label} · not certified, skipped"));
                continue;
            }
            if !hardware.wants(&provider.name) {
                notes.push(format!(
                    "{label} · no eligible matching device here, skipped"
                ));
                continue;
            }
            if !provider.present {
                // Listed for the prompt (unless declined) and for Preferences' Download now.
                crate::stems::provider_downloads::record_pending(provider.identity());
                notes.push(format!("{label} · needs a download from Microsoft"));
                continue;
            }
            // Installed: making it ready only adds its package to this process.
            match catalog
                .prepare(&provider)
                .and_then(|path| Ok(env.register_ep_library(provider.name.clone(), &path)?))
            {
                Ok(()) => notes.push(format!("{label} · registered")),
                Err(error) => notes.push(format!("{label} · {error:#}")),
            }
        }
    }
    *NOTES.lock().unwrap_or_else(|p| p.into_inner()) = notes.clone();
    let devices: Vec<Listed> = env
        .devices()
        .enumerate()
        .filter_map(|(index, d)| {
            let hardware = d.hardware_device();
            Some(Listed {
                index,
                ep: d.ep().ok()?.to_owned(),
                vendor_id: vendor_id(&d),
                device_id: hardware.id(),
                adapter_number: metadata(&d, c"DxgiAdapterNumber")
                    .and_then(|v| v.trim().parse().ok()),
                vendor: hardware.vendor().unwrap_or("").to_owned(),
                ty: hardware.ty(),
            })
        })
        .collect();
    let ranked = rank(&devices, hardware);
    if ranked.is_empty() {
        bail!(
            "Windows ML offered no eligible device ({})",
            if notes.is_empty() {
                "no execution providers".into()
            } else {
                notes.join("; ")
            }
        );
    }
    Ok((ranked, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(
        index: usize,
        ep: &str,
        vendor_id: u32,
        adapter: Option<u32>,
        ty: DeviceType,
    ) -> Listed {
        Listed {
            index,
            ep: ep.to_owned(),
            vendor_id,
            device_id: 0x100 + vendor_id,
            adapter_number: adapter,
            vendor: String::new(),
            ty,
        }
    }

    fn adapter(number: u32, vendor: u32, dedicated_mib: u64) -> Adapter {
        Adapter {
            number,
            vendor,
            device: 0x100 + vendor,
            dedicated_bytes: dedicated_mib << 20,
            software: false,
        }
    }

    fn order(v: Vec<Target>) -> Vec<(String, usize)> {
        v.into_iter().map(|t| (t.ep, t.index)).collect()
    }

    #[test]
    fn radeons_stay_on_the_classic_path_and_npus_are_opt_in() {
        let devices = vec![
            listed(0, "CPUExecutionProvider", AMD, None, DeviceType::CPU),
            listed(5, "FPGAExecutionProvider", INTEL, None, DeviceType::FPGA),
            listed(1, DIRECTML_EP, AMD, Some(0), DeviceType::GPU),
            listed(2, DIRECTML_EP, NVIDIA, Some(1), DeviceType::GPU),
            listed(3, "VitisAIExecutionProvider", AMD, None, DeviceType::NPU),
            listed(
                4,
                "MIGraphXExecutionProvider",
                AMD,
                Some(0),
                DeviceType::GPU,
            ),
        ];
        let hw = Hardware {
            adapters: vec![adapter(0, AMD, 8192), adapter(1, NVIDIA, 8192)],
            held: vec![],
            allow_npu: false,
        };
        // Windows ML's DirectML never takes the Radeon; NVIDIA may use it, after vendor providers.
        assert_eq!(
            order(rank(&devices, &hw)),
            [
                ("MIGraphXExecutionProvider".into(), 4),
                (DIRECTML_EP.into(), 2)
            ]
        );
        assert_eq!(
            rank(&devices, &hw)
                .iter()
                .map(|t| t.tier)
                .collect::<Vec<_>>(),
            [Tier::VendorGpu, Tier::DirectMl]
        );
        let npu = Hardware {
            allow_npu: true,
            ..hw.clone()
        };
        assert_eq!(rank(&devices, &npu).last().map(|t| t.tier), Some(Tier::Npu));
        // A held AMD driver keeps every AMD device out, NPU included.
        let held = Hardware {
            held: vec![AMD],
            allow_npu: true,
            ..hw
        };
        assert_eq!(order(rank(&devices, &held)), [(DIRECTML_EP.into(), 2)]);
    }

    #[test]
    fn directml_needs_an_identified_intel_or_nvidia_adapter() {
        let hw = Hardware {
            adapters: vec![
                adapter(0, AMD, 512),
                adapter(1, INTEL, 128),
                Adapter {
                    software: true,
                    ..adapter(2, NVIDIA, 0)
                },
            ],
            ..Default::default()
        };
        // No adapter number: DirectML could open adapter 0, a Radeon. Skip it.
        assert!(rank(&[listed(5, DIRECTML_EP, INTEL, None, DeviceType::GPU)], &hw).is_empty());
        // The reported vendor disagrees with the adapter DirectML opens.
        assert!(rank(
            &[listed(5, DIRECTML_EP, INTEL, Some(0), DeviceType::GPU)],
            &hw
        )
        .is_empty());
        // A software adapter is never used.
        assert!(rank(
            &[listed(5, DIRECTML_EP, NVIDIA, Some(2), DeviceType::GPU)],
            &hw
        )
        .is_empty());
        assert_eq!(
            rank(
                &[listed(5, DIRECTML_EP, INTEL, Some(1), DeviceType::GPU)],
                &hw
            )
            .len(),
            1
        );
    }

    #[test]
    fn dedicated_gpus_come_before_integrated_ones() {
        // ORT lists the Intel iGPU first on this Optimus-style laptop.
        let hw = Hardware {
            adapters: vec![adapter(0, INTEL, 128), adapter(1, NVIDIA, 8192)],
            ..Default::default()
        };
        let dml = [
            listed(1, DIRECTML_EP, INTEL, Some(0), DeviceType::GPU),
            listed(2, DIRECTML_EP, NVIDIA, Some(1), DeviceType::GPU),
        ];
        assert_eq!(
            order(rank(&dml, &hw)),
            [(DIRECTML_EP.into(), 2), (DIRECTML_EP.into(), 1)]
        );
        let vendor = [
            listed(3, "OpenVINOExecutionProvider", INTEL, None, DeviceType::GPU),
            listed(
                4,
                "NvTensorRTRTXExecutionProvider",
                NVIDIA,
                None,
                DeviceType::GPU,
            ),
        ];
        assert_eq!(
            order(rank(&vendor, &hw))[0].0,
            "NvTensorRTRTXExecutionProvider"
        );
    }

    #[test]
    fn identical_gpus_stay_distinct() {
        let hw = Hardware {
            adapters: vec![adapter(0, NVIDIA, 8192), adapter(1, NVIDIA, 8192)],
            ..Default::default()
        };
        let devices = vec![
            listed(
                3,
                "NvTensorRTRTXExecutionProvider",
                NVIDIA,
                Some(0),
                DeviceType::GPU,
            ),
            listed(
                4,
                "NvTensorRTRTXExecutionProvider",
                NVIDIA,
                Some(1),
                DeviceType::GPU,
            ),
        ];
        let ranked = rank(&devices, &hw);
        assert_eq!(ranked.iter().map(|t| t.index).collect::<Vec<_>>(), [3, 4]);
        assert!(ranked[0]
            .selected_label()
            .ends_with("ORT device 3 · DXGI adapter 0"));
        assert!(ranked[1]
            .selected_label()
            .ends_with("ORT device 4 · DXGI adapter 1"));

        // An adapter number without matching hardware identity is not confirmed.
        let unconfirmed = Listed {
            device_id: 0,
            ..devices[0].clone()
        };
        let ranked = rank(&[unconfirmed], &hw);
        assert!(ranked[0].selected_label().ends_with("ORT device 3"));
    }

    fn target(index: usize, tier: Tier) -> Target {
        Target {
            index,
            ep: String::new(),
            vendor_id: 0,
            vendor: String::new(),
            kind: "GPU",
            tier,
            discrete: false,
            confirmed_adapter: None,
        }
    }

    #[test]
    fn plan_tries_vendor_gpus_then_radeons_then_directml_then_npus() {
        // `targets` as rank() returns them; the Radeons come from the classic path.
        let targets = [
            target(7, Tier::VendorGpu),
            target(2, Tier::DirectMl),
            target(9, Tier::Npu),
            target(3, Tier::DirectMl),
        ];
        assert_eq!(
            plan(&targets, &[false, false]),
            [
                Step::WinMl(0),
                Step::Radeon(0),
                Step::Radeon(1),
                Step::WinMl(1),
                Step::WinMl(3),
                Step::WinMl(2)
            ]
        );
        assert_eq!(plan(&[], &[true]), [Step::Radeon(0)]);
        assert!(plan(&[], &[]).is_empty());
    }

    #[test]
    fn every_dedicated_gpu_comes_before_every_integrated_one() {
        let gpu = |index, tier, discrete| Target {
            discrete,
            ..target(index, tier)
        };
        // OpenVINO on the integrated Intel GPU, a Radeon card and an integrated Radeon on the
        // classic path, DirectML on an NVIDIA card and on the integrated Intel GPU.
        let targets = [
            gpu(0, Tier::VendorGpu, false),
            gpu(1, Tier::DirectMl, true),
            gpu(2, Tier::DirectMl, false),
            gpu(3, Tier::Npu, false),
        ];
        assert_eq!(
            plan(&targets, &[false, true]),
            [
                Step::Radeon(1),
                Step::WinMl(1),
                Step::WinMl(0),
                Step::Radeon(0),
                Step::WinMl(2),
                Step::WinMl(3)
            ]
        );
        assert!(is_discrete(2048 << 20) && !is_discrete(512 << 20) && !is_discrete(128 << 20));
    }

    #[test]
    fn a_held_vega_pauses_gpu_work_only_when_nothing_else_passes() {
        let held = Some("DirectML paused · Vega 8".to_owned());
        // Held Vega (no eligible Radeon), Intel DirectML passes: it is used, no pause.
        let steps = plan(&[target(0, Tier::DirectMl)], &[]);
        assert_eq!(
            first_passing(&steps, held.clone(), |s| (s == Step::WinMl(0)).then_some(s)),
            Ok(Step::WinMl(0))
        );
        // Nothing passes: the hold reason comes back, as in the Radeon build.
        assert_eq!(
            first_passing(&steps, held.clone(), |_| None::<Step>),
            Err(held.clone())
        );
        // No held driver and nothing passes: no pause, the CPU is used.
        assert_eq!(first_passing(&steps, None, |_| None::<Step>), Err(None));
    }

    #[test]
    fn a_radeon_card_wins_over_directml_and_failed_vendor_probes_fall_through() {
        // MIGraphX on the Radeon card, DirectML on the integrated GPU.
        let targets = [
            Target {
                discrete: true,
                ..target(0, Tier::VendorGpu)
            },
            target(1, Tier::DirectMl),
        ];
        let steps = plan(&targets, &[true]);
        let mut tried = Vec::new();
        // MIGraphX fails its probe; the Radeon passes; DirectML on the iGPU is never tried.
        let found = first_passing(&steps, None, |s| {
            tried.push(s);
            (s == Step::Radeon(0)).then_some(s)
        });
        assert_eq!(found, Ok(Step::Radeon(0)));
        assert_eq!(tried, [Step::WinMl(0), Step::Radeon(0)]);
    }

    #[test]
    fn only_providers_for_present_eligible_hardware_are_wanted() {
        let hw = Hardware {
            adapters: vec![adapter(0, AMD, 4096), adapter(1, INTEL, 128)],
            held: vec![],
            allow_npu: false,
        };
        assert!(hw.wants("MIGraphXExecutionProvider"));
        assert!(hw.wants("OpenVINOExecutionProvider"));
        assert!(
            !hw.wants("NvTensorRTRTXExecutionProvider"),
            "no NVIDIA GPU here"
        );
        assert!(
            !hw.wants("VitisAIExecutionProvider"),
            "NPU-only without RECORDBOX_WINML_NPU"
        );
        assert!(!hw.wants("QNNExecutionProvider"));
        assert!(
            !hw.wants("SomethingNewExecutionProvider"),
            "unknown providers are not downloaded"
        );
        let held = Hardware {
            held: vec![AMD],
            ..hw
        };
        assert!(!held.wants("MIGraphXExecutionProvider"));
    }

    #[test]
    fn npus_need_exactly_one() {
        assert!(npu_opt_in(Some("1")) && npu_opt_in(Some(" 1 ")));
        for off in [None, Some("0"), Some(""), Some("true"), Some("yes")] {
            assert!(!npu_opt_in(off), "{off:?}");
        }
    }

    #[test]
    fn layout_matches_the_header() {
        // Five pointers then two 32-bit enums, as in WinMLEpCatalog.h.
        assert_eq!(
            std::mem::size_of::<EpInfo>(),
            5 * std::mem::size_of::<usize>() + 8
        );
    }
}
