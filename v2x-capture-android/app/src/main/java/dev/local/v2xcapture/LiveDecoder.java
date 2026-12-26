package dev.local.v2xcapture;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * On-phone live decoding: ITSQ records from every connected receiver (fed by MainActivity's
 * recording) are decoded to MAP/SPaT on a small thread pool and handed to the drive view, the same
 * {map}/{spat} objects the laptop bridge (cv2x-decoder/live.py) sends. Received MAPs are saved.
 */
final class LiveDecoder {
    interface Listener { void onMessage(JSONObject o); }

    private static ThreadPoolExecutor pool;
    private static final Map<Object, Listener> listeners = new LinkedHashMap<>();
    private static File mapFile;
    private static final Map<Integer, JSONObject> maps = new LinkedHashMap<>();
    private static final LinkedHashSet<String> seenSpat = new LinkedHashSet<>();
    static final AtomicLong captures = new AtomicLong(), decoded = new AtomicLong(), dropped = new AtomicLong();

    private LiveDecoder() {}

    /** Start or join live decoding for owner `who`; MAPs are persisted to mapFile. */
    static synchronized void start(Object who, File file, Listener l) {
        if (who == null || l == null) return;
        if (file != null) mapFile = file;
        boolean wasEmpty = listeners.isEmpty();
        listeners.put(who, l);
        if (wasEmpty || pool == null || pool.isShutdown()) {
            captures.set(0); decoded.set(0); dropped.set(0);
            int threads = Math.max(2, Runtime.getRuntime().availableProcessors() / 2);
            // drop the oldest waiting capture when behind: stale captures are worthless live
            pool = new ThreadPoolExecutor(threads, threads, 1, TimeUnit.SECONDS, new ArrayBlockingQueue<>(threads * 2),
                    new ThreadPoolExecutor.DiscardOldestPolicy() {
                        @Override public void rejectedExecution(Runnable r, ThreadPoolExecutor e) { dropped.incrementAndGet(); super.rejectedExecution(r, e); }
                    });
        }
    }

    /** Unregister `who`; shuts down the decode pool once no listeners remain. */
    static synchronized void stop(Object who) {
        if (who == null || listeners.remove(who) == null) return;
        if (listeners.isEmpty()) {
            if (pool != null) pool.shutdownNow();
            pool = null;
        }
    }

    /** MAPs saved by earlier live sessions (app format), possibly empty. */
    static JSONArray savedMaps(File file) {
        try {
            return new JSONArray(new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8));
        } catch (IOException | JSONException e) {
            return new JSONArray();
        }
    }

    /** Called for every capture record while recording; ignored unless the drive view is in phone mode. */
    static void offer(ItsqParser.Record rec) {
        submit(() -> decode(rec));
    }

    /** Called for every MT7921 cs16 burst while recording; ignored unless the drive view is in phone mode. */
    static void offerCs16(byte[] cs16, int sampleRate, long uptimeUs) {
        if (cs16 == null) return;
        submit(() -> decodeCs16(cs16, sampleRate, uptimeUs));
    }

    private static void submit(Runnable task) {
        ThreadPoolExecutor p;
        synchronized (LiveDecoder.class) { p = pool; }
        if (p == null) return;
        captures.incrementAndGet();
        try {
            p.execute(task);
        } catch (java.util.concurrent.RejectedExecutionException ignored) { } // stopped meanwhile
    }

    private static void decode(ItsqParser.Record rec) {
        int year = java.time.Year.now(java.time.ZoneOffset.UTC).getValue();
        List<JSONObject> msgs = RustDecoder.AVAILABLE ? parseRustJson(
                RustDecoder.decode(rec.iq, (int) rec.sampleRate, rec.foffHz, year, rec.uptimeUs, rec.gapFree)) : null;
        if (msgs != null) emitMessages(msgs);
    }

    private static void decodeCs16(byte[] cs16, int sampleRate, long uptimeUs) {
        int year = java.time.Year.now(java.time.ZoneOffset.UTC).getValue();
        List<JSONObject> msgs = RustDecoder.AVAILABLE ? parseRustJson(
                RustDecoder.decodeCs16(cs16, sampleRate, year, uptimeUs)) : null;
        if (msgs != null) emitMessages(msgs);
    }

    private static void emitMessages(List<JSONObject> msgs) {
        for (JSONObject o : msgs) {
            List<Listener> targets;
            synchronized (LiveDecoder.class) {
                if (listeners.isEmpty()) return;
                try {
                    if (o.has("spat")) {
                        JSONObject s = o.getJSONObject("spat");
                        String key = s.getLong("t") + ":" + s.getInt("id"); // both receivers hear the same message
                        if (!seenSpat.add(key)) continue;
                        if (seenSpat.size() > 2000) seenSpat.remove(seenSpat.iterator().next());
                    } else if (o.has("map")) {
                        saveMap(o.getJSONObject("map"));
                    }
                } catch (JSONException e) {
                    continue;
                }
                targets = new java.util.ArrayList<>(listeners.values());
            }
            for (Listener l : targets) l.onMessage(o);
        }
    }

    /** Parse the JSON array returned by RustDecoder; null when nothing decoded or on error. */
    private static List<JSONObject> parseRustJson(String json) {
        if (json == null) return null;
        decoded.incrementAndGet();
        try {
            org.json.JSONArray a = new org.json.JSONArray(json);
            List<JSONObject> out = new java.util.ArrayList<>(a.length());
            for (int i = 0; i < a.length(); i++) out.add(a.getJSONObject(i));
            return out;
        } catch (JSONException e) {
            return null;
        }
    }

    private static void saveMap(JSONObject m) throws JSONException {
        int id = m.getInt("id");
        if (maps.isEmpty() && mapFile != null) {
            JSONArray old = savedMaps(mapFile);
            for (int i = 0; i < old.length(); i++) maps.put(old.getJSONObject(i).getInt("id"), old.getJSONObject(i));
        }
        JSONObject prev = maps.get(id);
        if (prev != null && prev.toString().equals(m.toString())) return; // unchanged: no write
        maps.put(id, m);
        if (mapFile == null) return;
        try {
            File tmp = new File(mapFile.getPath() + ".tmp");
            Files.write(tmp.toPath(), new JSONArray(maps.values()).toString().getBytes(StandardCharsets.UTF_8));
            if (!tmp.renameTo(mapFile)) throw new IOException("rename failed");
        } catch (IOException e) {
            // keep going: the MAP is still in memory for this session
        }
    }
}
