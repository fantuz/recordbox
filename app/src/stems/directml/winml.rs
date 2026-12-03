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
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

pub(super) const CATALOG_DLL: &str = "Microsoft.Windows.AI.MachineLearning.dll";
/// Runtime files the Windows ML ZIP carries beside recordbox.exe.
pub(in crate::stems) const RUNTIME_FILES: [&str; 3] = ["onnxruntime.dll", CATALOG_DLL, "DirectML.dll"];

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

type EnumCallback = unsafe extern "system" fn(ep: Handle, info: *const EpInfo, context: *mut c_void) -> i32;
type CatalogCreate = unsafe extern "system" fn(catalog: *mut Handle) -> Hresult;
type CatalogRelease = unsafe extern "system" fn(catalog: Handle);
type CatalogEnum = unsafe extern "system" fn(catalog: Handle, callback: EnumCallback, context: *mut c_void) -> Hresult;
type EnsureReady = unsafe extern "system" fn(ep: Handle) -> Hresult;
type PathSize = unsafe extern "system" fn(ep: Handle, size: *mut usize) -> Hresult;
type PathGet = unsafe extern "system" fn(ep: Handle, size: usize, buffer: *mut c_char, used: *mut usize) -> Hresult;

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
            LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
        };
        ensure!(!module.is_null(), "Loading {CATALOG_DLL} failed: {}", std::io::Error::last_os_error());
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
                ensure!(!handle.is_null(), "WinMLEpCatalogCreate returned no catalog");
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
        unsafe extern "system" fn collect(ep: Handle, info: *const EpInfo, context: *mut c_void) -> i32 {
            // SAFETY: `context` is the Vec passed below; `info` is valid for this call only.
            let (list, info) = unsafe { (&mut *context.cast::<Vec<Provider>>(), &*info) };
            list.push(Provider {
                handle: ep,
                name: text(info.name),
                version: text(info.version),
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
        check(unsafe { (self.ensure_ready)(provider.handle) }, "WinMLEpEnsureReady")
    }

    /// The library path of a provider that is ready (see `ensure_ready`).
    fn prepare(&self, provider: &Provider) -> Result<PathBuf> {
        if !provider.ready {
            self.ensure_ready(provider)?;
        }
        let mut size = 0usize;
        check(unsafe { (self.path_size)(provider.handle, &mut size) }, "WinMLEpGetLibraryPathSize")?;
        ensure!(size > 1, "{} reported an empty library path", provider.name);
        let mut buffer = vec![0u8; size];
        let mut used = 0usize;
        check(
            unsafe { (self.path)(provider.handle, size, buffer.as_mut_ptr().cast(), &mut used) },
            "WinMLEpGetLibraryPath",
        )?;
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        let path = PathBuf::from(String::from_utf8(buffer[..end].to_vec()).context("library path is not UTF-8")?);
        ensure!(path.is_file(), "{} library not found at {}", provider.name, path.display());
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
    ready: bool,
    /// Installed on this computer (Ready or NotReady); NotPresent needs a download.
    present: bool,
    certified: bool,
}

impl Provider {
    fn label(&self) -> String {
        format!("{} {}", self.name, self.version).trim().to_owned()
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

/// What the device check learned about this computer before asking Windows ML.
#[derive(Clone, Debug, Default)]
pub(super) struct Hardware {
    /// PCI vendor ids of the physical GPUs (DXGI, software adapters excluded).
    pub(super) vendors: Vec<u32>,
    /// Vendors whose GPUs must not be used (an AMD driver the Vega guard holds).
    pub(super) held: Vec<u32>,
    pub(super) allow_npu: bool,
}

impl Hardware {
    fn wants(&self, provider: &str) -> bool {
        match provider_vendor(provider) {
            Some((vendor, npu_only)) => {
                (!npu_only || self.allow_npu) && self.vendors.contains(&vendor) && !self.held.contains(&vendor)
            }
            None => false,
        }
    }
}

/// One device ONNX Runtime lists after registration.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listed {
    pub(super) index: usize,
    pub(super) ep: String,
    pub(super) vendor_id: u32,
    pub(super) vendor: String,
    pub(super) ty: DeviceType,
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
}

impl Target {
    pub(super) fn describe(&self) -> String {
        format!("Windows ML execution provider {} · {} {} (device {})", self.ep, self.vendor, self.kind, self.index)
    }

    /// Windows ML's own DirectML provider: sessions get the classic DirectML settings.
    pub(super) fn is_directml(&self) -> bool {
        self.ep == DIRECTML_EP
    }

    /// Add this device to a session.
    pub(super) fn attach(&self, builder: SessionBuilder) -> ort::Result<SessionBuilder> {
        let env = ort::environment::current()?;
        let device = env
            .devices()
            .nth(self.index)
            .filter(|d| d.ep().is_ok_and(|ep| ep == self.ep) && vendor_id(d) == self.vendor_id)
            .ok_or_else(|| ort::Error::new(format!("{} is no longer registered", self.describe())))?;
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

const DIRECTML_EP: &str = "DmlExecutionProvider";

/// Rank the listed devices. Vendor GPU providers come first, then Windows ML's DirectML for
/// non-AMD GPUs; NPUs only when allowed (their HTDemucs coverage is unmeasured, #86).
/// AMD GPUs never go through Windows ML's DirectML: the classic Radeon path keeps its driver
/// guard, explicit queue and settings for them (#87). Held vendors are left out entirely.
pub(super) fn rank(devices: &[Listed], hardware: &Hardware) -> Vec<Target> {
    let score = |d: &Listed| -> Option<u8> {
        if hardware.held.contains(&d.vendor_id) {
            return None;
        }
        match d.ty {
            DeviceType::CPU => None,
            DeviceType::NPU if !hardware.allow_npu => None,
            DeviceType::NPU => Some(2),
            DeviceType::GPU if d.ep == DIRECTML_EP && d.vendor_id == AMD => None,
            DeviceType::GPU if d.ep == DIRECTML_EP => Some(1),
            DeviceType::GPU => Some(0),
        }
    };
    let mut ranked: Vec<(u8, Target)> = devices
        .iter()
        .filter_map(|d| {
            let kind = if d.ty == DeviceType::NPU { "NPU" } else { "GPU" };
            Some((score(d)?, Target { index: d.index, ep: d.ep.clone(), vendor_id: d.vendor_id, vendor: d.vendor.clone(), kind }))
        })
        .collect();
    ranked.sort_by_key(|(s, t)| (*s, t.index));
    ranked.into_iter().map(|(_, t)| t).collect()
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

/// Download exactly the providers the user approved ("name version", as
/// `provider_downloads` lists them). They are registered on the next start, by `targets`.
pub(in crate::stems) fn download(names: &[String]) -> Result<Vec<String>> {
    let catalog = catalog()?;
    let mut done = Vec::new();
    let mut failures = Vec::new();
    for provider in catalog.providers()? {
        let label = provider.label();
        if !names.contains(&label) {
            continue;
        }
        match catalog.ensure_ready(&provider) {
            Ok(()) => done.push(label),
            Err(error) => failures.push(format!("{label}: {error:#}")),
        }
    }
    if done.is_empty() && !failures.is_empty() {
        bail!("{}", failures.join("; "));
    }
    Ok(done)
}
static REGISTERED: std::sync::Mutex<Vec<ort::ep::ExecutionProviderLibrary>> = std::sync::Mutex::new(Vec::new());

/// Whether this package carries the Windows ML runtime (for --stems-status and the inventory).
pub(in crate::stems) fn packaged() -> Result<String> {
    let exe = std::env::current_exe()?;
    let missing: Vec<_> = RUNTIME_FILES.into_iter().filter(|f| !exe.with_file_name(f).is_file()).collect();
    ensure!(missing.is_empty(), "Missing Windows ML runtime files: {}", missing.join(", "));
    Ok("Windows ML · execution providers are checked on first use".into())
}

/// Register the installed, certified providers that match this computer's GPUs and return
/// the devices to try in order, with a line per provider for diagnostics. Never downloads:
/// a matching provider that is not installed is recorded for the user to approve (#87).
pub(super) fn targets(hardware: &Hardware) -> Result<(Vec<Target>, Vec<String>)> {
    let env = ort::environment::current()?;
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
                notes.push(format!("{label} · no eligible matching device here, skipped"));
                continue;
            }
            if !provider.present {
                // Listed for the prompt (unless declined) and for Preferences' Download now.
                crate::stems::provider_downloads::record_pending(label.clone());
                notes.push(format!("{label} · needs a download from Microsoft"));
                continue;
            }
            // Installed: making it ready only adds its package to this process.
            match catalog.prepare(&provider).and_then(|path| Ok(env.register_ep_library(provider.name.clone(), &path)?)) {
                Ok(library) => {
                    notes.push(format!("{label} · registered"));
                    REGISTERED.lock().unwrap_or_else(|p| p.into_inner()).push(library);
                }
                Err(error) => notes.push(format!("{label} · {error:#}")),
            }
        }
    }
    let devices: Vec<Listed> = env
        .devices()
        .enumerate()
        .filter_map(|(index, d)| {
            Some(Listed { index, ep: d.ep().ok()?.to_owned(), vendor_id: vendor_id(&d), vendor: d.vendor().unwrap_or("").to_owned(), ty: d.ty() })
        })
        .collect();
    let ranked = rank(&devices, hardware);
    if ranked.is_empty() {
        bail!("Windows ML offered no eligible device ({})", if notes.is_empty() { "no execution providers".into() } else { notes.join("; ") });
    }
    Ok((ranked, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(index: usize, ep: &str, vendor_id: u32, ty: DeviceType) -> Listed {
        Listed { index, ep: ep.to_owned(), vendor_id, vendor: String::new(), ty }
    }

    #[test]
    fn radeons_stay_on_the_classic_path_and_npus_are_opt_in() {
        let devices = vec![
            listed(0, "CPUExecutionProvider", AMD, DeviceType::CPU),
            listed(1, DIRECTML_EP, AMD, DeviceType::GPU),
            listed(2, DIRECTML_EP, NVIDIA, DeviceType::GPU),
            listed(3, "VitisAIExecutionProvider", AMD, DeviceType::NPU),
            listed(4, "MIGraphXExecutionProvider", AMD, DeviceType::GPU),
        ];
        let eps = |v: Vec<Target>| v.into_iter().map(|t| (t.ep, t.index)).collect::<Vec<_>>();
        let hw = Hardware { vendors: vec![AMD, NVIDIA], held: vec![], allow_npu: false };
        // Windows ML's DirectML never takes the Radeon; NVIDIA may use it.
        assert_eq!(eps(rank(&devices, &hw)), [("MIGraphXExecutionProvider".into(), 4), (DIRECTML_EP.into(), 2)]);
        let npu = Hardware { allow_npu: true, ..hw.clone() };
        assert_eq!(rank(&devices, &npu).len(), 3);
        // A held AMD driver keeps every AMD device out, NPU included.
        let held = Hardware { held: vec![AMD], allow_npu: true, ..hw };
        assert_eq!(eps(rank(&devices, &held)), [(DIRECTML_EP.into(), 2)]);
    }

    #[test]
    fn identical_gpus_stay_distinct() {
        let devices = vec![listed(3, "NvTensorRTRTXExecutionProvider", NVIDIA, DeviceType::GPU), listed(4, "NvTensorRTRTXExecutionProvider", NVIDIA, DeviceType::GPU)];
        let ranked = rank(&devices, &Hardware { vendors: vec![NVIDIA], ..Default::default() });
        assert_eq!(ranked.iter().map(|t| t.index).collect::<Vec<_>>(), [3, 4]);
    }

    #[test]
    fn only_providers_for_present_eligible_hardware_are_wanted() {
        let hw = Hardware { vendors: vec![AMD, INTEL], held: vec![], allow_npu: false };
        assert!(hw.wants("MIGraphXExecutionProvider"));
        assert!(hw.wants("OpenVINOExecutionProvider"));
        assert!(!hw.wants("NvTensorRTRTXExecutionProvider"), "no NVIDIA GPU here");
        assert!(!hw.wants("VitisAIExecutionProvider"), "NPU-only without RECORDBOX_WINML_NPU");
        assert!(!hw.wants("QNNExecutionProvider"));
        assert!(!hw.wants("SomethingNewExecutionProvider"), "unknown providers are not downloaded");
        let held = Hardware { held: vec![AMD], ..hw };
        assert!(!held.wants("MIGraphXExecutionProvider"));
    }

    #[test]
    fn layout_matches_the_header() {
        // Five pointers then two 32-bit enums, as in WinMLEpCatalog.h.
        assert_eq!(std::mem::size_of::<EpInfo>(), 5 * std::mem::size_of::<usize>() + 8);
    }
}
