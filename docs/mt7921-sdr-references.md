# MT7921 / MT7961 SDR and firmware references

## Handoff, 2026-12-09

The MediaTek USB stick (`0e8d:7961`, 5 Gb/s USB link) streamed 4,000,000 complex samples
per run at 2437, 5815 and 5915 MHz, all at 20 MS/s with clean stream verification. Before
Jacob physically unplugged and reconnected it, the same runs failed the gain-baseline check
at stage 6 with zero samples. Start from a cold plug and leave the vendor Wi-Fi driver off.
The 5915 MHz desk capture confirms the sample path. A known 5915 MHz RF source and an LTE
transport-block CRC are the next checks.

The tested BirriaSDR revision is `3b227724d7a8ea9f447248b45ce8c586f818ed5f`. This Mac has
the build and `cold-*.cs16` under `/private/tmp/v2x-birria.Mv8JWL/`. To rebuild in a fresh
directory with CMake and libusb installed:

```sh
birria_dir=$(mktemp -d /tmp/v2x-birria.XXXXXX)
git clone https://github.com/luigifcruz/BirriaSDR.git "$birria_dir"
cd "$birria_dir"
git checkout --detach 3b227724d7a8ea9f447248b45ce8c586f818ed5f
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF -DBIRRIASDR_SOAPY=OFF
cmake --build build --target birria_rx -j 4
./build/birria_rx --list
./build/birria_rx --frequency 5915000000 --rate 20000000 smoke-5915.cs16 4000000
```

Use a fresh output name each run. The command should report `stream=success`, `stage=8`
and `reset=success`. It writes 16,000,000 bytes of little-endian interleaved signed 16-bit
I/Q. This Mac's agent sandbox could see the stick in `ioreg`, while libusb enumeration
required running outside the agent sandbox. [BirriaSDR build and capture guide](https://github.com/luigifcruz/BirriaSDR/blob/3b227724d7a8ea9f447248b45ce8c586f818ed5f/README.md#build-and-try)

## Bench test with the Cohda MK6

Use the Cohda as the LTE-V2X PC5 transmitter and the ESP32-C5 as the reference receiver.
The C5 has an 802.11 transmitter and our ESPsoup firmware uses its raw I/Q receive path.
Ordinary Wi-Fi from it can exercise the SDR on a Wi-Fi channel. The MK6 can supply the
actual sidelink waveform. [Cohda MK6 specifications](https://cohdawireless.com/solutions/mk6/) · [ESP32-C5 datasheet](https://documentation.espressif.com/esp32-c5_datasheet_en.pdf#page=66)

1. Connect the MK6's power harness and Ethernet for management. Use the existing US
   radio configuration. Check `cv2x_get_capabilities` for channel 183, 5915 MHz, 20 MHz
   (center EARFCN 55140) and `cv2x-config --get-v2x-status` for an active TX pool. The
   Cohda needs GNSS time and a valid position. Check the current firmware's flags with
   `acme -h`. Local references are the [connection guide](../cohda-support-docs/mk6/setup-and-configurations/16524304141199-connecting-to-the-mk6.md),
   [radio configuration](../cohda-support-docs/mk6/setup-and-configurations/16588124711311-c-v2x-radio-configuration.md)
   and [sidelink test guide](../cohda-support-docs/mk6/v2x-features/16537665353487-basic-transmit-and-receive-on-c-v2x-sidelink.md).
2. Use a shielded RF bench setup with the correct C-V2X ports and terminations. A conducted
   setup needs suitable 5.9 GHz attenuation sized to the transmitter power and receiver
   input limit. Use the C5 alongside the stick if the setup can feed both receivers.
   Stop any other test traffic and use the lowest practical TX power. For the isolated
   bench, the documented `acme` flags give a candidate command for a finite burst:

   ```sh
   acme -I 100 -l 20 -k 50 -W 0,0,2,0
   ```

   This requests SPS at 100 ms, a 20-byte payload, 50 packets, 0 dBm peak, MCS 0,
   modem-selected retransmission behavior and pool 0. Confirm the installed tool's help,
   power cap and active pool before starting. The previously saved test requested MCS 0
   and decodes as MCS 5, so record the observed SCI. [Local MK6 capture notes](../issue-bundle/README.md)
3. Record 2 s with `acme` idle and 2 s during a short `acme` burst. Use separate output
   names and the same antenna, gain, center and rate. From the BirriaSDR checkout:

   ```sh
   ./build/birria_rx --frequency 5915000000 --rate 20000000 mk6-off.cs16 40000000
   ./build/birria_rx --frequency 5915000000 --rate 20000000 mk6-on.cs16 40000000
   ```

   Each file is 160 MB. If the C5 sees traffic and the stick doesn't decode, check
   Birria gain and clipping. A repeat at 40 MS/s can check for filter loss. For the
   40 MS/s conversion, double the `samples`, `step` and header sample-rate values.
4. Success is repeated CRC-valid transport blocks during TX, with the C5 or the known
   `acme` traffic as reference. `acme` carries test payloads. `ok=1` with `STOP not IEEE 1609`
   is a PHY pass. The parked test at UDOT 6301 can later check SPaT and time to first MAP.

### Decode a 20 MS/s capture

The Rust decoder takes packed 4-bit ITSQ. This bench conversion steps a 1.6 ms window
every 0.5 ms with common I/Q scaling per window. Run once per capture using different
output names. Keep the original CS16 and count repeated detections from overlapping windows
as duplicates. The conversion assumes 5915 MHz at exactly 20 MS/s. A strong outlier can
use up the quantizer range, so inspect the original I/Q if the C5 decodes and the stick doesn't.

```sh
python3 - mk6-on.cs16 mk6-on.itsq <<'PY'
import struct
import sys
from array import array
from itertools import count
from pathlib import Path

source, output = sys.argv[1:]
samples, step = 32_000, 10_000
size = Path(source).stat().st_size
if size < 4 * samples or size % 4:
    sys.exit('Expected complete CS16 IQ pairs and at least one 1.6 ms window')

header = bytearray(44)
header[:4] = b'ITSQ'
struct.pack_into('<HBBIiH', header, 20, 5915, 1, 0, 20_000_000, 0, samples)
with open(source, 'rb') as iq, open(output, 'xb') as out:
    window = iq.read(4 * samples)
    for seq in count():
        if len(window) < 4 * samples:
            break
        values = array('h', window)
        if sys.byteorder == 'big':
            values.byteswap()
        gain = min(7 / max(1, max(values)), 8 / max(1, -min(values)))
        nibble = bytes(round(value * gain) & 15 for value in values)
        struct.pack_into('<II', header, 8, seq, seq * 500)
        out.write(header)
        out.write(bytes(i << 4 | q for i, q in zip(nibble[::2], nibble[1::2])))
        window = window[4 * step:] + iq.read(4 * step)
PY
```

From the v2x repo root, pass the absolute path to the converted file:

```sh
cargo run --release --manifest-path cv2x-rs/Cargo.toml --example sci_diag -- /path/to/mk6-on.itsq > mk6-on.csv
```

Check `sci` (SCI CRC), `mcs` (observed modulation and coding) and `ok` (transport-block
CRC). Run the same diagnostic against `issue-bundle/mk6-controlled/usb_acme_20B_mcs0_10s.bin`
for an offline control. The local saved fixture produced 10 SCI and 10 CRC-valid transport
blocks from 10 records.

Conversion check on this Mac recovered `SPAT 6512` with a valid transport-block CRC after
expanding a saved 20 MS/s C5 window to CS16 and converting it back. The 5915 MHz BirriaSDR
desk capture converted to 397 windows with zero SCI or transport blocks. It was taken
without a known transmitter.

## Earlier counter experiment

`esp32-capture/mt7921-counters.py --channel 5915` passes MHz to a driver argument that
expects a one-byte channel number. The three named register fields came from MT7925
research. `/tmp/counters.csv` and `/tmp/counters2.csv` each have 28 samples without RF
settings or a reference signal in the log. Treat their changing readings as unlabeled
until the same-chip mapping and unit are confirmed against an independent RF source.
Revisit triggering after a successful raw-I/Q decode.

## On this chip

- `luigifcruz/BirriaSDR` — MIT with retained BSD-3-Clause-Clear components. No vendor firmware, own 1,632-byte NDS32 program
  (`firmware/iq_stream.S`) loaded through the boot ROM. libusb, SoapySDR `driver=birria`.
  10/20/40/80 MSps, 4500–6615 MHz, 14-bit cs16. Cleanest base.
- `MtkWifiRev/Mtk79ICAP` — licence "Other" (read `LICENSE` before borrowing). Patched
  MediaTek `WIFI_RAM_CODE_MT7961_1.bin` + 7 mt76 kernel modules; `/dev/mt7921_iq_*`,
  SoapySDR `driver=mt7921`. `iq_dense=1` for continuous 80 MSps. Alternate raw-I/Q source for Linux.
- `Network-Weather/mt76-usb-macos` — userspace libusb driver, no kext. Not an SDR source,
  but the firmware recon: `docs/NDS32_RECON.md` (ISA is Andes NDS32, earlier Xtensa claim
  retracted), `docs/FIRMWARE_RECON.md` (region map; nothing on MT7921 is encrypted),
  `docs/FIRMWARE_FIELD_MAPS.md`, `docs/STATION_TESTMODE.md` (ICAP opmode via station CE 0x01).
  `docs/SUBCHANNEL_MEASUREMENTS.md` maps the offsets used in the counter experiment on MT7925.
- `derv82/wifit3` — `src/wifit3/chips/mt7921au/MT7921AU.md`, chip notes.

## Same ICAP idea, other silicon

- `alphafox02/openwrt-one-sdr` — MT7981 (mt7915) ICAP to VITA 49 over UDP, kernel patch, ISC.
  Only project shipping an on-chip gate (`iq_udp` bounded kernel worker, experimental BSS
  gate). Closest prior art.
- `djObsidian/wifi-sdr` — index of WiFi ICs with raw IQ, not MT7921-specific.

## Not SDR

- `astsam/mt7921`, `pkhairkh/mt7921u` — driver backports.

An on-chip gate would need an NDS32 assembler. The BirriaSDR host build uses the embedded
firmware image.
