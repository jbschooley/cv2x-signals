#!/usr/bin/env python3
"""Live C-V2X decoding on the laptop for the phone's drive view.

The phone app records every receiver's raw ITSQ stream to
Android/data/dev.local.v2xcapture/files/captures/<session>/<MAC>/raw.bin. This follows those files
over adb, decodes each capture in a process pool (PHY -> L2 -> J2735), and sends MAP/SPaT as JSON
lines to the app, which connects to 127.0.0.1:9123 on the phone (forwarded with adb reverse).

Usage:
  python live.py                   # follow the newest recording on the phone
  python live.py --file raw.bin    # test: replay a local raw.bin at its recorded pace
"""
import argparse, json, os, queue, socket, struct, subprocess, sys, threading, time
from concurrent.futures import ProcessPoolExecutor

import numpy as np

import to_app

PORT = 9123
BASE = "/sdcard/Android/data/dev.local.v2xcapture/files/captures"
HDR = 44


# ── decoding (runs in worker processes) ─────────────────────────────────────

def decode(rec):
    """One ITSQ record -> list of decoded messages (JSON-safe dicts with msg/value)."""
    import rx, l2
    out = []
    try:
        r = rx.receive_sci(rec)
        if not (r and r["ok"]):
            return out
        r["sf"].set_t0(r["t0"])
        p = rx.decode_pssch(r["sf"], r)
        if not p["ok"]:
            return out
        m = l2.parse(np.packbits(p["bits"]).tobytes())
        if m.get("msg") in ("SPAT", "MAP") and "value" in m:
            # same normalisation as run_l2.py (bytes -> hex), so to_app reads it the same way
            out.append(json.loads(json.dumps(m, default=lambda o: o.hex() if isinstance(o, bytes) else str(o))))
    except Exception as e:  # one odd capture must not stop a drive
        print("decode error:", type(e).__name__, e, file=sys.stderr)
    return out


# ── ITSQ stream ─────────────────────────────────────────────────────────────

def records(chunks):
    """Yield ITSQ record dicts (as itsq.records makes them) from an iterator of byte chunks."""
    buf = bytearray()
    for chunk in chunks:
        buf += chunk
        i = buf.find(b"ITSQ")
        end = 0
        while i >= 0 and i + HDR <= len(buf):
            n, = struct.unpack_from("<H", buf, i + 32)
            if i + HDR + n > len(buf):
                break
            h = bytes(buf[i:i + HDR])
            yield dict(seq=struct.unpack_from("<I", h, 8)[0], uptime_us=struct.unpack_from("<I", h, 12)[0],
                       mhz=struct.unpack_from("<H", h, 20)[0], decim=h[22], gainbyte=h[23],
                       fs=struct.unpack_from("<I", h, 24)[0], foff_hz=struct.unpack_from("<i", h, 28)[0],
                       n=n, hdr=h, raw=np.frombuffer(bytes(buf[i + HDR:i + HDR + n]), np.uint8))
            end = i + HDR + n
            i = buf.find(b"ITSQ", end)
        if end:
            del buf[:end]
        elif len(buf) > 1 << 20:
            del buf[:-64]


def follow_phone(path):
    """Bytes appended to a file on the phone, as they arrive (starts at the current end)."""
    p = subprocess.Popen(["adb", "exec-out", "tail", "-c", "0", "-f", path], stdout=subprocess.PIPE)
    while True:
        b = p.stdout.read1(65536)
        if not b:
            return
        yield b


def replay_file(path):
    """A local raw.bin, paced by the receiver uptime in the records (test mode)."""
    data = open(path, "rb").read()
    t0 = None
    start = time.time()
    for rec_start in range(0, len(data), 4096):
        chunk = data[rec_start:rec_start + 4096]
        i = chunk.find(b"ITSQ")
        if i >= 0 and i + 16 <= len(chunk):
            up = struct.unpack_from("<I", chunk, i + 12)[0] / 1e6
            t0 = up if t0 is None else t0
            time.sleep(max(0, (up - t0) - (time.time() - start)))
        yield chunk


def newest_session():
    out = subprocess.run(["adb", "shell", f"ls {BASE}"], capture_output=True, text=True).stdout.split()
    return sorted(out)[-1] if out else None


# ── output to the app ───────────────────────────────────────────────────────

class Broadcast:
    """TCP server the app connects to; new clients first get every MAP seen so far."""

    CACHE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out", "maps_cache.json")

    def __init__(self):
        self.clients, self.maps, self.lock = [], {}, threading.Lock()
        if os.path.exists(self.CACHE):  # MAPs from earlier drives: geometry rarely changes, MAP is rare
            self.maps = {m["id"]: m for m in json.load(open(self.CACHE))}
        srv = socket.socket()
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", PORT))
        srv.listen()
        threading.Thread(target=self._accept, args=(srv,), daemon=True).start()

    def _accept(self, srv):
        while True:
            c, _ = srv.accept()
            with self.lock:
                for m in self.maps.values():
                    self._send(c, {"map": m})
                self.clients.append(c)
            print("app connected")

    def _send(self, c, obj):
        try:
            c.sendall((json.dumps(obj, separators=(",", ":")) + "\n").encode())
            return True
        except OSError:
            return False

    def send(self, obj):
        with self.lock:
            if "map" in obj:
                self.maps[obj["map"]["id"]] = obj["map"]
                os.makedirs(os.path.dirname(self.CACHE), exist_ok=True)
                json.dump(list(self.maps.values()), open(self.CACHE, "w"))
            self.clients = [c for c in self.clients if self._send(c, obj)]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--file", help="replay a local raw.bin instead of following the phone")
    ap.add_argument("--workers", type=int, default=max(1, os.cpu_count() - 2))
    a = ap.parse_args()

    if not a.file:
        subprocess.run(["adb", "reverse", f"tcp:{PORT}", f"tcp:{PORT}"], check=True)
    out = Broadcast()
    jobs = queue.Queue()
    sources = {}

    def reader(name, chunks):
        for rec in records(chunks):
            jobs.put((name, rec))

    def watch():  # start following each receiver's file as it appears
        while True:
            if a.file:
                if "file" not in sources:
                    sources["file"] = threading.Thread(target=reader, args=("file", replay_file(a.file)), daemon=True)
                    sources["file"].start()
            else:
                s = newest_session()
                if s:
                    macs = subprocess.run(["adb", "shell", f"ls {BASE}/{s}"], capture_output=True, text=True).stdout.split()
                    for m in macs:
                        key = f"{s}/{m}"  # a new recording session means new files, even for the same receiver
                        if key not in sources:
                            print(f"following {key}")
                            t = threading.Thread(target=reader, args=(m, follow_phone(f"{BASE}/{key}/raw.bin")), daemon=True)
                            sources[key] = t
                            t.start()
            time.sleep(5)

    threading.Thread(target=watch, daemon=True).start()
    seen = set()
    stats = dict(captures=0, spat=0, map=0, dropped=0)
    pending = []
    with ProcessPoolExecutor(a.workers) as pool:
        print(f"decoding with {a.workers} workers; app connects on 127.0.0.1:{PORT}")
        last = time.time()
        while True:
            # keep the pool busy, but never build a backlog: old captures are worthless live
            while len(pending) < a.workers * 2:
                try:
                    name, rec = jobs.get(timeout=0.05)
                except queue.Empty:
                    break
                while jobs.qsize() > a.workers:  # behind: skip to recent captures
                    name, rec = jobs.get()
                    stats["dropped"] += 1
                pending.append(pool.submit(decode, rec))
                stats["captures"] += 1
            for f in [f for f in pending if f.done()]:
                pending.remove(f)
                for m in f.result():
                    for ix in m["value"]["intersections"]:
                        if m["msg"] == "MAP":
                            out.send({"map": to_app.map_intersection(ix)})
                            stats["map"] += 1
                        else:
                            t, iid, now, groups = to_app.spat_rows(ix, time.gmtime().tm_year)
                            if (t, iid) in seen:
                                continue  # both receivers heard the same message
                            seen.add((t, iid))
                            out.send({"spat": {"t": t, "id": iid, "now": now, "groups": groups}})
                            stats["spat"] += 1
            if time.time() - last > 10:
                last = time.time()
                print(time.strftime("%H:%M:%S"), stats, f"queue {jobs.qsize()}", flush=True)


if __name__ == "__main__":
    main()
