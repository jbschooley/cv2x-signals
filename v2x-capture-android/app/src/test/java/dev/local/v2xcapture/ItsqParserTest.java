package dev.local.v2xcapture;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import org.junit.Test;

public class ItsqParserTest {
    /** ble_burst.bin: real notifications captured from the receiver, each framed as <f64 time><u16 len><data>. */
    @Test
    public void reassemblesRecordsFromRealNotifications() throws Exception {
        byte[] f;
        try (InputStream in = getClass().getResourceAsStream("/ble_burst.bin")) { f = in.readAllBytes(); }
        ByteBuffer bb = ByteBuffer.wrap(f).order(ByteOrder.LITTLE_ENDIAN);
        ItsqParser p = new ItsqParser();
        List<ItsqParser.Record> recs = new ArrayList<>();
        while (bb.remaining() > 0) {
            bb.getDouble();
            byte[] chunk = new byte[bb.getShort() & 0xffff];
            bb.get(chunk);
            recs.addAll(p.feed(chunk));
        }
        // same answer as the Python parser gave on this file
        assertEquals(41, recs.size());
        assertEquals(11, recs.get(0).seq);
        assertEquals(72, recs.get(recs.size() - 1).seq);
        for (ItsqParser.Record r : recs) { assertEquals(5915, r.mhz); assertEquals(true, r.sampleRate >= 1_000_000 && r.sampleRate <= 20_000_000); }
    }

    /** A USB session from the ESPsoup board as one byte stream: boot text, OK line, ITSQ records, END line. */
    static byte[] usbSession(int records, int samples, Random rnd, List<byte[]> payloads) {
        ByteArrayOutputStream s = new ByteArrayOutputStream();
        s.writeBytes("ESP-ROM:esp32c5-eco2-20250121\nrst:0x15 (USB_UART_HPSYS),boot:0x18 (SPI_FAST_FLASH_BOOT)\nI (31) boot: ESP-IDF v5.5\nOK V2XRX gain=60\n".getBytes());
        for (int k = 0; k < records; k++) {
            ByteBuffer h = ByteBuffer.allocate(ItsqParser.HDR).order(ByteOrder.LITTLE_ENDIAN);
            h.put("ITSQ".getBytes()).put(4, (byte) ItsqParser.HDR).putInt(8, 100 + k).putInt(12, 5_000_000 + k * 100_000)
                    .putShort(20, (short) 5915).put(22, (byte) 1).putInt(24, 20_000_000).putShort(32, (short) samples);
            byte[] iq = new byte[samples];
            rnd.nextBytes(iq);
            payloads.add(iq);
            s.writeBytes(h.array());
            s.writeBytes(iq);
        }
        s.writeBytes("END V2XRX captured=40 queued=3 full=37 failed=0 pending_bytes=0 stop\n".getBytes());
        return s.toByteArray();
    }

    /** USB reads cut records anywhere: full 16 KiB transfers, and tiny odd-sized ones. */
    @Test
    public void reassemblesUsbStreamSplitAcrossReadsWithBootTextFirst() {
        for (int[] sizes : new int[][] {{16384}, {1, 7, 3, 4096, 44, 5}}) {
            Random rnd = new Random(1);
            List<byte[]> payloads = new ArrayList<>();
            byte[] stream = usbSession(3, 32000, rnd, payloads);
            int bootLen = new String(stream, java.nio.charset.StandardCharsets.ISO_8859_1).indexOf("ITSQ");
            ItsqParser p = new ItsqParser();
            UsbLink.Lines lines = new UsbLink.Lines();
            List<ItsqParser.Record> recs = new ArrayList<>();
            List<String> text = new ArrayList<>();
            for (int off = 0, k = 0; off < stream.length; k++) {
                int n = Math.min(sizes[k % sizes.length], stream.length - off);
                byte[] chunk = java.util.Arrays.copyOfRange(stream, off, off + n);
                recs.addAll(p.feed(chunk));
                text.addAll(lines.feed(chunk));
                off += n;
            }
            assertEquals(3, recs.size());
            for (int k = 0; k < 3; k++) {
                ItsqParser.Record r = recs.get(k);
                assertEquals(100 + k, r.seq);
                assertEquals(5915, r.mhz);
                assertEquals(20_000_000, r.sampleRate);
                assertEquals(32000, r.samples);
                assertEquals(bootLen + k * (ItsqParser.HDR + 32000), r.streamOffset); // offset into raw.bin
                assertArrayEquals(payloads.get(k), r.iq);
            }
            assertEquals(List.of("OK V2XRX gain=60", "END V2XRX captured=40 queued=3 full=37 failed=0 pending_bytes=0 stop"), text);
        }
    }

    /** The gap-free command's status lines are picked up too, split across reads. */
    @Test
    public void findsV2xcStatusLines() {
        UsbLink.Lines lines = new UsbLink.Lines();
        List<String> text = new ArrayList<>();
        text.addAll(lines.feed("junk OK V2XC gain=60 lsb=2 de".getBytes()));
        text.addAll(lines.feed("c=2 k10=30\nITSQ...END V2XC blocks=9 windows=1 stop\n".getBytes()));
        assertEquals(List.of("OK V2XC gain=60 lsb=2 dec=2 k10=30", "END V2XC blocks=9 windows=1 stop"), text);
    }

    @Test
    public void marksOnlyV2xcWindowsGapFree() {
        byte[] s = new byte[3 * 48];
        int[][] flags = {{1, 0x41}, {1, 1}, {8, 8}}; // V2XC, V2XRX D1 selected, stock 2.2.7 (sets bit 3 often)
        for (int k = 0; k < 3; k++) {
            int o = 48 * k;
            System.arraycopy("ITSQ".getBytes(java.nio.charset.StandardCharsets.US_ASCII), 0, s, o, 4);
            s[o + 22] = (byte) flags[k][0];
            s[o + 23] = (byte) flags[k][1];
            s[o + 32] = 4; // 4 samples
        }
        List<ItsqParser.Record> r = new ItsqParser().feed(s);
        assertEquals(3, r.size());
        assertTrue(r.get(0).gapFree);
        assertFalse(r.get(1).gapFree);
        assertFalse(r.get(2).gapFree);
    }
}
