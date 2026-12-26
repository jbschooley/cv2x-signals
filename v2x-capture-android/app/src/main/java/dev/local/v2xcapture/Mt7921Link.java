package dev.local.v2xcapture;

import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.util.Log;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * Runs an on-chip gated MT7921/MT7961 SDR stick on its own thread via Android USB Host + birriasdr_jni:
 * finds the ff/ff/ff bulk interface, passes the claimed USB fd to nativeOpen, streams gated I/Q bursts
 * at 5915 MHz, and closes cleanly on requestStop() or detach().
 */
final class Mt7921Link extends Thread implements ReceiverLink {
    private static final String TAG = "Mt7921Link";
    private static final long FREQ_HZ = 5915_000_000L;

    enum Preset {
        GATE1_40M("MT7921: 40M Gate1 (Recommended)", 40_000_000, 1, 20, 0),
        GATE3_40M("MT7921: 40M Gate3 cs8 (Half USB BW)", 40_000_000, 3, 20, 0),
        GATE1_40M_CP24("MT7921: 40M Gate1 + CP24 (Wi-Fi reject)", 40_000_000, 1, 20, 24),
        GATE2_CP28("MT7921: 20M Gate2 + CP28", 20_000_000, 2, 20, 28),
        GATE3_CP28("MT7921: 20M Gate3 cs8 + CP28 (Min BW)", 20_000_000, 3, 20, 28);

        final String label;
        final int rate;
        final int gateMode;
        final int threshQ4;
        final int cpThreshQ8;

        Preset(String label, int rate, int gateMode, int threshQ4, int cpThreshQ8) {
            this.label = label;
            this.rate = rate;
            this.gateMode = gateMode;
            this.threshQ4 = threshQ4;
            this.cpThreshQ8 = cpThreshQ8;
        }

        @Override
        public String toString() {
            return label;
        }
    }

    /** Detects a wedged RF front-end (sustained deaf noise floor with zero bursts) and triggers a USB reset. */
    static final class FloorWatchdog {
        static final long ABNORMAL_FLOOR = 25_000L;
        static final long MIN_CHUNKS_SCANNED = 20_000L;
        static final int CONSECUTIVE_REQUIRED = 3;
        private int badStreak;
        private boolean tripped;

        boolean observe(long burstsSent, long chunksScanned, long noiseFloor) {
            if (tripped) return false;
            if (burstsSent == 0 && chunksScanned >= MIN_CHUNKS_SCANNED && noiseFloor > ABNORMAL_FLOOR) {
                if (++badStreak >= CONSECUTIVE_REQUIRED) {
                    tripped = true;
                    return true;
                }
            } else {
                badStreak = 0;
            }
            return false;
        }
    }

    interface Sink {
        void onMt7921Burst(byte[] cs16, int samples, int rate, int burstId, long triggerUs,
                           long winEnergy, long noiseFloor, int flags, int cpScoreQ8, int cs8Shift);

        void onStats(String line);

        void onState(String state);

        default void onMt7921NeedsReset(boolean watchdog) {}

        void onEnd();
    }

    private final UsbManager mgr;
    private final UsbDevice device;
    private final Sink sink;
    private final Preset preset;
    private final boolean forceUsbReset;
    private final FloorWatchdog watchdog = new FloorWatchdog();
    private final Object handleLock = new Object();
    private long handle;
    private volatile boolean stopRequested, detached, watchdogTripped;

    Mt7921Link(UsbManager mgr, UsbDevice device, Sink sink, Preset preset) {
        this(mgr, device, sink, preset, false);
    }

    Mt7921Link(UsbManager mgr, UsbDevice device, Sink sink, Preset preset, boolean forceUsbReset) {
        super("mt7921-receiver");
        this.mgr = mgr;
        this.device = device;
        this.sink = sink;
        this.preset = preset == null ? Preset.GATE1_40M : preset;
        this.forceUsbReset = forceUsbReset;
    }

    static boolean isReceiver(UsbDevice d) {
        return d != null && ((d.getVendorId() == 0x0e8d && d.getProductId() == 0x7961)
                || (d.getVendorId() == 0x3574 && d.getProductId() == 0x6211));
    }

    @Override
    public UsbDevice getDevice() {
        return device;
    }

    @Override
    public void requestStop() {
        stopRequested = true;
        cancelIfOpen();
    }

    @Override
    public void detach() {
        detached = true;
        stopRequested = true;
        cancelIfOpen();
    }

    private void cancelIfOpen() {
        synchronized (handleLock) {
            if (handle != 0) Mt7921Native.nativeCancel(handle);
        }
    }

    @Override
    public void run() {
        UsbDeviceConnection conn = null;
        UsbInterface iface = null;
        try {
            if (!Mt7921Native.AVAILABLE) {
                sink.onState("birriasdr_jni missing");
                return;
            }
            UsbEndpoint epIn = null, epCmd = null, epDl = null;
            int matches = 0;
            for (int i = 0; i < device.getInterfaceCount(); i++) {
                UsbInterface f = device.getInterface(i);
                if (f.getAlternateSetting() != 0 || f.getInterfaceClass() != 255
                        || f.getInterfaceSubclass() != 255 || f.getInterfaceProtocol() != 255) {
                    continue;
                }
                List<UsbEndpoint> inEps = new ArrayList<>(), outEps = new ArrayList<>();
                for (int e = 0; e < f.getEndpointCount(); e++) {
                    UsbEndpoint ep = f.getEndpoint(e);
                    if (ep.getType() != UsbConstants.USB_ENDPOINT_XFER_BULK) continue;
                    if (ep.getDirection() == UsbConstants.USB_DIR_IN) inEps.add(ep);
                    else outEps.add(ep);
                }
                if (inEps.size() != 2 || outEps.size() != 6) continue;
                matches++;
                iface = f;
                epIn = inEps.get(0);
                epCmd = outEps.get(0);
                epDl = outEps.get(1);
            }
            if (matches != 1 || iface == null || epIn == null || epCmd == null || epDl == null) {
                sink.onState("no MT7921 data interface on this device");
                return;
            }
            boolean highSpeedOnly = epIn.getMaxPacketSize() < 1024;
            conn = mgr.openDevice(device);
            if (conn == null) {
                sink.onState("cannot open USB device (permission?)");
                return;
            }
            if (!conn.claimInterface(iface, true)) {
                sink.onState("cannot claim USB interface");
                return;
            }
            Log.i(TAG, String.format(Locale.US,
                    "opened %04x:%04x iface=%d in=0x%02x cmd=0x%02x dl=0x%02x highSpeedOnly=%s",
                    device.getVendorId(), device.getProductId(), iface.getId(),
                    epIn.getAddress(), epCmd.getAddress(), epDl.getAddress(), highSpeedOnly));
            sink.onState("MT7921 opening (" + (highSpeedOnly ? "USB2" : "USB3") + ")...");

            long h = Mt7921Native.nativeOpen(
                    conn.getFileDescriptor(),
                    device.getVendorId(),
                    device.getProductId(),
                    iface.getId(),
                    epIn.getAddress(),
                    epCmd.getAddress(),
                    epDl.getAddress(),
                    highSpeedOnly);
            if (h == 0) {
                String err = Mt7921Native.nativeLastError();
                sink.onState(err != null && !err.isEmpty() ? err : "MT7921 open failed");
                return;
            }
            synchronized (handleLock) {
                handle = h;
            }
            if (stopRequested) {
                sink.onState(detached ? "detached" : "stopped");
                return;
            }
            if (forceUsbReset) {
                Mt7921Native.nativeRequestUsbReset(h);
            }
            sink.onState("MT7921 active (" + (highSpeedOnly ? "USB2" : "USB3") + ", " + preset.label + ")");
            Mt7921Native.Callback cb = new Mt7921Native.Callback() {
                @Override
                public void onBurst(byte[] cs16, int samples, int burstId, long triggerUs, long winEnergy,
                                    long noiseFloor, int flags, int cpScoreQ8, int cs8Shift) {
                    sink.onMt7921Burst(cs16, samples, preset.rate, burstId, triggerUs, winEnergy,
                            noiseFloor, flags, cpScoreQ8, cs8Shift);
                }

                @Override
                public void onHeartbeat(long burstsSent, long chunksScanned, long noiseFloor, int maxScanUs,
                                        int gateOverruns, long lastDrainUs, long cpRejected, long lastCpUs, long maxCpUs) {
                    sink.onStats(String.format(Locale.US,
                            "bursts=%d;cp_rej=%d;scanned=%d;floor=%d;scan_us=%d;cp_us=%d/%d;drain_us=%d;ovr=%d",
                            burstsSent, cpRejected, chunksScanned, noiseFloor, maxScanUs,
                            lastCpUs, maxCpUs, lastDrainUs, gateOverruns));
                    if (!stopRequested && watchdog.observe(burstsSent, chunksScanned, noiseFloor)) {
                        watchdogTripped = true;
                        Log.w(TAG, String.format(Locale.US,
                                "abnormal sustained noise floor=%d with bursts=0 (scanned=%d); resetting USB",
                                noiseFloor, chunksScanned));
                        sink.onState("MT7921 abnormal floor (" + noiseFloor + "), resetting USB");
                        sink.onMt7921NeedsReset(true);
                        cancelIfOpen();
                    }
                }
            };
            int rc = Mt7921Native.nativeStreamGated(
                    h, FREQ_HZ, preset.rate, 5, 8, 2,
                    preset.gateMode, preset.threshQ4, preset.cpThreshQ8, cb);
            if (watchdogTripped) {
                // state and reset flag already reported above
            } else if (rc != 0 && !stopRequested && !detached) {
                sink.onMt7921NeedsReset(false);
                String detail = Mt7921Native.nativeLastError();
                String err = (detail != null && !detail.isEmpty()) ? detail : Mt7921Native.nativeErrorString(rc);
                sink.onState(err != null && !err.isEmpty() ? err : "MT7921 error " + rc);
            } else {
                sink.onState(detached ? "detached" : "stopped");
            }
        } catch (RuntimeException e) {
            sink.onState("MT7921 error: " + e);
        } finally {
            long h;
            synchronized (handleLock) {
                h = handle;
                handle = 0;
            }
            if (h != 0) {
                String summary = Mt7921Native.nativeClose(h);
                if (summary != null && !summary.isEmpty()) sink.onStats(summary);
            }
            if (conn != null) {
                if (iface != null) conn.releaseInterface(iface);
                conn.close();
            }
            sink.onEnd();
        }
    }
}
