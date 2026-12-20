"""Embedded in the Linux tarball launcher. Only runs on explicit user request."""

import os
from pathlib import Path
import sys
import tempfile


def desktop_arg(executable):
    # https://specifications.freedesktop.org/desktop-entry/latest/exec-variables.html
    # Exec quoting is decoded after desktop string escapes, then field codes.
    if not executable.startswith("/") or "=" in executable or not executable.isprintable():
        raise ValueError("Use an absolute path without '=' or control characters.")
    quoted = "".join(("\\" if char in '\\"$`' else "") + char for char in executable)
    quoted = quoted.replace("\\", "\\\\").replace("%", "%%")
    return f'"{quoted}"'


def entry(executable):
    return (
        "[Desktop Entry]\nType=Application\nName=Recordbox\n"
        f'Exec={desktop_arg(executable)}\n'
        "Icon=audio-x-generic\nTerminal=false\nCategories=AudioVideo;Audio;Music;\n"
    ).encode("utf-8")


def register(data_home, executable, *, remove):
    if not data_home.is_absolute():
        raise ValueError("Set XDG_DATA_HOME to an absolute directory.")
    folder = data_home / "applications"
    target = folder / "com.github.fantuz.recordbox.desktop"
    expected = entry(executable)
    if target.is_symlink():
        raise ValueError(f"Refusing to change a linked launcher at {target}")
    if target.exists():
        if not target.is_file() or target.stat().st_size != len(expected) or target.read_bytes() != expected:
            raise ValueError(f"An edited launcher or another installation already owns {target}")
        if remove:
            target.unlink()
    elif not remove:
        folder.mkdir(parents=True, exist_ok=True)
        # Publish complete contents without overwriting a concurrent installation.
        with tempfile.TemporaryDirectory(dir=folder) as staging:
            staged = Path(staging) / "entry"
            staged.write_bytes(expected)
            os.link(staged, target)
    return target


if __name__ == "__main__":
    try:
        bundle = Path(sys.argv[1])
        remove = sys.argv[2] == "--remove-desktop-entry"
        if not remove and not os.access(bundle / "bin/recordbox", os.X_OK):
            raise ValueError("Extract the complete tarball before installing the menu entry.")
        home = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
        path = register(home, str(bundle / "recordbox"), remove=remove)
        print("Menu entry removed." if remove else f"Recordbox menu entry installed at {path}")
    except (OSError, ValueError) as error:
        sys.exit(f"recordbox: {error}")
