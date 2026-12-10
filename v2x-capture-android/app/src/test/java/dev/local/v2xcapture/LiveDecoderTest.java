package dev.local.v2xcapture;

import static org.junit.Assert.assertTrue;

import java.io.File;
import java.io.InputStream;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import org.json.JSONObject;
import org.junit.Assume;
import org.junit.Test;

public class LiveDecoderTest {
    /** Real captures fed as the recording does come out as SPaT for the drive view. */
    @Test
    public void capturesBecomeSpat() throws Exception {
        Assume.assumeTrue(RustDecoder.AVAILABLE); // needs cv2x-rs/jni built for this host
        byte[] raw;
        try (InputStream in = getClass().getResourceAsStream("/phy_records.bin")) { raw = in.readAllBytes(); }
        List<JSONObject> got = new CopyOnWriteArrayList<>();
        File maps = File.createTempFile("maps", ".json");
        Object view = new Object(), oldView = new Object();
        LiveDecoder.start(view, maps, got::add);
        LiveDecoder.stop(oldView); // an older drive view closing late must not stop this one
        for (ItsqParser.Record r : new ItsqParser().feed(raw)) { LiveDecoder.offer(r); Thread.sleep(40); } // ~real pace
        long until = System.currentTimeMillis() + 20000;
        while (System.currentTimeMillis() < until && LiveDecoder.decoded.get() < 8) Thread.sleep(50);
        Thread.sleep(200);
        LiveDecoder.stop(view);
        long spat = got.stream().filter(o -> o.has("spat")).count();
        System.out.printf("LiveDecoderTest: %d captures, %d decoded, %d skipped, %d SPaT out%n",
                LiveDecoder.captures.get(), LiveDecoder.decoded.get(), LiveDecoder.dropped.get(), spat);
        assertTrue(spat >= 7); // 8 RSU SPaT captures in the fixture, one may be dropped if the pool is behind
    }

    @Test
    public void cs16BurstBecomesSpat() throws Exception {
        Assume.assumeTrue(RustDecoder.AVAILABLE); // needs cv2x-rs/jni built for this host
        byte[] cs16;
        try (InputStream in = getClass().getResourceAsStream("/mt7921_burst_20m.cs16")) { cs16 = in.readAllBytes(); }
        List<JSONObject> got = new CopyOnWriteArrayList<>();
        File maps = File.createTempFile("maps", ".json");
        Object view = new Object();
        LiveDecoder.start(view, maps, got::add);
        LiveDecoder.offerCs16(cs16, 20_000_000, 123_456L);
        long until = System.currentTimeMillis() + 10000;
        while (System.currentTimeMillis() < until && got.stream().noneMatch(o -> o.has("spat"))) {
            Thread.sleep(25);
        }
        LiveDecoder.stop(view);
        assertTrue("expected SPAT:6436 in " + got,
                got.stream().anyMatch(o -> o.has("spat") && o.optJSONObject("spat") != null
                        && o.optJSONObject("spat").optInt("id") == 6436));
    }
}
