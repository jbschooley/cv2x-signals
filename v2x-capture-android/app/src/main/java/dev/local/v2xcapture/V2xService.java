package dev.local.v2xcapture;

import android.Manifest;
import android.app.KeyguardManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.bluetooth.BluetoothAdapter;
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
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.ParcelUuid;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
import org.json.JSONException;
import org.json.JSONObject;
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
 * Foreground receiver service owning USB (MT7921 / ESP32-C5) and BLE C-V2X links, optional disk
 * capture, GPS logging, and feeding LiveDecoder. Because the receiver lives in this service rather
 * than MainActivity, swiping the app away from Recents does not stop live reception or the HUD.
 */
public class V2xService extends Service {
    static final String ACTION_START = "dev.local.v2xcapture.V2X_START";
    static final String ACTION_STOP = "dev.local.v2xcapture.V2X_STOP";
    static final String ACTION_USB_ATTACHED = "dev.local.v2xcapture.V2X_USB_ATTACHED";

    static final String PREFS = "MainActivity";
    static final String KEY_USE_USB = "useUsb";
    static final String KEY_RECORDING_MODE = "recordingMode";
    static final String KEY_SAVE_RECORDING = "saveRecording";
    static final String KEY_ROTATE_MODES = "rotateModes2";
    static final String KEY_MT7921_PRESET = "mt7921Preset3";
    static final String KEY_OVERLAY_ENABLED = "overlayEnabled";

    private static final String CHANNEL_ID = "v2x_receiver";
    private static final int NOTIF_ID = 4202;
    private static final String USB_PERMISSION = "dev.local.v2xcapture.USB_PERMISSION";
    private static final UUID SVC = UUID.fromString("0000cafe-0000-1000-8000-00805f9b34fb");
    private static final UUID DATA = UUID.fromString("0000caf1-0000-1000-8000-00805f9b34fb");
    private static final UUID STATS = UUID.fromString("0000caf2-0000-1000-8000-00805f9b34fb");
    private static final UUID CCCD = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");
    private static final List<String> SHOWN_STATS = List.of(
            "cvhit", "cvq", "cvtx", "cvdec", "cvsnr", "cvlevel", "cvfloor",
            "bursts", "cp_rej", "scan_us", "cp_us", "drain_us", "ovr", "floor");
    private static final int MAX_WATCHDOG_RESETS = 5;
    static final long USB_PERMISSION_TIMEOUT_MS = 30_000L;

    interface StatusListener {
        void onStatusChanged();
    }

    /**
     * Pure gate deciding whether to call UsbManager.requestPermission() now:
     * never fire into the void while the screen is off/locked (cold boot at 4 AM), and expire any
     * dropped request after USB_PERMISSION_TIMEOUT_MS so it can't stay wedged all day.
     */
    static boolean shouldRequestUsbPermission(boolean interactive, boolean locked,
                                              boolean pending, long elapsedSinceAskMs,
                                              boolean deniedThisWake) {
        if (!interactive || locked || deniedThisWake) return false;
        return !pending || elapsedSinceAskMs >= USB_PERMISSION_TIMEOUT_MS;
    }

    static void retryUsbIfNeeded() {
        V2xService svc = instance;
        if (svc != null && active && svc.useUsb && svc.usbLink == null) {
            svc.usbPermissionPending = false;
            svc.usbPermissionDeniedThisWake = false;
            svc.ui.post(svc::connectUsb);
        }
    }

    static volatile boolean active = false;
    static volatile boolean savingToDisk = false;
    static volatile CaptureGuardrails.RecordingMode activeMode = CaptureGuardrails.RecordingMode.DECODED_ONLY;
    private static volatile V2xService instance;
    private static volatile StatusListener statusListener;

    static void setStatusListener(StatusListener l) {
        statusListener = l;
    }

    static String formatStatus(Context ctx, boolean useUsbChecked) {
        V2xService svc = instance;
        if (svc != null) {
            return svc.buildStatusText(useUsbChecked);
        }
        StringBuilder sb = new StringBuilder();
        sb.append("idle\ngps  no fix\n\nno receivers yet\n\nfiles\n-\n\nClose the V2X2MAP app first: each receiver only serves one connection.");
        appendUsbHint(ctx, sb, useUsbChecked);
        return sb.toString();
    }

    private static void appendUsbHint(Context ctx, StringBuilder sb, boolean useUsbChecked) {
        if (!useUsbChecked || ctx == null) return;
        UsbManager um = ctx.getSystemService(UsbManager.class);
        if (um == null) return;
        for (UsbDevice d : um.getDeviceList().values()) {
            if (Mt7921Link.isReceiver(d)) { sb.append("\n\nMT7921 USB receiver plugged in."); break; }
            else if (UsbLink.isReceiver(d)) { sb.append("\n\nESP32-C5 USB receiver plugged in."); break; }
        }
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private UsbManager usb;
    private BluetoothAdapter adapter;
    private LocationManager locations;
    private ReceiverLink usbLink;
    private final Runnable usbRetry = this::connectUsb;
    private volatile boolean usbPermissionPending;
    private volatile long usbPermissionAskedAtMs;
    private volatile boolean usbPermissionDeniedThisWake;
    private volatile boolean mt7921ForceUsbReset;
    private volatile int mt7921WatchdogResets;
    private boolean ble;
    private boolean useUsb = true;
    private boolean rotateModes;
    private Mt7921Link.Preset preset = Mt7921Link.Preset.GATE1_40M;
    private CaptureGuardrails guardrails = new CaptureGuardrails(CaptureGuardrails.RecordingMode.DECODED_ONLY, 0);
    private final Object decodedLogLock = new Object();
    private PrintWriter decodedLog, gpsLog;
    private long decodedSpatCount, decodedMapCount, decodedCv2xCount, decodedDsrcCount, lastGpsLogMs;
    private OpenTrafficMapUploader otmUploader;
    private volatile Location lastFix;
    private File sessionDir;
    private String note = "idle";
    private final Map<String, Receiver> receivers = Collections.synchronizedMap(new TreeMap<>());

    private final class Receiver implements UsbLink.Sink, Mt7921Link.Sink {
        final String addr;
        final boolean saveLogs;
        final boolean saveRawIq;
        final File dir;
        final ItsqParser parser = new ItsqParser();
        BluetoothGatt gatt;
        OutputStream raw, mt7921Cs16;
        PrintWriter records, stats, mt7921WinCsv;
        volatile String state = "connecting";
        long count, gaps, lastSeq = -1, bytes, mt7921CursorSamples, mt7921DiskDropped, lastStatsLogMs;
        Mt7921Timeline mt7921Timeline = new Mt7921Timeline();
        ThreadPoolExecutor mt7921DiskIo;
        byte[] zeroPad;
        String lastStats = "";
        ReceiverLink link;

        Receiver(String addr, boolean saveLogs, boolean saveRawIq) throws IOException {
            this.addr = addr;
            this.saveLogs = saveLogs;
            this.saveRawIq = saveRawIq;
            if (saveLogs && sessionDir != null) {
                dir = new File(sessionDir, addr.replace(":", ""));
                if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("mkdirs failed: " + dir);
                stats = writer("stats.csv", "host_utc,stats");
                if (saveRawIq) {
                    raw = new FileOutputStream(new File(dir, "raw.bin"), true);
                    records = writer("records.csv", "host_utc,seq,esp_uptime_s,mhz,sample_rate,samples,raw_offset,lat,lon,gps_acc_m,speed_mps");
                }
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

        private void writeRecordRow(Instant now, Location fix, long seq, double uptimeS, int mhz,
                                    long sampleRate, long samples, long rawOffset) {
            records.printf(Locale.US, "%s,%d,%.6f,%d,%d,%d,%d,%s,%s,%s,%s%n",
                    now, seq, uptimeS, mhz, sampleRate, samples, rawOffset,
                    fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLatitude()),
                    fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLongitude()),
                    fix == null ? "" : String.format(Locale.US, "%.0f", fix.getAccuracy()),
                    fix == null ? "" : String.format(Locale.US, "%.1f", fix.getSpeed()));
        }

        @Override
        public synchronized int onData(byte[] value) {
            boolean writeRaw = saveRawIq && raw != null && guardrails.allowRawWrite(SystemClock.elapsedRealtime(), value.length);
            if (writeRaw) {
                try {
                    raw.write(value);
                    raw.flush();
                    guardrails.recordRawBytes(value.length);
                } catch (IOException e) {
                    state = "write failed: " + e.getMessage();
                    writeRaw = false;
                }
            }
            bytes += value.length;
            List<ItsqParser.Record> done = parser.feed(value);
            for (ItsqParser.Record r : done) {
                LiveDecoder.offer(r);
                if (lastSeq >= 0 && r.seq != lastSeq + 1) gaps++;
                lastSeq = r.seq;
                count++;
                if (writeRaw && records != null) writeRecordRow(Instant.now(), lastFix, r.seq, r.uptimeUs / 1e6, r.mhz, r.sampleRate, r.samples, r.streamOffset);
            }
            if (writeRaw && records != null) records.flush();
            return done.size();
        }

        @Override
        public synchronized void onMt7921Burst(byte[] cs16, int samples, int rate, int burstId, long triggerUs,
                                               long winEnergy, long noiseFloor, int flags, int cpScoreQ8, int cs8Shift) {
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
            if (!saveRawIq || records == null) return;
            if (!guardrails.allowRawWrite(SystemClock.elapsedRealtime(), padBytes)) return;
            guardrails.recordRawBytes(padBytes);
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
                long nowMs = SystemClock.elapsedRealtime();
                // In decoded-only mode throttle stats.csv to 1 line / 5s (~60 KB/hr) to minimize flash wear
                if (saveRawIq || nowMs - lastStatsLogMs >= 5000) {
                    lastStatsLogMs = nowMs;
                    stats.println(Instant.now() + ",\"" + s.trim() + "\"");
                    stats.flush();
                }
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
            Log.i("UsbLink", "state: " + s);
            synchronized (this) {
                if (stats != null) { stats.println(Instant.now() + ",\"STATE " + s.replace('"', '\'') + "\""); stats.flush(); }
            }
            notifyUi();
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
                if (active && useUsb) {
                    if (mt7921WatchdogResets >= MAX_WATCHDOG_RESETS) {
                        state = "MT7921 deaf floor persisted after " + MAX_WATCHDOG_RESETS + " resets; replug stick";
                    } else {
                        ui.postDelayed(usbRetry, 2000);
                    }
                }
                notifyUi();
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
    public IBinder onBind(Intent intent) {
        return null;
    }

    static void setUploadMode(OpenTrafficMapUploader.UploadMode mode) {
        V2xService svc = instance;
        if (svc != null) svc.applyUploadMode(mode);
    }

    private void applyUploadMode(OpenTrafficMapUploader.UploadMode mode) {
        if (otmUploader == null) {
            otmUploader = new OpenTrafficMapUploader(this, new File(getFilesDir(), "maps_cache.json"));
        }
        otmUploader.setMode(mode, active);
        if (active && mode != OpenTrafficMapUploader.UploadMode.OFF) {
            LiveDecoder.start(this, new File(getFilesDir(), "maps_cache.json"), this::onDecodedMessage);
        }
        notifyUi();
    }

    @Override
    public void onCreate() {
        super.onCreate();
        instance = this;
        otmUploader = new OpenTrafficMapUploader(this, new File(getFilesDir(), "maps_cache.json"));
        BluetoothManager bm = getSystemService(BluetoothManager.class);
        adapter = bm == null ? null : bm.getAdapter();
        locations = getSystemService(LocationManager.class);
        usb = getSystemService(UsbManager.class);
        IntentFilter usbEvents = new IntentFilter(UsbManager.ACTION_USB_DEVICE_ATTACHED);
        usbEvents.addAction(UsbManager.ACTION_USB_DEVICE_DETACHED);
        usbEvents.addAction(USB_PERMISSION);
        registerReceiver(usbReceiver, usbEvents, Context.RECEIVER_NOT_EXPORTED);
        IntentFilter wakeEvents = new IntentFilter(Intent.ACTION_SCREEN_ON);
        wakeEvents.addAction(Intent.ACTION_USER_PRESENT);
        registerReceiver(wakeReceiver, wakeEvents, Context.RECEIVER_NOT_EXPORTED);
        startForegroundNotif();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? ACTION_START : intent.getAction();
        if (ACTION_STOP.equals(action)) {
            stopSession();
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_USB_ATTACHED.equals(action)) {
            if (active && useUsb) connectUsb();
            else if (!active) startSession();
            return START_STICKY;
        }
        if (!active) {
            startSession();
        } else {
            // Re-promote FGS (e.g., upgrade to LOCATION once app is opened or bg location granted)
            startForegroundNotif();
            if (locations != null && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED) {
                try {
                    locations.removeUpdates(gpsListener);
                    locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0, gpsListener, Looper.getMainLooper());
                } catch (SecurityException ignored) { }
            }
            if (useUsb) connectUsb();
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        stopSession();
        try { unregisterReceiver(usbReceiver); } catch (Exception ignored) { }
        try { unregisterReceiver(wakeReceiver); } catch (Exception ignored) { }
        if (instance == this) instance = null;
        notifyUi();
        super.onDestroy();
    }

    private void startForegroundNotif() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL_ID, "V2X Receiver", NotificationManager.IMPORTANCE_LOW);
            ch.setDescription("Keeps the C-V2X USB/BLE receiver active in the background");
            nm.createNotificationChannel(ch);
        }
        Intent openIntent = new Intent(this, MainActivity.class);
        PendingIntent openPi = PendingIntent.getActivity(this, 0, openIntent, PendingIntent.FLAG_IMMUTABLE);
        Intent stopIntent = new Intent(this, V2xService.class).setAction(ACTION_STOP);
        PendingIntent stopPi = PendingIntent.getService(this, 1, stopIntent, PendingIntent.FLAG_IMMUTABLE);
        Notification notif = new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("V2X Receiver active")
                .setContentText("Receiving C-V2X signals in background")
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentIntent(openPi)
                .addAction(new Notification.Action.Builder(null, "Stop", stopPi).build())
                .setOngoing(true)
                .build();
        int fgType = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE;
        if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED) {
            fgType |= ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION;
        }
        try {
            startForeground(NOTIF_ID, notif, fgType);
        } catch (SecurityException e) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        }
    }

    private void loadPrefs() {
        SharedPreferences sp = getSharedPreferences(PREFS, MODE_PRIVATE);
        useUsb = sp.getBoolean(KEY_USE_USB, true);
        CaptureGuardrails.RecordingMode mode = CaptureGuardrails.RecordingMode.parse(sp.getString(KEY_RECORDING_MODE, null));
        activeMode = mode;
        guardrails = new CaptureGuardrails(mode, SystemClock.elapsedRealtime());
        savingToDisk = guardrails.savesRawIq();
        rotateModes = sp.getBoolean(KEY_ROTATE_MODES, false);
        String savedPreset = sp.getString(KEY_MT7921_PRESET, Mt7921Link.Preset.GATE1_40M.name());
        preset = Mt7921Link.Preset.GATE1_40M;
        try { preset = Mt7921Link.Preset.valueOf(savedPreset); } catch (IllegalArgumentException ignored) { }
        if (otmUploader != null) {
            otmUploader.setMode(OpenTrafficMapUploader.UploadMode.parse(
                    sp.getString(OpenTrafficMapUploader.KEY_UPLOAD_MODE, null)), false);
        }
    }

    private void openSessionLogs() {
        synchronized (decodedLogLock) {
            closeSessionLogsLocked();
            decodedSpatCount = 0;
            decodedMapCount = 0;
            decodedCv2xCount = 0;
            decodedDsrcCount = 0;
            lastGpsLogMs = 0;
            if (sessionDir == null) return;
            if (!sessionDir.isDirectory() && !sessionDir.mkdirs()) return;
            try {
                File df = new File(sessionDir, "decoded.csv");
                boolean dFresh = !df.exists();
                decodedLog = new PrintWriter(new FileOutputStream(df, true), false, StandardCharsets.UTF_8);
                if (dFresh) {
                    decodedLog.println("host_utc,radio,type,intersection_id,lat,lon,speed_mps,summary,uper_hex");
                    decodedLog.flush();
                }
                File gf = new File(sessionDir, "gps.csv");
                boolean gFresh = !gf.exists();
                gpsLog = new PrintWriter(new FileOutputStream(gf, true), false, StandardCharsets.UTF_8);
                if (gFresh) {
                    gpsLog.println("host_utc,lat,lon,acc_m,speed_mps,bearing");
                    gpsLog.flush();
                }
            } catch (IOException ignored) { }
        }
    }

    private void closeSessionLogsLocked() {
        if (decodedLog != null) { decodedLog.flush(); decodedLog.close(); decodedLog = null; }
        if (gpsLog != null) { gpsLog.flush(); gpsLog.close(); gpsLog = null; }
    }

    private void onDecodedMessage(JSONObject o) {
        try {
            String type;
            int ixId;
            String summary;
            if (o.has("spat")) {
                JSONObject s = o.getJSONObject("spat");
                type = "SPAT";
                ixId = s.optInt("id", -1);
                summary = s.optString("groups", "");
            } else if (o.has("map")) {
                JSONObject m = o.getJSONObject("map");
                type = "MAP";
                ixId = m.optInt("id", -1);
                summary = m.optString("name", "");
            } else {
                return;
            }
            String radio = o.optString("radio", "CV2X");
            String mapUperHex = "MAP".equals(type) ? o.optString("uper", "") : "";
            if (otmUploader != null) otmUploader.onDecodedMessage(o);
            Location fix = lastFix;
            synchronized (decodedLogLock) {
                if ("SPAT".equals(type)) decodedSpatCount++;
                else decodedMapCount++;
                if ("DSRC".equals(radio)) decodedDsrcCount++;
                else decodedCv2xCount++;
                if (decodedLog != null) {
                    decodedLog.printf(Locale.US, "%s,%s,%s,%d,%s,%s,%s,\"%s\",%s%n",
                            Instant.now(), radio, type, ixId,
                            fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLatitude()),
                            fix == null ? "" : String.format(Locale.US, "%.6f", fix.getLongitude()),
                            fix == null ? "" : String.format(Locale.US, "%.1f", fix.getSpeed()),
                            summary.replace('"', '\''),
                            mapUperHex);
                    decodedLog.flush();
                }
            }
        } catch (JSONException ignored) { }
    }

    private void startSession() {
        loadPrefs();
        boolean hasBlePerms = checkSelfPermission(Manifest.permission.BLUETOOTH_SCAN) == PackageManager.PERMISSION_GRANTED
                && checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED;
        ble = adapter != null && adapter.isEnabled() && hasBlePerms;
        if (!ble && !useUsb) {
            setNote("turn Bluetooth or USB receiver on first");
            return;
        }
        if (guardrails.savesDecodedLogs()) {
            String ts = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
            sessionDir = new File(getExternalFilesDir(null), "captures/" + ts);
            openSessionLogs();
            LiveDecoder.start(this, new File(getFilesDir(), "maps_cache.json"), this::onDecodedMessage);
        } else {
            sessionDir = null;
            synchronized (decodedLogLock) { closeSessionLogsLocked(); }
            if (otmUploader != null && otmUploader.getMode() != OpenTrafficMapUploader.UploadMode.OFF) {
                LiveDecoder.start(this, new File(getFilesDir(), "maps_cache.json"), this::onDecodedMessage);
            }
        }
        if (otmUploader != null && otmUploader.getMode() != OpenTrafficMapUploader.UploadMode.OFF) {
            otmUploader.start();
        }
        receivers.clear();
        mt7921ForceUsbReset = false;
        mt7921WatchdogResets = 0;
        usbPermissionPending = false;
        usbPermissionAskedAtMs = 0;
        usbPermissionDeniedThisWake = false;
        active = true;
        if (locations != null && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED) {
            try {
                locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0, gpsListener, Looper.getMainLooper());
                Location last = locations.getLastKnownLocation(LocationManager.GPS_PROVIDER);
                if (last != null) lastFix = last;
            }
            catch (SecurityException ignored) { }
        }
        if (ble) scan();
        else if (guardrails.savesRawIq()) setNote("raw IQ debug capture (2 GB cap, auto-pause parked)");
        else if (guardrails.savesDecodedLogs()) setNote("live USB receiver (decoded messages log only)");
        else setNote("live USB receiver (RAM only — 0 disk writes)");
        if (useUsb) connectUsb();
        ui.removeCallbacks(statsPoll);
        ui.removeCallbacks(tick);
        ui.postDelayed(statsPoll, 5000);
        ui.postDelayed(tick, 1000);
        notifyUi();
    }

    private void stopSession() {
        if (!active && receivers.isEmpty()) return;
        active = false;
        savingToDisk = false;
        usbPermissionPending = false;
        ui.removeCallbacks(statsPoll);
        ui.removeCallbacks(rescan);
        ui.removeCallbacks(tick);
        ui.removeCallbacks(usbRetry);
        LiveDecoder.stop(this);
        if (otmUploader != null) otmUploader.stop();
        if (locations != null) {
            try { locations.removeUpdates(gpsListener); } catch (SecurityException ignored) { }
        }
        stopScan();
        synchronized (receivers) {
            for (Receiver r : receivers.values()) {
                if (r.link != null && r.link.isAlive()) r.link.requestStop();
                else { r.close(); r.state = "stopped"; }
            }
        }
        synchronized (decodedLogLock) { closeSessionLogsLocked(); }
        setNote("stopped");
    }

    private static boolean isUsbReceiver(UsbDevice d) {
        return UsbLink.isReceiver(d) || Mt7921Link.isReceiver(d);
    }

    private void connectUsb() {
        if (!active || usbLink != null || usb == null) return;
        UsbDevice dev = null;
        for (UsbDevice d : usb.getDeviceList().values()) {
            if (Mt7921Link.isReceiver(d)) { dev = d; break; }
            if (dev == null && UsbLink.isReceiver(d)) dev = d;
        }
        if (dev == null) return;
        if (!usb.hasPermission(dev)) {
            PowerManager pm = getSystemService(PowerManager.class);
            KeyguardManager km = getSystemService(KeyguardManager.class);
            boolean interactive = pm == null || pm.isInteractive();
            boolean locked = km != null && km.isKeyguardLocked();
            long elapsed = SystemClock.elapsedRealtime() - usbPermissionAskedAtMs;
            if (!shouldRequestUsbPermission(interactive, locked, usbPermissionPending, elapsed, usbPermissionDeniedThisWake)) {
                if (!interactive || locked) {
                    setNote("USB receiver waiting for screen wake / permission");
                }
                return;
            }
            usbPermissionPending = true;
            usbPermissionAskedAtMs = SystemClock.elapsedRealtime();
            Intent i = new Intent(USB_PERMISSION).setPackage(getPackageName());
            usb.requestPermission(dev, PendingIntent.getBroadcast(this, 0, i, PendingIntent.FLAG_MUTABLE));
            return;
        }
        usbPermissionPending = false;
        usbPermissionDeniedThisWake = false;
        boolean saveLogs = sessionDir != null && guardrails.savesDecodedLogs();
        boolean saveRaw = sessionDir != null && guardrails.savesRawIq();
        Receiver r;
        synchronized (receivers) {
            Receiver old = receivers.get("usb");
            try {
                r = new Receiver("usb", saveLogs, saveRaw);
            } catch (IOException e) {
                setNote("cannot open files for usb: " + e.getMessage());
                return;
            }
            if (old != null && old.saveLogs == r.saveLogs && old.saveRawIq == r.saveRawIq && Objects.equals(old.dir, r.dir)) {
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
            boolean forceReset = mt7921ForceUsbReset;
            mt7921ForceUsbReset = false;
            r.state = forceReset ? "resetting MT7921 USB" : "opening MT7921";
            l = new Mt7921Link(usb, dev, r, preset, forceReset);
        } else {
            r.state = "opening USB";
            l = new UsbLink(usb, dev, r, rotateModes ? UsbLink.TEST_MODES : new String[]{"V2XC"});
        }
        usbLink = r.link = l;
        l.start();
        notifyUi();
    }

    private final BroadcastReceiver usbReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent i) {
            UsbDevice dev = i.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice.class);
            if (!isUsbReceiver(dev)) return;
            if (UsbManager.ACTION_USB_DEVICE_DETACHED.equals(i.getAction())) {
                usbPermissionPending = false;
                usbPermissionDeniedThisWake = false;
                if (usbLink != null && dev.equals(usbLink.getDevice())) usbLink.detach();
            } else if (USB_PERMISSION.equals(i.getAction())) {
                usbPermissionPending = false;
                if (!i.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) {
                    usbPermissionDeniedThisWake = true;
                    setNote("USB permission denied");
                } else if (active && useUsb) {
                    usbPermissionDeniedThisWake = false;
                    connectUsb();
                }
            } else if (active && useUsb) {
                usbPermissionPending = false;
                usbPermissionDeniedThisWake = false;
                connectUsb();
            }
            notifyUi();
        }
    };

    private final BroadcastReceiver wakeReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent i) {
            if (!active || !useUsb || usbLink != null) return;
            usbPermissionPending = false;
            usbPermissionDeniedThisWake = false;
            ui.removeCallbacks(usbRetry);
            ui.postDelayed(usbRetry, 1500);
        }
    };

    // ── BLE ──────────────────────────────────────────────────────────────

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
        if (adapter == null) return;
        try { adapter.getBluetoothLeScanner().stopScan(scanCb); } catch (SecurityException | NullPointerException ignored) { }
    }

    private final Runnable rescan = () -> { if (active) { stopScan(); scan(); } };

    private final ScanCallback scanCb = new ScanCallback() {
        @Override
        public void onScanResult(int type, ScanResult res) {
            if (!active) return;
            String addr = res.getDevice().getAddress();
            Receiver r;
            synchronized (receivers) {
                r = receivers.get(addr);
                if (r != null && r.gatt != null) return;
                try {
                    boolean saveLogs = sessionDir != null && guardrails.savesDecodedLogs();
                    boolean saveRaw = sessionDir != null && guardrails.savesRawIq();
                    if (r == null) { r = new Receiver(addr, saveLogs, saveRaw); receivers.put(addr, r); }
                    else {
                        r.close();
                        Receiver fresh = new Receiver(addr, saveLogs, saveRaw);
                        fresh.count = r.count; fresh.gaps = r.gaps; fresh.lastSeq = r.lastSeq; fresh.bytes = r.bytes;
                        receivers.put(addr, fresh);
                        r = fresh;
                    }
                    r.state = "connecting";
                    r.gatt = res.getDevice().connectGatt(V2xService.this, false, gattCb);
                } catch (IOException e) {
                    setNote("cannot open files for " + addr + ": " + e.getMessage());
                } catch (SecurityException e) {
                    setNote("BLE connect not permitted");
                }
            }
            notifyUi();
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
                    r.state = active ? "disconnected, reconnecting…" : "disconnected";
                    if (active) ui.postDelayed(rescan, 2000);
                }
            } catch (SecurityException e) {
                r.state = "BLE not permitted";
            }
            notifyUi();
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
            notifyUi();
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
            if (active) ui.postDelayed(this, 5000);
        }
    };

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            notifyUi();
            if (active) ui.postDelayed(this, 1000);
        }
    };

    private final LocationListener gpsListener = loc -> {
        lastFix = loc;
        long nowMs = SystemClock.elapsedRealtime();
        boolean hasSpeed = loc.hasSpeed();
        float spd = hasSpeed ? loc.getSpeed() : 0f;
        guardrails.onLocation(spd, hasSpeed, nowMs);
        // Log 1 breadcrumb every 5s while moving (or first fix) so parked idle writes 0 lines
        synchronized (decodedLogLock) {
            if (gpsLog != null && (lastGpsLogMs == 0 || (spd > 0.5f && nowMs - lastGpsLogMs >= 5000))) {
                lastGpsLogMs = nowMs;
                gpsLog.printf(Locale.US, "%s,%.6f,%.6f,%.0f,%.1f,%.1f%n",
                        Instant.now(), loc.getLatitude(), loc.getLongitude(),
                        loc.hasAccuracy() ? loc.getAccuracy() : 0f,
                        spd, loc.hasBearing() ? loc.getBearing() : 0f);
                gpsLog.flush();
            }
        }
    };

    private void setNote(String s) {
        note = s;
        notifyUi();
    }

    private void notifyUi() {
        StatusListener l = statusListener;
        if (l != null) ui.post(l::onStatusChanged);
    }

    private String buildStatusText(boolean useUsbChecked) {
        Location fix = lastFix;
        long nowMs = SystemClock.elapsedRealtime();
        StringBuilder sb = new StringBuilder();
        String otmSummary = otmUploader == null ? "off" : otmUploader.statusSummary();
        sb.append(String.format(Locale.US, "%s%nlogging  %s%notm      %s%ndecoded  SPaT=%d  MAP=%d  (CV2X=%d  DSRC=%d)%ngps  %s%n",
                note,
                active ? guardrails.statusSummary(nowMs) : "idle",
                otmSummary,
                decodedSpatCount, decodedMapCount, decodedCv2xCount, decodedDsrcCount,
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
                sessionDir == null ? (active ? "not saving (RAM only)" : "-") : sessionDir.getAbsolutePath()));
        if (!active) appendUsbHint(this, sb, useUsbChecked);
        return sb.toString();
    }
}
