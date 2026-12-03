#!/usr/bin/env python3
"""Convert UDOT MAP/SPaT open data (data.transportation.gov aj9z-iw7k, iq8k-ytf6) into the
compact assets the Android viewer replays: intersections.json and spat.csv."""
import json, math, sys, os
from datetime import datetime, timezone

SRC = os.path.dirname(os.path.abspath(__file__))
OUT = sys.argv[1]
STATES = {  # J2735 MovementPhaseState -> one letter
    "unavailable": "U", "dark": "D", "stop-Then-Proceed": "F", "stop-And-Remain": "R",
    "pre-Movement": "P", "permissive-Movement-Allowed": "g", "protected-Movement-Allowed": "G",
    "permissive-clearance": "y", "protected-clearance": "Y", "caution-Conflicting-Traffic": "f"}


def offset(lat0, lon0, x_cm, y_cm):
    """Node offsets are east (x) / north (y) in centimetres from the reference point."""
    dlat = (y_cm / 100) / 111320
    dlon = (x_cm / 100) / (111320 * math.cos(math.radians(lat0)))
    return [round(lat0 + dlat, 7), round(lon0 + dlon, 7)]


def intersections():
    out = []
    for r in json.load(open(os.path.join(SRC, "map_3.json"))):
        lat0, lon0 = float(r["latitude"]), float(r["longitude"])
        lanes = []
        for ln in json.loads(r["lane_set"]):
            x = y = 0
            pts = [[lat0, lon0]]
            for n in ln["nodeList"]["nodes"]:
                (kind, d), = n["delta"].items()
                if not kind.startswith("node-XY"):
                    continue  # node-LatLon etc. not used in this data
                x += d["x"]; y += d["y"]
                pts.append(offset(lat0, lon0, x, y))
            du = ln["laneAttributes"]["directionalUse"]  # BIT STRING: ingressPath, egressPath
            lanes.append({
                "id": ln["laneID"], "ingress": du[0] == "1", "egress": du[1] == "1",
                "approach": ln.get("ingressApproach") or ln.get("egressApproach"),
                "groups": sorted({c["signalGroup"] for c in ln.get("connectsTo", []) if "signalGroup" in c}),
                # [signal group, movements] per connection; movements from J2735 AllowedManeuvers bits
                # 0 straight, 1 left, 2 right, 3 U-turn
                "conn": [[c["signalGroup"], "".join(m for m, b in zip("SLRU", c["connectingLane"].get("maneuver", ""))
                                                    if b == "1")]
                         for c in ln.get("connectsTo", []) if "signalGroup" in c],
                "points": pts[1:],  # first node is already an offset from the reference point
            })
        out.append({"id": int(r["intersection_id"]), "name": r["intersection_name"],
                    "lat": lat0, "lon": lon0, "laneWidthCm": int(r["lane_width"]), "lanes": lanes})
    return out


def spat_rows():
    rows = []
    for f in sorted(os.listdir(SRC)):
        if not (f.startswith("spat_") and f[5:-5].isdigit()):
            continue
        for r in json.load(open(os.path.join(SRC, f))):
            t = datetime.fromisoformat(r["tmstp_utc"]).replace(tzinfo=timezone.utc)
            moy, ms = int(r["intersection_moy_utc"]), int(r["intersection_milliseconds"])
            groups = []
            for g in json.loads(r["intersection_states"]):
                st = g["state-time-speed"][0]
                tm = st.get("timing", {})
                groups.append(f'{g["signalGroup"]}:{STATES.get(st["eventState"], "U")}:'
                              f'{tm.get("minEndTime", "")}:{tm.get("maxEndTime", "")}')
            # tenth-of-second within the hour, the base J2735 TimeMark counts from
            now_tenths = ((moy % 60) * 60000 + ms) // 100
            rows.append((int(t.timestamp() * 1000), int(r["intersection_id"]), now_tenths, "|".join(groups)))
    rows.sort()
    return rows


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    ix = intersections()
    json.dump(ix, open(os.path.join(OUT, "intersections.json"), "w"), separators=(",", ":"))
    rows = spat_rows()
    with open(os.path.join(OUT, "spat.csv"), "w") as f:
        f.write("t_ms,intersection,now_tenths,groups\n")
        for r in rows:
            f.write("%d,%d,%d,%s\n" % r)
    print(f"{len(ix)} intersections, {sum(len(i['lanes']) for i in ix)} lanes; {len(rows)} SPaT rows "
          f"{rows[0][0]}..{rows[-1][0]}")
