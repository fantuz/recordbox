"""Check bundled prolink's offline discovery decoder with synthetic traffic."""
import re
import struct
import subprocess
import sys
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


def main() -> None:
    exe = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        fixture = Path(temp) / "synthetic.pcap"
        fixture.write_bytes(discovery_capture())
        result = subprocess.run([exe, "pcap", fixture], check=True, timeout=10,
                                text=True, stdout=subprocess.PIPE)
    if not re.search(r"(?m)^\s*50000\s+1\s+discovery$", result.stdout):
        raise SystemExit(f"prolink did not identify the synthetic discovery datagram:\n{result.stdout}")
    if not re.search(r"(?im)^\s*keep.alive\s+1\s*$", result.stdout):
        raise SystemExit(f"prolink did not decode the synthetic keep-alive:\n{result.stdout}")
    print("prolink decoded one synthetic discovery keep-alive (offline)")


if __name__ == "__main__":
    main()
