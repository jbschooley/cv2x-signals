package dev.local.v2xcapture;

import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Runs an ESPsoup receiver (ESP32-C5 native USB Serial/JTAG, CDC-ACM) on its own thread with the
 * built-in USB host API: sends "V2XRX" until ITSQ records flow, hands every byte read to the sink,
 * and on stop() sends "STOP" and waits up to 4 s for the board's "END V2XRX ..." counters line.
 * Same host logic as esp32-capture/capture.py --espsoup.
 */
final class UsbLink extends Thread {
    private static final String TAG = "UsbLink";
    static final int VID = 0x303A, PID = 0x1001; // Espressif USB Serial/JTAG

    interface Sink {
        /** Raw stream bytes; returns how many complete ITSQ records they finished. */
        int onData(byte[] chunk);
        void onStats(String line);
        void onState(String state);
        /** The link is done (stopped or detached): close files. */
        void onEnd();
    }

    private final UsbManager mgr;
    final UsbDevice device;
    private final Sink sink;
    private volatile boolean stopRequested, detached;

    /** Capture options appended to "V2XRX", or whole commands starting "V2X"; with more than one, the link rotates
     * through them every ROTATE_MS. */
    private final String[] modes;
    static final long ROTATE_MS = 30_000;
    /** Test rotation for drives: the snapshot capture (V2XRX D1) against the gap-free one (V2XC, cv2x_cont.h). */
    static final String[] TEST_MODES = {"V2XRX D1", "V2XC"};

    UsbLink(UsbManager mgr, UsbDevice device, Sink sink, String[] modes) {
        super("usb-receiver");
        this.mgr = mgr;
        this.device = device;
        this.sink = sink;
        this.modes = modes.length == 0 ? new String[]{""} : modes;
    }

    private String startCommand(int mode) {
        String m = modes[mode % modes.length];
        return m.isEmpty() ? "V2XRX\n" : m.startsWith("V2X") ? m + "\n" : "V2XRX " + m + "\n";
    }

    static boolean isReceiver(UsbDevice d) { return d != null && d.getVendorId() == VID && d.getProductId() == PID; }

    /** Send STOP, record the END line, then close (all on the link thread). */
    void requestStop() { stopRequested = true; }

    /** The board is gone: close at once, nothing to send. */
    void detach() { detached = true; }

    @Override
    public void run() {
        UsbDeviceConnection conn = null;
        UsbInterface data = null, commIf = null;
        try {
            int comm = -1;
            UsbEndpoint in = null, out = null;
            for (int i = 0; i < device.getInterfaceCount(); i++) {
                UsbInterface f = device.getInterface(i);
                if (f.getInterfaceClass() == UsbConstants.USB_CLASS_COMM && comm < 0) { comm = f.getId(); commIf = f; }
                if (f.getInterfaceClass() != UsbConstants.USB_CLASS_CDC_DATA || data != null) continue;
                for (int e = 0; e < f.getEndpointCount(); e++) {
                    UsbEndpoint ep = f.getEndpoint(e);
                    if (ep.getType() != UsbConstants.USB_ENDPOINT_XFER_BULK) continue;
                    if (ep.getDirection() == UsbConstants.USB_DIR_IN) in = ep; else out = ep;
                }
                data = f;
            }
            if (data == null || in == null || out == null) { sink.onState("no CDC data interface on this device"); return; }
            conn = mgr.openDevice(device);
            if (conn == null) { sink.onState("cannot open USB device (permission?)"); return; }
            if (!conn.claimInterface(data, true)) { sink.onState("cannot claim USB interface"); return; }
            if (commIf != null) Log.i(TAG, "claim comm interface: " + conn.claimInterface(commIf, true));
            if (comm >= 0) {
                // 115200 8N1 (ignored by USB Serial/JTAG), then DTR on and RTS off, as a desktop serial port does
                // on open. RTS is what resets the chip, so it stays off.
                byte[] coding = {0x00, (byte) 0xC2, 0x01, 0x00, 0, 0, 8};
                int lc = conn.controlTransfer(0x21, 0x20, 0, comm, coding, coding.length, 1000);
                int ls = conn.controlTransfer(0x21, 0x22, 0x01, comm, null, 0, 1000);
                Log.i(TAG, "line coding " + lc + ", line state " + ls + "; in=" + in.getAddress() + " out=" + out.getAddress());
            }
            sink.onState("USB open, waiting for boot");

            // Several reads queued at once, so the host keeps draining the board's USB ring while we write and
            // decode the previous chunk. With one blocking read at a time the phone lost ~52% of selected windows
            // to a full ring at the Target intersection, against ~33% on the Mac.
            final int depth = 8, size = 16384;
            java.util.List<android.hardware.usb.UsbRequest> reqs = new java.util.ArrayList<>();
            for (int i = 0; i < depth; i++) {
                android.hardware.usb.UsbRequest r = new android.hardware.usb.UsbRequest();
                if (!r.initialize(conn, in)) { sink.onState("cannot set up USB reads"); return; }
                java.nio.ByteBuffer bb = java.nio.ByteBuffer.allocate(size);
                r.setClientData(bb);
                if (!r.queue(bb)) { sink.onState("cannot queue USB read"); return; }
                reqs.add(r);
            }
            long total = 0, lastByte = 0;
            boolean receiving = false;
            int unanswered = 0; // starts sent while the board has sent nothing at all on this connection
            Lines lines = new Lines();
            // the board may have just reset: start once it has booted, and again whenever records stop for 5 s
            long nextStart = System.currentTimeMillis() + 3000, stopAt = 0;
            // rotation: STOP the current mode, wait (<= 4 s) for its END line, then start the next one
            int mode = 0;
            long rotateAt = modes.length > 1 ? nextStart + ROTATE_MS : Long.MAX_VALUE, switchBy = 0;
            while (!detached) {
                long now = System.currentTimeMillis();
                if (stopRequested && stopAt == 0) {
                    write(conn, out, "STOP\n");
                    stopAt = now + 4000;
                    sink.onState("stopping");
                }
                if (stopAt != 0 && now > stopAt) break;
                if (stopAt == 0 && switchBy == 0 && now >= rotateAt) {
                    write(conn, out, "STOP\n");
                    switchBy = now + 4000;
                }
                if (switchBy != 0 && now > switchBy) { // no END line: start the next mode anyway
                    switchBy = 0;
                    mode++;
                    nextStart = now;
                    rotateAt = now + ROTATE_MS;
                }
                // (re)start only after 5 s of silence: during a run the firmware takes any byte as STOP, so a start
                // sent to a board that is streaming (but not yet giving us whole records) would switch it off
                if (stopAt == 0 && switchBy == 0 && now >= nextStart && now - lastByte >= 5000) {
                    // Silent after two starts: on some cold power-ups the firmware never starts answering (seen on 4
                    // of 8 drive starts, 2026-12-05) and only a power cycle helped. RTS resets the chip in the USB
                    // hardware, as esptool does; it re-enumerates and MainActivity reconnects on the attach.
                    if (total == 0 && comm >= 0 && ++unanswered > 2) {
                        // The reset re-enumerates the board, which ends this connection: onEnd() restarts the link
                        // (MainActivity usbRetry). Breaking here instead left the session dead for the whole drive
                        // (3 of 9 starts, 2026-12-08).
                        sink.onState("no answer from the board: resetting it");
                        conn.controlTransfer(0x21, 0x22, 0x02, comm, null, 0, 1000); // DTR off, RTS on: reset
                        try { Thread.sleep(100); } catch (InterruptedException ignored) { }
                        conn.controlTransfer(0x21, 0x22, 0x00, comm, null, 0, 1000); // release: boot normally
                        break;
                    }
                    // A board that answers but never lets the gate fire (bursts=0, 2026-12-08 20:43) has to be
                    // reset too: retries alone keep it wedged for the rest of the drive.
                    if (total > 0 && ++unanswered > 6) {
                        sink.onState("no records from the board: resetting it");
                        conn.controlTransfer(0x21, 0x22, 0x02, comm, null, 0, 1000);
                        try { Thread.sleep(100); } catch (InterruptedException ignored) { }
                        conn.controlTransfer(0x21, 0x22, 0x00, comm, null, 0, 1000);
                        break;
                    }
                    write(conn, out, startCommand(mode));
                    nextStart = now + 5000;
                    sink.onState("sent " + startCommand(mode).trim() + ", waiting for records (" + total + " bytes so far)");
                    receiving = false;
                }
                android.hardware.usb.UsbRequest done;
                try {
                    done = conn.requestWait(200);
                } catch (java.util.concurrent.TimeoutException e) {
                    continue;
                }
                if (done == null) break; // the connection went away
                java.nio.ByteBuffer bb = (java.nio.ByteBuffer) done.getClientData();
                int n = bb.position();
                byte[] chunk = Arrays.copyOf(bb.array(), n);
                bb.clear();
                if (!done.queue(bb)) { sink.onState("USB read failed"); break; }
                if (n <= 0) continue;
                if (total == 0) Log.i(TAG, "first bytes from the board: " + n);
                total += n;
                lastByte = System.currentTimeMillis();
                if (sink.onData(chunk) > 0) {
                    if (stopAt == 0 && !receiving) { sink.onState("receiving"); receiving = true; }
                    nextStart = System.currentTimeMillis() + 5000;
                }
                boolean ended = false;
                for (String line : lines.feed(chunk)) {
                    sink.onStats(line);
                    ended |= line.startsWith("END ");
                    if (line.startsWith("END ") && switchBy != 0 && stopAt == 0) {
                        switchBy = 0;
                        mode++;
                        write(conn, out, startCommand(mode));
                        nextStart = System.currentTimeMillis() + 5000;
                        rotateAt = System.currentTimeMillis() + ROTATE_MS;
                        receiving = false;
                    }
                }
                if (ended && stopAt != 0) break;
            }
            for (android.hardware.usb.UsbRequest r : reqs) { r.cancel(); r.close(); }
            sink.onState(detached ? "detached" : "stopped");
            Log.i(TAG, "link ended, " + total + " bytes");
        } catch (RuntimeException e) { // a bad device must not take the app down
            sink.onState("USB error: " + e);
        } finally {
            if (conn != null) {
                if (data != null) conn.releaseInterface(data);
                if (commIf != null) conn.releaseInterface(commIf);
                conn.close();
            }
            sink.onEnd();
        }
    }

    private static void write(UsbDeviceConnection conn, UsbEndpoint out, String s) {
        byte[] b = s.getBytes(StandardCharsets.US_ASCII);
        int r = conn.bulkTransfer(out, b, b.length, 1000);
        Log.i(TAG, "sent " + s.trim() + ": " + r);
    }

    /** Finds the board's "OK V2X..." and "END V2X ..." text lines (V2XRX, V2XC) in the byte stream, across reads. */
    static final class Lines {
        private static final byte[][] PREFIXES = {"OK V2X".getBytes(StandardCharsets.US_ASCII), "END V2X".getBytes(StandardCharsets.US_ASCII)};
        private static final int MAX_LINE = 256;
        private byte[] tail = new byte[0];

        List<String> feed(byte[] chunk) {
            byte[] b = new byte[tail.length + chunk.length];
            System.arraycopy(tail, 0, b, 0, tail.length);
            System.arraycopy(chunk, 0, b, tail.length, chunk.length);
            List<String> out = new ArrayList<>();
            int keep = Math.max(0, b.length - (PREFIXES[1].length - 1)); // a prefix may straddle reads
            for (int i = 0; i < b.length; i++) {
                if (!startsWithPrefix(b, i)) continue;
                int nl = -1;
                for (int j = i; j < b.length && j < i + MAX_LINE; j++) if (b[j] == '\n') { nl = j; break; }
                if (nl < 0) {
                    if (b.length - i >= MAX_LINE) continue; // no newline: not a status line
                    keep = Math.min(keep, i); // line not complete yet
                    break;
                }
                out.add(new String(b, i, nl - i, StandardCharsets.US_ASCII).trim());
                i = nl;
                keep = Math.max(keep, nl + 1);
            }
            tail = Arrays.copyOfRange(b, Math.min(keep, b.length), b.length);
            return out;
        }

        private static boolean startsWithPrefix(byte[] b, int i) {
            outer:
            for (byte[] p : PREFIXES) {
                if (i + p.length > b.length) continue;
                for (int k = 0; k < p.length; k++) if (b[i + k] != p[k]) continue outer;
                return true;
            }
            return false;
        }
    }
}
