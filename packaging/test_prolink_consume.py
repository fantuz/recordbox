import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import check_prolink_consume as checks


class ProlinkConsumeTests(unittest.TestCase):
    @patch.object(checks.subprocess, "run")
    def test_offline_windows_helper_only_inspects_local_fixtures(self, run):
        doctor = {"schema_version": 1, "format": "both", "classic_inspected": True,
                  "one_library_detected": True}
        run.side_effect = [
            subprocess.CompletedProcess([], 0, "50000 1 discovery\nkeep-alive 1\n"),
            subprocess.CompletedProcess([], 0, json.dumps(doctor)),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "prolink-offline.exe"
            exe.touch()
            with patch("sys.argv", ["check", str(exe)]), patch("builtins.print"):
                checks.main()
        self.assertEqual([call.args[0][1] for call in run.call_args_list], ["pcap", "doctor"])

    @patch.object(checks.subprocess, "run")
    def test_loopback_refuses_adapters_and_rejects_the_previous_helper_behavior(self, run):
        exe = Path("prolink")
        run.return_value = subprocess.CompletedProcess([], 1, b"", b"Omit --interface.")
        checks.check_loopback_only(exe)
        self.assertEqual(run.call_args.args[0], [
            exe, "test-deck", "--demo", "--interface", "__unused_adapter__"])
        for result in [
            subprocess.CompletedProcess([], 0, b'{"demo":true}', b""),
            subprocess.CompletedProcess([], 1, b"", b"unknown adapter"),
            subprocess.CompletedProcess([], 1, b"started", b"Omit --interface."),
        ]:
            with self.subTest(result=result), self.assertRaises(SystemExit):
                run.return_value = result
                checks.check_loopback_only(exe)

    @patch.object(checks.subprocess, "check_output")
    def test_demo_requires_the_selected_track_and_all_three_ranges(self, output):
        exe = Path("prolink.exe")
        reads = [{"offset": n, "bytes": 4096} for n in (0, 86174, 172348)]
        load = {"title": "Night Bus", "size": 176444, "reads": reads}
        report = {"schema_version": 1, "mode": "loopback", "demo": True, "load": load}
        output.return_value = json.dumps(report)
        checks.check_test_deck(exe)
        output.assert_called_once_with([exe, "test-deck", "--demo", "--track", "2"], timeout=35)
        for change in (
            {"demo": False}, {"mode": "other"}, {"schema_version": 2}, {"load": None},
            {"load": dict(load, title="First Light")}, {"load": dict(load, size=176443)},
            {"load": dict(load, reads=reads[:2])},
            {"load": dict(load, reads=[reads[0], reads[0], reads[2]])},
            {"load": dict(load, reads=[*reads[:2], dict(reads[2], bytes=4095)])},
        ):
            with self.subTest(change=change), self.assertRaises(SystemExit):
                output.return_value = json.dumps({**report, **change})
                checks.check_test_deck(exe)

    @patch.object(checks.subprocess, "check_output", return_value=b"--usb --interface --stop-on-stdin-eof")
    @patch.object(checks.subprocess, "run")
    def test_supervised_export_must_reject_a_missing_adapter_before_readiness(self, run, _):
        exe = Path("prolink")
        refused = subprocess.CompletedProcess([], 1, b"", b"requires --interface")
        run.return_value = refused
        checks.check_link_export(exe)
        args = [exe, "link-export", "--usb", "unused"]
        self.assertEqual([call.args[0] for call in run.call_args_list],
                         [args, [*args, "--stop-on-stdin-eof"]])
        for status, out, err in ((0, b"", b"--interface"), (1, b"", b"missing path"),
                                 (1, b"LINK_EXPORT_READY\n", b"--interface")):
            with self.subTest(status=status, out=out, err=err), self.assertRaises(SystemExit):
                run.side_effect = [refused, subprocess.CompletedProcess([], status, out, err)]
                checks.check_link_export(exe)
