//! Link-time settings that depend on the target and Cargo features.

/// The NVIDIA libraries the Windows CUDA 12 executable imports. They are delay-loaded, so the
/// executable starts on PCs without them and can explain which download or runtime to use
/// (src/package_advice.rs). `cuda_ready` loads each one before any CUDA call.
const CUDA_DLLS: [&str; 6] = [
    "nvcuda.dll",
    "cudart64_12.dll",
    "cublas64_12.dll",
    "cublasLt64_12.dll",
    "curand64_10.dll",
    "nvrtc64_120_0.dll",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let windows_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows_msvc && std::env::var_os("CARGO_FEATURE_CUDA12").is_some() {
        for dll in CUDA_DLLS {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
