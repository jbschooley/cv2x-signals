package dev.local.v2xcapture;

import android.hardware.usb.UsbDevice;

/** Common lifecycle handle for USB receiver link threads (ESP32-C5 or MT7921). */
interface ReceiverLink {
    UsbDevice getDevice();
    void requestStop();
    void detach();
    boolean isAlive();
    void start();
}
