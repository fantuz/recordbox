"""Check bundled prolink with synthetic data, without a deck or music library."""
import argparse
import json
import re
import struct
import subprocess
import tempfile
from pathlib import Path


def discovery_capture() -> bytes:
    # Ethernet/IPv4/UDP, one synthetic keep-alive. Only written to a file;
    # it is never transmitted and does not contain a real device identifier.
    payload = bytearray(54)
    payload[:11] = b"Qspt1WmJOL\x06"
    payload[12:22] = b"TEST-DECK1"
    payload[32:36] = b"\x01\x02\x00\x36"
    payload[36:44] = b"\x01\x01\x02\x00\x00\x00\x00\x01"
    payload[44:48] = bytes((192, 0, 2, 1))
    udp = struct.pack(">HHHH", 50000, 50000, 8 + len(payload), 0)
    ip = struct.pack(">BBHHHBBH4s4s", 0x45, 0, 20 + len(udp) + len(payload),
                     0, 0, 1, 17, 0, bytes((192, 0, 2, 1)), bytes((192, 0, 2, 255)))
    ethernet = bytes.fromhex("ffffffffffff0200000000010800")
    frame = ethernet + ip + udp + payload
    return (struct.pack("<IHHIIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1)
            + struct.pack("<IIII", 1, 0, len(frame), len(frame)) + frame)


def check_test_deck(exe: Path) -> None:
    # The full helper builds the demo in memory and uses ephemeral loopback ports.
    report = json.loads(subprocess.check_output(
        [exe, "test-deck", "--demo", "--track", "2"], timeout=35))
    if (not isinstance(report, dict) or report.get("schema_version") != 1
            or report.get("mode") != "loopback" or report.get("demo") is not True):
        raise SystemExit("Bundled prolink did not return a v1 loopback demo report")
    load = report.get("load")
    # The pinned demo generates a two-second mono 16-bit WAV at 44.1 kHz.
    size = 44 + 2 * 44_100 * 2
    last = size - 4096
    reads = [{"offset": offset, "bytes": 4096} for offset in (0, last // 2, last)]
    if (not isinstance(load, dict) or load.get("title") != "Night Bus"
            or load.get("size") != size or load.get("reads") != reads):
        raise SystemExit("Expected demo track 2 and complete start, middle and end reads")


def check_loopback_only(exe: Path) -> None:
    # The original v0.8.3 silently accepted this flag. Check the actual binary
    # because a newer revision can report the same version string.
    invalid = subprocess.run(
        [exe, "test-deck", "--demo", "--interface", "__unused_adapter__"],
        capture_output=True, timeout=10)
    if (invalid.returncode != 1 or invalid.stdout
            or b"Omit --interface" not in invalid.stderr):
        raise SystemExit("Expected Test Deck to refuse an explicit adapter")


def check_link_export(exe: Path) -> None:
    usage = subprocess.check_output([exe, "link-export", "--help"], timeout=10)
    if any(flag not in usage for flag in (b"--usb", b"--interface", b"--stop-on-stdin-eof")):
        raise SystemExit("Missing supervised USB Link Export support")
    # Neither standalone nor parent-supervised sharing may guess an adapter.
    for flags in ([], ["--stop-on-stdin-eof"]):
        invalid = subprocess.run([exe, "link-export", "--usb", "unused", *flags],
                                 input=b"", capture_output=True, timeout=10)
        if (invalid.returncode != 1 or b"--interface" not in invalid.stderr
                or b"LINK_EXPORT_READY" in invalid.stdout):
            raise SystemExit("USB Link Export did not reject a missing adapter before startup")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("exe", type=Path)
    parser.add_argument("--wired", action="store_true")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    if args.wired or exe.name != "prolink-offline.exe":
        check_link_export(exe)
        check_loopback_only(exe)
        check_test_deck(exe)
        print("prolink loaded demo track 2 and read three audio ranges on loopback")
    if args.wired:
        help_text = subprocess.check_output([exe, "serve", "--help"], timeout=10)
        if b"--interface" not in help_text or b"--stop-file" not in help_text:
            raise SystemExit("Wired helper lacks explicit binding or graceful stop")
        for argv, message in (
            (["devices"], b"--interface"),
            (["devices", "--interface", "__recordbox_missing_adapter__"], b"No eligible"),
            (["serve", "--usb", "unused"], b"--interface"),
        ):
            result = subprocess.run([exe, *argv], capture_output=True, timeout=10)
            if result.returncode != 1 or message not in result.stderr:
                raise SystemExit(f"Wired helper did not reject {argv!r}: {result.stderr!r}")
    with tempfile.TemporaryDirectory() as temp:
        fixture = Path(temp) / "synthetic.pcap"
        fixture.write_bytes(discovery_capture())
        result = subprocess.run([exe, "pcap", fixture], check=True, timeout=10,
                                text=True, stdout=subprocess.PIPE)
        root = Path(temp) / "test export café"
        catalog = root / "PIONEER" / "rekordbox"
        catalog.mkdir(parents=True)
        classic = struct.pack("<III", 0, 4096, 1) + bytes(4096 - 12)
        pdb = catalog / "export.pdb"
        pdb.write_bytes(classic)
        marker = catalog / "exportLibrary.db"
        sentinel = b"standalone presence-only fixture"
        marker.write_bytes(sentinel)
        doctor = subprocess.run([exe, "doctor", root, "--json", "--check-analysis"],
                                check=True, timeout=10, stdout=subprocess.PIPE)
        report = json.loads(doctor.stdout)
        if (report.get("schema_version") != 1 or report.get("format") != "both"
                or report.get("classic_inspected") is not True
                or report.get("one_library_detected") is not True
                or pdb.read_bytes() != classic or marker.read_bytes() != sentinel):
            raise SystemExit("Bundled prolink did not produce a read-only v1 export report")
    if not re.search(r"(?m)^\s*50000\s+1\s+discovery$", result.stdout):
        raise SystemExit(f"prolink did not identify the synthetic discovery datagram:\n{result.stdout}")
    if not re.search(r"(?im)^\s*keep.alive\s+1\s*$", result.stdout):
        raise SystemExit(f"prolink did not decode the synthetic keep-alive:\n{result.stdout}")
    print("prolink decoded one synthetic discovery keep-alive (offline)")
    print("prolink reported a synthetic dual-format export without changing it")


if __name__ == "__main__":
    main()
