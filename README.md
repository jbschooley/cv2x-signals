# cv2x-signals

Receiving US C-V2X (LTE-V2X sidelink, channel 183, 5915 MHz) traffic-signal messages with a
~$10 ESP32-C5 board, decoding them on an Android phone, and showing the intersection you're
approaching with its signal states and countdowns. Built and tested against UDOT's roadside
units in Utah.

## What works today

- **Receiver:** an ESP32-C5 running [ESPsoup](esp32-capture/espsoup/) with our patches. The `V2XC`
  command captures the whole 20 MHz channel gap-free (40 MS/s, every sample) and sends only the
  1 ms windows where something transmits, over USB to the phone.
- **Decoder:** `cv2x-rs`, a Rust LTE-V2X receiver: SCI (PSCCH) search and decode, PSSCH with MMSE
  equalization and turbo decoding, retransmission combining, and J2735 MAP/SPaT parsing. About
  10–25 ms per capture on a phone. `no_std`-capable, with on-ESP32 benchmarks in `cv2x-esp-bench/`.
- **Android app:** records from the receiver over USB (or BLE with stock V2X2MAP firmware),
  decodes live on the phone, saves every MAP it receives, and shows a drive view: the approach
  you're on, your lanes' signal states with countdowns, and the phase order. Matching uses GPS
  and the MAP lane geometry, including curved interchange approaches.
- **Measured on the road** (2026-12-05, alternating 30 s): gap-free capture decoded 165 SPaT and
  7.7 MAP per minute, against 59 and 2.8 with the snapshot capture. Details in
  [docs/status.md](docs/status.md).

| Folder | What |
|---|---|
| `esp32-capture/espsoup/` | Firmware patches on ESPsoup (gap-free capture, staging, boot report), replay tools, and notes with every measurement. |
| `esp32-capture/` | Host tools: record captures over USB (`capture.py`), field tests. |
| `cv2x-rs/` | The Rust decoder, its JNI wrapper for Android (`jni/`), and diagnostics (`examples/`). |
| `cv2x-esp-bench/` | Decoder benchmarks on the ESP32-C5. |
| `v2x-capture-android/` | The Android app (USB/BLE capture, live decoding, drive view). |
| `cv2x-decoder/` | The original Python decoder, kept as the reference the Rust one was checked against. |
| `udot-samples/` | Converter for UDOT's public MAP/SPaT data used by the app's replay mode. |
| `docs/status.md` | Field results, open problems and next steps. |

## Limits

- Android only for now (USB host); iPhone would need the Bluetooth path below.
- Receives what is on 5915 MHz only. Some signal cabinets have no C-V2X unit or use another channel.
- In progress: scheduled capture (follow each roadside unit's announced schedule) to cut USB
  traffic, then a Bluetooth link so the receiver can run from a battery without a cable, possibly
  with an ESP32-P4 + C5 board decoding on the receiver.

## Getting a receiver ready

Two options:

- **ESPsoup + our patches (recommended, USB):** build ESPsoup with the patch series in
  `esp32-capture/espsoup/` (order and build notes in its README) and flash the app partition.
  Back up the board's flash first. The app then starts gap-free capture automatically.
- **Stock V2X2MAP firmware (Bluetooth or USB snapshots):** the hardware, firmware and flashing
  are all from V2X2MAP; follow [v2x2map.com](https://v2x2map.com/). In short:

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

This project is built on **[V2X2MAP](https://github.com/pit711/V2X2MAP)** by
**Peter Holzhauser**: the ESP32-C5 receiver firmware (including its C-V2X capture mode) and
the V2X2MAP app that first decoded UDOT's C-V2X roadside units for us. The gap-free capture
builds on **ESPsoup**'s PARLIO capture engine (GPL-3.0-or-later; our changes are the patches in
`esp32-capture/espsoup/`). V2X2MAP is itself a fork
of [OpenTrafficMap's its-g5-receiver-firmware](https://codeberg.org/opentrafficmap/its-g5-receiver-firmware).

Nothing here contains code from the V2X2MAP firmware or app. The receiver's `ITSQ` capture format and BLE interface
are documented from observation (`esp32-capture/capture.py`, the app's `ItsqParser`) so these
tools can talk to his receivers. See [issue #20](https://github.com/pit711/v2x2map/issues/20)
for the test results we shared with him.

## License

GPL-3.0 (see `LICENSE`). The ESPsoup firmware patches in `esp32-capture/espsoup/` modify ESPsoup, which is GPL-3.0-or-later.
