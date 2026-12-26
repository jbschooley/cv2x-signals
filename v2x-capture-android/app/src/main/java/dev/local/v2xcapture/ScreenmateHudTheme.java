package dev.local.v2xcapture;

import android.content.ContentResolver;
import android.graphics.Color;
import android.provider.Settings;

/**
 * Reads the Screenmate HUD translucency and theme mode from Android Settings.Global so our
 * intersection overlay matches the Screenmate dashboard HUD's glass opacity automatically.
 *
 * Verified on Screenmate One:
 *   screenmate_overlay_theme_mode = "DARK" | "LIGHT"
 *   screenmate_dashboard_transparency_dark  = float in [0.0..1.0] (0 = opaque, 1 = transparent)
 *   screenmate_dashboard_transparency_light = float in [0.0..1.0]
 */
final class ScreenmateHudTheme {
    static final String KEY_THEME_MODE = "screenmate_overlay_theme_mode";
    static final String KEY_TRANSPARENCY_DARK = "screenmate_dashboard_transparency_dark";
    static final String KEY_TRANSPARENCY_LIGHT = "screenmate_dashboard_transparency_light";
    static final float DEFAULT_TRANSPARENCY = 0.35f;
    static final float MAX_TRANSPARENCY = 0.80f;

    final boolean dark;
    final float transparency; // 0.0 = opaque, 0.80 = max translucency

    ScreenmateHudTheme(boolean dark, float transparency) {
        this.dark = dark;
        this.transparency = clampTransparency(transparency);
    }

    static float clampTransparency(float t) {
        if (Float.isNaN(t) || Float.isInfinite(t)) return DEFAULT_TRANSPARENCY;
        return Math.max(0f, Math.min(MAX_TRANSPARENCY, t));
    }

    static ScreenmateHudTheme read(ContentResolver cr) {
        if (cr == null) return new ScreenmateHudTheme(true, DEFAULT_TRANSPARENCY);
        String mode = Settings.Global.getString(cr, KEY_THEME_MODE);
        boolean isDark = mode == null || !"LIGHT".equalsIgnoreCase(mode.trim());
        String key = isDark ? KEY_TRANSPARENCY_DARK : KEY_TRANSPARENCY_LIGHT;
        float t = Settings.Global.getFloat(cr, key, Float.NaN);
        if (Float.isNaN(t)) {
            t = Settings.Global.getFloat(cr, KEY_TRANSPARENCY_DARK, DEFAULT_TRANSPARENCY);
        }
        return new ScreenmateHudTheme(isDark, t);
    }

    /** Opacity [0.20..1.0] matching Screenmate HUD (alpha = 1 - transparency). */
    float opacity() {
        return 1.0f - transparency;
    }

    int alphaByte(float factor) {
        return Math.max(0, Math.min(255, Math.round(opacity() * factor * 255f)));
    }

    /** Outer HUD container background matching Screenmate's black/light translucent surface. */
    int surfaceColor() {
        int a = alphaByte(1.0f);
        return dark ? Color.argb(a, 0, 0, 0) : Color.argb(a, 242, 245, 250);
    }

    /** Subtle 1px outer border. */
    int borderColor() {
        return dark ? Color.argb(56, 255, 255, 255) : Color.argb(48, 0, 0, 0);
    }

    /** Inner diagram box background (slightly richer contrast for map lanes). */
    int diagramBgColor() {
        int a = Math.min(245, Math.max(alphaByte(1.12f), 140));
        return dark ? Color.argb(a, 16, 18, 22) : Color.argb(a, 24, 27, 32);
    }

    /** Signal tile background alpha: slightly more opaque than shell so red/green stays glanceable. */
    int tileColor(int rgb) {
        int a = Math.min(245, Math.max(alphaByte(1.22f), 175));
        return Color.argb(a, Color.red(rgb), Color.green(rgb), Color.blue(rgb));
    }

    int primaryTextColor() {
        return dark ? Color.rgb(242, 245, 250) : Color.rgb(22, 26, 34);
    }

    int secondaryTextColor() {
        return dark ? Color.rgb(165, 172, 185) : Color.rgb(85, 92, 106);
    }

    int dividerColor() {
        return dark ? Color.argb(42, 255, 255, 255) : Color.argb(42, 0, 0, 0);
    }
}
