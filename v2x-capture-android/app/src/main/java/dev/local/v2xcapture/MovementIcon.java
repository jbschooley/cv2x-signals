package dev.local.v2xcapture;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.drawable.Drawable;

/**
 * Turn-movement icons (U-turn, left, straight, right) drawn as vectors on a 24-unit grid with
 * one stroke style, so every place that shows movements looks the same. "Up" is the direction
 * of travel. A Drawable shows a movement string (e.g. "SR") side by side in U-L-S-R order.
 */
final class MovementIcon extends Drawable {
    private static final float GAP = 0.15f; // between icons, as a fraction of the icon size

    private final String movements;
    private final int sizePx;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

    MovementIcon(String movements, int sizePx, int color) {
        StringBuilder ordered = new StringBuilder();
        for (char c : "ULSR".toCharArray()) if (movements.indexOf(c) >= 0) ordered.append(c);
        this.movements = ordered.toString();
        this.sizePx = sizePx;
        paint.setColor(color);
        setBounds(0, 0, getIntrinsicWidth(), sizePx);
    }

    @Override
    public int getIntrinsicWidth() {
        int n = Math.max(1, movements.length());
        return Math.round(sizePx * (n + GAP * (n - 1)));
    }

    @Override
    public int getIntrinsicHeight() { return sizePx; }

    @Override
    public void draw(Canvas c) {
        float x = getBounds().left, y = getBounds().top;
        for (int i = 0; i < movements.length(); i++) {
            draw(c, movements.charAt(i), x + i * sizePx * (1 + GAP), y, sizePx, paint);
        }
    }

    /** Draws one movement icon with its top-left corner at (x, y). */
    static void draw(Canvas c, char movement, float x, float y, float size, Paint paint) {
        float u = size / 24f;
        Paint p = new Paint(paint);
        p.setStyle(Paint.Style.STROKE);
        p.setStrokeWidth(2.6f * u);
        p.setStrokeCap(Paint.Cap.ROUND);
        p.setStrokeJoin(Paint.Join.ROUND);
        Path path = new Path();
        float hx, hy, dx, dy; // arrowhead tip and its direction
        switch (movement) {
            case 'L':
                path.moveTo(15, 22); path.lineTo(15, 13); path.quadTo(15, 8, 10, 8); path.lineTo(4, 8);
                hx = 4; hy = 8; dx = -1; dy = 0;
                break;
            case 'R':
                path.moveTo(9, 22); path.lineTo(9, 13); path.quadTo(9, 8, 14, 8); path.lineTo(20, 8);
                hx = 20; hy = 8; dx = 1; dy = 0;
                break;
            case 'U':
                path.moveTo(16, 22); path.lineTo(16, 10); path.cubicTo(16, 3, 7, 3, 7, 10); path.lineTo(7, 17);
                hx = 7; hy = 17; dx = 0; dy = 1;
                break;
            default: // 'S'
                path.moveTo(12, 22); path.lineTo(12, 3);
                hx = 12; hy = 3; dx = 0; dy = -1;
        }
        // chevron arrowhead: two strokes back from the tip at 45 degrees
        float h = 5f;
        path.moveTo(hx - dx * h - dy * h, hy - dy * h + dx * h);
        path.lineTo(hx, hy);
        path.lineTo(hx - dx * h + dy * h, hy - dy * h - dx * h);
        c.save();
        c.translate(x, y);
        c.scale(u, u);
        p.setStrokeWidth(2.6f);
        c.drawPath(path, p);
        c.restore();
    }

    @Override
    public void setAlpha(int alpha) { paint.setAlpha(alpha); }

    @Override
    public void setColorFilter(ColorFilter cf) { paint.setColorFilter(cf); }

    @Override
    public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
