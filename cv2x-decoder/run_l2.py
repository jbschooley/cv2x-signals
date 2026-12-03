"""Parse every decoded transport block (out/tb_*.csv) through l2.parse and summarise.

Writes out/msgs_<name>.jsonl (one decoded message per line) and prints counts per source and type.
"""
import collections
import csv
import glob
import json
import os
import sys

import l2


def summarise(path):
    name = os.path.basename(path)[3:-4]
    by_src = collections.defaultdict(collections.Counter)
    stops = collections.Counter()
    out = open(os.path.join(os.path.dirname(path), "msgs_%s.jsonl" % name), "w")
    rows = list(csv.reader(open(path)))[1:]
    for row in rows:
        r = l2.parse(bytes.fromhex(row[4]))
        r["seq"], r["uptime_us"] = int(row[0]), int(row[1])
        src = r.get("src", "?")
        by_src[src][r.get("msg", "stopped")] += 1
        if "stop" in r:
            stops[r["stop"]] += 1
        out.write(json.dumps(r, default=lambda o: o.hex() if isinstance(o, bytes) else str(o)) + "\n")
    print("== %s: %d TBs" % (name, len(rows)))
    for src, c in sorted(by_src.items()):
        print("   source %s: %s" % (src, dict(c)))
    for s, n in stops.most_common():
        print("   stopped %3d  %s" % (n, s))


if __name__ == "__main__":
    for p in sorted(sys.argv[1:] or glob.glob(os.path.join(os.path.dirname(os.path.abspath(__file__)), "out", "tb_*.csv"))):
        summarise(p)
