package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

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

    private static SpatReplay live() throws Exception {
        return new SpatReplay(new ByteArrayInputStream("t_ms,intersection,now_tenths,groups\n".getBytes(StandardCharsets.UTF_8)));
    }

    private static DriveLogic.GroupNow at(SpatReplay r, int group, long clockMs) {
        return SpatReplay.now(group, r.state.get(1).get(group), clockMs);
    }

    @Test
    public void fixedTimeGreenTurnsYellowAtMinEnd() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:G:1050:1050|6:g:1050:1053");
        DriveLogic.GroupNow g = at(r, 2, 4900);
        assertEquals('G', g.state);
        assertFalse(g.tentative);
        g = at(r, 2, 5000);
        assertEquals('Y', g.state); // no SPaT since, flipped on time
        assertTrue(g.tentative);
        assertEquals(-1, g.minS, 0); // yellow's length is unknown until a SPaT says
        assertEquals('y', at(r, 6, 5000).state); // permissive, max within 0.5 s of min
    }

    @Test
    public void yellowWithFirmEndTurnsRed() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:Y:1040:1040");
        assertEquals('Y', at(r, 2, 3900).state);
        assertEquals('R', at(r, 2, 4000).state);
        assertTrue(at(r, 2, 4000).tentative);
    }

    @Test
    public void actuatedRangeMayChangeWithoutFlipping() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:G:1050:1200|4:G:1050:");
        DriveLogic.GroupNow g = at(r, 2, 8000); // past minEnd, before maxEnd
        assertEquals('G', g.state);
        assertTrue(g.tentative);
        assertEquals(0, g.minS, 0);
        assertEquals(12, g.maxS, 1e-9);
        assertEquals('G', at(r, 4, 8000).state); // no maxEnd: never flipped
        assertTrue(at(r, 4, 8000).tentative);
        assertEquals('Y', at(r, 2, 20000).state); // maxEnd passed
    }

    @Test
    public void redIsNeverPredictedGreen() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "4:R:1050:1050|5:R:1050:1300");
        assertEquals('R', at(r, 4, 60000).state);
        assertTrue(at(r, 4, 60000).tentative);
        assertEquals('R', at(r, 5, 60000).state);
    }

    @Test
    public void newSpatOverridesPrediction() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:G:1050:1050");
        assertEquals('Y', at(r, 2, 6000).state);
        r.apply(6000, 1, 1060, "2:G:1100:1100"); // extended: still green
        DriveLogic.GroupNow g = at(r, 2, 6000);
        assertEquals('G', g.state);
        assertFalse(g.tentative);
        assertEquals(4, g.minS, 1e-9);
    }

    @Test
    public void predictionWrapsAtTheHour() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 35980, "2:G:10:10"); // ends 3 s later, in the next hour
        assertEquals('G', at(r, 2, 2900).state);
        assertEquals('Y', at(r, 2, 3000).state);
    }

    @Test
    public void unknownTimeMarkNeverPredicts() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:G:36001:36001|3:G::");
        DriveLogic.GroupNow g = at(r, 2, 600000);
        assertEquals('G', g.state);
        assertFalse(g.tentative);
        assertEquals(-1, g.minS, 0);
        assertEquals('G', at(r, 3, 600000).state);
    }

    @Test
    public void learnsYellowLengthFromFirstYellowSpat() throws Exception {
        SpatReplay r = live();
        r.apply(0, 1, 1000, "2:G:1050:1050|4:R:1100:1100");
        assertNull(r.yellowTenths.get("1:2")); // not seen yet: nothing shown
        r.apply(5000, 1, 1050, "2:Y:1090:1090");
        r.apply(6000, 1, 1060, "2:Y:1090:1090"); // same yellow: not re-measured
        assertEquals(40, (int) r.yellowTenths.get("1:2"));
        r.apply(9000, 1, 1090, "2:R:1500:1500");
        r.apply(60000, 1, 1600, "2:Y:1630:1630"); // caught late (3 s): keeps the longest
        assertEquals(40, (int) r.yellowTenths.get("1:2"));
        r.apply(70000, 1, 1700, "2:R:2000:2000");
        r.apply(80000, 1, 35990, "2:Y:35:35"); // across the hour: 4.5 s
        assertEquals(45, (int) r.yellowTenths.get("1:2"));
        r.apply(90000, 1, 100, "2:R:200:200|7:Y:36001:36001|8:y:400:400"); // unknown, and implausible 30 s
        assertNull(r.yellowTenths.get("1:7"));
        assertNull(r.yellowTenths.get("1:8"));

        SpatReplay restarted = live(); // persisted as a string (SharedPreferences)
        restarted.loadYellows(r.yellowsString());
        assertEquals(r.yellowTenths, restarted.yellowTenths);
        restarted.loadYellows(""); // nothing saved yet
        restarted.loadYellows("junk,1:3=x");
        assertEquals(r.yellowTenths, restarted.yellowTenths);
    }
}
