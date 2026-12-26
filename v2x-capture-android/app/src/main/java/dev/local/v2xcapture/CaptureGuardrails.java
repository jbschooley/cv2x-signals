package dev.local.v2xcapture;

import java.util.Locale;

/**
 * Storage-wear protection and recording modes for V2xService:
 * - DECODED_ONLY: logs only tiny decoded SPaT/MAP/GPS/stats CSVs (~200 KB/hr, zero raw IQ).
 * - OFF: RAM-only live decoding (zero capture files written).
 * - RAW_IQ: saves raw IQ debug captures with two safety guardrails:
 *     1. Auto-pauses raw IQ writes after 5 minutes parked (< 1.0 m/s or no movement), resuming
 *        automatically once moving (>= 2.0 m/s).
 *     2. Hard 2 GB per-session cap on raw IQ bytes (live decoding and decoded logs continue).
 */
final class CaptureGuardrails {
    enum RecordingMode {
        DECODED_ONLY("Log decoded messages only (~200 KB/hr, recommended)"),
        OFF("Off (RAM only — 0 disk writes)"),
        RAW_IQ("Raw IQ debug (2 GB cap, auto-pause parked)");

        final String label;

        RecordingMode(String label) {
            this.label = label;
        }

        @Override
        public String toString() {
            return label;
        }

        static RecordingMode parse(String name) {
            if (name != null) {
                try { return valueOf(name); } catch (IllegalArgumentException ignored) { }
            }
            return DECODED_ONLY;
        }
    }

    static final long RAW_CAP_BYTES = 2L * 1024L * 1024L * 1024L; // 2 GiB
    static final long PARKED_PAUSE_MS = 5L * 60L * 1000L;         // 5 minutes
    static final float PARKED_SPEED_MPS = 1.0f;                   // ~2.2 mph
    static final float RESUME_SPEED_MPS = 2.0f;                   // ~4.5 mph

    final RecordingMode mode;
    final long rawCapBytes;
    final long parkedPauseMs;

    private long rawBytesWritten;
    private long lastMovingMs;
    private boolean parkedPaused;
    private boolean capReached;
    private long parkedSkipped;
    private long capSkipped;

    CaptureGuardrails(RecordingMode mode, long startMs) {
        this(mode, startMs, RAW_CAP_BYTES, PARKED_PAUSE_MS);
    }

    CaptureGuardrails(RecordingMode mode, long startMs, long rawCapBytes, long parkedPauseMs) {
        this.mode = mode == null ? RecordingMode.DECODED_ONLY : mode;
        this.rawCapBytes = rawCapBytes;
        this.parkedPauseMs = parkedPauseMs;
        this.lastMovingMs = startMs;
    }

    boolean savesDecodedLogs() {
        return mode == RecordingMode.DECODED_ONLY || mode == RecordingMode.RAW_IQ;
    }

    boolean savesRawIq() {
        return mode == RecordingMode.RAW_IQ;
    }

    synchronized void onLocation(float speedMps, boolean hasSpeed, long nowMs) {
        if (hasSpeed && (speedMps >= RESUME_SPEED_MPS || (!parkedPaused && speedMps >= PARKED_SPEED_MPS))) {
            lastMovingMs = nowMs;
            parkedPaused = false;
        } else if (nowMs - lastMovingMs >= parkedPauseMs) {
            parkedPaused = true;
        }
    }

    synchronized boolean allowRawWrite(long nowMs, long nextBytes) {
        if (mode != RecordingMode.RAW_IQ) return false;
        if (capReached || rawBytesWritten + Math.max(0, nextBytes) > rawCapBytes) {
            capReached = true;
            capSkipped++;
            return false;
        }
        if (nowMs - lastMovingMs >= parkedPauseMs) {
            parkedPaused = true;
            parkedSkipped++;
            return false;
        }
        return true;
    }

    synchronized void recordRawBytes(long bytes) {
        rawBytesWritten += Math.max(0, bytes);
        if (rawBytesWritten >= rawCapBytes) {
            capReached = true;
        }
    }

    synchronized long getRawBytesWritten() {
        return rawBytesWritten;
    }

    synchronized boolean isParkedPaused(long nowMs) {
        return mode == RecordingMode.RAW_IQ && (parkedPaused || nowMs - lastMovingMs >= parkedPauseMs);
    }

    synchronized boolean isCapReached() {
        return mode == RecordingMode.RAW_IQ && capReached;
    }

    synchronized long getParkedSkipped() {
        return parkedSkipped;
    }

    synchronized long getCapSkipped() {
        return capSkipped;
    }

    synchronized String statusSummary(long nowMs) {
        switch (mode) {
            case OFF:
                return "off (RAM only — 0 disk writes)";
            case DECODED_ONLY:
                return "decoded messages only (~200 KB/hr, no raw IQ)";
            case RAW_IQ:
            default:
                double mb = rawBytesWritten / (1024.0 * 1024.0);
                double capMb = rawCapBytes / (1024.0 * 1024.0);
                if (capReached) {
                    return String.format(Locale.US, "raw IQ CAP REACHED (%.0f / %.0f MB) — live decode continues", mb, capMb);
                }
                if (parkedPaused || nowMs - lastMovingMs >= parkedPauseMs) {
                    return String.format(Locale.US, "raw IQ PAUSED (parked >5m; %.1f MB saved, resumes on drive)", mb);
                }
                return String.format(Locale.US, "raw IQ active (%.1f / %.0f MB)", mb, capMb);
        }
    }
}
