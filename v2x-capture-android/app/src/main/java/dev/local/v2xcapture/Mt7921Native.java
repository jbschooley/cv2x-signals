package dev.local.v2xcapture;

/** JNI bridge to libbirriasdr_jni.so for on-chip gated MT7921/MT7961 reception over Android USB Host. */
final class Mt7921Native {
    static final boolean AVAILABLE;

    static {
        boolean ok;
        try {
            System.loadLibrary("birriasdr_jni");
            ok = true;
        } catch (UnsatisfiedLinkError e) {
            ok = false;
        }
        AVAILABLE = ok;
    }

    interface Callback {
        void onBurst(byte[] cs16, int samples, int burstId, long triggerUs, long winEnergy,
                     long noiseFloor, int flags, int cpScoreQ8, int cs8Shift);

        void onHeartbeat(long burstsSent, long chunksScanned, long noiseFloor, int maxScanUs,
                         int gateOverruns, long lastDrainUs, long cpRejected, long lastCpUs, long maxCpUs);
    }

    private Mt7921Native() {}

    static native long nativeOpen(int fd, int vid, int pid, int iface, int epIn, int epCmd, int epDl, boolean highSpeedOnly);

    static native String nativeLastError();

    static native int nativeStreamGated(long handle, long freqHz, int rate, int lna, int lpf, int dig,
                                        int gateMode, int threshQ4, int cpThreshQ8, Callback cb);

    static native void nativeRequestUsbReset(long handle);

    static native void nativeCancel(long handle);

    static native String nativeClose(long handle);

    static native String nativeErrorString(int err);
}
