#!/usr/bin/env python3
"""Sample the MT7921's energy counters and log a time series.

Stage 1 of docs/mt7921-sdr-references.md: decide whether the chip's counters separate
C-V2X bursts from the noise floor at 5915 MHz. No chip code, no NDS32.

Drives the mt76-usb-macos userspace driver (libusb, no kext) in-process. The device must
already be booted and tuned: run scripts/firmware_boot.py first, then this with --channel.

    python3 esp32-capture/mt7921-counters.py --driver /tmp/mt76-usb-macos --channel 5915 --seconds 60

Only cca_nav_tx, nav_time and primary_ed move. The mt792x_regs.h MIB set
(mib_sdr9/16_busy, sdr36_tx, sdr37_rx, obss_time, primary_cca, secondary_cca) reads
constant 0 through rr(); the README says CCA busy is an MCU query, not a flat read.

The driver is BSD-3-Clause-Clear; this file is MIT.
"""
import argparse
import sys
import time
from datetime import datetime, timezone

# UNI offsets resolved in mt76-usb-macos SUBCHANNEL_MEASUREMENTS.md, band 0 base 0x820ed000.
# The 1 us/tick unit is a hypothesis from the MT6655 header, not a calibration.
REGS = {
    "cca_nav_tx": 0x820ed024,   # UNI 19, [23:0]
    "nav_time": 0x820ed028,     # UNI 52, [23:0]
    "primary_ed": 0x820ed030,   # UNI 20, [23:0]; not non-Wi-Fi-only
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--driver", required=True, help="path to the mt76-usb-macos checkout")
    ap.add_argument("--channel", type=int, required=True, help="5 GHz channel to tune to, e.g. 5915")
    ap.add_argument("--seconds", type=float, default=60)
    ap.add_argument("--interval", type=float, default=0.1, help="seconds between samples")
    ap.add_argument("--out", default="-")
    a = ap.parse_args()

    sys.path.insert(0, a.driver)
    import mt7921u  # noqa: E402

    # open_device() returns an unopened object; __enter__ claims the interface.
    dev = mt7921u.open_device()
    dev.__enter__()
    dev.tune("5GHz", a.channel)
    out = open(a.out, "w") if a.out != "-" else None
    w = (lambda s: print(s, file=out, flush=True)) if out else print
    w("host_utc," + ",".join(REGS))
    end = time.monotonic() + a.seconds
    n = 0
    try:
        while time.monotonic() < end:
            w(datetime.now(timezone.utc).isoformat() + "," + ",".join(str(dev.rr(v)) for v in REGS.values()))
            n += 1
            time.sleep(a.interval)
    finally:
        if out:
            out.close()
    print(f"{n} samples in {a.seconds}s", file=sys.stderr)


if __name__ == "__main__":
    main()