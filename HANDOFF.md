# V2X Project Handoff (Mac Studio)

**Updated:** 2026-12-27  
**Primary workstation:** `jacobs-mac-studio` (`/Users/jacob/Projects/v2x`)  
**Target in-car device:** Screenmate One (`100.104.179.75:5555` via Tailscale ADB, Android 14 / user 10, `1920×1200` freeform display)  
**NAS archive:** `/Volumes/jacob/Documents/Projects/v2x/recordings` (when SMB share is mounted)

---

## 1. Repositories & Current Commits

| Repo | Path | Branch | Notes |
|---|---|---|---|
| **cv2x-signals** (`jbschooley/cv2x-signals`) | `/Users/jacob/Projects/v2x` | `main` | Rust decoder (`cv2x-rs`), Android app (`v2x-capture-android`), scripts |
| **BirriaSDR** (`jbschooley/BirriaSDR`) | `/Users/jacob/Projects/v2x/mt7921-gate/birriasdr` | `feat/mt7921-onchip-gate` (`c5aa63a`) | MT7921 NDS32 on-chip gate firmware + libusb / Android JNI driver (`upstream`: `luigifcruz/BirriaSDR`) |

All changes on both repos are committed and pushed. Toolchains installed and verified on `jacobs-mac-studio`:
- Rust (`aarch64-apple-darwin` + `aarch64-linux-android`)
- Homebrew `openjdk@21`, `cmake`, `libusb`, `ninja`, `android-commandlinetools` (`platform-tools`, `platforms;android-35`, `build-tools;35.0.0`, `ndk;28.1.13356709`)
- Compiled NDS32 cross-assembler at `/Users/jacob/Projects/v2x/toolchain/nds32le-elf/bin`

---

## 2. What Is Built, Tested, and Installed on Screenmate One

### A. Dual C-V2X + DSRC Receiver (`cv2x-rs` + BirriaSDR)
- **Primary hardware:** MT7921 USB Wi-Fi stick running `40 MS/s` centered at `5915 MHz` (`Gate1 40M` default preset) over USB 2.0 via on-chip burst gating (`iq_stream.S`).
- **Ch 183 C-V2X (`5905–5925 MHz`):** LTE-V2X PC5 PHY + HARQ soft combining + RLC UM 5-bit SN multi-subframe reassembly (`cv2x-rs/src/l2.rs`) → J2735 SPaT & MAP.
- **Ch 180 DSRC (`5895–5905 MHz`):** Pure `no_std` IEEE 802.11p receiver (`cv2x-rs/src/dsrc.rs`) running alongside C-V2X on every `40 MS/s` burst (zero-trig `+15 MHz` mixer, 31-tap Kaiser 4× decimation LPF with `>72 dB` rejection at 10–15 MHz, STF/LTF sync, CFO + vehicular decision-directed channel tracking, 64-pt FFT, soft K=7 Viterbi, CRC-32, EPD/LLC-SNAP WSMP → `l2::decode_wsmp`).
- **Long DSRC MAP capture support (`c5aa63a`):** In `mt7921-gate/birriasdr/firmware/iq_stream.S`, strong-signal adaptive `post_chunks` was extended from `20` → `24` (`1,229 µs` post-trigger) when `cp_thresh_q8 == 0`, allowing ~900-byte DSRC MAP frames to fit cleanly while keeping weak C-V2X at `16` and CP-gated modes at `20`.
- **JNI output (`cv2x-rs/jni/src/lib.rs`):** Every decoded message includes `"radio":"CV2X"|"DSRC"` and `"uper":"<hex>"` (verbatim J2735 `SPAT`/`MapData` UPER body stripped of US `MessageFrame` prefix, kept out of `maps_cache.json`).

### B. Android App (`v2x-capture-android`)
- **Background service lifecycle (`V2xService`, `BootReceiver`, `UsbAttachActivity`):** USB/BLE receivers live in `V2xService`; `UsbAttachActivity` (`Theme.NoDisplay`) remembers USB permission without popping open `MainActivity` on attach.
- **Screenmate HUD overlay (`IntersectionOverlayService`):** Translucent horizontal card matching Screenmate HUD styling, draggable across the full `1920×1200` screen (uses `wm.getMaximumWindowMetrics().getBounds()` to avoid freeform clamping), always shows left/through/right movements, and self-heals GPS + window attachment across car sleep/restarts.
- **Flash-wear guardrails (`CaptureGuardrails`):**
  - `DECODED_ONLY` (default): ~200 KB/hr (`decoded.csv` with `radio` column, `gps.csv`, throttled `stats.csv`)
  - `OFF`: RAM-only (0 disk writes; still feeds HUD + OpenTrafficMap upload)
  - `RAW_IQ`: debug mode with 5-min parked auto-pause + 2 GB cap
- **OpenTrafficMap live uploader (`OpenTrafficMapUploader`):**
  - Dropdown in `MainActivity`: **Off** (default) / **MAP only** (1/min per intersection) / **MAP + SPaT** (live SPaTs up to 2 Hz once intersection coordinates are known from MAP/cache).
  - Zero-dependency MQTT 3.1.1 over TLS to `cits1.opentrafficmap.org:8883` (`its/<nodeId>/packet`, anonymous — no account required).
  - Wraps verbatim J2735 UPER bodies in 84-byte synthetic unsigned EU ETSI ITS-G5 frames (`802.11 QoS Data` + `LLC/SNAP 0x8947` + `GeoNetworking SHB` with intersection lat/lon + `BTP-B 2003/2004` + `ItsPduHeader`).

### C. OpenTrafficMap Batch Upload (Already Completed)
- Built `scripts/upload_otm_maps.py` and `cv2x-rs/examples/extract_maps.rs` and uploaded **109** brand-new Utah intersections (29 from local CSVs + 4 from NAS CSVs + 76 extracted from 243 ESP32-C5 `raw.bin` files on the NAS).
- Verified live on `opentrafficmap.org`: Utah `trafficLightMaps` grew from **125 → 234** (Utah County `16 → 71`, Salt Lake County `78 → 132`).

---

## 3. Key Field & Technical Findings (Don't Re-Investigate)

- **Firmware IRAM budget:** `mt7921-gate/birriasdr/firmware/iq_stream.S` is at **4,078 / 4,080 instruction bytes** (2 bytes left). Any additions must use 16-bit NDS32 encodings (`add45`, `addi45`, `beqz38`, `bnez38`) or free instructions elsewhere.
- **DSRC still live in Utah past FCC's Dec 14 sunset:** `6390` (*N Geneva Rd & W 1600 North St*) was confirmed transmitting 10 MHz 802.11p DSRC on Ch 180 (`5900 MHz`) on Dec 24, 2026 (`CRC-32` valid SPaT decoded).
- **W 800 N & I-15 (`6397`):** Confirmed C-V2X Ch 183 (not DSRC).
- **Mill Rd & N Geneva Rd (`6395`):** C-V2X (`10 PRB`, `MCS=11`). Decoded 53 SPaTs on Dec 10 in `20M Gate2 + CP48`, but 0 SPaTs on `40M Gate1` drives due to a localized 30–63 burst/sec RF interference storm at that intersection (`36%–76%` drain dead time + 2.3× higher broadband noise floor).
- **macOS bash 3.2 quirk:** `scripts/mt7921-fw-build` runs cleanly with `--check`; without args its empty `fw_args[@]` triggers `unbound variable` under `set -u` in `/bin/bash` 3.2 (use `--check` or fix to `${fw_args[@]+"${fw_args[@]}"}`).

---

## 4. Next Steps / Open Items

1. **Grant Background Location on Screenmate One:** `ACCESS_BACKGROUND_LOCATION` is in the installed APK so GPS + the auto-show HUD keep working after car restarts without reopening `MainActivity`. Either set Location → *"Allow all the time"* in Screenmate Android settings, or grant it via ADB if desired.
2. **Drive-test the latest APK on Screenmate One:**
   - Verify HUD auto-show recovery across car sleep/restarts once background location is granted.
   - Flip **OpenTrafficMap upload** to `MAP only` or `MAP + SPaT` and confirm live `sent MAP=… SPaT=…` counters and markers appearing on `opentrafficmap.org`.
   - Check `decoded.csv` `"radio"` column (`CV2X` vs `DSRC`) to verify long DSRC MAP decoding (`post_chunks = 24`) and inventory which intersections are still broadcasting DSRC.
3. **Optional RF improvement for `6395` (*Mill Rd & N Geneva Rd*):** Compare `20M Gate2 + CP48` vs `40M Gate1` through the interference zone or tune on-chip CP rejection so the RF storm doesn't saturate the burst drain budget.
4. **Cleanup:** Decide whether to remove the old 12 GB `/Users/jacob/Projects/v2x` copy on `Jacobs-MacBook-Pro` now that Mac Studio is verified.

---

## 5. Quick Build & Test Commands (Mac Studio)

```bash
# Rust decoder unit tests (36 tests, including real Utah Ch 180 DSRC capture)
cd ~/Projects/v2x/cv2x-rs && cargo test --lib

# Verify MT7921 NDS32 firmware SHA-256 + build BirriaSDR + run 13 CTests
cd ~/Projects/v2x && ./scripts/mt7921-fw-build --check

# Build host + Android arm64-v8a JNI libs, run Gradle unit tests, assemble APK
cd ~/Projects/v2x && ./scripts/android-build

# Install onto Screenmate One over Tailscale ADB
adb -s 100.104.179.75:5555 install -r ~/Projects/v2x/v2x-capture-android/app/build/outputs/apk/debug/app-debug.apk

# Upload any newly captured raw MAPs from CSVs to OpenTrafficMap (skips existing)
python3 ~/Projects/v2x/scripts/upload_otm_maps.py --dry-run
```
