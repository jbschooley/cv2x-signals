# cv2x-signals

Receiving US C-V2X (LTE-V2X sidelink, channel 183) traffic-signal messages with low-cost
ESP32-C5 receivers running V2X2MAP firmware, and showing the intersection you're approaching
with its signal timing.

| Folder | What |
|---|---|
| `esp32-capture/` | Records raw C-V2X captures (`ITSQ` records) from the receiver over USB. |
| `v2x-capture-android/` | Android app: records captures from one or more receivers over BLE with GPS, and a drive view showing the approaching intersection, your movements' signal states and countdowns, and the phase order. |
| `cv2x-decoder/` | Work-in-progress C-V2X decoder in Python (PSCCH/SCI, PSSCH/turbo) for the raw captures. |
| `udot-samples/` | Converter for UDOT's public MAP/SPaT data used by the app's replay mode. |

## Getting a receiver ready

The receiver hardware, firmware and flashing are all from V2X2MAP; follow
[v2x2map.com](https://v2x2map.com/) for the details. In short:

1. **Board:** an ESP32-C5 board supported by V2X2MAP (see the *Receiver* page on
   [v2x2map.com](https://v2x2map.com/)).
2. **Flash the firmware** with Peter's web flasher at
   **[v2x2map.com/flash](https://v2x2map.com/flash/)**:
   - Use Chrome, Edge or Opera on a computer (it needs Web Serial; Safari, Firefox and phones
     won't work).
   - Plug the board in over USB, keep the default version (**2.2.7** at the time of writing;
     C-V2X needs at least 2.2.2, and C-V2X captures over USB at least 2.2.3), and click
     **Connect & Flash**. The light goes red while connecting, blinks yellow while writing and
     turns green when done.
   - If it can't start on its own, put the board into bootloader mode by hand (on the Seeed XIAO
     ESP32-C5: hold BOOT, tap RESET, release BOOT), tick "already in bootloader mode" and try
     again, or use his desktop flasher for macOS/Windows linked from the same page.
3. **Switch it to C-V2X:** connect once with the V2X2MAP app (Android 1.6.0 or later) and set
   the region to the US (C-V2X, 5915 MHz). The receiver keeps the mode after a reboot.
4. **Use these tools:** close the V2X2MAP app first, since a receiver serves one connection
   at a time. Then record over USB with `esp32-capture/capture.py`, or over Bluetooth (one or
   more receivers, with GPS) with the Android app in `v2x-capture-android/`.

## Credits

This project is built entirely on **[V2X2MAP](https://github.com/pit711/V2X2MAP)** by
**Peter Holzhauser**: the ESP32-C5 receiver firmware (including its C-V2X capture mode) and
the V2X2MAP app that first decoded UDOT's C-V2X roadside units for us. V2X2MAP is itself a fork
of [OpenTrafficMap's its-g5-receiver-firmware](https://codeberg.org/opentrafficmap/its-g5-receiver-firmware).

Nothing here contains code from V2X2MAP. The receiver's `ITSQ` capture format and BLE interface
are documented from observation (`esp32-capture/capture.py`, the app's `ItsqParser`) so these
tools can talk to his receivers. See [issue #20](https://github.com/pit711/v2x2map/issues/20)
for the test results we shared with him.

## License

GPL-3.0 (see LICENSE). The ESPsoup firmware patches in esp32-capture/espsoup/ modify ESPsoup, which is GPL-3.0-or-later.
