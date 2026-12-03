package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;

public class J2735Test {
    private static byte[] unhex(String h) {
        byte[] b = new byte[h.length() / 2];
        for (int i = 0; i < b.length; i++) b[i] = (byte) Integer.parseInt(h.substring(2 * i, 2 * i + 2), 16);
        return b;
    }

    /** Real UDOT transport blocks decode to exactly what the Python chain (l2.py + asn1tools + to_app.py) gives. */
    @Test
    public void matchesPythonOnRealUdotMessages() throws Exception {
        int maps = 0, spats = 0, others = 0;
        try (BufferedReader r = new BufferedReader(new InputStreamReader(getClass().getResourceAsStream("/l2_cases.jsonl"), StandardCharsets.UTF_8))) {
            for (String line; (line = r.readLine()) != null; ) {
                JSONObject c = new JSONObject(line);
                JSONArray exp = c.getJSONArray("expect");
                List<JSONObject> got;
                try {
                    got = J2735.decode(unhex(c.getString("tb")), 2026);
                } catch (J2735.Stop e) {
                    assertEquals(c.getString("msg") + " stopped: " + e.getMessage(), 0, exp.length());
                    others++;
                    continue;
                }
                assertEquals(c.getString("msg"), exp.length(), got.size());
                for (int i = 0; i < exp.length(); i++) {
                    JSONObject e = exp.getJSONObject(i), g = got.get(i);
                    if (e.has("spat")) {
                        JSONObject es = e.getJSONObject("spat"), gs = g.getJSONObject("spat");
                        for (String k : new String[]{"t", "id", "now"}) assertEquals(k, es.getLong(k), gs.getLong(k));
                        assertEquals(es.getString("groups"), gs.getString("groups"));
                        spats++;
                    } else {
                        sameMap(e.getJSONObject("map"), g.getJSONObject("map"));
                        maps++;
                    }
                }
            }
        }
        System.out.printf("J2735Test: %d MAP intersections and %d SPaT match, %d other messages skipped%n", maps, spats, others);
        assertTrue(maps >= 16 && spats >= 40);
    }

    private static void sameMap(JSONObject e, JSONObject g) throws Exception {
        assertEquals(e.getInt("id"), g.getInt("id"));
        assertEquals(e.getString("name"), g.getString("name"));
        assertEquals(e.getDouble("lat"), g.getDouble("lat"), 1e-9);
        assertEquals(e.getDouble("lon"), g.getDouble("lon"), 1e-9);
        assertEquals(e.getInt("laneWidthCm"), g.getInt("laneWidthCm"));
        JSONArray el = e.getJSONArray("lanes"), gl = g.getJSONArray("lanes");
        assertEquals("lane count", el.length(), gl.length());
        for (int i = 0; i < el.length(); i++) {
            JSONObject a = el.getJSONObject(i), b = gl.getJSONObject(i);
            assertEquals(a.getInt("id"), b.getInt("id"));
            assertEquals(a.getBoolean("ingress"), b.getBoolean("ingress"));
            assertEquals(a.getBoolean("egress"), b.getBoolean("egress"));
            assertEquals(a.optInt("approach"), b.optInt("approach"));
            assertEquals(a.getJSONArray("groups").toString(), b.getJSONArray("groups").toString());
            assertEquals(a.getJSONArray("conn").toString(), b.getJSONArray("conn").toString());
            JSONArray ap = a.getJSONArray("points"), bp = b.getJSONArray("points");
            assertEquals("points of lane " + a.getInt("id"), ap.length(), bp.length());
            for (int k = 0; k < ap.length(); k++)
                for (int j = 0; j < 2; j++)
                    assertEquals(ap.getJSONArray(k).getDouble(j), bp.getJSONArray(k).getDouble(j), 2e-7);
        }
    }
}
