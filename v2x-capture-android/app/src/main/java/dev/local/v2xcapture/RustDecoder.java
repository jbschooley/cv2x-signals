package dev.local.v2xcapture;

/** The shared Rust decoder (cv2x-rs/jni, libcv2x_jni.so). */
final class RustDecoder {
    static final boolean AVAILABLE;

    static {
        boolean ok;
        try {
            System.loadLibrary("cv2x_jni");
            ok = true;
        } catch (UnsatisfiedLinkError e) { // e.g. an unsupported ABI: LiveDecoder falls back to the Java decoder
            ok = false;
        }
        AVAILABLE = ok;
    }

    private RustDecoder() { }

    /**
     * One capture's samples -> null when no transport block decodes, else a JSON array (empty when the
     * block isn't SPaT/MAP) of {"map":...} / {"spat":...} objects in the app's format.
     */
    static native String decode(byte[] iq, int sampleRate, int foffHz, int year);
}
