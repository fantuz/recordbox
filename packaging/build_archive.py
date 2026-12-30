"""Package an already-built native recordbox binary; Python 3.11+, no pip packages."""
from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import gzip
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile

# Embedded Python and -I omit the script directory. Only trust the helpers
# next to this script, regardless of the working directory or --source-root.
if __name__ == "__main__" and sys.flags.safe_path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import db_helper_kit
import directml_runtime
import winml_runtime


class PackageError(ValueError):
    pass


MACOS_ENTRYPOINT = "Contents/MacOS/recordbox"
# The app bundle's entitlements under the hardened runtime (Developer ID, and CI's ad-hoc launch
# check): Apple Events, so Load iTunes can ask the Music app for its library (#315). Only the app
# bundle carries them; the helper and the prolink companion send no Apple Events.
MACOS_ENTITLEMENTS = Path(__file__).resolve().with_name("recordbox.entitlements")
MACOS_APPLE_EVENTS = "com.apple.security.automation.apple-events"
# Shown by macOS the first time Recordbox asks the Music app (NSAppleEventsUsageDescription).
MACOS_APPLE_EVENTS_USAGE = ("Recordbox asks the Music app for your library when you choose Load iTunes. "
                            "It only reads the track list and playlists.")
MACOS_SEAL = "Contents/_CodeSignature/CodeResources"
GITHUB_RELEASE_BODY_LIMIT = 125_000
# SHA-256 of the GPLv3 text that gnu.org publishes, which an ASIO archive carries.
GPL3_SHA256 = "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"
MACOS_SIGNATURE_FILES = frozenset({MACOS_ENTRYPOINT, MACOS_SEAL})
UNSIGNED_DISTRIBUTION = {"signing_performed": False, "notarization_performed": False}
MACOS_AD_HOC_DISTRIBUTION = {
    "signing_performed": True, "notarization_performed": False, "signature": "ad-hoc",
}
# Developer ID builds are notarized after the manifest is sealed (macos_signing.py notarize),
# and the job fails unless Apple accepts them, so no archive with this provenance ships
# without a stapled ticket. stapler writes the ticket to Contents/CodeResources, outside
# the seal, so it joins the files the manifest cannot hash.
MACOS_DEVELOPER_ID_DISTRIBUTION = {
    "signing_performed": True, "notarization_performed": True, "signature": "developer-id",
}
MACOS_STAPLED_TICKET = "Contents/CodeResources"


def distribution_signature_files(distribution: dict, platform: str) -> frozenset[str]:
    if distribution == UNSIGNED_DISTRIBUTION:
        return frozenset()
    if platform == "macos" and distribution == MACOS_AD_HOC_DISTRIBUTION:
        return MACOS_SIGNATURE_FILES
    if platform == "macos" and distribution == MACOS_DEVELOPER_ID_DISTRIBUTION:
        return MACOS_SIGNATURE_FILES | {MACOS_STAPLED_TICKET}
    raise PackageError("Unexpected signing/notarization provenance")


@dataclass(frozen=True)
class MacosIdentity:
    """A Developer ID Application identity in a temporary keychain (packaging/macos_keychain.sh)."""

    fingerprint: str  # SHA-1 of the signing certificate, as `security find-identity` prints it
    team: str
    keychain: Path

    def __post_init__(self):
        if (not re.fullmatch(r"[0-9A-Fa-f]{40}", self.fingerprint) or not re.fullmatch(r"[A-Z0-9]{10}", self.team)
                or not Path(self.keychain).is_absolute()):
            raise PackageError("A Developer ID identity needs a 40-digit certificate SHA-1, a 10-character team ID and an absolute keychain path")

    @property
    def requirement(self) -> str:
        """Only this exact certificate of this team satisfies the check, as in entropy-service."""
        return (f'anchor apple generic and certificate leaf = H"{self.fingerprint.upper()}" '
                f'and certificate leaf[subject.OU] = "{self.team}"')


def macos_ad_hoc_options(hardened_runtime: bool) -> tuple[str, ...]:
    """codesign options for the ad-hoc seal; with the hardened runtime for CI's launch check (#80)."""
    return ("--sign", "-", "--options", "runtime", "--timestamp=none") if hardened_runtime else ("--sign", "-", "--timestamp=none")


def macos_codesign(path: Path, identity: MacosIdentity | None = None, *, hardened_runtime: bool = False) -> None:
    """Sign one Mach-O file or the bundle: ad-hoc and reproducible, or Developer ID for notarization."""
    if identity is None:
        run_tool("/usr/bin/codesign", "--force", *macos_ad_hoc_options(hardened_runtime), str(path))
        run_tool("/usr/bin/codesign", "--verify", "--strict", str(path))
    else:
        # Notarization requires the hardened runtime and a secure timestamp on every executable.
        run_tool("/usr/bin/codesign", "--force", "--sign", identity.fingerprint, "--keychain", str(identity.keychain),
                 "--options", "runtime", "--timestamp", str(path))
        verify_macos_developer_id(path, identity)


def verify_macos_developer_id(path: Path, identity: MacosIdentity) -> None:
    run_tool("/usr/bin/codesign", "--verify", "--strict", f"-R={identity.requirement}", str(path))


def _apple_events_granted(xml: str) -> bool:
    """Whether a property list grants exactly the Apple Events entitlement. Read as text, because the
    packager must run on Pythons without a working expat (see encode_macos_plist)."""
    xml = re.sub(r"<!--.*?-->", "", xml, flags=re.S)
    body = re.search(r"<plist[^>]*>(.*?)</plist>", xml, re.S)
    return bool(body) and re.fullmatch(
        rf"\s*<dict>\s*<key>{re.escape(MACOS_APPLE_EVENTS)}</key>\s*<true\s*/>\s*</dict>\s*", body.group(1)) is not None


def macos_bundle_entitlement_options() -> tuple[str, ...]:
    """codesign's options for the app bundle's entitlements, checked before codesign gets them."""
    try:
        text = MACOS_ENTITLEMENTS.read_text(encoding="utf-8")
    except OSError as error:
        raise PackageError(f"Unreadable macOS entitlements {MACOS_ENTITLEMENTS.name}: {error}") from None
    if not _apple_events_granted(text):
        raise PackageError(f"{MACOS_ENTITLEMENTS.name} must grant exactly {MACOS_APPLE_EVENTS}")
    return ("--entitlements", str(MACOS_ENTITLEMENTS))


def verify_macos_bundle_entitlements(bundle: Path) -> None:
    """The sealed app's own entitlements, as codesign reads them back."""
    # codesign writes "Executable=..." to stderr, which run_tool merges with the XML on stdout.
    shown = run_tool("/usr/bin/codesign", "--display", "--entitlements", "-", "--xml", str(bundle))
    if not _apple_events_granted(shown):
        raise PackageError(f"The sealed app does not carry the {MACOS_APPLE_EVENTS} entitlement")


def cuda_platforms(version):
    # Older release notes and manifests describe only the four original archives.
    numbers = version_tuple(re.split(r"[-+]", version, maxsplit=1)[0])
    return ("windows", "linux") if numbers >= (0, 5, 5) else ()


def has_directml(version):
    return version_tuple(re.split(r"[-+]", version, maxsplit=1)[0]) >= (0, 5, 6)


def has_windows_arm64_and_asio(version):
    # From 0.9.21 the Windows on Arm and ASIO builds are release archives too.
    return version_tuple(re.split(r"[-+]", version, maxsplit=1)[0]) >= (0, 9, 21)


def consolidated(version):
    # From 0.10.0 each platform has one archive with every feature it can use (Windows x64:
    # Windows ML, DirectML, ASIO; Linux x64: Vulkan), plus the CUDA 12 archives.
    return version_tuple(re.split(r"[-+]", version, maxsplit=1)[0]) >= (0, 10, 0)


def release_archives(version):
    if consolidated(version):
        for platform, architecture, variant in (("macos", "arm64", ""), ("macos", "x86_64", ""), ("windows", "x86_64", ""),
                                                ("linux", "x86_64", ""), ("windows", "x86_64", "cuda12"),
                                                ("linux", "x86_64", "cuda12"), ("windows", "arm64", "")):
            suffix = f"-{variant}" if variant else ""
            ext = ".tar.gz" if platform == "linux" else ".zip"
            yield platform, architecture, variant, f"Recordbox-{version}-{platform}-{architecture}{suffix}{ext}"
        return
    targets = (("macos", "arm64"), ("macos", "x86_64"), ("windows", "x86_64"), ("linux", "x86_64"))
    variants = [(platform, architecture, "") for platform, architecture in targets]
    variants.extend((platform, "x86_64", "cuda12") for platform in cuda_platforms(version))
    if has_directml(version):
        variants.append(("windows", "x86_64", "directml"))
    if version_tuple(re.split(r"[-+]", version, maxsplit=1)[0]) >= (0, 6, 0):
        variants.append(("linux", "x86_64", "vulkan"))
    if has_windows_arm64_and_asio(version):
        variants.extend((("windows", "arm64", ""), ("windows", "x86_64", "asio")))
    for platform, architecture, variant in variants:
        suffix = f"-{variant}" if variant else ""
        ext = ".tar.gz" if platform == "linux" else ".zip"
        yield platform, architecture, variant, f"Recordbox-{version}-{platform}-{architecture}{suffix}{ext}"


def check_directml_binary(binary):
    if b"recordbox_htdemucs" not in binary.read_bytes():
        raise PackageError("DirectML package requires the compiled HTDemucs ONNX network")


WINDOWS_CUDA_DELAY_LOADED = {"nvcuda.dll", "cublas64_12.dll"}
WINDOWS_CUDA_LIBRARIES = {name.lower() for name in ("nvcuda.dll", "cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll",
                                                    "curand64_10.dll", "nvrtc64_120_0.dll")}


def check_cuda_delay_load(dependents: str) -> None:
    # From 0.10.0 the Windows CUDA executable delay-loads NVIDIA's libraries (app/build.rs) and
    # links the CUDA runtime statically (build_cuda12.py), so it starts without them and can say
    # which download or runtime the PC needs. No NVIDIA library may be an ordinary import.
    eager, marker, delayed = dependents.partition("delay load dependencies")
    dll = r"^\s+([\w.+-]+\.dll)\s*$"
    names = {m[1].lower() for m in re.finditer(dll, delayed, re.M | re.I)}
    loaded_at_start = {m[1].lower() for m in re.finditer(dll, eager, re.M | re.I)} & WINDOWS_CUDA_LIBRARIES
    if not marker or not WINDOWS_CUDA_DELAY_LOADED <= names or loaded_at_start:
        raise PackageError("The Windows CUDA executable must delay-load nvcuda.dll and cublas64_12.dll and import no NVIDIA library at startup")


def check_vulkan_binary(binary, source_root):
    shader = (source_root / "app/src/stems/vulkan/linear.wgsl").read_bytes()
    if not shader or shader not in binary.read_bytes():
        raise PackageError("The Vulkan build must contain the HTDemucs projection shader from this checkout")


CUDA_LIBRARIES = {
    "windows": {"nvcuda.dll", "cudart64_12.dll", "cublas64_12.dll", "cublaslt64_12.dll",
                "curand64_10.dll", "nvrtc64_120_0.dll"},
    "linux": {"libcuda.so.1", "libcudart.so.12", "libcublas.so.12", "libcublasLt.so.12",
              "libcurand.so.10", "libnvrtc.so.12"},
}


def check_cuda_binary(binary, dependencies, platform):
    names = set(dependencies)
    required = ({"nvcuda.dll", "cublas64_12.dll"} if platform == "windows"
                else {"libcuda.so.1", "libcublas.so.12"})
    code = binary.read_bytes()
    markers = (b".target sm_61", b".entry conv1d_f32(", b".entry softmax_f32(")
    if not required <= names or not all(marker in code for marker in markers):
        raise PackageError("CUDA archive requires NVIDIA driver, cuBLAS 12 and embedded Pascal FP32 kernels")


def read_release_version(source_root: Path) -> str:
    """Check the release marker and both Cargo declarations without building."""
    try:
        marker = (source_root / "VERSION").read_text(encoding="utf-8").strip()
        package = tomllib.loads((source_root / "app/Cargo.toml").read_text(encoding="utf-8"))["package"]
        locked = tomllib.loads((source_root / "app/Cargo.lock").read_text(encoding="utf-8")).get("package", [])
        version = package["version"]
    except (OSError, KeyError, tomllib.TOMLDecodeError) as error:
        raise PackageError(f"Missing or invalid release version metadata: {error}") from error
    number = r"(?:0|[1-9][0-9]*)"
    identifier = r"[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*"
    pattern = rf"{number}\.{number}\.{number}(?:-{identifier})?(?:\+{identifier})?"
    if not isinstance(version, str) or not re.fullmatch(pattern, version):
        raise PackageError("Cargo package version is not a safe release version")
    prerelease = version.split("+", 1)[0].partition("-")[2]
    if any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in prerelease.split(".")):
        raise PackageError("Cargo package version is not a safe release version: numeric prerelease has a leading zero")
    if package.get("name") != "recordbox":
        raise PackageError("Expected the Cargo package to be named recordbox")
    if marker != version:
        raise PackageError(f"VERSION {marker!r} does not match Cargo.toml version {version!r}")
    local = [entry for entry in locked if entry.get("name") == "recordbox" and "source" not in entry]
    if len(local) != 1:
        raise PackageError("Cargo.lock must contain exactly one local recordbox package")
    if local[0].get("version") != version:
        raise PackageError(f"Cargo.lock recordbox version {local[0].get('version')!r} does not match VERSION {version!r}")
    return version


@dataclass
class BinaryInfo:
    architecture: str
    dependencies: dict[str, str | None] = field(default_factory=dict)
    minimum_macos: str | None = None
    abi_versions: dict[str, str] = field(default_factory=dict)


def run_tool(*args: str, input: str | None = None) -> str:
    try:
        result = subprocess.run(args, input=input, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)
    except FileNotFoundError as error:
        raise PackageError(f"Required native inspection tool is missing: {args[0]}") from error
    if result.returncode:
        raise PackageError(f"{' '.join(args)} failed:\n{result.stdout}")
    return result.stdout


def encode_macos_plist(values: dict) -> bytes:
    return run_tool("/usr/bin/plutil", "-convert", "xml1", "-o", "-", "-", input=json.dumps(values)).encode("utf-8")


def verify_macos_signature(bundle: Path, identity: MacosIdentity | None = None) -> tuple[str, str]:
    """Check the bundle seal; return its kind ("ad-hoc" or "developer-id") and the executable's CDHash.

    With `identity` only that Developer ID certificate is accepted.
    """
    if not (bundle / MACOS_SEAL).is_file():
        raise PackageError("macOS bundle has no resource seal")
    requirement = [f"-R={identity.requirement}"] if identity is not None else []
    run_tool("/usr/bin/codesign", "--verify", "--strict", "--verbose=2", *requirement, str(bundle))
    lines = run_tool("/usr/bin/codesign", "--display", "--verbose=4", str(bundle)).splitlines()
    teams = [line.removeprefix("TeamIdentifier=") for line in lines if line.startswith("TeamIdentifier=")]
    if "Signature=adhoc" in lines and identity is None:
        kind = "ad-hoc"
    elif (any(line.startswith("Authority=Developer ID Application: ") for line in lines)
          and len(teams) == 1 and re.fullmatch(r"[A-Z0-9]{10}", teams[0])
          and (identity is None or teams[0] == identity.team)
          and any(line.startswith("Timestamp=") for line in lines)
          and any(re.match(r"CodeDirectory .*flags=0x[0-9a-f]+\([^)]*\bruntime\b", line) for line in lines)):
        kind = "developer-id"
    else:
        raise PackageError("Expected an ad-hoc macOS bundle signature, or a timestamped Developer ID one with the hardened runtime")
    hashes = [line.removeprefix("CDHash=") for line in lines if line.startswith("CDHash=")]
    if len(hashes) != 1 or not re.fullmatch(r"[0-9a-fA-F]{40}", hashes[0]):
        raise PackageError("Expected one CDHash for the signed macOS executable")
    return kind, hashes[0].lower()


def verify_macos_ad_hoc_signature(bundle: Path) -> str:
    kind, cdhash = verify_macos_signature(bundle)
    if kind != "ad-hoc":
        raise PackageError("Expected an ad-hoc macOS bundle signature")
    return cdhash


def parse_macos(architectures: str, libraries: str, commands: str) -> BinaryInfo:
    arches = architectures.strip().split()
    if len(arches) != 1 or arches[0] not in {"arm64", "x86_64"}:
        raise PackageError("Build a separate thin arm64 or x86_64 binary for each macOS archive")
    dependencies = {}
    for line in libraries.splitlines()[1:]:
        match = re.match(r"\s+(.+?)\s+\(compatibility version ", line)
        if match:
            path = match[1]
            dependencies[path] = path
    minimum = re.search(r"^\s*minos\s+([0-9.]+)\s*$", commands, re.M)
    if minimum is None:
        minimum = re.search(r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version ([0-9.]+)", commands)
    if minimum is None or not dependencies:
        raise PackageError("otool did not report a macOS deployment target and linked libraries")
    return BinaryInfo(arches[0], dependencies, minimum[1])


def parse_windows(headers: str, dependents: str) -> BinaryInfo:
    if re.search(r"\b8664 machine \(x64\)", headers, re.I):
        architecture = "x86_64"
    elif re.search(r"\bAA64 machine \(ARM64\)", headers, re.I):
        architecture = "arm64"
    else:
        raise PackageError("dumpbin did not report an x64 or ARM64 PE binary")
    dependencies = {m[1].lower(): None for m in re.finditer(r"^\s+([\w.+-]+\.dll)\s*$", dependents, re.M | re.I)}
    return BinaryInfo(architecture, dependencies)


def version_tuple(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


def same_version(a: str | None, b: str) -> bool:
    """Compare dotted versions, ignoring trailing zero parts (11.0 == 11 == 11.0.0)."""
    if a is None:
        return False
    def trim(value: str) -> list[int]:
        parts = list(version_tuple(value))
        while len(parts) > 1 and parts[-1] == 0:
            parts.pop()
        return parts
    return trim(a) == trim(b)


def parse_linux(headers: str, libraries: str, versions: str) -> BinaryInfo:
    machine = re.search(r"^\s*Machine:\s+(.+)$", headers, re.M)
    architecture = {"Advanced Micro Devices X86-64": "x86_64", "AArch64": "arm64"}.get(machine[1].strip() if machine else "")
    if architecture is None:
        raise PackageError("readelf did not report an x86_64 or AArch64 ELF binary")
    dependencies = {}
    for line in libraries.splitlines():
        match = re.match(r"\s*(\S+)\s+=>\s+(not found|\S+)", line)
        if match:
            dependencies[match[1]] = None if match[2] == "not found" else match[2]
        elif match := re.match(r"\s*(/\S+)\s+\(", line):
            dependencies[Path(match[1]).name] = match[1]
    abi = {}
    for name, version in re.findall(r"\b(GLIBC|GLIBCXX|CXXABI)_([0-9]+(?:\.[0-9]+)+)\b", versions):
        if name not in abi or version_tuple(version) > version_tuple(abi[name]):
            abi[name] = version
    return BinaryInfo(architecture, dependencies, abi_versions=abi)


def inspect_binary(path: Path, platform: str) -> BinaryInfo:
    # Commands inspect the actual built file, rather than trusting its filename.
    if platform == "macos":
        return parse_macos(run_tool("lipo", "-archs", str(path)), run_tool("otool", "-L", str(path)), run_tool("otool", "-l", str(path)))
    if platform == "windows":
        return parse_windows(run_tool("dumpbin", "/headers", str(path)), run_tool("dumpbin", "/dependents", str(path)))
    return parse_linux(run_tool("readelf", "-h", str(path)), run_tool("ldd", str(path)), run_tool("readelf", "--version-info", str(path)))


# OS DLLs stay external. VC++ redistributable DLLs deliberately are not on this list.
WINDOWS_SYSTEM_DLLS = set("""
advapi32 avrt bcrypt bcryptprimitives cfgmgr32 combase comctl32 comdlg32 crypt32
cryptbase d2d1 d3d11 d3d12 d3dcompiler_47 dbghelp dcomp dnsapi dsound dwmapi dwrite
dxcore dxgi gdi32 gdi32full hid imm32 iphlpapi kernel32 kernelbase mf mfplat mfreadwrite
mfuuid mmdevapi msimg32 msvcrt ncrypt netapi32 ntdll ole32 oleacc oleaut32 opengl32 powrprof
propsys psapi rpcrt4 sechost secur32 setupapi shell32 shcore shlwapi synchronization
ucrtbase uiautomationcore user32 userenv uxtheme version winhttp wininet winmm winspool wintrust
winusb wldap32 ws2_32 wtsapi32
""".split())


def system_dependency(name: str, resolved: str | None, platform: str) -> bool:
    if platform == "windows":
        return name.lower().startswith(("api-ms-win-", "ext-ms-win-")) or name.lower().removesuffix(".dll") in WINDOWS_SYSTEM_DLLS
    if resolved is None or "/../" in resolved or "/./" in resolved:
        return False
    roots = ("/System/Library/", "/usr/lib/") if platform == "macos" else ("/lib/", "/lib64/", "/usr/lib/", "/usr/lib64/")
    return resolved.startswith(roots)


def library_candidates(files: list[Path], directories: list[Path], platform: str) -> dict[str, Path]:
    if platform == "macos" and (files or directories):
        raise PackageError("macOS packaging requires system-only dylibs; rebuild without external OpenSSL")
    for directory in directories:
        if not directory.is_dir():
            raise PackageError(f"Runtime directory does not exist: {directory}")
        files = [*files, *(p for p in directory.iterdir() if p.is_file() and (p.suffix.lower() == ".dll" if platform == "windows" else ".so" in p.name))]
    candidates = {}
    for path in files:
        if not path.is_file() or not re.fullmatch(r"[A-Za-z0-9_.+-]+", path.name):
            raise PackageError(f"Invalid runtime library: {path}")
        key = path.name.lower() if platform == "windows" else path.name
        if key in candidates and candidates[key].resolve() != path.resolve():
            raise PackageError(f"Ambiguous runtime library: {path.name}")
        candidates[key] = path
    return candidates


def runtime_closure(binary: Path, platform: str, architecture: str, candidates: dict[str, Path], cuda12=False, dynamic_libraries=None) -> tuple[BinaryInfo, dict[str, Path], list[str], dict[str, str]]:
    main = inspect_binary(binary, platform)
    bundled = dict(dynamic_libraries or {})
    pending = [(binary, main)] + [(path, inspect_binary(path, platform)) for path in bundled.values()]
    system = set(); abi = {}
    while pending:
        path, info = pending.pop()
        if info.architecture != architecture:
            raise PackageError(f"Architecture mismatch: {path.name} is {info.architecture}, requested {architecture}")
        for name, version in info.abi_versions.items():
            if name not in abi or version_tuple(version) > version_tuple(abi[name]):
                abi[name] = version
        for name, resolved in info.dependencies.items():
            key = name.lower() if platform == "windows" else name
            if cuda12 and key in CUDA_LIBRARIES[platform]:
                system.add(key)
            elif key in candidates and not system_dependency(name, resolved, platform):
                if key not in bundled:
                    dependency = candidates[key]
                    bundled[key] = dependency
                    if len(bundled) > 128:
                        raise PackageError("Unexpectedly large native runtime dependency graph")
                    pending.append((dependency, inspect_binary(dependency, platform)))
            elif system_dependency(name, resolved, platform):
                system.add(name if platform == "windows" else Path(name).name)
            else:
                raise PackageError(f"Unresolved/non-system dependency {name!r}; provide its exact runtime directory or library")
    return main, bundled, sorted(system), abi


def sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_file(path: Path, data: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data); path.chmod(mode)


def bundle_mp3_sources(source_root: Path, destination: Path, commit: str) -> None:
    locked = tomllib.loads((source_root / "app/Cargo.lock").read_text(encoding="utf-8"))["package"]
    names = {"mp3lame-encoder", "mp3lame-sys"}
    packages = [p for p in locked if p["name"] in names]
    if not packages:
        return
    if len(packages) != 2 or {p["name"] for p in packages} != names:
        raise PackageError("Expected one locked version of each LAME component")
    sources = source_root / "packaging/lame"
    for p in packages:
        if p.get("source") != "registry+https://github.com/rust-lang/crates.io-index" or not re.fullmatch(r"[0-9][0-9A-Za-z.+-]*", p["version"]):
            raise PackageError("MP3 codec source does not match the crates.io distribution recipe")
        name = f"{p['name']}-{p['version']}"
        archive = sources / f"{name}.crate"
        if not archive.is_file() or sha256(archive) != p.get("checksum"):
            raise PackageError(f"Missing or mismatched locked codec source {archive.name}")
        write_file(destination / archive.name, archive.read_bytes())
        if p["name"] == "mp3lame-sys":
            with tarfile.open(archive, "r:gz") as src:
                for item, notice in (("LICENSE", "LGPL-3.0.txt"), ("lame-4.0/COPYING", "LAME-COPYING.txt"), ("lame-4.0/LICENSE", "LAME-LICENSE.txt")):
                    write_file(destination / notice, src.extractfile(f"{name}/{item}").read())
    for notice in ("GPL-3.0.txt", "README.md"):
        write_file(destination / notice, (sources / notice).read_bytes())
    write_file(destination / "recordbox-source.txt", f"https://github.com/fantuz/recordbox/archive/{commit}.tar.gz\n".encode())


POSIX_EXECUTABLES = {
    "macos": {MACOS_ENTRYPOINT, "Contents/Resources/extras/prolink/prolink",
              "Contents/Resources/extras/rekordbox-db-helper/rekordbox-db-helper",
              "Contents/Resources/extras/rekordbox-db-helper/schedule-macos.sh"},
    "linux": {"recordbox", "bin/recordbox", "extras/prolink/prolink",
              "extras/rekordbox-db-helper/rekordbox-db-helper",
              "tools/recordbox-linux-audio-check.sh"},
}
# Linux diagnostic files and accessibility notices, with source locations,
# archive modes and labels for errors.
LINUX_AUDIO_CHECK = "packaging/linux/recordbox-linux-audio-check.sh"
LINUX_LATENCY_GUIDE = "docs/LINUX-LOW-LATENCY.md"
LINUX_TOOLS = {
    "tools/recordbox-linux-audio-check.sh": (LINUX_AUDIO_CHECK, 0o755, "Linux audio check"),
    "LINUX-LOW-LATENCY.md": (LINUX_LATENCY_GUIDE, 0o644, "Linux low-latency guide"),
    "runtime-notices/zbus/LICENSE-MIT.txt": ("app/vendor/accesskit/ZBUS-LICENSE-MIT", 0o644, "zbus and zvariant license"),
    "runtime-notices/accesskit/LICENSE-MIT.txt": ("app/vendor/accesskit/LICENSE-MIT", 0o644, "AccessKit license"),
    "runtime-notices/accesskit/LICENSE.chromium": (
        "app/vendor/accesskit/LICENSE.chromium", 0o644, "Chromium accessibility license"),
    "runtime-notices/accesskit/RECORD_BOX_PATCH.md": (
        "app/vendor/accesskit/RECORD_BOX_PATCH.md", 0o644, "AccessKit adapter patch notice"),
}


def distribution_mode(path: Path, platform: str, bundle: Path | None = None) -> int:
    """Use the same permissions for the manifest and the archive entry."""
    if path.is_dir(): return 0o755
    if platform == "windows": return 0o755 if path.name.lower() in {"recordbox.exe", "prolink.exe", "prolink-offline.exe", "rekordbox-db-helper.exe"} else 0o644
    if sys.platform == "win32" and bundle is not None:
        # Windows chmod cannot store the staged POSIX execute bits. Match full
        # member paths so similarly named resources remain non-executable.
        return 0o755 if path.relative_to(bundle).as_posix() in POSIX_EXECUTABLES[platform] else 0o644
    return stat.S_IMODE(path.stat().st_mode)


def archive_bundle(bundle: Path, archive: Path, platform: str) -> None:
    paths = [bundle, *sorted(bundle.rglob("*"))]
    if any(path.is_symlink() for path in paths):
        raise PackageError("Bundle symlinks are not supported")
    if platform != "linux":
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as output:
            for path in paths:
                name = path.relative_to(bundle.parent).as_posix() + ("/" if path.is_dir() else "")
                entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0)); entry.create_system = 3
                entry.external_attr = ((stat.S_IFDIR if path.is_dir() else stat.S_IFREG) | distribution_mode(path, platform, bundle)) << 16
                entry.compress_type = zipfile.ZIP_DEFLATED
                output.writestr(entry, b"" if path.is_dir() else path.read_bytes())
    else:
        with archive.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as compressed, tarfile.open(fileobj=compressed, mode="w", format=tarfile.PAX_FORMAT) as output:
            for path in paths:
                entry = tarfile.TarInfo(path.relative_to(bundle.parent).as_posix()); entry.mtime = 0
                entry.mode = distribution_mode(path, platform, bundle)
                if path.is_dir():
                    entry.type = tarfile.DIRTYPE; output.addfile(entry)
                else:
                    entry.size = path.stat().st_size
                    with path.open("rb") as stream: output.addfile(entry, stream)


LINUX_LAUNCHER = b'''#!/bin/sh
set -eu
bundle_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export LD_LIBRARY_PATH="$bundle_dir/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$bundle_dir/bin/recordbox" "$@"
'''
# The CUDA 12 archive links NVIDIA's libraries. Without them the loader refuses to start the
# program, so the launcher names what is missing and the download to use instead.
LINUX_CUDA_CHECK = b'''if command -v ldd >/dev/null 2>&1; then
  missing=$(ldd "$bundle_dir/bin/recordbox" 2>/dev/null | awk '/not found/ {print $1}' | tr '\\n' ' ')
  if [ -n "$missing" ]; then
    standard=$(basename "$bundle_dir" | sed 's/-cuda12$//')
    echo "recordbox: this CUDA 12 download needs NVIDIA's driver and the CUDA 12.9 runtime libraries." >&2
    echo "Missing: $missing" >&2
    echo "Install the NVIDIA driver (R575 or newer) and the CUDA Toolkit 12.9 runtime, or use $standard instead." >&2
    exit 127
  fi
fi
'''


LINUX_RUNTIME_CHECK = b'''if [ "${1:-}" = "--linux-runtime-check" ]; then
  binary="$bundle_dir/bin/recordbox"
  host_arch=$(uname -m)
  if [ "$host_arch" != x86_64 ]; then
    echo "recordbox: this package is for x86_64; Linux reports $host_arch." >&2
    exit 1
  fi
  if [ ! -x "$binary" ]; then
    echo "recordbox: the packaged executable is missing or not executable; extract the entire archive." >&2
    exit 1
  fi
  if ! command -v ldd >/dev/null 2>&1; then
    echo "recordbox: ldd is unavailable; linked runtimes could not be checked." >&2
    exit 1
  fi
  if ! report=$(LC_ALL=C ldd "$binary" 2>&1); then
    printf '%s\\n' "$report" >&2
    echo "recordbox: the Linux loader could not inspect this build; check the distribution and archive requirements." >&2
    exit 1
  fi
  if printf '%s\\n' "$report" | grep -Fq 'not found'; then
    printf '%s\\n' "$report" >&2
    echo "recordbox: a linked runtime or required ABI version is missing." >&2
    exit 1
  fi
  echo "recordbox: linked Linux runtimes were found."
  if [ -z "${DISPLAY:-}" ] && [ -z "${WAYLAND_DISPLAY:-}" ] && [ -z "${WAYLAND_SOCKET:-}" ]; then
    echo "recordbox: no X11/Wayland desktop session variables found; launch from a graphical desktop." >&2
    exit 1
  fi
  echo "recordbox: desktop session variables are set; graphics and audio are not probed."
  exit 0
fi
'''


def linux_launcher(cuda12=False):
    head, tail = LINUX_LAUNCHER.split(b"exec ", 1)
    # Manage the desktop entry without loading any bundled libraries, probing
    # CUDA or launching Recordbox. Normal launches still need only /bin/sh.
    start, env = head.split(b"export LD_LIBRARY_PATH", 1)
    desktop = Path(__file__).with_name("linux_desktop.py").read_text(encoding="utf-8").encode()
    command = b"""case "${1:-}" in
  --install-desktop-entry|--remove-desktop-entry)
    if [ "$#" -ne 1 ] || ! command -v python3 >/dev/null 2>&1; then
      echo "recordbox: menu registration requires Python 3 and takes no extra arguments." >&2
      exit 1
    fi
    exec python3 -I - "$bundle_dir" "$1" <<'RECORDBOX_DESKTOP'
""" + desktop + b"""
RECORDBOX_DESKTOP
    ;;
esac
"""
    return (start + command + b"export LD_LIBRARY_PATH" + env + LINUX_RUNTIME_CHECK
            + (LINUX_CUDA_CHECK if cuda12 else b"") + b"exec " + tail)


PROLINK_FILES = {"prolink": 0o755, "README.txt": 0o644, "COPYING": 0o644, "prolink-source.tar.gz": 0o644}


def copy_prolink_companion(source: Path, target: Path, *, wired_windows=False) -> None:
    files = dict(PROLINK_FILES)
    if wired_windows:
        files["prolink.exe"] = files.pop("prolink")
        files["prolink-offline.exe"] = 0o755
    if source.is_symlink() or not source.is_dir() or {entry.name for entry in source.iterdir()} != set(files):
        raise PackageError("Incomplete or unexpected prolink companion files")
    for name, mode in files.items():
        path = source / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise PackageError(f"Invalid prolink companion file: {name}")
    for name, mode in files.items():
        write_file(target / name, (source / name).read_bytes(), mode)


def build_archive(binary: Path, source_root: Path, output: Path, platform: str, architecture: str, source_commit: str,
                  runtime_files: list[Path] | None = None, runtime_dirs: list[Path] | None = None,
                  runtime_notices: list[Path] | None = None, cuda12=False, directml=None, vulkan=False,
                  *, macos_ad_hoc_sign=False, macos_minimum: str | None = None, asio=False, winml=None, prolink_companion: Path | None = None,
                  db_helper: Path | None = None, macos_identity: MacosIdentity | None = None,
                  macos_hardened_runtime=False) -> dict:
    if platform not in {"macos", "windows", "linux"} or architecture not in {"arm64", "x86_64"}:
        raise PackageError("Unsupported platform or architecture")
    if macos_ad_hoc_sign and macos_identity is not None:
        raise PackageError("Choose either an ad-hoc or a Developer ID macOS signature")
    if macos_hardened_runtime and not macos_ad_hoc_sign:
        # Developer ID builds always have the hardened runtime; this is for CI's ad-hoc launch check.
        raise PackageError("--macos-hardened-runtime adds the hardened runtime to the ad-hoc seal only")
    # Either signature seals the bundle; only Developer ID builds go on to notarization.
    macos_sealed = macos_ad_hoc_sign or macos_identity is not None
    if prolink_companion is not None:
        if (platform, architecture) not in {("linux", "x86_64"), ("macos", "x86_64"), ("macos", "arm64"), ("windows", "x86_64"), ("windows", "arm64")}:
            raise PackageError("The prolink companion is unavailable for this platform and architecture")
        if platform == "macos" and not macos_sealed:
            raise PackageError("The macOS prolink companion requires both binaries to be signed")
    if macos_sealed and platform != "macos":
        raise PackageError("Ad-hoc and Developer ID bundle signing are only supported on macOS")
    if db_helper is not None and cuda12:
        # The helper has no GPU code: CUDA 12 users take the standalone helper ZIP for their
        # platform, which release verification pairs with the standard archive (#238).
        raise PackageError("Only standard archives embed rekordbox-db-helper; CUDA 12 archives use the standalone ZIP")
    if macos_minimum is not None and (platform != "macos" or not re.fullmatch(r"\d+(?:\.\d+){0,2}", macos_minimum)):
        raise PackageError("A required macOS minimum needs a macOS package and a version such as 11.0")
    # ASIO builds link Steinberg's ASIO SDK under its GPLv3 option, so their archives carry the
    # GPLv3 text. Before 0.10.0 ASIO was a separate standard Windows x64 archive; from 0.10.0
    # every Windows x64 archive includes it.
    try:
        early_version = read_release_version(source_root)
    except PackageError:
        early_version = "0"  # Reported below, after the source commit check.
    if asio and (platform != "windows" or architecture != "x86_64" or vulkan
                 or (not consolidated(early_version) and (cuda12 or directml is not None or winml is not None))):
        raise PackageError("The ASIO package requires a separate standard Windows x86_64 build")
    if consolidated(early_version) and platform == "windows" and architecture == "x86_64" and not asio:
        raise PackageError("From 0.10.0 every Windows x64 archive includes ASIO outputs")
    if directml is not None and winml is not None:
        raise PackageError("Package either the DirectML or the Windows ML runtime")
    if asio and not any(notice.name == "COPYING-GPL-3.0.txt" for notice in runtime_notices or []):
        raise PackageError("The ASIO package must carry the GPLv3 text as the runtime notice COPYING-GPL-3.0.txt")
    if not re.fullmatch(r"(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})", source_commit):
        raise PackageError("Provide the full Git source commit")
    if not binary.is_file() or binary.is_symlink():
        raise PackageError("The built executable must be a regular file")
    manifest_path = source_root / "app/Cargo.toml"
    version = read_release_version(source_root)
    candidates = library_candidates(runtime_files or [], runtime_dirs or [], platform)
    if vulkan:
        if platform != "linux" or architecture != "x86_64" or cuda12 or directml is not None:
            raise PackageError("The Vulkan build requires a separate Linux x86_64 build")
        check_vulkan_binary(binary, source_root)
    if consolidated(version) and platform == "linux" and architecture == "x86_64" and not cuda12 and not vulkan:
        raise PackageError("From 0.10.0 the Linux x64 archive includes Vulkan STEMS")
    if consolidated(version) and platform == "windows" and architecture == "x86_64" and not cuda12 and winml is None:
        raise PackageError("From 0.10.0 the Windows x64 archive includes the Windows ML runtime")
    if cuda12 and (platform not in cuda_platforms(version) or architecture != "x86_64"):
        raise PackageError("Unsupported CUDA package target")
    dynamic = {}
    if directml is not None:
        if cuda12 or platform != "windows" or architecture != "x86_64" or not has_directml(version):
            raise PackageError("Unsupported DirectML package target")
        directml_runtime.verify(directml)
        check_directml_binary(binary)
        dynamic = {name: directml / name for name in directml_runtime.LIBRARIES}
        candidates.update(dynamic)
    if winml is not None:
        if cuda12 or platform != "windows" or architecture != "x86_64" or not consolidated(version):
            raise PackageError("Unsupported Windows ML package target")
        try:
            winml_runtime.verify(winml)
        except ValueError as error:
            raise PackageError(str(error)) from error
        check_directml_binary(binary)
        dynamic = {name.lower(): winml / name for name in winml_runtime.LIBRARIES}
        candidates.update(dynamic)
    info, bundled, system, abi = runtime_closure(binary, platform, architecture, candidates, cuda12, dynamic)
    helper_libraries = {}
    if db_helper is not None:
        if db_helper.is_symlink() or not db_helper.is_file():
            raise PackageError("The rekordbox-db-helper executable must be a regular file")
        # The helper sits in its own folder, so it carries the DLLs it needs instead of
        # relying on Recordbox's; on macOS and Linux it uses system libraries only.
        helper_info, helper_libraries, _, _ = runtime_closure(db_helper, platform, architecture, candidates)
        if platform == "macos" and not same_version(helper_info.minimum_macos, macos_minimum or info.minimum_macos):
            raise PackageError("The rekordbox-db-helper deployment target does not match Recordbox")
        if platform == "macos" and not macos_sealed:
            raise PackageError("The macOS rekordbox-db-helper requires ad-hoc signing")
        if macos_identity is not None:
            # Signed once, before this archive and the standalone ZIP are built, so both carry
            # identical bytes; a second timestamped signature would differ.
            verify_macos_developer_id(db_helper, macos_identity)
    if macos_minimum is not None and not same_version(info.minimum_macos, macos_minimum):
        # The deployment target the build pinned. A higher one would make the app refuse to
        # open on macOS versions the release still claims to support.
        raise PackageError(f"The binary requires macOS {info.minimum_macos}; the build pinned {macos_minimum}")
    if cuda12:
        check_cuda_binary(binary, info.dependencies, platform)
        if platform == "windows" and consolidated(version):
            check_cuda_delay_load(run_tool("dumpbin", "/dependents", str(binary)))
    label = f"Recordbox-{version}-{platform}-{architecture}"
    if cuda12:
        label += "-cuda12"
    elif not consolidated(version):
        if vulkan:
            label += "-vulkan"
        elif directml:
            label += "-directml"
        if asio:
            label += "-asio"
    bundle_name = "Recordbox.app" if platform == "macos" else label
    archive_name = label + (".tar.gz" if platform == "linux" else ".zip")
    output.mkdir(parents=True, exist_ok=True)
    for name in (bundle_name, archive_name, archive_name + ".sha256"):
        if (output / name).exists() or (output / name).is_symlink():
            raise PackageError(f"Output already exists; use a fresh output directory: {name}")
    with tempfile.TemporaryDirectory(prefix=".recordbox-package-", dir=output) as temporary:
        staging = Path(temporary); bundle = staging / bundle_name; bundle.mkdir()
        resources = bundle / "Contents/Resources" if platform == "macos" else bundle
        executable = MACOS_ENTRYPOINT if platform == "macos" else "recordbox.exe" if platform == "windows" else "bin/recordbox"
        executable_bytes = binary.read_bytes()
        write_file(bundle / executable, executable_bytes, 0o755)
        if platform == "macos":
            numeric_version = version.split("-", 1)[0].split("+", 1)[0]
            plist = {"CFBundleName": "Recordbox", "CFBundleDisplayName": "Recordbox", "CFBundleIdentifier": "io.github.adamsardo.recordbox",
                     "CFBundleExecutable": "recordbox", "CFBundlePackageType": "APPL", "CFBundleShortVersionString": numeric_version,
                     "CFBundleVersion": numeric_version, "LSMinimumSystemVersion": info.minimum_macos,
                     "LSApplicationCategoryType": "public.app-category.music", "NSHighResolutionCapable": True,
                     "NSAppleEventsUsageDescription": MACOS_APPLE_EVENTS_USAGE}
            write_file(bundle / "Contents/Info.plist", encode_macos_plist(plist))
            write_file(bundle / "Contents/PkgInfo", b"APPL????")
        if platform == "linux":
            write_file(bundle / "recordbox", linux_launcher(cuda12 and consolidated(version)), 0o755)
            (bundle / "lib").mkdir()
            for packaged, (original, mode, _) in LINUX_TOOLS.items():
                path = source_root / original
                if path.is_symlink() or not path.is_file() or not path.stat().st_size:
                    raise PackageError(f"The Linux archive needs {original}")
                write_file(bundle / packaged, path.read_bytes(), mode)
        if prolink_companion is not None:
            companion = resources / "extras/prolink"
            copy_prolink_companion(prolink_companion, companion, wired_windows=platform == "windows")
            if platform == "macos":
                prolink_exe = companion / "prolink"
                prolink_info = inspect_binary(prolink_exe, platform)
                if prolink_info.architecture != architecture or not same_version(prolink_info.minimum_macos, macos_minimum or info.minimum_macos):
                    raise PackageError("The macOS prolink architecture or deployment target does not match Recordbox")
                macos_codesign(prolink_exe, macos_identity, hardened_runtime=macos_hardened_runtime)
            if platform == "windows":
                for name in ("prolink.exe", "prolink-offline.exe"):
                    if inspect_binary(companion / name, platform).architecture != architecture:
                        raise PackageError(f"The {name} companion has the wrong Windows architecture")
        if db_helper is not None:
            helper_dir = resources / "extras" / db_helper_kit.KIT_DIR
            try:
                db_helper_kit.assemble(helper_dir, db_helper, helper_libraries, source_root, platform)
            except ValueError as error:
                raise PackageError(str(error)) from error
            if platform == "macos" and macos_identity is None:
                helper_exe = helper_dir / db_helper_kit.executable_name(platform)
                macos_codesign(helper_exe, hardened_runtime=macos_hardened_runtime)
        for name, path in sorted(bundled.items()):
            write_file(bundle / ("lib" if platform == "linux" else "") / name, path.read_bytes(), 0o644)
        write_file(resources / "LICENSE.txt", (source_root / "LICENSE").read_bytes())
        credits = source_root / "docs/LICENSING-AND-CREDITS.md"
        if credits.is_file():
            write_file(resources / credits.name, credits.read_bytes())
        if directml:
            write_file(resources / "DIRECTML.md", (source_root / "docs/DIRECTML.md").read_bytes())
            for name in directml_runtime.FILES:
                if name not in dynamic:
                    write_file(resources / "runtime-notices" / name, (directml / name).read_bytes())
        if winml is not None:
            write_file(resources / "WINML.md", (source_root / "docs/WINML.md").read_bytes())
            write_file(resources / "DIRECTML.md", (source_root / "docs/DIRECTML.md").read_bytes())
            for name in winml_runtime.FILES:
                if name not in winml_runtime.LIBRARIES:
                    write_file(resources / "runtime-notices" / name, (winml / name).read_bytes())
        if cuda12:
            write_file(resources / "CUDA12.md", (source_root / "docs/CUDA12.md").read_bytes())
        if vulkan:
            write_file(resources / "VULKAN.md", (source_root / "docs/VULKAN.md").read_bytes())
        write_file(resources / "Inter-NOTICE.txt", (source_root / "app/assets/fonts/README.txt").read_bytes())
        write_file(resources / "Inter-OFL.txt", (source_root / "packaging/Inter-OFL.txt").read_bytes())
        bundle_mp3_sources(source_root, resources / "runtime-notices/LAME", source_commit.lower())
        # Plain CSV data, separate from the application executable. Preserve
        # notices both with the removable data and in the notice collection.
        mixxx = source_root / "app/src/midi/profiles/mixxx"
        profiles = sorted(mixxx.glob("*.csv"))
        if profiles and not all((mixxx / name).is_file() for name in ("NOTICE.md", "GPL-2.0.txt")):
            raise PackageError("Mixxx profiles require their attribution and licence files")
        data = resources / "controller-profiles" / "mixxx"
        for path in profiles:
            mapping = path.read_bytes()
            if not mapping or mapping in executable_bytes:
                raise PackageError(f"Empty or compiled-in Mixxx profile: {path.name}")
            write_file(data / path.name, mapping)
        del executable_bytes
        for name in ("NOTICE.md", "GPL-2.0.txt"):
            if (mixxx / name).is_file():
                contents = (mixxx / name).read_bytes()
                write_file(resources / "runtime-notices/Mixxx-controller-profiles" / name, contents)
                if profiles:
                    write_file(data / name, contents)
        for index, notice in enumerate(runtime_notices or [], 1):
            if not notice.is_file() or not re.fullmatch(r"[A-Za-z0-9_.+-]+", notice.name):
                raise PackageError(f"Invalid runtime notice: {notice}")
            write_file(resources / "runtime-notices" / f"{index}-{notice.name}", notice.read_bytes())
        if macos_identity is not None:
            distribution = MACOS_DEVELOPER_ID_DISTRIBUTION
            signing_note = ("The macOS bundle is signed with an Apple Developer ID and was released only after Apple "
                            "notarized it; the ticket is stapled to the app.\n")
        elif macos_ad_hoc_sign:
            distribution = MACOS_AD_HOC_DISTRIBUTION
            signing_note = "The macOS bundle is ad-hoc signed. It has no Apple Developer ID signature or notarization ticket.\n"
        else:
            distribution = UNSIGNED_DISTRIBUTION
            signing_note = "No signing or notarization step was performed by this packager.\n"
        # The stapled ticket does not exist yet; only the signature files are left out here.
        signature_files = distribution_signature_files(distribution, platform) - {MACOS_STAPLED_TICKET}
        write_file(resources / "DISTRIBUTION.txt", (
            "Built from the source revision in runtime-manifest.json. " + signing_note +
            "No user library, audio, model checkpoints or cached data are included.\n").encode())
        # The completed manifest is sealed by codesign, which updates the executable
        # and creates CodeResources. Hash those files in the final archive checksum.
        files = []
        for path in sorted(bundle.rglob("*")):
            if path.is_dir(): path.chmod(0o755)
            elif (name := path.relative_to(bundle).as_posix()) not in signature_files:
                files.append({"path": name, "sha256": sha256(path), "size": path.stat().st_size, "mode": f"{distribution_mode(path, platform, bundle):04o}"})
        bundle.chmod(0o755)
        metadata = {"schema": 1, "product": "Recordbox", "version": version,
                    "source": {"commit": source_commit.lower(), "cargo_manifest_sha256": sha256(manifest_path), "cargo_lock_sha256": sha256(source_root / "app/Cargo.lock")},
                    "target": {"platform": platform, "architecture": architecture, "minimum_macos": info.minimum_macos, "abi_versions": abi},
                    "entrypoint": executable if platform != "linux" else "recordbox",
                    "runtime": {"system_dependencies": system, "bundled_libraries": sorted(bundled)},
                    "distribution": dict(distribution), "files": files}
        if directml:
            metadata["target"]["stems"] = "directml-radeon"
        if winml is not None:
            metadata["target"]["stems"] = "windows-ml"
        if cuda12:
            metadata["target"]["stems"] = "cuda12-sm61"
        if vulkan:
            metadata["target"]["stems"] = "vulkan"
        if asio:
            metadata["target"]["audio"] = "asio"
        write_file(resources / "runtime-manifest.json", (json.dumps(metadata, indent=2, sort_keys=True) + "\n").encode())
        if macos_ad_hoc_sign:
            entitlements = macos_bundle_entitlement_options() if macos_hardened_runtime else ()
            run_tool("/usr/bin/codesign", "--force", *macos_ad_hoc_options(macos_hardened_runtime), *entitlements, str(bundle))
            verify_macos_ad_hoc_signature(bundle)
            if macos_hardened_runtime and not re.search(
                    r"^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*\bruntime\b",
                    run_tool("/usr/bin/codesign", "--display", "--verbose=4", str(bundle)), re.M):
                raise PackageError("The ad-hoc seal does not carry the hardened runtime")
            if macos_hardened_runtime:
                verify_macos_bundle_entitlements(bundle)
        elif macos_identity is not None:
            run_tool("/usr/bin/codesign", "--force", "--sign", macos_identity.fingerprint, "--keychain", str(macos_identity.keychain),
                     "--options", "runtime", "--timestamp", *macos_bundle_entitlement_options(), str(bundle))
            verify_macos_signature(bundle, macos_identity)
            verify_macos_bundle_entitlements(bundle)
        archive = staging / archive_name; archive_bundle(bundle, archive, platform)
        checksum = sha256(archive)
        shutil.move(str(bundle), output / bundle_name); archive.replace(output / archive_name)
        write_file(output / (archive_name + ".sha256"), f"{checksum}  {archive_name}\n".encode())
    return {"archive": str(output / archive_name), "sha256": checksum, "bundle": str(output / bundle_name), "manifest": metadata}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path); parser.add_argument("--source-root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--output", type=Path); parser.add_argument("--platform", choices=["macos", "windows", "linux"])
    parser.add_argument("--arch", choices=["arm64", "x86_64"]); parser.add_argument("--source-commit")
    parser.add_argument("--directml-runtime", type=Path, help="Package Windows Radeon STEMS with the pinned runtime directory")
    parser.add_argument("--cuda12", action="store_true", help="Package the NVIDIA CUDA 12 STEMS variant")
    parser.add_argument("--winml-runtime", type=Path, help="Package the Windows x64 build with the pinned Windows ML runtime directory (0.10.0 and later)")
    parser.add_argument("--vulkan", action="store_true", help="Package the Linux Vulkan STEMS build")
    parser.add_argument("--asio", action="store_true", help="Package the Windows x86_64 build with ASIO outputs (GPLv3: pass COPYING-GPL-3.0.txt as a runtime notice)")
    parser.add_argument("--macos-ad-hoc-sign", action="store_true", help="Seal the macOS app bundle with an ad-hoc signature")
    parser.add_argument("--macos-hardened-runtime", action="store_true",
                        help="With --macos-ad-hoc-sign, give every executable the hardened runtime, so CI can launch the app as "
                             "Developer ID builds run (never published)")
    parser.add_argument("--macos-developer-id", metavar="SHA1", help="Seal it with this Developer ID Application certificate instead (needs --macos-team-id, --macos-keychain and an already Developer ID signed --db-helper); notarize with macos_signing.py afterwards")
    parser.add_argument("--macos-team-id", help="Apple team ID of the --macos-developer-id certificate")
    parser.add_argument("--macos-keychain", type=Path, help="Temporary keychain holding the --macos-developer-id identity")
    parser.add_argument("--macos-minimum", help="Require the macOS binary's deployment target (e.g. the pinned MACOSX_DEPLOYMENT_TARGET)")
    parser.add_argument("--check-version", action="store_true", help="Validate VERSION and Cargo versions without packaging")
    parser.add_argument("--tag", help="With --check-version, require the exact v<VERSION> release tag")
    parser.add_argument("--runtime-library", action="append", default=[], type=Path); parser.add_argument("--runtime-dir", action="append", default=[], type=Path)
    parser.add_argument("--runtime-notice", action="append", default=[], type=Path, help="License/notice accompanying a bundled runtime or embedded asset")
    parser.add_argument("--prolink-companion", type=Path, help="Standalone prolink directory, with GPL and corresponding source")
    parser.add_argument("--db-helper", type=Path, help="Built rekordbox-db-helper executable, packaged under extras/rekordbox-db-helper")
    args = parser.parse_args()
    packaging = (args.binary, args.output, args.platform, args.arch, args.source_commit)
    if args.tag is not None and not args.check_version: parser.error("--tag requires --check-version")
    developer_id = (args.macos_developer_id, args.macos_team_id, args.macos_keychain)
    if args.check_version and (any(value is not None for value in packaging) or args.runtime_library or args.runtime_dir or args.runtime_notice or args.cuda12 or args.directml_runtime or args.winml_runtime or args.vulkan or args.macos_ad_hoc_sign or args.macos_hardened_runtime or args.macos_minimum or args.asio or args.prolink_companion or args.db_helper or any(developer_id)):
        parser.error("--check-version cannot be combined with packaging arguments")
    if any(developer_id) and not all(developer_id):
        parser.error("--macos-developer-id, --macos-team-id and --macos-keychain go together")
    if not args.check_version and any(value is None for value in packaging):
        parser.error("packaging requires --binary, --output, --platform, --arch and --source-commit")
    try:
        if args.check_version:
            version = read_release_version(args.source_root.resolve())
            if args.tag is not None and not re.fullmatch("v" + re.escape(version), args.tag):
                raise PackageError(f"Release tag must be v{version}, received {args.tag!r}")
            print(json.dumps({"status": "passed", "version": version, "tag": args.tag}))
            return
        identity = MacosIdentity(args.macos_developer_id, args.macos_team_id, args.macos_keychain) if all(developer_id) else None
        result = build_archive(args.binary.resolve(), args.source_root.resolve(), args.output.resolve(), args.platform, args.arch, args.source_commit, args.runtime_library, args.runtime_dir, args.runtime_notice, args.cuda12, args.directml_runtime, args.vulkan, macos_ad_hoc_sign=args.macos_ad_hoc_sign, macos_hardened_runtime=args.macos_hardened_runtime, macos_minimum=args.macos_minimum, asio=args.asio, winml=args.winml_runtime, prolink_companion=args.prolink_companion, db_helper=args.db_helper, macos_identity=identity)
    except (ValueError, OSError, KeyError) as error:
        parser.exit(1, f"Packaging failed: {error}\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__": main()
