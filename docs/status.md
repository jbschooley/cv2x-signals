# Project status

Last updated 2026-12-03. Running log of what works, how to run it, the numbers to compare against,
and what's next. Update it whenever one of those changes.

## Handoff

- **Product target.** One readily available ESP32-C5 with an internal antenna and a phone. At an unfamiliar intersection, acquire a complete MAP and fresh SPaT over the air before the stop bar. Test with an empty MAP cache and no OpenTrafficMap lookup. Use both available C5 boards for development, and use the internal board alone for the product check.
- **Where reception falls short.** V2X2MAP 2.2.7 already tracks periodic bursts. Its firmware can suppress repeat candidates within 250 ms, conditionally limits large captures with a 2.5 s cooldown, and can evict records under queue pressure. Across 12,636 saved records, the median window was 0.984 ms, the median gap was 266 ms, and delivered I/Q occupied 0.29% of elapsed time. In the paired drive, the host record counts matched the receivers’ successful send counts. Bandwidth selection accounted for far more firmware rejections than the output queues in that run. These figures do not establish a fraction of all transmissions received. [Firmware analysis](../esp32-capture/espsoup/README.md#where-v2x2map-227-loses-coverage)
- **Live MAP is the priority.** The full corpus yielded SPaT from 33 intersections and MAP from 17. In the paired drive, one site’s first MAP arrived 51–73 seconds after its first SPaT. All 104 decoded MAP vectors used wide allocations. Prioritize full-band, subframe-aligned windows and consecutive subframes for segmented messages. Cache and OpenTrafficMap can improve startup where usable geometry already exists.
- **Firmware installed.** The V2X2MAP public tree predates its C-V2X path. The prototype built from Peter’s public ESPsoup code is flashed on the external-antenna C5. The internal-antenna C5 remains the 2.2.7 baseline. The prototype captures 1.6 ms at 20 MS/s on 5915 MHz and emits USB `ITSQ`. A five-second desk test delivered 98 CRC-valid records (19.4/s) with zero capture failures and 1,252 windows skipped while the USB buffer was full. An 80-window offline replay preserved 10 original MAP blocks byte-for-byte, lost one and recovered one additional block. Intersection reception remains untested. [Build instructions and evidence](../esp32-capture/espsoup/README.md) · [Local flash bundle](../esp32-capture/espsoup/build/espsoup-cv2x-esp32c5.zip)
- **Decoder available.** The scheduled fixed-point decoder now stores soft bits only for received symbols. The widest MAP’s peak scratch fell from 51,230 to 48,926 bytes in Mac replay. It matched 2,049 of 2,051 reference transport blocks and decoded 104 MAPs. All 20 Rust tests passed and the ESP32 benchmark cross-built. On-board latency and combined firmware RAM still need measuring. Blind SCI averaged about 1 second per capture in the earlier hardware benchmark.
- **Next measurement.** Park at the same broadcasting intersection and run the stock and prototype firmware on the two C5s, then swap firmware across boards. Keep antennas and placement fixed and use the same host decoder. Compare time to first complete live MAP, SPaT update gaps and the firmware counters. The paired stock drive showed similar peak SNR (31 internal, 32 external), a higher reported noise floor on the external board, and more decoded SPaT on the external board (127 vs. 98). Use the crossover to control for those board differences. The test requires no Cohda.

## Field tests, 2026-12-03 evening

Recordings are in `esp32-capture/captures/` (gitignored). Decoded with `cv2x-rs` `audit`.

- **Ungated ESPsoup prototype, drive 1** (external board): 17,249 windows delivered, 27 SPaT from
  intersections 6155, 6213 and 6395, no MAP. Firmware counters: 238,022 captured, 220,773 skipped for
  a full USB buffer, 0 capture failures. The stock board delivered only 8 USB records because a phone
  held its Bluetooth link, so this was not a comparison.
- **Burst-gated prototype** (`esp32-capture/espsoup/burst-gate.patch`, whole-band block-energy
  max/min ratio ≥ 1.3, every 20th window passes). Its threshold came from replaying the drive-1
  windows, where it kept 31 of 33 transport blocks and dropped 67% of windows. On air, over the same
  ~90 s past the RSU at intersection 6512: stock 2.2.7 (internal) delivered 383 windows, 61 with
  SCI, 23 SPaT and 2 MAP. The gated prototype (external) delivered 1,274 windows, 26 with SCI,
  1 SPaT and no MAP. It also missed narrow BSM allocations from a nearby vehicle (13 SCI on stock
  vs. 1). The prototype with blind timed windows does not beat stock.
- **Stock vs. stock, parked by the RSU at 6512.** The external board was restored to 2.2.7 from
  `esp32-backup/3844be0d489c-pre-espsoup.bin` (write hash verified). Over the same interval
  (18:31:30 local to the end), the external board delivered 497 captures, 204 TBs, 172 SPaT and
  32 MAP. The internal board delivered 500 captures, 210 TBs, 164 SPaT and 46 MAP. I/Q burst SNR
  medians were 0.6 dB (external) and 2.4 dB (internal), with maxima of 16.0 and 13.4 dB. The
  external board had a higher noise block (10.4 vs. 8.2, uncalibrated 4-bit units). At this site
  the internal-antenna board is at least as good as the external one.
- While a phone holds a board's BLE link, 2.2.7 sends to BLE rather than USB, so USB recording
  needs that link free (`ble=idle` in the boot log).

## Field test, firmware v2 (2026-12-03, 20:23 onward)

Internal board on ESPsoup v2 (`cv2x.patch` + `select.patch` + `usb.patch`), external board on stock
2.2.7, both on the laptop over USB, run by `esp32-capture/fieldtest.py` (aligned segments, v2 rotating
V2XRX modes). Recordings: `esp32-capture/captures/fieldtest-20261203-*` (gitignored).

- **First intersection, one 45 s segment at gain 60:** v2 delivered 923 windows, 118 with SCI,
  107 TBs (91% of SCI windows), **100 SPaT and 7 MAP**. Stock delivered 58 windows, 14 with SCI,
  10 TBs, 8 SPaT and 2 MAP. v2's END line read `selected=933 wide=225 lost=45 failed=0`.
- **12-minute run, mostly driving plus a site with no audible C-V2X:**
  - v2 at G60 (180 s): 139 SCI, 107 TB, 100 SPaT, 7 MAP.
  - v2 at AGC (180 s): 22 SCI, 8 TB, 7 SPaT, 1 MAP.
  - v2 at G50 (180 s): 1 SCI, 0 TB.
  - v2 at G40 (180 s): 0 SCI.
  - Stock (720 s): 18 SCI, 14 TB, 12 SPaT, 2 MAP.

  The modes were not compared fairly, because only one strong segment landed on G60. G40 and G50
  selected far fewer windows, none wide, at every site, so they look too low.
- **Target intersection (run 3, 30 s segments), first two segments:**
  - v2 at G60: 28 SPaT and 1 MAP, 55% of SCI windows giving a TB. Stock in the same 30 s: 7 SPaT, 2 MAP.
  - v2 at AGC: 29 SPaT and 1 MAP, 45%. Stock in the same 30 s: 11 SPaT, 0 MAP.
- v2 decodes about 4–12× stock's SPaT at strong sites. Its MAP count is comparable to stock's, not
  multiplied. Its TB-per-SCI-window ratio (45–91%) is below stock's (71–100%) at some sites.

## Field tests, 2026-12-03 late (Target intersection, UDOT 6301)

Internal board, `fieldtest.py`, 25–30 s segments. Recordings: `esp32-capture/captures/fieldtest-20261203-2*`
and `phonetest-20261203-211912/` (gitignored).

- **Packing boost + MAP priority (`mapprio.patch`), 120 s:** 72% of SCI windows gave a TB, 110 SPaT and 13 MAP.
  Without MAP priority: 192 SPaT and 9 MAP. Stock 2.2.7 over 360 s: 32 SPaT and 0 MAP.
- **Phone over USB OTG (`UsbLink`, DTR on):** the phone decoded MAP 6301 off the air and saved it. One 98 s
  recording held 12 MAP and 103 SPaT. The board lost about half its selected windows to a full USB ring on
  the phone and on the Mac alike (MAP-priority build), so the USB link (~400 KB/s, ~16 windows/s) is the limit.
  Queued Android USB reads didn't change that.
- **SPaT cadence on the phone:** 0.65/s, median gap 0.9 s, 28% of gaps over 2 s, max 9.5 s. 6301's greens
  are actuated: minEnd is now and maxEnd is ~18 s out, so yellow onset can't be predicted. UDOT sends no
  likelyTime or confidence (0 of 1,243 states). Yellow → red is firm, ~4.1 s.
- **Green timing by intersection** (drive-captures plus the early 2026-12-03 captures; tonight's later runs weren't scanned yet): firm (yellow predictable) at 6406, 6427, 6454, 6456 and
  6625, and nearly all of 6408. Mixed at 6619, 6407, 6512 and 6155. Mostly actuated at 6213, 6628, 6624, 6511,
  6515, 6317, 6395 and 6301. Yellows seen are mostly 3–4 s.
- **MAP decoder fix:** node-LatLon points were skipped, so 6301's westbound through lanes had one point
  and weren't drawn. Fixed in Rust and the Java fallback.
- **Subframe alignment (`align.patch`, ` A1`, off by default):**
  - First build: 52% TB/SCI. Aligned windows also queued the next subframe's opening bursts (0 TBs from
    82 SCIs), and a sign bug started some captures ~33 µs early.
  - Fixed build, 75 s: A1 90% TB/SCI (two segments 100%), 87 SPaT, 4 MAP. A0: 73%, 80 SPaT, 10 MAP.
  - Each aligned window holds one subframe against ~1.6 for free-running, so the rare MAP suffers.
  - Next: aligned two-subframe windows.

## Afternoon drive, 2026-12-04 (phone, wide.patch, D1 W0 vs D1 W1)

64 min, 1.5 GB, 128 segments. Recording: `esp32-capture/captures/phone-pulls/20261204-143400/` (gitignored).

- SPaT: 17–18 per 30 s segment (morning drive: 3–4), helped by D1 no longer using 5 MS/s windows. MAPs saved on the
  phone: 21 (was 9), including 7830 and the 3500 South corridor.
- Old wide test 75 MAP / 1,086 SPaT, `v2d_wide` 54 MAP / 1,167 SPaT (near chance, but no MAP gain). Default is now
  either test (` W2`), not yet on air.
- SPaT but still no MAP: 7003, 7002, 7608, 7539, 7311, 4506, 4030, 4510, 7111. The board captures ~22% of the time
  (~135 windows/s x 1.6 ms) and sends ~22 windows/s.
- 18 BSMs (PSID 0x20; buses and a snowplow were passed) and 14 RLC segments in the same 2-sub-channel MCS 5 format,
  probably vehicles too. The decoder drops both.

## Drives 2026-12-05 (phone, V2XC firmware, V2XRX D1 and V2XC rotated every 30 s)

Internal board on the phone, `UsbLink.TEST_MODES` = {`V2XRX D1`, `V2XC`}, 8 drives, 81,962 records. Recordings:
`esp32-capture/captures/phone-pulls/20261205-*` (gitignored). Decoded per capture with `sci_diag` (MMSE decoder)
and split by the `OK V2X...` lines in `stats.csv`.

| Mode | Time | Captures | SCI | TB | SPaT | MAP | SPaT/min | MAP/min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| V2XRX D1 | 75 min | 57,803 | 9,567 | 5,301 | 4,397 | 212 | 58.8 | 2.83 |
| V2XC | 73 min | 23,739 | 17,059 | 14,052 | 11,973 | 558 | 164.7 | 7.68 |

- Gap-free capture decodes 2.8x the SPaT and 2.7x the MAP per minute over the same roads. The app now runs
  `V2XC` by default. V2XC reported 0 overruns in every run.
- Retransmission combining (`HARQ=1 audit`) on two of the drives: 3 + 11 extra transport blocks on top of 2,607 +
  4,666 (0.2%). Only 32 of 995 and 86 of 1,530 failed copies found a partner, so the pairing, not the combining,
  limits it; why so few pair is still open.
- Every stop of 20 s or more within reach of a broadcasting light decoded its SPaT. The stops with none were
  parking spots 500-700 m from any light.
- Orem 800 N / I-15 interchange (around 40.3118, -111.7245): 300-460 captures per pass on six drives and 5-8
  SCIs, none from a roadside unit. Nothing there transmits C-V2X on 5915 MHz.
- 4 of 8 drive starts (cold power-up from the phone) left the board silent: the phone opened it and sent starts
  for up to 8 minutes, 0 bytes back. 20 of 20 software resets on the bench answered. The app now resets the
  board through RTS after two unanswered starts (not yet seen on a hung board).

## Highway drive, 2026-12-04 (phone, combined build, modes rotated every 30 s)

Internal board on the phone, `UsbLink.TEST_MODES` (default, D1, A2 D1), 63 min, 59,574 records. Recording:
`esp32-capture/captures/phone-pulls/20261204-070132/` (gitignored). Decoded per 30 s segment with `audit`.

| Mode | Segments | Lost of selected | TB | SPaT | MAP |
| --- | --- | --- | --- | --- | --- |
| default | 42 | 49% | 175 | 147 | 2 |
| D1 | 42 | 7.5% | 205 | 175 | 3 |
| A2 D1 | 41 | 6.2% | 171 | 137 | 1 |

- D1 decodes on air and ends most USB losses, but captures ~22% fewer windows/s than default (not seen on the
  bench). A2 locked (37,057 aligned windows) without a gain over D1. The modes take turns along the road, so
  the differences are within what location alone can explain.
- **No MAP in 9 min parked at UDOT 7830** (14:33–14:42 UTC), while its SPaT decoded throughout. Per-window SCI
  diagnosis (`cv2x-rs/examples/sci_diag.rs`):
  - 7830 sends SPaT on 3 sub-channels (MCS 7). Its only 10-sub-channel transmissions (MCS 11, 3 SCIs in 9 min, none
    decoded) are probably its MAP. 6301's decoded MAPs used 4, 5 or 10.
  - D1's 5 MS/s windows decoded 4 of 181 with an SCI (3-sub-channel SPaT, and the 10-sub-channel transmissions the
    board counted as 1–2 busy sub-channels); 10 MS/s windows decoded 110 of 192.
  - The board's wide test (4 adjacent sub-channels at 10x) flagged 32% of selected windows with no SCI as wide:
    short broadband bursts, under 0.8 ms in 99.6% of them. Under MAP priority they filled the USB link.
  - Fix in `esp32-capture/espsoup/wide.patch` (replay only, not yet on air): wide = 4+ sub-channels at 3x and
    whole-band energy on for 520 us; D1 never below 10 MS/s. Replay (`wide-replay.c`): 98% of decoded MAPs
    still wide, no-SCI windows wide 32% -> 5%.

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
| Rust f32, off-centre phase fix (2026-12-03) | **2,993** | **2,469** | **122** | same |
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

- **Live on the phone (default):** Start recording → Drive view (Data = Phone). Receivers: an
  ESPsoup-firmware board on USB-C (OTG, "USB receiver" ticked) and/or V2X2MAP boards over BLE.
  Close V2X2MAP first (each receiver serves one connection). The Drive view no longer has the
  laptop source; `cv2x-decoder/live.py` remains for desk use only.
- **Parked A/B test from the laptop:** `python3 esp32-capture/fieldtest.py --proto <port> --stock <port>`.
- **Audit all recordings:** `cd cv2x-rs && cargo run --release --example audit -- ../drive-captures`
  (Java: `AUDIT_DIR=... ./gradlew testDebugUnitTest --tests '*AuditTest'`).
- **Build the Android native library:**
  `cd cv2x-rs/jni && RUSTFLAGS="--remap-path-prefix=$HOME=~ -C strip=symbols" cargo ndk -t arm64-v8a -o ../../v2x-capture-android/app/src/main/jniLibs build --release`
- **Android app:** `JAVA_HOME=/opt/homebrew/opt/openjdk@21 ANDROID_HOME=/opt/homebrew/share/android-commandlinetools ./gradlew assembleDebug`

## Open problems

- **Capture coverage** (biggest limit): ~1.5–3 delivered 1 ms snapshots/s. V2X2MAP 2.2.7 already
  tracks periodic bursts and applies candidate and bandwidth filters. The public ESPsoup prototype
  gives us a baseline for testing subframe alignment, full-band capture and back-to-back windows.
  See the [firmware findings](../esp32-capture/espsoup/README.md).
- **Bluetooth bandwidth** if capture rate rises: decode on the ESP32 and send messages, not I/Q.
- **ESP32-C5 has no FPU** (RV32IMAC; confirmed from Espressif's TRM and the chip's misa register),
  so on-chip decoding must be fixed-point.

## In progress

- On-ESP32 decoder speed-ups (resample/FFT only the occupied band, faster turbo), fitting MAP-size
  transmissions in memory (int8 LLRs, one code block at a time), and timing the fixed-point SCI
  decode on chip. Uses the test board with a verified full-flash backup (kept outside the repo).

### On-chip results (2026-12-03, uncommitted in cv2x-rs/src/{fx,sci_fx,lte,lib}.rs, cv2x-esp-bench)

- Known-timing fixed-point decode on the ESP32-C5: SPaT 45–50 ms, 13–21 KB heap; MAP (432 subcarriers)
  ~101 ms, ~55 KB total (borderline); widest MAP 275 ms, ~87 KB (doesn't fit beside the firmware).
  All on-chip outputs byte-identical to the Mac; Mac parity 2,049 of 2,051 TBs, 0 disagreements.
- Fully fixed-point SCI on chip: ~0.44 s per capture with an SCI (1.0 s mean over all), 41 KB heap;
  SCI rate −1.02% vs f32 on all recordings.
- Test board restored to V2X2MAP 2.2.7 afterwards.

### Scheduled decoder heap

- The scheduled decoder now allocates soft bits only for symbols present in the I/Q window. Rate dematching restores zero-valued erasures at the original positions, including the guard symbol, and advances through its circular buffer without a remainder per entry.
- In the 2,051-vector Mac replay, peak decoder scratch for the widest MAP allocation fell from 51,230 to 48,926 bytes (2,304 bytes saved). For 432-subcarrier MAP it fell from 33,150 to 31,422 bytes. The replay matched 2,049 reference transport blocks byte-for-byte and decoded 104 MAPs. Scratch excludes the capture buffer and prepared per-flow tables. Mean replay time went from 0.403 to 0.422 ms in these runs.
- The updated ESP32-C5 benchmark cross-builds. The earlier board measurements above still apply to the earlier decoder build. Run the benchmark on hardware to measure updated latency and total RAM use.

## One-receiver coverage

The target is one ESP32-C5 and a phone that can acquire both MAP geometry and live SPaT over the
air at a previously unseen intersection. Evaluate coverage with an empty MAP cache and no
OpenTrafficMap lookup. Cached geometry and eventual OpenTrafficMap coverage can shorten startup
where a matching entry exists. Use fresh SPaT for live phases and countdowns.

In the same 167-second recording past two UDOT intersections, each stock C5 decoded MAP and SPaT
from both sites. The built-in antenna produced 98 SPaT and 8 MAP messages, and the external antenna
produced 127 SPaT and 8 MAP messages. Only 10 SPaT timestamps, matched by intersection and broadcast
time, were seen by both. Median gaps between updates ranged from 0.46 to 1.00 s by site and receiver.
The longest observed gap between successive updates from one site was 15.44 s. Neither receiver
provides a complete record of what the sites transmitted.

In a replay using only over-the-air MAPs, the first MAP arrived 50.5 s after the first SPaT on the
external-antenna receiver at one site and 73.1 s after on the built-in receiver. At the other site
the delays were 13.0 s and 4.2 s, respectively. The full drive corpus yielded SPaT from 33
intersections and a MAP from only 17. In its 104 decoded MAP vectors, each allocation occupied
432 to 1,152 subcarriers. Faster live MAP acquisition needs full-band windows aligned to LTE
subframes and capture of successive subframes when a MAP is segmented across them.

Over the shared 165-second statistics interval, the built-in and external antennas logged 3,843 and
857 firmware candidate hits, respectively. They recorded 2,743 and 426 `cvnoband` rejections, and
only 1 and 3 `cvqdrop` events. The receivers counted 416 and 357 successful sends, exactly matching
the host record counts over their respective statistics intervals. These counters point to candidate
selection and bandwidth filtering as the first place to improve in this run. Candidate hits can
include noise or multiple detections of the same transmission.

The internal-antenna C5 is the product baseline for cost and availability. Use both boards for
development. At the strongest event in the paired drive, the firmware reported SNR of 31 on the
internal board and 32 on the external board, with a higher signal level on the external board.
The external board also had a higher `cvfloor` in all 34 paired readings at the same gain
setting. That supports the noise-floor explanation for the similar strongest-event SNR. The
external board delivered more SPaT in this drive, while both acquired MAP at both sites. These
are firmware estimates from two boards on one route. Antenna equivalence at the edge of coverage
still needs a controlled comparison.

## Next steps

1. Bench the ESPsoup capture prototype at a known broadcasting intersection with both C5s. Run
   stock on one and the prototype on the other, then swap the firmware across boards while
   keeping each board's antenna and position fixed. Use the same host decoder, start with no MAP
   in each run, and compare time to first complete MAP, SPaT update gaps, and valid messages per
   minute. Keep the firmware counters to explain changes. For the product check, use the internal
   board by itself and record whether each approach acquires MAP and fresh SPaT before the stop bar.
2. Finish the on-ESP32 decoder and connect it to the proven capture path so the receiver can send
   decoded messages over Bluetooth. Use the prototype measurements to choose which capture and
   decode stages need to run on the chip.
3. Keep cache and eventual OpenTrafficMap lookup as optional accelerators after proving live MAP
   acquisition. Key cached geometry by regulator, intersection ID, rounded reference point and
   revision. OpenTrafficMap sharing depends on its maintainers agreeing.
4. iOS app on the same Rust core (C ABI or UniFFI).
