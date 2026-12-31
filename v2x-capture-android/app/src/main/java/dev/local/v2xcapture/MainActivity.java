package dev.local.v2xcapture;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Typeface;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.view.Gravity;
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

/**
 * Control screen for the background V2X receiver service (V2xService), optional auto-show HUD
 * overlay (IntersectionOverlayService), and full-screen Drive view (IntersectionsActivity).
 *
 * Receiver connections live in V2xService so swiping this activity away does not interrupt live
 * C-V2X reception or the Screenmate HUD overlay.
 */
public class MainActivity extends Activity {
    private static final String[] PERMS = {
            Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT,
            Manifest.permission.ACCESS_FINE_LOCATION};

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final UiScale uiScale = new UiScale();
    private LinearLayout rootCol;
    private TextView status;
    private Button toggle, intersectionsBtn, sizeBtn, overlayPreviewBtn;
    private CheckBox useUsb, rotateModes, overlayEnabled;
    private Spinner recordingMode, otmUploadMode, mt7921Preset;
    private ArrayAdapter<CaptureGuardrails.RecordingMode> recordingModeAdapter;
    private ArrayAdapter<OpenTrafficMapUploader.UploadMode> otmUploadModeAdapter;
    private ArrayAdapter<Mt7921Link.Preset> presetAdapter;
    private BluetoothAdapter adapter;
    private String localNote = "";
    private boolean pendingOpenDriveView, pendingEnableOverlay, pendingPreviewOverlay;

    private final V2xService.StatusListener svcListener = () -> {
        updateToggleLabel();
        render();
    };

    private SharedPreferences prefs() {
        return getSharedPreferences(V2xService.PREFS, MODE_PRIVATE);
    }

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        BluetoothManager bm = getSystemService(BluetoothManager.class);
        adapter = bm == null ? null : bm.getAdapter();
        uiScale.load(this);

        rootCol = new LinearLayout(this);
        rootCol.setOrientation(LinearLayout.VERTICAL);

        toggle = new Button(this);
        toggle.setOnClickListener(v -> {
            if (V2xService.active) stopReceiver();
            else startReceiver();
        });

        status = new TextView(this);
        status.setTypeface(Typeface.MONOSPACE);
        status.setTextIsSelectable(true);
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        scroll.addView(status);

        useUsb = new CheckBox(this);
        useUsb.setText("USB receiver (MT7921 stick or ESP32-C5 on USB-C)");
        useUsb.setChecked(prefs().getBoolean(V2xService.KEY_USE_USB, true));
        useUsb.setOnCheckedChangeListener((box, on) -> prefs().edit().putBoolean(V2xService.KEY_USE_USB, on).apply());

        recordingMode = new Spinner(this);
        recordingModeAdapter = new ArrayAdapter<CaptureGuardrails.RecordingMode>(
                this, android.R.layout.simple_spinner_dropdown_item, CaptureGuardrails.RecordingMode.values()) {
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
        recordingMode.setAdapter(recordingModeAdapter);
        CaptureGuardrails.RecordingMode initialMode = CaptureGuardrails.RecordingMode.parse(
                prefs().getString(V2xService.KEY_RECORDING_MODE, null));
        recordingMode.setSelection(initialMode.ordinal());
        recordingMode.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                CaptureGuardrails.RecordingMode m = (CaptureGuardrails.RecordingMode) parent.getItemAtPosition(pos);
                prefs().edit().putString(V2xService.KEY_RECORDING_MODE, m.name()).apply();
                updateToggleLabel();
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) { }
        });

        otmUploadMode = new Spinner(this);
        otmUploadModeAdapter = new ArrayAdapter<OpenTrafficMapUploader.UploadMode>(
                this, android.R.layout.simple_spinner_dropdown_item, OpenTrafficMapUploader.UploadMode.values()) {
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
        otmUploadMode.setAdapter(otmUploadModeAdapter);
        OpenTrafficMapUploader.UploadMode initialOtm = OpenTrafficMapUploader.UploadMode.parse(
                prefs().getString(OpenTrafficMapUploader.KEY_UPLOAD_MODE, null));
        otmUploadMode.setSelection(initialOtm.ordinal());
        otmUploadMode.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                OpenTrafficMapUploader.UploadMode m = (OpenTrafficMapUploader.UploadMode) parent.getItemAtPosition(pos);
                prefs().edit().putString(OpenTrafficMapUploader.KEY_UPLOAD_MODE, m.name()).apply();
                V2xService.setUploadMode(m);
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) { }
        });

        LinearLayout overlayRow = new LinearLayout(this);
        overlayRow.setOrientation(LinearLayout.HORIZONTAL);
        overlayRow.setGravity(Gravity.CENTER_VERTICAL);
        overlayEnabled = new CheckBox(this);
        overlayEnabled.setText("Auto-show HUD overlay (when approaching a signal)");
        boolean savedOverlay = prefs().getBoolean(V2xService.KEY_OVERLAY_ENABLED, false);
        overlayEnabled.setChecked(savedOverlay && Settings.canDrawOverlays(this));
        overlayEnabled.setOnCheckedChangeListener((box, on) -> onOverlayToggle(on));
        overlayPreviewBtn = new Button(this);
        overlayPreviewBtn.setAllCaps(false);
        overlayPreviewBtn.setOnClickListener(v -> toggleOverlayPreview());
        overlayRow.addView(overlayEnabled, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        overlayRow.addView(overlayPreviewBtn, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        rotateModes = new CheckBox(this);
        rotateModes.setText("Test: alternate capture modes every 30 s (V2XRX D1, gap-free V2XC)");
        rotateModes.setChecked(prefs().getBoolean(V2xService.KEY_ROTATE_MODES, false));
        rotateModes.setOnCheckedChangeListener((box, on) -> prefs().edit().putBoolean(V2xService.KEY_ROTATE_MODES, on).apply());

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
        String savedPreset = prefs().getString(V2xService.KEY_MT7921_PRESET, Mt7921Link.Preset.GATE1_40M.name());
        Mt7921Link.Preset initialPreset = Mt7921Link.Preset.GATE1_40M;
        try { initialPreset = Mt7921Link.Preset.valueOf(savedPreset); } catch (IllegalArgumentException ignored) { }
        mt7921Preset.setSelection(initialPreset.ordinal());
        mt7921Preset.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                Mt7921Link.Preset p = (Mt7921Link.Preset) parent.getItemAtPosition(pos);
                prefs().edit().putString(V2xService.KEY_MT7921_PRESET, p.name()).apply();
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) { }
        });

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
        rootCol.addView(recordingMode);
        rootCol.addView(otmUploadMode);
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
        if (overlayEnabled.isChecked() && !IntersectionOverlayService.running) {
            startOverlayService(false);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        V2xService.setStatusListener(svcListener);
        uiScale.load(this);
        applyUiScale();
        if (pendingEnableOverlay && Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = false;
            if (overlayEnabled != null) overlayEnabled.setChecked(true);
        }
        if (pendingPreviewOverlay && Settings.canDrawOverlays(this)) {
            pendingPreviewOverlay = false;
            toggleOverlayPreview();
        }
        updateToggleLabel();
        updateOverlayPreviewLabel();
        if (V2xService.active) V2xService.retryUsbIfNeeded();
        render();
    }

    @Override
    protected void onPause() {
        V2xService.setStatusListener(null);
        super.onPause();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applyUiScale();
    }

    private boolean ensurePermissions() {
        boolean ble = adapter != null && adapter.isEnabled();
        String[] needed = ble ? PERMS : new String[]{Manifest.permission.ACCESS_FINE_LOCATION};
        for (String p : needed) {
            if (checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(needed, 1);
                return false;
            }
        }
        return true;
    }

    private boolean startReceiver() {
        if (!ensurePermissions()) return false;
        boolean ble = adapter != null && adapter.isEnabled();
        if (!ble && !useUsb.isChecked()) {
            localNote = "turn Bluetooth or USB receiver on first";
            render();
            return false;
        }
        localNote = "";
        startForegroundService(new Intent(this, V2xService.class).setAction(V2xService.ACTION_START));
        ui.postDelayed(() -> { updateToggleLabel(); render(); }, 150);
        return true;
    }

    private void stopReceiver() {
        localNote = "";
        Intent i = new Intent(this, V2xService.class).setAction(V2xService.ACTION_STOP);
        try { startService(i); } catch (Exception ignored) { }
        try { stopService(new Intent(this, V2xService.class)); } catch (Exception ignored) { }
        ui.postDelayed(() -> { updateToggleLabel(); render(); }, 150);
    }

    private void openDriveView() {
        if (!V2xService.active && (useUsb.isChecked() || (adapter != null && adapter.isEnabled()))) {
            pendingOpenDriveView = true;
            if (!startReceiver()) return;
            pendingOpenDriveView = false;
        }
        startActivity(new Intent(this, IntersectionsActivity.class));
    }

    private void onOverlayToggle(boolean on) {
        if (!on) {
            prefs().edit().putBoolean(V2xService.KEY_OVERLAY_ENABLED, false).apply();
            stopOverlayService();
            updateOverlayPreviewLabel();
            return;
        }
        if (!Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = true;
            overlayEnabled.setChecked(false);
            requestOverlayPermission();
            return;
        }
        prefs().edit().putBoolean(V2xService.KEY_OVERLAY_ENABLED, true).apply();
        if (!V2xService.active && (useUsb.isChecked() || (adapter != null && adapter.isEnabled()))) {
            if (!startReceiver()) {
                pendingEnableOverlay = true;
                return;
            }
        }
        // Background location ("Allow all the time") is required on Android 14+ so GPS and the
        // auto-show HUD keep working after car restarts/reboots without reopening MainActivity.
        if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
                && checkSelfPermission(Manifest.permission.ACCESS_BACKGROUND_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            localNote = "Set Location to 'Allow all the time' so the HUD auto-shows after car restarts";
            render();
            requestPermissions(new String[]{Manifest.permission.ACCESS_BACKGROUND_LOCATION}, 2);
        }
        startOverlayService(false);
        updateOverlayPreviewLabel();
    }

    private void toggleOverlayPreview() {
        if (!Settings.canDrawOverlays(this)) {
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
                startForegroundService(i);
            }
        } else {
            if (overlayEnabled != null && overlayEnabled.isChecked()) {
                Intent i = new Intent(this, IntersectionOverlayService.class);
                i.setAction(IntersectionOverlayService.ACTION_SET_PREVIEW);
                i.putExtra(IntersectionOverlayService.EXTRA_PREVIEW, false);
                startForegroundService(i);
            } else {
                stopOverlayService();
            }
        }
        ui.postDelayed(this::updateOverlayPreviewLabel, 150);
    }

    private void requestOverlayPermission() {
        localNote = "Enable 'Display over other apps' for V2X Capture to use the HUD overlay";
        render();
        Intent i = new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:" + getPackageName()));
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
        CaptureGuardrails.RecordingMode sel = recordingMode != null
                ? (CaptureGuardrails.RecordingMode) recordingMode.getSelectedItem()
                : CaptureGuardrails.RecordingMode.DECODED_ONLY;
        if (V2xService.active) {
            toggle.setText(V2xService.activeMode == CaptureGuardrails.RecordingMode.RAW_IQ
                    ? "Stop raw capture" : "Stop live");
        } else if (sel == CaptureGuardrails.RecordingMode.RAW_IQ) {
            toggle.setText("Start raw IQ capture");
        } else if (sel == CaptureGuardrails.RecordingMode.OFF) {
            toggle.setText("Start live (RAM only)");
        } else {
            toggle.setText("Start live (decoded log)");
        }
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
        if (overlayEnabled != null) UiScale.applyTextPx(overlayEnabled, 13, density, cScale);
        UiScale.applyTextPx(rotateModes, 13, density, cScale);
        UiScale.applyTextPx(status, 13, density, cScale);
        if (recordingModeAdapter != null) recordingModeAdapter.notifyDataSetChanged();
        if (otmUploadModeAdapter != null) otmUploadModeAdapter.notifyDataSetChanged();
        if (presetAdapter != null) presetAdapter.notifyDataSetChanged();
        if (IntersectionOverlayService.running) {
            Intent i = new Intent(this, IntersectionOverlayService.class);
            i.setAction(IntersectionOverlayService.ACTION_REFRESH_SCALE);
            try { startService(i); } catch (Exception ignored) { }
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] perms, int[] results) {
        if (code == 2) {
            // Background location result: re-promote running services if granted
            if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) {
                localNote = "";
                if (V2xService.active) startForegroundService(new Intent(this, V2xService.class).setAction(V2xService.ACTION_START));
                if (IntersectionOverlayService.running) startOverlayService(IntersectionOverlayService.previewActive);
            }
            render();
            return;
        }
        for (int r : results) if (r != PackageManager.PERMISSION_GRANTED) {
            pendingOpenDriveView = false;
            pendingEnableOverlay = false;
            localNote = "permissions denied";
            render();
            return;
        }
        boolean started = startReceiver();
        if (started && pendingOpenDriveView) {
            pendingOpenDriveView = false;
            startActivity(new Intent(this, IntersectionsActivity.class));
        }
        if (started && pendingEnableOverlay && Settings.canDrawOverlays(this)) {
            pendingEnableOverlay = false;
            startOverlayService(false);
            updateOverlayPreviewLabel();
        }
    }

    private void render() {
        String text = V2xService.formatStatus(this, useUsb != null && useUsb.isChecked());
        if (!localNote.isEmpty()) text = localNote + "\n\n" + text;
        status.setText(text);
    }
}
