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

The `ITSQ` record format and the receiver's BLE interface are documented from observation in
`esp32-capture/capture.py` and the app's `ItsqParser`. Firmware and the V2X2MAP app are by
their author (github.com/pit711/V2X2MAP); see issue #20 there.
