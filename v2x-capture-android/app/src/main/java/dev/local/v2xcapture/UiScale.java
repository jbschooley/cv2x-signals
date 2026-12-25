package dev.local.v2xcapture;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.util.DisplayMetrics;
import android.util.TypedValue;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import java.util.Locale;

/**
 * In-app UI scaling independent of Android's system fontScale and display-size (densityDpi)
 * overrides. Uses hardware-stable factory density (DENSITY_DEVICE_STABLE) with explicit pixel
 * sizing, plus persisted overall and per-section multipliers (50%..200%) for freeform windows.
 */
final class UiScale {
    static final String PREFS = "ui_scale";
    static final float MIN_FACTOR = 0.50f;
    static final float MAX_FACTOR = 2.00f;
    static final float STEP = 0.05f;
    static final float MIN_EFFECTIVE = 0.40f;
    static final float MAX_EFFECTIVE = 3.00f;

    private static final String KEY_OVERALL = "overall";
    private static final String KEY_CONTROLS = "controls";
    private static final String KEY_BANNER = "banner";
    private static final String KEY_DIAGRAM = "diagram";
    private static final String KEY_PHASES = "phases";

    private float overall = 1.0f;
    private float controls = 1.0f;
    private float banner = 1.0f;
    private float diagram = 1.0f;
    private float phases = 1.0f;

    UiScale() {}

    static float clampFactor(float v) {
        if (Float.isNaN(v) || Float.isInfinite(v)) return 1.0f;
        return Math.max(MIN_FACTOR, Math.min(MAX_FACTOR, v));
    }

    static float clampEffective(float v) {
        if (Float.isNaN(v) || Float.isInfinite(v)) return 1.0f;
        return Math.max(MIN_EFFECTIVE, Math.min(MAX_EFFECTIVE, v));
    }

    /** Hardware factory density (dpi / 160), unaffected by Android Display Size or Font Size settings. */
    static float stableDensity(Context ctx) {
        int stableDpi = DisplayMetrics.DENSITY_DEVICE_STABLE;
        if (stableDpi > 0) return stableDpi / 160.0f;
        if (ctx != null && ctx.getResources() != null) {
            float d = ctx.getResources().getDisplayMetrics().density;
            if (d > 0) return d;
        }
        return 1.0f;
    }

    static int progressFromFactor(float factor) {
        return Math.round((clampFactor(factor) - MIN_FACTOR) / STEP);
    }

    static float factorFromProgress(int progress) {
        return clampFactor(MIN_FACTOR + progress * STEP);
    }

    static int maxProgress() {
        return Math.round((MAX_FACTOR - MIN_FACTOR) / STEP);
    }

    void load(Context ctx) {
        SharedPreferences sp = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        overall = clampFactor(sp.getFloat(KEY_OVERALL, 1.0f));
        controls = clampFactor(sp.getFloat(KEY_CONTROLS, 1.0f));
        banner = clampFactor(sp.getFloat(KEY_BANNER, 1.0f));
        diagram = clampFactor(sp.getFloat(KEY_DIAGRAM, 1.0f));
        phases = clampFactor(sp.getFloat(KEY_PHASES, 1.0f));
    }

    void save(Context ctx) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putFloat(KEY_OVERALL, overall)
                .putFloat(KEY_CONTROLS, controls)
                .putFloat(KEY_BANNER, banner)
                .putFloat(KEY_DIAGRAM, diagram)
                .putFloat(KEY_PHASES, phases)
                .apply();
    }

    void reset() {
        overall = controls = banner = diagram = phases = 1.0f;
    }

    float getOverall() { return overall; }
    float getControls() { return controls; }
    float getBanner() { return banner; }
    float getDiagram() { return diagram; }
    float getPhases() { return phases; }

    void setOverall(float v) { overall = clampFactor(v); }
    void setControls(float v) { controls = clampFactor(v); }
    void setBanner(float v) { banner = clampFactor(v); }
    void setDiagram(float v) { diagram = clampFactor(v); }
    void setPhases(float v) { phases = clampFactor(v); }

    float controlsScale() { return clampEffective(overall * controls); }
    float bannerScale() { return clampEffective(overall * banner); }
    float diagramScale() { return clampEffective(overall * diagram); }
    float phasesScale() { return clampEffective(overall * phases); }

    static float px(float baseDp, float density, float scale) {
        return baseDp * density * scale;
    }

    static int ipx(float baseDp, float density, float scale) {
        return Math.max(1, Math.round(px(baseDp, density, scale)));
    }

    static void applyTextPx(TextView tv, float baseDp, float density, float scale) {
        tv.setTextSize(TypedValue.COMPLEX_UNIT_PX, px(baseDp, density, scale));
    }

    static String pct(float factor) {
        return String.format(Locale.US, "%d%%", Math.round(factor * 100f));
    }

    /** Show a live-preview dialog for adjusting overall and per-element display sizes. */
    void showDialog(Activity activity, Runnable onChanged) {
        float density = stableDensity(activity);
        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(16 * density);
        body.setPadding(pad, Math.round(8 * density), pad, Math.round(8 * density));

        TextView note = new TextView(activity);
        note.setText("Independent of Android system font & display size");
        applyTextPx(note, 12, density, 1.0f);
        note.setPadding(0, 0, 0, Math.round(8 * density));
        body.addView(note);

        interface Setter { void set(float v); }
        interface Getter { float get(); }

        final Runnable[] refreshBars = new Runnable[5];
        Object[][] specs = new Object[][]{
                {"Overall size", (Getter) this::getOverall, (Setter) this::setOverall},
                {"Signal banner", (Getter) this::getBanner, (Setter) this::setBanner},
                {"Intersection diagram", (Getter) this::getDiagram, (Setter) this::setDiagram},
                {"Phase list", (Getter) this::getPhases, (Setter) this::setPhases},
                {"Buttons & text", (Getter) this::getControls, (Setter) this::setControls},
        };
        for (int i = 0; i < specs.length; i++) {
            final String name = (String) specs[i][0];
            final Getter getter = (Getter) specs[i][1];
            final Setter setter = (Setter) specs[i][2];

            TextView lbl = new TextView(activity);
            lbl.setTypeface(Typeface.DEFAULT_BOLD);
            applyTextPx(lbl, 13, density, 1.0f);
            lbl.setText(name + ": " + pct(getter.get()));
            body.addView(lbl);

            SeekBar sb = new SeekBar(activity);
            sb.setMax(maxProgress());
            sb.setProgress(progressFromFactor(getter.get()));
            sb.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
                @Override
                public void onProgressChanged(SeekBar bar, int progress, boolean fromUser) {
                    if (!fromUser) return;
                    float f = factorFromProgress(progress);
                    setter.set(f);
                    lbl.setText(name + ": " + pct(f));
                    save(activity);
                    if (onChanged != null) onChanged.run();
                }

                @Override public void onStartTrackingTouch(SeekBar bar) {}
                @Override public void onStopTrackingTouch(SeekBar bar) {}
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
            lp.bottomMargin = Math.round(10 * density);
            body.addView(sb, lp);

            refreshBars[i] = () -> {
                float f = getter.get();
                sb.setProgress(progressFromFactor(f));
                lbl.setText(name + ": " + pct(f));
            };
        }

        ScrollView scroll = new ScrollView(activity);
        scroll.addView(body);

        AlertDialog dlg = new AlertDialog.Builder(activity)
                .setTitle("Display element sizes")
                .setView(scroll)
                .setNeutralButton("Reset 100%", null)
                .setPositiveButton("Done", null)
                .create();
        dlg.setOnShowListener(d -> dlg.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> {
            reset();
            save(activity);
            for (Runnable r : refreshBars) r.run();
            if (onChanged != null) onChanged.run();
        }));
        dlg.show();
    }
}
