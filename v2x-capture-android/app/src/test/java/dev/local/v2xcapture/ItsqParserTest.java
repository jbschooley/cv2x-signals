package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;

import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.List;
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
}
