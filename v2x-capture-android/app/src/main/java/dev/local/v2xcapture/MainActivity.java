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
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Typeface;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelUuid;
import android.view.View;
import android.view.WindowManager;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.TextView;
import java.io.BufferedOutputStream;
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
import java.util.Objects;
import java.util.TreeMap;
import java.util.UUID;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/**
 * Records raw C-V2X captures (ITSQ records) from one or more V2X2MAP ESP32-C5 receivers over BLE,
 * and/or one ESPsoup receiver on USB-C (UsbLink), tagged with phone GPS. The V2X2MAP app must be
 * disconnected: each receiver serves one client.
 *
 * Output per receiver: Android/data/dev.local.v2xcapture/files/captures/<date-time>/<MAC or "usb">/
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
    private static final List<String> SHOWN_STATS = List.of(
            "cvhit", "cvq", "cvtx", "cvdec", "cvsnr", "cvlevel", "cvfloor",
            "bursts", "cp_rej", "scan_us", "cp_us", "drain_us", "ovr", "floor");

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final UiScale uiScale = new UiScale();
    private static final String USB_PERMISSION = "dev.local.v2xcapture.USB_PERMISSION";
    private LinearLayout rootCol;
    private TextView status;
    private Button toggle, intersectionsBtn, sizeBtn, overlayPreviewBtn;
    private CheckBox useUsb, saveRecording, rotateModes, overlayEnabled;
    private Spinner mt7921Preset;
    private ArrayAdapter<Mt7921Link.Preset> presetAdapter;
    private UsbManager usb;
    private ReceiverLink usbLink; // UI thread only
    private final Runnable usbRetry = this::connectUsb;
    private volatile boolean usbPermissionPending;
    private volatile boolean mt7921ForceUsbReset;
    private volatile int mt7921WatchdogResets;
    private static final int MAX_WATCHDOG_RESETS = 5;
    private boolean ble; // BLE scanning this session (off when Bluetooth is off and USB is used)
    private boolean pendingOpenDriveView, pendingEnableOverlay, pendingPreviewOverlay;

    private BluetoothAdapter adapter;
    private LocationManager locations;
    private volatile Location lastFix;

    private boolean recording;
    private File sessionDir;
    private String note = "idle";
    /** Receivers by BLE address; touched from BLE binder threads and the UI thread. */
    private final Map<String, Receiver> receivers = Collections.synchronizedMap(new TreeMap<>());

    /** One connected (or reconnecting) receiver and its optional recording files. */
    private final class Receiver implements UsbLink.Sink, Mt7921Link.Sink {
        final String addr;
        final boolean saveToDisk;
        final File dir;
        final ItsqParser parser = new ItsqParser();
        BluetoothGatt gatt;
        OutputStream raw, mt7921Cs16;
        PrintWriter records, stats, mt7921WinCsv;
        volatile String state = "connecting";
        long count, gaps, lastSeq = -1, bytes, mt7921CursorSamples, mt7921DiskDropped;
        Mt7921Timeline mt7921Timeline = new Mt7921Timeline();
        ThreadPoolExecutor mt7921DiskIo;
        long mt7921DiskWrites;
        byte[] zeroPad;
        String lastStats = "";

        Receiver(String addr, boolean saveToDisk) throws IOException {
            this.addr = addr;
            this.saveToDisk = saveToDisk;
            if (saveToDisk && sessionDir != null) {
                dir = new File(sessionDir, addr.replace(":", ""));
                if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("mkdirs failed: " + dir);
                raw = new FileOutputStream(new File(dir, "raw.bin"), true);
                records = writer("records.csv", "host_utc,seq,esp_uptime_s,mhz,sample_rate,samples,raw_offset,lat,lon,gps_acc_m,speed_mps");
                stats = writer("stats.csv", "host_utc,stats");
            } else {
                dir = null;
            }
        }

        private PrintWriter writer(String name, String header) throws IOException {
            File f = new File(dir, name);
            boolean fresh = !f.exists();
            PrintWriter w = new PrintWriter(new FileOutputStream(f, true), false, StandardCharsets.UTF_8);
            if (fresh) { w.println(header); w.flush(); }
            return w;
        }

        ReceiverLink link; // set for the USB receiver while its link runs; the link closes us when done

        private void writeRecordRow(Instant now, Location fix, long seq, double uptimeS, int mhz,
                                    long sampleRate, long samples, long rawOffset) {
            records.printf(Locale.US, "%s,%d,%.6f,%d,%d,%d,%d,%s,%s,%s,%s%n",
                    now, seq, uptimeS, mhz, sampleRate, samples, rawOffset,
                    fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLatitude()),
                    fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLongitude()),
                    fix == null ? "" : String.format(Locale.US, "%.0f", fix.getAccuracy()),
                    fix == null ? "" : String.format(Locale.US, "%.1f", fix.getSpeed()));
        }

        private void writeRecordRow(long seq, double uptimeS, int mhz, long sampleRate, long samples, long rawOffset) {
            writeRecordRow(Instant.now(), lastFix, seq, uptimeS, mhz, sampleRate, samples, rawOffset);
        }

        @Override
        public synchronized int onData(byte[] value) {
            if (saveToDisk) {
                if (raw == null) return 0;
                try {
                    raw.write(value);
                    raw.flush();
                } catch (IOException e) {
                    state = "write failed: " + e.getMessage();
                    return 0;
                }
            }
            bytes += value.length;
            List<ItsqParser.Record> done = parser.feed(value);
            for (ItsqParser.Record r : done) {
                LiveDecoder.offer(r); // decoded only while the drive view is in phone mode
                if (lastSeq >= 0 && r.seq != lastSeq + 1) gaps++;
                lastSeq = r.seq;
                count++;
                if (records != null) writeRecordRow(r.seq, r.uptimeUs / 1e6, r.mhz, r.sampleRate, r.samples, r.streamOffset);
            }
            if (records != null) records.flush();
            return done.size();
        }

        @Override
        public synchronized void onMt7921Burst(byte[] cs16, int samples, int rate, int burstId, long triggerUs,
                                               long winEnergy, long noiseFloor, int flags, int cpScoreQ8, int cs8Shift) {
            if (saveToDisk && records == null) return;
            LiveDecoder.offerCs16(cs16, rate, triggerUs);
            mt7921WatchdogResets = 0;
            int padSamples = (rate / 1000) * 8 / 5;
            int padBytes = padSamples * 4;
            int keepBytes = Math.max(0, Math.min(cs16.length, Math.min(samples * 4, padBytes)));
            long seq = Integer.toUnsignedLong(burstId);
            if (lastSeq >= 0 && seq != lastSeq + 1) gaps++;
            lastSeq = seq;
            count++;
            bytes += keepBytes;
            if (!saveToDisk) return;
            if (mt7921DiskIo == null) {
                mt7921DiskIo = new ThreadPoolExecutor(
                        1, 1, 0L, TimeUnit.MILLISECONDS,
                        new ArrayBlockingQueue<>(64),
                        r -> { Thread t = new Thread(r, "mt7921-disk"); t.setDaemon(true); return t; });
            }
            Instant now = Instant.now();
            Location fix = lastFix;
            double ratio = noiseFloor != 0 ? (double) winEnergy / (double) noiseFloor : 0.0;
            long monoNs = System.nanoTime();
            try {
                // Non-blocking enqueue so flash stalls never back-pressure the USB callback thread.
                mt7921DiskIo.execute(() -> writeMt7921BurstOnDisk(
                        cs16, keepBytes, padSamples, padBytes, rate, samples, seq, triggerUs, ratio, monoNs, now, fix));
            } catch (java.util.concurrent.RejectedExecutionException full) {
                mt7921DiskDropped++;
                gaps++;
            }
        }

        private void writeMt7921BurstOnDisk(byte[] cs16, int keepBytes, int padSamples, int padBytes,
                                            int rate, int samples, long seq, long triggerUs,
                                            double ratio, long monoNs, Instant now, Location fix) {
            try {
                if (mt7921Cs16 == null) {
                    File f = new File(dir, "mt7921.cs16");
                    if (mt7921CursorSamples == 0 && f.exists()) mt7921CursorSamples = f.length() / 4L;
                    mt7921Cs16 = new BufferedOutputStream(new FileOutputStream(f, true), 256 * 1024);
                    mt7921WinCsv = writer("mt7921.cs16.windows.csv", "sample,cp_peak,cp_contrast");
                }
                mt7921Cs16.write(cs16, 0, keepBytes);
                int rem = padBytes - keepBytes;
                if (rem > 0) {
                    if (zeroPad == null || zeroPad.length < rem) zeroPad = new byte[rem];
                    mt7921Cs16.write(zeroPad, 0, rem);
                }
                long winSample = mt7921Timeline.nextSampleIndex(triggerUs, rate, monoNs);
                mt7921WinCsv.printf(Locale.US, "%d,%.4f,%.4f%n", winSample, ratio, ratio - 1.0);
                writeRecordRow(now, fix, seq, triggerUs / 1e6, 5915, rate, samples, mt7921CursorSamples * 4L);
                mt7921CursorSamples += padSamples;
                // Keep cs16, windows.csv, and records.csv in 1:1 lockstep even on sudden car power-off.
                mt7921Cs16.flush();
                mt7921WinCsv.flush();
                records.flush();
            } catch (IOException e) {
                state = "write failed: " + e.getMessage();
            }
        }

        @Override
        public synchronized void onStats(String s) {
            if (stats != null) {
                stats.println(Instant.now() + ",\"" + s.trim() + "\"");
                stats.flush();
            }
            StringBuilder out = new StringBuilder();
            for (String kv : s.split(";")) {
                String k = kv.contains("=") ? kv.substring(0, kv.indexOf('=')) : kv;
                if (SHOWN_STATS.contains(k)) out.append(kv).append(' ');
            }
            lastStats = out.toString().trim();
        }

        @Override
        public void onState(String s) {
            state = s;
            android.util.Log.i("UsbLink", "state: " + s);
            synchronized (this) { // in the session's stats.csv too, so a start that never got going can be traced
                if (stats != null) { stats.println(Instant.now() + ",\"STATE " + s.replace('"', '\'') + "\""); stats.flush(); }
            }
            ui.post(MainActivity.this::render);
        }

        @Override
        public void onMt7921NeedsReset(boolean watchdog) {
            mt7921ForceUsbReset = true;
            if (watchdog) mt7921WatchdogResets++;
        }

        @Override
        public void onEnd() {
            close();
            ui.post(() -> {
                if (usbLink == link) usbLink = null;
                if (recording && useUsb.isChecked()) {
                    if (mt7921WatchdogResets >= MAX_WATCHDOG_RESETS) {
                        state = "MT7921 deaf floor persisted after " + MAX_WATCHDOG_RESETS + " resets; replug stick";
                    } else {
                        ui.postDelayed(usbRetry, 2000); // replugged / restart
                    }
                }
                render();
            });
        }

        synchronized void close() {
            if (mt7921DiskIo != null) {
                mt7921DiskIo.shutdown();
                try { mt7921DiskIo.awaitTermination(5, TimeUnit.SECONDS); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
                mt7921DiskIo = null;
            }
            if (gatt != null) try { gatt.close(); } catch (SecurityException ignored) { }
            gatt = null;
            try { if (raw != null) raw.close(); } catch (IOException ignored) { }
            try { if (mt7921Cs16 != null) { mt7921Cs16.flush(); mt7921Cs16.close(); } } catch (IOException ignored) { }
            if (records != null) { records.flush(); records.close(); }
            if (stats != null) stats.close();
            if (mt7921WinCsv != null) { mt7921WinCsv.flush(); mt7921WinCsv.close(); }
            raw = mt7921Cs16 = null;
            records = stats = mt7921WinCsv = null;
        }
    }

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        // plugged in while another screen (the drive view) was on top: the running instance takes it
        if (UsbManager.ACTION_USB_DEVICE_ATTACHED.equals(getIntent().getAction()) && !isTaskRoot()) { finish(); return; }
        adapter = getSystemService(BluetoothManager.class).getAdapter();
        locations = getSystemService(LocationManager.class);
        usb = getSystemService(UsbManager.class);
        IntentFilter usbEvents = new IntentFilter(UsbManager.ACTION_USB_DEVICE_ATTACHED);
        usbEvents.addAction(UsbManager.ACTION_USB_DEVICE_DETACHED);
        usbEvents.addAction(USB_PERMISSION);
        registerReceiver(usbReceiver, usbEvents, Context.RECEIVER_NOT_EXPORTED);
        uiScale.load(this);

        rootCol = new LinearLayout(this);
        rootCol.setOrientation(LinearLayout.VERTICAL);
        toggle = new Button(this);
        toggle.setText("Start recording");
        toggle.setOnClickListener(v -> { if (recording) stop(); else start(); });
        status = new TextView(this);
        status.setTypeface(Typeface.MONOSPACE);
        status.setTextIsSelectable(true);
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        scroll.addView(status);
        useUsb = new CheckBox(this);
        useUsb.setText("USB receiver (MT7921 stick or ESP32-C5 on USB-C)");
        useUsb.setChecked(true);
        saveRecording = new CheckBox(this);
        saveRecording.setText("Save recording to disk (uncheck for live Drive view only)");
        saveRecording.setChecked(getPreferences(MODE_PRIVATE).getBoolean("saveRecording", false));
        saveRecording.setOnCheckedChangeListener((box, on) -> {
            getPreferences(MODE_PRIVATE).edit().putBoolean("saveRecording", on).apply();
            updateToggleLabel();
        });
        rotateModes = new CheckBox(this);
        rotateModes.setText("Test: alternate capture modes every 30 s (V2XRX D1, gap-free V2XC)");
        rotateModes.setChecked(getPreferences(MODE_PRIVATE).getBoolean("rotateModes2", false));
        rotateModes.setOnCheckedChangeListener((box, on) -> getPreferences(MODE_PRIVATE).edit().putBoolean("rotateModes2", on).apply());
        mt7921Preset = new Spinner(this);
        presetAdapter = new ArrayAdapter<Mt7921Link.Preset>(
                this, android.R.layout.simple_spinner_dropdown_item, Mt7921Link.Preset.values()) {
            @Override
            public View getView(int pos, View convert, android.view.ViewGroup parent) {
                View v = super.getView(pos, convert, parent);
                if (v instanceof TextView) UiScale.applyTextPx((TextView) v, 14, UiScale.stableDensity(MainActivity.this), uiScale.controlsScale());
                return v;
            }

            @Override
            public View getDropDownView(int pos, View convert, android.view.ViewGroup parent) {
                View v = super.getDropDownView(pos, convert, parent);
                if (v instanceof TextView) UiScale.applyTextPx((TextView) v, 14, UiScale.stableDensity(MainActivity.this), uiScale.controlsScale());
                return v;
            }
        };
        mt7921Preset.setAdapter(presetAdapter);
        String savedPreset = getPreferences(MODE_PRIVATE).getString("mt7921Preset3", Mt7921Link.Preset.GATE1_40M.name());
        Mt7921Link.Preset initialPreset = Mt7921Link.Preset.GATE1_40M;
        try { initialPreset = Mt7921Link.Preset.valueOf(savedPreset); } catch (IllegalArgumentException ignored) { }
        mt7921Preset.setSelection(initialPreset.ordinal());
        mt7921Preset.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                Mt7921Link.Preset p = (Mt7921Link.Preset) parent.getItemAtPosition(pos);
                getPreferences(MODE_PRIVATE).edit().putString("mt7921Preset3", p.name()).apply();
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) { }
        });
        LinearLayout overlayRow = new LinearLayout(this);
        overlayRow.setOrientation(LinearLayout.HORIZONTAL);
        overlayRow.setGravity(android.view.Gravity.CENTER_VERTICAL);
        overlayEnabled = new CheckBox(this);
        overlayEnabled.setText("Auto-show HUD overlay (when approaching a signal)");
        boolean savedOverlay = getPreferences(MODE_PRIVATE).getBoolean("overlayEnabled", false);
        overlayEnabled.setChecked(savedOverlay && android.provider.Settings.canDrawOverlays(this));
        overlayEnabled.setOnCheckedChangeListener((box, on) -> onOverlayToggle(on));
        overlayPreviewBtn = new Button(this);
        overlayPreviewBtn.setAllCaps(false);
        overlayPreviewBtn.setOnClickListener(v -> toggleOverlayPreview());
        overlayRow.addView(overlayEnabled, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        overlayRow.addView(overlayPreviewBtn, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        LinearLayout actionRow = new LinearLayout(this);
        actionRow.setOrientation(LinearLayout.HORIZONTAL);
        intersectionsBtn = new Button(this);
        intersectionsBtn.setText("Drive view");
        intersectionsBtn.setOnClickListener(v -> openDriveView());
        sizeBtn = new Button(this);
        sizeBtn.setOnClickListener(v -> uiScale.showDialog(this, this::applyUiScale));
        actionRow.addView(intersectionsBtn, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        actionRow.addView(sizeBtn, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        rootCol.addView(toggle);
        rootCol.addView(useUsb);
        rootCol.addView(saveRecording);
        rootCol.addView(overlayRow);
        rootCol.addView(rotateModes);
        rootCol.addView(mt7921Preset);
        rootCol.addView(actionRow);
        rootCol.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
        setContentView(rootCol);
        updateToggleLabel();
        updateOverlayPreviewLabel();
        applyUiScale();
        render();
        if (overlayEnabled.isChecked()) {
            startOverlayService(false);
        }
        if (UsbManager.ACTION_USB_DEVICE_ATTACHED.equals(getIntent().getAction())
                && useUsb.isChecked()
                && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED) {
            start();
        }
    }

    private void onOverlayToggle(boolean on) {
        if (!on) {
            getPreferences(MODE_PRIVATE).edit().putBoolean("overlayEnabled", false).apply();
            stopOverlayService();
            updateOverlayPreviewLabel();
            return;
        }
        if (!android.provider.Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = true;
            overlayEnabled.setChecked(false);
            requestOverlayPermission();
            return;
        }
        getPreferences(MODE_PRIVATE).edit().putBoolean("overlayEnabled", true).apply();
        if (!recording && (useUsb.isChecked() || (adapter != null && adapter.isEnabled()))) {
            if (!start()) {
                pendingEnableOverlay = true;
                return;
            }
        }
        startOverlayService(false);
        updateOverlayPreviewLabel();
    }

    private void toggleOverlayPreview() {
        if (!android.provider.Settings.canDrawOverlays(this)) {
            pendingPreviewOverlay = true;
            requestOverlayPermission();
            return;
        }
        boolean wantPreview = !IntersectionOverlayService.previewActive;
        if (wantPreview) {
            if (!IntersectionOverlayService.running) {
                startOverlayService(true);
            } else {
                Intent i = new Intent(this, IntersectionOverlayService.class);
                i.setAction(IntersectionOverlayService.ACTION_SET_PREVIEW);
                i.putExtra(IntersectionOverlayService.EXTRA_PREVIEW, true);
                startService(i);
            }
        } else {
            if (overlayEnabled != null && overlayEnabled.isChecked()) {
                Intent i = new Intent(this, IntersectionOverlayService.class);
                i.setAction(IntersectionOverlayService.ACTION_SET_PREVIEW);
                i.putExtra(IntersectionOverlayService.EXTRA_PREVIEW, false);
                startService(i);
            } else {
                stopOverlayService();
            }
        }
        ui.postDelayed(this::updateOverlayPreviewLabel, 150);
    }

    private void requestOverlayPermission() {
        setNote("Enable 'Display over other apps' for V2X Capture to use the HUD overlay");
        Intent i = new Intent(android.provider.Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                android.net.Uri.parse("package:" + getPackageName()));
        try { startActivity(i); } catch (Exception ignored) { }
    }

    private void startOverlayService(boolean preview) {
        Intent i = new Intent(this, IntersectionOverlayService.class);
        i.setAction(IntersectionOverlayService.ACTION_START);
        i.putExtra(IntersectionOverlayService.EXTRA_PREVIEW, preview);
        startForegroundService(i);
    }

    private void stopOverlayService() {
        Intent i = new Intent(this, IntersectionOverlayService.class);
        i.setAction(IntersectionOverlayService.ACTION_STOP);
        try { startService(i); } catch (Exception ignored) { }
        try { stopService(new Intent(this, IntersectionOverlayService.class)); } catch (Exception ignored) { }
    }

    private void updateOverlayPreviewLabel() {
        if (overlayPreviewBtn != null) {
            overlayPreviewBtn.setText(IntersectionOverlayService.previewActive ? "Hide preview" : "Preview HUD");
        }
    }

    private void updateToggleLabel() {
        if (toggle == null) return;
        boolean save = saveRecording != null && saveRecording.isChecked();
        if (recording) toggle.setText(sessionDir != null ? "Stop recording" : "Stop live");
        else toggle.setText(save ? "Start recording" : "Start live (no save)");
    }

    private void openDriveView() {
        if (!recording && (useUsb.isChecked() || (adapter != null && adapter.isEnabled()))) {
            pendingOpenDriveView = true;
            if (!start()) return; // waiting for runtime permission callback
            pendingOpenDriveView = false;
        }
        startActivity(new android.content.Intent(this, IntersectionsActivity.class));
    }

    @Override
    protected void onResume() {
        super.onResume();
        uiScale.load(this);
        applyUiScale();
        if (pendingEnableOverlay && android.provider.Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = false;
            if (overlayEnabled != null) overlayEnabled.setChecked(true);
        }
        if (pendingPreviewOverlay && android.provider.Settings.canDrawOverlays(this)) {
            pendingPreviewOverlay = false;
            toggleOverlayPreview();
        }
        updateOverlayPreviewLabel();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applyUiScale();
    }

    private void applyUiScale() {
        if (rootCol == null) return;
        float density = UiScale.stableDensity(this);
        float cScale = uiScale.controlsScale();
        int pad = UiScale.ipx(10, density, cScale);
        rootCol.setPadding(pad, pad, pad, pad);
        int btnMinH = UiScale.ipx(40, density, cScale);
        for (Button btn : new Button[]{toggle, intersectionsBtn, sizeBtn, overlayPreviewBtn}) {
            if (btn == null) continue;
            UiScale.applyTextPx(btn, 14, density, cScale);
            btn.setMinHeight(btnMinH);
            btn.setMinimumHeight(btnMinH);
        }
        sizeBtn.setText("Display size " + UiScale.pct(uiScale.getOverall()));
        UiScale.applyTextPx(useUsb, 13, density, cScale);
        if (saveRecording != null) UiScale.applyTextPx(saveRecording, 13, density, cScale);
        if (overlayEnabled != null) UiScale.applyTextPx(overlayEnabled, 13, density, cScale);
        UiScale.applyTextPx(rotateModes, 13, density, cScale);
        UiScale.applyTextPx(status, 13, density, cScale);
        if (presetAdapter != null) presetAdapter.notifyDataSetChanged();
        if (IntersectionOverlayService.running) {
            Intent i = new Intent(this, IntersectionOverlayService.class);
            i.setAction(IntersectionOverlayService.ACTION_REFRESH_SCALE);
            try { startService(i); } catch (Exception ignored) { }
        }
    }

    // ── start / stop ─────────────────────────────────────────────────────

    private boolean start() {
        ble = adapter != null && adapter.isEnabled();
        String[] needed = ble ? PERMS : new String[]{Manifest.permission.ACCESS_FINE_LOCATION};
        for (String p : needed) {
            if (checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(needed, 1);
                return false;
            }
        }
        if (!ble && !useUsb.isChecked()) { setNote("turn Bluetooth on first"); return false; }
        boolean save = saveRecording != null && saveRecording.isChecked();
        if (save) {
            String ts = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
            sessionDir = new File(getExternalFilesDir(null), "captures/" + ts);
        } else {
            sessionDir = null;
        }
        receivers.clear();
        mt7921ForceUsbReset = false;
        mt7921WatchdogResets = 0;
        usbPermissionPending = false;
        recording = true;
        updateToggleLabel();
        try {
            locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0, gpsListener, Looper.getMainLooper());
        } catch (SecurityException ignored) { }
        if (ble) scan(); else setNote(save ? "recording USB receiver only" : "live USB receiver (not saving)");
        if (useUsb.isChecked()) connectUsb();
        ui.postDelayed(statsPoll, 5000);
        ui.postDelayed(tick, 1000);
        return true;
    }

    private void stop() {
        recording = false;
        usbPermissionPending = false;
        updateToggleLabel();
        ui.removeCallbacks(statsPoll);
        ui.removeCallbacks(rescan);
        ui.removeCallbacks(tick);
        ui.removeCallbacks(usbRetry);
        locations.removeUpdates(gpsListener);
        stopScan();
        synchronized (receivers) {
            for (Receiver r : receivers.values()) {
                if (r.link != null && r.link.isAlive()) r.link.requestStop(); // sends STOP, then closes r
                else { r.close(); r.state = "stopped"; }
            }
        }
        setNote("stopped");
    }

    @Override
    protected void onDestroy() {
        if (recording) stop();
        if (usb != null) unregisterReceiver(usbReceiver);
        super.onDestroy();
    }

    @Override
    protected void onNewIntent(Intent intent) { // plugged in while this screen was on top (singleTop)
        super.onNewIntent(intent);
        setIntent(intent);
        if (recording && useUsb.isChecked()) {
            connectUsb();
        } else if (UsbManager.ACTION_USB_DEVICE_ATTACHED.equals(intent.getAction())
                && useUsb.isChecked()
                && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED) {
            start();
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] perms, int[] results) {
        for (int r : results) if (r != PackageManager.PERMISSION_GRANTED) {
            pendingOpenDriveView = false;
            pendingEnableOverlay = false;
            setNote("permissions denied");
            return;
        }
        boolean started = start();
        if (started && pendingOpenDriveView) {
            pendingOpenDriveView = false;
            startActivity(new android.content.Intent(this, IntersectionsActivity.class));
        }
        if (started && pendingEnableOverlay && android.provider.Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = false;
            startOverlayService(false);
            updateOverlayPreviewLabel();
        }
    }

    // ── USB ──────────────────────────────────────────────────────────────

    private static boolean isUsbReceiver(UsbDevice d) {
        return UsbLink.isReceiver(d) || Mt7921Link.isReceiver(d);
    }

    /** Start the USB receiver if one is plugged in, asking for permission first if needed. */
    private void connectUsb() {
        if (!recording || usbLink != null || usb == null) return;
        UsbDevice dev = null;
        for (UsbDevice d : usb.getDeviceList().values()) {
            if (Mt7921Link.isReceiver(d)) { dev = d; break; }
            if (dev == null && UsbLink.isReceiver(d)) dev = d;
        }
        if (dev == null) return;
        if (!usb.hasPermission(dev)) {
            if (usbPermissionPending) return;
            usbPermissionPending = true;
            Intent i = new Intent(USB_PERMISSION).setPackage(getPackageName());
            usb.requestPermission(dev, PendingIntent.getBroadcast(this, 0, i, PendingIntent.FLAG_MUTABLE));
            return;
        }
        usbPermissionPending = false;
        boolean save = sessionDir != null;
        Receiver r;
        synchronized (receivers) {
            Receiver old = receivers.get("usb");
            try {
                r = new Receiver("usb", save);
            } catch (IOException e) {
                setNote("cannot open files for usb: " + e.getMessage());
                return;
            }
            if (old != null && old.saveToDisk == r.saveToDisk && Objects.equals(old.dir, r.dir)) {
                r.count = old.count;
                r.gaps = old.gaps;
                r.lastSeq = old.lastSeq;
                r.bytes = old.bytes;
                r.mt7921CursorSamples = old.mt7921CursorSamples;
                r.mt7921Timeline = old.mt7921Timeline;
                r.mt7921Timeline.onReconnect();
            }
            receivers.put("usb", r);
        }
        ReceiverLink l;
        if (Mt7921Link.isReceiver(dev)) {
            Mt7921Link.Preset preset = (Mt7921Link.Preset) mt7921Preset.getSelectedItem();
            boolean forceReset = mt7921ForceUsbReset;
            mt7921ForceUsbReset = false;
            r.state = forceReset ? "resetting MT7921 USB" : "opening MT7921";
            l = new Mt7921Link(usb, dev, r, preset, forceReset);
        } else {
            r.state = "opening USB";
            l = new UsbLink(usb, dev, r, rotateModes.isChecked() ? UsbLink.TEST_MODES : new String[]{"V2XC"});
        }
        usbLink = r.link = l;
        l.start();
        render();
    }

    private final BroadcastReceiver usbReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent i) {
            UsbDevice dev = i.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice.class);
            if (!isUsbReceiver(dev)) return;
            if (UsbManager.ACTION_USB_DEVICE_DETACHED.equals(i.getAction())) {
                usbPermissionPending = false;
                if (usbLink != null && dev.equals(usbLink.getDevice())) usbLink.detach(); // files closed by the link
            } else if (USB_PERMISSION.equals(i.getAction())) {
                usbPermissionPending = false;
                if (!i.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) {
                    setNote("USB permission denied");
                } else if (recording && useUsb.isChecked()) {
                    connectUsb();
                }
            } else if (recording && useUsb.isChecked()) {
                connectUsb();
            }
            render();
        }
    };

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
                    boolean save = sessionDir != null;
                    if (r == null) { r = new Receiver(addr, save); receivers.put(addr, r); }
                    else { r.close(); Receiver fresh = new Receiver(addr, save); fresh.count = r.count; fresh.gaps = r.gaps;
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
                sessionDir == null ? (recording ? "not saving (live only)" : "-") : sessionDir.getAbsolutePath()));
        if (!recording && useUsb.isChecked() && usb != null) {
            for (UsbDevice d : usb.getDeviceList().values()) {
                if (Mt7921Link.isReceiver(d)) sb.append("\n\nMT7921 USB receiver plugged in.");
                else if (UsbLink.isReceiver(d)) sb.append("\n\nESP32-C5 USB receiver plugged in.");
            }
        }
        status.setText(sb.toString());
    }
}
