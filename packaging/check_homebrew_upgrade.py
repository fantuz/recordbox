"""Exercise both real Recordbox taps on an otherwise empty, disposable hosted Mac."""
import argparse
import os
import platform
import plistlib
import subprocess
import tempfile
from pathlib import Path
from uuid import uuid4

from upgrade_profiles import reopen, require, seed

TAPS = {
    "0.11.13": "3aeced844a46bb6d6f47d373bd5a8d232822472f",
    "0.11.14": "dd0955cee0b2af989953f50df4cc53bf06278a75",
}
OLD, NEW = TAPS
PATHS = ("Casks/recordbox-app.rb", "Formula/recordbox.rb")


def run(*args, read=False, timeout=300):
    result = subprocess.run(args, check=True, stdout=subprocess.PIPE if read else None, timeout=timeout)
    if read:
        return result.stdout.decode().strip()


def update(source, version):
    for name in PATHS:
        recipe = subprocess.check_output(["git", "show", f"{TAPS[version]}:{name}"], timeout=30)
        require(f'v{version}"'.encode() in recipe or f'version "{version}"'.encode() in recipe,
                f"Incorrect release pin in {name}")
        file = source / name
        file.parent.mkdir(exist_ok=True)
        file.write_bytes(recipe)
    run("git", "-C", source, "add", "--", *PATHS)
    run("git", "-C", source, "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
        "commit", "-qm", version)


def verify_app(app, arch, version, cask):
    binary = app / "Contents/MacOS/recordbox"
    require(binary.is_file(), "Missing installed app")
    run("lipo", binary, "-verify_arch", arch)
    run("codesign", "--verify", "--deep", "--strict", app)
    version_info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    require(version_info["CFBundleShortVersionString"] == version, "Incorrect bundle version")
    if cask:
        run("xattr", "-p", "com.apple.quarantine", app, read=True)
        run("xcrun", "stapler", "validate", app)
        run("spctl", "--assess", "--type", "execute", "--verbose=4", app)
    print(f"Verified Recordbox {version} on {arch}: {'quarantine, stapling and Gatekeeper' if cask else 'source build'}")
    return binary


def protection_markers():
    # Also check the actual cask's optional zap locations in the throwaway runner account.
    # Never request zap or write to existing data.
    library = Path.home() / "Library"
    paths = [library / "Application Support" / name / "upgrade-note" for name in ("PrepDeck", "Recordbox")]
    paths += [library / "Saved Application State/io.github.adamsardo.recordbox.savedState/upgrade-note",
              library / "Preferences/io.github.adamsardo.recordbox.plist"]
    markers = {}
    for path in paths:
        require(not path.is_symlink() and not path.parent.is_symlink(), "Linked application state")
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists():
            with path.open("xb") as stream:
                stream.write(plistlib.dumps({"UpgradeMarker": uuid4().hex}))
        markers[path] = path.read_bytes()
    return markers


def exercise(root, cask, arch):
    token = "recordbox-app" if cask else "recordbox"
    tap = "recordbox-ci/upgrade-" + uuid4().hex[:10] if cask else "fantuz/recordbox"
    package = f"{tap}/{token}"
    source, appdir, data = root / "tap", root / "Applications", root / "profiles"
    for path in (source, appdir, data):
        path.mkdir()
    base = Path(run("brew", "--caskroom" if cask else "--cellar", read=True)) / token
    require(not base.exists() and not base.is_symlink(), "Pre-existing Homebrew installation")
    if cask:
        os.environ["HOMEBREW_CASK_OPTS"] = f"--appdir={appdir}"
    run("git", "init", "-qb", "main", source)
    update(source, OLD)
    run("brew", "tap", tap, source.as_uri())
    clone = Path(run("brew", "--repository", tap, read=True))
    markers = {}
    app = None
    for action, version in (("install", OLD), ("upgrade", NEW)):
        if action == "upgrade":
            update(source, NEW)
            run("git", "-C", clone, "pull", "--ff-only", "origin", "main")
        for file in PATHS:
            require((clone / file).read_bytes() == (source / file).read_bytes(), "Unexpected tap revision")
        print(f"Running brew {action} for {package} {version}", flush=True)
        if cask:
            run("brew", action, "--cask", package, timeout=600)
            installed = appdir / "Recordbox.app"
            receipt = run("brew", "list", "--cask", "--versions", token, read=True)
            require(receipt.split() == [token, version], "Unexpected cask receipt: " + receipt)
        else:
            run("brew", action, "--build-from-source", package, timeout=3600)
            prefix = Path(run("brew", "--prefix", package, read=True))
            installed = prefix / "libexec/Recordbox.app"
            require(prefix.resolve().parent == base.resolve() and prefix.resolve().name == version,
                    "Homebrew did not activate the expected source keg")
            require((prefix / "bin/recordbox").samefile(installed / "Contents/MacOS/recordbox"),
                    "Command and app refer to different executables")
        if action == "upgrade" and cask:
            require(all(p.read_bytes() == content for p, content in markers.items()), "A zap location changed")
            print(f"Verified {len(markers)} external zap locations while the app was closed")
        require(app is None or app == installed, "Install path changed during upgrade")
        app = installed
        binary = verify_app(app, arch, version, cask)
        if version == OLD:
            seed(binary, data)
        else:
            reopen(binary, data)
        run("codesign", "--verify", "--deep", "--strict", app)
        if version == OLD and cask:
            # AppKit can clear Saved Application State on a normal launch. Only
            # compare its bytes across Homebrew's operation, with both apps closed.
            markers = protection_markers()
        print(f"Verified {token} {version} after exit")
    if cask:
        run("brew", "uninstall", "--cask", package)
        run("brew", "untap", tap)
    # The existing workflow tests the upgraded formula and checked-out cask next.
    print(f"PASS {token} {OLD} to {NEW} on {arch} macOS {platform.mac_ver()[0]}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=["cask", "formula"])
    args = parser.parse_args()
    arch = platform.machine()
    require(platform.system() == "Darwin" and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("BREW_TEST_RUNNER") == "github-hosted", "Use a disposable hosted Mac")
    require((os.environ["RUNNER_ARCH"], arch) in (("X64", "x86_64"), ("ARM64", "arm64")), "Wrong Mac architecture")
    require(run("sysctl", "-in", "sysctl.proc_translated", read=True) != "1", "Translated process")
    os.environ.update(HOMEBREW_NO_AUTO_UPDATE="1", HOMEBREW_NO_SUDO="1", HOMEBREW_NO_ANALYTICS="1")
    with tempfile.TemporaryDirectory(prefix="recordbox-upgrade-") as scratch:
        exercise(Path(scratch).resolve(), args.kind == "cask", arch)
