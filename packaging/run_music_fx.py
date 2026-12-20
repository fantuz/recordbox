"""Re-run #148 on the same Windows runner with two independently built mixers."""
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from check_fx_level_takes import EFFECTS, read_pair, validate_windows
from native_checks import APP, run_filters, variant_features

BASE = "b3e64432bfbf11666a582a750172231986478326"  # v0.11.2
SELECTOR = "audio::realtime_tests::levels::recorded_music_levels"
TRACKS = {
    "strings": ("Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).hq.ogg",
                "8e93ff0182a93168b15346c497b164cb49d2a97bf1e987a1149ea579e914532e", 6),
    "vibe": ("Kevin_MacLeod_-_Vibe_Ace.hq.ogg",
             "73d6443ef90a7c022f164e5aa90e56c2291585930b39b1656d0765abbc1f1779", 16),
}
FIELDS = ("track", "target", "sample_rate", "block_frames", "effect", "level_percent")
TAPS = ("rec", "output")


def fixtures(audio, destination):
    for track, (filename, expected, _) in TRACKS.items():
        source = audio / filename
        if source.stat().st_size > 2_000_000 or hashlib.sha256(source.read_bytes()).hexdigest() != expected:
            raise ValueError(f"Unexpected audio fixture {track}")
        shutil.copyfile(source, destination / f"{track}.ogg")


def release_harness(checkout, scratch):
    # Only touch a disposable copy. The original release had no stream isolation
    # buffer and exposed its recording flag only inside the recorder module.
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=checkout, text=True).strip()
    if revision != BASE or subprocess.check_output(["git", "status", "--porcelain"], cwd=checkout):
        raise ValueError("Expected a clean v0.11.2 checkout")
    release = scratch / "original"
    shutil.copytree(checkout, release, ignore=shutil.ignore_patterns(".git"))
    app = release / "app"
    audio = app / "src" / "audio"
    shutil.copyfile(APP / "src/audio/beat_fx_levels.rs", audio / "beat_fx_levels.rs")
    with (audio / "realtime_tests.rs").open("a", encoding="utf8") as file:
        file.write("""
#[path = "beat_fx_levels.rs"]
mod levels;
fn level_stream() -> [DeckRecovery; 4] {
    [DeckRecovery::default(); 4]
}
""")
    with (app / "src/recorder.rs").open("a", encoding="utf8") as file:
        file.write("""
#[cfg(test)]
pub(crate) fn arm_level_test() {
    crate::audio::LIMITER_ON.store(true, SeqCst);
    let e = engine();
    e.set_preroll(false);
    e.set_gain(1.0);
    e.ring.clear();
    e.recording.store(true, SeqCst);
}
""")
    return app


def render(root, scratch):
    os.environ["RECORDBOX_TEST_MUSIC"] = str(scratch)
    os.environ["RECORDBOX_FX_RENDER_REPORT_DIR"] = str(root / "current")
    run_filters(Path(os.environ["RECORDBOX_STANDARD_TEST"]), APP, [SELECTOR],
                ["--exact", "--ignored", "--nocapture"])
    old = release_harness(APP.parent / "fixtures/release-0112", scratch)
    os.environ["RECORDBOX_FX_RENDER_REPORT_DIR"] = str(root / "release")
    # Reuse dependency objects after shipping binaries are staged. Cargo selects
    # the test executable from the old manifest, with its own lockfile.
    subprocess.run(["cargo", "test", "--locked", "--release", "--bin", "recordbox",
                    "--features", ",".join(sorted(variant_features("standard"))),
                    "--target-dir", str(APP / "target"), SELECTOR, "--", "--exact",
                    "--ignored", "--nocapture", "--test-threads=1"], cwd=old, check=True)


def index(report, version):
    if report["version"] != version:
        raise ValueError("Wrong application version")
    rows = report["cases"]
    cases = {tuple(row[k] for k in FIELDS): row for row in rows}
    expected = {(track, target, rate, block, fx, depth)
                for track in TRACKS for target in ("deck1", "deck2", "master")
                for rate, block in ((44100, 128), (48000, 512), (96000, 512), (48000, 128))
                for fx in EFFECTS for depth in (25, 50, 75)
                if (rate, block) != (48000, 128) or fx in ("Echo", "EchoReverb")}
    if set(cases) != expected or len(cases) != len(rows):
        raise ValueError("Missing, duplicate or unexpected music case")
    return cases


def measurements(row, tap):
    data = row[tap]
    windows = data["rms_delta_db_100ms"]
    settled = data["settled_delta_db"]
    if (row["start_s"] != TRACKS[row["track"]][2] or len(windows) != 30
            or not all(isinstance(v, (int, float)) and math.isfinite(v) for v in [*windows, settled])
            or not all(-90 < data[k] <= 0 for k in ("wet_peak_dbfs", "bypass_peak_dbfs"))):
        raise ValueError("Invalid timing, RMS or peak measurement")
    return windows, settled


def validate_pcm(folder, cases):
    count = 0
    with (folder / "pcm.csv").open("w", encoding="utf8", newline="") as out:
        writer = None
        for (track, target, rate, block, effect, depth), row in sorted(cases.items()):
            if (target, rate, block) != ("master", 44100, 128):
                continue
            for tap in TAPS:
                prefix = folder / track / f"beat-fx-levels-{tap}"
                windows = read_pair(f"{prefix}-bypass.wav", f"{prefix}-{effect}-{depth}.wav",
                                    rate=rate, seconds=3)
                validate_windows(windows, measurements(row, tap)[0], rate=rate, seconds=3)
                for window in windows:
                    data = dict(track=track, tap=tap, effect=effect, depth=depth, **window)
                    if writer is None:
                        writer = csv.DictWriter(out, fieldnames=list(data))
                        writer.writeheader()
                    writer.writerow(data)
                    count += 1
    if count != 5760:
        raise ValueError("Incomplete PCM comparison")
    print(f"{folder.name} verified 192 stereo takes across {count} aligned windows")


def compare_case(before, after, tap):
    old, old_settled = measurements(before, tap)
    new, new_settled = measurements(after, tap)
    # A loss relative to the same setting on the release is meaningful even
    # for an intentional cut. Do not target a flat response for these effects.
    return {
        "old_first_db": old[0], "current_first_db": new[0],
        "old_settled_db": old_settled, "current_settled_db": new_settled,
        "first_change_db": new[0] - old[0], "settled_change_db": new_settled - old_settled,
        "worst_window_change_db": min(a - b for a, b in zip(new, old)),
        "bypass_peak_change_db": after[tap]["bypass_peak_dbfs"] - before[tap]["bypass_peak_dbfs"],
    }


def compare_versions(root):
    def load(folder, version):
        report = json.loads((folder / "music.json").read_text(encoding="utf8"))
        cases = index(report, version)
        validate_pcm(folder, cases)
        return cases

    old = load(root / "release", "0.11.2")
    new = load(root / "current", (APP.parent / "VERSION").read_text(encoding="utf8").strip())
    rows = []
    for key in sorted(old):
        for tap in TAPS:
            rows.append(dict(zip(FIELDS, key), tap=tap, **compare_case(old[key], new[key], tap)))
    with (root / "versions.csv").open("w", newline="", encoding="utf8") as file:
        writer = csv.DictWriter(file, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    for name in ("first_change_db", "settled_change_db", "worst_window_change_db"):
        print(name, min(rows, key=lambda row: row[name]))
    for row in rows:
        check_change(row)


def check_change(row):
    if (min(row["first_change_db"], row["settled_change_db"]) < -0.5
            or abs(row["bypass_peak_change_db"]) > 0.25):
        raise ValueError(f"Review changed dry level or additional FX loss in {row}")


def main():
    root = APP.parent / "reports" / "music-fx"
    root.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(APP.parent / "docs/FX-MUSIC.md", root / "README.md")
    with tempfile.TemporaryDirectory() as temp:
        scratch = Path(temp)
        fixtures(APP.parent / "fixtures/music/audio", scratch)
        render(root, scratch)
    compare_versions(root)


if __name__ == "__main__":
    main()
