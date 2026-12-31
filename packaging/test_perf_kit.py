"""The Windows performance kit (packaging/perf-kit, #330): the analyser on synthetic results, and
the kit's files kept free of machine names and user paths."""

import importlib.util
import json
from pathlib import Path
import re
import tempfile
import unittest
import xml.etree.ElementTree as ElementTree

KIT = Path(__file__).resolve().parent / "perf-kit"
_spec = importlib.util.spec_from_file_location("analyze_kit", KIT / "analyze_kit.py")
kit = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(kit)

HEADER = ("t_s,interval_ms,update_ms,prev_cpu_ms,slowest_step,slowest_step_ms,transport_running,performance,"
          "skipped_rows,playback_redraw_fps,pointer_moves,raw_mouse_moves,input_events,repaint_causes,"
          "audio_timeouts,audio_over_budget,audio_load_pct,audio_callback_frames,audio_sample_rate_hz")
PROFILE = "C:\\Users\\Someone Private\\Desktop\\rb-perf"


def frame_stats(path, seconds, fps, play_from=3.0, forced_rows=0, play=True):
    """`forced_rows` frames at 60 per second (screenshot mode), then `fps` updates per second."""
    lines, t = [HEADER], 0.0
    for i in range(forced_rows):
        t = i / 60
        lines.append(f'{t:.4f},{"" if i == 0 else "16.7"},4.0,3.0,"ui_perf::performance(app, ui)",2.0,0,1,0,,0,0,0,,0,0,'
                     f'10.0,512,48000')
    start = t
    n = int(seconds * fps)
    for i in range(1, n + 1):
        t = start + i / fps
        playing = int(play and t >= play_from)
        fps_cap = 30 if playing else ""
        lines.append(f'{t:.4f},{1000 / fps:.3f},4.0,3.0,"ui_perf::performance(app, ui)",2.0,{playing},1,0,'
                     f'{fps_cap},0,0,0,src/ui_player.rs:120,0,0,12.5,512,48000')
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def memory_csv(path, seconds, start_mb, mb_per_s, faults_per_s=0, cpu_share=0.25):
    lines = ["t_s,private_mb,working_set_mb,peak_working_set_mb,page_faults,cpu_s,handles,threads"]
    for i in range(1, int(seconds) + 1):
        lines.append(f"{i:.1f},{start_mb + mb_per_s * i:.2f},{start_mb / 2:.2f},{start_mb:.2f},"
                     f"{int(faults_per_s * i)},{cpu_share * i:.3f},400,40")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_run(out, name, run, *, fps=30.0, seconds=40, mb_per_s=2.0, forced_rows=0, play=True):
    run_dir = out / "runs" / name
    (run_dir / "logs").mkdir(parents=True)
    (run_dir / "run.json").write_text(json.dumps(run), encoding="utf-8")
    frame_stats(run_dir / "frame-stats.csv", seconds, fps, forced_rows=forced_rows, play=play)
    memory_csv(run_dir / "memory.csv", seconds, 300.0, mb_per_s)
    (run_dir / "logs" / "recordbox.log").write_text(
        "2026-12-30 10:00:00.000 +0100 INFO renderer: OpenGL 4.6 | Test Vendor | Test GPU\n", encoding="utf-8")
    return run_dir


def results(root: Path) -> Path:
    """An out-host folder as an older kit wrote it: raw paths and PowerShell 5.1 line objects."""
    out = root / "out-host"
    out.mkdir()
    # PowerShell 5.1 writes ANSI; the e-acute is 0xE9 in cp1252.
    (out / "system.json").write_bytes(json.dumps({
        "version": "0.11.14", "zip": "Recordbox-0.11.14-windows-x86_64.zip", "os": "Windows 11 (build 26100)",
        "cpu": "Test CPU caf\u00e9", "exe": PROFILE + "\\app\\recordbox.exe",
    }, ensure_ascii=False).encode("cp1252"))
    (out / "done.txt").write_text("done 2026-12-30T10:10:00 after 420 s, setup_failed=False, runs=4\n")
    line = lambda text: {"value": text, "PSPath": PROFILE + "\\out-host\\runs\\x\\stderr.txt"}
    paced = {"PREPDECK_BENCH": "36000", "PREPDECK_IDLE_PROBE": "35", "PREPDECK_SHOT_TRACK": "Night Drive"}
    write_run(out, "play-opengl", {
        "name": "play-opengl", "renderer": "opengl", "screenshot_mode": True, "exit_code": 0, "vars": paced,
        "args": "--renderer opengl --screenshot " + PROFILE + "\\out-host\\runs\\play-opengl\\window.png",
        "app_lines": [line("bench: ready to draw 812 ms after launch"),
                      line("renderer: OpenGL 4.6 | Test Vendor | Test GPU"),
                      line("Frame stats saved (1200 rows, 0 skipped rows): " + PROFILE + "\\x.csv")],
    })
    write_run(out, "play-opengl-nobatch", {
        "name": "play-opengl-nobatch", "screenshot_mode": True, "exit_code": 0,
        "vars": dict(paced, RECORDBOX_MESH_BATCHING="0"),
    }, mb_per_s=1.0)
    write_run(out, "bench-opengl", {
        "name": "bench-opengl", "screenshot_mode": True, "exit_code": 0,
        "vars": {"PREPDECK_BENCH": "900", "PREPDECK_SHOT_TRACK": "Night Drive"},
    }, fps=60.0, seconds=20, mb_per_s=6.0)
    write_run(out, "idle-opengl", {
        "name": "idle-opengl", "screenshot_mode": True, "exit_code": 0,
        "vars": {"PREPDECK_BENCH": "36000", "PREPDECK_IDLE_PROBE": "25", "PREPDECK_SHOT_TRACK": "zz-no-such-track"},
        "app_lines": ["idle: 12 frames drawn in 25.0 s with nothing asking (last causes: [])"],
    }, fps=0.5, seconds=25, mb_per_s=0.0, forced_rows=151, play=False)
    return out


def minimised_run(out, minimized_s):
    """A paced run whose window was minimised at 20 s: 30 frames a second and 2 MB/s before,
    4 frames a second and 0.1 MB/s after, as the kit's -MinimizeAfterS records it."""
    run_dir = out / "runs" / "play-opengl"
    (run_dir / "logs").mkdir(parents=True)
    (run_dir / "run.json").write_text(json.dumps({
        "name": "play-opengl", "kind": "paced", "screenshot_mode": True, "exit_code": 0,
        "vars": {"PREPDECK_BENCH": "36000", "PREPDECK_IDLE_PROBE": "60"}, "minimized_s": minimized_s,
    }), encoding="utf-8")
    lines, t = [HEADER], 0.0
    while t < 60:
        fps = 30 if t < 20 else 4
        t += 1 / fps
        playing = int(t >= 3)
        lines.append(f'{t:.4f},{1000 / fps:.3f},4.0,3.0,"ui_perf::performance(app, ui)",2.0,{playing},1,0,'
                     f'{30 if playing else ""},0,0,0,src/ui_player.rs:120,0,0,12.5,512,48000')
    (run_dir / "frame-stats.csv").write_text("\n".join(lines) + "\n", encoding="utf-8")
    memory = ["t_s,private_mb,working_set_mb,peak_working_set_mb,page_faults,cpu_s,handles,threads"]
    for i in range(1, 61):
        mb = 300 + 2.0 * i if i <= 20 else 340 + 0.1 * (i - 20)
        memory.append(f"{i:.1f},{mb:.2f},150,300,0,{0.2 * i:.3f},400,40")
    (run_dir / "memory.csv").write_text("\n".join(memory) + "\n", encoding="utf-8")
    return run_dir


class AnalyserTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_memory_per_drawn_frame_follows_memory_growth_py(self):
        out = results(self.root)
        run = kit.summarize_run(out / "runs" / "play-opengl")
        memory = run["memory"]
        self.assertAlmostEqual(memory["private_growth_mb_per_s"], 2.0, places=6)
        self.assertAlmostEqual(memory["frames_per_s"], 30.0, delta=0.5)
        # 2 MB/s at 30 frames a second: 2 * 1024 / 30 KB per frame, rounded as memory_growth.py does.
        self.assertAlmostEqual(memory["kb_per_frame"], 2 * 1024 / 30, delta=1.5)
        self.assertEqual(run["app"]["startup_ms"], 812)
        self.assertEqual(run["frames"]["interval_p50"], 33.333)

        forced = kit.summarize_run(out / "runs" / "bench-opengl")["memory"]
        self.assertAlmostEqual(forced["kb_per_frame"], 6 * 1024 / 60, delta=2.0)

    def test_idle_runs_get_no_memory_per_frame_from_a_few_frames(self):
        out = results(self.root)
        idle = kit.summarize_run(out / "runs" / "idle-opengl")
        self.assertEqual(idle["kind"], "idle")
        self.assertIsNone(idle["memory"]["kb_per_frame"])
        self.assertEqual((idle["app"]["idle_frames"], idle["app"]["idle_s"]), (12, 25.0))

    def test_kinds_separate_paced_and_forced_runs_and_refuse_an_ignored_idle_probe(self):
        probe = lambda seconds: {"screenshot_mode": True, "vars": {"PREPDECK_BENCH": "36000",
                                                                    "PREPDECK_IDLE_PROBE": seconds}}
        self.assertEqual(kit.run_kind("play-opengl", probe("35")), "paced")
        self.assertEqual(kit.run_kind("play-opengl", probe("60")), "paced")
        # The app ignores a probe above 60 s (feel_selftest.rs): the run redrew every frame.
        self.assertEqual(kit.run_kind("play-opengl", probe("61")), "forced (idle probe ignored)")
        self.assertEqual(kit.run_kind("play-opengl", dict(probe("90"), kind="paced")),
                         "forced (idle probe ignored)")
        self.assertEqual(kit.run_kind("play-opengl", probe("soon")), "forced (idle probe ignored)")
        self.assertEqual(kit.run_kind("idle-d3d12", probe("25")), "idle")
        self.assertEqual(kit.run_kind("bench-d3d12", {"vars": {"PREPDECK_BENCH": "900"}}), "forced")
        self.assertEqual(kit.run_kind("normal-start-d3d12", {"screenshot_mode": False, "vars": {}}), "normal")
        # What the current kit records wins when the probe is valid.
        self.assertEqual(kit.run_kind("x", dict(probe("25"), kind="idle")), "idle")

    def test_report_names_no_user_folder_and_runs_the_frame_analyser(self):
        out = results(self.root)
        text, summary = kit.report([out])
        dumped = json.dumps(summary)
        for leak in ("Someone Private", "Someone", str(self.root)):
            self.assertNotIn(leak, text)
            self.assertNotIn(leak, dumped)
        play = summary["out-host"]["runs"]["play-opengl"]["run"]
        self.assertIn("C:\\Users\\<user>\\Desktop", play["args"])
        self.assertTrue(all("<user>" in line["PSPath"] for line in play["app_lines"]))
        self.assertNotIn("exe", summary["out-host"]["system"])
        self.assertIn("caf\u00e9", text)  # cp1252 system.json decoded
        self.assertIn("## out-host", text)
        self.assertRegex(text, r"\| play-opengl \| paced \| 0 \| Test Vendor \| 812 \|")
        self.assertRegex(text, r"\| bench-opengl \| forced \|")
        # Each run went through analyze_frame_stats; the joining variant against its default.
        runs = summary["out-host"]["runs"]
        self.assertEqual({name: r.get("frame_analysis_exit") for name, r in runs.items()},
                         {"bench-opengl": 0, "idle-opengl": 0, "play-opengl": 0, "play-opengl-nobatch": 0})
        self.assertIn("### analyze_frame_stats: play-opengl-nobatch", text)
        self.assertIn("Idle updates", text)
        # The results folder is left as it was.
        self.assertFalse(list(out.rglob("*.after-probe.csv")))

    def test_a_minimised_run_is_labelled_and_measured_only_while_minimised(self):
        # #97: memory growth while minimised (few frames) must not be compared with growth while
        # the window is shown, nor be diluted by the seconds before the window was minimised.
        out = self.root / "out-host-nvgl-min"
        run = kit.summarize_run(minimised_run(out, 20.4))
        self.assertEqual(run["kind"], "paced, minimised at 20 s")
        memory = run["memory"]
        self.assertAlmostEqual(memory["private_growth_mb_per_s"], 0.1, places=3)
        self.assertAlmostEqual(memory["frames_per_s"], 4.0, delta=0.2)
        self.assertAlmostEqual(memory["kb_per_frame"], 0.1 * 1024 / 4, delta=1.0)
        text, _ = kit.report([out], brief=True)
        self.assertIn("| play-opengl | paced, minimised at 20 s | 0 |", text)

    def test_a_run_the_kit_could_not_minimise_keeps_its_kind_and_window(self):
        out = self.root / "out-host-nvgl-min"
        run_dir = minimised_run(out, None)
        run = kit.summarize_run(run_dir)
        self.assertEqual(run["kind"], "paced")
        self.assertGreater(run["memory"]["private_growth_mb_per_s"], 0.1)
        # Asked for but never minimised (the window did not appear): said so, measured as shown.
        recorded = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
        (run_dir / "run.json").write_text(json.dumps(dict(recorded, minimize_after_s=20)), encoding="utf-8")
        self.assertEqual(kit.summarize_run(run_dir)["kind"], "paced, not minimised")

    def test_brief_report_skips_the_frame_analyser(self):
        text, summary = kit.report([results(self.root)], brief=True)
        self.assertNotIn("analyze_frame_stats:", text)
        self.assertNotIn("frame_analysis_exit", json.dumps(summary))

    def test_trimming_keeps_the_header_and_the_rows_from_the_idle_probe_on(self):
        rows = ["t_s,x"] + [f"{i},{i}" for i in range(200)]
        trimmed = kit.trimmed_after_probe("\n".join(rows)).splitlines()
        self.assertEqual(trimmed[0], "t_s,x")
        self.assertEqual(trimmed[1], "150,150")
        self.assertEqual(len(trimmed), 51)
        self.assertIsNone(kit.trimmed_after_probe("\n".join(rows[:151])))

    def test_scrub_replaces_user_folders_in_nested_values(self):
        value = {"a": ["C:\\Users\\Jo Doe\\x", "c:/users/jo/y", "/home/jo/z", "/Users/jo/w"], "b": 3}
        self.assertEqual(kit.scrub(value), {"a": ["C:\\Users\\<user>\\x", "c:/users/<user>/y", "/home/<user>/z",
                                                  "/Users/<user>/w"], "b": 3})
        self.assertEqual(kit.scrub("src/ui_rec.rs:1558 egui-0.31.1/src/context.rs:2383"),
                         "src/ui_rec.rs:1558 egui-0.31.1/src/context.rs:2383")

    def test_missing_folders_are_refused(self):
        with self.assertRaises(SystemExit):
            kit.main([str(self.root / "absent")])


def balance_problem(script: str):
    """None if the brackets, braces and quotes of a PowerShell script balance, else a description.

    Not a parser: skips comments, single- and double-quoted strings and here-strings, then
    matches (), [] and {}."""
    pairs = {")": "(", "]": "[", "}": "{"}
    stack, i, n, line = [], 0, len(script), 1
    while i < n:
        c = script[i]
        if c == "\n":
            line += 1
        if script.startswith("<#", i):
            end = script.find("#>", i + 2)
            if end < 0:
                return f"unterminated block comment from line {line}"
            line += script.count("\n", i, end)
            i = end + 2
            continue
        if c == "#":
            end = script.find("\n", i)
            i = n if end < 0 else end
            continue
        if script.startswith(("@'", '@"'), i) and script[i + 2:i + 3] in ("\n", "\r"):
            quote = script[i + 1]
            end = re.compile(r"\r?\n" + re.escape(quote) + "@").search(script, i + 2)
            if not end:
                return f"unterminated here-string from line {line}"
            line += script.count("\n", i, end.end())
            i = end.end()
            continue
        if c in "'\"":
            j = i + 1
            while j < n:
                if c == '"' and script[j] == "`":
                    j += 2
                    continue
                if script[j] == c:
                    if script[j + 1:j + 2] == c:  # '' or "" inside the string
                        j += 2
                        continue
                    break
                j += 1
            if j >= n:
                return f"unterminated string from line {line}"
            line += script.count("\n", i, j)
            i = j + 1
            continue
        if c == "`":  # escape or line continuation
            i += 2
            continue
        if c in "([{":
            stack.append((c, line))
        elif c in ")]}":
            if not stack or stack[-1][0] != pairs[c]:
                return f"unmatched {c!r} on line {line}"
            stack.pop()
        i += 1
    return f"unclosed {stack[-1][0]!r} from line {stack[-1][1]}" if stack else None


class KitFileTests(unittest.TestCase):
    FILES = ("README.md", "rb-perf.wsb", "run-host.cmd", "run-host-nvgl.cmd", "run-nvgl-followup.cmd",
             "kit/run-perf.ps1", "analyze_kit.py")
    LAUNCHERS = ("run-host.cmd", "run-host-nvgl.cmd", "run-nvgl-followup.cmd")

    def test_the_kit_names_no_user_or_home_folder(self):
        # A profile path (C:\\Users\\NAME, /home/NAME) or a user's Desktop: the kit must work from any
        # folder and name no one's PC. Placeholders such as C:\\Users\\<name> are fine.
        for name in self.FILES:
            text = (KIT / name).read_text(encoding="utf-8")
            with self.subTest(name):
                self.assertIsNone(re.search(r"\\Users\\(?!<)[A-Za-z]|/home/[a-z]|Desktop\\", text))

    def test_runner_keeps_its_limits_and_writes_no_transcript(self):
        script = (KIT / "kit" / "run-perf.ps1").read_text(encoding="utf-8")
        # Windows PowerShell 5.1 reads a file without a byte order mark as ANSI.
        self.assertTrue(script.isascii())
        # PREPDECK_IDLE_PROBE above 60 s is ignored by the app; the runner refuses it.
        self.assertIn("[ValidateRange(20, 60)][int]$PlaySeconds", script)
        # A transcript's header names the user and the computer.
        self.assertNotIn("Start-Transcript", script)
        for written in ("Note", "exe = (Hide-Private $Exe)", "Hide-PrivateFile $file", "Hide-Private ([string]$_)"):
            self.assertIn(written, script)
        # Paced runs only, and a window minimised after N s (0 = never), recorded as minimized_s.
        for part in ("[switch]$PlayOnly", "[ValidateRange(0, 60)][int]$MinimizeAfterS = 0",
                     "$plan = @($plan | Where-Object { $_.n -like 'play-*' })",
                     "public static extern bool ShowWindow(IntPtr window, int command);",
                     "public static extern bool IsIconic(IntPtr window);", "$run.minimized_s"):
            self.assertIn(part, script)
        self.assertIsNone(balance_problem(script))

    def test_balance_check_finds_a_missing_brace(self):
        self.assertIsNone(balance_problem("if ($a) { '}' } # }\n@'\n)\n'@\n"))
        self.assertIn("unclosed", balance_problem("if ($a) { $b = @(1, 2)\n"))
        self.assertIn("unmatched", balance_problem("$a = (1, 2]"))

    def test_launchers_use_only_options_the_runner_has_and_the_readme_explains(self):
        script = (KIT / "kit" / "run-perf.ps1").read_text(encoding="utf-8")
        params = script[script.index("param("):script.index("$ErrorActionPreference")]
        readme = (KIT / "README.md").read_text(encoding="utf-8")
        for name in self.LAUNCHERS:
            for line in (KIT / name).read_text(encoding="utf-8").splitlines():
                if "run-perf.ps1" not in line or not line.startswith("powershell.exe"):
                    continue
                for option in re.findall(r" -([A-Z][A-Za-z]+)", line.split("run-perf.ps1", 1)[1]):
                    with self.subTest(name=name, option=option):
                        self.assertRegex(params, r"\$" + option + r"\b")
                        self.assertIn(f"-{option}", readme)
            self.assertIn(f"`{name}`", readme)

    def test_the_follow_up_runs_paced_opengl_on_the_nvidia_gpu_three_ways(self):
        text = (KIT / "run-nvgl-followup.cmd").read_text(encoding="utf-8")
        runs = [line for line in text.splitlines() if line.startswith("powershell.exe")]
        self.assertEqual(len(runs), 3)
        for line in runs:
            for part in ('-File "%~dp0kit\\run-perf.ps1" -Mode host', "-Renderers opengl", "-PlaySeconds 60",
                         "-PlayOnly", '-ExtraEnv "SHIM_MCCOMPAT=0x800000001"'):
                self.assertIn(part, line)
        paced, join, minimised = runs
        self.assertIn("-OutName host-nvgl-paced", paced)
        self.assertIn("-GlModes", paced)
        self.assertIn("-OutName host-nvgl-join", join)
        self.assertNotIn("-GlModes", join)
        self.assertIn("-OutName host-nvgl-min", minimised)
        self.assertIn("-MinimizeAfterS 20", minimised)
        self.assertNotIn("-MinimizeAfterS", paced + join)
        self.assertIn("timeout /t 30 /nobreak >nul", text)
        self.assertIn("*.cmd text eol=crlf", (KIT / ".gitattributes").read_text(encoding="utf-8"))

    def test_launchers_run_the_runner_and_the_nvidia_variant_picks_the_gpu_for_recordbox_only(self):
        wsb = ElementTree.parse(KIT / "rb-perf.wsb").getroot()
        self.assertEqual(wsb.findtext("Networking"), "Disable")
        self.assertEqual(wsb.findtext("MappedFolders/MappedFolder/HostFolder"), "C:\\rb-perf")
        self.assertIn("kit\\run-perf.ps1 -Mode sandbox", wsb.findtext("LogonCommand/Command"))
        for name in ("run-host.cmd", "run-host-nvgl.cmd"):
            self.assertIn('"%~dp0kit\\run-perf.ps1" -Mode host', (KIT / name).read_text(encoding="utf-8"))
        nvgl = (KIT / "run-host-nvgl.cmd").read_text(encoding="utf-8")
        self.assertIn('-ExtraEnv "SHIM_MCCOMPAT=0x800000001"', nvgl)
        self.assertIn("-PlaySeconds 60", nvgl)


if __name__ == "__main__":
    unittest.main()
