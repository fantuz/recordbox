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

// The catalog's handles are used from one thread at a time (selection holds a lock).
unsafe impl Send for Catalog {}
unsafe impl Sync for Catalog {}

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

/// A device that one registered execution provider offers, as ONNX Runtime lists it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::stems) struct Target {
    /// Execution provider name, e.g. "MIGraphXExecutionProvider".
    pub(super) ep: String,
    /// ONNX Runtime's id for the hardware device (unique per device).
    pub(super) device: u32,
    pub(super) vendor: String,
    pub(super) kind: &'static str,
}

impl Target {
    pub(super) fn describe(&self) -> String {
        format!("Windows ML execution provider {} · device {}", self.ep, self.device)
    }

    /// Add this device to a session. Unlike the DirectML path, operators a vendor provider
    /// lacks may fall back to the CPU inside the same session.
    pub(super) fn attach(&self, builder: SessionBuilder) -> ort::Result<SessionBuilder> {
        let env = ort::environment::current()?;
        let device = env
            .devices()
            .find(|d| d.ep().is_ok_and(|ep| ep == self.ep) && d.id() == self.device)
            .ok_or_else(|| ort::Error::new(format!("{} device {} is no longer registered", self.ep, self.device)))?;
        Ok(builder.with_devices([device], None)?)
    }
}

const DIRECTML_EP: &str = "DmlExecutionProvider";

/// Rank the devices ONNX Runtime lists after registration. Vendor GPU providers come first,
/// then Windows ML's own DirectML provider; NPUs only when asked for (their operator
/// coverage for HTDemucs is unmeasured, #86); never the CPU provider.
pub(super) fn rank(devices: &[(String, u32, String, DeviceType)], allow_npu: bool) -> Vec<Target> {
    let score = |ep: &str, ty: DeviceType| -> Option<u8> {
        match ty {
            DeviceType::CPU => None,
            DeviceType::NPU if !allow_npu => None,
            DeviceType::NPU => Some(2),
            DeviceType::GPU if ep == DIRECTML_EP => Some(1),
            DeviceType::GPU => Some(0),
        }
    };
    let mut ranked: Vec<(u8, usize, Target)> = devices
        .iter()
        .enumerate()
        .filter_map(|(i, (ep, id, vendor, ty))| {
            let s = score(ep, *ty)?;
            let kind = match ty {
                DeviceType::NPU => "NPU",
                _ => "GPU",
            };
            Some((s, i, Target { ep: ep.clone(), device: *id, vendor: vendor.clone(), kind }))
        })
        .collect();
    ranked.sort_by_key(|(s, i, _)| (*s, *i));
    ranked.into_iter().map(|(_, _, t)| t).collect()
}

static CATALOG: OnceLock<Catalog> = OnceLock::new();

fn catalog(dir: &Path) -> Result<&'static Catalog> {
    if let Some(c) = CATALOG.get() {
        return Ok(c);
    }
    let opened = Catalog::open(dir)?;
    Ok(CATALOG.get_or_init(|| opened))
}

/// Download the named providers ("name version", as `provider_downloads` lists them) after
/// the user allowed it. They are registered on the next start, by `targets`.
pub(in crate::stems) fn download(names: &[String]) -> Result<Vec<String>> {
    let exe = std::env::current_exe()?;
    let catalog = catalog(exe.parent().context("recordbox.exe has no folder")?)?;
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

/// Load the packaged ONNX Runtime and register every certified execution provider. Returns
/// the devices to try in order, with a line per provider for diagnostics.
pub(super) fn targets() -> Result<(Vec<Target>, Vec<String>)> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("recordbox.exe has no folder")?;
    let catalog = catalog(dir)?;
    let env = ort::environment::current()?;
    let mut notes = Vec::new();
    for provider in catalog.providers()? {
        if !provider.certified {
            notes.push(format!("{} {} · not certified, skipped", provider.name, provider.version));
            continue;
        }
        // An installed provider (ready, or only not yet in this process) needs no download.
        // One that is not present would be downloaded: only with the user's permission.
        if !provider.ready && !provider.present && crate::stems::provider_downloads::consent() != crate::stems::provider_downloads::ALLOW {
            crate::stems::provider_downloads::record_pending(provider.label());
            notes.push(format!("{} · needs a download from Microsoft, not allowed yet", provider.label()));
            continue;
        }
        match catalog.prepare(&provider).and_then(|path| Ok(env.register_ep_library(provider.name.clone(), &path)?)) {
            Ok(library) => {
                notes.push(format!("{} {} · registered", provider.name, provider.version));
                REGISTERED.lock().unwrap_or_else(|p| p.into_inner()).push(library);
            }
            Err(error) => notes.push(format!("{} {} · {error:#}", provider.name, provider.version)),
        }
    }
    let devices: Vec<(String, u32, String, DeviceType)> = env
        .devices()
        .filter_map(|d| Some((d.ep().ok()?.to_owned(), d.id(), d.vendor().unwrap_or("").to_owned(), d.ty())))
        .collect();
    let allow_npu = std::env::var_os("RECORDBOX_WINML_NPU").is_some();
    let ranked = rank(&devices, allow_npu);
    if ranked.is_empty() {
        bail!("Windows ML offered no GPU device ({})", if notes.is_empty() { "no execution providers".into() } else { notes.join("; ") });
    }
    Ok((ranked, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_gpus_come_before_directml_and_npus_are_opt_in() {
        let devices = vec![
            ("CPUExecutionProvider".to_owned(), 1, "AMD".to_owned(), DeviceType::CPU),
            (DIRECTML_EP.to_owned(), 2, "AMD".to_owned(), DeviceType::GPU),
            ("VitisAIExecutionProvider".to_owned(), 3, "AMD".to_owned(), DeviceType::NPU),
            ("MIGraphXExecutionProvider".to_owned(), 2, "AMD".to_owned(), DeviceType::GPU),
        ];
        let eps = |v: Vec<Target>| v.into_iter().map(|t| t.ep).collect::<Vec<_>>();
        assert_eq!(eps(rank(&devices, false)), ["MIGraphXExecutionProvider", DIRECTML_EP]);
        assert_eq!(eps(rank(&devices, true)), ["MIGraphXExecutionProvider", DIRECTML_EP, "VitisAIExecutionProvider"]);
        assert!(rank(&devices[..1], true).is_empty());
    }

    #[test]
    fn layout_matches_the_header() {
        // Five pointers then two 32-bit enums, as in WinMLEpCatalog.h.
        assert_eq!(std::mem::size_of::<EpInfo>(), 5 * std::mem::size_of::<usize>() + 8);
    }
}
