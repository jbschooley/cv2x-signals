#!/usr/bin/env python3
"""Turn decoded J2735 MAP/SPaT (out/msgs_*.jsonl from run_l2.py) into the Android drive view's
replay assets: <prefix>intersections.json and <prefix>spat.csv (same formats as
udot-samples/convert.py produces).

Usage: python3 to_app.py ASSET_DIR PREFIX out/msgs_a.jsonl [out/msgs_b.jsonl ...]
"""
import json, math, sys, os
from datetime import datetime, timezone

STATES = {"unavailable": "U", "dark": "D", "stop-Then-Proceed": "F", "stop-And-Remain": "R",
          "pre-Movement": "P", "permissive-Movement-Allowed": "g", "protected-Movement-Allowed": "G",
          "permissive-clearance": "y", "protected-clearance": "Y", "caution-Conflicting-Traffic": "f"}


def bits(v):
    """asn1tools BIT STRING (hex, nbits) -> '0101...'."""
    hexs, n = v
    return bin(int(hexs, 16))[2:].zfill(len(hexs) * 4)[:n]


def offset(lat0, lon0, x_cm, y_cm):
    """Node offsets are east (x) / north (y) in centimetres from the reference point."""
    return [round(lat0 + (y_cm / 100) / 111320, 7),
            round(lon0 + (x_cm / 100) / (111320 * math.cos(math.radians(lat0))), 7)]


def map_intersection(ix):
    lat0, lon0 = ix["refPoint"]["lat"] / 1e7, ix["refPoint"]["long"] / 1e7
    lanes = []
    for ln in ix["laneSet"]:
        if ln["laneAttributes"]["laneType"][0] != "vehicle":
            continue  # sidewalks and crosswalks: not part of the driving view
        du = bits(ln["laneAttributes"]["directionalUse"])  # ingressPath, egressPath
        kind, nodes = ln["nodeList"]
        if kind != "nodes":
            continue  # computed lanes: none seen yet
        x = y = 0
        pts = []
        for n in nodes:
            k, d = n["delta"]
            if not k.startswith("node-XY"):
                continue
            x += d["x"]; y += d["y"]
            pts.append(offset(lat0, lon0, x, y))
        conn = []
        for c in ln.get("connectsTo", []):
            if "signalGroup" not in c:
                continue
            mv = bits(c["connectingLane"].get("maneuver", ["000", 12]))
            conn.append([c["signalGroup"], "".join(m for m, b in zip("SLRU", mv) if b == "1")])
        lanes.append({"id": ln["laneID"], "ingress": du[0] == "1", "egress": du[1] == "1",
                      "approach": ln.get("ingressApproach") or ln.get("egressApproach"),
                      "groups": sorted({g for g, _ in conn}), "conn": conn, "points": pts})
    return {"id": ix["id"]["id"], "name": ix.get("name", str(ix["id"]["id"])), "lat": lat0, "lon": lon0,
            "laneWidthCm": ix.get("laneWidth", 366), "lanes": lanes}


def spat_rows(ix, year):
    moy, ms = ix["moy"], ix["timeStamp"]
    t = datetime(year, 1, 1, tzinfo=timezone.utc).timestamp() * 1000 + moy * 60000 + ms
    groups = []
    for g in ix["states"]:
        st = g["state-time-speed"][0]
        tm = st.get("timing", {})
        groups.append(f'{g["signalGroup"]}:{STATES.get(st["eventState"], "U")}:'
                      f'{tm.get("minEndTime", "")}:{tm.get("maxEndTime", "")}')
    return int(t), ix["id"]["id"], ((moy % 60) * 60000 + ms) // 100, "|".join(groups)


def main():
    out, prefix, files = sys.argv[1], sys.argv[2], sys.argv[3:]
    year = datetime.now(timezone.utc).year  # moy counts from Jan 1 of the current year
    maps, rows = {}, set()
    for f in files:
        for line in open(f):
            m = json.loads(line)
            if m.get("msg") == "MAP":
                for ix in m["value"]["intersections"]:
                    maps[ix["id"]["id"]] = map_intersection(ix)  # latest revision wins
            elif m.get("msg") == "SPAT":
                for ix in m["value"]["intersections"]:
                    rows.add(spat_rows(ix, year))  # both receivers hear the same message: dedupe
    rows = sorted(rows)
    assert maps and rows, "need at least one MAP and one SPaT"
    json.dump(list(maps.values()), open(os.path.join(out, prefix + "intersections.json"), "w"), separators=(",", ":"))
    with open(os.path.join(out, prefix + "spat.csv"), "w") as fh:
        fh.write("t_ms,intersection,now_tenths,groups\n")
        for r in rows:
            fh.write("%d,%d,%d,%s\n" % r)
    span = (rows[-1][0] - rows[0][0]) / 1000
    print(f"{len(maps)} intersections ({', '.join(i['name'] for i in maps.values())}), "
          f"{sum(len(i['lanes']) for i in maps.values())} vehicle lanes; {len(rows)} SPaT rows over {span:.0f} s")


if __name__ == "__main__":
    main()
