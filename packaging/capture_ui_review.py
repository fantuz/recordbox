"""Capture the pull-request UI review views locally with an unpackaged Linux executable (#328).

A fallback for refreshing the reviewed MIDI Template crops in packaging/ui-reference when the Linux
gallery's CI artifact cannot be downloaded. It runs packaging/smoke_app.py's capture_ui_review, the
loop the gallery runs, on a source build such as app/target/release/recordbox:

    python3 packaging/capture_ui_review.py --executable app/target/release/recordbox --output /tmp/ui-review --compare

The views need the gallery's X screen, so by default the script starts itself again under
`xvfb-run -a -s '-screen 0 2048x1200x24 -dpi 96'` (pass --current-display to use a display you
started with that screen). The executable sees the Mixxx controller profiles of this checkout through
RECORDBOX_MIXXX_PROFILES, as a source build must (docs/CONTROLLER-LIBRARY.md); without them the
Template menu silently lists only Recordbox templates. --compare sets GITHUB_EVENT_NAME=pull_request,
which turns on the comparison with the reviewed crops. A local capture never counts as the reviewed
renderer (smoke.json's `reviewed_renderer` stays false): the next CI gallery must pass before merge.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
MIXXX_PROFILES = ROOT / "app/src/midi/profiles/mixxx"
# The same screen as the gallery step in .github/workflows/build.yml: 1280×800 logical pixels at
# 150 % need 1920×1200 framebuffer pixels.
XVFB_SCREEN = "-screen 0 2048x1200x24 -dpi 96"
NESTED = "RECORDBOX_UI_REVIEW_UNDER_XVFB"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import smoke_app  # noqa: E402


def parse(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--executable", type=Path, required=True, help="An unpackaged Linux recordbox executable")
    parser.add_argument("--output", type=Path, required=True, help="A new or empty folder for the PNGs, logs and capture.json")
    parser.add_argument("--compare", action="store_true",
                        help="Compare the Template menu with the reviewed crops (sets GITHUB_EVENT_NAME=pull_request)")
    parser.add_argument("--mixxx-profiles", type=Path, default=MIXXX_PROFILES,
                        help="Mixxx CSV folder for RECORDBOX_MIXXX_PROFILES (default: this checkout's)")
    parser.add_argument("--timeout", type=int, default=45, help="Seconds per capture (the gallery uses 45)")
    parser.add_argument("--current-display", action="store_true",
                        help=f"Use $DISPLAY, which must already have the gallery's screen ({XVFB_SCREEN})")
    args = parser.parse_args(argv)
    if args.timeout < 1:
        parser.error("--timeout must be positive")
    args.executable = args.executable.resolve()
    if not args.executable.is_file() or not os.access(args.executable, os.X_OK):
        parser.error(f"--executable is not an executable file: {args.executable}")
    args.output = args.output.resolve()
    if args.output.exists() and (not args.output.is_dir() or any(args.output.iterdir())):
        parser.error(f"--output must be a new or empty folder: {args.output}")
    args.mixxx_profiles = args.mixxx_profiles.resolve()
    if not args.mixxx_profiles.is_dir() or not any(args.mixxx_profiles.glob("*.csv")):
        parser.error(f"--mixxx-profiles has no Mixxx CSV profiles: {args.mixxx_profiles}")
    return args


def environment(base: dict, mixxx_profiles: Path, compare: bool) -> dict:
    """The capture's environment: no inherited PREPDECK_ settings, software OpenGL, this checkout's Mixxx profiles."""
    env = {key: value for key, value in base.items() if not key.startswith("PREPDECK_") and key != NESTED}
    env.update(LIBGL_ALWAYS_SOFTWARE="1", WINIT_X11_SCALE_FACTOR="1", RECORDBOX_MIXXX_PROFILES=str(mixxx_profiles))
    if compare:
        env["GITHUB_EVENT_NAME"] = "pull_request"
    else:
        # Only the flag decides; an inherited value would turn the comparison on unasked.
        env.pop("GITHUB_EVENT_NAME", None)
    return env


def xvfb_command(argv: list[str], python: str = sys.executable) -> list[str]:
    """Start this script again inside the gallery's Xvfb screen."""
    return ["xvfb-run", "-a", "-s", XVFB_SCREEN, python, str(Path(__file__).resolve()), *argv, "--current-display"]


def main(argv: list[str] | None = None, *, capture=None, run=subprocess.run, which=shutil.which) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    args = parse(argv)
    if not args.current_display:
        if which("xvfb-run") is None:
            print("xvfb-run is missing: install Xvfb (apt install xvfb xauth) or pass --current-display", file=sys.stderr)
            return 2
        return run(xvfb_command(argv), env=dict(os.environ, **{NESTED: "1"}), check=False).returncode
    if not os.environ.get("DISPLAY"):
        print(f"--current-display needs DISPLAY set to an X screen like the gallery's ({XVFB_SCREEN})", file=sys.stderr)
        return 2
    env = environment(os.environ, args.mixxx_profiles, args.compare)
    args.output.mkdir(parents=True, exist_ok=True)
    capture = capture or smoke_app.capture_ui_review
    report = {"executable": str(args.executable), "mixxx_profiles": str(args.mixxx_profiles), "compare": args.compare,
              "xvfb_screen": XVFB_SCREEN if os.environ.get(NESTED) == "1" else "current display"}
    code = 0
    with tempfile.TemporaryDirectory(prefix="recordbox-ui-review ") as root:
        try:
            report["ui_review"] = capture(args.executable, args.output, Path(root), env, args.timeout)
            report["status"] = "passed"
        except smoke_app.PackageError as error:
            report.update(status="failed", error=str(error))
            print(f"UI review capture failed:\n{error}", file=sys.stderr)
            code = 1
    (args.output / "capture.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    views = report.get("ui_review", {})
    print(f"{len(views)} views in {args.output}; comparison {'on' if args.compare else 'off'}. "
          "A local capture is not the reviewed renderer: the next CI gallery must pass before merge.")
    return code


if __name__ == "__main__":
    sys.exit(main())
