"""Inspect a Finder-launched Recordbox process without starting or modifying it."""

import argparse
import errno
import json
import os
from pathlib import Path
import platform
import re
import sys

if __name__ == "__main__" and sys.flags.safe_path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from build_archive import MACOS_ENTRYPOINT, PackageError, sha256, verify_macos_signature


class CheckError(Exception):
    """Fixed, public messages only. Native errors can contain user paths."""


def executable(pid):
    # libproc.h proc_pidpath, PROC_PIDPATHINFO_MAXSIZE = 4 * MAXPATHLEN.
    # Inspect the live executable rather than argv or another command-line launch.
    import ctypes
    query = ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidpath
    query.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
    query.restype = ctypes.c_int
    buf = ctypes.create_string_buffer(4096)
    if query(pid, buf, len(buf)) <= 0:
        raise CheckError("Cannot inspect that process. Check its PID and keep the app open.")
    return Path(os.fsdecode(buf.value))


def quarantined(path):
    try:
        os.getxattr(path, "com.apple.quarantine")
        return True
    except OSError as exc:
        if exc.errno in (getattr(errno, "ENOATTR", -1), getattr(errno, "ENODATA", -1)):
            return False
        return None  # Unknown, including access denied.


def launch_location(live, installed):
    if any(p.name == "d" and p.parent.parent.name == "AppTranslocation" for p in live.parents):
        return "translocated"
    return "installed" if live == installed else "different_copy"


def inspect(pid, app, download, expected_sha256, expected_cdhash):
    if not 0 < pid <= 2**31 - 1:
        raise CheckError("A positive Recordbox PID is required.")
    if not re.fullmatch("[0-9a-fA-F]{64}", expected_sha256) or not re.fullmatch("[0-9a-fA-F]{40}", expected_cdhash):
        raise CheckError("Expected a 64-digit download SHA-256 and a 40-digit executable CDHash.")
    if not download.is_file() or download.suffix.lower() not in (".zip", ".dmg"):
        raise CheckError("Select the original browser-downloaded ZIP or DMG.")
    digest = sha256(download)
    if digest != expected_sha256.lower():
        raise CheckError("Download differs from the published SHA-256.")

    app = app.resolve(strict=True)
    installed = app / MACOS_ENTRYPOINT
    live = executable(pid).resolve(strict=True)
    if not live.is_file() or live.parts[-3:] != Path(MACOS_ENTRYPOINT).parts or live.parents[2].suffix != ".app":
        raise CheckError("The PID does not identify the Recordbox app executable.")
    if app.suffix != ".app" or not installed.is_file() or installed.resolve() != installed:
        raise CheckError("Invalid installed app or executable.")
    location = launch_location(live, installed)
    # Ad-hoc up to the first notarized release, Developer ID from then on (#80).
    kinds = set()
    try:
        for bundle in {app, live.parents[2]}:
            kind, cdhash = verify_macos_signature(bundle)
            if cdhash != expected_cdhash.lower():
                raise CheckError("The installed or running app differs from the release CDHash.")
            kinds.add(kind)
    except PackageError:
        raise CheckError("The installed or running app failed the bundle seal check.") from None
    if len(kinds) != 1:
        raise CheckError("The installed and running apps carry different signatures.")
    binary = sha256(installed)
    if binary != sha256(live):
        raise CheckError("The two executables have different SHA-256 digests.")
    if executable(pid).resolve(strict=True) != live:
        raise CheckError("The process changed while being checked.")
    return {
        "macos": platform.mac_ver()[0],
        "location": location,
        "download_sha256": digest,
        "executable_sha256": binary,
        "cdhash": expected_cdhash.lower(),
        "signature": kinds.pop(),
        "seals_verified": True,
        "quarantine": {"download": quarantined(download), "installed": quarantined(app),
                       "running": quarantined(live.parents[2])},
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", required=True, type=int, help="Recordbox PID from Activity Monitor")
    parser.add_argument("--app", type=Path, default=Path("/Applications/Recordbox.app"))
    parser.add_argument("--download", type=Path, required=True, help="original ZIP or DMG")
    parser.add_argument("--sha256", required=True, help="published digest for this download")
    parser.add_argument("--cdhash", required=True, help="published CDHash for this architecture")
    args = parser.parse_args(argv)
    if sys.platform != "darwin":
        parser.error("Run this check on macOS.")
    try:
        result = inspect(args.pid, args.app, args.download, args.sha256, args.cdhash)
    except CheckError as error:
        parser.error(str(error))
    except (OSError, RuntimeError, UnicodeError):
        parser.error("Cannot read the download, installed bundle or running executable.")
    print(json.dumps(result, indent=2))
    return 0 if result["location"] == "installed" else 1


if __name__ == "__main__":
    sys.exit(main())
