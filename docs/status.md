# Project status

Last updated 2026-12-03. Running log of what works, how to run it, the numbers to compare against,
and what's next. Update it whenever one of those changes.

## What works

- **Reception:** V2X2MAP ESP32-C5 receivers (firmware 2.2.7, C-V2X mode, 5915 MHz / channel 183)
  capture ~1 ms raw I/Q snapshots (`ITSQ` records) of UDOT C-V2X roadside units.
- **Decoding:** our own decoder, verified on real captures, in three implementations:
  - `cv2x-decoder/` Python (reference, slow: ~3 s/capture),
  - `v2x-capture-android/.../{Phy,Lte,Turbo,J2735}.java` (fallback only),
  - `cv2x-rs/` Rust (main; used by the Android app over JNI; f32 + fixed-point paths).
- **Android app** (`v2x-capture-android/`): records receivers over BLE with GPS; Drive view shows
  the approaching intersection (rotated to the approach), per-movement countdowns, phase order.
  Data sources: Live (laptop over adb), Phone (on-device Rust decoder), replay, UDOT sample.
- **MAP cache:** 17 intersections seeded in the app (`assets/maps_cache.json`).

## Reference numbers (16 recordings from 2026-12-02, 13,422 captures)

| Decoder | Transport blocks | SPaT | MAP | Time per capture |
|---|---|---|---|---|
| Java | 2,047 | 1,690 | 102 | ~29 ms (Mac, 1 thread) |
| Rust f32 (blind search) | 2,051 | 1,692 | 104 | 13.4 ms mean, 36 ms p99 (Mac) |
| Rust fixed-point, known timing | 2,044 | 1,687 | 104 | 0.6 ms (Mac); ~95 ms on ESP32-C5 |

- 33 intersections sent SPaT; only 17 delivered a MAP all evening.
- Remaining L2 stops are non-signal traffic (WSA 0x87, BSM 0x20, PSID 0x8010, non-1609) plus 11 RLC
  segments of messages split across two subframes.
- Capture gaps: median 272 ms, none under 10 ms, so split messages can't be reassembled.

## Compatibility fixes found on real roadside units

1. WSMP N-header with the option bit set: extension fields (channel, data rate, tx power) before TPID.
2. RLC UM with length indicators (large MAPs): take the first SDU that starts and ends in the PDU.
3. MAP arrives on PSID `0xE0000017`, SPaT on `0x8002`.

## How to run

- **Live from the laptop:** phone plugged in; in the app Start recording → Drive view → Data = Live;
  on the Mac `cd cv2x-decoder && python -u live.py` (uses adb reverse tcp:9123).
- **Live on the phone:** Start recording → Drive view → Data = Phone. Close V2X2MAP first (each
  receiver serves one connection).
- **Audit all recordings:** `cd cv2x-rs && cargo run --release --example audit -- ../drive-captures`
  (Java: `AUDIT_DIR=... ./gradlew testDebugUnitTest --tests '*AuditTest'`).
- **Build the Android native library:**
  `cd cv2x-rs/jni && RUSTFLAGS="--remap-path-prefix=$HOME=~ -C strip=symbols" cargo ndk -t arm64-v8a -o ../../v2x-capture-android/app/src/main/jniLibs build --release`
- **Android app:** `JAVA_HOME=/opt/homebrew/opt/openjdk@21 ANDROID_HOME=/opt/homebrew/share/android-commandlinetools ./gradlew assembleDebug`

## Open problems

- **Capture coverage** (biggest limit): ~1.5–3 random 1 ms snapshots/s; most messages never
  captured; MAPs rare. Fixes need the receiver firmware source (scheduled/SPS-aware capture,
  subframe-aligned and allocation-sized captures, back-to-back captures for split messages).
- **Bluetooth bandwidth** if capture rate rises: decode on the ESP32 and send messages, not I/Q.
- **ESP32-C5 has no FPU** (RV32IMAC; confirmed from Espressif's TRM and the chip's misa register),
  so on-chip decoding must be fixed-point.

## In progress

- On-ESP32 decoder speed-ups (resample/FFT only the occupied band, faster turbo), fitting MAP-size
  transmissions in memory (int8 LLRs, one code block at a time), and timing the fixed-point SCI
  decode on chip. Uses the test board with a verified full-flash backup (kept outside the repo).

## Next steps

1. Finish and prove the on-ESP32 decoder (above), then merge it into the receiver firmware once the
   source is available (V2X2MAP issue #20 asks for it).
2. Ground-truth drive with the Cohda MK6 (once its antenna adapters arrive) next to both ESP32s to
   measure the ESP32s' miss rate per intersection.
3. Offline-first MAP cache improvements (key by regulator + id + rounded reference point, raw bytes,
   revision, content hash); OpenTrafficMap sharing only after its maintainers agree.
4. iOS app on the same Rust core (C ABI or UniFFI).
