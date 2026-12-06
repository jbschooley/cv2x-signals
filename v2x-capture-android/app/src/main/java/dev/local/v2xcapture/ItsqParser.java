package dev.local.v2xcapture;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Reassembles ITSQ C-V2X capture records from the receiver's byte stream (BLE notifications
 * or USB, same bytes). Layout as observed from firmware 2.2.7 (not documented by the dev):
 * "ITSQ", u32 seq @8, u32 uptime us @12, u16 MHz @20, u32 sample rate @24, i32 capture centre
 * offset from the channel centre in Hz @28, u16 samples @32, 44-byte header, then one byte per sample
 * (signed 4-bit I high nibble, Q low nibble).
 */
final class ItsqParser {
    static final int HDR = 44;
    private static final byte[] MAGIC = {'I', 'T', 'S', 'Q'};

    static final class Record {
        final long seq, uptimeUs, sampleRate;
        final int mhz, samples, foffHz;
        final long streamOffset;
        final byte[] iq; // the samples, for decoding
        boolean gapFree; // ESPsoup V2XC window (header bytes 22/23 = 1, 0x41; cv2x-rs itsq::GAPFREE_FLAGS)

        Record(long seq, long uptimeUs, int mhz, long sampleRate, int foffHz, int samples, long streamOffset, byte[] iq) {
            this.seq = seq; this.uptimeUs = uptimeUs; this.mhz = mhz; this.sampleRate = sampleRate;
            this.foffHz = foffHz; this.samples = samples; this.streamOffset = streamOffset; this.iq = iq;
        }
    }

    private byte[] buf = new byte[1 << 16];
    private int len = 0;
    private long base = 0; // stream offset of buf[0]

    /** Feed more stream bytes; returns the records completed by them. */
    List<Record> feed(byte[] data) {
        if (len + data.length > buf.length) buf = Arrays.copyOf(buf, Math.max(buf.length * 2, len + data.length));
        System.arraycopy(data, 0, buf, len, data.length);
        len += data.length;

        List<Record> out = new ArrayList<>();
        ByteBuffer bb = ByteBuffer.wrap(buf, 0, len).order(ByteOrder.LITTLE_ENDIAN);
        int end = 0;
        int i = find(0);
        while (i >= 0 && i + HDR <= len) {
            int n = bb.getShort(i + 32) & 0xffff;
            if (i + HDR + n > len) break; // record not complete yet
            Record r = new Record(bb.getInt(i + 8) & 0xffffffffL, bb.getInt(i + 12) & 0xffffffffL,
                    bb.getShort(i + 20) & 0xffff, bb.getInt(i + 24) & 0xffffffffL, bb.getInt(i + 28), n, base + i,
                    Arrays.copyOfRange(buf, i + HDR, i + HDR + n));
            r.gapFree = buf[i + 22] == 1 && buf[i + 23] == 0x41;
            out.add(r);
            end = i + HDR + n;
            i = find(end);
        }
        if (end > 0) drop(end);
        else if (len > (1 << 20)) drop(len - 64); // no record in 1 MiB: keep only a tail
        return out;
    }

    private int find(int from) {
        outer:
        for (int i = from; i <= len - MAGIC.length; i++) {
            for (int k = 0; k < MAGIC.length; k++) if (buf[i + k] != MAGIC[k]) continue outer;
            return i;
        }
        return -1;
    }

    private void drop(int n) {
        System.arraycopy(buf, n, buf, 0, len - n);
        len -= n;
        base += n;
    }
}
