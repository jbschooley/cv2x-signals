# ESPsoup C-V2X receiver prototype

This patch adds `V2XRX` to Peter Holzhauser’s ESPsoup firmware for the ESP32-C5. The receiver tunes to 5915 MHz and captures 1.6 ms at 20 MS/s. It queues each window as an `ITSQ` record for USB, and reports completed captures, queued records, buffer drops, capture failures, and unsent bytes when stopped. The host runs the existing Rust C-V2X decoder. This is a receive-only USB prototype based on GPL-3.0 ESPsoup. [ESPsoup source](https://github.com/pit711/espsoup-firmware/tree/0a7a405b370b349c056184950aa54db4e6e92c04)

## Build and capture

The build uses ESPsoup `0a7a405b370b349c056184950aa54db4e6e92c04` and the ESP-IDF revision pinned in its `firmware-targets.json`. From the root of this repository, with that ESP-IDF checkout installed for `esp32c5`:

```sh
git clone --recurse-submodules https://github.com/pit711/espsoup-firmware.git /tmp/espsoup-cv2x
git -C /tmp/espsoup-cv2x checkout 0a7a405b370b349c056184950aa54db4e6e92c04
git -C /tmp/espsoup-cv2x submodule update --init --recursive
git -C /tmp/espsoup-cv2x apply "$PWD/esp32-capture/espsoup/cv2x.patch"
. /path/to/esp-idf/export.sh
idf.py -C /tmp/espsoup-cv2x -D IDF_TARGET=esp32c5 build
```

The local `build/` bundle contains the verified bootloader, partition table, app and `flash_args`. The prototype uses the ESPsoup partition layout. Use a test board with a full-flash backup before writing it, since the partition table and application offsets differ from V2X2MAP 2.2.7. With the prototype running on the board and `pyserial` installed, capture over the board’s native USB port. Ctrl+C requests the firmware counters and saves the reply in `raw.bin`.

```sh
python3 esp32-capture/capture.py --espsoup --port /dev/cu.usbmodem1101 --out /tmp/espsoup-captures
cargo run --release --manifest-path cv2x-rs/Cargo.toml --example audit -- /tmp/espsoup-captures
```

## Where V2X2MAP 2.2.7 loses coverage

The official ESP32-C5 image is firmware 2.2.7, built December 2, 2026. Its SHA-256 is `8271df6a6e989e2ab9f6b14b6f67a421e8c5d1a0d792f0c00c5f560ebe70d372`. The OTA 0 application in the saved board image matches byte for byte. V2X2MAP `main` at `c143be555c6bf6b2e744734c9a680dea19fbb271` contains the earlier ITS-G5 firmware and lacks the shipped `ITSQ` capture path. [Official firmware and hashes](https://v2x2map.com/flash/#downloads) · [V2X2MAP source](https://github.com/pit711/v2x2map/tree/c143be555c6bf6b2e744734c9a680dea19fbb271) · [Current-source request](https://github.com/pit711/v2x2map/issues/20)

| Finding | Evidence in the 2.2.7 application image |
| --- | --- |
| The receiver captures and filters raw I/Q on the ESP32. | The RF routine at `0x42021c44` arms the modem dump block at `0x600a9004` and `0x600a9008`, the same hardware used by public ESPsoup. The `ITSQ` writer at `0x4201e80e` writes a sample rate of 20 MHz divided by the selected decimation factor. |
| It already tries to follow periodic bursts. | The loop at `0x4201f3ac` checks three timing slots. At `0x4201f54a` it folds timestamps into a 100,000 µs period and checks a ±279 µs match. This establishes a timing heuristic in the firmware. The loop itself supplies no evidence that it uses decoded LTE SCI reservation fields. |
| Repeated candidates can be suppressed before reaching the decoder. | `0x4201f894` and `0x4201fbcc` reject certain repeat candidates when the stored signature is under 250 ms old. A separate branch at `0x4201ea14` uses a single pending slot for records above `0x3400` bytes. Its conditional cooldown is 2.5 s from the last wide send attempt, whose timestamp is stored at `0x4201f2b6`. Some wide records in the field logs arrive closer together, consistent with the conditional branch. |
| Queue pressure can discard or replace captures. | The enqueue path at `0x4201ebda` checks both record count and byte budget. At `0x4201eda0` it can free an existing queued record to make room. The image exposes `cvqdrop`, `cvtxfail`, `cvnoband`, `cvnomem`, `cvwideskip` and `cvlockmiss` counters. |

The 13 saved `capture-app-files` recordings contain 12,636 complete channel-183 records. Sorted within each recording by device uptime, the median spacing is 266 ms, the shortest spacing is 12.9 ms, and the median window is 0.984 ms. Delivered I/Q accounts for 0.29% of recorded elapsed time. Only 602 records (4.8%) arrived at 20 MS/s. The other records expose narrower slices, which can exclude part of a wide PSSCH allocation. These measurements are host-side coverage. They leave open the relative contribution of RF detection, firmware selection, the queue, and USB or BLE, and they provide no denominator for over-the-air packet recall.

## Verification

The patched firmware compiled with the pinned ESP-IDF, and `esptool image-info` validated the ESP32-C5 application checksum and image digest. A host check exercised the firmware’s nibble packing and `ITSQ` header on 80 recorded 20 MS/s windows. It added synthetic DC and extended each window to 1.6 ms with low-level synthetic noise. Against the original windows, the Rust decoder recovered 10 byte-identical MAP transport blocks, lost one original block and recovered one additional block. The capture script was tested with split records and the stop counters using a simulated serial device.

The prototype uses unfiltered snapshots so it can provide a baseline for evaluating capture selection. It drops windows when the USB buffer fills. Zero-padding the replay windows made all 11 original MAP blocks fail the current timing search, which shows that wide-window timing remains sensitive to signal conditions. A live comparison should pair the 2.2.7 receiver and prototype with the same known transmitter or Cohda reference and count unique CRC-valid SPaT and MAP blocks alongside the firmware counters. No ESP32-C5 was attached for this build or replay.

After flashing the external-antenna C5, the five-second desk test completed 1,350 captures and delivered 98 complete USB `ITSQ` records at 19.4 windows/s. All record CRCs passed. The firmware reported zero capture failures, 1,252 windows skipped while the USB buffer was full, and zero pending bytes at stop. This checks USB acquisition and framing. Reception at an intersection is pending. The verified pre-flash image is in the local `esp32-backup/3844be0d489c-pre-espsoup.bin`.

## Sub-channel selection and fixed gain (`select.patch`)

`select.patch` applies after `cv2x.patch` and replaces `burst-gate.patch`. The selector runs on the raw 10-bit samples before packing. It takes a 64-point FFT every 40 µs and finds, for each of the 10 sub-channels, the strongest 360 µs stretch of sustained energy. It compares that stretch with the same sub-channel's quietest FFT in the window. The FFTs are 40 µs apart, so at least one falls inside each empty 71 µs gap at the end of a subframe, and every 1.6 ms window contains such a gap. A window is queued when some sub-channel reaches 10 times its reference. Every 64th window is also queued unselected as an audit sample. Only queued windows are packed. `V2XRX` now sets a fixed RX gain of 60, and `V2XRX AGC` keeps the hardware AGC for comparison. Header byte 16 carries the selector ratio, capped at 255. Byte 23 carries flags: 1 for selected, 2 for at least 4 adjacent selected sub-channels. The `END` line adds `skipped`, `selected` and `wide` counts. The build is in `toolchain/v2x-fw227/espsoup-build-select/`, with the same partition table as `build/`.

Evidence comes from offline analysis of the 2026-12-03 recordings, decoded with cv2x-rs:

- **The gap is in the firmware.** In the same 7.9 minutes at intersection 6512, the external board running stock 2.2.7 decoded 225 transport blocks, 191 SPaT and 34 MAP. The internal board decoded 228, 180 and 48. During the 11.3 minutes when the gated prototype and internal stock recorded together, the prototype delivered 14,153 windows: 172 with SCI, 23 transport blocks, 13 SPaT and no MAP. Stock delivered 715 windows: 245 with SCI, 188 transport blocks, 143 SPaT and 28 MAP.
- **Prototype windows decode poorly.** A transport block decoded in 13–15% of prototype windows that had a decodable SCI, against 68–82% on stock. Even if every captured window were forwarded, selection alone would not close the gap. The gate firmware captured 80,411 windows in that overlap. The unbiased every-20th sample had 7 SCI in 2,099 windows, which projects to about 270 SCI and about 40 transport blocks at the prototype's SCI-to-block rate. That is far below stock's 188, and the projection rests on 7 events.
- **Gain steps inside subframes.** In 13–28% of prototype subframes with a decoded SCI, power changed by more than 1.5 dB between adjacent symbols. Stock showed this in 0–2%. ESPsoup's documentation says the hardware AGC changes gain inside packets, and V2X2MAP reported `cvgain=60` in all 721 saved stats lines. This motivates the fixed gain, but its effect has not been measured.
- **4-bit loading has little effect.** Requantizing stock windows to the prototype's level (RMS about 1.6 LSB, floor rounding) cost 10 of 441 transport blocks. The packing is unchanged.
- **The selector is more selective than the burst gate.** On the 17,249 ungated windows from drive 1, the selector passed 18.5% and kept 31 of 33 transport blocks and all 27 SPaT/MAP. The burst gate passed 29.2% and kept the same blocks. On the parked gate recording, which the burst gate had already filtered, the selector passed 15.8% and kept 21 of 26 transport blocks and all 13 SPaT. It selected all 116 of stock's 20 MS/s MAP windows and flagged 93 as wide.
- **Not built: SPS tracking.** Every SCI from the 6512 RSU had resource reservation 0. SPaT times were uniform modulo 100 ms, and MAP gaps fell within about 100 ms of whole seconds.
- **Not built: consecutive-subframe capture.** Every complete MAP decoded today and in the corpus fit in one subframe, using 4, 5 or 10 sub-channels. However, 8 of the 16 RLC segments of split messages came from L2 IDs that also sent SPaT and MAP, each in 2 sub-channels. Some RSUs therefore do split messages, but the recordings cannot show how far apart the pieces are sent.
- **Not built: subframe-aligned capture.** Decoded timing confirms a common 1 ms grid. Of SCI pairs within 2 s, 151 of 174 (gate) and 130 of 139 (drive 1) were within ±20 µs, and the board clock drifted 0.3–4 µs/s. Whole-band energy edges matched the grid only 15–60% of the time, though. Off-grid edges were on average rises of 4–8 dB across the whole band, and the ones inspected carried large DC components, which fits AGC behavior. A phase-voting tracker replayed on the recorded windows locked late or wrongly. Retest edge-based alignment after the fixed gain is in place.

`select-replay.c` runs `cv2x_detect.h` unchanged on recorded windows. The replay re-scores windows that were recorded, re-expanding the 4-bit samples. It cannot reproduce triggering on airtime that was never recorded. It also cannot measure the effect of the fixed gain, the selector's CPU time on the ESP32-C5, or the resulting capture rate. The image built and passed `esptool image-info`. On the bench (internal board, no C-V2X signal in range) it reported `OK V2XRX gain=60` and ran for about 75 s: `captured=18010 queued=783 full=9937 skipped=7290 selected=661 wide=71 failed=0`. The large `full` count means the 32 KB USB ring, which holds one window, dropped captures while a window drained. It has not been tested on air.

## Gain command and USB delivery (`usb.patch`)

`usb.patch` applies after `cv2x.patch` and `select.patch`. Commands: `V2XRX` (fixed gain 60), `V2XRX G<n>` (fixed gain index n, clamped to the calibrated maximum; on this board `G200` gave 83) and `V2XRX AGC` (hardware AGC). Malformed forms such as `V2XRX Gx` get `ERR command`. The reply is `OK V2XRX gain=<n|agc> ring=<bytes> heap=<free bytes>`. `capture.py` still sends plain `V2XRX`.

- **The selector runs on every window.** Before this patch, a full USB buffer skipped selection, so lost selected windows went uncounted. The `END` line adds `lost=` (selected windows that found no room). `full` now counts selected or audit windows that found no room.
- **57,344-byte USB ring** in place of 32,768. With the select build idle, `HEAP?` showed 82,760 bytes free and a largest block of 63,488. After the ring is allocated, 25,204 bytes are free. The ring indices are reduced modulo the size, and both counters are moved back by whole rings every 16 MB so they never reach 2^32.
- **Selected windows go first.** An audit window (every 64th, unselected) is queued only if one trimmed selected window still fits after it.
- **Selected windows are trimmed.** The selector picks its strongest sub-channel. Its burst onset is the first 40 µs slice of a run that stays above the geometric mean of the burst level and the quiet level, found by walking back at most 16 slices from the strongest stretch. The record keeps 23,200 samples (1.16 ms): 120 µs before the onset slice, the 1 ms subframe, and 40 µs after. It keeps fewer when the window ends first. The window is sent whole when the burst starts in the first slice or no onset is found. Audit windows are always whole. Packing, scale and DC still use the whole window.
- **Header changes.** The `ITSQ` layout is unchanged in size. Bytes 32–33 give the samples sent, and bytes 34–35 stay at the 32,000-sample window. Bytes 40–41 (new) give the sample in the window where the record starts. Bytes 12–15 give the uptime of the first sample sent, which is the capture start plus start/20 µs; start is a multiple of 20. The CRC at 36 covers the samples sent.

Bench, internal board, no C-V2X signal, `capture.py`, gain 60:

| | select build (61 s) | `usb.patch` (299 s) |
| --- | --- | --- |
| captured/s | 232 | 166 |
| records/s delivered | 10.7 | 16.6 |
| selected delivered/s | 9.5 | 15.2 |
| selected lost | not counted (8,416 windows skipped unexamined while full; about 840 if 10% were selected) | 226 of 4,759 (4.7%) |
| USB payload | 344 kB/s | 416 kB/s |
| mean bytes/record | 32,044 | 25,029 (2,907 of 4,968 trimmed) |
| capture failures, CRC errors | 0, 0 | 0, 0 |

Captured/s falls because the selector now runs on every window. The select build examined only 95 windows/s; this patch examines all 166. An earlier 299 s run of the same source gave 163 lost of 4,376 selected, with 0 failures and 0 CRC errors. Selected rates depend on gain: in 5 s runs, 15 were selected at `G40`, 109 at `G200` (83) and 118 with `AGC`.

Trim replay: `select-replay raw.bin out.bin` writes the selected windows cut by the firmware's `v2d_trim`. Each window was decoded with cv2x-rs before and after:

- Stock 2.2.7 20 MS/s windows (`drive-20261203-181116-gate/stock`, `ext-stock`): 152 windows, 116 MAP blocks before and after, byte-identical. Stock windows start at the burst, so no window with a block was trimmed.
- Gate prototype (`gate`, 23,515 windows): 26 blocks before. After trimming, 23 were kept byte-identical, 3 were lost and 23 new ones decoded, for 46 total. Applying the trim to every window, not just selected ones, gave 45.
- Ungated drive 1 (`side-by-side-20261203-170618/proto4`, 17,249 windows): 33 blocks before. After trimming, 30 were kept byte-identical, 3 were lost and 8 new ones decoded, for 38 total.
- Two of the drive-1 losses kept the whole burst in the span, so they look like marginal decodes that the timing search flips. The third was cut to a persistent interferer in sub-channel 9, which outranked the real burst. The gate losses were not inspected. Several new blocks came from short tails that begin up to 0.92 ms into the window and keep 13,600 samples.
- A variant that picked the strongest sub-channel whose onset leaves room for a whole subframe gave 35 on gate and 38 on drive 1, so the simpler rule was kept.

Not measured: air performance, the effect of the gain choice at an RSU, and behavior past 5 minutes. The build is in `toolchain/v2x-fw227/espsoup-build-v2/`, with the same partition table as `build/`.

## Packing boost, MAP priority and whole wide windows (`mapprio.patch`)

`mapprio.patch` applies after `usb.patch`. Its defaults are a packing boost of 1, which packs at 2× the peak-safe level with saturation; trimming only narrow selected windows, while wide ones go whole; and MAP priority, where a narrow window is queued only if a whole wide window still fits in the ring after it. Trailing options on any `V2XRX` command switch these per run: ` NT` sends everything whole, ` TR` trims narrow windows, ` M0` turns MAP priority off and ` X0`–` X3` set the boost. The `OK` line reports `trim`, `boost` and `mapprio`.

On air at the Target intersection (intersection 6301), 2026-12-03, internal board, 30 s segments rotating, stock 2.2.7 on the external board alongside:

- **Trimming every selected window:** 142 SPaT and 0 MAP over 150 s. With none trimmed: 124 SPaT and 6 MAP. Wide windows whole, narrow ones trimmed: 162 SPaT and 4 MAP. All three used the old packing level.
- **Boost and MAP priority (the defaults), 120 s:** 72% of SCI windows gave a transport block, 110 SPaT and 13 MAP. The same with ` M0`: 71%, 192 SPaT, 9 MAP. Stock over the whole 360 s: 32 SPaT, 0 MAP.
- An offline diagnosis of the earlier v2 windows found the remaining SCI-without-TB windows were mostly subframes cut by the edge of the free-running 1.6 ms window (251 of 407), then low SNR. Packing sat at about 1.5 LSB RMS in the burst, against stock's 3.2. Aligning captures to the 1 ms subframe grid is the next step.
- A test labelled ` X0 NT` left MAP priority on, so with whole narrow windows only wide windows fitted. Its numbers (18 SPaT, 7 MAP) are not a measure of the old settings.

## Subframe-aligned capture (`align.patch`)

`align.patch` applies after `mapprio.patch`. The trailing option ` A1` turns on subframe alignment, and ` A0` turns it off. Off is the default until a bench run measures what alignment costs in captures/s. For every selected window with a ratio of 30 or more, the firmware refines the strongest sub-channel's burst onset to 4 µs. It does this with 64-point FFTs every 4 µs through the 40 µs slice before the onset slice (`v2d_onset_fine`). The onset time on the board clock goes to a grid tracker (`v2g_onset` in `cv2x_detect.h`). The tracker locks when at least 4 of the onsets from the last 2 s, and at least half of them, fall within ±20 µs of one another modulo 1 ms. Once locked, it follows the phase and the board clock's drift, and drops the lock after 8 onsets in a row miss its ±50 µs gate or after 10 s with no onset inside it. The state carries across `V2XRX` runs. While the tracker is locked and alignment is on, `fast_capture` waits for the next moment that falls 125 µs before a predicted subframe boundary (at most 1 ms), so each 1.6 ms window holds that whole subframe. Without a lock, captures run free as before.

- **Header and lines.** Value 4 in byte 23 (bit 2) marks an aligned window, one that started within 20 µs of the scheduled 125 µs lead. `OK` adds `align=` and `lock=`. `END` adds `aligned=` (aligned captures), `locks=` (acquisitions this run), `lock=` and `drift=` (tracked drift, ns/s). The tracker runs with ` A0` as well, so `lock` and `drift` are reported either way.
- **Aligned windows stop 40 µs after their subframe.** In an aligned window the selector, the trim and the record use only the first 23,300 samples (1.165 ms). That covers 125 µs before the boundary, the subframe, and 40 µs after. The remaining 435 µs holds the start of the next subframe, which is never whole. Narrow windows are still cut from their onset by `v2d_trim`, and wide aligned windows are sent as the full 1.165 ms. Unaligned windows are unchanged: 1.6 ms, with wide ones sent whole.

Offline evidence, from the Target recordings `fieldtest-20261203-210348` and `-213846` (11,405 windows), with subframe starts taken from cv2x-rs SCI decoding (`phy::receive_sci`, `t0`) as ground truth:

- **The grid is stable over short spans, but the board clock drifts.** SCI pairs less than 2 s apart agreed modulo 1 ms within ±20 µs in 663 of 681 pairs and 450 of 458. Over minutes, the phase moved by about 7.5 µs/s in the first session. In the second, it moved about 0.5 µs/s at first and 4–7 µs/s later. A fixed phase therefore does not hold, and the tracker follows the drift. At the end of its replays, the tracker's drift estimates were −7.7 and −5.2 µs/s.
- **Fine onsets match decoded timing.** Of 1,180 windows with an SCI, 871 had an onset. The fine onset's error against the SCI subframe start had quartiles of −2.1 and +0.6 µs, and 804 were within 30 µs of the median error (−0.8 µs). The slice-level onset alone had quartiles of +4.5 and +27.5 µs.
- **Most selected onsets are off the grid.** Of the onsets in all selected windows, 67% (1,092 of 1,625) and 80% (2,037 of 2,545) were more than 20 µs from the grid. Windows with ratios under 20 accounted for 921 and 1,014 of those. Windows with ratios of 50 or more were on the grid in 88% (208 of 237) of cases in the first session, but only 48% (308 of 637) in the second. The tracker therefore takes only ratios of 30 or more. In replays that reset the tracker at every segment, a floor of 30 locked more often than 10, 20 or 50.
- **Tracker replay** (`align-replay.c`, the firmware code unchanged, state carried across segments as in the firmware): the tracker was locked for 672 of 687 and 414 of 493 SCI windows. The predicted subframe start was within ±15 µs of the decoded one for 636 of 672 and 402 of 414, and within ±30 µs for 662 and 411. A ±30 µs error leaves the subframe well inside the 125 µs lead. A replay that reset the tracker at every segment locked after 0.6–27 s, or not at all, on these recordings, which hold just the windows that were queued. The firmware sees every window.
- **Noise.** The bench recordings with no C-V2X (`fieldtest-bench-201135`, `select-bench-20261203-191232`, 1,594 windows) had 57 onsets that would feed the tracker. They never produced a lock.

On-air A/B, first build (Target, 2026-12-03 22:31, `fieldtest-20261203-223118`, internal board, 25 s segments; numbers from the coordinator's summary): ` A0` gave 151 SCI, 127 TB (84%), 112 SPaT and 15 MAP over 75 s. ` A1` gave 182 SCI, 94 TB (52%), 84 SPaT and 10 MAP. Captures ran at about 152–167/s in both modes. Offline diagnosis with SCI timing from cv2x-rs:

- **The phase was right.** In aligned windows, decoded subframes started 103–141 µs into the window, against the 125 µs target, and every one of them gave a transport block: 22 of 22 in the fully aligned segment and 36 of 36 in the segment before it.
- **The loss came from the next subframe.** A 1.6 ms window starting 125 µs before boundary B also holds the first 475 µs of B+1. Bursts starting there were selected and queued; the narrow ones were trimmed to 10,400–12,000 samples. They gave 82 SCIs and 0 transport blocks. In the fully aligned segment they made up 44 of the 66 SCI windows, and 144 of the 242 selected windows with an onset. Being short, they fitted the full ring more easily than whole-subframe windows did. Cutting the recorded aligned windows to their first 23,300 samples kept all 33 head transport blocks; only "decoded" was checked, not byte identity. It removed all of the B+1 SCIs.
- **The start was early when the phase was under 125 µs.** `V2X_LEAD` was `125u`, so `phase - V2X_LEAD * 1000` wrapped as unsigned. The schedule then started about 33 µs early (2^32 mod 10^6 = 967,296 ns). That is why segment 3 had only 1,307 of 3,879 windows aligned: after 8.3 s, window starts jumped from 4 to 962 µs modulo 1 ms while the decoded boundary held at 130–135 µs. The subframe stayed whole (about 160 µs into the window), so this did not cost transport blocks. It is fixed.

Not verified for the fixed build: anything on the board or on air. No bench run was possible for the first build, because the only C5 attached was the external-antenna board. Still unmeasured are the actual alignment error on hardware (an interrupt between the wait and the start stamp delays the window, which the aligned flag would show), false locks on live noise, and the on-air gain. The build is in `toolchain/v2x-fw227/espsoup-build-align/` (app SHA-256 `9fe563a7a0668d85f7f804d3add9899096d88ccbe81b8c05a702add865fb6127`, `esptool image-info` valid), with the same partition table as `build/`.

## Two-part aligned capture (`align2.patch`)

On-air A/B of the fixed `align.patch` build (Target, 2026-12-03 22:42, `fieldtest-20261203-224237`, internal board, 25 s segments, from the coordinator's summary). Over 75 s, ` A1` gave 102 SCI, 92 TB (90%; two segments at 100%), 87 SPaT and 4 MAP. It ran at about 180 captures/s, every window was aligned, the lock held, and drift was about −7 µs/s. ` A0` gave 124 SCI, 90 TB (73%), 80 SPaT and 10 MAP. Alignment made the captured subframes decodable. An aligned window covers only one subframe, though, while a free-running 1.6 ms window spans parts of two, and wide MAP subframes are rare.

`align2.patch` applies after `align.patch` and adds ` A2`. Two whole subframes do not fit in one capture. They need at least 2.165 ms (43,300 samples), but the RF dump has 128 KB of modem SRAM: two 16,384-word halves, so `fast_capture` takes at most `BIG_MAX` = 32,704 samples (1.635 ms). There is no RAM to keep a first capture while taking a second one 1 ms later. ` A2` therefore takes the longest capture, starting 60 µs before a predicted boundary B. It offers the window as two parts, each selected, trimmed and queued on its own as an `ITSQ` record:

- Part 0: samples 0–22,000 (to 40 µs past B's end), which hold the whole of B.
- Part 1: samples 20,000–32,704, from 60 µs before B+1 to the end of the window. That holds the first 575 µs, or 8 symbols, of B+1.

Each record carries its own start sample (bytes 40–41) and uptime. Bytes 34–35 give the 32,704-sample window. MAP priority still applies to each part: a narrow part is queued only if a whole 1.6 ms window still fits after it, so a narrow part 0 never blocks a wide part 1. ` A1` and the unaligned paths are unchanged. `END` counts `selected`, `skipped`, `wide` and `lost` per part.

Evidence for the choices, from cv2x-rs SCI timing:

- **Eight symbols of B+1 are worth sending.** In the free-running windows of the four Target sessions (`fieldtest-20261203-210348`, `-213846`, `-223118` and `-224237`, ` A1` segments excluded), subframes cut at the window end decoded a transport block in these fractions of SCI windows. With 6 symbols inside: 0 of 86. With 7–8: 47% narrow (58 of 122) and 63% wide (23 of 36). With 9–13: 62% and 86%. Whole subframes: 76% and 90%. Subframes cut at the window start did worse: 2% with 7 symbols and 34% with 8. That is why the window's extra length goes after B, not before it.
- **A 60 µs lead is enough.** The aligned ` A1` windows of `-224237` that started at sample 0 were cut to leads of 125, 60, 40 and 20 µs. They gave 25, 24, 24 and 24 transport blocks.
- **Per-part selection is sane.** On the first build's aligned whole windows (`-223118`, 200 windows, lead 125 µs), the selector was run separately on samples 0–23,300 and 21,300–32,000. It fired on part 0 for all 22 SCIs in B, and on part 1 for 21 of the 22 SCIs in B+1. No recording has the ` A2` geometry (60 µs lead, 1.635 ms), so the 575 µs part 1 itself has not been replayed.

Estimate, not measured: ` A2` scans 42 FFT slices per capture (` A1` scans 29, ` A0` 40) and captures 35 µs longer. It should run near ` A0`'s rate, 152–171 captures/s in `-224237`, rather than ` A1`'s 178–182. That would cover about 170 whole subframes/s plus about 170 eight-symbol ones, where ` A1` covers about 180 whole subframes. Each capture can produce two records, so the USB ring, already losing 60–117 selected windows per 25 s under ` A1`, can become the limit. Not verified: everything on the board and on air. The build is in `toolchain/v2x-fw227/espsoup-build-align2/` (app SHA-256 `a7f81d5c731e913f768836223badcc8fdcb8c0fcaac1f24637b5a6e4394f3e9e`, `esptool image-info` valid). `espsoup-build-align/` still holds the ` A1` build from `align.patch`.

## Busy sub-channels only (`band.patch`, option ` D1`)

`band.patch` applies after `mapprio.patch` and adds `cv2x_band.h`. With ` D1` on a `V2XRX` command, a narrow selected window goes out as only its busy sub-channels. The default stays off (` D0`) until it is tested on air. The `OK` line adds `band=`. The firmware takes the run of adjacent sub-channels at or above the selection threshold around the strongest one, counting it as at least 2 wide. It shifts the run's centre to 0 Hz through a 200-entry table, since sub-channel centres lie on a 0.9 MHz grid, which is 9/200 of 20 MS/s. A 19-tap integer half-band then halves the rate once per factor of 2 (passband 0.18 fs, stopband 0.32 fs, −51 dB). A run of 1 or 2 sub-channels goes out at 5 MS/s, and a run of 3 at 10 MS/s. Wide windows and audit windows are unchanged. The trimmed span is filtered in place in `DUMP_BUF`, and only windows that already have room in the ring are filtered. The header gets the decimation at byte 22, the new rate at 24 and the centre offset at 28. The offset is in the channel's orientation, because the RF dump's spectrum is mirrored: 1,024 of the 1,028 SCIs in the replayed original windows decoded with `conj=true`.

**Decoder fix needed.** cv2x-rs decoded the SCI of shifted windows but lost about half their transport blocks. A capture centred off the channel carries its integer subcarrier offset continuously across symbols. The decoder undid only the half-subcarrier part of the per-symbol phase. This left a phase jump at the slot boundary of 2π·(k+1)·16/2048 per bin of offset (`phy.rs`, `Subframe::prepare`). The fix adds that term and leaves centred captures (k = −1) unchanged. The f32 path is fixed. The fixed-point `fx.rs` has the same term (`π a (1 + 2 cen) / n`) and probably the same gap. It was not changed or tested. On the reference corpus (`../drive-captures`, 13,422 stock 2.2.7 captures, mostly narrow off-centre windows), decoded transport blocks went from 2,051 to **2,993**, SPaT from 1,692 to **2,469** and MAP from 104 to **122**. Per capture: 945 newly decoded, 3 lost, 0 changed, and all of these were off-centre windows. Centred captures decode exactly as before. The Python parity fixture now decodes one more off-centre capture than the Python, so `tests/parity.rs` allows extra decodes only when `foff != 0`. All `cargo test --release` tests pass.

**Offline replay** (`band-replay.c`, which runs `cv2x_band.h` unchanged on recorded selected narrow windows), decoded with the fixed cv2x-rs:

| Recording (proto) | Before: TB / SPaT / MAP | ` D1`: TB / SPaT / MAP | Narrow selected record, bytes | All records, mean bytes |
| --- | --- | --- | --- | --- |
| `fieldtest-20261203-213846` (5,798 records, 3,643 narrowed) | 328 / 302 / 25 | 309 / 283 / 24 | 22,124 → 5,705 | 25,806 → 15,489 |
| `fieldtest-20261203-210348` (5,607 records, 5,208 narrowed) | 302 / 290 / 11 | 272 / 263 / 9 | 28,092 → 7,162 | 28,373 → 8,933 |

At 400 kB/s, that is about 70 narrow windows/s instead of 14–18. Per narrowed window, it keeps 91–94% of SPaT. Of the 54 lost blocks, 36 were 2-sub-channel allocations whose SCI still decoded. 10 were allocations of 3 or 5 sub-channels, wider than the span sent. 4 were 3-sub-channel allocations that fit at 10 MS/s. The other 4 were 1- or 2-sub-channel allocations whose SCI was lost. 5 blocks were gained. Variants: a minimum width of 3, so every narrow window at 10 MS/s with 11.6 kB records, kept 291 / 271 SPaT. A minimum width of 1, which sends single sub-channels at 2.5 MS/s, kept 275 / 255. Packing boost 0 and 2 did worse than 1 (247 and 209 SPaT on `-210348`). In a float check with ideal filtering, quantizing at 20 MS/s instead of 5 MS/s gave 238 SPaT instead of 224 on `-210348`. So part of the loss comes from 4-bit packing at the lower rate. A synthetic tone test passed tones at the expected output frequency and attenuated them by about 45 dB in the stopband.

The replay understates the firmware in one way. It filters windows that were already packed to 4 bits, while the board filters 10-bit samples. It is also unlike the firmware in another way. It reruns the selector on the recorded, already-trimmed span rather than the whole 10-bit window. The build compiled and passed `esptool image-info`. The app SHA-256 is `0fda5268b021b79f4c79bcb31d70cbc368849be54edcbb0910982ce9b567f3f3`, in `toolchain/v2x-fw227/espsoup-build-band/`. Not measured: the filter's CPU time on the ESP32-C5 and its effect on captures/s, the delivered window rate, and anything on air. The phone app also needs a rebuilt Rust library with the decoder fix to decode ` D1` windows fully.

## Combined build: alignment plus busy sub-channels (`band-align2.patch`)

`band-align2.patch` is `band.patch` ported on top of `align.patch` and `align2.patch`. Apply it in place of `band.patch`, in this order: `cv2x`, `select`, `usb`, `mapprio`, `align`, `align2`, `band-align2`. The order was checked to reproduce the combined tree exactly. In ` A2` mode each part is narrowed on its own. The filter writes its output in place, from the part's trim start to start + n/d, which stays below sample 11,650 in part 0. Part 1's samples begin near 20,000, so the parts cannot overwrite each other. The build is in `toolchain/v2x-fw227/espsoup-build-combo/` and is valid by `esptool image-info`, using 90% of the app partition. All options stay off by default, so plain `V2XRX` behaves as `mapprio.patch`. Untested on the board: run `fieldtest.py --modes ",A2,D1,A2 D1"` on the bench for captures/s, then at an intersection.

## Wide windows by burst length, D1 at 10 MS/s (`wide.patch`)

`wide.patch` applies after `band-align2.patch`. It changes two decisions and nothing else.

- **Wide (likely MAP)** now needs at least 4 sub-channels at 3x their quiet level, not necessarily adjacent, and whole-band energy above 2.5x the mean of the window's 4 quietest slices for 13 slices (520 µs) in a row (`v2d_wide` in `cv2x_detect.h`). The old test, 4 adjacent sub-channels at 10x, missed 10-sub-channel transmissions at UDOT 7830, probably its MAP (too weak per sub-channel; 3 SCIs in 9 min, none decoded) and flagged short broadband bursts. Firmware sub-channel 2 also reads weak in most windows, which broke adjacent runs.
- **D1** never decimates to 5 MS/s: `v2b_plan` gets a minimum run of 3, so narrow windows go out at 10 MS/s.
- **` W0` / ` W1` / ` W2`** on a `V2XRX` command pick the old wide test, `v2d_wide` only, or either (the default). The `OK` line adds `wide=` with the mode. On the bench (no C-V2X in range), alternating 15 s runs gave 188 and 200 wide windows with the old test, 68 and 35 with `v2d_wide` alone.
- **On air, 2026-12-04 afternoon** (phone, 64 min, alternating ` D1 W0` and ` D1 W1` every 30 s, 64 segments each): old test 75 MAP and 1,086 SPaT, `v2d_wide` 54 MAP and 1,167 SPaT, 21% vs 19% of selected windows lost, 8.1 vs 2.9 wide windows/s. The old test got more MAP at most intersections (7283: 19 vs 14; 7287: 12 vs 6); `v2d_wide` caught 7830's 10-sub-channel MAP once and the old test never did. The replay above had promised 98% of MAPs; on these busier corridors it did not hold (the replay runs on already-trimmed windows and does not match the board's counters). Hence the default ` W2`, not yet run on air.

Evidence, 2026-12-04 highway drive at 7830 and the 2026-12-03 phone sessions at 6301, with the true allocation from the decoded SCI (`cv2x-rs/examples/sci_diag.rs`):

| Selected 20 MS/s windows (4,000+ samples) | Count | Wide, old test | Wide, `v2d_wide` |
| --- | --- | --- | --- |
| MAP decoded | 53 | 96% | 98% |
| MAP SCI, no TB | 28 | | 39% |
| Narrow SCI | 694 | 27% | 63% |
| No SCI | 6,596 | 32% | 5% |

Runs of 10, 12 and 15 slices kept 98, 98 and 87% of decoded MAPs, and 16, 10 and 3% of no-SCI windows. At 7830, D1's 5 MS/s windows decoded 4 of 181 with an SCI, against 110 of 192 at 10 MS/s. `wide-replay.c` runs `cv2x_detect.h` unchanged on recorded windows. The recorded windows were already selected and packed to 4 bits, so this shows the decision, not what the board would have captured or sent. Not verified on the board or on air. The build is in `toolchain/v2x-fw227/espsoup-build-wide/` (app SHA-256 `8a982ec303f84b08f5d815c7f61919414b569138f238b634b9faa2fd5802b61b`; ` W2` default, flashed on the internal board 2026-12-04 and bench-checked in all three modes).

## Only a STOP line ends a run (`stopline.patch`)

`stopline.patch` applies after `wide.patch`. During `V2XRX` the firmware used `burst_serial_stop_requested()`, which takes any received byte as a stop. A start command the app re-sent while the board was already streaming therefore switched it off, which fits the app often sitting at "sent V2XRX" on 2026-12-04. The run now reads whole lines (`burst_serial_poll_run_line`) and ends only on `STOP`; other lines are ignored. On the bench: `V2XRX D1`, then `V2XRX D1` and `V2XRX` 4 s apart mid-run, then `STOP`: one `OK`, data throughout (0.79, 0.82, 0.95 MB per 4 s), one `END` after `STOP`, `failed=0`. The build is in `toolchain/v2x-fw227/espsoup-build-wide/` (app SHA-256 `a97eabe355b1bd2092ec022fd3915cc27e54ae2b4ce9223f24d5ba87688481c5`), flashed on the internal board 2026-12-04.

## Gap-free capture (`cont.patch`, command `V2XC`)

`cont.patch` applies after `stopline.patch` and adds `cv2x_cont.h` and the `V2XC [G<n>] [D1|D2] [K<nn>]` command. It uses ESPsoup's PARLIO ring, which takes every sample at 40 MS/s, 4+4 bits (`parlio_cap.h`), instead of snapshots. On this board and host the snapshot loop (`V2XRX`) listens ~22–28% of the time, and with its ring full it sends 408 KB/s, while ESPsoup's continuous `STREAM16 500000` sends 832 KB/s.

- **Detection:** every 25.6 µs slice gets a whole-band energy figure from every 4th sample through a table. The noise floor is the quietest slice in the last ~2 ms, because every subframe ends in a 71 µs gap that all LTE-V2X transmitters leave empty. A burst above `K`/10 × floor (default 3×) with at least 512 µs busy inside its window is sent as one ITSQ record covering 1.1 ms from 60 µs before its onset. A burst still on at the window's end is taken as the next subframe, 1 ms on.
- **Payload:** PARLIO bytes put I in the low nibble and Q in the high one. That is the ITSQ layout with I and Q swapped, i.e. the conjugate spectrum turned by 90°, and the decoder tries both orientations. ` D2` (default) averages sample pairs to 20 MS/s (22,000 samples). The window is copied raw into the unused rest of bank 1 and averaged into the USB ring 2,048 input bytes per block, because averaging it at once (~365k cycles) took longer than the ring holds (1.43 ms) and overran it on every window. ` D1` sends 40 MS/s (44,000 samples).
- **Status:** `OK V2XC gain lsb dec k10 ring heap`; once a second `HB V2XC bursts queued lost overruns`; `END V2XC blocks overruns late lost_bytes bursts windows queued lost rejected cut cpb qcyc qmax`.
- **Whole-band energy favours strong transmitters,** i.e. roadside units near the intersection. Weak narrow ones can stay under the threshold, where `V2XRX`'s per-sub-channel selector would pick them up.

Bench (no C-V2X in range, internal board, 2026-12-04):
- Default threshold: 49,312 blocks in ~10 s (= 40 MB/s), 0 overruns, 0 lost bytes, 0 bursts, 15,049 cycles per 8,192-byte block (~31% of the CPU).
- ` K11`, so noise triggers windows: ` D2` sent 380 windows in 10 s, 838 KB/s, 0 overruns, ~21,700 cycles/block; ` D1` sent 190 at 837 KB/s, 0 overruns.
- The recorded ` D2` stream parsed as 380 records of 22,000 samples at 20 MS/s, with sequence numbers and timestamps in order.
- Alternating `V2XRX D1` and `V2XC` every 6 s, three times each, started and stopped cleanly (END within 0.22 s) with stable heap.
- With ` K11`, 113–155 windows per run were dropped as `cut` (start already overwritten) when windows ran back to back.

Offline, the decoder decoded 1,547 of 1,554 recorded 20 MS/s windows after upsampling them to 40 MS/s, 4-bit. **Not verified:** decoding of real `V2XC` records, which needs an intersection; the threshold on air; and whole-band detection of weaker roadside units. The build is in `toolchain/v2x-fw227/espsoup-build-cont/` (app SHA-256 `c862564c60dc6b31ea82158acf741c1bf27b21c20d150b2043d25eef745cc232`), flashed on the internal board 2026-12-04.

## Staging ring for V2XC D2 (`stage.patch`)

`stage.patch` applies after `cont.patch`. In D2 a finished window was copied into one staging buffer and averaged into the USB ring over ~4.4 ms; any window ending meanwhile was dropped (`lost`). On the 2026-12-05 drives that was 4,287 of 26,796 windows, and it hit 3–4 ms retransmissions and back-to-back transmissions. The 73,728 bytes of bank 1 after the PARLIO ring are now a ring of staged input with a FIFO of pending headers. A header goes into the USB ring when its window's averaging starts and the USB ring has room for the whole record. `lost` now means the stage or the FIFO was full.

`stage-test.c` checks the staging and averaging on the host against the plain 2:1 average. Extract `stage_part.h` from `cv2x_cont.h` (from `#define V2C_STAGE` up to `static void v2c_run`), then run `cc -O2 -o t stage-test.c && ./t`. Result: 64 records across 38 wraps of the stage, 0 bad bytes; with the wrap handling removed, 6,085 bad bytes. On the bench (`V2XC K11`, noise windows saturating USB, 20 s): 0 overruns, 815 of 816 queued records parsed in order (the last was cut by STOP). **Not verified:** the drop rate on air. The build is in `toolchain/v2x-fw227/espsoup-build-cont/` (app SHA-256 `d3419156c4cbecec3c5ae0857e18076f5c64f35e8f62383453736c3a1e7b21a1`), flashed on the internal board 2026-12-06 and replaced the same day by the `boot.patch` build below. The previous app is the `cont.patch` build above.

## Boot breadcrumbs (`boot.patch`)

`boot.patch` applies after `stage.patch`. On 4 of 8 drive starts on 2026-12-05 the board, powered up by the phone, enumerated but never answered until it was unplugged. `app_main` now records its progress in LP RAM, which survives a reset but not power-off: 1 entered, 2 NVS, 3 USB driver, 4 Wi-Fi init, 5 Wi-Fi started, 6 radio prepared, 7 serial ready, 8 a command arrived. It also counts every `esp_reset_reason` since power-on. The next `OK V2XC` line ends with `boot=<boots since power-on> prev_stage=<previous boot's last stage> reset=<this boot's reason> rst=<reason>:<count>,...`. After the app's RTS reset of a hung board, `boot=1` means the hung boot never reached `app_main`, `boot=2 prev_stage=N` means it stopped after stage N, and other reasons, such as 9 (brownout) or 4 (panic), would show a boot loop. Bench: three RTS resets in a row gave `boot=1 prev_stage=0 reset=11`, then `boot=2 prev_stage=8 rst=11:2,` and `boot=3 prev_stage=8 rst=11:3,`. The build is in `toolchain/v2x-fw227/espsoup-build-cont/` (app SHA-256 `3a474efb666cf49ed64f6006c96b0a468d3455e2cebbf2f49035e722cb8fe54d`), flashed on the internal board 2026-12-06 and replaced the same day by the `gapfree-flag.patch` build below. It includes `stage.patch`.

## Gap-free marker (`gapfree-flag.patch`)

`gapfree-flag.patch` applies after `boot.patch`. V2XC records now carry header byte 23 = `0x41` (selected, plus 0x40) with byte 22 = 1. Stock 2.2.7 uses byte 23 for other values (0, 1, 3–7, 127 and 252–255 in the saved recordings) and often sets bit 3, so the marker is the whole value. cv2x-rs (`itsq::Record::gapfree`) then searches only subframe starts within one symbol of 60 µs into the window, in one spectrum orientation. On 3,000 V2XC captures from 2026-12-05 that took 10.1 ms per capture against 17.1 ms (Mac), with 2,106 of 2,116 transport blocks and all 86 MAPs. Bench: the first record read back bytes 22/23 = 1, `0x41`. The build is in `toolchain/v2x-fw227/espsoup-build-cont/` (app SHA-256 `af292982a9ac944a2e09374281ba1666f0f6f2cf30d2b8b0cff3fc86f1bdec3a`), flashed on the internal board 2026-12-06. It includes `stage.patch` and `boot.patch`.
