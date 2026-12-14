"""Compare the standalone replay tool with Prolink's recorded CDJ sessions.

This checks the known Ethernet pcap and pcapng corpus, offline. Only expected
UDP payloads reach the reader. Never print raw frames, addresses or names.
"""
import argparse
import collections
from pathlib import Path
from struct import unpack_from
import subprocess
import sys

COUNTS = collections.Counter(peer=0, beat=0, position=0)
MAGIC = b"Qspt1WmJOL"


def require(condition, description):
    if not condition:
        raise ValueError(description)


def frames(path):
    """Parse the classic pcap and pcapng Ethernet variants in captures/S*."""
    require(path.stat().st_size <= 256 * 1024 * 1024, 'unexpected capture size')
    data = memoryview(path.read_bytes())
    if data[:4] != b"\x0a\x0d\x0d\x0a":
        COUNTS["pcap"] += 1
        order = {b"\xd4\xc3\xb2\xa1": "<", b"\xa1\xb2\xc3\xd4": ">"}[bytes(data[:4])]
        require(unpack_from(order + "I", data, 20)[0] == 1, "non-Ethernet capture")
        pos = 24
        while pos < len(data):
            size = unpack_from(order + "I", data, pos + 8)[0]
            pos += 16
            require(pos + size <= len(data), "truncated pcap record")
            yield data[pos:pos + size]
            pos += size
        return
    COUNTS["pcapng"] += 1
    pos, order, interfaces = 0, "<", []
    while pos < len(data):
        if data[pos:pos + 4] == b"\x0a\x0d\x0d\x0a":
            order = {b"\x4d\x3c\x2b\x1a": "<", b"\x1a\x2b\x3c\x4d": ">"}[bytes(data[pos+8:pos+12])]
            interfaces = []
        kind, size = unpack_from(order + "II", data, pos)
        end = pos + size
        require(size >= 12 and end <= len(data) and
                unpack_from(order + "I", data, end - 4)[0] == size, "invalid pcapng block")
        if kind == 1:
            interfaces.append(unpack_from(order + "H", data, pos + 8)[0])
        elif kind in (2, 3, 6):
            if kind == 3:
                iface, start = 0, pos + 12
                n = min(unpack_from(order + "I", data, pos + 8)[0], end - 4 - start)
            else:
                iface = unpack_from(order + ("H" if kind == 2 else "I"), data, pos + 8)[0]
                start, n = pos + 28, unpack_from(order + "I", data, pos + 20)[0]
            require(interfaces[iface] == 1 and start+n <= end-4, "unexpected pcapng frame")
            yield data[start:start+n]
        pos = end


def relevant(frame):
    if len(frame) < 14:
        return
    ip = 14
    while frame[ip-2:ip] in (b"\x81\x00", b"\x88\xa8"):
        ip += 4
    if frame[ip-2:ip] != b"\x08\x00" or len(frame) < ip+20 or frame[ip+9] != 17:
        return
    if frame[ip] >> 4 != 4 or unpack_from("!H", frame, ip+6)[0] & 0x3fff:
        return
    udp = ip + (frame[ip] & 15) * 4
    require(udp >= ip + 20 and udp + 8 <= len(frame), "incomplete UDP header")
    port, size = unpack_from("!HH", frame, udp+2)
    if port not in (50000, 50001):
        return
    payload = frame[udp+8:udp+size]
    require(len(payload) == size-8, "incomplete LINK datagram")
    if payload[:10] != MAGIC or len(payload) <= 10:
        return
    kind = {(50000, 6): "peer", (50001, 0x28): "beat", (50001, 11): "position"}.get((port, payload[10]))
    if kind:
        require(len(payload) == {"peer": 54, "beat": 96, "position": 60}[kind], "unexpected packet length")
        return port, kind, bytes(payload)


def expected(kind, p):
    """Independently derive every printed field from the documented offsets."""
    start = 12 if kind == "peer" else 11
    name = p[start:start+20].split(b"\0", 1)[0].decode("ascii").strip()
    if name.upper() in ("CDJ-2000NEXUS", "CDJ-2000NXS"):
        COUNTS["CDJ-2000NXS " + kind] += 1
    if kind == "peer":
        return f"peer\t{p[36]}\t{name}"
    player = p[33]
    if kind == "position":
        seconds, ms, centi, deci = unpack_from("!IIi8xI", p, 36)
        bpm = "-" if deci in (0, 0xffffffff) else f"{deci/10:.2f}"
        return f"position\t{player}\t{name}\t{seconds}\t{ms}\t{centi/100:+.2f}\t{bpm}"
    pitch, tempo, beat = unpack_from("!I2xHB", p, 84)
    require(player == p[95], "contradictory player numbers")
    def delay(offset):
        ms = unpack_from("!I", p, offset)[0]
        return "-" if not pitch or ms == 0xffffffff else f"{ms * (1 << 20) / pitch:.2f}"
    rate = pitch / (1 << 20)
    return f"beat\t{player}\t{name}\t{beat}\t{tempo/100:.2f}\t{tempo/100*rate:.2f}\t{delay(36)}\t{delay(44)}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("replay", type=Path, help="compiled Recordbox replay executable")
    parser.add_argument("captures", type=Path, help="Prolink checkout's captures directory")
    args = parser.parse_args()
    rows, refs = bytearray(), []
    for path in sorted(args.captures.glob("S*/run.pcap")):
        for frame in frames(path):
            COUNTS["frames"] += 1
            match = relevant(frame)
            if match:
                port, kind, payload = match
                COUNTS[kind] += 1
                rows.extend(f"{port} {payload.hex()}\n".encode("ascii"))
                refs.append(expected(kind, payload))
    print("Capture counts", dict(sorted(COUNTS.items())))
    require(COUNTS["pcap"] + COUNTS["pcapng"] >= 37 and
            COUNTS["CDJ-2000NXS peer"] >= 7435 and COUNTS["CDJ-2000NXS beat"] >= 5584,
            "incomplete CDJ-2000NXS corpus")
    result = subprocess.run([args.replay.resolve(strict=True), "--details-stdin"], input=rows, capture_output=True, timeout=90)
    require(result.returncode == 0, "replay process failed")
    actual = result.stdout.decode("utf-8").splitlines()
    want, got = collections.Counter(refs), collections.Counter(actual)
    missed, extras = want - got, got - want
    print("Match counts", {"expected": len(refs), "decoded": len(actual),
          "missing": missed.total(), "unexpected": extras.total(), "in_order": actual == refs})
    if missed or extras:
        for label, rows in [("missing", missed), ("unexpected", extras)]:
            print(label, {k:sum(n for r, n in rows.items() if r.startswith(k+"\t"))
                          for k in ("peer", "beat", "position")})
    return int(actual != refs)


if __name__ == "__main__":
    sys.exit(main())
