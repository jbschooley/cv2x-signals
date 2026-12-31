package dev.local.v2xcapture;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Matches a GPS fix (position, heading, accuracy) to the signalized approach ahead using J2735 MAP
 * ingress lanes, and words the signal countdowns for the driver. Pure Java so it can be unit tested.
 */
final class DriveLogic {
    static final double LOOKAHEAD_M = 300;      // how far before the stop bar an approach counts
    static final double NEXT_LOOKAHEAD_M = 600; // extended lookahead for downstream corridor lights
    static final double MAX_HEADING_DIFF = 35;  // degrees between travel direction and the lane
    static final double STOP_BAR_SLACK_M = 10;  // a fix this far past the stop bar still counts (GPS error at the line)
    static final double LANE_LEVEL_ACCURACY_M = 2.0;

    /** An ingress lane: points[0] is the stop bar end, the rest go upstream. lat/lon pairs. */
    static final class Lane {
        final int intersection, id, approach;
        final double[][] points;
        /** movement letter (S, L, R, U) -> signal group */
        final Map<Character, Integer> movements = new LinkedHashMap<>();

        Lane(int intersection, int id, int approach, double[][] points) {
            this.intersection = intersection; this.id = id; this.approach = approach; this.points = points;
        }
    }

    static final class Match {
        int intersection, approach;
        Lane lane;               // null when GPS can't tell lanes apart
        double toStopBarM, crossTrackM;
        final Map<Character, Integer> movements = new LinkedHashMap<>();
    }

    /** Best (nearest on-road) approach ahead within LOOKAHEAD_M, or null. laneWidthM is the MAP lane width. */
    static Match match(List<Lane> lanes, double lat, double lon, double headingDeg, double accuracyM, double laneWidthM) {
        List<Match> all = matchAll(lanes, lat, lon, headingDeg, accuracyM, laneWidthM, LOOKAHEAD_M);
        return all.isEmpty() ? null : all.get(0);
    }

    /**
     * All matched approaches ahead within maxLookaheadM (at most one per intersection), ordered
     * on-road approaches first and nearest stop bar first within the same cross-track tier.
     */
    static List<Match> matchAll(List<Lane> lanes, double lat, double lon, double headingDeg,
                                double accuracyM, double laneWidthM, double maxLookaheadM) {
        double maxCross = 3 * laneWidthM + accuracyM;
        double onRoadCross = 1.5 * laneWidthM + accuracyM;
        Map<Integer, Lane> bestLane = new LinkedHashMap<>();
        Map<Integer, double[]> bestFit = new LinkedHashMap<>();
        for (Lane l : lanes) {
            if (l.points.length < 2) continue;
            double[] r = fit(l, lat, lon, headingDeg, maxLookaheadM);
            if (r == null || r[0] > maxCross) continue;
            double[] prev = bestFit.get(l.intersection);
            if (prev == null || r[0] < prev[0] - 0.5 || (Math.abs(r[0] - prev[0]) <= 0.5 && r[1] < prev[1])) {
                bestLane.put(l.intersection, l);
                bestFit.put(l.intersection, r);
            }
        }
        List<Match> out = new ArrayList<>(bestLane.size());
        for (Map.Entry<Integer, Lane> entry : bestLane.entrySet()) {
            Lane best = entry.getValue();
            double[] r = bestFit.get(entry.getKey());
            Match m = new Match();
            m.intersection = best.intersection;
            m.approach = best.approach;
            m.crossTrackM = r[0];
            m.toStopBarM = r[1];
            // Always include all movements on the matched approach rather than guessing a single lane
            // from GPS cross-track offset (which can hide the lane the driver is actually in).
            for (Lane l : lanes) {
                if (l.intersection == best.intersection && l.approach == best.approach) {
                    for (Map.Entry<Character, Integer> e : l.movements.entrySet()) {
                        m.movements.putIfAbsent(e.getKey(), e.getValue());
                    }
                }
            }
            out.add(m);
        }
        out.sort((a, b) -> {
            boolean onA = a.crossTrackM <= onRoadCross;
            boolean onB = b.crossTrackM <= onRoadCross;
            if (onA != onB) return onA ? -1 : 1;
            if (Math.abs(a.toStopBarM - b.toStopBarM) > 5.0) {
                return Double.compare(a.toStopBarM, b.toStopBarM);
            }
            return Double.compare(a.crossTrackM, b.crossTrackM);
        });
        return out;
    }

    /** [cross-track m, distance to stop bar m] if the fix is on this lane's approach, else null. */
    private static double[] fit(Lane l, double lat, double lon, double headingDeg, double lookaheadM) {
        double lat0 = l.points[0][0], lon0 = l.points[0][1];
        // lane as a polyline from the stop bar upstream, extended straight to lookaheadM
        List<double[]> pts = new ArrayList<>();
        for (double[] p : l.points) pts.add(enu(lat0, lon0, p[0], p[1]));
        double[] a = pts.get(pts.size() - 2), b = pts.get(pts.size() - 1);
        double len = 0;
        for (int i = 1; i < pts.size(); i++) len += dist(pts.get(i - 1), pts.get(i));
        double seg = dist(a, b);
        if (len < lookaheadM && seg > 0) {
            double k = (lookaheadM - len) / seg;
            pts.add(new double[]{b[0] + (b[0] - a[0]) * k, b[1] + (b[1] - a[1]) * k});
        }
        double[] p = enu(lat0, lon0, lat, lon);
        double bestD = Double.MAX_VALUE, along = 0, run = 0;
        for (int i = 1; i < pts.size(); i++) {
            double[] s0 = pts.get(i - 1), s1 = pts.get(i);
            double sl = dist(s0, s1);
            if (sl == 0) continue;
            double t = ((p[0] - s0[0]) * (s1[0] - s0[0]) + (p[1] - s0[1]) * (s1[1] - s0[1])) / (sl * sl);
            double tMin = i == 1 ? -STOP_BAR_SLACK_M / sl : 0;
            if (t < tMin || t > 1) { run += sl; continue; } // only count fixes alongside the approach
            // heading against the segment we're beside (travel = upstream to stop bar), not the last one: interchange
            // approaches curve, and the stop-bar segment alone dropped I-15 & 1200 S Orem from ~300 to ~150 m out
            if (angleDiff(headingDeg, bearing(s1, s0)) > MAX_HEADING_DIFF) { run += sl; continue; }
            double d = Math.abs((p[0] - s0[0]) * (s1[1] - s0[1]) - (p[1] - s0[1]) * (s1[0] - s0[0])) / sl;
            if (d < bestD) { bestD = d; along = Math.max(0, run + t * sl); }
            run += sl;
        }
        return bestD == Double.MAX_VALUE ? null : new double[]{bestD, along};
    }

    /**
     * A signal group's state at one instant: seconds left by min/max end time (-1 unknown).
     * tentative: its end time has passed with no newer SPaT, so it's predicted or may change.
     */
    static final class GroupNow {
        final int group;
        final char state;
        final double minS, maxS;
        final boolean tentative;

        GroupNow(int group, char state, double minS, double maxS) { this(group, state, minS, maxS, false); }

        GroupNow(int group, char state, double minS, double maxS, boolean tentative) {
            this.group = group; this.state = state; this.minS = minS; this.maxS = maxS; this.tentative = tentative;
        }
    }

    /** Groups that run together, in the order they'll be served. */
    static final class Phase {
        final List<GroupNow> groups = new ArrayList<>();
        boolean current;  // green or yellow now
        double startS;    // seconds until it turns green (0 when current)
    }

    static final double PHASE_JOIN_S = 2.0; // reds turning green within this of each other share a phase

    /**
     * The current phase (groups green or yellow now) first, then red groups clustered by when
     * they turn green, soonest first. A phase that just ended is a full cycle away from green
     * again, so it sinks to the bottom by itself. Groups without data come last.
     */
    static List<Phase> phases(List<GroupNow> now) {
        List<Phase> out = new ArrayList<>();
        Phase current = new Phase();
        current.current = true;
        List<GroupNow> reds = new ArrayList<>(), unknown = new ArrayList<>();
        for (GroupNow g : now) {
            switch (g.state) {
                case 'G': case 'g': case 'Y': case 'y': case 'f': current.groups.add(g); break;
                case 'R': case 'F': if (g.minS >= 0) { reds.add(g); break; } // fall through: no timing
                default: unknown.add(g);
            }
        }
        if (!current.groups.isEmpty()) out.add(current);
        reds.sort((a, b) -> Double.compare(a.minS, b.minS));
        Phase p = null;
        for (GroupNow g : reds) {
            if (p == null || g.minS - p.startS > PHASE_JOIN_S) {
                p = new Phase();
                p.startS = g.minS;
                out.add(p);
            }
            p.groups.add(g);
        }
        if (!unknown.isEmpty()) {
            Phase u = new Phase();
            u.startS = -1;
            u.groups.addAll(unknown);
            out.add(u);
        }
        return out;
    }

    /** What the driver should see for one movement. */
    static String describe(char state, double minS, double maxS) {
        switch (state) {
            case 'G': return "green, yellow in " + secs(minS, maxS);
            case 'g': return "green (yield), yellow in " + secs(minS, maxS);
            case 'Y': case 'y': return "yellow, red in " + secs(minS, maxS);
            case 'R': return "red, green in " + secs(minS, maxS);
            case 'F': return "flashing red: stop, then go";
            case 'f': return "flashing yellow: proceed with caution";
            case 'D': return "dark";
            default: return "no data";
        }
    }

    static String secs(double minS, double maxS) {
        if (minS < 0) return "?";
        long lo = (long) Math.ceil(minS);
        if (maxS < 0 || maxS - minS < 1) return lo + " s";
        return String.format(Locale.US, "%d–%d s", lo, (long) Math.ceil(maxS));
    }

    // ── geometry (small-area flat earth, metres east/north) ──────────────────

    static double[] enu(double lat0, double lon0, double lat, double lon) {
        return new double[]{(lon - lon0) * 111320 * Math.cos(Math.toRadians(lat0)), (lat - lat0) * 111320};
    }

    static double dist(double[] a, double[] b) { return Math.hypot(b[0] - a[0], b[1] - a[1]); }

    /** Compass bearing from a to b, degrees clockwise from north. */
    static double bearing(double[] a, double[] b) {
        double deg = Math.toDegrees(Math.atan2(b[0] - a[0], b[1] - a[1]));
        return deg < 0 ? deg + 360 : deg;
    }

    /** The point metres ahead of lat/lon along a compass bearing. */
    static double[] ahead(double lat, double lon, double bearing, double metres) {
        double t = Math.toRadians(bearing);
        return new double[]{lat + metres * Math.cos(t) / 111320,
                lon + metres * Math.sin(t) / (111320 * Math.cos(Math.toRadians(lat)))};
    }

    /** Move bearing from toward to by fraction k, the short way round. */
    static double ease(double from, double to, double k) {
        double d = ((to - from) % 360 + 540) % 360 - 180;
        return ((from + d * k) % 360 + 360) % 360;
    }

    static double angleDiff(double a, double b) {
        double d = Math.abs(a - b) % 360;
        return d > 180 ? 360 - d : d;
    }
}
