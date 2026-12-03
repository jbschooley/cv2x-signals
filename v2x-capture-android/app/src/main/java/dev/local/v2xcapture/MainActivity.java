package dev.local.v2xcapture;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothGattCharacteristic;
import android.bluetooth.BluetoothGattDescriptor;
import android.bluetooth.BluetoothGattService;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.bluetooth.le.ScanCallback;
import android.bluetooth.le.ScanFilter;
import android.bluetooth.le.ScanResult;
import android.bluetooth.le.ScanSettings;
import android.content.pm.PackageManager;
import android.graphics.Typeface;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelUuid;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.time.Instant;
import java.util.Collections;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.UUID;

/**
 * Records raw C-V2X captures (ITSQ records) from one or more V2X2MAP ESP32-C5 receivers over BLE,
 * tagged with phone GPS. The V2X2MAP app must be disconnected: each receiver serves one client.
 *
 * Output per receiver: Android/data/dev.local.v2xcapture/files/captures/<date-time>/<MAC>/
 *   raw.bin, records.csv (one row per capture), stats.csv (receiver C-V2X stats every 5 s)
 */
public class MainActivity extends Activity {
    private static final UUID SVC = UUID.fromString("b6e57e90-12d8-4a47-9b21-3f0000000001");
    private static final UUID DATA = UUID.fromString("b6e57e90-12d8-4a47-9b21-3f0000000002");
    private static final UUID STATS = UUID.fromString("b6e57e90-12d8-4a47-9b21-3f0000000008");
    private static final UUID CCCD = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");
    private static final String[] PERMS = {
            Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT,
            Manifest.permission.ACCESS_FINE_LOCATION};
    private static final List<String> SHOWN_STATS = List.of("cvhit", "cvq", "cvtx", "cvdec", "cvsnr", "cvlevel", "cvfloor");

    private final Handler ui = new Handler(Looper.getMainLooper());
    private TextView status;
    private Button toggle;

    private BluetoothAdapter adapter;
    private LocationManager locations;
    private volatile Location lastFix;

    private boolean recording;
    private File sessionDir;
    private String note = "idle";
    /** Receivers by BLE address; touched from BLE binder threads and the UI thread. */
    private final Map<String, Receiver> receivers = Collections.synchronizedMap(new TreeMap<>());

    /** One connected (or reconnecting) receiver and its files. */
    private final class Receiver {
        final String addr;
        final File dir;
        final ItsqParser parser = new ItsqParser();
        BluetoothGatt gatt;
        OutputStream raw;
        PrintWriter records, stats;
        String state = "connecting";
        long count, gaps, lastSeq = -1, bytes;
        String lastStats = "";

        Receiver(String addr) throws IOException {
            this.addr = addr;
            dir = new File(sessionDir, addr.replace(":", ""));
            if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("mkdirs failed: " + dir);
            raw = new FileOutputStream(new File(dir, "raw.bin"), true);
            records = writer("records.csv", "host_utc,seq,esp_uptime_s,mhz,sample_rate,samples,raw_offset,lat,lon,gps_acc_m,speed_mps");
            stats = writer("stats.csv", "host_utc,stats");
        }

        private PrintWriter writer(String name, String header) throws IOException {
            File f = new File(dir, name);
            boolean fresh = !f.exists();
            PrintWriter w = new PrintWriter(new FileOutputStream(f, true), false, StandardCharsets.UTF_8);
            if (fresh) { w.println(header); w.flush(); }
            return w;
        }

        synchronized void onData(byte[] value) {
            if (raw == null) return;
            try {
                raw.write(value);
                raw.flush();
            } catch (IOException e) {
                state = "write failed: " + e.getMessage();
                return;
            }
            bytes += value.length;
            Location fix = lastFix;
            for (ItsqParser.Record r : parser.feed(value)) {
                LiveDecoder.offer(r); // decoded only while the drive view is in phone mode
                if (lastSeq >= 0 && r.seq != lastSeq + 1) gaps++;
                lastSeq = r.seq;
                count++;
                records.printf(Locale.US, "%s,%d,%.6f,%d,%d,%d,%d,%s,%s,%s,%s%n",
                        Instant.now(), r.seq, r.uptimeUs / 1e6, r.mhz, r.sampleRate, r.samples, r.streamOffset,
                        fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLatitude()),
                        fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLongitude()),
                        fix == null ? "" : String.format(Locale.US, "%.0f", fix.getAccuracy()),
                        fix == null ? "" : String.format(Locale.US, "%.1f", fix.getSpeed()));
            }
            records.flush();
        }

        synchronized void onStats(String s) {
            if (stats == null) return;
            stats.println(Instant.now() + ",\"" + s.trim() + "\"");
            stats.flush();
            StringBuilder out = new StringBuilder();
            for (String kv : s.split(";")) {
                String k = kv.contains("=") ? kv.substring(0, kv.indexOf('=')) : kv;
                if (SHOWN_STATS.contains(k)) out.append(kv).append(' ');
            }
            lastStats = out.toString().trim();
        }

        synchronized void close() {
            if (gatt != null) try { gatt.close(); } catch (SecurityException ignored) { }
            gatt = null;
            try { if (raw != null) raw.close(); } catch (IOException ignored) { }
            if (records != null) records.close();
            if (stats != null) stats.close();
            raw = null;
            records = stats = null;
        }
    }

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        adapter = getSystemService(BluetoothManager.class).getAdapter();
        locations = getSystemService(LocationManager.class);

        LinearLayout col = new LinearLayout(this);
        col.setOrientation(LinearLayout.VERTICAL);
        col.setPadding(32, 48, 32, 32);
        toggle = new Button(this);
        toggle.setText("Start recording");
        toggle.setOnClickListener(v -> { if (recording) stop(); else start(); });
        status = new TextView(this);
        status.setTypeface(Typeface.MONOSPACE);
        status.setTextSize(13);
        status.setTextIsSelectable(true);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(status);
        Button intersections = new Button(this);
        intersections.setText("Drive view");
        intersections.setOnClickListener(v -> startActivity(new android.content.Intent(this, IntersectionsActivity.class)));
        col.addView(toggle);
        col.addView(intersections);
        col.addView(scroll);
        setContentView(col);
        render();
    }

    // ── start / stop ─────────────────────────────────────────────────────

    private void start() {
        for (String p : PERMS) {
            if (checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(PERMS, 1);
                return;
            }
        }
        if (adapter == null || !adapter.isEnabled()) { setNote("turn Bluetooth on first"); return; }
        String ts = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
        sessionDir = new File(getExternalFilesDir(null), "captures/" + ts);
        recording = true;
        toggle.setText("Stop recording");
        try {
            locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0, gpsListener, Looper.getMainLooper());
        } catch (SecurityException ignored) { }
        scan();
        ui.postDelayed(statsPoll, 5000);
        ui.postDelayed(tick, 1000);
    }

    private void stop() {
        recording = false;
        toggle.setText("Start recording");
        ui.removeCallbacks(statsPoll);
        ui.removeCallbacks(rescan);
        ui.removeCallbacks(tick);
        locations.removeUpdates(gpsListener);
        stopScan();
        synchronized (receivers) {
            for (Receiver r : receivers.values()) { r.close(); r.state = "stopped"; }
        }
        setNote("stopped");
    }

    @Override
    protected void onDestroy() {
        if (recording) stop();
        super.onDestroy();
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] perms, int[] results) {
        for (int r : results) if (r != PackageManager.PERMISSION_GRANTED) { setNote("permissions denied"); return; }
        start();
    }

    // ── BLE ──────────────────────────────────────────────────────────────

    /** Keeps scanning while recording, so every receiver in range gets connected (and reconnected). */
    private void scan() {
        setNote("scanning for receivers…");
        ScanFilter f = new ScanFilter.Builder().setServiceUuid(new ParcelUuid(SVC)).build();
        ScanSettings s = new ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build();
        try {
            adapter.getBluetoothLeScanner().startScan(Collections.singletonList(f), s, scanCb);
        } catch (SecurityException e) {
            setNote("scan not permitted");
        }
    }

    private void stopScan() {
        try { adapter.getBluetoothLeScanner().stopScan(scanCb); } catch (SecurityException | NullPointerException ignored) { }
    }

    private final Runnable rescan = () -> { if (recording) { stopScan(); scan(); } };

    private final ScanCallback scanCb = new ScanCallback() {
        @Override
        public void onScanResult(int type, ScanResult res) {
            if (!recording) return;
            String addr = res.getDevice().getAddress();
            Receiver r;
            synchronized (receivers) {
                r = receivers.get(addr);
                if (r != null && r.gatt != null) return; // already connected or connecting
                try {
                    if (r == null) { r = new Receiver(addr); receivers.put(addr, r); }
                    else { r.close(); Receiver fresh = new Receiver(addr); fresh.count = r.count; fresh.gaps = r.gaps;
                           fresh.lastSeq = r.lastSeq; fresh.bytes = r.bytes; receivers.put(addr, fresh); r = fresh; }
                } catch (IOException e) {
                    setNote("cannot open files for " + addr + ": " + e.getMessage());
                    return;
                }
                r.state = "connecting";
                try {
                    r.gatt = res.getDevice().connectGatt(MainActivity.this, false, gattCb, BluetoothDevice.TRANSPORT_LE);
                } catch (SecurityException e) {
                    r.state = "connect not permitted";
                }
            }
            ui.post(MainActivity.this::render);
        }

        @Override
        public void onScanFailed(int err) {
            setNote("scan failed (" + err + "), retrying");
            ui.postDelayed(rescan, 3000);
        }
    };

    private Receiver of(BluetoothGatt g) { return receivers.get(g.getDevice().getAddress()); }

    private final BluetoothGattCallback gattCb = new BluetoothGattCallback() {
        @Override
        public void onConnectionStateChange(BluetoothGatt g, int st, int newState) {
            Receiver r = of(g);
            if (r == null) return;
            try {
                if (newState == BluetoothProfile.STATE_CONNECTED) {
                    r.state = "connected, setting MTU";
                    g.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH);
                    g.requestMtu(517);
                } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                    synchronized (r) {
                        if (r.gatt == g) { try { g.close(); } catch (SecurityException ignored) { } r.gatt = null; }
                    }
                    r.state = recording ? "disconnected, reconnecting…" : "disconnected";
                    if (recording) ui.postDelayed(rescan, 2000);
                }
            } catch (SecurityException e) {
                r.state = "BLE not permitted";
            }
            ui.post(MainActivity.this::render);
        }

        @Override
        public void onMtuChanged(BluetoothGatt g, int mtu, int st) {
            Receiver r = of(g);
            if (r != null) r.state = "MTU " + mtu + ", discovering";
            try { g.discoverServices(); } catch (SecurityException ignored) { }
        }

        @Override
        public void onServicesDiscovered(BluetoothGatt g, int st) {
            Receiver r = of(g);
            BluetoothGattService svc = g.getService(SVC);
            BluetoothGattCharacteristic data = svc == null ? null : svc.getCharacteristic(DATA);
            if (data == null) { if (r != null) r.state = "receiver service not found"; return; }
            try {
                g.setCharacteristicNotification(data, true);
                g.writeDescriptor(data.getDescriptor(CCCD), BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE);
            } catch (SecurityException ignored) { }
        }

        @Override
        public void onDescriptorWrite(BluetoothGatt g, BluetoothGattDescriptor d, int st) {
            Receiver r = of(g);
            if (r != null) r.state = st == BluetoothGatt.GATT_SUCCESS ? "receiving" : "subscribe failed (" + st + ")";
            ui.post(MainActivity.this::render);
        }

        @Override
        public void onCharacteristicChanged(BluetoothGatt g, BluetoothGattCharacteristic c, byte[] value) {
            Receiver r = of(g);
            if (r != null && DATA.equals(c.getUuid())) r.onData(value);
        }

        @Override
        public void onCharacteristicRead(BluetoothGatt g, BluetoothGattCharacteristic c, byte[] value, int st) {
            Receiver r = of(g);
            if (r != null && STATS.equals(c.getUuid()) && st == BluetoothGatt.GATT_SUCCESS) {
                r.onStats(new String(value, StandardCharsets.UTF_8));
            }
        }
    };

    private final Runnable statsPoll = new Runnable() {
        @Override
        public void run() {
            synchronized (receivers) {
                for (Receiver r : receivers.values()) {
                    BluetoothGatt g = r.gatt;
                    BluetoothGattService svc = g == null ? null : g.getService(SVC);
                    if (svc != null && svc.getCharacteristic(STATS) != null) {
                        try { g.readCharacteristic(svc.getCharacteristic(STATS)); } catch (SecurityException ignored) { }
                    }
                }
            }
            if (recording) ui.postDelayed(this, 5000);
        }
    };

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            render();
            if (recording) ui.postDelayed(this, 1000);
        }
    };

    private final LocationListener gpsListener = loc -> lastFix = loc;

    // ── UI ───────────────────────────────────────────────────────────────

    private void setNote(String s) {
        note = s;
        ui.post(this::render);
    }

    private void render() {
        Location fix = lastFix;
        StringBuilder sb = new StringBuilder();
        sb.append(String.format(Locale.US, "%s%ngps  %s%n", note,
                fix == null ? "no fix" : String.format(Locale.US, "%.5f, %.5f ±%.0fm", fix.getLatitude(), fix.getLongitude(), fix.getAccuracy())));
        synchronized (receivers) {
            if (receivers.isEmpty()) sb.append("\nno receivers yet\n");
            for (Receiver r : receivers.values()) {
                sb.append(String.format(Locale.US,
                        "%n── %s ──%nstate    %s%nrecords  %d   seq gaps %d   last seq %s%nbytes    %d%n%s%n",
                        r.addr, r.state, r.count, r.gaps, r.lastSeq < 0 ? "-" : String.valueOf(r.lastSeq), r.bytes,
                        r.lastStats.isEmpty() ? "stats -" : r.lastStats.replace(' ', '\n')));
            }
        }
        sb.append(String.format(Locale.US, "%nfiles%n%s%n%nClose the V2X2MAP app first: each receiver only serves one connection.",
                sessionDir == null ? "-" : sessionDir.getAbsolutePath()));
        status.setText(sb.toString());
    }
}
