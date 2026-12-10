package dev.local.v2xcapture;

/** The shared Rust decoder (cv2x-rs/jni, libcv2x_jni.so). */
final class RustDecoder {
    static final boolean AVAILABLE;

    static {
        boolean ok;
        try {
            System.loadLibrary("cv2x_jni");
            ok = true;
        } catch (UnsatisfiedLinkError e) { // e.g. an unsupported ABI: the phone then decodes nothing
            ok = false;
        }
        AVAILABLE = ok;
    }

    private RustDecoder() { }

    /**
     * One capture's samples -> null when no transport block decodes, else a JSON array (empty when the
     * block isn't SPaT/MAP) of {"map":...} / {"spat":...} objects in the app's format. uptimeUs: the record's
     * capture time (ITSQ header), so a transmission that fails alone can be combined with its retransmission.
     * gapFree: a V2XC window, searched only where its subframe starts (Record.gapFree).
     */
    static native String decode(byte[] iq, int sampleRate, int foffHz, int year, long uptimeUs, boolean gapFree);

    /**
     * One cs16 IQ burst -> null when zero transport blocks decode, else a JSON array of {"map":...} / {"spat":...}
     * objects in the app's format.
     */
    static native String decodeCs16(byte[] cs16, int sampleRate, int year, long uptimeUs);
}
