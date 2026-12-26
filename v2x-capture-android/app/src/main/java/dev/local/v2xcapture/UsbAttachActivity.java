package dev.local.v2xcapture;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.hardware.usb.UsbManager;
import android.os.Bundle;
import android.provider.Settings;

/**
 * Invisible (Theme.NoDisplay) trampoline for USB_DEVICE_ATTACHED.
 *
 * Why this exists:
 * - Android only offers the persistent "Always open V2X Capture" USB permission checkbox when an
 *   Activity declares USB_DEVICE_ATTACHED + device_filter.xml.
 * - Handling USB_DEVICE_ATTACHED here instead of MainActivity prevents plugging in the MT7921 stick
 *   from popping up V2X Capture on top of CarPlay/Maps/home screen, while still remembering USB
 *   permission across replugs and reboots on both Screenmate One and normal Android phones.
 * - If Auto-show HUD overlay is enabled, this silently starts V2xService + IntersectionOverlayService
 *   in the background (exempt from Android 14/15 background FGS restrictions because it starts from
 *   an Activity!) and finishes immediately with zero visible UI.
 */
public class UsbAttachActivity extends Activity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (UsbManager.ACTION_USB_DEVICE_ATTACHED.equals(getIntent().getAction())) {
            SharedPreferences sp = getSharedPreferences(V2xService.PREFS, MODE_PRIVATE);
            boolean useUsb = sp.getBoolean(V2xService.KEY_USE_USB, true);
            boolean overlayEnabled = sp.getBoolean(V2xService.KEY_OVERLAY_ENABLED, false);
            if (V2xService.active && useUsb) {
                try {
                    startForegroundService(new Intent(this, V2xService.class).setAction(V2xService.ACTION_USB_ATTACHED));
                } catch (RuntimeException ignored) { }
            } else if (overlayEnabled && useUsb && Settings.canDrawOverlays(this)) {
                try {
                    startForegroundService(new Intent(this, V2xService.class).setAction(V2xService.ACTION_START));
                    Intent ov = new Intent(this, IntersectionOverlayService.class).setAction(IntersectionOverlayService.ACTION_START);
                    ov.putExtra(IntersectionOverlayService.EXTRA_PREVIEW, false);
                    startForegroundService(ov);
                } catch (RuntimeException ignored) { }
            }
        }
        finish();
    }
}
