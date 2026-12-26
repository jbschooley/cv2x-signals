package dev.local.v2xcapture;

import org.junit.Test;
import static org.junit.Assert.*;

public class CaptureGuardrailsTest {
    @Test
    public void decodedOnlyAndOffNeverAllowRawWrites() {
        CaptureGuardrails dec = new CaptureGuardrails(CaptureGuardrails.RecordingMode.DECODED_ONLY, 0);
        assertTrue(dec.savesDecodedLogs());
        assertFalse(dec.savesRawIq());
        assertFalse(dec.allowRawWrite(1_000, 256_000));

        CaptureGuardrails off = new CaptureGuardrails(CaptureGuardrails.RecordingMode.OFF, 0);
        assertFalse(off.savesDecodedLogs());
        assertFalse(off.savesRawIq());
        assertFalse(off.allowRawWrite(1_000, 256_000));
    }

    @Test
    public void rawIqAutoPausesWhenParkedAndResumesWhenDriving() {
        long cap = 10_000_000L;
        long pauseMs = 300_000L; // 5 min
        CaptureGuardrails g = new CaptureGuardrails(CaptureGuardrails.RecordingMode.RAW_IQ, 0, cap, pauseMs);

        // Allowed initially even before moving
        assertTrue(g.allowRawWrite(60_000, 256_000));
        g.recordRawBytes(256_000);

        // Moving keeps timer fresh
        g.onLocation(12.0f, true, 240_000);
        assertTrue(g.allowRawWrite(500_000, 256_000));

        // Stopped for >= 5 minutes -> pauses raw IQ writes
        g.onLocation(0.0f, true, 540_000);
        assertTrue(g.isParkedPaused(540_000));
        assertFalse(g.allowRawWrite(540_000, 256_000));
        assertEquals(1, g.getParkedSkipped());

        // Small GPS jitter (< 2 m/s) while paused must NOT resume
        g.onLocation(1.4f, true, 545_000);
        assertFalse(g.allowRawWrite(545_000, 256_000));

        // Actual driving (>= 2 m/s) resumes immediately
        g.onLocation(4.5f, true, 550_000);
        assertFalse(g.isParkedPaused(550_000));
        assertTrue(g.allowRawWrite(550_000, 256_000));
    }

    @Test
    public void rawIqEnforcesHardSizeCap() {
        long cap = 512_000L;
        CaptureGuardrails g = new CaptureGuardrails(CaptureGuardrails.RecordingMode.RAW_IQ, 0, cap, 300_000L);

        assertTrue(g.allowRawWrite(1_000, 256_000));
        g.recordRawBytes(256_000);
        assertTrue(g.allowRawWrite(2_000, 256_000));
        g.recordRawBytes(256_000);
        assertTrue(g.isCapReached());

        // Next burst blocked even while moving
        g.onLocation(20.0f, true, 3_000);
        assertFalse(g.allowRawWrite(3_000, 256_000));
        assertEquals(1, g.getCapSkipped());
        assertTrue(g.statusSummary(3_000).contains("CAP REACHED"));
    }

    @Test
    public void parseDefaultsToDecodedOnly() {
        assertEquals(CaptureGuardrails.RecordingMode.DECODED_ONLY, CaptureGuardrails.RecordingMode.parse(null));
        assertEquals(CaptureGuardrails.RecordingMode.DECODED_ONLY, CaptureGuardrails.RecordingMode.parse("BOGUS"));
        assertEquals(CaptureGuardrails.RecordingMode.RAW_IQ, CaptureGuardrails.RecordingMode.parse("RAW_IQ"));
        assertEquals(CaptureGuardrails.RecordingMode.OFF, CaptureGuardrails.RecordingMode.parse("OFF"));
    }
}
