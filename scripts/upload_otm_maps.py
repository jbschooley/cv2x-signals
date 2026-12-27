#!/usr/bin/env python3
"""
Extract unique US SAE J2735 MAP (MapData) UPER payloads from local V2X captures,
wrap them in synthetic unsigned European ETSI ITS-G5 MAPEM frames (IEEE 802.11 QoS Data
+ LLC/SNAP 0x8947 + GeoNetworking SHB + BTP-B 2003 + ItsPduHeader), and upload them
anonymously to OpenTrafficMap (cits1.opentrafficmap.org:8883).

Uses only Python standard library for MQTT-over-TLS and J2735 unwrapping (optional
`websockets` package is used to skip intersections already present on OpenTrafficMap).
"""

import argparse
import asyncio
import csv
import glob
import hashlib
import json
import os
import secrets
import socket
import ssl
import struct
import sys
import time
from pathlib import Path

BROKER_HOST = "cits1.opentrafficmap.org"
BROKER_PORT = 8883
ETSI_EPOCH_MS = 1072915200000  # 2004-01-01T00:00:00Z
ETSI_LEAP_MS = 5000            # 5 leap seconds 2004->2026


# ── L2 unwrap: MAC -> RLC UM5 -> PDCP SLRB -> IEEE 1609.3 WSMP -> 1609.2 -> J2735 ──

def unwrap_mac_sdus(tb: bytes):
    if len(tb) < 8 or (tb[0] >> 4) != 3:
        return []
    i = 7
    subs = []
    while True:
        if i >= len(tb):
            return []
        h = tb[i]
        e, lcid = (h >> 5) & 1, h & 0x1F
        i += 1
        if e == 1 and lcid != 31:
            if i >= len(tb):
                return []
            l0 = tb[i]
            if l0 & 0x80:
                if i + 1 >= len(tb):
                    return []
                ln = ((l0 & 0x7F) << 8) | tb[i + 1]
                i += 2
            else:
                ln = l0
                i += 1
            subs.append((lcid, ln))
        else:
            subs.append((lcid, None))
        if e == 0:
            break
    out = []
    for lcid, ln in subs:
        if lcid == 31:
            continue
        if ln is None:
            ln = len(tb) - i
        if i + ln > len(tb):
            return []
        out.append(tb[i:i + ln])
        i += ln
    return out


def unwrap_rlc_complete_sdus(pdu: bytes):
    if not pdu:
        return []
    h = pdu[0]
    fi, ext = h >> 6, (h >> 5) & 1
    bit = 8
    lis = []

    def get_bit(q):
        return (pdu[q // 8] >> (7 - (q % 8))) & 1

    while ext:
        if (bit + 11) // 8 >= len(pdu):
            return []
        ext = get_bit(bit)
        li = 0
        for k in range(1, 12):
            li = (li << 1) | get_bit(bit + k)
        lis.append(li)
        bit += 12
    p = (bit + 7) // 8
    rest = len(pdu) - p - sum(lis)
    if rest < 0:
        return []
    lis.append(rest)
    elems = []
    for n in lis:
        elems.append(pdu[p:p + n])
        p += n
    last = len(elems) - 1
    complete = []
    for k, elem in enumerate(elems):
        starts = k > 0 or (fi & 2) == 0
        ends = k < last or (fi & 1) == 0
        if starts and ends and elem:
            complete.append(elem)
    return complete


def unwrap_dot2(b: bytes, p: int, depth: int = 0):
    if p + 2 >= len(b) or b[p] != 3:
        return None
    t = b[p + 1]
    if t == 0x80:
        i = p + 2
        l0 = b[i]
        if (l0 & 0x80) == 0:
            i += 1
            ln = l0
        else:
            k = l0 & 0x7F
            if k > 4 or i + 1 + k > len(b):
                return None
            ln = int.from_bytes(b[i + 1:i + 1 + k], "big")
            i += 1 + k
        if i + ln > len(b):
            return None
        return b[i:i + ln]
    if t == 0x81 and depth == 0:
        if p + 4 >= len(b) or b[p + 2] != 0 or (b[p + 3] & 0x40) == 0:
            return None
        return unwrap_dot2(b, p + 4, 1)
    return None


def unwrap_sdu_to_message_frame(sdu: bytes):
    if len(sdu) < 10 or (sdu[0] >> 5) != 3 or sdu[5] != 1:
        return None
    wsmp = sdu[6:]
    p = 0
    nh = wsmp[p]
    if (nh & 7) != 3:
        return None
    p += 1
    if nh & 8:
        count = wsmp[p]
        p += 1
        for _ in range(count):
            if p + 1 >= len(wsmp):
                return None
            p += 2 + wsmp[p + 1]
    if p >= len(wsmp) or wsmp[p] != 0:
        return None
    p += 1
    f0 = wsmp[p]
    n = 1 if f0 < 0x80 else (2 if f0 < 0xC0 else (3 if f0 < 0xE0 else 4))
    psid = int.from_bytes(wsmp[p:p + n], "big")
    if psid != 0xE0000017:  # MAP PSID only
        return None
    p += n
    l0 = wsmp[p]
    if l0 & 0x80:
        ln = ((l0 & 0x3F) << 8) | wsmp[p + 1]
        p += 2
    else:
        ln = l0
        p += 1
    if p + ln > len(wsmp):
        return None
    return unwrap_dot2(wsmp[:p + ln], p, 0)


def extract_map_uper_from_frame(frame: bytes):
    """Strip US J2735 MessageFrame (id=18, open-type length) -> verbatim MapData UPER bytes."""
    if len(frame) < 4:
        return None
    if frame[0] & 0x80:  # extension
        return None
    msg_id = ((frame[0] & 0x7F) << 8) | frame[1]
    if msg_id != 18:  # 18 = MAP
        return None
    l0 = frame[2]
    if (l0 & 0x80) == 0:
        start, ln = 3, l0
    elif (l0 & 0xC0) == 0x80:
        if len(frame) < 4:
            return None
        start, ln = 4, ((l0 & 0x3F) << 8) | frame[3]
    else:
        return None
    if start + ln > len(frame):
        return None
    return frame[start:start + ln]


def extract_map_uper_from_tb(tb: bytes):
    for pdu in unwrap_mac_sdus(tb):
        for sdu in unwrap_rlc_complete_sdus(pdu):
            frame = unwrap_sdu_to_message_frame(sdu)
            if frame is not None:
                uper = extract_map_uper_from_frame(frame)
                if uper:
                    return uper
    return None


# ── Minimal UPER header reader for MapData (id, name, refLat, refLon) ────────

class BitReader:
    def __init__(self, data: bytes):
        self.d = data
        self.pos = 0
        self.end = len(data) * 8

    def bits(self, n: int) -> int:
        if self.pos + n > self.end:
            raise ValueError("EOF")
        v = 0
        for _ in range(n):
            v = (v << 1) | ((self.d[self.pos // 8] >> (7 - (self.pos % 8))) & 1)
            self.pos += 1
        return v

    def flag(self) -> bool:
        return self.bits(1) != 0

    def cons(self, lo: int, hi: int) -> int:
        span = hi - lo + 1
        n = (span - 1).bit_length()
        return lo + self.bits(n)

    def ia5(self, lo: int, hi: int) -> str:
        n = self.cons(lo, hi)
        return bytes(self.bits(7) for _ in range(n)).decode("ascii", "replace")


def parse_map_uper_summary(uper: bytes):
    """Read (intersection_id, name, lat, lon) from the start of a J2735 MapData UPER payload."""
    b = BitReader(uper)
    _ext = b.flag()
    o = [b.flag() for _ in range(8)]  # ts, layerType, layerID, intersections, ...
    if o[0]:
        b.cons(0, 527040)
    b.bits(7)  # msgIssueRevision
    if o[1]:
        if b.flag():
            raise ValueError("ext layerType")
        b.bits(3)
    if o[2]:
        b.cons(0, 100)
    if not o[3]:
        return None
    count = b.cons(1, 32)
    if count < 1:
        return None
    _iext = b.flag()
    io = [b.flag() for _ in range(5)]  # name, laneWidth, ...
    name = b.ia5(1, 63) if io[0] else ""
    if b.flag():  # region optional
        b.bits(16)
    iid = b.bits(16)
    b.bits(7)  # revision
    _pext = b.flag()
    _po = [b.flag() for _ in range(2)]
    lat = b.cons(-900_000_000, 900_000_001) / 1e7
    lon = b.cons(-1_800_000_000, 1_800_000_001) / 1e7
    return iid, name or str(iid), lat, lon


# ── Synthetic ETSI ITS-G5 802.11 MAPEM builder (matches OpenTrafficMapUploader.java) ──

def synthetic_mac(iid: int) -> bytes:
    h = hashlib.sha256(f"v2x-otm:{iid}".encode("utf-8")).digest()
    return bytes([0x02, h[0], h[1], h[2], (iid >> 8) & 0xFF, iid & 0xFF])


def synthetic_station_id(mac: bytes) -> int:
    return (mac[1] << 24) | (mac[2] << 16) | (mac[3] << 8) | mac[5]


def build_etsi_mapem(iid: int, lat: float, lon: float, uper: bytes, seq: int, epoch_ms: int) -> bytes:
    mac = synthetic_mac(iid)
    station_id = synthetic_station_id(mac)
    gn_pl = 4 + 6 + len(uper)
    seq_ctrl = (seq & 0x0FFF) << 4
    tst = (epoch_ms - ETSI_EPOCH_MS + ETSI_LEAP_MS) & 0xFFFFFFFF

    dot11 = (
        b"\x88\x00\x00\x00"
        + b"\xff\xff\xff\xff\xff\xff"
        + mac
        + b"\xff\xff\xff\xff\xff\xff"
        + struct.pack("<HH", seq_ctrl, 0)
    )
    llc = b"\xaa\xaa\x03\x00\x00\x00\x89\x47"
    gn = (
        b"\x11\x00\x1a\x01"
        + b"\x20\x50\x02\x00"
        + struct.pack(">H", gn_pl)
        + b"\x01\x00"
        + b"\xbc\x00"
        + mac
        + struct.pack(">Iii", tst, round(lat * 1e7), round(lon * 1e7))
        + b"\x80\x00\x00\x00\x00\x00\x00\x00"
    )
    btp = struct.pack(">HH", 2003, 0)  # MAPEM
    its_hdr = struct.pack(">BBI", 2, 5, station_id)
    return dot11 + llc + gn + btp + its_hdr + uper


# ── Minimal MQTT 3.1.1 over TLS publisher ───────────────────────────────────

def _mqtt_str(s: str) -> bytes:
    b = s.encode("utf-8")
    return struct.pack(">H", len(b)) + b


def _mqtt_wrap(fixed: int, body: bytes) -> bytes:
    rem = bytearray()
    x = len(body)
    while True:
        d = x & 0x7F
        x >>= 7
        if x:
            d |= 0x80
        rem.append(d)
        if not x:
            break
    return bytes([fixed]) + bytes(rem) + body


def mqtt_publish_batch(node_id: str, packets: list[tuple[int, str, bytes]], delay_s: float = 0.25):
    ctx = ssl.create_default_context()
    raw_sock = socket.create_connection((BROKER_HOST, BROKER_PORT), timeout=15)
    sock = ctx.wrap_socket(raw_sock, server_hostname=BROKER_HOST)
    sock.settimeout(15)
    try:
        status_topic = f"its/{node_id}/status"
        info_topic = f"its/{node_id}/info"
        packet_topic = f"its/{node_id}/packet"

        vh = _mqtt_str("MQTT") + b"\x04\x26\x00\x3c" + _mqtt_str(node_id) + _mqtt_str(status_topic) + _mqtt_str("offline")
        sock.sendall(_mqtt_wrap(0x10, vh))
        ack = sock.recv(4)
        if len(ack) != 4 or ack[0] != 0x20 or ack[3] != 0x00:
            raise RuntimeError(f"MQTT CONNACK failed: {ack.hex()}")

        sock.sendall(_mqtt_wrap(0x31, _mqtt_str(status_topic) + b"online"))
        sock.sendall(_mqtt_wrap(0x30, _mqtt_str(info_topic) + b'{"ver":"0.1","hwv":"cli-cv2x"}'))

        for idx, (iid, name, pkt) in enumerate(packets, 1):
            sock.sendall(_mqtt_wrap(0x30, _mqtt_str(packet_topic) + pkt))
            print(f"  [{idx:2d}/{len(packets)}] uploaded MAPEM id={iid} ({name}), {len(pkt)} B, mac={pkt[10:16].hex(':')}")
            if delay_s > 0 and idx < len(packets):
                time.sleep(delay_s)

        time.sleep(0.5)
        sock.sendall(_mqtt_wrap(0x31, _mqtt_str(status_topic) + b"offline"))
        sock.sendall(b"\xe0\x00")
    finally:
        sock.close()


# ── Query existing OpenTrafficMap intersection IDs for Utah tiles ────────────

def fetch_existing_otm_ids(tiles=("8/48/95", "8/48/96")) -> set[int]:
    try:
        import websockets
    except ImportError:
        return set()

    async def _run():
        ids = set()
        async with websockets.connect("wss://opentrafficmap.org/ws_tiled", max_size=50 * 1024 * 1024) as ws:
            await ws.send(json.dumps({"type": "subscribe-tiles", "tiles": list(tiles)}))
            got = 0
            while got < len(tiles):
                msg = await asyncio.wait_for(ws.recv(), timeout=6.0)
                data = json.loads(msg)
                if data.get("type") == "tile-fullstatus":
                    got += 1
                    st = data.get("state") or {}
                    for tlm in (st.get("trafficLightMaps") or {}).values():
                        iid = tlm.get("intersectionId")
                        if iid is not None:
                            ids.add(int(iid))
        return ids

    try:
        return asyncio.run(_run())
    except Exception as e:
        print(f"Warning: could not fetch existing OTM tiles ({e})", file=sys.stderr)
        return set()


# ── Scan local captures for raw MAP UPER payloads ────────────────────────────

def collect_local_maps(root: Path, extra_paths: list[str]) -> dict[int, tuple[str, float, float, bytes, str]]:
    csv_files = set()
    if extra_paths:
        for p in extra_paths:
            csv_files.update(glob.glob(p, recursive=True))
    else:
        for pat in (
            str(root / "drive-captures/**/*.csv"),
            str(root / "cv2x-decoder/out/tb_*.csv"),
            str(root / "esp32-capture/**/*.csv"),
        ):
            csv_files.update(glob.glob(pat, recursive=True))

    found: dict[int, tuple[str, float, float, bytes, str]] = {}
    for p in sorted(csv_files):
        if not os.path.isfile(p) or os.path.getsize(p) == 0:
            continue
        try:
            with open(p, errors="ignore") as f:
                first = f.readline()
                f.seek(0)
                if "uper_hex" in first:
                    for row in csv.DictReader(f):
                        hx = (row.get("uper_hex") or "").strip()
                        if not hx:
                            continue
                        uper = bytes.fromhex(hx)
                        parsed = parse_map_uper_summary(uper)
                        if not parsed:
                            continue
                        iid, name, lat, lon = parsed
                        if iid not in found or len(uper) > len(found[iid][3]):
                            found[iid] = (name, lat, lon, uper, p)
                elif "message" in first and "hex" in first:
                    for row in csv.DictReader(f):
                        msg = (row.get("message") or "").strip()
                        if not msg.startswith("MAP:"):
                            continue
                        hx = (row.get("hex") or "").strip()
                        if not hx:
                            continue
                        uper = extract_map_uper_from_tb(bytes.fromhex(hx))
                        if not uper:
                            continue
                        parsed = parse_map_uper_summary(uper)
                        if not parsed:
                            continue
                        iid, name, lat, lon = parsed
                        if iid not in found or len(uper) > len(found[iid][3]):
                            found[iid] = (name, lat, lon, uper, p)
                elif os.path.basename(p).startswith("tb_"):
                    for row in csv.reader(f):
                        if len(row) < 5:
                            continue
                        hx = row[4].strip()
                        if "e0000017" not in hx.lower():
                            continue
                        uper = extract_map_uper_from_tb(bytes.fromhex(hx))
                        if not uper:
                            continue
                        parsed = parse_map_uper_summary(uper)
                        if not parsed:
                            continue
                        iid, name, lat, lon = parsed
                        if iid not in found or len(uper) > len(found[iid][3]):
                            found[iid] = (name, lat, lon, uper, p)
        except Exception:
            continue
    return found


def main():
    ap = argparse.ArgumentParser(description="Upload captured J2735 MAPs to OpenTrafficMap as ETSI MAPEM")
    ap.add_argument("--dry-run", action="store_true", help="Inspect discovered MAPs without publishing")
    ap.add_argument("--include-existing", action="store_true", help="Upload even if intersectionId is already on OTM")
    ap.add_argument("--only", type=int, nargs="*", help="Only upload these specific intersection IDs")
    ap.add_argument("--node-id", default="", help="MQTT node ID (default: random v2xcapXXXXXX)")
    ap.add_argument("--delay", type=float, default=0.25, help="Delay between published packets in seconds")
    ap.add_argument("paths", nargs="*", help="Optional CSV paths/globs to scan instead of default repo captures")
    args = ap.parse_args()

    root = Path(__file__).resolve().parent.parent
    maps = collect_local_maps(root, args.paths)
    print(f"Found {len(maps)} unique raw MAP UPER payloads in local captures.")

    existing = set() if args.include_existing else fetch_existing_otm_ids()
    if existing:
        print(f"OpenTrafficMap currently has {len(existing)} Utah trafficLightMaps.")

    to_upload = []
    skipped = []
    now_ms = int(time.time() * 1000)
    seq = 1
    only_set = set(args.only) if args.only else None
    for iid in sorted(maps):
        if only_set is not None and iid not in only_set:
            continue
        name, lat, lon, uper, src = maps[iid]
        if iid in existing:
            skipped.append((iid, name))
            continue
        pkt = build_etsi_mapem(iid, lat, lon, uper, seq, now_ms)
        seq += 1
        to_upload.append((iid, name, lat, lon, pkt, src))

    if skipped:
        print(f"Skipping {len(skipped)} already on OpenTrafficMap: {[x[0] for x in skipped]}")
    print(f"Ready to upload {len(to_upload)} MAPEM frames:")
    for iid, name, lat, lon, pkt, _ in to_upload:
        print(f"  {iid:5d}  {lat:.5f}, {lon:.5f}  {len(pkt):4d} B  mac={pkt[10:16].hex(':')}  {name}")

    if args.dry_run or not to_upload:
        return

    node_id = args.node_id or f"v2xcap{secrets.token_hex(3)}"
    print(f"\nConnecting anonymously to mqtts://{BROKER_HOST}:{BROKER_PORT} as node '{node_id}'...")
    mqtt_publish_batch(node_id, [(iid, name, pkt) for iid, name, _, _, pkt, _ in to_upload], delay_s=args.delay)
    print(f"\nDone! Uploaded {len(to_upload)} MAPEM frames to OpenTrafficMap.")


if __name__ == "__main__":
    main()
