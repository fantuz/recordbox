"""Run the draft-only four-deck replay, each workload in a fresh process."""
import os
from pathlib import Path
import subprocess
import sys


def main():
    checks = [sys.executable, str(Path(__file__).with_name("native_checks.py")), "test"]
    if sys.platform == "win32":
        checks.extend(["--variant", "directml"])
    elif not sys.platform.startswith("linux"):
        raise SystemExit("The isolation replay requires Windows or Linux.")
    subprocess.run([*checks, "grid_fold_", "transforms_", "pacing_counts_wake_"], check=True)
    replay = [*checks, "--exact", "--ignored", "--nocapture",
              "audio::realtime_tests::mix_session::endurance::unattended_mix_with_separation"]
    # First run at normal speed, then retain the original long accelerated stress case.
    for case in ("idle", "record", "analysis", "cpu", "stems", "all", "stress"):
        stress = case == "stress"
        print(f"Four-deck workload {case}", flush=True)
        env = dict(os.environ, RECORDBOX_MIX_CASE="all" if stress else case,
                   RECORDBOX_MIX_PACED="0" if stress else "1",
                   RECORDBOX_MIX_ROUNDS="90" if stress else "4")
        subprocess.run(replay, env=env, check=True)


if __name__ == "__main__":
    main()
