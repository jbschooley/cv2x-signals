package dev.local.v2xcapture;

import android.Manifest;
import android.app.Activity;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Typeface;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.text.style.StyleSpan;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TimeZone;
import java.util.TreeMap;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Drive screen: the intersection being approached, drawn from J2735 MAP and rotated so the driver
 * comes from the bottom, the driver's own light with its countdown, and every signal group of that
 * intersection. Position is phone GPS, or a simulated drive (Sim) through the sample intersections.
 * SPaT today is a replay of UDOT's published Orem samples; live data needs the C-V2X decoder.
 */
public class IntersectionsActivity extends Activity {
    private static final int TICK_MS = 100;
    private static final double SIM_SPEED_MPS = 15.6;     // ~35 mph
    private static final double SIM_RIGHT_OFFSET_M = 5.5; // right of the road centre, in a lane

    /** One intersection from intersections.json. */
    private static final class Ix {
        int id;
        String name;
        double lat, lon, laneWidthM;
        double radiusM; // centre to the farthest stop bar: the area you're "in" the intersection
        final List<ApproachView.DrawLane> drawLanes = new ArrayList<>();
        /** signal group -> what it controls, e.g. "SB straight+right, NB right" */
        final Map<Integer, String> groupLabels = new TreeMap<>();
        /** signal group -> direction of travel (NB/EB/SB/WB) -> movement letters, e.g. 2 -> {NB: "SR"} */
        final Map<Integer, Map<String, String>> groupMoves = new TreeMap<>();
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final UiScale uiScale = new UiScale();
    private final Map<Integer, Ix> intersections = new LinkedHashMap<>();
    private final List<DriveLogic.Lane> ingressLanes = new ArrayList<>();
    private LinearLayout rootCol, contentArea, rightPane, titleRow;
    private HorizontalScrollView barScroll;
    private ScrollView listScroll;
    private ApproachView view;
    private TextView title, list;
    private LinearLayout movementBar;
    private String barKey = "";
    private Button playButton, speedButton, simButton, dataButton, nearbyButton, sizeButton, hideBarButton, barToggleButton;
    private boolean wideLayout, barHidden;
    private boolean nearby; // testing: also show live phases when not on an approach (parked, off its lanes)
    // "phone" = decoded on this phone as we drive, "drive_" = our earlier drive, "" = UDOT sample
    private String dataPrefix = "phone";
    private volatile long liveMessages, liveLastMs;
    private int lastSpatIx = -1;   // intersection of the latest live SPaT
    private long lastSpatMs;
    private SpatReplay replay;
    private long clockMs;
    private boolean playing = true;
    private int speed = 1;

    private LocationManager locations;
    private boolean sim;
    private DriveLogic.Match held; // last approach matched, kept while driving through the intersection
    private double heldBearing;    // travel direction on that approach: the diagram stays oriented to it
    private double posLat = Double.NaN, posLon, posHeading, posAccuracy, posSpeed;
    private double[] headFrom; // where we were when the heading was last set while stopped
    // GPS fixes come once a second (15 m apart at 35 mph): between them, advance the last fix along its heading
    private double fixLat = Double.NaN, fixLon;
    private long fixMs;           // elapsedRealtime of the fix
    private boolean fixMoving;    // fix had a bearing and speed: safe to extrapolate
    private static final long PREDICT_MAX_MS = 2000; // no newer fix by then: stop advancing rather than drift
    private double shownBearing = Double.NaN; // diagram rotation, eased toward heldBearing so turns don't snap
    private final List<double[]> simRoute = new ArrayList<>();
    private long simStartClock;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        locations = getSystemService(LocationManager.class);
        uiScale.load(this);

        rootCol = new LinearLayout(this);
        rootCol.setOrientation(LinearLayout.VERTICAL);
        rootCol.setBackgroundColor(Color.rgb(25, 25, 28));
        barScroll = new HorizontalScrollView(this);
        barScroll.setHorizontalScrollBarEnabled(false);
        barScroll.setFillViewport(true);
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        barScroll.addView(bar, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        playButton = button(bar, v -> { playing = !playing; updateButtons(); });
        speedButton = button(bar, v -> { speed = speed == 1 ? 4 : speed == 4 ? 16 : 1; updateButtons(); });
        simButton = button(bar, v -> setSim(!sim));
        nearby = getPreferences(MODE_PRIVATE).getBoolean("nearby", false);
        nearbyButton = button(bar, v -> {
            nearby = !nearby;
            getPreferences(MODE_PRIVATE).edit().putBoolean("nearby", nearby).apply();
            updateButtons();
        });
        dataButton = button(bar, v -> {
            dataPrefix = dataPrefix.equals("phone") ? "drive_" : dataPrefix.equals("drive_") ? "" : "phone";
            loadDataset();
            updateButtons();
        });
        sizeButton = button(bar, v -> uiScale.showDialog(this, this::applyUiScale));
        hideBarButton = button(bar, v -> setBarHidden(true));
        barHidden = getPreferences(MODE_PRIVATE).getBoolean("hideTopBar", false);

        titleRow = new LinearLayout(this);
        titleRow.setOrientation(LinearLayout.HORIZONTAL);
        titleRow.setGravity(android.view.Gravity.CENTER_VERTICAL);
        title = new TextView(this);
        title.setTextColor(Color.LTGRAY);
        title.setSingleLine(true); // fixed height: long names get "…" instead of pushing the layout down
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        title.setOnClickListener(v -> setBarHidden(!barHidden));
        barToggleButton = new Button(this);
        barToggleButton.setAllCaps(false);
        barToggleButton.setBackgroundColor(Color.rgb(45, 45, 52));
        barToggleButton.setTextColor(Color.LTGRAY);
        barToggleButton.setOnClickListener(v -> setBarHidden(!barHidden));
        titleRow.addView(title, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        titleRow.addView(barToggleButton, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        movementBar = new LinearLayout(this);
        view = new ApproachView(this);
        list = new TextView(this);
        list.setTypeface(Typeface.MONOSPACE);
        list.setTextColor(Color.LTGRAY);
        listScroll = new ScrollView(this);
        listScroll.addView(list);

        contentArea = new LinearLayout(this);
        rightPane = new LinearLayout(this);
        rightPane.setOrientation(LinearLayout.VERTICAL);

        rootCol.addView(barScroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        rootCol.addView(contentArea, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
        arrangeContent(false);
        rootCol.addOnLayoutChangeListener((v, l, t, r, bot, ol, ot, or, ob) -> updateLayoutForSize(r - l, bot - t));
        setContentView(rootCol);
        applyBarVisibility();
        applyUiScale();
        updateButtons();

        if (!loadDataset()) return;
        startGps();
        ui.post(tick);
    }

    private void setBarHidden(boolean hidden) {
        barHidden = hidden;
        getPreferences(MODE_PRIVATE).edit().putBoolean("hideTopBar", hidden).apply();
        applyBarVisibility();
        updateButtons();
    }

    private void applyBarVisibility() {
        if (barScroll != null) {
            barScroll.setVisibility(barHidden ? android.view.View.GONE : android.view.View.VISIBLE);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        uiScale.load(this);
        applyUiScale();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applyUiScale();
    }

    private void updateLayoutForSize(int widthPx, int heightPx) {
        if (widthPx <= 0 || heightPx <= 0) return;
        float density = UiScale.stableDensity(this);
        boolean wantWide = widthPx > heightPx * 1.15f && widthPx >= Math.round(460f * density);
        if (wantWide != wideLayout) {
            wideLayout = wantWide;
            arrangeContent(wantWide);
        }
    }

    private void arrangeContent(boolean wide) {
        detachFromParent(titleRow);
        detachFromParent(movementBar);
        detachFromParent(view);
        detachFromParent(listScroll);
        detachFromParent(rightPane);
        contentArea.removeAllViews();
        rightPane.removeAllViews();
        if (wide) {
            if (getActionBar() != null) getActionBar().hide();
            contentArea.setOrientation(LinearLayout.HORIZONTAL);
            contentArea.addView(view, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 5));
            rightPane.addView(titleRow, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
            rightPane.addView(movementBar, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
            rightPane.addView(listScroll, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
            contentArea.addView(rightPane, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 4));
        } else {
            if (getActionBar() != null) getActionBar().show();
            contentArea.setOrientation(LinearLayout.VERTICAL);
            contentArea.addView(titleRow, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
            contentArea.addView(movementBar, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
            contentArea.addView(view, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 5));
            contentArea.addView(listScroll, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 4));
        }
    }

    private static void detachFromParent(android.view.View child) {
        if (child.getParent() instanceof ViewGroup) ((ViewGroup) child.getParent()).removeView(child);
    }

    private void applyUiScale() {
        float density = UiScale.stableDensity(this);
        float cScale = uiScale.controlsScale();
        float pScale = uiScale.phasesScale();
        int btnPadH = UiScale.ipx(8, density, cScale);
        int btnPadV = UiScale.ipx(6, density, cScale);
        int btnMinH = UiScale.ipx(36, density, cScale);
        for (Button btn : new Button[]{playButton, speedButton, simButton, nearbyButton, dataButton, sizeButton, hideBarButton}) {
            if (btn == null) continue;
            UiScale.applyTextPx(btn, 13, density, cScale);
            btn.setPadding(btnPadH, btnPadV, btnPadH, btnPadV);
            btn.setMinWidth(0);
            btn.setMinimumWidth(0);
            btn.setMinHeight(btnMinH);
            btn.setMinimumHeight(btnMinH);
            btn.setSingleLine(true);
        }
        if (barToggleButton != null) {
            UiScale.applyTextPx(barToggleButton, 12, density, cScale);
            int tPadH = UiScale.ipx(8, density, cScale);
            int tPadV = UiScale.ipx(3, density, cScale);
            int tMinH = UiScale.ipx(26, density, cScale);
            barToggleButton.setPadding(tPadH, tPadV, tPadH, tPadV);
            barToggleButton.setMinWidth(0);
            barToggleButton.setMinimumWidth(0);
            barToggleButton.setMinHeight(tMinH);
            barToggleButton.setMinimumHeight(tMinH);
            barToggleButton.setSingleLine(true);
            LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) barToggleButton.getLayoutParams();
            if (lp != null) {
                int mar = UiScale.ipx(4, density, cScale);
                lp.setMargins(mar, mar, mar, mar);
                barToggleButton.setLayoutParams(lp);
            }
        }
        UiScale.applyTextPx(title, 14, density, cScale);
        title.setPadding(UiScale.ipx(10, density, cScale), UiScale.ipx(4, density, cScale),
                UiScale.ipx(6, density, cScale), UiScale.ipx(4, density, cScale));
        UiScale.applyTextPx(list, 14, density, pScale);
        list.setPadding(UiScale.ipx(10, density, pScale), UiScale.ipx(6, density, pScale),
                UiScale.ipx(10, density, pScale), UiScale.ipx(6, density, pScale));
        view.setUiScale(density, uiScale.diagramScale());
        barKey = ""; // force movement bar rebuild with new bannerScale
        updateButtons();
        if (replay != null) render();
    }

    /** (Re)load MAP + SPaT for the selected dataset and restart the replay. */
    private boolean loadDataset() {
        intersections.clear();
        ingressLanes.clear();
        simRoute.clear();
        held = null;
        barKey = "";
        LiveDecoder.stop(this);
        liveMessages = 0;
        liveLastMs = 0;
        if (isLive()) {
            try {
                replay = new SpatReplay(new java.io.ByteArrayInputStream("t_ms,intersection,now_tenths,groups\n".getBytes(StandardCharsets.UTF_8)));
            } catch (IOException e) {
                return false; // can't happen: in-memory header only
            }
            try { // MAPs decoded earlier (geometry rarely changes): the bundled seed, then this phone's own
                loadIntersections("maps_cache.json");
                JSONArray saved = LiveDecoder.savedMaps(savedMapFile());
                for (int i = 0; i < saved.length(); i++) addIntersection(saved.getJSONObject(i));
            } catch (IOException | JSONException ignored) { }
            replay.loadYellows(getPreferences(MODE_PRIVATE).getString("yellows", ""));
            buildSimRoute();
            simStartClock = System.currentTimeMillis();
            LiveDecoder.start(this, savedMapFile(), o -> ui.post(() -> applyLive(o)));
            return true;
        }
        try {
            loadIntersections(dataPrefix + "intersections.json");
            try (InputStream in = getAssets().open(dataPrefix + "spat.csv")) { replay = new SpatReplay(in); }
            replay.loadYellows(getPreferences(MODE_PRIVATE).getString("yellows", ""));
        } catch (IOException | JSONException e) {
            title.setText("cannot load data: " + e.getMessage());
            return false;
        }
        buildSimRoute();
        clockMs = replay.startMs();
        simStartClock = clockMs;
        return true;
    }

    private Button button(LinearLayout bar, android.view.View.OnClickListener l) {
        Button btn = new Button(this);
        btn.setAllCaps(false);
        btn.setOnClickListener(l);
        bar.addView(btn, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        return btn;
    }

    /** Live data, decoded on this phone. */
    private boolean isLive() { return dataPrefix.equals("phone"); }

    private java.io.File savedMapFile() { return new java.io.File(getFilesDir(), "maps_cache.json"); }

    private String liveStatus() {
        String age = liveLastMs == 0 ? "none yet" : ((System.currentTimeMillis() - liveLastMs) / 1000) + " s ago";
        return String.format(Locale.US, "  PHONE · %d msgs, last %s · decoded %d/%d captures, %d skipped",
                liveMessages, age, LiveDecoder.decoded.get(), LiveDecoder.captures.get(), LiveDecoder.dropped.get());
    }

    private void applyLive(JSONObject o) {
        if (!isLive()) return;
        try {
            if (o.has("map")) addIntersection(o.getJSONObject("map"));
            if (o.has("spat")) {
                JSONObject p = o.getJSONObject("spat");
                replay.apply(p.getLong("t"), p.getInt("id"), p.getInt("now"), p.getString("groups"));
                lastSpatIx = p.getInt("id");
                lastSpatMs = System.currentTimeMillis();
            }
            liveMessages++;
            liveLastMs = System.currentTimeMillis();
        } catch (JSONException ignored) { }
    }

    @Override
    protected void onPause() {
        if (replay != null) getPreferences(MODE_PRIVATE).edit().putString("yellows", replay.yellowsString()).apply();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        LiveDecoder.stop(this);
        ui.removeCallbacks(tick);
        locations.removeUpdates(gps);
        super.onDestroy();
    }

    private void updateButtons() {
        playButton.setText(playing ? "Pause" : "Play");
        speedButton.setText(speed + "×");
        simButton.setText(sim ? "Sim on" : "Sim off");
        nearbyButton.setText(nearby ? "Nearby on" : "Nearby off");
        dataButton.setText(isLive() ? "Phone" : dataPrefix.isEmpty() ? "UDOT" : "My drive");
        if (sizeButton != null) sizeButton.setText("Size " + UiScale.pct(uiScale.getOverall()));
        if (hideBarButton != null) hideBarButton.setText("Hide ▴");
        if (barToggleButton != null) barToggleButton.setText(barHidden ? "Controls ▾" : "Hide ▴");
    }

    // ── position ─────────────────────────────────────────────────────────

    private void setSim(boolean on) {
        sim = on;
        posLat = Double.NaN;
        fixLat = Double.NaN;
        if (on) { locations.removeUpdates(gps); simStartClock = clockMs; }
        else startGps();
        updateButtons();
    }

    private void startGps() {
        if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.ACCESS_FINE_LOCATION}, 1);
            return;
        }
        try {
            locations.requestLocationUpdates(LocationManager.GPS_PROVIDER, 500, 0, gps, Looper.getMainLooper());
        } catch (SecurityException ignored) { }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] perms, int[] results) {
        if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED && !sim) startGps();
    }

    private final LocationListener gps = loc -> {
        if (sim) return;
        posLat = loc.getLatitude();
        posLon = loc.getLongitude();
        posAccuracy = loc.hasAccuracy() ? loc.getAccuracy() : 50;
        posSpeed = loc.hasSpeed() ? loc.getSpeed() : 0;
        if (loc.hasBearing() && posSpeed > 1) posHeading = loc.getBearing();
        else if (headFrom == null) headFrom = new double[]{posLat, posLon};
        else { // stopped or no bearing: keep the last heading unless clearly moved (beyond GPS wander at a light)
            double[] d = DriveLogic.enu(headFrom[0], headFrom[1], posLat, posLon);
            if (Math.hypot(d[0], d[1]) > Math.max(15, 2 * posAccuracy)) { posHeading = DriveLogic.bearing(new double[]{0, 0}, d); headFrom = null; }
        }
        if (loc.hasBearing() && posSpeed > 1) headFrom = null;
        fixLat = posLat;
        fixLon = posLon;
        fixMs = loc.getElapsedRealtimeNanos() / 1_000_000;
        fixMoving = loc.hasBearing() && posSpeed > 1;
    };

    /** Position now: the last fix, moved on at its speed and heading for the time since it was taken. */
    private void predictPosition() {
        if (Double.isNaN(fixLat) || !fixMoving) return;
        long dt = Math.min(SystemClock.elapsedRealtime() - fixMs, PREDICT_MAX_MS);
        double[] p = DriveLogic.ahead(fixLat, fixLon, posHeading, posSpeed * Math.max(0, dt) / 1000.0);
        posLat = p[0];
        posLon = p[1];
    }

    /** A route through every intersection centre (south to north), offset into the right-hand lanes. */
    private void buildSimRoute() {
        List<double[]> c = new ArrayList<>();
        for (Ix ix : intersections.values()) c.add(new double[]{ix.lat, ix.lon});
        if (c.size() < 2) return;
        c.sort((a, z) -> Double.compare(a[0], z[0]));
        simRoute.add(extend(c.get(0), c.get(1), -450));
        simRoute.addAll(c);
        simRoute.add(extend(c.get(c.size() - 2), c.get(c.size() - 1), 250));
    }

    /** Point beyond b (or before a when metres < 0) along the a->b direction. */
    private static double[] extend(double[] a, double[] b, double metres) {
        double[] d = DriveLogic.enu(a[0], a[1], b[0], b[1]);
        double len = Math.hypot(d[0], d[1]);
        double[] base = metres < 0 ? a : b;
        double k = metres / len;
        return new double[]{base[0] + d[1] * k / 111320, base[1] + d[0] * k / (111320 * Math.cos(Math.toRadians(a[0])))};
    }

    private void updateSimPosition() {
        if (simRoute.size() < 2) return;
        double travelled = Math.max(0, (clockMs - simStartClock) / 1000.0 * SIM_SPEED_MPS);
        for (int i = 1; i < simRoute.size(); i++) {
            double[] a = simRoute.get(i - 1), z = simRoute.get(i);
            double[] d = DriveLogic.enu(a[0], a[1], z[0], z[1]);
            double len = Math.hypot(d[0], d[1]);
            if (travelled <= len || i == simRoute.size() - 1) {
                double t = Math.min(1, travelled / len);
                double east = d[0] * t + d[1] / len * SIM_RIGHT_OFFSET_M; // right = heading + 90°
                double north = d[1] * t - d[0] / len * SIM_RIGHT_OFFSET_M;
                posLat = a[0] + north / 111320;
                posLon = a[1] + east / (111320 * Math.cos(Math.toRadians(a[0])));
                posHeading = DriveLogic.bearing(new double[]{0, 0}, d);
                posAccuracy = 1.5;
                posSpeed = t >= 1 ? 0 : SIM_SPEED_MPS;
                if (t >= 1) simStartClock = clockMs; // loop the route
                return;
            }
            travelled -= len;
        }
    }

    // ── data ─────────────────────────────────────────────────────────────

    private void loadIntersections(String asset) throws IOException, JSONException {
        byte[] raw;
        try (InputStream in = getAssets().open(asset)) { raw = in.readAllBytes(); }
        JSONArray arr = new JSONArray(new String(raw, StandardCharsets.UTF_8));
        for (int i = 0; i < arr.length(); i++) addIntersection(arr.getJSONObject(i));
    }

    /** Add or replace one intersection (J2735 MAP in the app's format), from assets or received live. */
    private void addIntersection(JSONObject o) throws JSONException {
        int replacing = o.getInt("id");
        ingressLanes.removeIf(l -> l.intersection == replacing);
        Ix ix = new Ix();
        ix.id = o.getInt("id");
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
                        String label = dir + " " + movementWord(m);
                        ix.groupMoves.computeIfAbsent(group, x -> new TreeMap<>())
                                .merge(dir, String.valueOf(m), (a, z) -> a.contains(z) ? a : a + z);
                        List<String> g = labels.computeIfAbsent(group, x -> new ArrayList<>());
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

    private static String compass(double bearing) {
        return new String[]{"NB", "EB", "SB", "WB"}[(int) Math.round(bearing / 90) % 4];
    }

    private static String movementWord(char m) {
        switch (m) {
            case 'S': return "straight";
            case 'L': return "left";
            case 'R': return "right";
            case 'U': return "U-turn";
            default: return String.valueOf(m);
        }
    }

    // ── tick ─────────────────────────────────────────────────────────────

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            if (isLive()) clockMs = System.currentTimeMillis(); // live SPaT is applied as it arrives
            else {
                if (playing) clockMs += (long) TICK_MS * speed;
                if (clockMs > replay.endMs()) { clockMs = replay.startMs(); simStartClock = clockMs; } // loop the sample
                replay.advanceTo(clockMs);
            }
            if (sim) updateSimPosition(); else predictPosition();
            render();
            ui.postDelayed(this, TICK_MS);
        }
    };

    private SpatReplay.Group group(int intersection, int group) {
        Map<Integer, SpatReplay.Group> ix = replay.state.get(intersection);
        return ix == null ? null : ix.get(group);
    }

    /** A group as shown now, advanced past its end time if no newer SPaT came (see SpatReplay.now). */
    private DriveLogic.GroupNow groupNow(int intersection, int group) {
        SpatReplay.Group g = group(intersection, group);
        return g == null ? new DriveLogic.GroupNow(group, 'U', -1, -1) : SpatReplay.now(group, g, clockMs);
    }

    /** Phase list chip: time until this phase changes (current) or turns green; '~' when predicted. */
    private static String chip(DriveLogic.Phase ph, DriveLogic.GroupNow lead) {
        String c = lead.minS < 0 ? " -- " : String.format(Locale.US, " %3ds ", (long) Math.ceil(ph.current ? lead.minS : ph.startS));
        return lead.tentative ? "~" + c.substring(1) : c;
    }

    private void render() {
        SimpleDateFormat f = new SimpleDateFormat("MMM d HH:mm:ss", Locale.US);
        f.setTimeZone(TimeZone.getTimeZone("America/Denver"));
        String status = f.format(new Date(clockMs)) + (isLive() ? liveStatus() : dataPrefix.isEmpty() ? "  UDOT replay" : "  replay of our drive") + (sim ? " · sim drive" : "")
                + (Double.isNaN(posLat) ? "" : String.format(Locale.US, "  GPS ±%.0f m  %.0f mph", posAccuracy, posSpeed * 2.237));
        if (Double.isNaN(posLat)) {
            show("Waiting for GPS…", Color.rgb(60, 60, 65), null, status);
            return;
        }
        Ix ixNear = null;
        DriveLogic.Match m = null;
        if (!intersections.isEmpty()) {
            Ix any = intersections.values().iterator().next();
            m = DriveLogic.match(ingressLanes, posLat, posLon, posHeading, posAccuracy, any.laneWidthM);
            if (m != null) ixNear = intersections.get(m.intersection);
        }
        boolean inside = false;
        if (m != null) { held = m; heldBearing = posHeading; }
        else if (held != null) {
            // past the stop bar: keep showing it until we've left the intersection's footprint; stopped (queued at
            // the light, where GPS wanders off the lane) keep it while within the approach's reach
            Ix h = intersections.get(held.intersection);
            double[] en = DriveLogic.enu(h.lat, h.lon, posLat, posLon);
            double r = Math.hypot(en[0], en[1]);
            if (r <= h.radiusM + 10) { m = held; ixNear = h; inside = true; }
            else if (posSpeed < 2 && r <= h.radiusM + DriveLogic.LOOKAHEAD_M) { m = held; ixNear = h; }
            else held = null;
        }
        boolean offApproach = false;
        if (m == null || ixNear == null) {
            Ix known = lastSpatIx >= 0 ? intersections.get(lastSpatIx) : null;
            boolean fresh = isLive() && lastSpatIx >= 0 && System.currentTimeMillis() - lastSpatMs < 30000;
            if (fresh && known != null && nearby) {
                // Nearby (testing): parked or off its lanes, show the full view, oriented from where we are toward it
                double[] en = DriveLogic.enu(known.lat, known.lon, posLat, posLon);
                m = new DriveLogic.Match();
                m.intersection = known.id;
                m.approach = -1;
                m.toStopBarM = Math.hypot(en[0], en[1]);
                heldBearing = (Math.toDegrees(Math.atan2(-en[0], -en[1])) + 360) % 360;
                ixNear = known;
                offApproach = true;
            } else if (fresh && known == null) {
                // live SPaT from an intersection we can't place (no MAP yet): show its phases anyway
                show("Signal " + lastSpatIx + " (no map yet)", Color.rgb(60, 60, 65), null, status);
                list.setText(spatOnly(lastSpatIx, status));
                return;
            } else {
                show("No signal ahead", Color.rgb(60, 60, 65), null, status);
                return;
            }
        }
        final int ixId = ixNear.id;
        // mark the driver's lanes and draw
        List<ApproachView.DrawLane> draw = new ArrayList<>();
        for (ApproachView.DrawLane dl : ixNear.drawLanes) draw.add(dl);
        markMine(ixNear, m);
        shownBearing = Double.isNaN(shownBearing) ? heldBearing : DriveLogic.ease(shownBearing, heldBearing, 0.3);
        view.show(draw, ixNear.lat, ixNear.lon, shownBearing, ixNear.laneWidthM, posLat, posLon, g -> groupNow(ixId, g).state);

        title.setText((inside ? "in intersection" : String.format(Locale.US, "%.0f m", m.toStopBarM)) + " · " + ixNear.name
                + (offApproach ? " (nearby)" : ""));
        status = (m.lane != null ? "Lane " + m.lane.id : "Lane unknown") + "  ·  " + status;
        updateMovementBar(ixId, m);

        // phases: one line each, current first, then in the order they turn green
        String myDir = compass(heldBearing);
        List<DriveLogic.GroupNow> now = new ArrayList<>();
        for (Integer gid : ixNear.groupLabels.keySet()) now.add(groupNow(ixId, gid));
        SpannableStringBuilder sb = new SpannableStringBuilder();
        for (DriveLogic.Phase ph : DriveLogic.phases(now)) {
            DriveLogic.GroupNow lead = ph.groups.get(0);
            for (DriveLogic.GroupNow g : ph.groups) if (g.minS >= 0 && (lead.minS < 0 || g.minS < lead.minS)) lead = g;
            int c0 = sb.length();
            sb.append(chip(ph, lead));
            sb.setSpan(new android.text.style.BackgroundColorSpan(lead.state == 'U' ? Color.rgb(60, 60, 65) : darker(color(lead.state))),
                    c0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            sb.setSpan(new ForegroundColorSpan(Color.WHITE), c0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            sb.setSpan(new StyleSpan(Typeface.BOLD), c0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            // movements of the phase, merged by direction of travel: "NB ↑→  SB ↑→"
            Map<String, String> byDir = new TreeMap<>();
            Map<String, Boolean> mineDir = new TreeMap<>();
            for (DriveLogic.GroupNow g : ph.groups) {
                Map<String, String> mv = ixNear.groupMoves.get(g.group);
                if (mv == null) continue;
                for (Map.Entry<String, String> e : mv.entrySet()) {
                    byDir.merge(e.getKey(), e.getValue(), (a, z) -> a + z);
                    if (e.getKey().equals(myDir) && m.movements.containsValue(g.group)) mineDir.put(e.getKey(), true);
                }
            }
            for (Map.Entry<String, String> e : byDir.entrySet()) {
                int d0 = sb.length();
                boolean mine = mineDir.containsKey(e.getKey());
                sb.append("  ").append(e.getKey()).append(" ");
                int i0 = sb.length();
                sb.append("\uFFFC"); // replaced by the movement icons
                int px = Math.round(list.getTextSize() * 1.25f);
                sb.setSpan(new android.text.style.ImageSpan(new MovementIcon(e.getValue(), px,
                        mine ? Color.WHITE : Color.rgb(150, 150, 155)), android.text.style.DynamicDrawableSpan.ALIGN_CENTER),
                        i0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                sb.setSpan(new ForegroundColorSpan(mine ? Color.WHITE : Color.rgb(150, 150, 155)), d0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                if (mine) sb.setSpan(new StyleSpan(Typeface.BOLD), d0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
            sb.append("\n\n");
        }
        sb.append(status);
        list.setText(sb);
    }

    /**
     * The driver's movements (U, left, straight, right) as cells; movements on the same signal
     * share a cell, icons in U-L-S-R order. Each cell is coloured by state, with its timer.
     */
    private void updateMovementBar(int ixId, DriveLogic.Match m) {
        List<Integer> groups = new ArrayList<>();
        Map<Integer, StringBuilder> icons = new LinkedHashMap<>();
        for (char c : "ULSR".toCharArray()) {
            Integer g = m.movements.get(c);
            if (g == null) continue;
            if (!icons.containsKey(g)) { icons.put(g, new StringBuilder()); groups.add(g); }
            icons.get(g).append(c);
        }
        float density = UiScale.stableDensity(this);
        float bScale = uiScale.bannerScale();
        String key = ixId + ":" + m.approach + ":" + icons + ":" + Math.round(bScale * 100f);
        if (!key.equals(barKey)) {
            barKey = key;
            movementBar.removeAllViews();
            int padH = UiScale.ipx(4, density, bScale);
            int padV = UiScale.ipx(6, density, bScale);
            int mar = UiScale.ipx(2, density, bScale);
            for (int i = 0; i < groups.size(); i++) {
                TextView cell = new TextView(this);
                cell.setGravity(android.view.Gravity.CENTER);
                cell.setTextColor(Color.WHITE);
                cell.setTypeface(Typeface.DEFAULT_BOLD);
                UiScale.applyTextPx(cell, 18, density, bScale);
                cell.setLines(1);
                cell.setPadding(padH, padV, padH, padV);
                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1);
                lp.setMargins(mar, mar, mar, mar);
                movementBar.addView(cell, lp);
            }
        }
        int iconPx = UiScale.ipx(48, density, bScale);
        int iconPad = UiScale.ipx(3, density, bScale);
        for (int i = 0; i < groups.size(); i++) {
            DriveLogic.GroupNow g = groupNow(ixId, groups.get(i));
            TextView cell = (TextView) movementBar.getChildAt(i);
            String timer = (g.tentative ? "~" : "") + DriveLogic.secs(g.minS, g.maxS);
            Integer yellow = replay.yellowTenths.get(ixId + ":" + groups.get(i));
            if ((g.state == 'G' || g.state == 'g') && yellow != null) timer += String.format(Locale.US, " Y%.0fs", yellow / 10.0); // learned clearance ahead
            String mv = icons.get(groups.get(i)).toString();
            String tag = mv + "@" + iconPx;
            if (!tag.equals(cell.getTag())) { // icons only change with the approach or banner scale
                cell.setTag(tag);
                cell.setCompoundDrawablesWithIntrinsicBounds(null, new MovementIcon(mv, iconPx, Color.WHITE), null, null);
                cell.setCompoundDrawablePadding(iconPad);
            }
            cell.setText(timer.replace(" s", "s"));
            cell.setBackgroundColor(g.state == 'U' ? Color.rgb(60, 60, 65) : darker(color(g.state)));
        }
    }

    private void markMine(Ix ix, DriveLogic.Match m) {
        // the driver's approach: ingress lanes whose stop bar sits on the matched approach
        for (ApproachView.DrawLane dl : ix.drawLanes) dl.mine = false;
        for (DriveLogic.Lane l : ingressLanes) {
            if (l.intersection != ix.id || l.approach != m.approach) continue;
            if (m.lane != null && l != m.lane) continue;
            for (ApproachView.DrawLane dl : ix.drawLanes) if (dl.points == l.points) dl.mine = true;
        }
    }

    /** Phases of an intersection we have SPaT but no MAP for: signal group numbers only. */
    private CharSequence spatOnly(int ixId, String status) {
        Map<Integer, SpatReplay.Group> st = replay.state.get(ixId);
        List<DriveLogic.GroupNow> now = new ArrayList<>();
        if (st != null) for (Map.Entry<Integer, SpatReplay.Group> e : new TreeMap<>(st).entrySet()) {
            now.add(SpatReplay.now(e.getKey(), e.getValue(), clockMs));
        }
        SpannableStringBuilder sb = new SpannableStringBuilder();
        for (DriveLogic.Phase ph : DriveLogic.phases(now)) {
            DriveLogic.GroupNow lead = ph.groups.get(0);
            int c0 = sb.length();
            sb.append(chip(ph, lead));
            sb.setSpan(new android.text.style.BackgroundColorSpan(darker(color(lead.state))), c0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            sb.setSpan(new ForegroundColorSpan(Color.WHITE), c0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            sb.append("  groups");
            for (DriveLogic.GroupNow g : ph.groups) sb.append(" ").append(String.valueOf(g.group));
            sb.append("\n\n");
        }
        return sb.append(status);
    }

    /** No intersection to show: keep every section in place with placeholders. */
    private void show(String head, int bg, String unused, String status) {
        title.setText(head);
        float density = UiScale.stableDensity(this);
        float bScale = uiScale.bannerScale();
        String phKey = "placeholder:" + Math.round(bScale * 100f);
        if (!barKey.equals(phKey)) {
            barKey = phKey;
            movementBar.removeAllViews();
            int px = UiScale.ipx(48, density, bScale);
            int padH = UiScale.ipx(4, density, bScale);
            int padV = UiScale.ipx(6, density, bScale);
            int mar = UiScale.ipx(2, density, bScale);
            int iconPad = UiScale.ipx(3, density, bScale);
            for (char mv : "LSR".toCharArray()) {
                TextView cell = new TextView(this);
                cell.setGravity(android.view.Gravity.CENTER);
                cell.setTextColor(Color.rgb(120, 120, 125));
                cell.setTypeface(Typeface.DEFAULT_BOLD);
                UiScale.applyTextPx(cell, 18, density, bScale);
                cell.setLines(1);
                cell.setPadding(padH, padV, padH, padV);
                cell.setBackgroundColor(Color.rgb(45, 45, 50));
                cell.setCompoundDrawablesWithIntrinsicBounds(null, new MovementIcon(String.valueOf(mv), px, Color.rgb(90, 90, 95)), null, null);
                cell.setCompoundDrawablePadding(iconPad);
                cell.setText("--");
                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1);
                lp.setMargins(mar, mar, mar, mar);
                movementBar.addView(cell, lp);
            }
        }
        view.showMessage(head);
        SpannableStringBuilder sb = new SpannableStringBuilder();
        sb.append("  --  ");
        sb.setSpan(new android.text.style.BackgroundColorSpan(Color.rgb(45, 45, 50)), 0, sb.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        sb.append("  no phases yet\n\n").append(status);
        list.setText(sb);
    }

    private static String cap(String s) { return s.isEmpty() ? s : Character.toUpperCase(s.charAt(0)) + s.substring(1); }

    private static int darker(int c) {
        return Color.rgb(Color.red(c) * 6 / 10, Color.green(c) * 6 / 10, Color.blue(c) * 6 / 10);
    }

    static int color(char state) {
        switch (state) {
            case 'G': case 'g': return Color.rgb(0, 170, 0);
            case 'Y': case 'y': case 'f': return Color.rgb(255, 180, 0);
            case 'R': case 'F': return Color.rgb(220, 0, 0);
            default: return Color.GRAY;
        }
    }
}
