package dev.local.v2xcapture;

import java.io.File;
import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;
import static org.junit.Assert.*;

public class OpenTrafficMapUploaderTest {
    @Rule
    public TemporaryFolder tmp = new TemporaryFolder();

    @Test
    public void etsiMapemPacketMatchesWireFormat() {
        byte[] uper = new byte[434];
        uper[0] = 0x78;
        uper[1] = 0x01;
        uper[uper.length - 1] = 0x55;
        long epochMs = 1796242685915L;
        byte[] pkt = OpenTrafficMapUploader.buildEtsiPacket(
                6155, 40.311745, -111.742175, true, uper, 184, epochMs);

        // 26 (802.11) + 8 (LLC/SNAP) + 40 (GN SHB) + 4 (BTP-B) + 6 (ItsPduHeader) + uper
        assertEquals(84 + uper.length, pkt.length);

        // 802.11 QoS Data header
        assertEquals((byte) 0x88, pkt[0]);
        assertEquals((byte) 0x00, pkt[1]);
        // Locally administered unicast MAC ending in 0x180b (6155)
        assertEquals((byte) 0x02, pkt[10]);
        assertEquals((byte) 0x18, pkt[14]);
        assertEquals((byte) 0x0b, pkt[15]);

        // LLC/SNAP EtherType 0x8947
        assertEquals((byte) 0xaa, pkt[26]);
        assertEquals((byte) 0x89, pkt[32]);
        assertEquals((byte) 0x47, pkt[33]);

        // GeoNetworking Basic + Common + Payload Length (4 + 6 + 434 = 444 = 0x01bc)
        assertEquals((byte) 0x11, pkt[34]);
        assertEquals((byte) 0x20, pkt[38]);
        assertEquals((byte) 0x50, pkt[39]);
        int gnPl = ((pkt[42] & 0xff) << 8) | (pkt[43] & 0xff);
        assertEquals(4 + 6 + uper.length, gnPl);

        // GN_ADDR RSU type (0xbc00) + same MAC
        assertEquals((byte) 0xbc, pkt[46]);
        assertEquals((byte) 0x00, pkt[47]);
        for (int i = 0; i < 6; i++) assertEquals(pkt[10 + i], pkt[48 + i]);

        // Lat/Lon in 1e-7 degrees
        int lat = ((pkt[58] & 0xff) << 24) | ((pkt[59] & 0xff) << 16) | ((pkt[60] & 0xff) << 8) | (pkt[61] & 0xff);
        int lon = ((pkt[62] & 0xff) << 24) | ((pkt[63] & 0xff) << 16) | ((pkt[64] & 0xff) << 8) | (pkt[65] & 0xff);
        assertEquals(403117450, lat);
        assertEquals(-1117421750, lon);

        // BTP-B port 2003 (MAPEM)
        assertEquals(2003, ((pkt[74] & 0xff) << 8) | (pkt[75] & 0xff));

        // ItsPduHeader: proto=2, msgId=5 (MAPEM), stationId matches syntheticStationId
        assertEquals((byte) 0x02, pkt[78]);
        assertEquals((byte) 0x05, pkt[79]);
        int sid = ((pkt[80] & 0xff) << 24) | ((pkt[81] & 0xff) << 16) | ((pkt[82] & 0xff) << 8) | (pkt[83] & 0xff);
        assertEquals(OpenTrafficMapUploader.syntheticStationId(OpenTrafficMapUploader.syntheticMac(6155)), sid);

        // Verbatim UPER body
        assertEquals((byte) 0x78, pkt[84]);
        assertEquals((byte) 0x55, pkt[pkt.length - 1]);
    }

    @Test
    public void etsiSpatemUsesPort2004AndMsgId4() {
        byte[] uper = new byte[]{0x00, 0x18, 0x09, (byte) 0xdf};
        byte[] pkt = OpenTrafficMapUploader.buildEtsiPacket(
                5054, 41.193373, -111.948786, false, uper, 1, 1796242685915L);
        assertEquals(2004, ((pkt[74] & 0xff) << 8) | (pkt[75] & 0xff));
        assertEquals((byte) 0x04, pkt[79]);
    }

    @Test
    public void mqttPublishEncodesMultiByteRemainingLength() {
        byte[] bigPayload = new byte[900];
        byte[] frame = OpenTrafficMapUploader.buildMqttPublish("its/v2xcap123456/packet", bigPayload, false);
        assertEquals((byte) 0x30, frame[0]);
        // topic len (2 + 23 = 25) + 900 = 925 -> 0x9d 0x07 (925 = 29 + 7*128)
        assertEquals((byte) 0x9d, frame[1]);
        assertEquals((byte) 0x07, frame[2]);
        assertEquals(3 + 25 + 900, frame.length);
    }

    @Test
    public void mqttConnectSetsCleanSessionAndRetainedWill() {
        byte[] pkt = OpenTrafficMapUploader.buildMqttConnect("v2xcap010203", "its/v2xcap010203/status", "offline", 60);
        assertEquals((byte) 0x10, pkt[0]);
        // Protocol name "MQTT" + level 4 + flags 0x26
        assertEquals('M', pkt[4]);
        assertEquals('T', pkt[7]);
        assertEquals((byte) 0x04, pkt[8]);
        assertEquals((byte) 0x26, pkt[9]);
    }

    @Test
    public void pendingMapStorePersistsDeduplicatesAndRemovesInFifoOrder() throws Exception {
        File f = new File(tmp.getRoot(), "otm_pending_maps.jsonl");
        OpenTrafficMapUploader.PendingMapStore store = new OpenTrafficMapUploader.PendingMapStore(f);
        assertEquals(0, store.size());
        store.put(new OpenTrafficMapUploader.PendingMap(2415, 36.1121, -115.1808, "deadbeef"));
        store.put(new OpenTrafficMapUploader.PendingMap(8131, 37.0289, -113.6051, "cafebabe"));
        // Duplicate of same id+uper is ignored
        store.put(new OpenTrafficMapUploader.PendingMap(2415, 36.1121, -115.1808, "deadbeef"));
        assertEquals(2, store.size());

        // Reload from disk (simulating app/car restart after dead zone)
        OpenTrafficMapUploader.PendingMapStore reloaded = new OpenTrafficMapUploader.PendingMapStore(f);
        assertEquals(2, reloaded.size());
        OpenTrafficMapUploader.PendingMap first = reloaded.peekFirst();
        assertNotNull(first);
        assertEquals(2415, first.id);
        assertEquals("deadbeef", first.uperHex);

        // Removing with mismatched uper does nothing; matching uper removes and persists
        reloaded.remove(2415, "other");
        assertEquals(2, reloaded.size());
        reloaded.remove(2415, "deadbeef");
        assertEquals(1, reloaded.size());

        OpenTrafficMapUploader.PendingMapStore reloaded2 = new OpenTrafficMapUploader.PendingMapStore(f);
        assertEquals(1, reloaded2.size());
        assertEquals(8131, reloaded2.peekFirst().id);
    }
}
