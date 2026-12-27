# cv2x-signals

Receiving US C-V2X (LTE-V2X sidelink, channel 183, 5915 MHz) and legacy 802.11p DSRC (channel 180,
5900 MHz) traffic-signal messages with an off-the-shelf MediaTek MT7921/MT7961 USB Wi-Fi stick,
decoding them live on an Android phone or head unit (e.g. Screenmate One), and displaying the
approaching intersection with lane directions, signal countdowns, and phase cycles. Built and
tested against UDOT's roadside units in Utah.

## What works today

- **Primary receiver — MT7921/MT7961 USB Wi-Fi stick (no permanent flashing):**
  Uses our fork of [BirriaSDR](https://github.com/jbschooley/BirriaSDR/tree/feat/mt7921-onchip-gate)
  (`mt7921-gate/birriasdr/`) to upload a 4 KB NDS32 on-chip gating firmware to the stick's RAM on
  open and stream active `40 MS/s` I/Q bursts over standard USB 2.0 (works directly on Android USB
  OTG and car USB hubs).
  - Centered at `5915 MHz` (`5895–5935 MHz` span), capturing **both** 20 MHz C-V2X Ch 183
    (`5905–5925 MHz`) and 10 MHz DSRC Ch 180 (`5895–5905 MHz`) simultaneously.
  - Default preset **`40M Gate1 (Recommended)`** runs zero-copy on-chip energy gating (`~12 ms`
    burst drain on USB 2.0, `0` overruns) with adaptive post-trigger (`16` chunks / `717 µs`
    pre-trigger for weak C-V2X bursts, `24` chunks / `1,229 µs` post-trigger for strong bursts so
    `~900 B` DSRC MAPs fit intact). Optional `CP24`/`CP28` Wi-Fi rejection, `20 MS/s`, and `cs8`
    half-bandwidth presets are also built in.
- **Decoder — `cv2x-rs` (Rust, `no_std`-capable, compiled to Android JNI):**
  - **C-V2X (Ch 183):** Fast `<0.5 ms` 13-symbol CP prescreen, direct `cs16` multi-SCI search,
    PSSCH MMSE equalization + turbo decoding, cross-thread HARQ retransmission combining, and RLC
    UM 5-bit SN segment reassembly.
  - **802.11p DSRC (Ch 180):** Zero-trig `+15 MHz` mixer + 31-tap Kaiser 4× decimation LPF
    (`40 → 10 MS/s`), STF/LTF sync, CFO + vehicular decision-directed channel tracking, 64-pt FFT,
    soft K=7 Viterbi (`3–18 Mbps`), descrambler, CRC-32, and EPD / LLC-SNAP WSMP extraction.
  - **Shared L2 / J2735:** IEEE 1609.3 WSMP → IEEE 1609.2 → SAE J2735 UPER `SPAT` and `MapData`.
- **Android app — `v2x-capture-android/`:**
  - **Background receiver (`V2xService`) & silent USB attach (`UsbAttachActivity`):** Receiver
    lives in a foreground service with a 1-tap notification **Stop** action so swiping the app away
    doesn't kill reception. Plugging in the USB stick remembers persistent USB permission without
    popping open the app, and `BootReceiver` auto-resumes on car restart when **Auto-show HUD
    overlay** is checked.
  - **Auto-show HUD overlay (`IntersectionOverlayService`):** Draggable horizontal glass card
    (intersection graphic left, all approach directions middle, signal cycles right) that appears
    only when approaching a signal and live-syncs translucency with Screenmate's HUD settings
    (falling back cleanly on normal Android phones).
  - **Drive view (`IntersectionsActivity`):** Full-screen or freeform view showing all approach
    directions (`← / ↑ / →`), countdowns, learned yellow clearance times, and signal cycle order,
    with independent UI scaling and collapsible horizontal controls.
  - **Flash-friendly logging modes (`CaptureGuardrails`):**
    1. **Log decoded messages only (~200 KB/hr, default):** Writes only lightweight `decoded.csv`,
       `gps.csv`, and throttled `stats.csv` — zero raw I/Q files.
    2. **Off (RAM only):** Zero disk writes while driving.
    3. **Raw IQ debug:** Saves raw `mt7921.cs16` / `raw.bin` for offline DSP analysis, with
       built-in **5-minute parked auto-pause** and a **2 GB per-session cap**.
- **Also supported — ESP32-C5 receiver:** Still supported over USB (`ESPsoup` + our gap-free `V2XC`
  patches) or BLE (stock V2X2MAP firmware).
- **Measured on the road (Utah County, Dec 2026, MT7921 `40M Gate1` on Screenmate One):**
  - 24-minute drive (`20261225-220949`): **0 overruns**, **0 sequence gaps** across 39,793 bursts,
    **1,013 SPaT + 53 MAP + 72 TIM** across 11 intersections, reception up to **821 m** (and
    **579 m** at 79 mph on I-15).
  - 2-hour decoded-only drive (`20261226-192543`): **2,579 decoded SPaT/MAP messages across 25
    intersections** in **645 KB** total disk space.
  - Live CRC-32-valid 802.11p DSRC SPaT decoded on Ch 180 (`5900 MHz`) at `1600 N & Geneva Rd`
    (`6390`).

## Repository layout

| Folder | What |
|---|---|
| `mt7921-gate/birriasdr/` | Fork of BirriaSDR (`feat/mt7921-onchip-gate`) with our NDS32 on-chip burst-gating firmware (`firmware/iq_stream.S`), C library, and Android USBFS JNI wrapper (`src/android/`). |
| `mt7921-gate/sim_iq_burst.py` | Cycle-level NDS32 emulator & test harness for validating `iq_stream.S` modes, Wi-Fi CP rejection, and real IQ replays before flashing/packaging. |
| `cv2x-rs/` | Rust C-V2X (Ch 183) + 802.11p DSRC (Ch 180) decoder, `jni/` Android wrapper, and `examples/drive_compact.rs` offline/live CLI. |
| `v2x-capture-android/` | Android app (`V2xService`, `UsbAttachActivity`, `BootReceiver`, `IntersectionOverlayService`, `IntersectionsActivity`, `CaptureGuardrails`, `Mt7921Link`). |
| `scripts/` | Workflow helpers: `mt7921-fw-build`, `android-build`, `mt7921-smoke`, `drive-start`, `drive-stop`, `drive-decode`. |
| `docs/` | MT7921 SDR notes (`mt7921-sdr-references.md`) and earlier field status (`status.md`). |
| `esp32-capture/` | Legacy/secondary ESP32-C5 support (`espsoup/` patches, `capture.py`). |
| `cv2x-esp-bench/` | Earlier decoder benchmarks on the ESP32-C5. |
| `cv2x-decoder/` | Original Python reference decoder. |
| `udot-samples/` | Converter for UDOT's public MAP/SPaT data used by replay mode. |

## Getting started (MT7921 USB stick — recommended)

1. **Hardware:** A MediaTek **MT7921AU / MT7961** USB Wi-Fi adapter (`VID:PID 0e8d:7961` or other
   MT7921U stick supported by BirriaSDR; external-antenna sticks give the best range) plus a USB
   OTG adapter/cable.
2. **Build & install the Android app:**
   ```bash
   # Optional: rebuild MT7921 NDS32 firmware header + run BirriaSDR CTest & simulator
   ./scripts/mt7921-fw-build --sim

   # Build Rust cv2x_jni + BirriaSDR birriasdr_jni (arm64-v8a), run unit tests, assemble APK
   ./scripts/android-build --install
   ```
3. **Use on an Android phone or Screenmate One:**
   - Plug in the MT7921 stick and accept the one-time **"Always open V2X Capture"** USB dialog
     (handled silently in the background by `UsbAttachActivity` so future plugs never interrupt
     navigation).
   - Keep the defaults: **`MT7921: 40M Gate1 (Recommended)`** and **`Log decoded messages only
     (~200 KB/hr)`**.
   - Tap **Drive view** for full-screen/freeform display, or enable **Auto-show HUD overlay**
     (grant **Display over other apps** and **Location → Allow all the time** once so it survives
     car restarts automatically).

## Alternative receiver: ESP32-C5 (USB or BLE)

ESP32-C5 boards remain supported if you want a tiny ~$10 receiver or Bluetooth link:

- **ESPsoup + our patches (USB):** Build ESPsoup with the patch series in
  `esp32-capture/espsoup/` and flash the app partition. The app automatically uses gap-free `V2XC`
  capture over USB.
- **Stock V2X2MAP firmware (BLE or USB snapshots):** Flash via
  [v2x2map.com/flash](https://v2x2map.com/flash/) (v2.2.7+), set region to US C-V2X (5915 MHz) once
  in the V2X2MAP app, close V2X2MAP, and connect from this app or `esp32-capture/capture.py`.

## Limits

- Android only for now (USB host via Android `UsbManager` + usbfs fd); iOS would require an
  external SBC/MCU bridge over BLE.
- Decodes 20 MHz C-V2X on Ch 183 (`5915 MHz`) and 10 MHz DSRC on Ch 180 (`5900 MHz`). Intersections
  without an active RSU, or in heavy local 5.9 GHz interference (where `20M Gate2 + CP28` can help),
  won't show SPaT.

## Credits

- **[BirriaSDR](https://github.com/luigifcruz/BirriaSDR)** by Luigi C. (MIT): MT7921/MT7961 SDR
  driver, RF/filter/gain configuration, and base NDS32 streaming firmware that our on-chip gating
  firmware builds on.
- **[V2X2MAP](https://github.com/pit711/V2X2MAP)** by Peter Holzhauser: ESP32-C5 receiver firmware
  and app that first decoded UDOT's C-V2X roadside units for us (itself a fork of OpenTrafficMap's
  `its-g5-receiver-firmware`).
- **[ESPsoup](esp32-capture/espsoup/)** (GPL-3.0-or-later): ESP32-C5 PARLIO capture engine used for
  the ESP32-C5 gap-free capture path.

## License

GPL-3.0 (see `LICENSE`). The BirriaSDR fork in `mt7921-gate/birriasdr/` retains its upstream MIT
license; the ESPsoup patches in `esp32-capture/espsoup/` are GPL-3.0-or-later.
