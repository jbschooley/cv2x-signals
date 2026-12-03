package dev.local.v2xcapture;

/**
 * LTE building blocks for C-V2X sidelink (3GPP TS 36.211 / 36.212 Rel-14), ported from
 * cv2x-decoder/lte.py. Complex vectors are double[] with interleaved re/im.
 * Bits are byte 0/1; LLRs are positive for bit 0.
 */
final class Lte {
    private Lte() {}

    // ── 36.211 7.2 pseudo-random (Gold) sequence ─────────────────────────────

    static byte[] gold(long cInit, int n) {
        int nc = 1600;
        byte[] x1 = new byte[nc + n + 31], x2 = new byte[nc + n + 31];
        x1[0] = 1;
        for (int i = 0; i < 31; i++) x2[i] = (byte) ((cInit >> i) & 1);
        for (int i = 0; i < n + nc; i++) {
            x1[i + 31] = (byte) (x1[i + 3] ^ x1[i]);
            x2[i + 31] = (byte) (x2[i + 3] ^ x2[i + 2] ^ x2[i + 1] ^ x2[i]);
        }
        byte[] c = new byte[n];
        for (int i = 0; i < n; i++) c[i] = (byte) (x1[nc + i] ^ x2[nc + i]);
        return c;
    }

    // ── 36.212 5.1.1 CRC ─────────────────────────────────────────────────────

    static final int[] CRC16 = {16, 0x1021}, CRC24A = {24, 0x864CFB}, CRC24B = {24, 0x800063};

    /** CRC register after running bits[from, to) through the polynomial (0 = parity checks out). */
    static int crc(byte[] bits, int from, int to, int[] poly) {
        int L = poly[0], g = poly[1], mask = (1 << L) - 1, reg = 0;
        for (int i = from; i < to; i++) {
            int top = ((reg >> (L - 1)) & 1) ^ bits[i];
            reg = ((reg << 1) & mask) ^ (top != 0 ? g : 0);
        }
        return reg;
    }

    static int bitsToInt(byte[] b, int from, int n) {
        int v = 0;
        for (int i = from; i < from + n; i++) v = (v << 1) | b[i];
        return v;
    }

    // ── 36.212 5.1.3.1 tail-biting convolutional code (K=7, rate 1/3) ────────

    private static final int[] G = {0133, 0171, 0165};
    private static final int[][] NEXT = new int[64][2];
    private static final int[][][] OUT = new int[64][2][3]; // +1 for bit 0, -1 for bit 1

    static {
        for (int s = 0; s < 64; s++)
            for (int u = 0; u < 2; u++) {
                int reg = (u << 6) | s;
                NEXT[s][u] = (reg >> 1) & 0x3F;
                for (int i = 0; i < 3; i++) OUT[s][u][i] = 1 - 2 * (Integer.bitCount(reg & G[i]) & 1);
            }
    }

    /** Coded bits [3][K] (used by tests). */
    static byte[][] tbccEncode(byte[] c) {
        int K = c.length, s = 0;
        for (int i = 0; i < 6; i++) s |= c[K - 1 - i] << (5 - i);
        byte[][] d = new byte[3][K];
        for (int k = 0; k < K; k++) {
            int reg = (c[k] << 6) | s;
            for (int i = 0; i < 3; i++) d[i][k] = (byte) (Integer.bitCount(reg & G[i]) & 1);
            s = (reg >> 1) & 0x3F;
        }
        return d;
    }

    /** llr[3][K] -> K bits. Wrap-around Viterbi over three copies, middle copy kept. */
    static byte[] tbccDecode(double[][] llr) {
        int K = llr[0].length, n = 3 * K;
        double[] metric = new double[64], nw = new double[64];
        byte[][] surv = new byte[n][64];
        byte[][] prev = new byte[n][64];
        for (int k = 0; k < n; k++) {
            int kk = k % K;
            double l0 = llr[0][kk], l1 = llr[1][kk], l2 = llr[2][kk];
            java.util.Arrays.fill(nw, Double.NEGATIVE_INFINITY);
            for (int s = 0; s < 64; s++)
                for (int u = 0; u < 2; u++) {
                    int[] o = OUT[s][u];
                    double v = metric[s] + o[0] * l0 + o[1] * l1 + o[2] * l2;
                    int ns = NEXT[s][u];
                    if (v > nw[ns]) { nw[ns] = v; prev[k][ns] = (byte) s; surv[k][ns] = (byte) u; }
                }
            double mx = Double.NEGATIVE_INFINITY;
            for (double v : nw) mx = Math.max(mx, v);
            for (int s = 0; s < 64; s++) metric[s] = nw[s] - mx;
        }
        int s = 0;
        for (int i = 1; i < 64; i++) if (metric[i] > metric[s]) s = i;
        byte[] out = new byte[n];
        for (int k = n - 1; k >= 0; k--) { out[k] = surv[k][s]; s = prev[k][s]; }
        byte[] c = new byte[K];
        System.arraycopy(out, K, c, 0, K);
        return c;
    }

    // ── 36.212 5.1.4.2 rate matching for convolutional codes ─────────────────

    private static final int[] PERM_CC = {1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31,
            0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30};

    /** Circular buffer positions as indices into the 3*D coded bits (NULLs dropped). */
    static int[] ccBufferIndex(int D) {
        int C = 32, R = (D + C - 1) / C, ND = R * C - D;
        int[] idx = new int[3 * D];
        int n = 0;
        for (int stream = 0; stream < 3; stream++)
            for (int col = 0; col < C; col++)
                for (int row = 0; row < R; row++) {
                    int k = row * C + PERM_CC[col];
                    if (k >= ND) idx[n++] = stream * D + (k - ND);
                }
        return idx;
    }

    static double[][] ccRateDematch(double[] llr, int D) {
        int[] buf = ccBufferIndex(D);
        double[] acc = new double[3 * D];
        for (int i = 0; i < llr.length; i++) acc[buf[i % buf.length]] += llr[i];
        double[][] d = new double[3][D];
        for (int s = 0; s < 3; s++) System.arraycopy(acc, s * D, d[s], 0, D);
        return d;
    }

    static byte[] ccRateMatch(byte[][] d, int E) {
        int D = d[0].length;
        int[] buf = ccBufferIndex(D);
        byte[] e = new byte[E];
        for (int i = 0; i < E; i++) { int j = buf[i % buf.length]; e[i] = d[j / D][j % D]; }
        return e;
    }

    // ── 36.212 5.2.2.8 channel interleaver (no control info) ─────────────────

    /** Transmission order -> coded order: vectors of qm values written row-wise, read column-wise. */
    static double[] deinterleave(double[] v, int qm, int cmux) {
        int rmux = v.length / qm / cmux;
        double[] out = new double[v.length];
        for (int c = 0; c < cmux; c++)
            for (int r = 0; r < rmux; r++)
                System.arraycopy(v, (c * rmux + r) * qm, out, (r * cmux + c) * qm, qm);
        return out;
    }

    static byte[] interleave(byte[] b, int qm, int cmux) {
        int rmux = b.length / qm / cmux;
        byte[] out = new byte[b.length];
        for (int c = 0; c < cmux; c++)
            for (int r = 0; r < rmux; r++)
                System.arraycopy(b, (r * cmux + c) * qm, out, (c * rmux + r) * qm, qm);
        return out;
    }

    // ── 36.211 5.5.1 reference signal base sequences ─────────────────────────

    /** Table 5.5.1.2-2 row u=8 (PSCCH uses only this group). */
    private static final int[] PHI24_U8 = {-3, 1, 3, -3, 1, -1, -3, 3, -3, 3, -1, -1, -1, -1, 1, -3, -3, -3, 1, -3, -3, -3, 1, -3};

    private static boolean prime(int p) {
        if (p < 2) return false;
        for (int q = 2; q * q <= p; q++) if (p % q == 0) return false;
        return true;
    }

    /** DMRS of msc subcarriers: e^{j alpha n} * r_bar_u(n), alpha = 2 pi ncs / 12 (v = 0). */
    static double[] dmrs(int u, int msc, int ncs) {
        double[] r = new double[2 * msc];
        double alpha = 2 * Math.PI * ncs / 12;
        int nzc = 0;
        double q = 0;
        if (msc != 24) {
            if (msc < 36) throw new IllegalArgumentException("12-subcarrier tables not needed");
            nzc = msc - 1;
            while (!prime(nzc)) nzc--;
            q = Math.floor(nzc * (u + 1) / 31.0 + 0.5);
        } else if (u != 8) {
            throw new IllegalArgumentException("only group 8 of the 24-subcarrier table is included");
        }
        for (int n = 0; n < msc; n++) {
            double ph;
            if (msc == 24) ph = Math.PI * PHI24_U8[n] / 4;
            else { long m = n % nzc; ph = -Math.PI * q * m * (m + 1) / nzc; }
            ph += alpha * n;
            r[2 * n] = Math.cos(ph);
            r[2 * n + 1] = Math.sin(ph);
        }
        return r;
    }

    /** 36.211 5.5.1.3 group hopping f_gh(ns) for each slot number. */
    static int[] groupHopFgh(int nIdRs, int[] ns) {
        int mx = 0;
        for (int v : ns) mx = Math.max(mx, v);
        byte[] c = gold(nIdRs / 30, 8 * (mx + 1) + 8);
        int[] f = new int[ns.length];
        for (int k = 0; k < ns.length; k++) {
            int v = 0;
            for (int i = 0; i < 8; i++) v |= c[8 * ns[k] + i] << i;
            f[k] = v % 30;
        }
        return f;
    }
}
