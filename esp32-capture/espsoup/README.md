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
