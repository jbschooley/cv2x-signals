package dev.local.v2xcapture;

import java.util.ArrayList;
import java.util.List;
import java.util.TreeSet;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Transport block -> SPaT/MAP in the drive view's format, ported from cv2x-decoder/l2.py + to_app.py.
 * L2: MAC (36.321) -> RLC UM 5-bit SN -> PDCP SLRB non-IP -> V2X family (24.386) -> WSMP (1609.3)
 * -> 1609.2 (signatures not verified) -> J2735 MessageFrame. SPAT and MapData are decoded with a
 * hand-written UPER reader for the ETSI DSRC (ISO 19091) types they reach; unknown extensions and
 * regional parts are skipped by their open-type lengths.
 */
final class J2735 {
    private J2735() {}

    /** Parsing stopped: not a SPAT/MAP we can read. */
    static final class Stop extends Exception {
        Stop(String why) { super(why, null, false, false); }
    }

    /**
     * One transport block -> list of {"map": intersection} / {"spat": {t, id, now, groups}} objects
     * (empty for other messages). year: the year moy counts from.
     */
    static List<JSONObject> decode(byte[] tb, int year) throws Stop {
        byte[] frame = unwrap(tb);
        int[] h = messageFrame(frame);
        Bits b = new Bits(frame, h[1], h[1] + 8 * h[2]);
        List<JSONObject> out = new ArrayList<>();
        try {
            if (h[0] == 19) spat(b, year, out);
            else if (h[0] == 18) map(b, out);
        } catch (JSONException e) {
            throw new Stop("json: " + e.getMessage());
        } catch (ArrayIndexOutOfBoundsException e) {
            throw new Stop("uper: ran past the end");
        }
        return out;
    }

    // ── L2 ───────────────────────────────────────────────────────────────────

    /** Transport block -> J2735 MessageFrame bytes. */
    static byte[] unwrap(byte[] b) throws Stop {
        try {
            if (b.length < 8 || (b[0] & 0xff) >> 4 != 3) throw new Stop("mac version");
            int i = 7, sduStart = -1, sduLen = -1;
            List<int[]> subs = new ArrayList<>(); // lcid, len (-1 = to end)
            while (true) {
                int e = (b[i] >> 5) & 1, lcid = b[i] & 0x1f;
                i++;
                if (e == 1 && lcid != 31) {
                    int ln;
                    if ((b[i] & 0x80) != 0) { ln = ((b[i] & 0x7f) << 8) | (b[i + 1] & 0xff); i += 2; }
                    else { ln = b[i] & 0xff; i++; }
                    subs.add(new int[]{lcid, ln});
                } else subs.add(new int[]{lcid, -1});
                if (e == 0) break;
            }
            for (int[] s : subs) {
                if (s[0] == 31) continue; // padding
                int ln = s[1] < 0 ? b.length - i : s[1];
                if (i + ln > b.length) throw new Stop("mac sdu past end");
                if (sduStart < 0) { sduStart = i; sduLen = ln; }
                i += ln;
            }
            if (sduStart < 0) throw new Stop("mac: no sdu");
            // RLC UM, 5-bit SN (TS 36.322 6.2.1.3): FI(2) E(1) SN(5), then while E=1 an E(1)+LI(11) per SDU
            // but the last. Take the first SDU that both starts and ends in this PDU (big MAPs come with an LI).
            int rlc = sduStart, fi = (b[rlc] & 0xff) >> 6, ext = (b[rlc] >> 5) & 1, bit = (rlc + 1) * 8;
            java.util.List<Integer> lis = new java.util.ArrayList<>();
            while (ext != 0) {
                ext = (b[bit / 8] >> (7 - bit % 8)) & 1;
                int li = 0;
                for (int k = 1; k < 12; k++) { int q = bit + k; li = (li << 1) | ((b[q / 8] >> (7 - q % 8)) & 1); }
                lis.add(li);
                bit += 12;
            }
            int p = (bit + 7) / 8, pduEnd = sduStart + sduLen, used = 0;
            for (int li : lis) used += li;
            lis.add(pduEnd - p - used);
            if (lis.get(lis.size() - 1) < 0) throw new Stop("rlc: LIs past end");
            int end = -1;
            for (int k = 0; k < lis.size(); k++) {
                int n = lis.get(k);
                boolean starts = k > 0 || (fi & 2) == 0, ends = k < lis.size() - 1 || (fi & 1) == 0;
                if (starts && ends && n > 0) { end = p + n; break; }
                p += n;
            }
            if (end < 0) throw new Stop("rlc: no complete SDU (segment of a split message)");
            if ((b[p] & 0xff) >> 5 != 3) throw new Stop("pdcp: not non-IP");
            p += 5;
            if (b[p] != 1) throw new Stop("not IEEE 1609");
            p++;
            int nh = b[p] & 0xff;
            if ((nh & 7) != 3) throw new Stop("wsmp header");
            p++;
            if ((nh & 8) != 0) { // WAVE extension fields (channel, data rate, tx power): count, then id + length + value each
                int count = b[p++] & 0xff;
                for (int k = 0; k < count; k++) p += 2 + (b[p + 1] & 0xff);
            }
            if (b[p] != 0) throw new Stop("wsmp TPID");
            p++;
            int f0 = b[p] & 0xff, n = f0 < 0x80 ? 1 : f0 < 0xc0 ? 2 : f0 < 0xe0 ? 3 : 4;
            // PSID as transmitted (p-encoded): SPAT 80 02, MAP e0 00 00 17 on UDOT RSUs; WSA etc. stop here
            long psid = 0;
            for (int k = 0; k < n; k++) psid = (psid << 8) | (b[p + k] & 0xff);
            if (psid != 0x8002L && psid != 0xe0000017L) throw new Stop("psid " + Long.toHexString(psid));
            p += n;
            int ln;
            if ((b[p] & 0x80) != 0) { ln = ((b[p] & 0x3f) << 8) | (b[p + 1] & 0xff); p += 2; }
            else { ln = b[p] & 0xff; p++; }
            if (p + ln != end) throw new Stop("wsmp length");
            return dot2(b, p, end, 0);
        } catch (ArrayIndexOutOfBoundsException e) {
            throw new Stop("l2: ran past the end");
        }
    }

    private static byte[] dot2(byte[] b, int p, int end, int depth) throws Stop {
        if (b[p] != 3) throw new Stop("1609.2 version");
        int tag = b[p + 1] & 0xff;
        if (tag == 0x80) {
            int i = p + 2, ln;
            if ((b[i] & 0x80) == 0) { ln = b[i] & 0xff; i++; }
            else { int k = b[i] & 0x7f; ln = 0; for (int j = 1; j <= k; j++) ln = (ln << 8) | (b[i + j] & 0xff); i += 1 + k; }
            if (i + ln > end) throw new Stop("1609.2 length");
            return java.util.Arrays.copyOfRange(b, i, i + ln);
        }
        if (tag == 0x81 && depth == 0) {
            if (b[p + 2] != 0 || (b[p + 3] & 0x40) == 0) throw new Stop("1609.2 signed data");
            return dot2(b, p + 4, end, 1);
        }
        throw new Stop("1609.2 content");
    }

    /** {messageId, value start bit, value length bytes}. */
    static int[] messageFrame(byte[] f) throws Stop {
        Bits b = new Bits(f, 0, 8 * f.length);
        if (b.bit() != 0) throw new Stop("MessageFrame extension");
        int id = (int) b.bits(15), ln;
        if (b.bit() == 0) ln = (int) b.bits(7);
        else if (b.bit() == 0) ln = (int) b.bits(14);
        else throw new Stop("fragmented open type");
        if (b.pos + 8L * ln > b.end) throw new Stop("open type past end");
        return new int[]{id, b.pos, ln};
    }

    // ── UPER reader ──────────────────────────────────────────────────────────

    static final class Bits {
        final byte[] d;
        int pos;
        final int end;

        Bits(byte[] d, int pos, int end) { this.d = d; this.pos = pos; this.end = end; }

        int bit() {
            if (pos >= end) throw new ArrayIndexOutOfBoundsException();
            int v = (d[pos >> 3] >> (7 - (pos & 7))) & 1;
            pos++;
            return v;
        }

        long bits(int n) {
            long v = 0;
            for (int i = 0; i < n; i++) v = (v << 1) | bit();
            return v;
        }

        boolean flag() { return bit() == 1; }

        /** Constrained whole number lo..hi. */
        long cons(long lo, long hi) {
            long range = hi - lo + 1;
            int n = 64 - Long.numberOfLeadingZeros(range - 1);
            return lo + bits(n);
        }

        int count(int lo, int hi) { return (int) cons(lo, hi); }

        /** Normally small non-negative whole number (extension indices). */
        int small() throws Stop {
            if (bit() == 0) return (int) bits(6);
            throw new Stop("large extension index");
        }

        /** Skip an open type (length determinant + octets). */
        void skipOpen() throws Stop {
            int ln;
            if (bit() == 0) ln = (int) bits(7);
            else if (bit() == 0) ln = (int) bits(14);
            else throw new Stop("fragmented open type");
            pos += 8 * ln;
        }

        /** Extension additions of a SEQUENCE whose extension bit was set: skip them all. */
        void skipAdditions() throws Stop {
            int n = small() + 1;
            boolean[] present = new boolean[n];
            for (int i = 0; i < n; i++) present[i] = flag();
            for (boolean p : present) if (p) skipOpen();
        }

        /** Extensible ENUMERATED with nRoot root values: the index (extension values come after). */
        int enumExt(int nRoot) throws Stop {
            return flag() ? nRoot + small() : count(0, nRoot - 1);
        }

        String ia5(int lo, int hi) {
            int n = count(lo, hi);
            StringBuilder sb = new StringBuilder();
            for (int i = 0; i < n; i++) sb.append((char) bits(7));
            return sb.toString();
        }

        void regionalList() throws Stop {
            int n = count(1, 4);
            for (int i = 0; i < n; i++) { bits(8); skipOpen(); }
        }

        void regional() throws Stop { bits(8); skipOpen(); }

        boolean[] opts(int n) {
            boolean[] o = new boolean[n];
            for (int i = 0; i < n; i++) o[i] = flag();
            return o;
        }
    }

    // ── SPAT ─────────────────────────────────────────────────────────────────

    private static final String STATES = "UDFRPgGyYf"; // MovementPhaseState 0..9

    private static void spat(Bits b, int year, List<JSONObject> out) throws Stop, JSONException {
        boolean ext = b.flag();
        boolean[] o = b.opts(3); // timeStamp, name, regional
        if (o[0]) b.cons(0, 527040);
        if (o[1]) b.ia5(1, 63);
        int n = b.count(1, 32);
        for (int i = 0; i < n; i++) intersectionState(b, year, out);
        if (o[2]) b.regionalList();
        if (ext) b.skipAdditions();
    }

    private static int intersectionId(Bits b) {
        boolean region = b.flag();
        if (region) b.bits(16);
        return (int) b.bits(16);
    }

    private static void intersectionState(Bits b, int year, List<JSONObject> out) throws Stop, JSONException {
        boolean ext = b.flag();
        boolean[] o = b.opts(6); // name, moy, timeStamp, enabledLanes, maneuverAssistList, regional
        if (o[0]) b.ia5(1, 63);
        int id = intersectionId(b);
        b.bits(7);  // revision
        b.bits(16); // status
        long moy = o[1] ? b.cons(0, 527040) : -1;
        long ms = o[2] ? b.bits(16) : -1;
        if (o[3]) { int k = b.count(1, 16); b.pos += 8 * k; }
        StringBuilder groups = new StringBuilder();
        int nm = b.count(1, 255);
        for (int i = 0; i < nm; i++) {
            boolean mext = b.flag();
            boolean[] mo = b.opts(3); // movementName, maneuverAssistList, regional
            if (mo[0]) b.ia5(1, 63);
            int group = (int) b.bits(8);
            int ne = b.count(1, 16);
            for (int e = 0; e < ne; e++) {
                boolean eext = b.flag();
                boolean[] eo = b.opts(3); // timing, speeds, regional
                int state = (int) b.bits(4);
                long min = -1, max = -1;
                if (eo[0]) {
                    boolean[] to = b.opts(5); // startTime, maxEndTime, likelyTime, confidence, nextTime
                    if (to[0]) b.bits(16);
                    min = b.cons(0, 36001);
                    if (to[1]) max = b.cons(0, 36001);
                    if (to[2]) b.bits(16);
                    if (to[3]) b.bits(4);
                    if (to[4]) b.bits(16);
                }
                if (eo[1]) advisorySpeeds(b);
                if (eo[2]) b.regionalList();
                if (eext) b.skipAdditions();
                if (e == 0) { // the drive view uses the current event only, like to_app.py
                    if (groups.length() > 0) groups.append('|');
                    groups.append(group).append(':').append(state < STATES.length() ? STATES.charAt(state) : 'U')
                            .append(':').append(min < 0 ? "" : String.valueOf(min)).append(':').append(max < 0 ? "" : String.valueOf(max));
                }
            }
            if (mo[1]) maneuverAssist(b);
            if (mo[2]) b.regionalList();
            if (mext) b.skipAdditions();
        }
        if (o[4]) maneuverAssist(b);
        if (o[5]) b.regionalList();
        if (ext) b.skipAdditions();
        if (moy < 0 || ms < 0) return; // no time base: can't place the timers
        long t = java.time.LocalDate.of(year, 1, 1).atStartOfDay(java.time.ZoneOffset.UTC).toInstant().toEpochMilli()
                + moy * 60000 + ms;
        JSONObject s = new JSONObject().put("t", t).put("id", id)
                .put("now", ((moy % 60) * 60000 + ms) / 100).put("groups", groups.toString());
        out.add(new JSONObject().put("spat", s));
    }

    private static void advisorySpeeds(Bits b) throws Stop {
        int n = b.count(1, 16);
        for (int i = 0; i < n; i++) {
            boolean ext = b.flag();
            boolean[] o = b.opts(5); // speed, confidence, distance, class, regional
            b.enumExt(4);
            if (o[0]) b.cons(0, 500);
            if (o[1]) b.bits(3);
            if (o[2]) b.cons(0, 10000);
            if (o[3]) b.bits(8);
            if (o[4]) b.regionalList();
            if (ext) b.skipAdditions();
        }
    }

    private static void maneuverAssist(Bits b) throws Stop {
        int n = b.count(1, 16);
        for (int i = 0; i < n; i++) {
            boolean ext = b.flag();
            boolean[] o = b.opts(5); // queueLength, availableStorageLength, waitOnStop, pedBicycleDetect, regional
            b.bits(8);
            if (o[0]) b.cons(0, 10000);
            if (o[1]) b.cons(0, 10000);
            if (o[2]) b.bit();
            if (o[3]) b.bit();
            if (o[4]) b.regionalList();
            if (ext) b.skipAdditions();
        }
    }

    // ── MapData ──────────────────────────────────────────────────────────────

    private static void map(Bits b, List<JSONObject> out) throws Stop, JSONException {
        boolean ext = b.flag();
        // timeStamp, layerType, layerID, intersections, roadSegments, dataParameters, restrictionList, regional
        boolean[] o = b.opts(8);
        if (o[0]) b.cons(0, 527040);
        b.bits(7); // msgIssueRevision
        if (o[1]) b.enumExt(8);
        if (o[2]) b.cons(0, 100);
        if (o[3]) {
            int n = b.count(1, 32);
            for (int i = 0; i < n; i++) out.add(new JSONObject().put("map", intersection(b)));
        }
        // shortcut: road segments / data parameters / restriction classes are not read; MAPs that carry
        // them come after the intersections, which are already decoded by then
    }

    private static final int[] XY_BITS = {10, 11, 12, 13, 14, 16};

    private static JSONObject intersection(Bits b) throws Stop, JSONException {
        boolean ext = b.flag();
        boolean[] o = b.opts(5); // name, laneWidth, speedLimits, preemptPriorityData, regional
        String name = o[0] ? b.ia5(1, 63) : null;
        int id = intersectionId(b);
        b.bits(7); // revision
        boolean pext = b.flag();
        boolean[] po = b.opts(2); // elevation, regional
        double lat0 = b.cons(-900000000L, 900000001L) / 1e7, lon0 = b.cons(-1800000000L, 1800000001L) / 1e7;
        if (po[0]) b.cons(-4096, 61439);
        if (po[1]) b.regionalList();
        if (pext) b.skipAdditions();
        int laneWidth = o[1] ? (int) b.cons(0, 32767) : 366;
        if (o[2]) speedLimits(b);
        JSONArray lanes = new JSONArray();
        int nl = b.count(1, 255);
        for (int i = 0; i < nl; i++) {
            JSONObject lane = genericLane(b, lat0, lon0);
            if (lane != null) lanes.put(lane);
        }
        if (o[3]) {
            int n = b.count(1, 32);
            for (int i = 0; i < n; i++) { boolean zext = b.flag(); b.regional(); if (zext) b.skipAdditions(); }
        }
        if (o[4]) b.regionalList();
        if (ext) b.skipAdditions();
        return new JSONObject().put("id", id).put("name", name != null ? name : String.valueOf(id))
                .put("lat", lat0).put("lon", lon0).put("laneWidthCm", laneWidth).put("lanes", lanes);
    }

    private static void speedLimits(Bits b) throws Stop {
        int n = b.count(1, 9);
        for (int i = 0; i < n; i++) { b.enumExt(13); b.cons(0, 8191); }
    }

    /** One lane in the app's format, or null if it isn't a vehicle lane with XY nodes. */
    private static JSONObject genericLane(Bits b, double lat0, double lon0) throws Stop, JSONException {
        boolean ext = b.flag();
        // name, ingressApproach, egressApproach, maneuvers, connectsTo, overlays, regional
        boolean[] o = b.opts(7);
        int laneId = (int) b.bits(8);
        if (o[0]) b.ia5(1, 63);
        int ingressAp = o[1] ? (int) b.bits(4) : 0, egressAp = o[2] ? (int) b.bits(4) : 0;
        boolean aRegional = b.flag();
        int dirUse = (int) b.bits(2);
        b.bits(10); // sharedWith
        boolean tExt = b.flag();
        int laneType = -1;
        if (tExt) { b.small(); b.skipOpen(); }
        else {
            laneType = (int) b.bits(3);
            if (laneType == 0) { // vehicle: BIT STRING (SIZE (8, ...))
                if (b.flag()) throw new Stop("extended vehicle lane attributes");
                b.bits(8);
            } else b.bits(16);
        }
        if (aRegional) b.regional();
        if (o[3]) b.bits(12); // maneuvers
        // nodeList
        List<double[]> pts = new ArrayList<>();
        boolean nExt = b.flag();
        boolean xyNodes = false;
        if (nExt) { b.small(); b.skipOpen(); }
        else if (b.bit() == 0) {
            xyNodes = true;
            int nn = b.count(2, 63);
            long x = 0, y = 0;
            for (int i = 0; i < nn; i++) {
                boolean next = b.flag();
                boolean attrs = b.flag();
                int kind = (int) b.bits(3);
                if (kind < 6) {
                    int w = XY_BITS[kind];
                    long lo = -(1L << (w - 1));
                    x += lo + b.bits(w);
                    y += lo + b.bits(w);
                    pts.add(offset(lat0, lon0, x, y));
                } else if (kind == 6) { // node-LatLon (lon, then lat, 1e-7 deg): absolute; later XY nodes offset from it
                    double lon = (b.bits(32) - 1_799_999_999L) / 1e7, lat = (b.bits(31) - 900_000_000L) / 1e7;
                    x = Math.round((lon - lon0) * 111320.0 * Math.cos(Math.toRadians(lat0)) * 100.0);
                    y = Math.round((lat - lat0) * 111320.0 * 100.0);
                    pts.add(offset(lat0, lon0, x, y));
                }
                else b.regional();
                if (attrs) nodeAttributes(b);
                if (next) b.skipAdditions();
            }
        } else computedLane(b);
        JSONArray conn = new JSONArray();
        TreeSet<Integer> groups = new TreeSet<>();
        if (o[4]) {
            int nc = b.count(1, 16);
            for (int i = 0; i < nc; i++) {
                boolean[] co = b.opts(4); // remoteIntersection, signalGroup, userClass, connectionID
                boolean man = b.flag();
                b.bits(8); // connecting lane
                int mv = man ? (int) b.bits(12) : 0;
                if (co[0]) intersectionId(b);
                int group = co[1] ? (int) b.bits(8) : -1;
                if (co[2]) b.bits(8);
                if (co[3]) b.bits(8);
                if (group >= 0) {
                    StringBuilder m = new StringBuilder();
                    for (int k = 0; k < 4; k++) if (((mv >> (11 - k)) & 1) != 0) m.append("SLRU".charAt(k));
                    conn.put(new JSONArray().put(group).put(m.toString()));
                    groups.add(group);
                }
            }
        }
        if (o[5]) { int k = b.count(1, 5); b.pos += 8 * k; } // overlays
        if (o[6]) b.regionalList();
        if (ext) b.skipAdditions();
        if (laneType != 0 || !xyNodes) return null; // the drive view only draws vehicle lanes
        JSONArray points = new JSONArray();
        for (double[] p : pts) points.put(new JSONArray().put(p[0]).put(p[1]));
        Object approach = ingressAp != 0 ? (Object) ingressAp : egressAp != 0 ? (Object) egressAp : JSONObject.NULL;
        return new JSONObject().put("id", laneId).put("ingress", (dirUse & 2) != 0).put("egress", (dirUse & 1) != 0)
                .put("approach", approach).put("groups", new JSONArray(groups)).put("conn", conn).put("points", points);
    }

    private static void nodeAttributes(Bits b) throws Stop {
        boolean ext = b.flag();
        boolean[] o = b.opts(7); // localNode, disabled, enabled, data, dWidth, dElevation, regional
        if (o[0]) { int n = b.count(1, 8); for (int i = 0; i < n; i++) b.enumExt(12); }
        if (o[1]) { int n = b.count(1, 8); for (int i = 0; i < n; i++) b.enumExt(38); }
        if (o[2]) { int n = b.count(1, 8); for (int i = 0; i < n; i++) b.enumExt(38); }
        if (o[3]) {
            int n = b.count(1, 8);
            for (int i = 0; i < n; i++) {
                if (b.flag()) { b.small(); b.skipOpen(); continue; }
                switch ((int) b.bits(3)) {
                    case 0: b.cons(-150, 150); break;            // pathEndPointAngle
                    case 1: case 2: case 3: b.bits(8); break;    // crown angles
                    case 4: b.cons(-180, 180); break;            // laneAngle
                    case 5: speedLimits(b); break;
                    default: b.regionalList();
                }
            }
        }
        if (o[4]) b.bits(10);
        if (o[5]) b.bits(10);
        if (o[6]) b.regionalList();
        if (ext) b.skipAdditions();
    }

    private static void computedLane(Bits b) throws Stop {
        boolean ext = b.flag();
        boolean[] o = b.opts(4); // rotateXY, scaleXaxis, scaleYaxis, regional
        b.bits(8);
        for (int i = 0; i < 2; i++) b.bits(b.bit() == 0 ? 12 : 16);
        if (o[0]) b.cons(0, 28800);
        if (o[1]) b.bits(12);
        if (o[2]) b.bits(12);
        if (o[3]) b.regionalList();
        if (ext) b.skipAdditions();
    }

    /** Node offsets are east (x) / north (y) in centimetres from the reference point. */
    private static double[] offset(double lat0, double lon0, long xCm, long yCm) {
        double lat = lat0 + (yCm / 100.0) / 111320, lon = lon0 + (xCm / 100.0) / (111320 * Math.cos(Math.toRadians(lat0)));
        return new double[]{Math.round(lat * 1e7) / 1e7, Math.round(lon * 1e7) / 1e7};
    }
}
