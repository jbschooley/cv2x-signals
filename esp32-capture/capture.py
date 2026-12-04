#!/usr/bin/env python3
"""Record raw C-V2X captures (ITSQ records) from a V2X2MAP ESP32-C5 over USB.

Usage:  python3 capture.py [--port /dev/cu.usbmodem1101] [--out captures]
        python3 capture.py --espsoup       # start the ESPsoup C-V2X capture mode
        python3 capture.py --parse raw.bin      # re-index an existing raw file

Writes, per session folder:
  raw.bin        every byte from the USB port, untouched (the source of truth)
  records.csv    one row per ITSQ record: host time, seq, ESP32 uptime, MHz, sample rate, samples

The phone app must be disconnected: with a BLE client the ESP32 sends captures there instead.
Opening the port reboots the ESP32; it comes back in its saved mode (C-V2X 5915 MHz).
"""
import argparse, csv, os, signal, struct, time
from datetime import datetime, timezone

MAGIC = b"ITSQ"
HDR = 44  # observed: 44-byte header, then one byte per sample


def parse_header(buf, i):
    seq, = struct.unpack_from("<I", buf, i + 8)
    ts_us, = struct.unpack_from("<I", buf, i + 12)
    mhz, = struct.unpack_from("<H", buf, i + 20)
    fs, = struct.unpack_from("<I", buf, i + 24)
    n, = struct.unpack_from("<H", buf, i + 32)
    return seq, ts_us, mhz, fs, n


def scan(buf, start=0):
    """Yield (offset, header) for complete ITSQ records found from start."""
    i = buf.find(MAGIC, start)
    while i >= 0 and i + HDR <= len(buf):
        hdr = parse_header(buf, i)
        if i + HDR + hdr[4] > len(buf):
            return  # record not complete yet
        yield i, hdr
        i = buf.find(MAGIC, i + HDR + hdr[4])


def parse_file(path):
    buf = open(path, "rb").read()
    rows = list(scan(buf))
    for off, (seq, ts, mhz, fs, n) in rows:
        print(f"off={off} seq={seq} t={ts/1e6:.2f}s {mhz}MHz fs={fs} n={n}")
    print(f"{len(rows)} records")
    return rows


def record(port, out, espsoup=False):
    import serial  # pyserial
    sess = os.path.join(out, datetime.now().strftime("%Y%m%d-%H%M%S"))
    os.makedirs(sess)
    raw = open(os.path.join(sess, "raw.bin"), "ab")
    idx_f = open(os.path.join(sess, "records.csv"), "a", newline="")
    idx = csv.writer(idx_f)
    idx.writerow(["host_utc", "seq", "esp_uptime_s", "mhz", "sample_rate", "samples", "raw_offset"])
    signal.signal(signal.SIGTERM, signal.default_int_handler)  # kill stops cleanly too
    print(f"recording to {sess}  (Ctrl-C to stop)")

    buf, base, count, last_seq = bytearray(), 0, 0, None
    while True:
        s = None
        try:
            s = serial.Serial()
            s.port, s.baudrate, s.timeout, s.dtr, s.rts = port, 115200, 0.5, False, False
            s.open()
            print(f"{datetime.now():%H:%M:%S} connected to {port}")
            stop_at = None
            # opening the port resets the board: send V2XRX once it has booted, and again until records flow
            next_start = time.monotonic() + 3 if espsoup else None
            while stop_at is None or time.monotonic() < stop_at:
                if next_start is not None and time.monotonic() >= next_start:
                    s.write(b"V2XRX\n")
                    next_start = time.monotonic() + 5
                try:
                    chunk = s.read((s.in_waiting or 1) if espsoup else 65536)
                except KeyboardInterrupt:
                    if not espsoup or stop_at is not None:
                        raise
                    s.write(b"STOP\n")
                    stop_at = time.monotonic() + 4
                    continue
                if not chunk:
                    continue
                raw.write(chunk); raw.flush()
                buf += chunk
                end = 0
                for off, (seq, ts, mhz, fs, n) in scan(buf):
                    now = datetime.now(timezone.utc).isoformat(timespec="milliseconds")
                    idx.writerow([now, seq, f"{ts/1e6:.6f}", mhz, fs, n, base + off])
                    count += 1
                    next_start = None  # capture mode is running
                    gap ="" if last_seq is None or seq == last_seq + 1 else f"  (gap: last seq {last_seq})"
                    print(f"{now[11:23]} #{count} seq={seq} {mhz}MHz n={n}{gap}")
                    last_seq, end = seq, off + HDR + n
                idx_f.flush()
                if end:
                    del buf[:end]; base += end
                elif len(buf) > 1 << 20:  # no record in 1 MiB: drop all but a tail
                    base += len(buf) - 64; del buf[:-64]
                if stop_at is not None:
                    status = buf.find(b"END V2XRX ")
                    line_end = buf.find(b"\n", status) if status >= 0 else -1
                    if line_end >= 0:
                        print(buf[status:line_end].decode("ascii", errors="replace"))
                        break
            raise KeyboardInterrupt
        except KeyboardInterrupt:
            print(f"\nstopped: {count} records in {sess}")
            return
        except Exception as e:  # unplugged / port busy: keep retrying, raw data so far is safe
            print(f"{datetime.now():%H:%M:%S} port error: {e}; retrying in 2 s")
            time.sleep(2)
        finally:
            if s is not None:
                s.close()


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", default="/dev/cu.usbmodem1101")
    ap.add_argument("--out", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "captures"))
    ap.add_argument("--parse")
    ap.add_argument("--espsoup", action="store_true", help="start the ESPsoup V2XRX command over USB")
    a = ap.parse_args()
    if a.parse:
        parse_file(a.parse)
    else:
        record(a.port, a.out, a.espsoup)
