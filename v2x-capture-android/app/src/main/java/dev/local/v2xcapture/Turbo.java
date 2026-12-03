package dev.local.v2xcapture;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

/**
 * SL-SCH channel coding (TS 36.212 5.1.2, 5.1.3.2, 5.1.4.1) and TBS (36.213 7.1.7, 8.6.1),
 * ported from cv2x-decoder/turbo.py. Max-log-MAP turbo decoding stops as soon as the CRC passes.
 */
final class Turbo {
    private Turbo() {}

    private static final TreeMap<Integer, int[]> QPP = new TreeMap<>();
    private static final Map<Long, Integer> TBS = new HashMap<>();

    static {
        for (String[] r : table("qpp.txt")) QPP.put(Integer.parseInt(r[0]), new int[]{Integer.parseInt(r[1]), Integer.parseInt(r[2])});
        for (String[] r : table("tbs.txt")) TBS.put(Long.parseLong(r[0]) * 1000 + Long.parseLong(r[1]), Integer.parseInt(r[2]));
    }

    private static List<String[]> table(String name) {
        List<String[]> rows = new ArrayList<>();
        try (InputStream in = Turbo.class.getResourceAsStream(name);
             BufferedReader r = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8))) {
            for (String l; (l = r.readLine()) != null; ) if (!l.isBlank()) rows.add(l.trim().split(" "));
        } catch (IOException | NullPointerException e) {
            throw new IllegalStateException("missing decoder table " + name, e);
        }
        return rows;
    }

    /** 36.213 Table 8.6.1-1 with modulation capped at 16QAM for PSSCH: {Qm, I_TBS}. */
    static int[] mcsToQmItbs(int mcs) {
        if (mcs <= 10) return new int[]{2, mcs};
        if (mcs <= 20) return new int[]{4, mcs - 1};
        if (mcs <= 28) return new int[]{4, mcs - 2};
        throw new IllegalArgumentException("reserved MCS");
    }

    static int tbs(int mcs, int nprb) {
        Integer v = TBS.get(mcsToQmItbs(mcs)[1] * 1000L + nprb);
        if (v == null) throw new IllegalArgumentException("no TBS for mcs " + mcs + " nprb " + nprb);
        return v;
    }

    static int[] qpp(int K) {
        int[] f = QPP.get(K);
        int[] p = new int[K];
        for (long i = 0; i < K; i++) p[(int) i] = (int) ((f[0] * i + f[1] * i * i) % K);
        return p;
    }

    /** 36.212 5.1.2: {K_r...} and filler count F as the last element. */
    static int[] segmentSizes(int B) {
        int Z = 6144, C, Bp;
        if (B <= Z) { C = 1; Bp = B; } else { C = (B + Z - 24 - 1) / (Z - 24); Bp = B + C * 24; }
        int Kp = 0;
        for (int k : QPP.keySet()) if ((long) C * k >= Bp) { Kp = k; break; }
        int[] out = new int[C + 1];
        if (C == 1) out[0] = Kp;
        else {
            int Km = QPP.lowerKey(Kp);
            int Cm = (C * Kp - Bp) / (Kp - Km);
            for (int r = 0; r < C; r++) out[r] = r < Cm ? Km : Kp;
        }
        int sum = 0;
        for (int r = 0; r < C; r++) sum += out[r];
        out[C] = sum - Bp;
        return out;
    }

    // ── RSC constituent code, g0 = 13 (feedback), g1 = 15 (octal) ────────────
    // state = s1*4 + s2*2 + s3

    private static final int[][] NS = new int[8][2], OUTZ = new int[8][2];

    static {
        for (int s = 0; s < 8; s++) {
            int s1 = (s >> 2) & 1, s2 = (s >> 1) & 1, s3 = s & 1;
            for (int x = 0; x < 2; x++) {
                int a = x ^ s2 ^ s3;
                OUTZ[s][x] = a ^ s1 ^ s3;
                NS[s][x] = a * 4 + s1 * 2 + s2;
            }
        }
    }

    /** Max-log-MAP for one RSC over K info bits + 3 tail steps; returns extrinsic LLRs. */
    private static double[] bcjr(double[] ls, double[] lp, double[] la, double[] tailS, double[] tailP) {
        int K = ls.length, n = K + 3;
        double[] xs = new double[n], ps = new double[n];
        for (int k = 0; k < K; k++) { xs[k] = ls[k] + la[k]; ps[k] = lp[k]; }
        for (int k = 0; k < 3; k++) { xs[K + k] = tailS[k]; ps[K + k] = tailP[k]; }
        double NEG = Double.NEGATIVE_INFINITY;
        double[] alpha = new double[(n + 1) * 8], beta = new double[(n + 1) * 8];
        java.util.Arrays.fill(alpha, NEG);
        java.util.Arrays.fill(beta, NEG);
        alpha[0] = 0;
        beta[n * 8] = 0;
        for (int k = 0; k < n; k++) {
            double hx = 0.5 * xs[k], hp = 0.5 * ps[k];
            double mx = NEG;
            int o = k * 8, o1 = o + 8;
            for (int s = 0; s < 8; s++) {
                double a = alpha[o + s];
                if (a == NEG) continue;
                for (int x = 0; x < 2; x++) {
                    if (k >= K && x != (((s >> 1) & 1) ^ (s & 1))) continue; // tail: input forced
                    double v = a + (x == 0 ? hx : -hx) + (OUTZ[s][x] == 0 ? hp : -hp);
                    int ns = NS[s][x];
                    if (v > alpha[o1 + ns]) alpha[o1 + ns] = v;
                }
            }
            for (int s = 0; s < 8; s++) mx = Math.max(mx, alpha[o1 + s]);
            for (int s = 0; s < 8; s++) alpha[o1 + s] -= mx;
        }
        for (int k = n - 1; k >= 0; k--) {
            double hx = 0.5 * xs[k], hp = 0.5 * ps[k];
            double mx = NEG;
            int o = k * 8, o1 = o + 8;
            for (int s = 0; s < 8; s++) {
                double b = NEG;
                for (int x = 0; x < 2; x++) {
                    if (k >= K && x != (((s >> 1) & 1) ^ (s & 1))) continue;
                    double v = beta[o1 + NS[s][x]] + (x == 0 ? hx : -hx) + (OUTZ[s][x] == 0 ? hp : -hp);
                    if (v > b) b = v;
                }
                beta[o + s] = b;
                mx = Math.max(mx, b);
            }
            for (int s = 0; s < 8; s++) beta[o + s] -= mx;
        }
        double[] ext = new double[K];
        for (int k = 0; k < K; k++) {
            double hx = 0.5 * xs[k], hp = 0.5 * ps[k];
            double m0 = NEG, m1 = NEG;
            int o = k * 8, o1 = o + 8;
            for (int s = 0; s < 8; s++) {
                double a = alpha[o + s];
                if (a == NEG) continue;
                double v0 = a + hx + (OUTZ[s][0] == 0 ? hp : -hp) + beta[o1 + NS[s][0]];
                double v1 = a - hx + (OUTZ[s][1] == 0 ? hp : -hp) + beta[o1 + NS[s][1]];
                if (v0 > m0) m0 = v0;
                if (v1 > m1) m1 = v1;
            }
            ext[k] = m0 - m1 - ls[k] - la[k];
        }
        return ext;
    }

    /** d[3][K+4] LLRs -> K hard bits; stops early once crcPoly checks out on the hard decision. */
    static byte[] turboDecode(double[][] d, int iters, int[] crcPoly) {
        int K = d[0].length - 4;
        int[] pi = qpp(K);
        double[] ls = new double[K], l1 = new double[K], l2 = new double[K], lsP = new double[K];
        System.arraycopy(d[0], 0, ls, 0, K);
        System.arraycopy(d[1], 0, l1, 0, K);
        System.arraycopy(d[2], 0, l2, 0, K);
        for (int i = 0; i < K; i++) lsP[i] = ls[pi[i]];
        double[] t1s = {d[0][K], d[2][K], d[1][K + 1]}, t1p = {d[1][K], d[0][K + 1], d[2][K + 1]};
        double[] t2s = {d[0][K + 2], d[2][K + 2], d[1][K + 3]}, t2p = {d[1][K + 2], d[0][K + 3], d[2][K + 3]};
        double[] le2 = new double[K], laP = new double[K];
        byte[] hard = new byte[K];
        for (int it = 0; it < iters; it++) {
            double[] le1 = bcjr(ls, l1, le2, t1s, t1p);
            for (int i = 0; i < K; i++) laP[i] = le1[pi[i]];
            double[] e2 = bcjr(lsP, l2, laP, t2s, t2p);
            for (int i = 0; i < K; i++) le2[pi[i]] = e2[i];
            for (int i = 0; i < K; i++) hard[i] = (byte) (ls[i] + le1[i] + le2[i] < 0 ? 1 : 0);
            if (crcPoly != null && Lte.crc(hard, 0, K, crcPoly) == 0) break;
        }
        return hard;
    }

    // ── rate matching (5.1.4.1) ──────────────────────────────────────────────

    private static final int[] PERM_TC = {0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30,
            1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31};

    /** Rate-matched positions as indices into the flattened [3][D] coded bits. */
    static int[] rateMatchIndex(int D, int F, int E, int rv) {
        int C = 32, R = (D + C - 1) / C, KP = R * C, ND = KP - D;
        int[] w = new int[3 * KP];
        for (int i = 0; i < 2; i++) {
            int n = 0;
            for (int col = 0; col < C; col++)
                for (int row = 0; row < R; row++) {
                    int k = row * C + PERM_TC[col] - ND; // position in d, negative = NULL
                    int v = k < 0 || k < F ? -1 : i * D + k;
                    if (i == 0) w[n] = v; else w[KP + 2 * n] = v;
                    n++;
                }
        }
        for (int k = 0; k < KP; k++) {
            int p = (PERM_TC[k / R] + C * (k % R) + 1) % KP - ND;
            w[KP + 2 * k + 1] = p < 0 ? -1 : 2 * D + p;
        }
        int ncb = 3 * KP, k0 = R * (2 * ((ncb + 8 * R - 1) / (8 * R)) * rv + 2);
        int[] out = new int[E];
        for (int n = 0, j = 0; n < E; j++) {
            int idx = w[(k0 + j) % ncb];
            if (idx >= 0) out[n++] = idx;
        }
        return out;
    }

    private static int[] eSizes(int G, int qm, int C) {
        int Gp = G / qm, g = Gp % C;
        int[] e = new int[C];
        for (int r = 0; r < C; r++) e[r] = r <= C - g - 1 ? qm * (Gp / C) : qm * ((Gp + C - 1) / C);
        return e;
    }

    /** LLRs of the G rate-matched bits -> the A info bits, or null if a CRC fails. */
    static byte[] decodeTb(double[] eLlr, int A, int qm, int rv, int iters) {
        int[] seg = segmentSizes(A + 24);
        int C = seg.length - 1, F = seg[C];
        int[] E = eSizes(eLlr.length, qm, C);
        byte[] b = new byte[A + 24 + F];
        int pos = 0, out = 0;
        for (int r = 0; r < C; r++) {
            int K = seg[r], D = K + 4, f = r == 0 ? F : 0;
            int[] idx = rateMatchIndex(D, f, E[r], rv);
            double[] acc = new double[3 * D];
            for (int i = 0; i < E[r]; i++) acc[idx[i]] += eLlr[pos + i];
            pos += E[r];
            double[][] d = new double[3][D];
            for (int s = 0; s < 3; s++) System.arraycopy(acc, s * D, d[s], 0, D);
            for (int i = 0; i < f; i++) d[0][i] += 50.0; // filler bits are known zeros
            // one block: its CRC24A covers the whole block (leading filler zeros don't change it)
            byte[] c = turboDecode(d, iters, C > 1 ? Lte.CRC24B : Lte.CRC24A);
            if (C > 1) {
                if (Lte.crc(c, 0, K, Lte.CRC24B) != 0) return null;
                K -= 24;
            }
            System.arraycopy(c, 0, b, out, K);
            out += K;
        }
        if (Lte.crc(b, F, F + A + 24, Lte.CRC24A) != 0) return null;
        byte[] a = new byte[A];
        System.arraycopy(b, F, a, 0, A);
        return a;
    }

    // ── encoder, for tests ───────────────────────────────────────────────────

    private static byte[][] rsc(byte[] bits) {
        int s1 = 0, s2 = 0, s3 = 0;
        byte[] z = new byte[bits.length];
        for (int k = 0; k < bits.length; k++) {
            int a = bits[k] ^ s2 ^ s3;
            z[k] = (byte) (a ^ s1 ^ s3);
            s3 = s2; s2 = s1; s1 = a;
        }
        byte[] tx = new byte[3], tz = new byte[3];
        for (int i = 0; i < 3; i++) {
            tx[i] = (byte) (s2 ^ s3);
            tz[i] = (byte) (s1 ^ s3); // a = 0 during the tail
            s3 = s2; s2 = s1; s1 = 0;
        }
        return new byte[][]{z, tx, tz};
    }

    static byte[][] turboEncode(byte[] c) {
        int K = c.length;
        int[] pi = qpp(K);
        byte[] ci = new byte[K];
        for (int i = 0; i < K; i++) ci[i] = c[pi[i]];
        byte[][] r1 = rsc(c), r2 = rsc(ci);
        byte[][] d = new byte[3][K + 4];
        for (int k = 0; k < K; k++) { d[0][k] = c[k]; d[1][k] = r1[0][k]; d[2][k] = r2[0][k]; }
        byte[] tx = r1[1], tz = r1[2], tx2 = r2[1], tz2 = r2[2];
        d[0][K] = tx[0]; d[0][K + 1] = tz[1]; d[0][K + 2] = tx2[0]; d[0][K + 3] = tz2[1];
        d[1][K] = tz[0]; d[1][K + 1] = tx[2]; d[1][K + 2] = tz2[0]; d[1][K + 3] = tx2[2];
        d[2][K] = tx[1]; d[2][K + 1] = tz[2]; d[2][K + 2] = tx2[1]; d[2][K + 3] = tz2[2];
        return d;
    }

    static byte[] encodeTb(byte[] a, int G, int qm, int rv) {
        int A = a.length;
        byte[] b = new byte[A + 24];
        System.arraycopy(a, 0, b, 0, A);
        int p = Lte.crc(a, 0, A, Lte.CRC24A);
        for (int i = 0; i < 24; i++) b[A + i] = (byte) ((p >> (23 - i)) & 1);
        int[] seg = segmentSizes(b.length);
        int C = seg.length - 1, F = seg[C];
        byte[] bits = new byte[F + b.length];
        System.arraycopy(b, 0, bits, F, b.length);
        int[] E = eSizes(G, qm, C);
        byte[] out = new byte[G];
        int pos = 0, op = 0;
        for (int r = 0; r < C; r++) {
            int n = seg[r] - (C > 1 ? 24 : 0);
            byte[] c = new byte[seg[r]];
            System.arraycopy(bits, pos, c, 0, n);
            pos += n;
            if (C > 1) {
                int q = Lte.crc(c, 0, n, Lte.CRC24B);
                for (int i = 0; i < 24; i++) c[n + i] = (byte) ((q >> (23 - i)) & 1);
            }
            byte[][] d = turboEncode(c);
            int D = d[0].length;
            int[] idx = rateMatchIndex(D, r == 0 ? F : 0, E[r], rv);
            for (int i = 0; i < E[r]; i++) out[op + i] = d[idx[i] / D][idx[i] % D];
            op += E[r];
        }
        return out;
    }
}
