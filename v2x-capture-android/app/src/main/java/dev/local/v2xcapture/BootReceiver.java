package dev.local.v2xcapture;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.provider.Settings;

/**
 * Restarts the background receiver and auto-show HUD overlay on reboot when the user has enabled
 * Auto-show HUD overlay. Does nothing on normal phones when Auto-show HUD overlay is unchecked.
 */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (intent == null || !Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction())) return;
        SharedPreferences sp = context.getSharedPreferences(V2xService.PREFS, Context.MODE_PRIVATE);
        if (!sp.getBoolean(V2xService.KEY_OVERLAY_ENABLED, false)) return;
        if (!Settings.canDrawOverlays(context)) return;
        try {
            context.startForegroundService(new Intent(context, V2xService.class).setAction(V2xService.ACTION_START));
            Intent ov = new Intent(context, IntersectionOverlayService.class)
                    .setAction(IntersectionOverlayService.ACTION_START)
                    .putExtra(IntersectionOverlayService.EXTRA_PREVIEW, false);
            context.startForegroundService(ov);
        } catch (RuntimeException ignored) {
            // Android 15+ may defer FGS start from BOOT_COMPLETED until USB_DEVICE_ATTACHED fires.
        }
    }
}
