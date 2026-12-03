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

## Credits

This project is built entirely on **[V2X2MAP](https://github.com/pit711/V2X2MAP)** by
**Peter Holzhauser**: the ESP32-C5 receiver firmware (including its C-V2X capture mode) and
the V2X2MAP app that first decoded UDOT's C-V2X roadside units for us. V2X2MAP is itself a fork
of [OpenTrafficMap's its-g5-receiver-firmware](https://codeberg.org/opentrafficmap/its-g5-receiver-firmware).

Nothing here contains code from V2X2MAP. The receiver's `ITSQ` capture format and BLE interface
are documented from observation (`esp32-capture/capture.py`, the app's `ItsqParser`) so these
tools can talk to his receivers. See [issue #20](https://github.com/pit711/v2x2map/issues/20)
for the test results we shared with him.
