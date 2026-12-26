package dev.local.v2xcapture;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.view.View;
import java.util.ArrayList;
import java.util.List;

/**
 * Schematic of one intersection from its MAP lanes, rotated so the driver's approach comes from
 * the bottom of the screen. Ingress lanes are coloured by their signal state.
 */
final class ApproachView extends View {
    static final double RADIUS_M = 40; // at least this many metres from the centre fit in the view
    static final double STOP_BAR_MARGIN_M = 12; // room beyond the farthest stop bar for its arrows
    static final double MAX_RADIUS_M = 120; // zoom-out limit: lanes stay ~15 px wide (6210's stop bars reach 171 m)
    static final float CENTER_Y = 0.42f; // intersection a bit above centre: more of the approach shows

    /** A lane to draw. points: lat/lon pairs, points[0] at the intersection. */
    static final class DrawLane {
        boolean ingress, mine;
        int group = -1;
        String movements = ""; // S/L/R/U letters this lane allows
        double[][] points;
    }

    interface StateLookup { char state(int group); }

    private List<DrawLane> lanes = new ArrayList<>();
    private double refLat, refLon, upBearing, laneWidthM = 3.66;
    private double posLat = Double.NaN, posLon;
    private String message = "";
    private StateLookup states = g -> 'U';
    private float stableDensity = 2.0f;
    private float uiScale = 1.0f;
    private float cornerRadiusPx = 0f;
    private int roundedBgColor = 0;
    private final Paint bgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path clipPath = new Path();

    private final Paint lanePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint outline = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint stopBar = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint glyph = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint me = new Paint(Paint.ANTI_ALIAS_FLAG);

    ApproachView(Context c) {
        super(c);
        stableDensity = UiScale.stableDensity(c);
        lanePaint.setStyle(Paint.Style.STROKE);
        lanePaint.setStrokeCap(Paint.Cap.BUTT);
        outline.setStyle(Paint.Style.STROKE);
        outline.setColor(Color.WHITE);
        stopBar.setColor(Color.WHITE);
        stopBar.setStrokeWidth(Math.max(2f, 1.8f * stableDensity));
        glyph.setColor(Color.WHITE);
        glyph.setTextAlign(Paint.Align.CENTER);
        glyph.setFakeBoldText(true);
        text.setColor(Color.LTGRAY);
        text.setTextAlign(Paint.Align.CENTER);
        text.setTextSize(18f * stableDensity);
        me.setColor(Color.rgb(30, 110, 255));
        setBackgroundColor(Color.rgb(25, 25, 28));
    }

    /** Optional rounded translucent background for HUD overlay mode (0 disables rounding). */
    void setRoundedBackground(int bgColor, float radiusPx) {
        this.roundedBgColor = bgColor;
        this.cornerRadiusPx = Math.max(0f, radiusPx);
        setBackgroundColor(Color.TRANSPARENT);
        invalidate();
    }

    /** Scale diagram zoom, strokes, labels, and ego marker independently of system display settings. */
    void setUiScale(float density, float diagramScale) {
        this.stableDensity = density > 0 ? density : 1.0f;
        this.uiScale = UiScale.clampEffective(diagramScale);
        stopBar.setStrokeWidth(Math.max(2f, 1.8f * this.stableDensity * this.uiScale));
        text.setTextSize(18f * this.stableDensity * this.uiScale);
        invalidate();
    }

    /** Show an intersection; upBearing = the driver's travel direction (compass degrees). */
    void show(List<DrawLane> lanes, double refLat, double refLon, double upBearing, double laneWidthM,
              double posLat, double posLon, StateLookup states) {
        this.lanes = lanes;
        this.refLat = refLat; this.refLon = refLon; this.upBearing = upBearing; this.laneWidthM = laneWidthM;
        this.posLat = posLat; this.posLon = posLon; this.states = states;
        message = "";
        invalidate();
    }

    void showMessage(String msg) {
        lanes = new ArrayList<>();
        message = msg;
        invalidate();
    }

    /** Screen x/y for a lat/lon: rotate so upBearing points up, scale, centre. */
    private float[] project(double lat, double lon, float scale) {
        double[] en = DriveLogic.enu(refLat, refLon, lat, lon);
        double t = Math.toRadians(upBearing);
        double x = en[0] * Math.cos(t) - en[1] * Math.sin(t);
        double y = en[0] * Math.sin(t) + en[1] * Math.cos(t);
        return new float[]{(float) (getWidth() / 2.0 + x * scale), (float) (getHeight() * CENTER_Y - y * scale)};
    }

    @Override
    protected void onDraw(Canvas c) {
        super.onDraw(c);
        if (cornerRadiusPx > 0f) {
            clipPath.reset();
            clipPath.addRoundRect(0f, 0f, getWidth(), getHeight(), cornerRadiusPx, cornerRadiusPx, Path.Direction.CW);
            c.save();
            c.clipPath(clipPath);
            if (Color.alpha(roundedBgColor) > 0) {
                bgPaint.setColor(roundedBgColor);
                c.drawRect(0f, 0f, getWidth(), getHeight(), bgPaint);
            }
        }
        if (lanes.isEmpty()) {
            c.drawText(message, getWidth() / 2f, getHeight() / 2f, text);
            if (cornerRadiusPx > 0f) c.restore();
            return;
        }
        // zoom out until every stop bar fits: large Utah intersections, long or skewed legs, reach past 40 m
        double r = RADIUS_M;
        for (DrawLane l : lanes) {
            if (l.points.length == 0) continue;
            double[] en = DriveLogic.enu(refLat, refLon, l.points[0][0], l.points[0][1]);
            r = Math.max(r, Math.hypot(en[0], en[1]) + STOP_BAR_MARGIN_M);
        }
        r = Math.min(r, MAX_RADIUS_M);
        float fitScale = (float) (Math.min(getWidth() / 2.0, getHeight() * CENTER_Y) / r);
        float scale = fitScale * uiScale;
        float laneW = (float) (laneWidthM * scale * 0.9);
        float outlineExtra = Math.max(2f, 2.5f * stableDensity * uiScale);
        // egress first, then other ingress, then the driver's lanes on top
        for (int pass = 0; pass < 3; pass++) {
            for (DrawLane l : lanes) {
                int p = !l.ingress ? 0 : l.mine ? 2 : 1;
                if (p != pass) continue;
                Path path = new Path();
                for (int i = 0; i < l.points.length; i++) {
                    float[] s = project(l.points[i][0], l.points[i][1], scale);
                    if (i == 0) path.moveTo(s[0], s[1]); else path.lineTo(s[0], s[1]);
                }
                lanePaint.setStrokeWidth(laneW);
                lanePaint.setColor(l.ingress ? IntersectionsActivity.color(states.state(l.group)) : Color.rgb(70, 70, 75));
                if (l.mine) {
                    outline.setStrokeWidth(laneW + outlineExtra);
                    c.drawPath(path, outline);
                }
                c.drawPath(path, lanePaint);
                if (l.ingress) drawStopBarAndArrows(c, l, scale, laneW);
            }
        }
        if (!Double.isNaN(posLat)) {
            float[] s = project(posLat, posLon, scale);
            float markerUnit = Math.max(0.45f, stableDensity * uiScale * 0.45f);
            float padX = 26f * markerUnit;
            float padTop = 36f * markerUnit;
            float padBot = 28f * markerUnit;
            // further out than the diagram shows: pin the arrow to the bottom edge
            s[0] = Math.max(padX, Math.min(getWidth() - padX, s[0]));
            s[1] = Math.max(padTop, Math.min(getHeight() - padBot, s[1]));
            Path a = new Path();
            a.moveTo(s[0], s[1] - 32f * markerUnit);
            a.lineTo(s[0] + 22f * markerUnit, s[1] + 24f * markerUnit);
            a.lineTo(s[0], s[1] + 13f * markerUnit);
            a.lineTo(s[0] - 22f * markerUnit, s[1] + 24f * markerUnit);
            a.close();
            c.drawPath(a, me);
        }
        if (cornerRadiusPx > 0f) c.restore();
    }

    private void drawStopBarAndArrows(Canvas c, DrawLane l, float scale, float laneW) {
        float[] s0 = project(l.points[0][0], l.points[0][1], scale);
        float[] s1 = project(l.points[1][0], l.points[1][1], scale);
        // travel direction on screen: from upstream (s1) to the stop bar (s0)
        float angle = (float) Math.toDegrees(Math.atan2(s0[0] - s1[0], -(s0[1] - s1[1])));
        c.save();
        c.translate(s0[0], s0[1]);
        c.rotate(angle);
        c.drawLine(-laneW / 2, 0, laneW / 2, 0, stopBar);
        if (!l.movements.isEmpty()) { // icons just upstream of the stop bar, pointing along the lane
            long n = l.movements.chars().distinct().count(); // icons side by side in one lane width
            int minArrow = Math.max(8, Math.round(6f * stableDensity * uiScale));
            int size = Math.max(minArrow, Math.round(laneW * 0.85f / Math.max(1f, n * 0.6f)));
            MovementIcon icon = new MovementIcon(l.movements, size, Color.WHITE);
            icon.setBounds(-icon.getIntrinsicWidth() / 2, Math.round(laneW * 0.4f),
                    icon.getIntrinsicWidth() / 2, Math.round(laneW * 0.4f) + size);
            icon.draw(c);
        }
        c.restore();
    }

}
