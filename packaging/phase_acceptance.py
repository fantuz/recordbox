"""Independent, CPU-only Auto/Dynamic comparison for issue 251.

Both probes see identical little-endian PCM. The baseline predates the second
clock fit. Only the generated programs have labels. No audio or model files
leave the temporary work directory.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
import time
import urllib.request

BASELINE = "a122e54148cb90cb1fcd19df42acc3e12d4bd622"
HARNESS = "6d179fcfdd0f3fd9fe04f78cca8f2c28102d5bdb"
RADIO = "https://upload.wikimedia.org/wikipedia/commons/4/4a/I_Got_The_Ritz_From_The_One_I_Love.ogg"
DIGEST = "3574f3a6157da746a596e0bb0639e1c5fd5a77ccb5703ac2a5dffc316e09de02"
RATE = 48000
SECONDS = 64


def section_timing(labels, start, end, credited, residuals):
    """Separate a constant offset from accumulating error on each side of an edit.

    Use the original single-use matches. A missed endpoint makes drift unknown,
    even if two or more interior beats matched.
    """
    sections = {}
    for name, first, stop in (("prefix", 0, start), ("displaced", start, end),
                              ("restored", end, len(labels))):
        if first == stop:
            continue
        indices = [i for i in range(first, stop) if i in residuals]
        errors = [residuals[i] for i in indices]
        span = stop - first
        drift = None
        if span >= 2 and first in residuals and stop - 1 in residuals:
            drift = residuals[stop - 1] - residuals[first]
        sections[name] = dict(programmed=span, matches=len(indices), misses=span - len(indices),
                              bar_errors=sum(not credited[i] for i in indices),
                              median_signed_us=median(errors) if errors else None,
                              max_abs_us=max(map(abs, errors), default=None), drift_us=drift)
    return sections


def score(labels, beats, tolerance, start, end, credited=None):
    """Ordered, single-use matches in integer microseconds. Bars score separately.

    When tracking credited labels, include timing diagnostics on the same pairs.
    """
    cursor = matched = wrong = displaced = restored = 0
    residuals = {}
    for i, (at, number) in enumerate(labels):
        while cursor < len(beats) and beats[cursor][0] < at - tolerance:
            cursor += 1
        if cursor == len(beats) or beats[cursor][0] > at + tolerance:
            continue
        matched += 1
        wrong += beats[cursor][1] != number
        if credited is not None:
            credited[i] = beats[cursor][1] == number
            residuals[i] = beats[cursor][0] - at
        displaced += start <= i < end
        restored += i >= end
        cursor += 1
    result = dict(matches=matched, extras=len(beats) - matched, misses=len(labels) - matched,
                  bar_errors=wrong, displaced_matches=displaced, restored_matches=restored)
    if credited is not None:
        result["sections"] = section_timing(labels, start, end, credited, residuals)
    return result


def programs():
    # The synthesizer has no input from the grid engine, onset finder or fit.
    # Each edited performance and control use the same noise and timing sequence.
    for name, bpm, offset, cut, jump, restore in [
        ("brush", 107.35, .259, 57, 1 / 3, None),
        ("jitter", 138.60, .206, 71, .5, None),
        ("return", 99.0, .311, 31, .30, 71),
        ("holdout", 127.26, .147, 49, .23, 96),
    ]:
        for sign in (0, -1, 1):
            yield f"{name}-{sign:+d}", bpm, offset, cut, jump * sign, restore, sign == 0
    for name in ("offbeat-bass", "missing", "short-decoy", "tempo", "subdivision", "tie"):
        yield name, 119.27, .193, 45, 0.0, None, True


def synth(case):
    import numpy as np

    name, bpm, offset, cut, jump, restore, control = case
    rng = np.random.default_rng(251_026)
    pcm = np.zeros(RATE * SECONDS, dtype="<f4")
    t = np.arange(round(RATE * .086)) / RATE
    kick = np.exp(-46 * t) * np.sin(2 * np.pi * (112 * t - 310 * t * t))
    brush = np.exp(-61 * t) * rng.uniform(-1.0, 1.0, len(t))
    hit = brush if name.startswith("brush") else .8 * kick + .2 * brush
    period = 60 / bpm
    labels = []

    def place(at, wave):
        first = round(at * RATE)
        size = min(len(wave), len(pcm) - first)
        if size > 0:
            pcm[first:first + size] += wave[:size]

    for i in range(240):
        at = offset + i * period
        if name.startswith("jitter"):
            at += rng.uniform(-.0018, .0018)
        if i >= cut and (restore is None or i < restore):
            at += jump * period
        if name == "tempo" and i > cut:
            at += (i - cut) * (60 / 129.2 - period)
        if name == "short-decoy" and cut <= i < cut + 6:
            at -= .25 * period
        if at >= SECONDS:
            break
        labels.append((round(round(at * RATE) * 1e6 / RATE), i % 4 + 1))
        gain = .85 if i % 4 == 0 else .49
        if name != "missing" or not cut <= i < cut + 16:
            place(at, gain * hit)
        if name == "offbeat-bass" and i >= cut:
            place(at + period / 2, .9 * kick)
        if name in ("subdivision", "tie"):
            place(at + period / 2, (.27 if name == "subdivision" else gain) * hit)
    return pcm.tobytes(), labels, len(labels) if control else cut, len(labels) if control else restore or len(labels)


def broadcast():
    # Bound the download before decoding. Only the pinned original is accepted.
    request = urllib.request.Request(RADIO, headers={
        "User-Agent": "RecordboxBeatGridTest/1.0 (https://github.com/fantuz/recordbox/issues/251)"})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                data = response.read(3_386_627)
            break
        except OSError:
            if attempt == 2:
                raise
            time.sleep(3 * (attempt + 1))
    if hashlib.sha256(data).hexdigest() != DIGEST:
        raise ValueError("Unexpected radio fixture digest")
    decoded = subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "ogg", "-i", "pipe:0", "-ac", "1",
         "-ar", str(RATE), "-f", "f32le", "pipe:1"], input=data, stdout=subprocess.PIPE,
        check=True, timeout=45).stdout
    for second in (8, 88, 168):
        clip = decoded[second * RATE * 4:(second + SECONDS) * RATE * 4]
        if len(clip) != SECONDS * RATE * 4:
            raise ValueError("Incomplete broadcast window")
        yield f"radio-{second}s", clip, None, 0, 0, True


def detect(probe, audio, mode):
    command = [str(probe), str(audio), str(RATE), mode]
    proc = subprocess.run(command, check=True, capture_output=True, timeout=120, text=True,
                          env=dict(os.environ, PREPDECK_RB_MODELS=str(probe.parents[2])))
    lines = proc.stdout.splitlines()
    beats = [tuple(map(int, row.split())) for row in lines[1:]]
    if not beats or any(len(row) != 3 or row[0] < 0 or row[0] > SECONDS * 1_000_000
                        or row[1] not in range(1, 5) or row[2] <= 0 for row in beats):
        raise ValueError(f"Invalid or empty beat list for {audio.name} in {mode}")
    if any(x[0] >= y[0] for x, y in zip(beats, beats[1:])):
        raise ValueError("Unordered beats")
    route = proc.stderr.splitlines()
    return {"beats": beats, "route": route, "applied": "model_applied" in route,
            "analysis_us": int(lines[0])}


def compare(results, labels, start, end, protected):
    old, new = (results[k]["beats"] for k in ("baseline", "current"))
    report = {"identical": old == new, **results}
    problems = []
    if protected and old != new:
        problems.append("control or Dynamic markers changed")
    if labels is not None:
        # A delayed first hit can fall after the old, unshifted marker. Anchor
        # the prefix to its last known beat rather than the shifted section.
        lower = labels[start - 1][0] + 50_001 if start else 0
        upper = labels[end][0] - 50_000 if end < len(labels) else None
        report["prefix_unchanged"] = [b for b in old if b[0] < lower] == [b for b in new if b[0] < lower]
        if upper is not None:
            report["return_unchanged"] = [b for b in old if b[0] >= upper] == [b for b in new if b[0] >= upper]
        report["programmed"] = len(labels)
        report["displaced"] = end - start if start < end else 0
        report["restored"] = len(labels) - end
        for ms in (5, 50):
            key = f"within_{ms}ms"
            old_matches, new_matches = {}, {}
            before = score(labels, old, ms * 1000, start, end, old_matches)
            after = score(labels, new, ms * 1000, start, end, new_matches)
            outside = [i for i in old_matches if not start <= i < end]
            lost = [i for i in outside if i not in new_matches]
            wrong = [i for i in old_matches if old_matches[i] and not new_matches.get(i)]
            report[key] = {"baseline": before, "current": after,
                           "lost_outside_edit": lost, "lost_correct_bars": wrong}
            # More matches can uncover bar errors invisible in the baseline.
            if (lost or wrong or after["misses"] > before["misses"] or after["extras"] > before["extras"]
                    or after["matches"] - after["bar_errors"] < before["matches"] - before["bar_errors"]
                    or after["displaced_matches"] < before["displaced_matches"]
                    or after["restored_matches"] < before["restored_matches"]):
                problems.append(f"regression at {ms} ms")
    return report, problems


def full_model_gains(cases):
    paired, gains = [], []
    for name, item in cases.items():
        auto = item["auto"]
        if not auto.get("displaced") or not all(auto[k]["applied"] for k in ("baseline", "current")):
            continue
        paired.append(name)
        scores = auto["within_50ms"]
        if scores["current"]["displaced_matches"] > scores["baseline"]["displaced_matches"]:
            gains.append(name)
    return paired, gains


def revision(path):
    return subprocess.check_output(["git", "-C", str(path), "rev-parse", "HEAD"], text=True).strip()


def run(root, baseline, harness, output):
    if revision(baseline) != BASELINE or revision(harness) != HARNESS:
        raise ValueError("Wrong comparison source or CPU model adapter")
    sys.path.insert(0, str(harness / "tests" / "recordbox"))
    from build import build

    for name in ("PREPDECK_BEAT", "PREPDECK_HP_MODE"):
        os.environ.pop(name, None)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        probes = {}
        for side, source in (("baseline", baseline), ("current", root)):
            folder = work / side
            folder.mkdir()
            os.environ["CARGO_TARGET_DIR"] = str(folder / "target")
            executable = build(folder, source, harness / "models")
            probes[side] = executable
        if probes["baseline"].read_bytes() == probes["current"].read_bytes():
            raise RuntimeError("Identical probe binaries. Check the source checkouts.")
        for model in ("model7", "model8"):
            for index in range(41):
                tensor = Path(model) / f"{index}.bin"
                if (work / "baseline" / tensor).read_bytes() != (work / "current" / tensor).read_bytes():
                    raise ValueError(f"Mismatched model input {tensor}")
        report = {"baseline": BASELINE, "current": revision(root), "harness": HARNESS,
                  "radio_sha256": DIGEST, "cases": {}}
        errors = []
        applied = {mode: 0 for mode in ("auto", "dynamic")}
        audio = work / "program.f32"
        def cases():
            for case in programs():
                yield case[0], *synth(case), case[-1]
            yield from broadcast()

        for name, pcm, labels, start, end, control in cases():
            audio.write_bytes(pcm)
            item = {"pcm_sha256": hashlib.sha256(pcm).hexdigest()}
            for mode in ("auto", "dynamic"):
                results = {side: detect(probe, audio, mode) for side, probe in probes.items()}
                applied[mode] += all(res["applied"] for res in results.values())
                data, warnings = compare(results, labels, start, end, control or mode == "dynamic")
                item[mode] = data
                errors.extend(f"{name} {mode} {problem}" for problem in warnings)
                print(name, mode, "identical" if data["identical"] else "changed",
                      data.get("within_50ms", "unlabelled"), flush=True)
            report["cases"][name] = item
        for mode, count in applied.items():
            if not count:
                errors.append(f"No full-model {mode} comparisons ran")
        paired, gains = full_model_gains(report["cases"])
        if not paired:
            errors.append("No edited Auto clips were evaluated with both models")
        if not gains:
            errors.append("No increase in displaced beat matches on edited full-model Auto clips")
        print("Auto edits with both models", paired, "improved at 50 ms", gains, flush=True)
        report.update(errors=errors, both_models_applied=applied,
                      full_model_edits=paired, improved_auto_edits=gains)
        output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        if errors:
            raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("baseline", type=Path)
    cli.add_argument("harness", type=Path)
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    run(Path(__file__).resolve().parents[1], args.baseline.resolve(), args.harness.resolve(), args.output)
