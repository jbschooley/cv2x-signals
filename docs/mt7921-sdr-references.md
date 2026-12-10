# MT7921 / MT7961 SDR and firmware references

## Nearby reception check, 2026-12-09

The 12-second raw stick sample ran at 5915 MHz, 40 MS/s and default gain. Counts
below are decoded transmissions with overlapping decoder windows deduplicated.

| Intersection | C5 SPaT / MAP | Stick SPaT / MAP |
| --- | ---: | ---: |
| 6436, 2230 N / 550 W & N University Pkwy | 25 / 1 | 6 / 0 |
| 6461 | 14 / 0 | 0 / 0 |

Across 39 C5 SPaT and MAP transmissions aligned to the raw stick capture, the
stick recovered one exact payload, matching sidelink control information (SCI)
without the payload in 31, and neither in seven. At 6461 it matched SCI for 10
of 14 transmissions. Targeted replay using the C5 burst timing added no exact
payloads. The largest observed loss was after the stick detected the control
information.

### Payload reference-signal comparison

Compare the PSSCH pilot sequence from the C5's successful decode against both
receivers at their own SCI timing. The score averages normalized adjacent-tone
correlation after removing the known pilot sequence. Scores nearer one indicate
cleaner pilot agreement. This is a unitless measure of the demodulated pilots,
with no conversion to SNR. The stick gets its best score over the tested
window starts and I/Q decode paths.

| Intersection | Bursts with matching SCI | Median C5 score | Median stick score |
| --- | ---: | ---: | ---: |
| 6436 | 22 | 0.946 | 0.577 |
| 6461 | 10 | 0.944 | 0.430 |
| Total | 32 | 0.944 | 0.468 |

The C5 scored higher on all 32 paired bursts. Forcing the stick replay to use
the C5's successful pilot sequence, scrambling subframe and redundancy version
recovered the same one exact payload. The 39 aligned stick subframes likewise
had zero samples at either 14-bit output rail. This points to weaker or more
distorted payload I/Q upstream of the transport decoder. It leaves the antenna,
RF front end, and timing or resampling path as possible causes. For the next
test, hold position and receiver placement fixed, change only the stick gain,
and compare these paired pilot scores and exact-payload counts. A clean bench
reference with the Cohda can test the stick path across input levels.
[Nearby sample and decoder outputs](../esp32-capture/captures/nearby-listen-20261210T004245Z.W1pJvH/)

## Moving gain comparison, 2026-12-09

Both runs used 5915 MHz and 40 MS/s with the internal-antenna stick. The default-gain
run captured 14 min 16 s across 12 segments. The run at manual LNA 4, LPF 8 and digital
gain 0 captured 3 min 14 s across two segments. Both used C5 `V2XRX` as the reference.
Counts use distinct signed generation times to remove retransmitted copies.

| Stick gain | Stick SPaT / MAP | C5 SPaT / MAP |
| --- | ---: | ---: |
| Default | 1,344 / 67 | 1,768 / 101 |
| Manual LNA 4 | 262 / 50 | 473 / 68 |

The only sites with C5 decodes in both runs were 6322 and 6324. The stick's SPaT at
6322 went from 105 to 0 as the C5 went from 194 to 3. At 6324 the stick went from 1
to 21 while the C5 went from 8 to 65. The stick decoded no MAP at either shared site
with LNA 4. The shorter LNA 4 pass had over three times the MAP rate per minute for
both receivers. These moving passes do not isolate the effect of the gain change.
[Gain comparison by site](../esp32-capture/captures/paired-drive-40-lna4-20261209T232222Z.yPAto2/gain-comparison.csv)

## Repeat of the first route, 40 MS/s, 2026-12-09

The stick saved 5 min 58 s of I/Q (57.35 GB) across seven segments. Six overruns triggered
restarts and the final segment closed cleanly. The C5 saved 4,680 `V2XRX` records.

| Intersection | MT7921 SPaT / MAP | C5 SPaT / MAP |
| --- | ---: | ---: |
| 6155 | 446 / 16 | 138 / 14 |
| 6213 | 235 / 26 | 281 / 7 |
| 6395 | 199 / 2 | 182 / 10 |

The 40 MS/s scan yielded 44 MAPs at the three sites. The earlier 20 MS/s pass yielded
one at those sites. The C5 yielded 31 MAPs on the repeat and 24 on the original pass.
The passes establish a gain in observed yield and leave the effect of sample rate alone
unmeasured. Clock-aligned replay of all 31 C5 MAPs matched eight exact packets on the
stick, including three beyond the original scan. [Capture and decode files](../esp32-capture/captures/paired-drive-40-repeat-20261209T202559Z.e3Q2HD/)

### Estimated transmitter coverage

UDOT's nominal rate is 10 SPaT and one MAP per second. The captured IEEE 1609.2
generation timestamps generally follow that cadence or multiples of it. Count each
intersection, message type and generation time once per receiver to collapse PHY repeats.
The three added MAPs from the targeted repeat-drive replay have distinct generation times
and are included in the stick's MAP column below. [UDOT broadcast cadence](https://transportationtechnology.utah.gov/wp-content/uploads/2023/08/Utah-Connected-Webinar-Series-Webinar-3-Questions.pdf#page=4)

Estimate contact time from the first through last distinct message in each stretch heard by
either receiver. Split a stretch when both receivers go more than 10 s without a decode
from that intersection. This heuristic uses reception timestamps, with no position log or
transmitter count to establish the actual time in range. Contacts at different sites can
overlap in wall-clock time. The linked CSVs also give first-to-last estimates that retain
the long gaps.

| Repeat-drive intersection | Contact time | Estimated sent SPaT / MAP | Stick distinct SPaT / MAP | C5 distinct SPaT / MAP | Either receiver SPaT / MAP |
| --- | ---: | ---: | ---: | ---: | ---: |
| 6155 | 74 s | 740 / 74 | 261 / 13 | 137 / 14 | 322 / 20 |
| 6213 | 123 s | 1,227 / 123 | 176 / 20 | 281 / 7 | 383 / 23 |
| 6395 | 93 s | 934 / 93 | 199 / 2 | 182 / 10 | 338 / 12 |
| Total | 290 s summed across sites | 2,901 / 290 | 636 / 35 | 600 / 31 | 1,043 / 55 |

Under the same method the first 20 MS/s drive covered about 135 s summed across sites, for
an estimated 1,348 SPaT and 134 MAP. The stick received 238 distinct SPaT and one MAP
(18% and under 1%). On the repeat at 40 MS/s it received about 22% and 12%, respectively.
The C5 received 270 SPaT and 24 MAP on the first pass, then 600 SPaT and 31 MAP on the
repeat. Including all time between first and last contact lowers the stick's repeat
estimates to about 13% SPaT and 7% MAP. [20 MS/s coverage CSV](../esp32-capture/captures/paired-drive-20261209T184804Z.luPCWv/transmit-coverage.csv) · [40 MS/s coverage CSV](../esp32-capture/captures/paired-drive-40-repeat-20261209T202559Z.e3Q2HD/transmit-coverage.csv)

### Where the repeat drive lost packets

Replay of the 40 MS/s I/Q used the C5's timing and resource block to look directly for
575 SPaT and 31 MAP transport blocks. The other 26 C5 SPaT lacked a usable alignment
or a complete stick window for this comparison. Counts here are physical transport blocks.

| C5 reference | Stick payload matched | Matching SCI only | Neither matched |
| --- | ---: | ---: | ---: |
| SPaT (575) | 179 | 303 | 93 |
| MAP (31) | 8 | 20 | 3 |

The original stick scan matched 162 of these SPaT and five MAP. Replay bypassed screening,
tested several window starts and tried native sample precision and C5-guided SCI search.
It added 17 SPaT and three MAP matches. Only two extra SPaT were recovered by bypassing
screening on the original window grid with identical packing. Filtering the 40 MS/s MAP
windows to 20 MS/s offline recovered the same eight payloads. The largest measured loss
was PSSCH payload decoding after recognizing the control message. This comparison does
not separate RF impairments from receiver equalization or decoding limits. The six restarts
and acquisition overhead account for about 10 s without samples in the 368 s run.

## Paired drive, 40 MS/s, 2026-12-09

Two queue overruns triggered fresh recording segments. The third segment stopped cleanly.
The three files contain 8 min 38 s of I/Q (82.9 GB). The first two segments yielded no
usable transport blocks. The third yielded 7 SPaT from 7004 after removing overlapping
duplicates, plus one PSID 0x8007 block. The C5 decoded 24 SPaT from 7004. Neither receiver
decoded a MAP on this drive, so it does not resolve the MAP bandwidth question.
[Captures and decoder output](../esp32-capture/captures/paired-drive-40-20261209T195557Z.svvK5x/)

## Reducing recording size

At 40 MS/s the recorder writes 160 MB/s of CS16. On the 57.35 GB repeat-route capture,
the existing offline cyclic-prefix screen selected 48,148 of 716,915 overlapping windows.
Saving those 1.6 ms windows individually would have taken 12.3 GB before merging overlaps.
On the 12-second nearby sample, the host archive retained 2,188 of 23,997
windows and used 0.56 GB instead of 1.92 GB, a 71% reduction. Replay reproduced
all 140 decoder rows, including the SPaT decodes. The `.windows.csv` sidecar
retains original sample positions and flags gaps through discontinuous sample
offsets. Keep short raw control captures to assess packets the screen discards.

The compact pipe passed offline end-of-input and clean-stop checks. Its first
live trial should verify that 40 MS/s streaming completes without overruns.
Build the Rust example from the repository root. Apply the stdout patch to a
checkout of the [pinned BirriaSDR revision](#initial-hardware-checks-2026-12-09)
and build `birria_rx` there. Set `birria_src` to the checkout's absolute path.
The patch adds `-` for binary output on stdout.

```sh
cargo build --manifest-path cv2x-rs/Cargo.toml --release --example drive_compact
git -C "$birria_src" apply "$PWD/esp32-capture/birria-rx-stdout.patch"
cmake -S "$birria_src" -B "$birria_src/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF -DBIRRIASDR_SOAPY=OFF
cmake --build "$birria_src/build" --target birria_rx -j "$(getconf _NPROCESSORS_ONLN)"
```

Use the same C5 capture and stop procedure with a fresh stick run directory
in `$run`. Replay each segment after stopping the recorder. Keep the
`.windows.csv` sidecar with its matching segment and check the segment log for
the original duration. Compact file size reflects the retained windows.

```sh
BIRRIA_RX_PIPE="$birria_src/build/birria_rx" python3 -u esp32-capture/record-stick.py \
  "$PWD/esp32-capture/record-compact" "$run" 40000000
cv2x-rs/target/release/examples/drive_compact replay "$run/mt7921-001.cs16" 40000000 \
  "$(getconf _NPROCESSORS_ONLN)" > "$run/mt7921-001-decode.csv"
```

This saves laptop disk while retaining the 40 MS/s RF settings. It still transfers the
full stream over USB. To save USB bandwidth too, the MT7921 would need a firmware trigger
that identifies bursts early and sends only their I/Q windows. The current BirriaSDR RAM
program streams continuously by DMA. Its ICAP ring holds about 1.64 ms at 40 MS/s, so any
trigger has little time to preserve pre-burst samples. The current firmware can reduce
the rate to 20 MS/s, cutting disk use in half. The 20 MS/s and 40 MS/s drives also differed
in reception conditions and observed coverage. [BirriaSDR ICAP buffering](https://github.com/luigifcruz/BirriaSDR/blob/3b227724d7a8ea9f447248b45ce8c586f818ed5f/docs/mt7921.md#buffering-in-circular-sram)

## 40 MS/s drive procedure

Wait for Jacob's **start** before opening either receiver. Run the MT7921 at 5915 MHz,
40 MS/s, with the default gain. Record the C5 in `V2XRX` over USB as on the previous run.
Keep the same antennas and placement if possible. The stick writes about 160 MB/s
(9.6 GB/min). The 40 MS/s decoder path passed offline MAP and SPaT replay and decoded
live SPaT on the paired drive. The recorder restarted into separate files after overruns
and stopped cleanly on SIGTERM.

### Start and verify

From the repo root, check `ioreg -p IOUSB -w0` for the MediaTek stick and look for the
C5 with `ls /dev/cu.usbmodem*`. On the Dec 9 drive its port was `/dev/cu.usbmodem101`.
Keep any phone BLE session disconnected if it is holding the C5. Both USB recorders
required access outside the agent sandbox on this Mac. Start them in foreground
command sessions so they stay alive after the launch command yields. Detached
background commands were reaped during the first attempt.

Create the session directory once Jacob says start.

```sh
run=$(mktemp -d "$PWD/esp32-capture/captures/paired-drive-40-$(date -u +%Y%m%dT%H%M%SZ).XXXXXX")
printf '%s\n' "$run" > /private/tmp/v2x-active-40-drive
```

Start the stick from the repo root in its own foreground session.

```sh
run=$(cat /private/tmp/v2x-active-40-drive)
exec caffeinate -i python3 -u esp32-capture/record-stick.py \
  /private/tmp/v2x-birria.Mv8JWL/build/birria_rx "$run" 40000000
```

The recorder supervisor writes `birria.pid` and one `mt7921-NNN.cs16` and `.log` per
attempt. Each log records UTC start and end, sample rate, exit code and Birria continuity
status. An overrun ends that segment and triggers a restart in a fresh file. The gap
between segments is missing RF time. If the Birria build directory is gone, rebuild the
pinned revision using the instructions below and pass the new executable's path.

Start the C5 in a second foreground session using the serial port identified above.

```sh
run=$(cat /private/tmp/v2x-active-40-drive)
date -u '+%Y-%m-%dT%H:%M:%SZ' > "$run/c5-start-utc.txt"
printf '%s\n' "$$" > "$run/c5.pid"
exec python3 -u esp32-capture/capture.py --port /dev/cu.usbmodem101 \
  --espsoup --out "$run/c5" > "$run/c5.log" 2>&1
```

Before calling the run started, verify that a `mt7921-*.cs16` file is growing and that
the C5 is delivering 5915 MHz `ITSQ` records in `c5.log`. The C5 may need a few seconds
after the port opens. If Birria fails at stage 6 with zero samples, cold-unplug and
reconnect the stick before retrying.

### Stop, decode and compare

On Jacob's **stop**, verify the processes named by `birria.pid` and `c5.pid` still belong
to this run directory. Send `SIGTERM` to both PIDs from outside the sandbox. Wait for the
C5's `END V2XRX` and final record count, and inspect the last Birria segment log. Report
any early stop or restart. Calculate each stick segment's recorded duration as file
bytes divided by 160,000,000. Keep separate segment clocks when comparing against the C5.

Decode the C5 with every available core and process each raw stick segment
separately. The raw scanner from the earlier drives is in the local
[drive tools directory](../esp32-capture/captures/mt7921-drive-tools/).
On a fresh checkout, use `drive_compact archive` on each raw segment and then
`drive_compact replay` on the resulting compact file. Use a separate directory
for those files to keep the raw and compact inputs distinct.

```sh
run=$(cat /private/tmp/v2x-active-40-drive)
cores=$(getconf _NPROCESSORS_ONLN)
cv2x-rs/target/release/examples/audit "$run/c5" "$cores" > "$run/c5-audit.txt"
for iq in "$run"/mt7921-*.cs16; do
  [ "$(stat -f %z "$iq")" -ge 256000 ] || continue
  esp32-capture/captures/mt7921-drive-tools/drive_scan \
    "$iq" "$cores" 0 1000000 .20 40000000 > "${iq%.cs16}-decode.csv" \
    2> "${iq%.cs16}-decode.log"
done
```

`drive_scan` screens 1.6 ms windows on a 0.5 ms grid, then decodes candidates on all
workers. The same directory has `drive_scan.rs` if the binary needs rebuilding. It
uses the repo's `cv2x` crate and Rust's standard library. Exclude all-zero transport
blocks. Merge detections of the same payload within 0.8 ms inside a segment. Compare
SPaT and MAP counts by intersection, plus how many C5 MAP packets the stick also
decodes. Report the gate's effect if it skips a C5-confirmed burst, and compare only
overlapping capture intervals. Compare with the 20 MS/s drive at shared intersections.
Other sites serve as separate observations.

## First paired drive, 20 MS/s, 2026-12-09

The first drive proved live LTE-V2X reception on the MT7921. The stick saved 6 min 24 s
before a queue overrun ended recording about 95 s before the stop command. The C5 saved
9,681 complete `V2XRX` records. All three identified intersections were in the shared
recording interval.

| Intersection | MT7921 SPaT / MAP | C5 SPaT / MAP |
| --- | ---: | ---: |
| 6155 | 143 / 0 | 127 / 15 |
| 6213 | 126 / 1 | 124 / 8 |
| 6395 | 10 / 0 | 21 / 1 |

I-15 / 800 N remained unconfirmed. At the 24 C5 MAP times, the stick replay identified
9 matching SCI using known timing and PRB and recovered zero matching payloads. Replaying
the 272 C5 SPaT hits with full sample precision raised exact matches from 34 to 36. The
main follow-up is RF bandwidth and gain. [Raw capture and diagnostics](../esp32-capture/captures/paired-drive-20261209T184804Z.luPCWv/)

## Initial hardware checks, 2026-12-09

The MediaTek USB stick (`0e8d:7961`, 5 Gb/s USB link) streamed 4,000,000 complex samples
per run at 2437, 5815 and 5915 MHz, all at 20 MS/s with clean stream verification. Before
Jacob physically unplugged and reconnected it, the same runs failed the gain-baseline check
at stage 6 with zero samples. Start from a cold plug and leave the vendor Wi-Fi driver off.
The 5915 MHz desk capture confirmed the sample path before the first drive validated
over-the-air reception.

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
