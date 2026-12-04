#!/usr/bin/env python3
"""Parked field test: record both receivers, rotate the prototype through capture modes, score each segment.

    python3 fieldtest.py --proto /dev/cu.usbmodem1101 --stock /dev/cu.usbmodem101 --minutes 12

Every --segment seconds both boards start a new segment, and the prototype (ESPsoup V2XRX firmware) switches to
the next mode in --modes (each is the text after "V2XRX": "" = fixed gain 60, "AGC", "G50", ...). The stock board
(V2X2MAP 2.2.7) just records. Each finished segment is decoded with cv2x-rs and scored as it lands:
windows, windows with a decodable SCI, transport blocks (TB), TB per SCI window, SPaT, MAP.
At the end a per-(board, mode) table is printed and written to summary.csv. Stop early with SIGTERM or Ctrl-C.

Output: <out>/<board>/<NN>-<mode>/raw.bin (complete ITSQ records only) + firmware END lines in <out>/<board>/end.log.
"""
import argparse, csv, os, queue, re, signal, subprocess, sys, threading, time
from datetime import datetime

from capture import HDR, scan

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXAMPLES = os.path.join(ROOT, "cv2x-rs", "target", "release", "examples")
stop = threading.Event()
scoreq = queue.Queue()


def log(msg):
    print(f"{datetime.now():%H:%M:%S} {msg}", flush=True)


class Board(threading.Thread):
    def __init__(self, name, port, out, modes):
        super().__init__(daemon=True)
        self.name, self.port, self.out, self.modes = name, port, out, modes  # modes None = stock, never commanded
        self.seg, self.f, self.segdir, self.records = 0, None, None, 0
        self.roll = threading.Event()
        self.text = b""

    def mode(self):
        return "stock" if self.modes is None else (self.modes[self.seg % len(self.modes)] or "G60")

    def open_segment(self):
        self.segdir = os.path.join(self.out, self.name, f"{self.seg:02d}-{self.mode()}")
        os.makedirs(self.segdir, exist_ok=True)
        self.f, self.records, self.t0 = open(os.path.join(self.segdir, "raw.bin"), "wb"), 0, time.monotonic()

    def close_segment(self):
        self.f.close()
        if self.records:
            scoreq.put((self.name, self.mode(), self.segdir, self.records, time.monotonic() - self.t0))

    def pump(self, s, buf, wait_for=None, timeout=0.0):
        """Read for up to timeout s (or one read); write complete records; return True if wait_for text was seen."""
        end = time.monotonic() + timeout
        while True:
            chunk = s.read(s.in_waiting or 1)
            if chunk:
                buf += chunk
                self.text = (self.text + chunk)[-512:]
                last = 0
                for off, h in scan(buf):
                    self.f.write(buf[off:off + HDR + h[4]]); self.records += 1; last = off + HDR + h[4]
                if last:
                    del buf[:last]
                elif len(buf) > 1 << 20:
                    del buf[:-64]
                if wait_for and wait_for in self.text:
                    line = self.text[self.text.index(wait_for):].split(b"\n")[0]
                    self.text = b""
                    return line.decode("ascii", "replace")
            if time.monotonic() >= end:
                return None

    def start_mode(self, s, buf):
        cmd = ("V2XRX " + self.modes[self.seg % len(self.modes)]).strip() + "\n"
        for _ in range(4):
            s.write(cmd.encode())
            ok = self.pump(s, buf, b"OK V2XRX", 5)
            if ok:
                log(f"{self.name}: {ok}"); return
            if self.records:  # streaming even if the OK line was missed
                return
        log(f"{self.name}: no OK for {cmd.strip()!r}")

    def stop_mode(self, s, buf):
        s.write(b"STOP\n")
        line = self.pump(s, buf, b"END V2XRX", 6)
        with open(os.path.join(self.out, self.name, "end.log"), "a") as e:
            e.write(f"{self.seg:02d}-{self.mode()} {line}\n")
        if line:
            log(f"{self.name} [{self.mode()}]: {line}")

    def run(self):
        import serial
        s = serial.Serial()
        s.port, s.baudrate, s.timeout, s.dtr, s.rts = self.port, 115200, 0.2, False, False
        s.open()  # resets the board
        buf = bytearray()
        self.open_segment()
        if self.modes is not None:
            self.pump(s, buf, None, 3)  # boot text
            self.start_mode(s, buf)
        while not stop.is_set():
            self.pump(s, buf)
            if self.roll.is_set():
                self.roll.clear()
                if self.modes is not None:
                    self.stop_mode(s, buf)
                self.close_segment(); self.seg += 1; self.open_segment()
                if self.modes is not None:
                    self.start_mode(s, buf)
        if self.modes is not None:
            self.stop_mode(s, buf)
        self.close_segment()
        s.close()


def score(segdir):
    a = subprocess.run([os.path.join(EXAMPLES, "audit"), segdir], capture_output=True, text=True).stdout
    c = subprocess.run([os.path.join(EXAMPLES, "sci_compare"), segdir], capture_output=True, text=True).stdout
    t = re.search(r"(\d+) captures, (\d+) transport blocks, (\d+) SPAT blocks, (\d+) MAP blocks", a)
    sci = re.search(r"SCI f32 (\d+)", c)
    w, tb, spat, mp = map(int, t.groups()) if t else (0, 0, 0, 0)
    return w, int(sci.group(1)) if sci else 0, tb, spat, mp


def fmt(name, mode, secs, w, sci, tb, spat, mp):
    ratio = f"{100 * tb / sci:3.0f}%" if sci else "  - "
    return (f"{name:5s} {mode:5s} {secs:5.0f}s  windows {w:5d}  SCI {sci:4d}  TB {tb:4d}  TB/SCI {ratio}"
            f"  SPaT {spat:4d}  MAP {mp:3d}")


def scorer(results):
    while True:
        item = scoreq.get()
        if item is None:
            return
        name, mode, segdir, _, secs = item
        r = score(segdir)
        results.append((name, mode, secs) + r)
        log(fmt(name, mode, secs, *r))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--proto", help="serial port of the prototype (ESPsoup V2XRX) board")
    ap.add_argument("--stock", help="serial port of a V2X2MAP 2.2.7 board (optional)")
    ap.add_argument("--modes", default=",AGC,G50,G40", help='comma list of V2XRX arguments ("" = gain 60)')
    ap.add_argument("--segment", type=float, default=60, help="seconds per segment")
    ap.add_argument("--minutes", type=float, default=12, help="total run time")
    ap.add_argument("--out", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "captures",
                                                  datetime.now().strftime("fieldtest-%Y%m%d-%H%M%S")))
    a = ap.parse_args()
    for tool in ("audit", "sci_compare"):
        if not os.path.exists(os.path.join(EXAMPLES, tool)):
            sys.exit(f"build the decoder first: cargo build --release --examples (in cv2x-rs); missing {tool}")
    boards = []
    if a.proto:
        boards.append(Board("proto", a.proto, a.out, a.modes.split(",")))
    if a.stock:
        boards.append(Board("stock", a.stock, a.out, None))
    if not boards:
        sys.exit("give --proto and/or --stock")
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    results = []
    sc = threading.Thread(target=scorer, args=(results,), daemon=True); sc.start()
    log(f"recording to {a.out}; {a.segment:.0f} s segments for {a.minutes:g} min")
    for b in boards:
        b.start()
    t_end, next_roll = time.monotonic() + 60 * a.minutes, time.monotonic() + a.segment
    try:
        while time.monotonic() < t_end and any(b.is_alive() for b in boards):
            time.sleep(0.2)
            if time.monotonic() >= next_roll:
                next_roll += a.segment
                for b in boards:
                    b.roll.set()
    except KeyboardInterrupt:
        log("stopping")
    stop.set()
    for b in boards:
        b.join(15)
    scoreq.put(None); sc.join()

    totals = {}
    for name, mode, secs, *r in results:
        t = totals.setdefault((name, mode), [0.0, 0, 0, 0, 0, 0])
        t[0] += secs
        for i, v in enumerate(r):
            t[i + 1] += v
    with open(os.path.join(a.out, "summary.csv"), "w", newline="") as f:
        wr = csv.writer(f); wr.writerow(["board", "mode", "seconds", "windows", "sci", "tb", "spat", "map"])
        print("\nSUMMARY (per board and mode)")
        for (name, mode), t in sorted(totals.items()):
            wr.writerow([name, mode, round(t[0])] + t[1:])
            print("  " + fmt(name, mode, *t))
    print(f"\n{a.out}")


if __name__ == "__main__":
    main()
