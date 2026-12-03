package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;

import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import org.junit.Test;

public class SpatReplayTest {
    @Test
    public void countsDownFromMinEndTime() throws Exception {
        String csv = "t_ms,intersection,now_tenths,groups\n"
                + "1000,6313,0,2:G:500:500|4:R:570:737\n"
                + "2000,6313,10,2:G:500:500|4:R:570:737\n";
        SpatReplay r = new SpatReplay(new ByteArrayInputStream(csv.getBytes(StandardCharsets.UTF_8)));
        r.advanceTo(1000);
        SpatReplay.Group g2 = r.state.get(6313).get(2);
        assertEquals('G', g2.state);
        assertEquals(50.0, SpatReplay.secondsLeft(g2, 1000), 1e-9);
        assertEquals(47.5, SpatReplay.secondsLeft(g2, 3500), 1e-9); // interpolates between messages
        r.advanceTo(2000);
        assertEquals(49.0, SpatReplay.secondsLeft(r.state.get(6313).get(2), 2000), 1e-9);
        assertEquals(56.0, SpatReplay.secondsLeft(r.state.get(6313).get(4), 2000), 1e-9);
    }

    @Test
    public void wrapsAtTheHourAndHandlesUnknown() {
        SpatReplay.Group g = new SpatReplay.Group();
        g.nowTenths = 35950; g.rowTimeMs = 0; g.minEnd = 50; // 10 s later, past the top of the hour
        assertEquals(10.0, SpatReplay.secondsLeft(g, 0), 1e-9);
        g.minEnd = 36000; // "unknown" in J2735
        assertEquals(-1.0, SpatReplay.secondsLeft(g, 0), 1e-9);
        g.minEnd = 35000; // already passed
        assertEquals(0.0, SpatReplay.secondsLeft(g, 0), 1e-9);
    }
}
