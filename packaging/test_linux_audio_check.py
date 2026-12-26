"""Run the read-only Linux audio check against synthetic recordbox logs and a stand-in PipeWire.

The script reads /proc and /sys, which differ between machines, so these tests assert only
what follows from the log and the stand-in commands: the recordbox section, the "device
default" advice, XRUN and demotion detection, the buffer suggested after XRUNs and the
cyclictest reading. A sandboxed PATH hides the host's own PipeWire, power and rtkit tools.
"""
from pathlib import Path
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / "linux" / "recordbox-linux-audio-check.sh"
# External commands the script uses that every Linux system has. Anything else it looks for
# (systemctl, powerprofilesctl, tuned-adm, lscpu, glxinfo, pactl) is absent from the sandbox.
SYSTEM_TOOLS = ("bash", "awk", "basename", "cat", "cut", "dirname", "grep", "head", "id", "ls",
                "nproc", "readlink", "sed", "sort", "tail", "tr", "uname", "uniq", "wc")
PW_METADATA = """#!/bin/sh
cat <<'EOF'
Found "settings" metadata 32
update: id:0 key:'log.level' value:'2' type:''
update: id:0 key:'clock.rate' value:'48000' type:''
update: id:0 key:'clock.allowed-rates' value:'[ 48000 ]' type:''
update: id:0 key:'clock.quantum' value:'1024' type:''
update: id:0 key:'clock.min-quantum' value:'32' type:''
update: id:0 key:'clock.max-quantum' value:'2048' type:''
update: id:0 key:'clock.force-quantum' value:'0' type:''
update: id:0 key:'clock.force-rate' value:'0' type:''
EOF
"""
PIPEWIRE = """#!/bin/sh
printf 'pipewire\\nCompiled with libpipewire 1.0.5\\nLinked with libpipewire 1.0.5\\n'
"""
# pgrep -x NAME: PipeWire and WirePlumber run; nothing else does.
PGREP = """#!/bin/sh
for name in "$@"; do :; done
case "$name" in pipewire|wireplumber) exit 0 ;; *) exit 1 ;; esac
"""
CYCLICTEST = """#!/bin/sh
printf 'T: 0 ( 4242) P:80 I:500 C:   1000 Min:      2 Act:    3 Avg:    4 Max:     180\\n'
printf 'T: 1 ( 4243) P:80 I:500 C:   1000 Min:      2 Act:    3 Avg:    6 Max:     250\\n'
"""


def line(time, message):
    return f"2026-12-20 {time}.000 +0100 INFO {message}\n"


def opened(device, rate, buffer, period):
    return line("21:00:01", f"audio output opened: {device} · ALSA · {rate} Hz · 2 ch · F32 · "
                            f"route Master · buffer {buffer} · period {period} frames "
                            f"({1000 * period / rate:.2f} ms)")


def timing(xruns, over):
    return line("21:10:00", f"Audio output timing · delivered frames 256 · driver XRUNs {xruns} · "
                            f"over-budget callbacks {over}")


SIGXCPU = line("21:05:00", "Audio thread ran past its realtime CPU limit and now runs at normal "
                           "priority (SIGXCPU)")


@unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("bash"),
                     "The audio check is a Linux bash script")
class LinuxAudioCheck(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="recordbox-audio-check-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.data = self.root / "data with spaces"
        self.logs = self.data / "logs"
        self.logs.mkdir(parents=True)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for name in SYSTEM_TOOLS:
            found = shutil.which(name)
            self.assertIsNotNone(found, name)
            (self.bin / name).symlink_to(found)
        for name, body in (("pw-metadata", PW_METADATA), ("pipewire", PIPEWIRE), ("pgrep", PGREP)):
            self.shim(name, body)

    def shim(self, name, body):
        path = self.bin / name
        path.write_text(body)
        path.chmod(0o755)

    def log(self, name, *lines):
        (self.logs / name).write_text("".join(lines), encoding="utf-8")

    def run_check(self, *args):
        env = {"PATH": str(self.bin), "HOME": str(self.root), "PREPDECK_DATA": str(self.data),
               "LANG": "C.UTF-8"}
        result = subprocess.run([str(SCRIPT), "--no-color", *args], capture_output=True, check=False,
                                env=env, timeout=120)
        output = result.stdout.decode("utf-8")
        self.assertEqual(result.returncode, 0, output + result.stderr.decode("utf-8", "replace"))
        self.assertNotIn("\x1b[", output)
        self.assertIn("This script changed nothing on your system.", output)
        return output

    def shared_buffer(self, output):
        match = re.search(r"Shared output \(default / pipewire\): buffer (\d+) frames", output)
        self.assertIsNotNone(match, output)
        return int(match.group(1))

    def test_script_is_executable_and_explains_itself(self):
        self.assertTrue(SCRIPT.stat().st_mode & stat.S_IXUSR)
        self.assertTrue(SCRIPT.read_bytes().startswith(b"#!/usr/bin/env bash\n"))
        env = {"PATH": str(self.bin)}
        help_text = subprocess.run([str(SCRIPT), "--help"], capture_output=True, text=True, env=env, check=True).stdout
        self.assertIn("--latency-test", help_text)
        self.assertIn("changes nothing", help_text)
        for bad in ("--frobnicate", "--latency-test=soon"):
            self.assertEqual(subprocess.run([str(SCRIPT), bad], capture_output=True, env=env).returncode, 2, bad)

    def test_device_default_through_pipewire_recommends_an_explicit_buffer(self):
        # The newest output is in the first rotated file; the older one must not win.
        self.log("recordbox.2.log", opened("hw:CARD=Old,DEV=0", 44100, "128 frames", 128))
        self.log("recordbox.1.log", opened("default", 48000, "default", 1024),
                 line("21:00:02", "Audio thread realtime priority not requested: default is a plugin "
                                  "that may wait on a sound server."))
        self.log("recordbox.log", line("22:00:00", "recordbox started"))
        output = self.run_check()
        self.assertIn("\nrecordbox\n", output)
        self.assertIn("PipeWire 1.0.5 is running with WirePlumber", output)
        self.assertIn("default quantum 1024", output)
        self.assertIn("Last output: default · 48000 Hz · buffer default · period 1024 frames", output)
        self.assertNotIn("hw:CARD=Old", output)
        self.assertIn("Audio thread realtime priority not requested", output)
        recommendations = output.split("\nRecommendations\n", 1)[1]
        self.assertIn("'device default'", recommendations)
        self.assertIn("Use 256 frames", recommendations)
        self.assertIn("Check buffer size…", output)
        self.assertNotIn("driver XRUNs", output)
        self.assertNotIn("dropped to normal priority", output)

    def test_xruns_on_device_default_suggest_an_explicit_size_without_doubling_the_default(self):
        self.log("recordbox.log", opened("default", 48000, "default", 1024), timing(2, 0))
        output = self.run_check()
        self.assertIn("Last session: 2 driver XRUNs", output)
        # One size above the machine's suggestion (128, 256 or 512), not above PipeWire's 1024.
        size = self.shared_buffer(output)
        self.assertIn(size, (256, 512, 1024))
        recommendations = output.split("\nRecommendations\n", 1)[1]
        self.assertIn("'device default'", recommendations)
        if size > 256:
            self.assertIn(f"choose {size} frames under Buffer size", recommendations)
            self.assertNotIn("Use 256 frames", recommendations)
        else:
            self.assertIn("Use 256 frames", recommendations)

    def test_xruns_suggest_one_size_above_the_buffer_that_had_them(self):
        # A demotion from an earlier output does not count against the current one.
        self.log("recordbox.log", SIGXCPU, opened("pipewire", 48000, "256 frames", 256), timing(3, 7))
        output = self.run_check()
        self.assertIn("Last session: 3 driver XRUNs (audible gaps) and 7 callbacks over budget", output)
        self.assertEqual(self.shared_buffer(output), 512)
        self.assertNotIn("dropped to normal priority", output)
        self.assertNotIn("Use 256 frames", output)

    def test_clean_session_and_demotion_on_a_direct_output(self):
        self.log("recordbox.log", opened("hw:CARD=PCH,DEV=0", 48000, "128 frames", 128),
                 line("21:00:02", "Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit"),
                 timing(0, 0))
        output = self.run_check()
        self.assertIn("Last session: no driver XRUNs and no callbacks over budget", output)
        self.assertIn("Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit", output)
        self.assertIn("Exclusive mode (direct to the sound card)", output)
        self.assertIn("Bluetooth", output)
        self.log("recordbox.log", opened("hw:CARD=PCH,DEV=0", 48000, "128 frames", 128), SIGXCPU)
        output = self.run_check()
        self.assertIn("dropped to normal priority", output)
        direct = re.search(r"Direct output \(hw:CARD=…,DEV=0\)[^:]*: buffer (\d+) frames", output)
        self.assertIsNotNone(direct, output)
        self.assertGreaterEqual(int(direct.group(1)), 256)

    def test_missing_log_and_cyclictest_reading(self):
        output = self.run_check("--latency-test=1")
        self.assertIn("No recordbox log at", output)
        self.assertIn("cyclictest is not installed", output)
        self.shim("cyclictest", CYCLICTEST)
        output = self.run_check("--latency-test=1")
        self.assertIn("Worst wake-up 250 µs (average 6 µs): fine for 128 frames", output)
        self.assertGreaterEqual(self.shared_buffer(output), 128)


if __name__ == "__main__":
    unittest.main()
