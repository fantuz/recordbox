"""The native CI matrices, and the part of them a draft pull request runs.

A draft pull request runs the Linux and Windows x86_64 jobs only: no macOS runner and no ARM runner
(Apple Silicon or Windows on Arm). Marking the pull request ready for review runs every target, as do
pushes, tags and manual runs. A job-level `if:` cannot read `matrix`, so the workflows take their
`include:` lists from here instead of skipping steps on a runner they already hold.

    python3 -I packaging/ci_targets.py --draft true >> "$GITHUB_OUTPUT"
"""
from __future__ import annotations

import argparse
import json

# build.yml `packages`: the four standard archives. Mac jobs alternate images on reruns (#300, #308).
PACKAGES = (
    {"os": "macos-26", "retry_os": "macos-15", "platform": "macos", "arch": "arm64", "binary": "recordbox"},
    {"os": "macos-15-intel", "retry_os": "macos-26-intel", "platform": "macos", "arch": "x86_64", "binary": "recordbox"},
    {"os": "windows-2022", "platform": "windows", "arch": "x86_64", "binary": "recordbox.exe"},
    {"os": "ubuntu-22.04", "platform": "linux", "arch": "x86_64", "binary": "recordbox"},
)

# build.yml `windows_targets`: the native Windows on Arm archive (#86).
WINDOWS_TARGETS = (
    {"label": "arm64", "os": "windows-11-arm", "arch": "arm64", "rust_target": "aarch64-pc-windows-msvc",
     "triplet": "arm64-windows", "vc_host": "Hostarm64", "vc_target": "arm64",
     "vc_component": "Microsoft.VisualStudio.Component.VC.Tools.ARM64", "features": "rmx-hid,x1-usb", "audio": "",
     "artifact": "recordbox-windows-arm64"},
)

# db-helper.yml `build`.
DB_HELPER = (
    {"os": "ubuntu-22.04", "platform": "linux", "arch": "x86_64"},
    {"os": "macos-15", "platform": "macos", "arch": "arm64"},
    {"os": "windows-2022", "platform": "windows", "arch": "x86_64"},
)

MATRICES = {"package_targets": PACKAGES, "windows_targets": WINDOWS_TARGETS, "db_helper_targets": DB_HELPER}


def mac_or_arm(target: dict) -> bool:
    """A macOS image (Intel included) or an ARM runner, by any runner the target can ask for."""
    runners = [target[key] for key in ("os", "retry_os") if key in target]
    return (target.get("platform") == "macos" or target.get("arch") in ("arm64", "aarch64")
            or any(r.startswith("macos") or "-arm" in r or r.endswith("arm64") for r in runners))


def select(targets, draft: bool) -> list[dict]:
    return [dict(t) for t in targets if not (draft and mac_or_arm(t))]


def outputs(draft: bool) -> dict[str, str]:
    result = {"draft": "true" if draft else "false"}
    for name, targets in MATRICES.items():
        result[name] = json.dumps(select(targets, draft), separators=(",", ":"))
    return result


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--draft", required=True, choices=("true", "false"),
                        help="whether the run is for a draft pull request")
    args = parser.parse_args(argv)
    for name, value in outputs(args.draft == "true").items():
        print(f"{name}={value}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
