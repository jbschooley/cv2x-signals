package dev.local.v2xcapture;

import java.util.ArrayList;
import java.util.List;
import java.util.TreeSet;

/**
 * C-V2X sidelink receiver for one ITSQ capture, ported from cv2x-decoder/rx.py:
 * nibble IQ -> resample to 15 kHz * Nfft -> shift channel subcarriers onto FFT bins -> CP timing +
 * fractional CFO -> PSCCH (SCI format 1) search and decode -> PSSCH decode -> transport block.
 * Complex vectors are double[] with interleaved re/im.
 */
final class Phy {
    private Phy() {}

    static final double DF = 15e3;
    static final int NRB = 100, NSUB = 10, SUBSIZE = 10;
    static final int[] DMRS_SYMS = {2, 5, 8, 11};
    static final int[] DATA_SYMS = {0, 1, 3, 4, 6, 7, 9, 10, 12, 13}; // 13 counted, not transmitted

    // ── complex helpers ──────────────────────────────────────────────────────

    private static final java.util.Map<Integer, double[]> TW = new java.util.concurrent.ConcurrentHashMap<>();

    /** In-place radix-2 FFT (forward), n a power of two. */
    static void fft(double[] x, int n) {
        double[] tw = TW.computeIfAbsent(n, m -> {
            double[] t = new double[m];
            for (int k = 0; k < m / 2; k++) { t[2 * k] = Math.cos(-2 * Math.PI * k / m); t[2 * k + 1] = Math.sin(-2 * Math.PI * k / m); }
            return t;
        });
        for (int i = 1, j = 0; i < n; i++) {
            int bit = n >> 1;
            for (; (j & bit) != 0; bit >>= 1) j ^= bit;
            j ^= bit;
            if (i < j) {
                double t = x[2 * i]; x[2 * i] = x[2 * j]; x[2 * j] = t;
                t = x[2 * i + 1]; x[2 * i + 1] = x[2 * j + 1]; x[2 * j + 1] = t;
            }
        }
        for (int len = 2; len <= n; len <<= 1) {
            int step = n / len;
            for (int i = 0; i < n; i += len)
                for (int k = 0; k < len / 2; k++) {
                    double wr = tw[2 * k * step], wi = tw[2 * k * step + 1];
                    int a = 2 * (i + k), b = 2 * (i + k + len / 2);
                    double vr = x[b] * wr - x[b + 1] * wi, vi = x[b] * wi + x[b + 1] * wr;
                    x[b] = x[a] - vr; x[b + 1] = x[a + 1] - vi;
                    x[a] += vr; x[a + 1] += vi;
                }
        }
    }

    // ── one subframe found in a capture ──────────────────────────────────────

    static final class Subframe {
        final int nfft, K, sfLen;
        final double fs2;
        double[] x;               // resampled, shifted, CFO-corrected baseband
        final int[] symPos = new int[14], symCp = new int[14];
        double cpMetric, cfo;
        int t0cp, t0;
        final double[][] grid = new double[14][];

        Subframe(byte[] raw, int fs, int foffHz, boolean conj) {
            nfft = fs <= 7.68e6 ? 512 : fs <= 15.36e6 ? 1024 : 2048;
            fs2 = DF * nfft;
            x = resample(iq(raw, conj), fs, fs2);
            // channel subcarrier k sits at (k + 1/2)*DF - foff in capture baseband; shift to integer bins
            K = (int) Math.round((foffHz - 0.5 * DF) / DF);
            mix(x, foffHz - 0.5 * DF - K * DF, fs2);
            int N = nfft, cp0 = 160 * N / 2048, cp = 144 * N / 2048, pos = 0;
            for (int l = 0; l < 14; l++) {
                int c = l % 7 == 0 ? cp0 : cp;
                symPos[l] = pos;
                symCp[l] = c;
                pos += c + N;
            }
            sfLen = pos;
            timing();
        }

        /** Subframe start maximising CP correlation over the symbols inside the capture; fractional CFO. */
        private void timing() {
            int N = nfft, L = x.length / 2, cpmax = symCp[0];
            double[] csr = new double[L - N + 1], csi = new double[L - N + 1], en = new double[L + 1];
            for (int i = 0; i < L - N; i++) {
                double ar = x[2 * (i + N)], ai = x[2 * (i + N) + 1], br = x[2 * i], bi = x[2 * i + 1];
                csr[i + 1] = csr[i] + ar * br + ai * bi;
                csi[i + 1] = csi[i] + ai * br - ar * bi;
            }
            for (int i = 0; i < L; i++) en[i + 1] = en[i] + x[2 * i] * x[2 * i] + x[2 * i + 1] * x[2 * i + 1];
            double best = -1, bar = 0, bai = 0;
            int bt = 0;
            for (int t = -sfLen + 3 * (N + cpmax); t < L - 3 * (N + cpmax); t++) {
                double ar = 0, ai = 0, e = 0;
                int cnt = 0;
                for (int l = 0; l < 13; l++) { // 13 = guard symbol
                    int a = t + symPos[l], c = symCp[l];
                    if (a < 0 || a + c + N > L) continue;
                    ar += csr[a + c] - csr[a];
                    ai += csi[a + c] - csi[a];
                    e += (en[a + c] - en[a] + en[a + N + c] - en[a + N]) / 2;
                    cnt++;
                }
                if (cnt >= 4 && e > 0) {
                    double m = Math.hypot(ar, ai) / e;
                    if (m > best) { best = m; bt = t; bar = ar; bai = ai; }
                }
            }
            cpMetric = best;
            cfo = Math.atan2(bai, bar) / (2 * Math.PI * N / fs2);
            mix(x, -cfo, fs2);
            t0cp = bt;
            setT0(bt);
        }

        /** FFT grid for subframe start t0 (sample index, may be negative). */
        void setT0(int t) {
            int N = nfft, L = x.length / 2;
            t0 = t;
            double s = 1 / Math.sqrt(N);
            for (int l = 0; l < 14; l++) {
                int a = t + symPos[l] + symCp[l];
                if (a < 0 || a + N > L) { grid[l] = null; continue; }
                double[] buf = new double[2 * N];
                System.arraycopy(x, 2 * a, buf, 0, 2 * N);
                fft(buf, N);
                // the half-subcarrier shift restarts at each symbol's CP end (36.211 5.6) but was applied
                // as one continuous mix: undo the resulting per-symbol phase
                // a capture centred off the channel (foff != 0) also carries its integer offset K continuously: K + 1
                // bins more than a centred one (K = -1). Same fix as cv2x-rs Subframe::prepare.
                double ph = Math.PI * Math.floorMod((long) a * (1 + 2 * (K + 1)), 2L * N) / N, cr = Math.cos(ph) * s, ci = Math.sin(ph) * s;
                double[] g = new double[2 * N];
                for (int k = 0; k < N; k++) { // fftshift
                    int src = (k + N / 2) % N;
                    double re = buf[2 * src], im = buf[2 * src + 1];
                    g[2 * k] = re * cr - im * ci;
                    g[2 * k + 1] = re * ci + im * cr;
                }
                grid[l] = g;
            }
        }

        /** Candidate t0 for every whole-symbol shift of the CP timing. */
        int[] alignments() {
            int per = nfft + 144 * nfft / 2048;
            int[] a = new int[27];
            for (int k = -13; k <= 13; k++) a[k + 13] = t0cp + k * per;
            return a;
        }

        /** Grid values for channel subcarriers kch0 .. kch0+count-1 (-600..599) in symbol l, or null. */
        double[] sub(int l, int kch0, int count, int delta) {
            double[] g = grid[l];
            int b = kch0 - K - delta + nfft / 2;
            if (g == null || b < 0 || b + count > nfft) return null;
            double[] y = new double[2 * count];
            System.arraycopy(g, 2 * b, y, 0, 2 * count);
            return y;
        }

        List<Integer> occupiedPrbs() {
            double[] e = new double[NRB];
            List<Double> inside = new ArrayList<>();
            for (int p = 0; p < NRB; p++) {
                for (int l = 0; l < 14; l++) {
                    double[] y = sub(l, 12 * p - 600, 12, 0);
                    if (y == null) continue;
                    double s = 0;
                    for (double v : y) s += v * v;
                    e[p] += s / 12;
                }
                if (e[p] > 0) inside.add(e[p]);
            }
            List<Integer> occ = new ArrayList<>();
            if (inside.isEmpty()) return occ;
            java.util.Collections.sort(inside);
            int n = inside.size();
            double floor = n % 2 == 1 ? inside.get(n / 2) : (inside.get(n / 2 - 1) + inside.get(n / 2)) / 2;
            for (int p = 0; p < NRB; p++) if (e[p] > 0 && e[p] > floor * Math.pow(10, 0.6)) occ.add(p);
            return occ;
        }
    }

    static double[] iq(byte[] raw, boolean conj) {
        double[] x = new double[2 * raw.length];
        double mr = 0, mi = 0;
        for (int n = 0; n < raw.length; n++) {
            int v = raw[n] & 0xFF, i = v >> 4, q = v & 15;
            x[2 * n] = i > 7 ? i - 16 : i;
            x[2 * n + 1] = (q > 7 ? q - 16 : q) * (conj ? -1 : 1);
            mr += x[2 * n]; mi += x[2 * n + 1];
        }
        mr /= raw.length; mi /= raw.length;
        for (int n = 0; n < raw.length; n++) { x[2 * n] -= mr; x[2 * n + 1] -= mi; }
        return x;
    }

    private static final int HW = 16; // windowed-sinc half width (taps per side)

    /**
     * Band-limited interpolation from fs to fs2 (always an upsampling here). shortcut: windowed sinc
     * instead of scipy's long Kaiser polyphase filter; the CRCs show it is good enough.
     */
    static double[] resample(double[] x, double fs, double fs2) {
        int n = x.length / 2, m = (int) Math.floor(n * fs2 / fs);
        double[] y = new double[2 * m];
        double step = fs / fs2;
        for (int j = 0; j < m; j++) {
            double u = j * step;
            int k0 = (int) Math.floor(u);
            double re = 0, im = 0;
            for (int k = k0 - HW + 1; k <= k0 + HW; k++) {
                if (k < 0 || k >= n) continue;
                double t = u - k, w;
                if (t == 0) w = 1;
                else {
                    double a = Math.PI * t;
                    w = Math.sin(a) / a * (0.42 + 0.5 * Math.cos(a / HW) + 0.08 * Math.cos(2 * a / HW)); // Blackman
                }
                re += x[2 * k] * w;
                im += x[2 * k + 1] * w;
            }
            y[2 * j] = re;
            y[2 * j + 1] = im;
        }
        return y;
    }

    /** x *= exp(j 2 pi f t), t = n / fs. */
    static void mix(double[] x, double f, double fs) {
        double w = 2 * Math.PI * f / fs;
        for (int n = 0; n < x.length / 2; n++) {
            double c = Math.cos(w * n), s = Math.sin(w * n), re = x[2 * n], im = x[2 * n + 1];
            x[2 * n] = re * c - im * s;
            x[2 * n + 1] = re * s + im * c;
        }
    }

    // ── PSCCH ────────────────────────────────────────────────────────────────

    private static final double[][] PSCCH_DMRS = {Lte.dmrs(8, 24, 0), Lte.dmrs(8, 24, 3), Lte.dmrs(8, 24, 6), Lte.dmrs(8, 24, 9)};

    /** {score, prb, ncsIndex, delta} by non-coherent DMRS correlation; prb = -1 if nothing. */
    static double[] findPscch(Subframe sf, int[] prbs) {
        double[] best = {0, -1, -1, 0};
        double[][] ys = new double[4][];
        for (int delta = -8; delta <= 8; delta++)
            for (int prb : prbs) {
                int got = 0;
                double e = 0;
                for (int i = 0; i < 4; i++) {
                    ys[i] = sf.sub(DMRS_SYMS[i], 12 * prb - 600, 24, delta);
                    if (ys[i] == null) continue;
                    got++;
                    for (double v : ys[i]) e += v * v;
                }
                if (got < 2 || e <= 0) continue;
                for (int c = 0; c < 4; c++) {
                    double[] d = PSCCH_DMRS[c];
                    double sum = 0;
                    for (double[] y : ys) {
                        if (y == null) continue;
                        double re = 0, im = 0;
                        for (int k = 0; k < 24; k++) {
                            re += y[2 * k] * d[2 * k] + y[2 * k + 1] * d[2 * k + 1];
                            im += y[2 * k + 1] * d[2 * k] - y[2 * k] * d[2 * k + 1];
                        }
                        sum += re * re + im * im;
                    }
                    double score = sum / (e * 24);
                    if (score > best[0]) best = new double[]{score, prb, c, delta};
                }
            }
        return best;
    }

    /**
     * ZF equalization: one frequency response averaged over the DMRS symbols times a linear phase
     * ramp in time (residual CFO) fitted from the DMRS; the per-symbol step is known modulo 2 pi / 3
     * (DMRS are 3 symbols apart), so alias picks the branch. Returns z per DATA_SYMS entry (null =
     * not available), or null if no DMRS symbol is in the capture.
     */
    static double[][] equalize(Subframe sf, int kch0, int count, double[][] dmrsPerSym, int delta, int alias) {
        double[][] H = new double[4][];
        List<Integer> have = new ArrayList<>();
        for (int i = 0; i < 4; i++) {
            double[] y = sf.sub(DMRS_SYMS[i], kch0, count, delta);
            if (y == null) continue;
            double[] d = dmrsPerSym[i], h = new double[2 * count];
            for (int k = 0; k < count; k++) { // y / d with |d| = 1
                h[2 * k] = y[2 * k] * d[2 * k] + y[2 * k + 1] * d[2 * k + 1];
                h[2 * k + 1] = y[2 * k + 1] * d[2 * k] - y[2 * k] * d[2 * k + 1];
            }
            H[i] = h;
            have.add(i);
        }
        if (have.isEmpty()) return null;
        double stepSum = 0;
        int steps = 0;
        for (int j = 1; j < have.size(); j++) {
            double[] a = H[have.get(j - 1)], b = H[have.get(j)];
            double re = 0, im = 0;
            for (int k = 0; k < count; k++) {
                re += a[2 * k] * b[2 * k] + a[2 * k + 1] * b[2 * k + 1];
                im += a[2 * k] * b[2 * k + 1] - a[2 * k + 1] * b[2 * k];
            }
            stepSum += Math.atan2(im, re) / (DMRS_SYMS[have.get(j)] - DMRS_SYMS[have.get(j - 1)]);
            steps++;
        }
        double w = (steps > 0 ? stepSum / steps : 0) + alias * 2 * Math.PI / 3;
        double[] h = new double[2 * count];
        for (int i : have) {
            double c = Math.cos(-w * DMRS_SYMS[i]), s = Math.sin(-w * DMRS_SYMS[i]);
            for (int k = 0; k < count; k++) {
                h[2 * k] += (H[i][2 * k] * c - H[i][2 * k + 1] * s) / have.size();
                h[2 * k + 1] += (H[i][2 * k] * s + H[i][2 * k + 1] * c) / have.size();
            }
        }
        double[] hs = new double[2 * count]; // 5-tap moving average, edges padded
        for (int k = 0; k < count; k++)
            for (int j = -2; j <= 2; j++) {
                int q = Math.min(count - 1, Math.max(0, k + j));
                hs[2 * k] += h[2 * q] / 5;
                hs[2 * k + 1] += h[2 * q + 1] / 5;
            }
        double[][] out = new double[DATA_SYMS.length][];
        for (int i = 0; i < DATA_SYMS.length; i++) {
            int l = DATA_SYMS[i];
            double[] y = sf.sub(l, kch0, count, delta);
            if (y == null || l == 13) continue;
            double c = Math.cos(w * l), s = Math.sin(w * l);
            double[] z = new double[2 * count];
            for (int k = 0; k < count; k++) {
                double hr = hs[2 * k] * c - hs[2 * k + 1] * s, hi = hs[2 * k] * s + hs[2 * k + 1] * c;
                double den = hr * hr + hi * hi + 1e-30;
                z[2 * k] = (y[2 * k] * hr + y[2 * k + 1] * hi) / den;
                z[2 * k + 1] = (y[2 * k + 1] * hr - y[2 * k] * hi) / den;
            }
            out[i] = z;
        }
        return out;
    }

    private static final java.util.Map<Integer, double[]> DFT_TW = new java.util.concurrent.ConcurrentHashMap<>();

    /**
     * Per data symbol: IDFT (undo transform precoding) and LLRs clipped to +-20; missing symbols give
     * zeros. shortcut: direct O(M^2) IDFT (M is not a power of two); fine for the 2-sub-channel
     * allocations seen, slow for full-band ones.
     */
    static double[] demod(double[][] zs, int M, int qm) {
        double[] tw = DFT_TW.computeIfAbsent(M, m -> {
            double[] t = new double[2 * m];
            for (int k = 0; k < m; k++) { t[2 * k] = Math.cos(2 * Math.PI * k / m); t[2 * k + 1] = Math.sin(2 * Math.PI * k / m); }
            return t;
        });
        double[] llr = new double[zs.length * M * qm];
        double sc = 1 / Math.sqrt(M), a = Math.sqrt(10);
        for (int s = 0; s < zs.length; s++) {
            double[] z = zs[s];
            if (z == null) continue;
            for (int n = 0; n < M; n++) {
                double re = 0, im = 0;
                for (int k = 0, idx = 0; k < M; k++, idx = (idx + n) % M) {
                    double c = tw[2 * idx], si = tw[2 * idx + 1];
                    re += z[2 * k] * c - z[2 * k + 1] * si;
                    im += z[2 * k] * si + z[2 * k + 1] * c;
                }
                re *= sc;
                im *= sc;
                int o = (s * M + n) * qm;
                if (qm == 2) {
                    double f = Math.sqrt(2) * 2;
                    llr[o] = f * re;
                    llr[o + 1] = f * im;
                } else {
                    double i = re * a, q = im * a, f = 2 / a;
                    llr[o] = f * i;
                    llr[o + 1] = f * q;
                    llr[o + 2] = f * (2 - Math.abs(i));
                    llr[o + 3] = f * (2 - Math.abs(q));
                }
                for (int j = 0; j < qm; j++) llr[o + j] = Math.max(-20, Math.min(20, llr[o + j]));
            }
        }
        return llr;
    }

    static void descramble(double[] llr, long cInit) {
        byte[] c = Lte.gold(cInit, llr.length);
        for (int i = 0; i < llr.length; i++) if (c[i] != 0) llr[i] = -llr[i];
    }

    /** Successful PSCCH decode. */
    static final class Sci {
        Subframe sf;
        byte[] sci;      // 32 bits
        int nIdX, prb, ncs, delta, t0;
        double score;
    }

    static Sci decodePscch(Subframe sf, int prb, int ncsIdx, int delta) {
        double[][] dm = {PSCCH_DMRS[ncsIdx], PSCCH_DMRS[ncsIdx], PSCCH_DMRS[ncsIdx], PSCCH_DMRS[ncsIdx]};
        for (int alias : new int[]{0, 1, -1}) {
            double[][] zs = equalize(sf, 12 * prb - 600, 24, dm, delta, alias);
            if (zs == null) return null;
            double[] llr = demod(zs, 24, 2);
            descramble(llr, 510);
            byte[] c = Lte.tbccDecode(Lte.ccRateDematch(Lte.deinterleave(llr, 2, 10), 48));
            if (Lte.crc(c, 0, 48, Lte.CRC16) == 0) {
                Sci r = new Sci();
                r.sf = sf;
                r.sci = java.util.Arrays.copyOf(c, 32);
                r.nIdX = Lte.bitsToInt(c, 32, 16);
                r.prb = prb;
                r.ncs = ncsIdx * 3;
                r.delta = delta;
                r.t0 = sf.t0;
                return r;
            }
        }
        return null;
    }

    /**
     * Both IQ orientations, every whole-symbol alignment whose DMRS score is near the best one
     * (shifts of 3 symbols also correlate), stopping at the first CRC pass. null if none passes.
     */
    static Sci receiveSci(byte[] raw, int fs, int foffHz) {
        for (boolean conj : new boolean[]{false, true}) {
            Subframe sf = new Subframe(raw, fs, foffHz, conj);
            TreeSet<Integer> cand = new TreeSet<>();
            for (int p : sf.occupiedPrbs()) for (int d = -10; d <= 2; d++) if (p + d >= 0 && p + d < NRB - 1) cand.add(p + d);
            if (cand.isEmpty()) for (int p = 0; p < NRB - 1; p++) cand.add(p);
            int[] prbs = cand.stream().mapToInt(Integer::intValue).toArray();
            List<double[]> tops = new ArrayList<>(); // score, prb, ncs, delta, t0
            double smax = 0;
            for (int t0 : sf.alignments()) {
                sf.setT0(t0);
                double[] b = findPscch(sf, prbs);
                if (b[1] < 0) continue;
                tops.add(new double[]{b[0], b[1], b[2], b[3], t0});
                smax = Math.max(smax, b[0]);
            }
            tops.sort((p, q) -> Double.compare(q[0], p[0]));
            for (double[] t : tops) {
                if (t[0] < 0.3 * smax) break;
                sf.setT0((int) t[4]);
                Sci r = decodePscch(sf, (int) t[1], (int) t[2], (int) t[3]);
                if (r != null) { r.score = t[0]; return r; }
            }
        }
        return null;
    }

    // ── PSSCH ────────────────────────────────────────────────────────────────

    /** 36.213 14.1.1.4C: RIV -> {start sub-channel, length}, or null. */
    static int[] rivDecode(int riv) {
        int n = NSUB;
        for (int L = 1; L <= n; L++)
            for (int s = 0; s <= n - L; s++) {
                int r = (L - 1) <= n / 2 ? n * (L - 1) + s : n * (n - L + 1) + n - 1 - s;
                if (r == riv) return new int[]{s, L};
            }
        return null;
    }

    private static boolean validDft(int n) {
        for (int p : new int[]{2, 3, 5}) while (n % p == 0) n /= p;
        return n == 1;
    }

    /** SCI format 1 fields for 10 sub-channels: priority, reservation, freqRes, timeGap, mcs, retx. */
    static int[] sciFields(byte[] s) {
        return new int[]{Lte.bitsToInt(s, 0, 3), Lte.bitsToInt(s, 3, 4), Lte.bitsToInt(s, 7, 6),
                Lte.bitsToInt(s, 13, 4), Lte.bitsToInt(s, 17, 5), Lte.bitsToInt(s, 22, 1)};
    }

    static double[][] psschDmrs(int nx, int nssf, int msc, boolean relative) {
        int fss = (nx / 16) % 30, ncs = (nx / 2) % 8;
        int[] occ = nx % 2 == 1 ? new int[]{1, -1, 1, -1} : new int[]{1, 1, 1, 1};
        int[] ns = new int[4];
        for (int m = 0; m < 4; m++) ns[m] = relative ? m : 4 * nssf + m;
        int[] fgh = Lte.groupHopFgh(nx, ns);
        double[][] d = new double[4][];
        for (int i = 0; i < 4; i++) {
            d[i] = Lte.dmrs((fgh[i] + fss) % 30, msc, ncs);
            if (occ[i] < 0) for (int k = 0; k < d[i].length; k++) d[i][k] = -d[i][k];
        }
        return d;
    }

    /** Transport block bytes for a decoded SCI (sf at its alignment), or null. */
    static byte[] decodePssch(Sci r) {
        Subframe sf = r.sf;
        sf.setT0(r.t0);
        int[] f = sciFields(r.sci);
        int[] sl = rivDecode(f[2]);
        if (sl == null) return null;
        int m = r.prb / SUBSIZE, p0 = SUBSIZE * m + 2, nprb = SUBSIZE * sl[1] - 2; // adjacent PSCCH: beta = 2
        while (nprb > 0 && !validDft(nprb)) nprb--;
        if (nprb <= 0) return null;
        int msc = 12 * nprb, kch0 = 12 * p0 - 600, qm, A;
        try {
            qm = Turbo.mcsToQmItbs(f[4])[0];
            A = Turbo.tbs(f[4], nprb);
        } catch (IllegalArgumentException e) {
            return null; // reserved MCS or an allocation outside the table: not a decodable SCI
        }
        int nx = r.nIdX, delta = r.delta;
        // nssf (and the ns convention) by differential DMRS correlation, insensitive to timing slope
        double best = 0;
        int bestNssf = 0;
        boolean bestRel = false;
        double[][] ys = new double[4][];
        for (int i = 0; i < 4; i++) ys[i] = sf.sub(DMRS_SYMS[i], kch0, msc, delta);
        for (int pass = 0; pass < 11; pass++) {
            boolean rel = pass == 10;
            double[][] d = psschDmrs(nx, rel ? 0 : pass, msc, rel);
            double score = 0;
            int got = 0;
            for (int i = 0; i < 4; i++) {
                double[] y = ys[i];
                if (y == null) continue;
                double pr0r = 0, pr0i = 0, re = 0, im = 0, e = 0;
                for (int k = 0; k < msc; k++) {
                    double pr = y[2 * k] * d[i][2 * k] + y[2 * k + 1] * d[i][2 * k + 1];
                    double pi = y[2 * k + 1] * d[i][2 * k] - y[2 * k] * d[i][2 * k + 1];
                    if (k > 0) { re += pr0r * pr + pr0i * pi; im += pr0r * pi - pr0i * pr; }
                    pr0r = pr; pr0i = pi;
                    e += y[2 * k] * y[2 * k] + y[2 * k + 1] * y[2 * k + 1];
                }
                score += Math.hypot(re, im) / (e + 1e-12);
                got++;
            }
            if (got == 0) return null;
            score /= got;
            if (score > best) { best = score; bestNssf = rel ? 0 : pass; bestRel = rel; }
        }
        double[][] dm = psschDmrs(nx, bestNssf, msc, bestRel);
        int G = msc * 10 * qm;
        int[] rvs = f[5] == 0 ? new int[]{0, 2} : new int[]{2, 0};
        for (int alias : new int[]{0, 1, -1}) {
            double[][] zs = equalize(sf, kch0, msc, dm, delta, alias);
            if (zs == null) return null;
            double[] llr = demod(zs, msc, qm);
            for (int nssf = bestRel ? 0 : bestNssf; nssf <= (bestRel ? 9 : bestNssf); nssf++) { // scrambling needs nssf
                double[] l2 = llr.clone();
                descramble(l2, (long) nx * (1 << 14) + nssf * (1 << 9) + 510);
                l2 = Lte.deinterleave(l2, qm, 10);
                for (int rv : rvs) {
                    byte[] bits = Turbo.decodeTb(l2, A, qm, rv, 8);
                    if (bits != null) {
                        byte[] tb = new byte[A / 8];
                        for (int i = 0; i < A; i++) tb[i / 8] |= (byte) (bits[i] << (7 - i % 8));
                        return tb;
                    }
                }
            }
        }
        return null;
    }

    /** One capture -> transport block bytes, or null. */
    static byte[] decode(byte[] raw, int fs, int foffHz) {
        Sci r = receiveSci(raw, fs, foffHz);
        return r == null ? null : decodePssch(r);
    }
}
