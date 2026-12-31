package dev.local.v2xcapture;

import android.content.Context;
import android.content.SharedPreferences;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.OutputStreamWriter;
import java.io.PrintWriter;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/**
 * Streams decoded US SAE J2735 MAP and SPaT messages to OpenTrafficMap (cits1.opentrafficmap.org:8883)
 * by wrapping their verbatim ISO 19091 / J2735 UPER bodies in synthetic, unsigned European ETSI ITS-G5
 * frames (IEEE 802.11 QoS Data + LLC/SNAP 0x8947 + GeoNetworking SHB + BTP-B + ItsPduHeader), matching
 * the wire format accepted by OpenTrafficMap's cits-wireshark-bridge.
 *
 * Uploads are anonymous over MQTT 3.1.1 + TLS (no account or credentials required).
 */
final class OpenTrafficMapUploader {
    private static final String TAG = "OtmUploader";
    static final String BROKER_HOST = "cits1.opentrafficmap.org";
    static final int BROKER_PORT = 8883;
    static final String KEY_UPLOAD_MODE = "otmUploadMode";
    private static final String KEY_NODE_ID = "otmNodeId";

    // ETSI ITS epoch: 2004-01-01T00:00:00Z + 5 leap seconds (2004->2026)
    private static final long ETSI_EPOCH_MS = 1072915200000L;
    private static final long ETSI_LEAP_MS = 5000L;

    private static final long MAP_MIN_INTERVAL_MS = 60_000L;
    private static final long SPAT_MIN_INTERVAL_MS = 500L;
    private static final int MAX_PENDING_MAPS = 512;

    enum UploadMode {
        OFF("OpenTrafficMap upload: Off"),
        MAP_ONLY("OpenTrafficMap upload: MAP only"),
        MAP_AND_SPAT("OpenTrafficMap upload: MAP + SPaT");

        final String label;
        UploadMode(String label) { this.label = label; }

        @Override
        public String toString() { return label; }

        boolean uploadsMap() { return this == MAP_ONLY || this == MAP_AND_SPAT; }
        boolean uploadsSpat() { return this == MAP_AND_SPAT; }

        static UploadMode parse(String raw) {
            if (raw == null) return OFF;
            try { return valueOf(raw); } catch (IllegalArgumentException e) { return OFF; }
        }
    }

    /** Pending MAP awaiting upload (persisted across cell dead zones and app/car restarts). */
    static final class PendingMap {
        final int id;
        final double lat, lon;
        final String uperHex;

        PendingMap(int id, double lat, double lon, String uperHex) {
            this.id = id;
            this.lat = lat;
            this.lon = lon;
            this.uperHex = uperHex;
        }
    }

    /** Disk-backed deduplicated FIFO store for pending MAP uploads. */
    static final class PendingMapStore {
        private final File file;
        private final LinkedHashMap<Integer, PendingMap> maps = new LinkedHashMap<>();

        PendingMapStore(File file) {
            this.file = file;
            load();
        }

        synchronized void put(PendingMap m) {
            if (m == null || m.uperHex == null || m.uperHex.isEmpty()) return;
            PendingMap existing = maps.get(m.id);
            if (existing != null && existing.uperHex.equals(m.uperHex)) return;
            maps.put(m.id, m);
            while (maps.size() > MAX_PENDING_MAPS) {
                Iterator<Integer> it = maps.keySet().iterator();
                if (it.hasNext()) { it.next(); it.remove(); }
            }
            saveLocked();
        }

        synchronized PendingMap peekFirst() {
            Iterator<PendingMap> it = maps.values().iterator();
            return it.hasNext() ? it.next() : null;
        }

        synchronized void remove(int id, String uperHex) {
            PendingMap cur = maps.get(id);
            if (cur != null && cur.uperHex.equals(uperHex)) {
                maps.remove(id);
                saveLocked();
            }
        }

        synchronized int size() {
            return maps.size();
        }

        private void load() {
            if (file == null || !file.isFile()) return;
            try (BufferedReader r = new BufferedReader(
                    new InputStreamReader(new FileInputStream(file), StandardCharsets.UTF_8))) {
                for (String line; (line = r.readLine()) != null; ) {
                    line = line.trim();
                    if (line.isEmpty()) continue;
                    try {
                        JSONObject o = new JSONObject(line);
                        int id = o.optInt("id", -1);
                        double lat = o.optDouble("lat", Double.NaN);
                        double lon = o.optDouble("lon", Double.NaN);
                        String uper = o.optString("uper", "");
                        if (id >= 0 && !Double.isNaN(lat) && !Double.isNaN(lon) && !uper.isEmpty()) {
                            maps.put(id, new PendingMap(id, lat, lon, uper));
                        }
                    } catch (Exception ignored) { }
                }
            } catch (IOException ignored) { }
        }

        private void saveLocked() {
            if (file == null) return;
            File tmp = new File(file.getParentFile(), file.getName() + ".tmp");
            try {
                if (file.getParentFile() != null) file.getParentFile().mkdirs();
                try (PrintWriter w = new PrintWriter(
                        new OutputStreamWriter(new FileOutputStream(tmp), StandardCharsets.UTF_8))) {
                    for (PendingMap m : maps.values()) {
                        JSONObject o = new JSONObject();
                        o.put("id", m.id);
                        o.put("lat", m.lat);
                        o.put("lon", m.lon);
                        o.put("uper", m.uperHex);
                        w.println(o.toString());
                    }
                }
                if (!tmp.renameTo(file)) {
                    // Fallback if renameTo fails on existing target
                    try (FileInputStream in = new FileInputStream(tmp);
                         FileOutputStream out = new FileOutputStream(file)) {
                        byte[] buf = new byte[4096];
                        for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
                    }
                    tmp.delete();
                }
            } catch (Exception ignored) {
                tmp.delete();
            }
        }
    }

    private final String nodeId;
    private volatile UploadMode mode = UploadMode.OFF;
    private volatile boolean running;
    private volatile String state = "off";
    private Thread worker;
    private volatile SSLSocket activeSocket;

    private final PendingMapStore pendingMaps;
    private final ArrayBlockingQueue<byte[]> spatQueue = new ArrayBlockingQueue<>(64);
    private final Object sendSignal = new Object();
    private final ConcurrentHashMap<Integer, double[]> coordsById = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<Integer, Long> lastMapSentMs = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<Integer, Long> lastSpatSentMs = new ConcurrentHashMap<>();
    private final AtomicInteger wifiSeq = new AtomicInteger(1);
    private final AtomicLong sentMaps = new AtomicLong();
    private final AtomicLong sentSpats = new AtomicLong();

    OpenTrafficMapUploader(Context ctx, File mapsCacheFile) {
        SharedPreferences sp = ctx.getSharedPreferences(V2xService.PREFS, Context.MODE_PRIVATE);
        String saved = sp.getString(KEY_NODE_ID, null);
        if (saved == null || saved.length() < 6) {
            byte[] rnd = new byte[3];
            new SecureRandom().nextBytes(rnd);
            saved = String.format(Locale.US, "v2xcap%02x%02x%02x", rnd[0], rnd[1], rnd[2]);
            sp.edit().putString(KEY_NODE_ID, saved).apply();
        }
        this.nodeId = saved;
        this.pendingMaps = new PendingMapStore(new File(ctx.getFilesDir(), "otm_pending_maps.jsonl"));
        seedCoordsFromCache(mapsCacheFile);
    }

    /** Seed known intersection coordinates from saved maps_cache.json so SPaTs can upload immediately. */
    void seedCoordsFromCache(File mapsCacheFile) {
        if (mapsCacheFile == null || !mapsCacheFile.isFile()) return;
        JSONArray arr = LiveDecoder.savedMaps(mapsCacheFile);
        for (int i = 0; i < arr.length(); i++) {
            JSONObject m = arr.optJSONObject(i);
            if (m == null) continue;
            int id = m.optInt("id", -1);
            double lat = m.optDouble("lat", Double.NaN);
            double lon = m.optDouble("lon", Double.NaN);
            if (id >= 0 && !Double.isNaN(lat) && !Double.isNaN(lon)) {
                coordsById.put(id, new double[]{lat, lon});
            }
        }
    }

    synchronized void setMode(UploadMode newMode, boolean connectIfActive) {
        if (newMode == null) newMode = UploadMode.OFF;
        this.mode = newMode;
        if (newMode == UploadMode.OFF) {
            stop();
            state = "off";
        } else if (connectIfActive && !running) {
            start();
        } else if (!running) {
            state = "idle";
        }
    }

    UploadMode getMode() { return mode; }

    synchronized void start() {
        if (mode == UploadMode.OFF) {
            state = "off";
            return;
        }
        if (running) return;
        running = true;
        state = "connecting";
        worker = new Thread(this::runLoop, "otm-mqtt");
        worker.setDaemon(true);
        worker.start();
    }

    synchronized void stop() {
        running = false;
        spatQueue.clear();
        synchronized (sendSignal) { sendSignal.notifyAll(); }
        SSLSocket s = activeSocket;
        activeSocket = null;
        if (s != null) {
            try { s.close(); } catch (IOException ignored) { }
        }
        if (worker != null) {
            worker.interrupt();
            worker = null;
        }
        state = mode == UploadMode.OFF ? "off" : "stopped";
    }

    /** Feed a decoded JNI message object ({map|spat, radio, uper}). Safe to call on any thread. */
    void onDecodedMessage(JSONObject msg) {
        if (msg == null) return;
        if (msg.has("map")) {
            JSONObject m = msg.optJSONObject("map");
            if (m != null) {
                int id = m.optInt("id", -1);
                double lat = m.optDouble("lat", Double.NaN);
                double lon = m.optDouble("lon", Double.NaN);
                if (id >= 0 && !Double.isNaN(lat) && !Double.isNaN(lon)) {
                    coordsById.put(id, new double[]{lat, lon});
                    if (mode.uploadsMap()) {
                        String uperHex = msg.optString("uper", "");
                        if (!uperHex.isEmpty()) {
                            long now = System.currentTimeMillis();
                            Long prev = lastMapSentMs.get(id);
                            if (prev == null || now - prev >= MAP_MIN_INTERVAL_MS) {
                                lastMapSentMs.put(id, now);
                                pendingMaps.put(new PendingMap(id, lat, lon, uperHex));
                                synchronized (sendSignal) { sendSignal.notifyAll(); }
                            }
                        }
                    }
                }
            }
        } else if (msg.has("spat") && running && mode.uploadsSpat() && "connected".equals(state)) {
            JSONObject s = msg.optJSONObject("spat");
            if (s == null) return;
            int id = s.optInt("id", -1);
            double[] ll = coordsById.get(id);
            if (id < 0 || ll == null) return;
            String uperHex = msg.optString("uper", "");
            if (uperHex.isEmpty()) return;
            long now = System.currentTimeMillis();
            Long prev = lastSpatSentMs.get(id);
            if (prev != null && now - prev < SPAT_MIN_INTERVAL_MS) return;
            byte[] uper = hexToBytes(uperHex);
            if (uper == null || uper.length == 0) return;
            lastSpatSentMs.put(id, now);
            byte[] pkt = buildEtsiPacket(id, ll[0], ll[1], false, uper, wifiSeq.getAndIncrement(), now);
            enqueueSpat(pkt);
        }
    }

    private void enqueueSpat(byte[] pkt) {
        if (!spatQueue.offer(pkt)) {
            spatQueue.poll();
            spatQueue.offer(pkt);
        }
        synchronized (sendSignal) { sendSignal.notifyAll(); }
    }

    String statusSummary() {
        UploadMode m = mode;
        if (m == UploadMode.OFF) return "off";
        String modeShort = m == UploadMode.MAP_ONLY ? "MAP only" : "MAP+SPaT";
        int pending = pendingMaps.size();
        String pendingPart = pending > 0 ? String.format(Locale.US, " queued=%d", pending) : "";
        return String.format(Locale.US, "%s  %s  sent MAP=%d SPaT=%d%s  (%s)",
                modeShort, state, sentMaps.get(), sentSpats.get(), pendingPart, nodeId);
    }

    private void runLoop() {
        long backoffMs = 3_000L;
        String packetTopic = "its/" + nodeId + "/packet";
        String statusTopic = "its/" + nodeId + "/status";
        String infoTopic = "its/" + nodeId + "/info";
        while (running) {
            SSLSocket sock = null;
            try {
                state = "connecting";
                SSLSocketFactory sf = (SSLSocketFactory) SSLSocketFactory.getDefault();
                sock = (SSLSocket) sf.createSocket();
                sock.connect(new InetSocketAddress(BROKER_HOST, BROKER_PORT), 10_000);
                sock.setSoTimeout(15_000);
                sock.startHandshake();
                activeSocket = sock;

                OutputStream out = sock.getOutputStream();
                InputStream in = sock.getInputStream();

                // MQTT 3.1.1 CONNECT with LWT on its/<nodeId>/status = "offline"
                out.write(buildMqttConnect(nodeId, statusTopic, "offline", 60));
                out.flush();
                readConnAck(in);

                // Announce online + minimal node info (matches official its-g5-receiver-firmware)
                out.write(buildMqttPublish(statusTopic, "online".getBytes(StandardCharsets.UTF_8), true));
                out.write(buildMqttPublish(infoTopic,
                        "{\"ver\":\"0.1\",\"hwv\":\"android-cv2x\"}".getBytes(StandardCharsets.UTF_8), false));
                out.flush();

                state = "connected";
                backoffMs = 3_000L;
                long lastActivityMs = System.currentTimeMillis();

                while (running && !sock.isClosed()) {
                    long now = System.currentTimeMillis();
                    PendingMap pm = pendingMaps.peekFirst();
                    if (pm != null) {
                        byte[] uper = hexToBytes(pm.uperHex);
                        if (uper != null && uper.length > 0) {
                            byte[] pkt = buildEtsiPacket(
                                    pm.id, pm.lat, pm.lon, true, uper, wifiSeq.getAndIncrement(), now);
                            out.write(buildMqttPublish(packetTopic, pkt, false));
                            out.flush();
                            sentMaps.incrementAndGet();
                            lastActivityMs = now;
                        }
                        pendingMaps.remove(pm.id, pm.uperHex);
                        continue;
                    }
                    byte[] spatPkt = spatQueue.poll();
                    if (spatPkt != null) {
                        out.write(buildMqttPublish(packetTopic, spatPkt, false));
                        out.flush();
                        sentSpats.incrementAndGet();
                        lastActivityMs = now;
                        continue;
                    }
                    if (now - lastActivityMs >= 45_000L) {
                        out.write(new byte[]{(byte) 0xC0, 0x00}); // PINGREQ
                        out.flush();
                        lastActivityMs = now;
                    }
                    // Drain any incoming PINGRESP / broker packets without blocking
                    while (in.available() > 0) {
                        if (in.read() < 0) throw new EOFException("broker closed");
                    }
                    synchronized (sendSignal) {
                        if (running && pendingMaps.size() == 0 && spatQueue.isEmpty()) {
                            sendSignal.wait(5_000L);
                        }
                    }
                }
            } catch (Exception e) {
                if (running) {
                    Log.w(TAG, "MQTT error: " + e.getMessage());
                    state = "retrying (" + (e.getClass().getSimpleName()) + ")";
                }
            } finally {
                if (sock != null) {
                    try {
                        if (!sock.isClosed()) {
                            sock.getOutputStream().write(new byte[]{(byte) 0xE0, 0x00}); // DISCONNECT
                            sock.getOutputStream().flush();
                        }
                    } catch (Exception ignored) { }
                    try { sock.close(); } catch (IOException ignored) { }
                }
                if (activeSocket == sock) activeSocket = null;
            }
            if (!running) break;
            try {
                Thread.sleep(backoffMs);
            } catch (InterruptedException ie) {
                break;
            }
            backoffMs = Math.min(30_000L, backoffMs * 2);
        }
    }

    // ── Synthetic ETSI ITS-G5 802.11 packet builder ──────────────────────────

    /** Deterministic locally-administered MAC: 02:<h0>:<h1>:<h2>:<iid_hi>:<iid_lo>. */
    static byte[] syntheticMac(int intersectionId) {
        byte[] hash;
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            hash = md.digest(("v2x-otm:" + intersectionId).getBytes(StandardCharsets.UTF_8));
        } catch (Exception e) {
            hash = new byte[]{(byte) 0x56, (byte) 0x32, (byte) 0x58};
        }
        return new byte[]{
                0x02,
                hash[0],
                hash[1],
                hash[2],
                (byte) ((intersectionId >> 8) & 0xff),
                (byte) (intersectionId & 0xff)
        };
    }

    /** 32-bit ETSI stationId derived from the synthetic MAC (matches V2X2MAP convention). */
    static int syntheticStationId(byte[] mac) {
        return ((mac[1] & 0xff) << 24)
                | ((mac[2] & 0xff) << 16)
                | ((mac[3] & 0xff) << 8)
                | (mac[5] & 0xff);
    }

    /**
     * Wrap verbatim J2735 SPAT or MapData UPER bytes into an 84-byte synthetic unsigned ETSI ITS-G5
     * IEEE 802.11 QoS Data frame ready for OpenTrafficMap's cits-wireshark-bridge (LINKTYPE 105).
     */
    static byte[] buildEtsiPacket(int intersectionId, double lat, double lon,
                                  boolean isMap, byte[] j2735UperBody, int seq, long epochMs) {
        byte[] mac = syntheticMac(intersectionId);
        int stationId = syntheticStationId(mac);
        int gnPayloadLen = 4 + 6 + j2735UperBody.length;
        int totalLen = 26 + 8 + 40 + gnPayloadLen;
        byte[] pkt = new byte[totalLen];
        int p = 0;

        // 1. IEEE 802.11 QoS Data header (26 bytes)
        pkt[p++] = (byte) 0x88; pkt[p++] = 0x00; // Frame Control: QoS Data
        pkt[p++] = 0x00; pkt[p++] = 0x00;        // Duration
        for (int i = 0; i < 6; i++) pkt[p++] = (byte) 0xff; // Addr1: broadcast
        System.arraycopy(mac, 0, pkt, p, 6); p += 6;        // Addr2: synthetic RSU MAC
        for (int i = 0; i < 6; i++) pkt[p++] = (byte) 0xff; // Addr3: wildcard BSSID
        int seqCtrl = (seq & 0x0fff) << 4;
        pkt[p++] = (byte) (seqCtrl & 0xff);
        pkt[p++] = (byte) ((seqCtrl >> 8) & 0xff);
        pkt[p++] = 0x00; pkt[p++] = 0x00;        // QoS Control

        // 2. LLC/SNAP header (8 bytes), EtherType 0x8947 = ETSI GeoNetworking
        pkt[p++] = (byte) 0xaa; pkt[p++] = (byte) 0xaa; pkt[p++] = 0x03;
        pkt[p++] = 0x00; pkt[p++] = 0x00; pkt[p++] = 0x00;
        pkt[p++] = (byte) 0x89; pkt[p++] = 0x47;

        // 3. ETSI GeoNetworking SHB (40 bytes, unsigned)
        // Basic header (4B): ver=1, NH=1 (Common), rsvd=0, LT=0x1a (6.5s), RHL=1
        pkt[p++] = 0x11; pkt[p++] = 0x00; pkt[p++] = 0x1a; pkt[p++] = 0x01;
        // Common header (8B): NH=2 (BTP-B), HT=5/HST=0 (SHB), TC=0x02, flags=0, PL(u16BE), MHL=1, rsvd=0
        pkt[p++] = 0x20; pkt[p++] = 0x50; pkt[p++] = 0x02; pkt[p++] = 0x00;
        pkt[p++] = (byte) ((gnPayloadLen >> 8) & 0xff);
        pkt[p++] = (byte) (gnPayloadLen & 0xff);
        pkt[p++] = 0x01; pkt[p++] = 0x00;
        // SHB Extended header (28B): GN_ADDR(8) + TST(4) + LAT(4) + LON(4) + PAI/S(2) + H(2) + rsvd(4)
        pkt[p++] = (byte) 0xbc; pkt[p++] = 0x00; // M=1, ST=15 (RSU)
        System.arraycopy(mac, 0, pkt, p, 6); p += 6;
        long tst = (epochMs - ETSI_EPOCH_MS + ETSI_LEAP_MS) & 0xffffffffL;
        putU32Be(pkt, p, tst); p += 4;
        putU32Be(pkt, p, Math.round(lat * 1e7)); p += 4;
        putU32Be(pkt, p, Math.round(lon * 1e7)); p += 4;
        pkt[p++] = (byte) 0x80; pkt[p++] = 0x00; // PAI=1, speed=0
        pkt[p++] = 0x00; pkt[p++] = 0x00;        // heading=0
        pkt[p++] = 0x00; pkt[p++] = 0x00; pkt[p++] = 0x00; pkt[p++] = 0x00;

        // 4. BTP-B (4 bytes): port 2003 = MAPEM, 2004 = SPATEM
        int port = isMap ? 2003 : 2004;
        pkt[p++] = (byte) ((port >> 8) & 0xff);
        pkt[p++] = (byte) (port & 0xff);
        pkt[p++] = 0x00; pkt[p++] = 0x00;

        // 5. ETSI ItsPduHeader (6 bytes): protocolVersion=2, messageID=5(MAPEM)|4(SPATEM), stationID
        pkt[p++] = 0x02;
        pkt[p++] = (byte) (isMap ? 5 : 4);
        putU32Be(pkt, p, stationId); p += 4;

        // 6. Verbatim ISO 19091 / SAE J2735 UPER body
        System.arraycopy(j2735UperBody, 0, pkt, p, j2735UperBody.length);
        return pkt;
    }

    private static void putU32Be(byte[] buf, int off, long v) {
        buf[off]     = (byte) ((v >> 24) & 0xff);
        buf[off + 1] = (byte) ((v >> 16) & 0xff);
        buf[off + 2] = (byte) ((v >> 8) & 0xff);
        buf[off + 3] = (byte) (v & 0xff);
    }

    static byte[] hexToBytes(String hex) {
        int n = hex.length();
        if (n == 0 || (n & 1) != 0) return null;
        byte[] out = new byte[n / 2];
        for (int i = 0; i < out.length; i++) {
            int hi = Character.digit(hex.charAt(2 * i), 16);
            int lo = Character.digit(hex.charAt(2 * i + 1), 16);
            if (hi < 0 || lo < 0) return null;
            out[i] = (byte) ((hi << 4) | lo);
        }
        return out;
    }

    // ── Minimal MQTT 3.1.1 packet encoders (QoS 0 publish-only) ──────────────

    static byte[] buildMqttConnect(String clientId, String willTopic, String willMsg, int keepAliveSec) {
        ByteArrayOutputStream vh = new ByteArrayOutputStream();
        writeMqttStr(vh, "MQTT");
        vh.write(4); // Protocol Level 4 (MQTT 3.1.1)
        // Connect flags: CleanSession(0x02) | WillFlag(0x04) | WillRetain(0x20)
        vh.write(0x26);
        vh.write((keepAliveSec >> 8) & 0xff);
        vh.write(keepAliveSec & 0xff);
        writeMqttStr(vh, clientId);
        writeMqttStr(vh, willTopic);
        writeMqttStr(vh, willMsg);
        return wrapMqttPacket(0x10, vh.toByteArray());
    }

    static byte[] buildMqttPublish(String topic, byte[] payload, boolean retain) {
        ByteArrayOutputStream body = new ByteArrayOutputStream(topic.length() + 2 + payload.length);
        writeMqttStr(body, topic);
        body.write(payload, 0, payload.length);
        return wrapMqttPacket(retain ? 0x31 : 0x30, body.toByteArray());
    }

    private static void writeMqttStr(ByteArrayOutputStream out, String s) {
        byte[] b = s.getBytes(StandardCharsets.UTF_8);
        out.write((b.length >> 8) & 0xff);
        out.write(b.length & 0xff);
        out.write(b, 0, b.length);
    }

    private static byte[] wrapMqttPacket(int fixedHeader, byte[] body) {
        ByteArrayOutputStream out = new ByteArrayOutputStream(body.length + 5);
        out.write(fixedHeader);
        int x = body.length;
        do {
            int digit = x & 0x7f;
            x >>>= 7;
            if (x > 0) digit |= 0x80;
            out.write(digit);
        } while (x > 0);
        out.write(body, 0, body.length);
        return out.toByteArray();
    }

    private static void readConnAck(InputStream in) throws IOException {
        int b0 = in.read();
        int b1 = in.read();
        int b2 = in.read();
        int b3 = in.read();
        if (b0 < 0 || b1 < 0 || b2 < 0 || b3 < 0) throw new EOFException("truncated CONNACK");
        if (b0 != 0x20 || b1 != 0x02) throw new IOException("unexpected MQTT response 0x" + Integer.toHexString(b0));
        if (b3 != 0x00) throw new IOException("MQTT CONNACK refused code=" + b3);
    }
}
