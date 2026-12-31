package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class Mt7921Test {
    @Test
    public void timelineTracksRealTriggerSpacingAnd32BitWrap() {
        Mt7921Timeline tl = new Mt7921Timeline();
        long ns = 1_000_000_000L;
        assertEquals(0L, tl.nextSampleIndex(0xFFFF_FC18L, 40_000_000, ns)); // -1000 us before wrap
        // +100_000 us across 32-bit wrap -> 4_000_000 samples at 40 MS/s
        ns += 100_000_000L;
        assertEquals(4_000_000L, tl.nextSampleIndex(99_000L, 40_000_000, ns));
        // Duplicate triggerUs falls back to >=1 us advance -> strictly monotonic
        assertEquals(4_000_040L, tl.nextSampleIndex(99_000L, 40_000_000, ns));
    }

    @Test
    public void timelineBridgesMidSessionReconnectWithMonoClock() {
        Mt7921Timeline tl = new Mt7921Timeline();
        long ns = 10_000_000_000L;
        assertEquals(0L, tl.nextSampleIndex(500_000L, 40_000_000, ns));
        ns += 50_000_000L; // +50 ms
        assertEquals(2_000_000L, tl.nextSampleIndex(550_000L, 40_000_000, ns));

        // Stick reboots -> MCU triggerUs resets near 0, 2.5 s elapsed on host clock
        tl.onReconnect();
        ns += 2_500_000_000L;
        assertEquals(102_000_000L, tl.nextSampleIndex(12_000L, 40_000_000, ns));
        // Normal MCU delta resumes after reconnect
        ns += 100_000_000L;
        assertEquals(106_000_000L, tl.nextSampleIndex(112_000L, 40_000_000, ns));
    }

    @Test
    public void floorWatchdogRequiresSustainedAbnormalFloorWithZeroBursts() {
        Mt7921Link.FloorWatchdog wd = new Mt7921Link.FloorWatchdog();
        // Normal floors never trip
        for (int i = 0; i < 10; i++) {
            assertFalse(wd.observe(0, 50_000L * (i + 1), 4_300L));
        }
        // Two abnormal heartbeats followed by recovery reset the streak
        assertFalse(wd.observe(0, 30_000L, 77_000L));
        assertFalse(wd.observe(0, 60_000L, 78_000L));
        assertFalse(wd.observe(0, 90_000L, 4_200L));
        // Bursts present -> never trips even if floor momentarily spikes
        assertFalse(wd.observe(5, 120_000L, 80_000L));
        // Three consecutive abnormal heartbeats with 0 bursts -> trips once
        assertFalse(wd.observe(0, 25_000L, 3_445_000L));
        assertFalse(wd.observe(0, 50_000L, 3_450_000L));
        assertTrue(wd.observe(0, 75_000L, 3_460_000L));
        assertFalse(wd.observe(0, 100_000L, 3_460_000L)); // latches once per link
    }

    @Test
    public void defaultPresetIs40mGate1EnergyOnly() {
        assertEquals(Mt7921Link.Preset.GATE1_40M, Mt7921Link.Preset.values()[0]);
        assertEquals(40_000_000, Mt7921Link.Preset.GATE1_40M.rate);
        assertEquals(1, Mt7921Link.Preset.GATE1_40M.gateMode);
        assertEquals(20, Mt7921Link.Preset.GATE1_40M.threshQ4);
        assertEquals(0, Mt7921Link.Preset.GATE1_40M.cpThreshQ8);
        assertEquals(40_000_000, Mt7921Link.Preset.GATE3_40M.rate);
        assertEquals(3, Mt7921Link.Preset.GATE3_40M.gateMode);
        assertEquals(0, Mt7921Link.Preset.GATE3_40M.cpThreshQ8);
        assertEquals(24, Mt7921Link.Preset.GATE1_40M_CP24.cpThreshQ8);
    }

    @Test
    public void usbPermissionDeferredWhileScreenOffAndExpiresAfterTimeout() {
        // Screen off or locked (e.g. cold boot at 4 AM): never fire requestPermission into the void
        assertFalse(V2xService.shouldRequestUsbPermission(false, false, false, 0, false));
        assertFalse(V2xService.shouldRequestUsbPermission(true, true, false, 0, false));
        // Screen awake and unlocked: request immediately
        assertTrue(V2xService.shouldRequestUsbPermission(true, false, false, 0, false));
        // Pending within timeout: do not spam duplicate dialogs
        assertFalse(V2xService.shouldRequestUsbPermission(true, false, true, 10_000L, false));
        // Dropped dialog past timeout: allow retry so cold boot cannot stay wedged all day
        assertTrue(V2xService.shouldRequestUsbPermission(true, false, true, V2xService.USB_PERMISSION_TIMEOUT_MS, false));
        // Explicit deny suppresses retries until next wake/replug
        assertFalse(V2xService.shouldRequestUsbPermission(true, false, false, 60_000L, true));
    }
}
