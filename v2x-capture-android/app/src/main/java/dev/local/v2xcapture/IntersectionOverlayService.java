package dev.local.v2xcapture;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.database.ContentObserver;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.Settings;
import android.util.Log;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.TextUtils;
import android.text.style.ForegroundColorSpan;
import android.text.style.StyleSpan;
import android.util.DisplayMetrics;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Optional draggable system HUD overlay (Design A: graphic left, all approach directions middle,
 * signal cycles right). Only appears on screen when an intersection ahead is detected (or while
 * Preview mode is enabled for positioning), and syncs its background translucency live with
 * Screenmate's own HUD transparency settings in Settings.Global.
 */
public class IntersectionOverlayService extends Service {
    static final String ACTION_START = "dev.local.v2xcapture.OVERLAY_START";
    static final String ACTION_STOP = "dev.local.v2xcapture.OVERLAY_STOP";
    static final String ACTION_SET_PREVIEW = "dev.local.v2xcapture.OVERLAY_SET_PREVIEW";
    static final String ACTION_REFRESH_SCALE = "dev.local.v2xcapture.OVERLAY_REFRESH_SCALE";
    static final String EXTRA_PREVIEW = "preview";

    static volatile boolean running = false;
    static volatile boolean previewActive = false;

    private static final String CHANNEL_ID = "v2x_hud_overlay";
    private static final int NOTIF_ID = 4201;
    private static final int TICK_MS = 100;
    private static final long PREDICT_MAX_MS = 2000;
    private static final int MAX_NEXT_ROWS = 2;
    private static final long SPAT_FRESH_MS = 15_000L;
    private static final String PREFS = "overlay_prefs";
    private static final String KEY_X = "pos_x";
    private static final String KEY_Y = "pos_y";
    private static final int DEFAULT_X_PX = 656; // clears Screenmate's 640x204 top-left HUD
    private static final int DEFAULT_Y_PX = 36;  // clears top status bar cleanly

    private static final class Ix {
        int id;
        String name;
        double lat, lon, laneWidthM, radiusM;
        final List<ApproachView.DrawLane> drawLanes = new ArrayList<>();
        final Map<Integer, String> groupLabels = new TreeMap<>();
        final Map<Integer, Map<String, String>> groupMoves = new TreeMap<>();
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final UiScale uiScale = new UiScale();
    private final Map<Integer, Ix> intersections = new LinkedHashMap<>();
    private final List<DriveLogic.Lane> ingressLanes = new ArrayList<>();

    private WindowManager wm;
    private WindowManager.LayoutParams wmParams;
    private LocationManager locations;
    private SpatReplay replay;
    private ScreenmateHudTheme theme = new ScreenmateHudTheme(true, ScreenmateHudTheme.DEFAULT_TRANSPARENCY);

    // Overlay views (Design A + optional multi-row "Next ahead" corridor footer)
    private LinearLayout rootCard, mainRow;
    private ApproachView approachView;
    private LinearLayout middleCol, headerRow, movementBar, cyclesCol, cyclesList;
    private View divider, nextDivider;
    private LinearLayout nextList;
    private TextView distText, nameText, cyclesHeader;
    private boolean attached = false;
    private String barKey = "";
    private String cyclesKey = "";
    private String nextKey = "";

    // Live position & match state
    private DriveLogic.Match held;
    private double heldBearing;
    private double posLat = Double.NaN, posLon, posHeading, posAccuracy, posSpeed;
    private double[] headFrom;
    private double fixLat = Double.NaN, fixLon;
    private long fixMs;
    private boolean fixMoving;
    private double shownBearing = Double.NaN;
    private long previewStartMs;
    private long lastGpsWatchMs;
    private boolean gpsRegistered;

    private final ContentObserver themeObserver = new ContentObserver(ui) {
        @Override
        public void onChange(boolean selfChange) {
            refreshTheme();
        }
    };

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        wm = getSystemService(WindowManager.class);
        locations = getSystemService(LocationManager.class);
        uiScale.load(this);
        theme = ScreenmateHudTheme.read(getContentResolver());

        startForegroundNotif();
        initReplayAndMaps();
        buildOverlayView();
        registerThemeObserver();
        startGps();
        LiveDecoder.start(this, new File(getFilesDir(), "maps_cache.json"), o -> ui.post(() -> applyLive(o)));

        running = true;
        ui.post(tick);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? ACTION_START : intent.getAction();
        if (ACTION_STOP.equals(action)) {
            previewActive = false;
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_SET_PREVIEW.equals(action)) {
            boolean want = intent.getBooleanExtra(EXTRA_PREVIEW, false);
            previewActive = want;
            if (want) previewStartMs = SystemClock.elapsedRealtime();
            render();
        } else if (ACTION_REFRESH_SCALE.equals(action)) {
            uiScale.load(this);
            applyLayoutStyle();
            render();
        } else {
            if (intent != null && intent.hasExtra(EXTRA_PREVIEW)) {
                previewActive = intent.getBooleanExtra(EXTRA_PREVIEW, false);
                if (previewActive) previewStartMs = SystemClock.elapsedRealtime();
            }
            startForegroundNotif();
            startGps();
            refreshTheme();
            render();
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        running = false;
        previewActive = false;
        ui.removeCallbacks(tick);
        LiveDecoder.stop(this);
        if (locations != null) {
            try { locations.removeUpdates(gps); } catch (SecurityException ignored) { }
        }
        gpsRegistered = false;
        try { getContentResolver().unregisterContentObserver(themeObserver); } catch (Exception ignored) { }
        detachOverlay();
        super.onDestroy();
    }

    private void startForegroundNotif() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL_ID, "V2X HUD Overlay", NotificationManager.IMPORTANCE_LOW);
            ch.setDescription("Auto-shows signal countdown overlay when approaching a C-V2X intersection");
            nm.createNotificationChannel(ch);
        }
        Intent openIntent = new Intent(this, MainActivity.class);
        PendingIntent pi = PendingIntent.getActivity(this, 0, openIntent, PendingIntent.FLAG_IMMUTABLE);
        Notification notif = new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("V2X HUD Overlay active")
                .setContentText("Shows automatically when approaching a C-V2X intersection")
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentIntent(pi)
                .setOngoing(true)
                .build();
        boolean hasLoc = checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED;
        int fgType = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                | (hasLoc ? ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION : 0);
        try {
            startForeground(NOTIF_ID, notif, fgType);
        } catch (SecurityException e) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        }
    }

    private void registerThemeObserver() {
        try {
            getContentResolver().registerContentObserver(
                    Settings.Global.getUriFor(ScreenmateHudTheme.KEY_THEME_MODE), false, themeObserver);
            getContentResolver().registerContentObserver(
                    Settings.Global.getUriFor(ScreenmateHudTheme.KEY_TRANSPARENCY_DARK), false, themeObserver);
            getContentResolver().registerContentObserver(
                    Settings.Global.getUriFor(ScreenmateHudTheme.KEY_TRANSPARENCY_LIGHT), false, themeObserver);
        } catch (Exception ignored) { }
    }

    private void refreshTheme() {
        theme = ScreenmateHudTheme.read(getContentResolver());
        barKey = "";
        cyclesKey = "";
        nextKey = "";
        applyLayoutStyle();
    }

    private void initReplayAndMaps() {
        try {
            replay = new SpatReplay(new ByteArrayInputStream("t_ms,intersection,now_tenths,groups\n".getBytes(StandardCharsets.UTF_8)));
        } catch (IOException ignored) { }
        try {
            try (InputStream in = getAssets().open("maps_cache.json")) {
                JSONArray arr = new JSONArray(new String(in.readAllBytes(), StandardCharsets.UTF_8));
                for (int i = 0; i < arr.length(); i++) addIntersection(arr.getJSONObject(i));
            }
            JSONArray saved = LiveDecoder.savedMaps(new File(getFilesDir(), "maps_cache.json"));
            for (int i = 0; i < saved.length(); i++) addIntersection(saved.getJSONObject(i));
        } catch (IOException | JSONException ignored) { }
        // Reuse learned yellow durations persisted by IntersectionsActivity if present
        SharedPreferences ixPrefs = getSharedPreferences(IntersectionsActivity.class.getSimpleName(), MODE_PRIVATE);
        if (replay != null) replay.loadYellows(ixPrefs.getString("yellows", ""));
    }

    private void addIntersection(JSONObject o) throws JSONException {
        int replacing = o.getInt("id");
        ingressLanes.removeIf(l -> l.intersection == replacing);
        Ix ix = new Ix();
        ix.id = replacing;
        ix.name = o.getString("name");
        ix.lat = o.getDouble("lat");
        ix.lon = o.getDouble("lon");
        ix.laneWidthM = o.optInt("laneWidthCm", 366) / 100.0;
        Map<Integer, List<String>> labels = new TreeMap<>();
        JSONArray ls = o.getJSONArray("lanes");
        for (int k = 0; k < ls.length(); k++) {
            JSONObject l = ls.getJSONObject(k);
            JSONArray pts = l.getJSONArray("points");
            if (pts.length() < 2) continue;
            double[][] latlon = new double[pts.length()][];
            for (int p = 0; p < pts.length(); p++) {
                latlon[p] = new double[]{pts.getJSONArray(p).getDouble(0), pts.getJSONArray(p).getDouble(1)};
            }
            ApproachView.DrawLane dl = new ApproachView.DrawLane();
            dl.points = latlon;
            dl.ingress = l.getBoolean("ingress");
            JSONArray conn = l.optJSONArray("conn");
            if (dl.ingress) {
                DriveLogic.Lane lane = new DriveLogic.Lane(ix.id, l.getInt("id"), l.optInt("approach"), latlon);
                String dir = compass(DriveLogic.bearing(
                        DriveLogic.enu(ix.lat, ix.lon, latlon[1][0], latlon[1][1]),
                        DriveLogic.enu(ix.lat, ix.lon, latlon[0][0], latlon[0][1])));
                StringBuilder mv = new StringBuilder();
                for (int c = 0; conn != null && c < conn.length(); c++) {
                    int group = conn.getJSONArray(c).getInt(0);
                    String moves = conn.getJSONArray(c).getString(1);
                    if (dl.group < 0) dl.group = group;
                    mv.append(moves);
                    for (char m : moves.toCharArray()) {
                        lane.movements.putIfAbsent(m, group);
                        ix.groupMoves.computeIfAbsent(group, x -> new TreeMap<>())
                                .merge(dir, String.valueOf(m), (a, z) -> a.contains(z) ? a : a + z);
                        List<String> g = labels.computeIfAbsent(group, x -> new ArrayList<>());
                        String label = dir + " " + m;
                        if (!g.contains(label)) g.add(label);
                    }
                }
                dl.movements = mv.toString();
                ingressLanes.add(lane);
            }
            ix.drawLanes.add(dl);
        }
        for (Map.Entry<Integer, List<String>> e : labels.entrySet()) ix.groupLabels.put(e.getKey(), String.join(", ", e.getValue()));
        for (ApproachView.DrawLane dl : ix.drawLanes) {
            if (!dl.ingress) continue;
            double[] en = DriveLogic.enu(ix.lat, ix.lon, dl.points[0][0], dl.points[0][1]);
            ix.radiusM = Math.max(ix.radiusM, Math.hypot(en[0], en[1]));
        }
        intersections.put(ix.id, ix);
    }

    private void applyLive(JSONObject o) {
        try {
            if (o.has("map")) addIntersection(o.getJSONObject("map"));
            if (o.has("spat") && replay != null) {
                JSONObject p = o.getJSONObject("spat");
                replay.apply(p.getLong("t"), p.getInt("id"), p.getInt("now"), p.getString("groups"));
            }
        } catch (JSONException ignored) { }
    }

    // ── GPS ──────────────────────────────────────────────────────────────

    private void startGps() {
        if (locations == null || checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            return;
        }
        try {
            if (gpsRegistered) locations.removeUpdates(gps);
            locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 500, 0, gps, Looper.getMainLooper());
            gpsRegistered = true;
            lastGpsWatchMs = SystemClock.elapsedRealtime();
            if (Double.isNaN(posLat)) {
                android.location.Location last = locations.getLastKnownLocation(LocationManager.GPS_PROVIDER);
                if (last != null) gps.onLocationChanged(last);
            }
        } catch (SecurityException e) {
            Log.w("IntersectionOverlay", "GPS request failed: " + e.getMessage());
        }
    }

    private final LocationListener gps = loc -> {
        posLat = loc.getLatitude();
        posLon = loc.getLongitude();
        posAccuracy = loc.hasAccuracy() ? loc.getAccuracy() : 50;
        posSpeed = loc.hasSpeed() ? loc.getSpeed() : 0;
        if (loc.hasBearing() && posSpeed > 1) {
            posHeading = loc.getBearing();
            headFrom = null;
        } else if (headFrom == null) {
            headFrom = new double[]{posLat, posLon};
        } else {
            double[] d = DriveLogic.enu(headFrom[0], headFrom[1], posLat, posLon);
            if (Math.hypot(d[0], d[1]) > Math.max(15, 2 * posAccuracy)) {
                posHeading = DriveLogic.bearing(new double[]{0, 0}, d);
                headFrom = null;
            }
        }
        fixLat = posLat;
        fixLon = posLon;
        fixMs = loc.getElapsedRealtimeNanos() / 1_000_000;
        fixMoving = loc.hasBearing() && posSpeed > 1;
    };

    private void predictPosition() {
        if (Double.isNaN(fixLat) || !fixMoving) return;
        long dt = Math.min(SystemClock.elapsedRealtime() - fixMs, PREDICT_MAX_MS);
        double[] p = DriveLogic.ahead(fixLat, fixLon, posHeading, posSpeed * Math.max(0, dt) / 1000.0);
        posLat = p[0];
        posLon = p[1];
    }

    // ── Design A overlay view construction & drag ────────────────────────

    private void buildOverlayView() {
        rootCard = new LinearLayout(this);
        rootCard.setOrientation(LinearLayout.VERTICAL);

        mainRow = new LinearLayout(this);
        mainRow.setOrientation(LinearLayout.HORIZONTAL);
        mainRow.setGravity(Gravity.CENTER_VERTICAL);

        // Left: rounded intersection graphic
        approachView = new ApproachView(this);
        mainRow.addView(approachView);

        // Middle: distance + name header, above all approach direction cards
        middleCol = new LinearLayout(this);
        middleCol.setOrientation(LinearLayout.VERTICAL);
        headerRow = new LinearLayout(this);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        distText = new TextView(this);
        distText.setTypeface(Typeface.DEFAULT_BOLD);
        distText.setSingleLine(true);
        nameText = new TextView(this);
        nameText.setSingleLine(true);
        nameText.setEllipsize(TextUtils.TruncateAt.END);
        headerRow.addView(distText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        headerRow.addView(nameText, new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        movementBar = new LinearLayout(this);
        movementBar.setOrientation(LinearLayout.HORIZONTAL);
        middleCol.addView(headerRow, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        middleCol.addView(movementBar, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        mainRow.addView(middleCol);

        // Vertical divider
        divider = new View(this);
        mainRow.addView(divider);

        // Right: Signal cycles
        cyclesCol = new LinearLayout(this);
        cyclesCol.setOrientation(LinearLayout.VERTICAL);
        cyclesHeader = new TextView(this);
        cyclesHeader.setText("SIGNAL CYCLES");
        cyclesHeader.setTypeface(Typeface.DEFAULT_BOLD);
        cyclesHeader.setSingleLine(true);
        cyclesList = new LinearLayout(this);
        cyclesList.setOrientation(LinearLayout.VERTICAL);
        cyclesCol.addView(cyclesHeader, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        cyclesCol.addView(cyclesList, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        mainRow.addView(cyclesCol);

        rootCard.addView(mainRow, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        // Optional multi-row "Next ahead" corridor footer (hidden when only 1 light is ahead)
        nextDivider = new View(this);
        nextDivider.setVisibility(View.GONE);
        rootCard.addView(nextDivider);
        nextList = new LinearLayout(this);
        nextList.setOrientation(LinearLayout.VERTICAL);
        nextList.setVisibility(View.GONE);
        rootCard.addView(nextList, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        wmParams = new WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                        | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                        | WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
                PixelFormat.TRANSLUCENT);
        wmParams.gravity = Gravity.TOP | Gravity.START;
        SharedPreferences sp = getSharedPreferences(PREFS, MODE_PRIVATE);
        Rect bounds = displayBounds();
        int defX = Math.min(DEFAULT_X_PX, Math.max(0, bounds.width() - Math.round(740 * UiScale.stableDensity(this))));
        wmParams.x = sp.getInt(KEY_X, Math.max(0, defX));
        wmParams.y = sp.getInt(KEY_Y, DEFAULT_Y_PX);

        // Touch-and-drag anywhere on the overlay box to reposition it and persist (x, y)
        rootCard.setOnTouchListener(new View.OnTouchListener() {
            private float downRawX, downRawY;
            private int startX, startY;
            private boolean moved;

            @Override
            public boolean onTouch(View v, MotionEvent e) {
                switch (e.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        downRawX = e.getRawX();
                        downRawY = e.getRawY();
                        startX = wmParams.x;
                        startY = wmParams.y;
                        moved = false;
                        return true;
                    case MotionEvent.ACTION_MOVE:
                        float dx = e.getRawX() - downRawX;
                        float dy = e.getRawY() - downRawY;
                        if (Math.hypot(dx, dy) > 4f) moved = true;
                        if (moved && attached) {
                            Rect b = displayBounds();
                            int maxX = Math.max(0, b.width() - v.getWidth());
                            int maxY = Math.max(0, b.height() - v.getHeight());
                            wmParams.x = Math.max(0, Math.min(maxX, startX + Math.round(dx)));
                            wmParams.y = Math.max(0, Math.min(maxY, startY + Math.round(dy)));
                            try { wm.updateViewLayout(rootCard, wmParams); } catch (Exception ignored) { }
                        }
                        return true;
                    case MotionEvent.ACTION_UP:
                    case MotionEvent.ACTION_CANCEL:
                        if (moved) {
                            getSharedPreferences(PREFS, MODE_PRIVATE).edit()
                                    .putInt(KEY_X, wmParams.x)
                                    .putInt(KEY_Y, wmParams.y)
                                    .apply();
                        }
                        return true;
                    default:
                        return false;
                }
            }
        });

        applyLayoutStyle();
    }

    /**
     * Full physical display bounds, unaffected by freeform Activity window size.
     * In Android 14 freeform mode, Service.getResources().getDisplayMetrics() can return
     * the app's freeform window dimensions (e.g. 956x598) instead of the full screen (1920x1200).
     */
    private Rect displayBounds() {
        if (wm != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return wm.getMaximumWindowMetrics().getBounds();
        }
        DisplayMetrics dm = getResources().getDisplayMetrics();
        return new Rect(0, 0, dm.widthPixels, dm.heightPixels);
    }

    private void applyLayoutStyle() {
        if (rootCard == null) return;
        float d = UiScale.stableDensity(this);
        float sc = uiScale.getOverall();
        float bSc = uiScale.bannerScale();
        float pSc = uiScale.phasesScale();

        int pad = UiScale.ipx(10, d, sc);
        rootCard.setPadding(pad, pad, pad, pad);

        GradientDrawable cardBg = new GradientDrawable();
        cardBg.setShape(GradientDrawable.RECTANGLE);
        cardBg.setCornerRadius(UiScale.px(16, d, sc));
        cardBg.setColor(theme.surfaceColor());
        cardBg.setStroke(Math.max(1, UiScale.ipx(1.2f, d, sc)), theme.borderColor());
        rootCard.setBackground(cardBg);

        // Left: square ApproachView
        int avSize = UiScale.ipx(124, d, sc);
        LinearLayout.LayoutParams avLp = new LinearLayout.LayoutParams(avSize, avSize);
        approachView.setLayoutParams(avLp);
        approachView.setRoundedBackground(theme.diagramBgColor(), UiScale.px(11, d, sc));
        approachView.setUiScale(d, uiScale.diagramScale());

        // Middle column
        int midW = UiScale.ipx(364, d, sc);
        LinearLayout.LayoutParams midLp = new LinearLayout.LayoutParams(midW, ViewGroup.LayoutParams.WRAP_CONTENT);
        midLp.setMarginStart(UiScale.ipx(10, d, sc));
        middleCol.setLayoutParams(midLp);
        UiScale.applyTextPx(distText, 16, d, sc);
        distText.setTextColor(Color.rgb(110, 195, 255));
        UiScale.applyTextPx(nameText, 15, d, sc);
        nameText.setTextColor(theme.primaryTextColor());
        LinearLayout.LayoutParams barLp = (LinearLayout.LayoutParams) movementBar.getLayoutParams();
        if (barLp != null) {
            barLp.topMargin = UiScale.ipx(6, d, sc);
            movementBar.setLayoutParams(barLp);
        }

        // Divider
        LinearLayout.LayoutParams divLp = new LinearLayout.LayoutParams(
                Math.max(1, UiScale.ipx(1.2f, d, sc)), UiScale.ipx(116, d, sc));
        divLp.setMarginStart(UiScale.ipx(10, d, sc));
        divLp.setMarginEnd(UiScale.ipx(10, d, sc));
        divider.setLayoutParams(divLp);
        divider.setBackgroundColor(theme.dividerColor());

        // Right column: Signal cycles
        int cycW = UiScale.ipx(226, d, sc);
        cyclesCol.setLayoutParams(new LinearLayout.LayoutParams(cycW, ViewGroup.LayoutParams.WRAP_CONTENT));
        UiScale.applyTextPx(cyclesHeader, 10.5f, d, pSc);
        cyclesHeader.setTextColor(theme.secondaryTextColor());
        cyclesHeader.setPadding(0, 0, 0, UiScale.ipx(4, d, sc));

        // Horizontal divider above optional "Next ahead" rows
        LinearLayout.LayoutParams ndLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, Math.max(1, UiScale.ipx(1f, d, sc)));
        ndLp.topMargin = UiScale.ipx(9, d, sc);
        ndLp.bottomMargin = UiScale.ipx(7, d, sc);
        nextDivider.setLayoutParams(ndLp);
        nextDivider.setBackgroundColor(theme.dividerColor());

        barKey = "";
        cyclesKey = "";
        nextKey = "";
        if (attached && wm != null) {
            try { wm.updateViewLayout(rootCard, wmParams); } catch (Exception ignored) { }
        }
    }

    private void attachOverlay() {
        if (wm == null || rootCard == null) return;
        if (!Settings.canDrawOverlays(this)) return;
        if (attached && rootCard.isAttachedToWindow()) return;
        if (attached) {
            // Window was torn down externally (e.g., display sleep/reset); clean up before re-adding
            try { wm.removeViewImmediate(rootCard); } catch (Exception ignored) { }
            attached = false;
        }
        Rect b = displayBounds();
        if (b.width() > 0 && b.height() > 0) {
            int estW = rootCard.getWidth() > 0 ? rootCard.getWidth() : Math.min(b.width(), Math.round(740 * UiScale.stableDensity(this)));
            int estH = rootCard.getHeight() > 0 ? rootCard.getHeight() : Math.min(b.height(), Math.round(160 * UiScale.stableDensity(this)));
            wmParams.x = Math.max(0, Math.min(Math.max(0, b.width() - estW), wmParams.x));
            wmParams.y = Math.max(0, Math.min(Math.max(0, b.height() - estH), wmParams.y));
        }
        try {
            wm.addView(rootCard, wmParams);
            attached = true;
        } catch (Exception e) {
            Log.w("IntersectionOverlay", "addView failed: " + e.getMessage());
            attached = false;
        }
    }

    private void detachOverlay() {
        if (!attached || wm == null || rootCard == null) return;
        try {
            wm.removeView(rootCard);
        } catch (Exception ignored) { }
        attached = false;
    }

    // ── Tick & Render ────────────────────────────────────────────────────

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            long now = SystemClock.elapsedRealtime();
            // Self-heal GPS listener if silent for >30s (e.g., after car sleep/wake or background promo)
            if (now - lastGpsWatchMs > 30_000 && (fixMs == 0 || now - fixMs > 30_000)) {
                startGps();
            }
            if (!previewActive) predictPosition();
            render();
            ui.postDelayed(this, TICK_MS);
        }
    };

    private DriveLogic.GroupNow groupNow(int ixId, int group, long nowMs) {
        if (replay == null) return new DriveLogic.GroupNow(group, 'U', -1, -1);
        Map<Integer, SpatReplay.Group> ix = replay.state.get(ixId);
        SpatReplay.Group g = ix == null ? null : ix.get(group);
        return g == null ? new DriveLogic.GroupNow(group, 'U', -1, -1) : SpatReplay.now(group, g, nowMs);
    }

    /** True if at least one approach movement has received a non-unknown SPaT recently. */
    private boolean hasFreshSpat(int ixId, DriveLogic.Match m, long nowMs) {
        if (replay == null || m == null) return false;
        Map<Integer, SpatReplay.Group> ix = replay.state.get(ixId);
        if (ix == null || ix.isEmpty()) return false;
        for (Integer gid : m.movements.values()) {
            SpatReplay.Group g = ix.get(gid);
            if (g != null && g.state != 'U' && nowMs - g.rowTimeMs <= SPAT_FRESH_MS) {
                return true;
            }
        }
        return false;
    }

    private void render() {
        if (previewActive) {
            renderPreview();
            return;
        }
        long nowMs = System.currentTimeMillis();
        Ix ixNear = null;
        DriveLogic.Match m = null;
        List<DriveLogic.Match> corridor = java.util.Collections.emptyList();
        if (!Double.isNaN(posLat) && !intersections.isEmpty()) {
            Ix any = intersections.values().iterator().next();
            corridor = DriveLogic.matchAll(ingressLanes, posLat, posLon, posHeading,
                    posAccuracy, any.laneWidthM, DriveLogic.NEXT_LOOKAHEAD_M);
            // Primary card: prefer the nearest match within LOOKAHEAD_M that has fresh live SPaT,
            // falling back to the nearest mapped match within LOOKAHEAD_M if none have SPaT yet.
            DriveLogic.Match fallback = null;
            for (DriveLogic.Match cand : corridor) {
                if (cand.toStopBarM > DriveLogic.LOOKAHEAD_M) continue;
                if (!intersections.containsKey(cand.intersection)) continue;
                if (fallback == null) fallback = cand;
                if (hasFreshSpat(cand.intersection, cand, nowMs)) {
                    m = cand;
                    break;
                }
            }
            if (m == null) m = fallback;
            if (m != null) ixNear = intersections.get(m.intersection);
        }
        boolean inside = false;
        if (m != null) {
            held = m;
            heldBearing = posHeading;
        } else if (held != null) {
            Ix h = intersections.get(held.intersection);
            if (h != null && !Double.isNaN(posLat)) {
                double[] en = DriveLogic.enu(h.lat, h.lon, posLat, posLon);
                double r = Math.hypot(en[0], en[1]);
                if (r <= h.radiusM + 10) { m = held; ixNear = h; inside = true; }
                else if (posSpeed < 2 && r <= h.radiusM + DriveLogic.LOOKAHEAD_M) { m = held; ixNear = h; }
                else held = null;
            } else {
                held = null;
            }
        }

        // Auto-hide completely when no intersection ahead is detected!
        if (m == null || ixNear == null) {
            detachOverlay();
            return;
        }

        attachOverlay();
        if (!attached) return;

        final int ixId = ixNear.id;
        markMine(ixNear, m);
        shownBearing = Double.isNaN(shownBearing) ? heldBearing : DriveLogic.ease(shownBearing, heldBearing, 0.3);
        approachView.show(ixNear.drawLanes, ixNear.lat, ixNear.lon, shownBearing, ixNear.laneWidthM,
                posLat, posLon, g -> groupNow(ixId, g, nowMs).state);

        distText.setText(inside ? "in box" : String.format(Locale.US, "%.0f m", m.toStopBarM));
        nameText.setText("  ·  " + ixNear.name);
        updateMovementBar(ixId, m, g -> groupNow(ixId, g, nowMs), g -> replay == null ? null : replay.yellowTenths.get(ixId + ":" + g));
        updateCycles(ixNear, m, compass(heldBearing), g -> groupNow(ixId, g, nowMs));

        // Option A multi-row: up to 2 downstream live-SPaT intersections ahead on the same corridor
        List<NextRowData> nextRows = new ArrayList<>(MAX_NEXT_ROWS);
        for (DriveLogic.Match cand : corridor) {
            if (nextRows.size() >= MAX_NEXT_ROWS) break;
            if (cand.intersection == ixId) continue;
            if (!inside && cand.toStopBarM <= m.toStopBarM) continue;
            Ix nix = intersections.get(cand.intersection);
            if (nix == null || !hasFreshSpat(cand.intersection, cand, nowMs)) continue;
            String tag = nextRows.isEmpty() ? "NEXT" : ("+" + (nextRows.size() + 1));
            nextRows.add(buildNextRowData(tag, cand.toStopBarM, nix.name, cand,
                    g -> groupNow(cand.intersection, g, nowMs)));
        }
        updateNextAhead(nextRows);
    }

    /** Live-ticking preview mode so the user can drag and size the HUD box while parked. */
    private void renderPreview() {
        Ix ix = intersections.get(6039);
        if (ix == null && !intersections.isEmpty()) ix = intersections.values().iterator().next();
        if (ix == null) {
            detachOverlay();
            return;
        }
        attachOverlay();
        if (!attached) return;

        // Pick the approach of ix with the most distinct movement groups (e.g. L + S + R)
        DriveLogic.Lane seed = null;
        int bestCount = -1;
        Map<Integer, Map<Character, Integer>> byApproach = new LinkedHashMap<>();
        Map<Integer, DriveLogic.Lane> approachSeed = new LinkedHashMap<>();
        for (DriveLogic.Lane l : ingressLanes) {
            if (l.intersection != ix.id || l.movements.isEmpty()) continue;
            Map<Character, Integer> agg = byApproach.computeIfAbsent(l.approach, k -> new LinkedHashMap<>());
            for (Map.Entry<Character, Integer> e : l.movements.entrySet()) agg.putIfAbsent(e.getKey(), e.getValue());
            approachSeed.putIfAbsent(l.approach, l);
        }
        for (Map.Entry<Integer, Map<Character, Integer>> e : byApproach.entrySet()) {
            int distinctGroups = new java.util.HashSet<>(e.getValue().values()).size();
            int score = distinctGroups * 10 + e.getValue().size();
            if (score > bestCount) {
                bestCount = score;
                seed = approachSeed.get(e.getKey());
            }
        }
        DriveLogic.Match m = new DriveLogic.Match();
        m.intersection = ix.id;
        m.approach = seed != null ? seed.approach : 1;
        m.toStopBarM = 85;
        double bearing = 270;
        if (seed != null && seed.points.length >= 2) {
            bearing = DriveLogic.bearing(
                    DriveLogic.enu(ix.lat, ix.lon, seed.points[1][0], seed.points[1][1]),
                    DriveLogic.enu(ix.lat, ix.lon, seed.points[0][0], seed.points[0][1]));
            for (DriveLogic.Lane l : ingressLanes) {
                if (l.intersection == ix.id && l.approach == m.approach) {
                    for (Map.Entry<Character, Integer> e : l.movements.entrySet()) m.movements.putIfAbsent(e.getKey(), e.getValue());
                }
            }
        }
        if (m.movements.isEmpty()) {
            m.movements.put('L', 3);
            m.movements.put('S', 8);
            m.movements.put('R', 8);
        }

        // Smooth ticking 60s demo cycle so arrows, timers, and cycles feel alive
        double elapsed = ((SystemClock.elapsedRealtime() - previewStartMs) / 1000.0) % 60.0;
        Integer straightGrp = m.movements.get('S') != null ? m.movements.get('S') : m.movements.values().iterator().next();
        Integer leftGrp = m.movements.get('L');
        Map<Integer, DriveLogic.GroupNow> demo = new LinkedHashMap<>();
        int idx = 0;
        for (Integer gid : ix.groupLabels.keySet()) {
            if (gid.equals(straightGrp)) {
                double rem = 18.0 - (elapsed % 18.0);
                char st = rem <= 4.0 ? 'Y' : 'G';
                demo.put(gid, new DriveLogic.GroupNow(gid, st, st == 'Y' ? rem : rem - 4.0, st == 'Y' ? rem : rem - 4.0));
            } else if (gid.equals(leftGrp)) {
                double rem = 42.0 - (elapsed % 42.0);
                demo.put(gid, new DriveLogic.GroupNow(gid, 'R', rem, rem));
            } else {
                double rem = 26.0 + (idx % 3) * 18.0 - (elapsed % 18.0);
                demo.put(gid, new DriveLogic.GroupNow(gid, 'R', Math.max(1.0, rem), Math.max(1.0, rem)));
                idx++;
            }
        }
        if (!demo.containsKey(straightGrp)) {
            demo.put(straightGrp, new DriveLogic.GroupNow(straightGrp, 'G', 14, 14));
        }
        if (leftGrp != null && !demo.containsKey(leftGrp)) {
            demo.put(leftGrp, new DriveLogic.GroupNow(leftGrp, 'R', 42, 42));
        }

        double[] egoPos = DriveLogic.ahead(ix.lat, ix.lon, (bearing + 180) % 360, 48);
        markMine(ix, m);
        approachView.show(ix.drawLanes, ix.lat, ix.lon, bearing, ix.laneWidthM,
                egoPos[0], egoPos[1], g -> {
                    DriveLogic.GroupNow gn = demo.get(g);
                    return gn == null ? 'R' : gn.state;
                });

        distText.setText("85 m");
        nameText.setText("  ·  " + ix.name + " (preview)");
        GroupLookup lookup = g -> demo.getOrDefault(g, new DriveLogic.GroupNow(g, 'R', 35, 35));
        YellowLookup yLookup = g -> g == straightGrp ? 40 : null;
        updateMovementBar(ix.id, m, lookup, yLookup);
        updateCycles(ix, m, compass(bearing), lookup);

        // Show one realistic NEXT row in Preview so the user can check corridor height/placement
        String nextName = "Next Intersection Ahead";
        for (Ix other : intersections.values()) {
            if (other.id != ix.id && other.name != null && !other.name.isEmpty()) {
                nextName = other.name;
                break;
            }
        }
        double nLeft = 24.0 - (elapsed % 24.0);
        double nThru = 16.0 - (elapsed % 16.0);
        char nThruSt = nThru <= 3.5 ? 'Y' : 'G';
        List<NextPillData> demoPills = new ArrayList<>();
        demoPills.add(new NextPillData("L", 'R', DriveLogic.secs(nLeft, nLeft).replace(" s", "s")));
        demoPills.add(new NextPillData("SR", nThruSt, DriveLogic.secs(nThru, nThru).replace(" s", "s")));
        List<NextRowData> previewNext = new ArrayList<>(1);
        previewNext.add(new NextRowData("NEXT", "240 m", nextName, demoPills));
        updateNextAhead(previewNext);
    }

    private interface GroupLookup { DriveLogic.GroupNow get(int group); }
    private interface YellowLookup { Integer yellowTenths(int group); }

    private void updateMovementBar(int ixId, DriveLogic.Match m, GroupLookup lookup, YellowLookup yellowLookup) {
        List<Integer> groups = new ArrayList<>();
        Map<Integer, StringBuilder> icons = new LinkedHashMap<>();
        for (char c : "ULSR".toCharArray()) {
            Integer g = m.movements.get(c);
            if (g == null) continue;
            if (!icons.containsKey(g)) { icons.put(g, new StringBuilder()); groups.add(g); }
            icons.get(g).append(c);
        }
        float d = UiScale.stableDensity(this);
        float sc = uiScale.getOverall();
        float bSc = uiScale.bannerScale();
        String key = ixId + ":" + m.approach + ":" + icons + ":" + Math.round(sc * 100f) + ":" + Math.round(bSc * 100f) + ":" + theme.alphaByte(1f);
        if (!key.equals(barKey)) {
            barKey = key;
            movementBar.removeAllViews();
            int mar = UiScale.ipx(3, d, sc);
            int tileH = UiScale.ipx(92, d, sc);
            for (int i = 0; i < groups.size(); i++) {
                FrameLayout tile = new FrameLayout(this);
                // Bright top accent bar (Design A)
                View topBar = new View(this);
                FrameLayout.LayoutParams topLp = new FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, Math.max(3, UiScale.ipx(4, d, sc)));
                topLp.gravity = Gravity.TOP;
                tile.addView(topBar, topLp);

                // Center arrow + big timer
                TextView body = new TextView(this);
                body.setGravity(Gravity.CENTER);
                body.setTextColor(Color.WHITE);
                body.setTypeface(Typeface.DEFAULT_BOLD);
                UiScale.applyTextPx(body, 22, d, bSc);
                body.setLines(1);
                body.setPadding(UiScale.ipx(4, d, sc), UiScale.ipx(8, d, sc), UiScale.ipx(4, d, sc), UiScale.ipx(4, d, sc));
                tile.addView(body, new FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

                // Optional yellow clearance badge ("Y4s") in top-right corner
                TextView badge = new TextView(this);
                badge.setTextColor(Color.rgb(20, 20, 20));
                badge.setTypeface(Typeface.DEFAULT_BOLD);
                UiScale.applyTextPx(badge, 10.5f, d, sc);
                badge.setPadding(UiScale.ipx(4, d, sc), UiScale.ipx(1, d, sc), UiScale.ipx(4, d, sc), UiScale.ipx(1, d, sc));
                GradientDrawable bgB = new GradientDrawable();
                bgB.setCornerRadius(UiScale.px(4, d, sc));
                bgB.setColor(Color.argb(235, 240, 175, 0));
                badge.setBackground(bgB);
                badge.setVisibility(View.GONE);
                FrameLayout.LayoutParams bLp = new FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                bLp.gravity = Gravity.TOP | Gravity.END;
                bLp.topMargin = UiScale.ipx(7, d, sc);
                bLp.setMarginEnd(UiScale.ipx(5, d, sc));
                tile.addView(badge, bLp);

                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, tileH, 1);
                lp.setMargins(mar, 0, mar, 0);
                movementBar.addView(tile, lp);
            }
        }

        int iconPx = UiScale.ipx(34, d, bSc);
        int iconPad = UiScale.ipx(2, d, sc);
        float radius = UiScale.px(10, d, sc);
        for (int i = 0; i < groups.size(); i++) {
            int gid = groups.get(i);
            DriveLogic.GroupNow g = lookup.get(gid);
            FrameLayout tile = (FrameLayout) movementBar.getChildAt(i);
            View topBar = tile.getChildAt(0);
            TextView body = (TextView) tile.getChildAt(1);
            TextView badge = (TextView) tile.getChildAt(2);

            int baseColor = g.state == 'U' ? Color.rgb(65, 68, 76) : IntersectionsActivity.color(g.state);
            int darkFill = Color.rgb(Color.red(baseColor) * 6 / 10, Color.green(baseColor) * 6 / 10, Color.blue(baseColor) * 6 / 10);
            GradientDrawable tileBg = new GradientDrawable();
            tileBg.setCornerRadius(radius);
            tileBg.setColor(theme.tileColor(darkFill));
            tile.setBackground(tileBg);

            GradientDrawable accentBg = new GradientDrawable();
            accentBg.setCornerRadii(new float[]{radius, radius, radius, radius, 0, 0, 0, 0});
            accentBg.setColor(baseColor);
            topBar.setBackground(accentBg);

            String mv = icons.get(gid).toString();
            String tag = mv + "@" + iconPx;
            if (!tag.equals(body.getTag())) {
                body.setTag(tag);
                body.setCompoundDrawablesWithIntrinsicBounds(null, new MovementIcon(mv, iconPx, Color.WHITE), null, null);
                body.setCompoundDrawablePadding(iconPad);
            }
            String timer = (g.tentative ? "~" : "") + DriveLogic.secs(g.minS, g.maxS).replace(" s", "s");
            body.setText(timer);

            Integer yellow = yellowLookup.yellowTenths(gid);
            if ((g.state == 'G' || g.state == 'g') && yellow != null) {
                badge.setText(String.format(Locale.US, "Y%.0fs", yellow / 10.0));
                badge.setVisibility(View.VISIBLE);
            } else {
                badge.setVisibility(View.GONE);
            }
        }
    }

    private void updateCycles(Ix ix, DriveLogic.Match m, String myDir, GroupLookup lookup) {
        List<DriveLogic.GroupNow> now = new ArrayList<>();
        for (Integer gid : ix.groupLabels.keySet()) now.add(lookup.get(gid));
        List<DriveLogic.Phase> phases = DriveLogic.phases(now);
        int showCount = Math.min(4, phases.size());

        float d = UiScale.stableDensity(this);
        float sc = uiScale.getOverall();
        float pSc = uiScale.phasesScale();

        StringBuilder sig = new StringBuilder();
        sig.append(ix.id).append(':').append(showCount).append(':').append(Math.round(pSc * 100f)).append(':').append(theme.alphaByte(1f));
        if (!sig.toString().equals(cyclesKey)) {
            cyclesKey = sig.toString();
            cyclesList.removeAllViews();
            int rowGap = UiScale.ipx(4, d, sc);
            for (int i = 0; i < showCount; i++) {
                LinearLayout row = new LinearLayout(this);
                row.setOrientation(LinearLayout.HORIZONTAL);
                row.setGravity(Gravity.CENTER_VERTICAL);

                TextView chip = new TextView(this);
                chip.setGravity(Gravity.CENTER);
                chip.setTextColor(Color.WHITE);
                chip.setTypeface(Typeface.DEFAULT_BOLD);
                chip.setSingleLine(true);
                UiScale.applyTextPx(chip, 12.5f, d, pSc);
                chip.setPadding(UiScale.ipx(4, d, sc), UiScale.ipx(2, d, sc), UiScale.ipx(4, d, sc), UiScale.ipx(2, d, sc));
                LinearLayout.LayoutParams cLp = new LinearLayout.LayoutParams(
                        UiScale.ipx(42, d, pSc), ViewGroup.LayoutParams.WRAP_CONTENT);
                cLp.setMarginEnd(UiScale.ipx(6, d, sc));
                row.addView(chip, cLp);

                TextView dirs = new TextView(this);
                dirs.setSingleLine(true);
                dirs.setEllipsize(TextUtils.TruncateAt.END);
                UiScale.applyTextPx(dirs, 12.5f, d, pSc);
                row.addView(dirs, new LinearLayout.LayoutParams(
                        0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));

                LinearLayout.LayoutParams rLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                if (i > 0) rLp.topMargin = rowGap;
                cyclesList.addView(row, rLp);
            }
        }

        float chipRadius = UiScale.px(5, d, sc);
        for (int i = 0; i < showCount; i++) {
            DriveLogic.Phase ph = phases.get(i);
            DriveLogic.GroupNow lead = ph.groups.get(0);
            for (DriveLogic.GroupNow g : ph.groups) {
                if (g.minS >= 0 && (lead.minS < 0 || g.minS < lead.minS)) lead = g;
            }
            LinearLayout row = (LinearLayout) cyclesList.getChildAt(i);
            TextView chip = (TextView) row.getChildAt(0);
            TextView dirs = (TextView) row.getChildAt(1);

            String secs = lead.minS < 0 ? "--" : String.format(Locale.US, "%ds", (long) Math.ceil(ph.current ? lead.minS : ph.startS));
            chip.setText(lead.tentative ? "~" + secs : secs);
            int baseC = lead.state == 'U' ? Color.rgb(65, 68, 76) : IntersectionsActivity.color(lead.state);
            int darkC = Color.rgb(Color.red(baseC) * 6 / 10, Color.green(baseC) * 6 / 10, Color.blue(baseC) * 6 / 10);
            GradientDrawable cBg = new GradientDrawable();
            cBg.setCornerRadius(chipRadius);
            cBg.setColor(theme.tileColor(darkC));
            chip.setBackground(cBg);

            Map<String, String> byDir = new TreeMap<>();
            Map<String, Boolean> mineDir = new TreeMap<>();
            for (DriveLogic.GroupNow g : ph.groups) {
                Map<String, String> mv = ix.groupMoves.get(g.group);
                if (mv == null) continue;
                for (Map.Entry<String, String> e : mv.entrySet()) {
                    byDir.merge(e.getKey(), e.getValue(), (a, z) -> a + z);
                    if (e.getKey().equals(myDir) && m.movements.containsValue(g.group)) mineDir.put(e.getKey(), true);
                }
            }
            SpannableStringBuilder sb = new SpannableStringBuilder();
            int iconPx = Math.round(dirs.getTextSize() * 1.15f);
            boolean first = true;
            for (Map.Entry<String, String> e : byDir.entrySet()) {
                if (!first) sb.append("  ");
                first = false;
                boolean mine = mineDir.containsKey(e.getKey());
                int tc = mine ? theme.primaryTextColor() : theme.secondaryTextColor();
                int d0 = sb.length();
                sb.append(e.getKey()).append(" ");
                int i0 = sb.length();
                sb.append("\uFFFC");
                sb.setSpan(new android.text.style.ImageSpan(new MovementIcon(e.getValue(), iconPx, tc),
                        android.text.style.DynamicDrawableSpan.ALIGN_CENTER), i0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                sb.setSpan(new ForegroundColorSpan(tc), d0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                if (mine) sb.setSpan(new StyleSpan(Typeface.BOLD), d0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
            dirs.setText(sb);
        }
    }

    private static final class NextPillData {
        final String mv;
        final char state;
        final String timer;

        NextPillData(String mv, char state, String timer) {
            this.mv = mv;
            this.state = state;
            this.timer = timer;
        }
    }

    private static final class NextRowData {
        final String tag, dist, name;
        final List<NextPillData> pills;

        NextRowData(String tag, String dist, String name, List<NextPillData> pills) {
            this.tag = tag;
            this.dist = dist;
            this.name = name;
            this.pills = pills;
        }
    }

    private NextRowData buildNextRowData(String tag, double distM, String name,
                                         DriveLogic.Match m, GroupLookup lookup) {
        Map<Integer, StringBuilder> icons = new LinkedHashMap<>();
        for (char c : "ULSR".toCharArray()) {
            Integer g = m.movements.get(c);
            if (g == null) continue;
            icons.computeIfAbsent(g, k -> new StringBuilder()).append(c);
        }
        List<NextPillData> pills = new ArrayList<>(icons.size());
        for (Map.Entry<Integer, StringBuilder> e : icons.entrySet()) {
            DriveLogic.GroupNow gn = lookup.get(e.getKey());
            String timer = (gn.tentative ? "~" : "") + DriveLogic.secs(gn.minS, gn.maxS).replace(" s", "s");
            pills.add(new NextPillData(e.getValue().toString(), gn.state, timer));
        }
        return new NextRowData(tag, String.format(Locale.US, "%.0f m", distM), name, pills);
    }

    private void updateNextAhead(List<NextRowData> rows) {
        if (rows == null || rows.isEmpty()) {
            if (nextDivider.getVisibility() != View.GONE) {
                nextDivider.setVisibility(View.GONE);
                nextList.setVisibility(View.GONE);
                nextList.removeAllViews();
                nextKey = "";
            }
            return;
        }
        nextDivider.setVisibility(View.VISIBLE);
        nextList.setVisibility(View.VISIBLE);

        float d = UiScale.stableDensity(this);
        float sc = uiScale.getOverall();
        float bSc = uiScale.bannerScale();
        StringBuilder sig = new StringBuilder();
        sig.append(rows.size()).append(':').append(Math.round(sc * 100f)).append(':')
                .append(Math.round(bSc * 100f)).append(':').append(theme.alphaByte(1f)).append(':').append(theme.dark);
        for (NextRowData row : rows) sig.append('|').append(row.pills.size());
        if (!sig.toString().equals(nextKey)) {
            nextKey = sig.toString();
            nextList.removeAllViews();
            int rowGap = UiScale.ipx(6, d, sc);
            int pillGap = UiScale.ipx(6, d, sc);
            float tagRadius = UiScale.px(5, d, sc);
            int tagBgCol = theme.dark ? Color.argb(24, 255, 255, 255) : Color.argb(20, 0, 0, 0);
            int tagStrokeCol = theme.dark ? Color.argb(38, 255, 255, 255) : Color.argb(34, 0, 0, 0);
            for (int i = 0; i < rows.size(); i++) {
                LinearLayout rowView = new LinearLayout(this);
                rowView.setOrientation(LinearLayout.HORIZONTAL);
                rowView.setGravity(Gravity.CENTER_VERTICAL);

                TextView tagTv = new TextView(this);
                tagTv.setGravity(Gravity.CENTER);
                tagTv.setTypeface(Typeface.DEFAULT_BOLD);
                tagTv.setSingleLine(true);
                UiScale.applyTextPx(tagTv, 10f, d, sc);
                tagTv.setTextColor(theme.secondaryTextColor());
                tagTv.setPadding(UiScale.ipx(4, d, sc), UiScale.ipx(2, d, sc), UiScale.ipx(4, d, sc), UiScale.ipx(2, d, sc));
                GradientDrawable tagBg = new GradientDrawable();
                tagBg.setCornerRadius(tagRadius);
                tagBg.setColor(tagBgCol);
                tagBg.setStroke(Math.max(1, UiScale.ipx(1f, d, sc)), tagStrokeCol);
                tagTv.setBackground(tagBg);
                LinearLayout.LayoutParams tLp = new LinearLayout.LayoutParams(
                        UiScale.ipx(44, d, sc), ViewGroup.LayoutParams.WRAP_CONTENT);
                tLp.setMarginEnd(UiScale.ipx(8, d, sc));
                rowView.addView(tagTv, tLp);

                TextView distTv = new TextView(this);
                distTv.setTypeface(Typeface.DEFAULT_BOLD);
                distTv.setSingleLine(true);
                UiScale.applyTextPx(distTv, 13.5f, d, sc);
                distTv.setTextColor(Color.rgb(110, 195, 255));
                LinearLayout.LayoutParams dLp = new LinearLayout.LayoutParams(
                        UiScale.ipx(52, d, sc), ViewGroup.LayoutParams.WRAP_CONTENT);
                dLp.setMarginEnd(UiScale.ipx(6, d, sc));
                rowView.addView(distTv, dLp);

                TextView nameTv = new TextView(this);
                nameTv.setSingleLine(true);
                nameTv.setEllipsize(TextUtils.TruncateAt.END);
                UiScale.applyTextPx(nameTv, 13.5f, d, sc);
                nameTv.setTextColor(theme.primaryTextColor());
                LinearLayout.LayoutParams nLp = new LinearLayout.LayoutParams(
                        0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
                nLp.setMarginEnd(UiScale.ipx(8, d, sc));
                rowView.addView(nameTv, nLp);

                LinearLayout pillsRow = new LinearLayout(this);
                pillsRow.setOrientation(LinearLayout.HORIZONTAL);
                pillsRow.setGravity(Gravity.CENTER_VERTICAL);
                int pillCount = rows.get(i).pills.size();
                for (int p = 0; p < pillCount; p++) {
                    LinearLayout pill = new LinearLayout(this);
                    pill.setOrientation(LinearLayout.HORIZONTAL);
                    pill.setGravity(Gravity.CENTER_VERTICAL);

                    View accent = new View(this);
                    pill.addView(accent, new LinearLayout.LayoutParams(
                            Math.max(3, UiScale.ipx(3.5f, d, sc)), ViewGroup.LayoutParams.MATCH_PARENT));

                    TextView label = new TextView(this);
                    label.setGravity(Gravity.CENTER_VERTICAL);
                    label.setTextColor(Color.WHITE);
                    label.setTypeface(Typeface.DEFAULT_BOLD);
                    label.setSingleLine(true);
                    UiScale.applyTextPx(label, 13.5f, d, sc);
                    label.setPadding(UiScale.ipx(7, d, sc), UiScale.ipx(3, d, sc), UiScale.ipx(8, d, sc), UiScale.ipx(3, d, sc));
                    pill.addView(label, new LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

                    LinearLayout.LayoutParams pLp = new LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                    if (p > 0) pLp.setMarginStart(pillGap);
                    pillsRow.addView(pill, pLp);
                }
                rowView.addView(pillsRow, new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

                LinearLayout.LayoutParams rLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                if (i > 0) rLp.topMargin = rowGap;
                nextList.addView(rowView, rLp);
            }
        }

        float pillRadius = UiScale.px(7, d, sc);
        int iconPx = UiScale.ipx(15, d, sc);
        int iconPad = UiScale.ipx(4, d, sc);
        for (int i = 0; i < rows.size(); i++) {
            NextRowData rd = rows.get(i);
            LinearLayout rowView = (LinearLayout) nextList.getChildAt(i);
            ((TextView) rowView.getChildAt(0)).setText(rd.tag);
            ((TextView) rowView.getChildAt(1)).setText(rd.dist);
            ((TextView) rowView.getChildAt(2)).setText(rd.name);
            LinearLayout pillsRow = (LinearLayout) rowView.getChildAt(3);
            for (int p = 0; p < rd.pills.size(); p++) {
                NextPillData pd = rd.pills.get(p);
                LinearLayout pill = (LinearLayout) pillsRow.getChildAt(p);
                View accent = pill.getChildAt(0);
                TextView label = (TextView) pill.getChildAt(1);

                int baseColor = pd.state == 'U' ? Color.rgb(65, 68, 76) : IntersectionsActivity.color(pd.state);
                int darkFill = Color.rgb(Color.red(baseColor) * 6 / 10, Color.green(baseColor) * 6 / 10, Color.blue(baseColor) * 6 / 10);
                GradientDrawable pillBg = new GradientDrawable();
                pillBg.setCornerRadius(pillRadius);
                pillBg.setColor(theme.tileColor(darkFill));
                pill.setBackground(pillBg);

                GradientDrawable accBg = new GradientDrawable();
                accBg.setCornerRadii(new float[]{pillRadius, pillRadius, 0, 0, 0, 0, pillRadius, pillRadius});
                accBg.setColor(baseColor);
                accent.setBackground(accBg);

                String iconTag = pd.mv + "@" + iconPx;
                if (!iconTag.equals(label.getTag())) {
                    label.setTag(iconTag);
                    label.setCompoundDrawablesWithIntrinsicBounds(new MovementIcon(pd.mv, iconPx, Color.WHITE), null, null, null);
                    label.setCompoundDrawablePadding(iconPad);
                }
                label.setText(pd.timer);
            }
        }
    }

    private void markMine(Ix ix, DriveLogic.Match m) {
        for (ApproachView.DrawLane dl : ix.drawLanes) dl.mine = false;
        for (DriveLogic.Lane l : ingressLanes) {
            if (l.intersection != ix.id || l.approach != m.approach) continue;
            for (ApproachView.DrawLane dl : ix.drawLanes) if (dl.points == l.points) dl.mine = true;
        }
    }

    private static String compass(double bearing) {
        return new String[]{"NB", "EB", "SB", "WB"}[(int) Math.round(bearing / 90) % 4];
    }
}
