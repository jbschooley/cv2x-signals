package dev.local.v2xcapture;

/**
 * Tracks a strictly monotonic real-time sample index for mt7921.cs16.windows.csv from the
 * MT7921 firmware's 32-bit microsecond trigger timestamp (wrapping at ~71.6 min) while bridging
 * mid-session USB reconnects with the host monotonic clock.
 */
final class Mt7921Timeline {
    private static final long MAX_MCU_DELTA_US = 300_000_000L; // 5 min sanity bound

    private boolean initialized;
    private boolean reconnected;
    private long lastTriggerUs32;
    private long lastMonoNs;
    private long unwrappedUs;
    private long lastSample;

    synchronized void onReconnect() {
        if (initialized) reconnected = true;
    }

    synchronized long nextSampleIndex(long triggerUs, int rate, long monoNs) {
        long trig32 = triggerUs & 0xFFFF_FFFFL;
        if (!initialized) {
            initialized = true;
            reconnected = false;
            lastTriggerUs32 = trig32;
            lastMonoNs = monoNs;
            unwrappedUs = 0L;
            lastSample = 0L;
            return 0L;
        }
        long dtUs;
        if (reconnected) {
            dtUs = Math.max(1L, (monoNs - lastMonoNs) / 1000L);
            reconnected = false;
        } else {
            long mcuDt = (trig32 - lastTriggerUs32) & 0xFFFF_FFFFL;
            if (mcuDt > 0L && mcuDt <= MAX_MCU_DELTA_US) {
                dtUs = mcuDt;
            } else {
                dtUs = Math.max(1L, (monoNs - lastMonoNs) / 1000L);
            }
        }
        unwrappedUs += dtUs;
        lastTriggerUs32 = trig32;
        lastMonoNs = monoNs;
        long sample = Math.round(unwrappedUs * (rate / 1_000_000.0));
        if (sample <= lastSample) sample = lastSample + 1L;
        lastSample = sample;
        return sample;
    }
}
