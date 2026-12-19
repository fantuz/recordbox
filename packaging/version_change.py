"""Report whether a pull request changes VERSION, so release candidates get the extra macOS Tahoe Intel check (#80).

Only pull requests count. A push to main publishes; a queued or failing extra runner must never hold that build.
An unreadable base version counts as a change: the check then runs rather than being skipped.
"""

import os
from pathlib import Path
import subprocess
import sys


def read_version(path):
    return Path(path, "VERSION").read_text(encoding="utf-8").strip()


def base_version(work, base_ref):
    result = subprocess.run(["git", "-C", str(work), "show", f"origin/{base_ref}:VERSION"],
                            capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else None


def version_changed(event, base_ref, work="."):
    if event != "pull_request":
        return False
    base = base_version(work, base_ref) if base_ref else None
    return base is None or base != read_version(work)


def output_line(changed):
    return f"version_changed={'true' if changed else 'false'}"


def main():
    changed = version_changed(os.environ.get("GITHUB_EVENT_NAME", ""), os.environ.get("GITHUB_BASE_REF", ""))
    print(output_line(changed))
    print(("This pull request changes VERSION; the Intel package is also checked on macOS Tahoe."
           if changed else "VERSION is unchanged or this is not a pull request."), file=sys.stderr)


if __name__ == "__main__":
    main()
