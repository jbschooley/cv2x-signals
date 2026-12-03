package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.junit.Assume;
import org.junit.Test;

public class RustDecoderTest {
    /** The Rust decoder over JNI gives the same messages as the Java decoder on the real fixture captures. */
    @Test
    public void matchesJavaDecoderOnRealCaptures() throws Exception {
        Assume.assumeTrue(RustDecoder.AVAILABLE); // needs cv2x-rs/jni built for this host
        byte[] raw;
        try (InputStream in = getClass().getResourceAsStream("/phy_records.bin")) { raw = in.readAllBytes(); }
        int withMessages = 0;
        for (ItsqParser.Record r : new ItsqParser().feed(raw)) {
            String rust = RustDecoder.decode(r.iq, (int) r.sampleRate, r.foffHz, 2026);
            byte[] tb = Phy.decode(r.iq, (int) r.sampleRate, r.foffHz);
            assertEquals("transport block decoded by one but not the other, seq " + r.seq, tb != null, rust != null);
            if (tb == null) continue;
            List<String> java = new ArrayList<>();
            try { J2735.decode(tb, 2026).forEach(o -> java.add(o.toString())); } catch (J2735.Stop e) { /* not SPaT/MAP */ }
            JSONArray a = new JSONArray(rust);
            assertEquals("message count, seq " + r.seq, java.size(), a.length());
            for (int i = 0; i < a.length(); i++) {
                assertEquals(new org.json.JSONObject(java.get(i)).getJSONObject(a.getJSONObject(i).keys().next()).optInt("id"),
                        a.getJSONObject(i).getJSONObject(a.getJSONObject(i).keys().next()).optInt("id"));
            }
            if (a.length() > 0) withMessages++;
        }
        assertTrue(withMessages >= 7);
    }
}
