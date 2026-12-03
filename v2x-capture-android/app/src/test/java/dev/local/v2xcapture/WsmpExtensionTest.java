package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.HexFormat;
import java.util.List;
import org.json.JSONObject;
import org.junit.Test;

public class WsmpExtensionTest {
    /** A real UDOT SPaT whose WSMP header carries extension fields (option bit set): it must still decode. */
    @Test
    public void decodesSpatWithWsmpExtensionFields() throws Exception {
        String hex;
        try (InputStream in = getClass().getResourceAsStream("/wsmp_ext_spat.hex")) {
            hex = new String(in.readAllBytes(), StandardCharsets.UTF_8).trim();
        }
        List<JSONObject> msgs = J2735.decode(HexFormat.of().parseHex(hex), 2026);
        assertTrue(!msgs.isEmpty() && msgs.get(0).has("spat"));
        assertEquals(6515, msgs.get(0).getJSONObject("spat").getInt("id")); // W Center St & Garden Park
    }
}
