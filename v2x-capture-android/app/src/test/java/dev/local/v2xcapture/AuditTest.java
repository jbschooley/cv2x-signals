package dev.local.v2xcapture;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicLong;
import java.util.stream.Collectors;
import java.util.stream.Stream;
import org.json.JSONObject;
import org.junit.Assume;
import org.junit.Test;

/**
 * Compatibility audit over real recordings (skipped unless AUDIT_DIR is set): every capture whose
 * radio layer decodes but yields no MAP/SPaT, tallied by why it stopped and which transmitter sent it.
 */
public class AuditTest {
    @Test
    public void audit() throws Exception {
        String dir = System.getenv("AUDIT_DIR");
        Assume.assumeTrue(dir != null);
        List<Path> files;
        try (Stream<Path> s = Files.walk(Path.of(dir))) {
            files = s.filter(p -> p.getFileName().toString().equals("raw.bin")).sorted().collect(Collectors.toList());
        }
        Map<String, AtomicLong> tally = new ConcurrentHashMap<>();
        Map<Integer, JSONObject> maps = new ConcurrentHashMap<>(); // every MAP seen, app format, latest wins
        Map<String, String> example = new ConcurrentHashMap<>();
        AtomicLong caps = new AtomicLong(), tbs = new AtomicLong();
        for (Path f : files) {
            List<ItsqParser.Record> recs = new ItsqParser().feed(Files.readAllBytes(f));
            caps.addAndGet(recs.size());
            recs.parallelStream().forEach(r -> {
                byte[] tb;
                try { tb = Phy.decode(r.iq, (int) r.sampleRate, r.foffHz); } catch (RuntimeException e) { return; }
                if (tb == null) return;
                tbs.incrementAndGet();
                String src = String.format("%02x%02x%02x", tb[1] & 0xff, tb[2] & 0xff, tb[3] & 0xff);
                String key;
                try {
                    List<JSONObject> msgs = J2735.decode(tb, 2026);
                    for (JSONObject o : msgs) { JSONObject m = o.optJSONObject("map"); if (m != null) maps.put(m.optInt("id"), m); }
                    key = msgs.isEmpty() ? "no message" : msgs.stream().map(o -> {
                        try {
                            return o.has("map") ? "MAP " + o.getJSONObject("map").getInt("id") + " " + o.getJSONObject("map").optString("name")
                                    : "SPAT " + o.getJSONObject("spat").getInt("id");
                        } catch (Exception e) { return "?"; }
                    }).collect(Collectors.joining(", "));
                } catch (J2735.Stop e) {
                    key = "STOP " + e.getMessage();
                } catch (RuntimeException e) {
                    key = "CRASH " + e.getClass().getSimpleName() + ": " + e.getMessage();
                }
                String k = src + " | " + key;
                tally.computeIfAbsent(k, x -> new AtomicLong()).incrementAndGet();
                example.putIfAbsent(k, java.util.HexFormat.of().formatHex(tb).substring(0, Math.min(120, tb.length * 2)));
            });
        }
        System.out.printf("AUDIT %d files, %d captures, %d transport blocks%n", files.size(), caps.get(), tbs.get());
        String out = System.getenv("AUDIT_MAPS");
        if (out != null) {
            org.json.JSONArray arr = new org.json.JSONArray();
            new TreeMap<>(maps).values().forEach(arr::put);
            Files.write(Path.of(out), arr.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8));
            System.out.printf("AUDIT wrote %d MAPs to %s%n", maps.size(), out);
        }
        new TreeMap<>(tally).forEach((k, v) -> System.out.printf("AUDIT %5d  %s   e.g. %s%n", v.get(), k, example.get(k)));
    }
}
