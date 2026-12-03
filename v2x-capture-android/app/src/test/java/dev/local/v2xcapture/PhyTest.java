package dev.local.v2xcapture;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;

import java.io.BufferedReader;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import org.junit.Assume;
import org.junit.Test;

public class PhyTest {
    @Test
    public void tbccChainRoundTrip() {
        Random rng = new Random(1);
        byte[] c = new byte[48];
        for (int i = 0; i < 32; i++) c[i] = (byte) rng.nextInt(2);
        int p = Lte.crc(c, 0, 32, Lte.CRC16);
        for (int i = 0; i < 16; i++) c[32 + i] = (byte) ((p >> (15 - i)) & 1);
        byte[] h = Lte.interleave(Lte.ccRateMatch(Lte.tbccEncode(c), 480), 2, 10);
        byte[] scr = Lte.gold(510, 480);
        double[] llr = new double[480];
        for (int i = 0; i < 432; i++) llr[i] = (h[i] ^ scr[i]) == 0 ? 4 : -4; // last column not transmitted
        Phy.descramble(llr, 510);
        byte[] out = Lte.tbccDecode(Lte.ccRateDematch(Lte.deinterleave(llr, 2, 10), 48));
        assertArrayEquals(c, out);
        assertEquals(0, Lte.crc(out, 0, 48, Lte.CRC16));
    }

    @Test
    public void turboRoundTrip() {
        Random rng = new Random(2);
        int[][] cases = {{Turbo.tbs(5, 18), 18 * 12 * 10 * 2, 2, 0}, {Turbo.tbs(5, 18), 18 * 12 * 10 * 2, 2, 2},
                {Turbo.tbs(16, 48), 48 * 12 * 10 * 4, 4, 0}}; // the last one has two code blocks
        for (int[] cs : cases) {
            byte[] a = new byte[cs[0]];
            for (int i = 0; i < a.length; i++) a[i] = (byte) rng.nextInt(2);
            byte[] e = Turbo.encodeTb(a, cs[1], cs[2], cs[3]);
            double[] llr = new double[e.length];
            for (int i = 0; i < e.length; i++) llr[i] = (1 - 2 * e[i]) * 2 + rng.nextGaussian() * 0.7;
            for (int i = e.length - e.length / 10; i < e.length; i++) llr[i] = 0;
            byte[] b = Turbo.decodeTb(llr, cs[0], cs[2], cs[3], 8);
            assertNotNull("TB A=" + cs[0] + " rv=" + cs[3], b);
            assertArrayEquals(a, b);
        }
    }

    private static List<ItsqParser.Record> records(byte[] bytes) {
        return new ItsqParser().feed(bytes);
    }

    static String hex(byte[] b) {
        StringBuilder sb = new StringBuilder();
        for (byte x : b) sb.append(String.format("%02x", x & 0xff));
        return sb.toString();
    }

    /** Real captures (UDOT RSUs and the MK6) decode to the same transport blocks as the Python decoder. */
    @Test
    public void decodesRealCapturesLikeThePythonDecoder() throws Exception {
        byte[] raw;
        try (InputStream in = getClass().getResourceAsStream("/phy_records.bin")) { raw = in.readAllBytes(); }
        List<String[]> exp = new ArrayList<>();
        try (BufferedReader r = new BufferedReader(new InputStreamReader(getClass().getResourceAsStream("/phy_expected.csv"), StandardCharsets.UTF_8))) {
            for (String l; (l = r.readLine()) != null; ) exp.add(l.split(","));
        }
        List<ItsqParser.Record> recs = records(raw);
        assertEquals(exp.size(), recs.size());
        int ok = 0, want = 0;
        long t0 = System.nanoTime();
        for (int i = 0; i < recs.size(); i++) {
            ItsqParser.Record rec = recs.get(i);
            byte[] tb = Phy.decode(rec.iq, (int) rec.sampleRate, rec.foffHz);
            String e = exp.get(i)[2];
            if (!e.equals("-")) {
                want++;
                assertNotNull("seq " + rec.seq + " should decode", tb);
                assertEquals("seq " + rec.seq, e, hex(tb));
                ok++;
            } else if (tb != null) {
                System.out.println("seq " + rec.seq + " decoded here but not in Python: " + hex(tb).substring(0, 16) + "…");
            }
        }
        System.out.printf("PhyTest: %d/%d expected TBs decoded identically, %.0f ms per capture%n",
                ok, want, (System.nanoTime() - t0) / 1e6 / recs.size());
    }

    /** A whole recorded raw.bin named by BENCH (skipped otherwise): decode rate and speed; the 2026-12-02 drive gave 145/364. */
    @Test
    public void benchmarkDriveFile() throws Exception {
        String bench = System.getenv("BENCH");
        Assume.assumeTrue(bench != null && Files.exists(Path.of(bench)));
        Path p = Path.of(bench);
        List<ItsqParser.Record> recs = records(Files.readAllBytes(p));
        int ok = 0;
        long t0 = System.nanoTime(), worst = 0;
        for (ItsqParser.Record rec : recs) {
            long t = System.nanoTime();
            if (Phy.decode(rec.iq, (int) rec.sampleRate, rec.foffHz) != null) ok++;
            worst = Math.max(worst, System.nanoTime() - t);
        }
        System.out.printf("benchmark: %d/%d captures decoded (Python: 144/364), %.0f ms mean, %.0f ms worst%n",
                ok, recs.size(), (System.nanoTime() - t0) / 1e6 / recs.size(), worst / 1e6);
    }
}
