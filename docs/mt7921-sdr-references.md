# MT7921 / MT7961 SDR and firmware references

## Burst peak-picking, Phase 2 decoder fixes, and paired drives, 2026-12-09

After `f4150b9` (13-symbol CP burst peak-picking in [screener.rs](../cv2x-rs/src/screener.rs))
and `1e361f3` (direct `iq_cs16` without 4-bit clipping, multi-SCI search per
1 ms subframe in [phy.rs](../cv2x-rs/src/phy.rs), HARQ soft-combining in
[drive_compact.rs](../cv2x-rs/examples/drive_compact.rs), and stateful RLC UM
5-bit SN split-message reassembly + multi-SDU unwrap in [l2.rs](../cv2x-rs/src/l2.rs)
and [jni](../cv2x-rs/jni/src/lib.rs)):

- **Live single-core throughput (`03-lna5-d2.cs16`, 10.00 s at 40 MS/s, `--gain 5,8,2`):**
  - Phase 1 (4-bit nibble, single-SCI): `352` bursts, `282` SCI, `169` TBs (`141` SPaT) in `9,735 ms` (1 worker) / `2,347 ms` (4 workers); `archive` shrank to `86 MiB`.
  - Phase 2 (direct `cs16`, multi-SCI, HARQ, RLC): `352` bursts, `289` SCI, **`184` TBs** (`7` HARQ, `1` RLC reassembly; **`149` SPaT** = `147` at `6436`, `2` at `6461`) in **`8,943 ms`** (1 worker, `1.12×` real time) / **`2,379 ms`** (4 workers, `4.20×` real time).
- **Archive footprint on road drives:** Running the 13-symbol burst screener live saved **`2.19 GiB`** (`9,184` bursts across `15m22s`, `0` host ring overruns, `ring_peak_mb=3.2–4.8/256`) vs **`60.53 GiB`** (`253,871` windows across ~`20m` under the earlier 5-symbol 0.5 ms-stepped archiver).

| Paired road drive (`5915 MHz`, `40 MS/s`, `--gain 5,8,2`) | C5 TBs (`V2XRX`, `HARQ=1`) | Stick TBs (`direct + HARQ`) | C5 SPaT / MAP | Stick SPaT / MAP | Stick RLC reasm / Multi-SCI | Intersections C5 / Stick (SPaT · MAP) |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| [Drive 1](../esp32-capture/captures/paired-drive-40-lna5d2-20261210T020134Z.ByyidE/) (~20m, `replay --dedup` `42,099/253,871`) | `3,916` | **`9,737`** (`9,202 + 535`) | `3,299 / 186` | **`7,547 / 473`** (`2.29× / 2.54×`) | `38 / 64` | `17 / 16` · `16 / 13` |
| [Drive 2](../esp32-capture/captures/paired-drive-40-lna5d2-bursts-20261210T024932Z.N1iC7U/) (15m22s live burst screener, `9,184` bursts) | `1,192` | **`3,383`** (`3,310 + 73`) | `887 / 50` | **`2,589 / 107`** (`2.92× / 2.14×`) | `14 / 2` | `15 / 12` · `12 / 6` |

- **What each fix unlocked in road data:** Across both drives, HARQ soft-combining recovered **`608` extra transport blocks** (`535` + `73`), multi-SCI search caught **`66` additional overlapping transmissions**, and stateful RLC reassembly unlocked **`52` split PDCP SDUs** including segmented intersection MAPs (`6328`, `6461`) that were previously dropped.
- **Remaining gap vs C5:** Peak road volume now beats the rate-limited C5 `2.3–2.9×` on SPaT and `2.1–2.5×` on MAP (`003` decoded `83.7%` and `004` `77.1%` of detected SCIs in Drive 2), while weak/shadowed intersections (`6436` in Drive 1: `194` vs `338` SPaT, `0` vs `2` MAP; `6301`/`6155` at the start of Drive 2 during `001–002`: `1` vs `92` SPaT) confirm that chassis/orientation shielding and front-end SNR still govern fringe coverage.

## Manual LNA 5 gain sweep, 2026-12-09

Five consecutive 10-second stick segments at 5915 MHz and 40 MS/s, paired with
continuous C5 `V2XRX` capture in a fixed position (`1,006` C5 records). All
five stick segments completed with `stream=success` and zero overruns (`8.00 GB`
total). Clock fits aligned 20–35 anchors per segment (4.26–4.42 ppm, max residual
1.0–13.1 µs).

| Segment (setting) | Stick SPaT / MAP, raw scan | Aligned C5 SPaT / MAP | Matching SCI | Exact stick payloads (raw / replay) | Median pilot (stick / C5) | Clean-symbol SNR (stick / C5, dB) | Clean RMS / peak | `36x` jumps (/s) | Zero-blankings (/s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `01-default` (`default`) | 72 / 0 | 42 / 0 | 39 | 9 / 12 | 0.669 / 0.940 | 6.8 / 15.3 | 200.5 / 8,188 | 2,705.2 | 1,942.7 |
| `02-lna5-d0` (`5,8,0`) | 124 / 0 | 33 / 0 | 32 | 8 / 8 | 0.698 / 0.942 | 5.5 / 15.3 | 35.3 / 248 | 0.0 | 217.2 |
| `03-lna5-d2` (`5,8,2`) | 139 / 0 | 41 / 1 | 42 | 19 / 22 | 0.766 / 0.951 | 7.7 / 16.1 | 45.8 / 332 | 0.0 | 52.9 |
| `04-lna5-d12` (`5,8,12`) | 105 / 0 | 37 / 0 | 37 | 10 / 10 | 0.687 / 0.946 | 6.2 / 15.1 | 152.7 / 1,048 | 0.0 | 10,971.9 |
| `05-default` (`default`) | 37 / 1 | 43 / 0 | 43 | 5 / 9 | 0.620 / 0.917 | 5.1 / 14.6 | 211.8 / 8,188 | 2,268.4 | 1,701.9 |

Manual `5,8,2` (`LNA=5`, `LPF=8`, `digital=2`) outperformed both `default`
controls and the other `LNA=5` codes:

- **Default mode suffers hardware AGC false-triggers:** Even at a quiet desk
  (`cold-5915.cs16`), `default` mode triggers `573/s` gain jumps (1,300–11,250/s
  on air, `2,268–2,705/s` here) where sample steps jump 9× (`gcd` 4 → 36) and
  RMS jumps ~5.5× (+15 dB) for 23.0, 81.0, or 153.0 µs before muting to 49
  consecutive `(0,0)` samples (1.23 µs) with a DC recovery transient. That
  transient corrupts 16-QAM equalization and inflates 4-bit window packing.
- **High digital codes re-trigger 49-sample zero-blankings:** Manual `LNA=5`
  eliminated all `36x` jumps (`0.0/s`), and in 1-second probes (`5,8,0..3` vs.
  `5,8,4..12`, `5,6,8`, `5,4,8`) digital gain stepped at +1 dB/code with zero
  sample railing, **but** codes with `digital >= 4` triggered 1,260–10,972/s
  49-sample `(0,0)` blankings (`10,971.9/s` in `04-lna5-d12`), dragging `5,8,12`
  down to `10/37` matched payloads.
- **`5,8,2` is the current best gain setting:** It eliminated `36x` jumps (`0.0/s`),
  kept zero-blankings low (`52.9/s`), and matched **22 of 27** aligned C5
  payloads at 6436 (`81.5%`, pilot `0.827` vs. `0.794` / `0.713` in `default`)
  plus the only raw-scan `6461` decode (`SPAT:6461`, `139` raw SPaT total vs.
  `72` and `37` in `default`). A paired 6.9–14.9 dB SNR gap to the C5 remains
  (with `+2.0 to +4.2 dB` clean-symbol SNR at `6461` vs. `14.6–17.8 dB` on C5),
  pointing next to physical placement/USB-3 extension co-location off the laptop
  chassis. [LNA 5 sweep comparison CSV](../esp32-capture/captures/paired-lna5-sweep-20261210T014923Z.jwztz1o4/lna5-sweep-comparison.csv)

## Host queue overrun fix (`mt7921_rx`)

All 22 USB overruns across the earlier 20/40 MS/s drives and confirmed
orientation check exited with `firmware state=0; stage=7` (zero device-side
`firmware state=9` SRAM overruns). BirriaSDR's `usb_stream.c` buffers `512 × 64 KiB`
(`32 MiB`, only 200 ms at 160 MB/s), and `birria_rx` writes via synchronous
buffered `fwrite()` inside the sample callback thread without `F_NOCACHE`, so
any macOS APFS flush or pipe stall over 200 ms overflows the host USB queue.

[mt7921_rx.c](../esp32-capture/mt7921_rx.c) decouples `birriasdr_read_async()`
callbacks (`65,536` complex samples/callback) from disk/pipe writes using a
pre-faulted ring buffer (default `256 MiB`, `1.6 s` at 160 MB/s) and a dedicated
writer thread with `F_NOCACHE` on regular files, `SIGPIPE` ignored so
`birriasdr_close()` always restores analog gain overrides before reset, plus
`--gain default|LNA,LPF,DIG`, `--buffer-mb`, and `--recover`.
[record-stick.py](../esp32-capture/record-stick.py) and
[record-compact](../esp32-capture/record-compact) forward extra flags and
`MT7921_GAIN` / `MT7921_RECOVER=1` to the recorder.

```sh
cc -O2 -Wall -Wextra -Werror -pthread \
  -I"$birria_src/include" esp32-capture/mt7921_rx.c \
  -L"$birria_src/build" -Wl,-rpath,"$birria_src/build" -lbirriasdr \
  -o "$birria_src/build/mt7921_rx"
```

Verified at 5915 MHz, 40 MS/s, `--gain 5,8,2`:

- **60 s raw capture (9.60 GB):** `2,400,000,000` complex samples, `stream=success`,
  `firmware state=3`, `stage=8`, `reset=success`, `ring_peak_mb=21.0/256`, `ring_overrun=0`.
- **20 s live compact pipe (`record-compact`):** `785,324,032` complex samples,
  `stream=success`, `ring_peak_mb=0.8/256`, `ring_overrun=0`, `4,693` of
  `39,264` windows retained (`1.20 GB`), replaying `587` SPaT rows including both
  `6436` and `6461`.

## Confirmed orientation repeat, 2026-12-09

Jacob confirmed each position before recording. The stick used 5915 MHz,
40 MS/s and default gain. The C5 stayed in place. The original final turned
segment stopped at 2.50 seconds with a USB overrun. The full 15-second retry
used the confirmed turned position and a fresh C5 session. Use the three
full 15-second samples for the comparison.

| Confirmed position | Stick SPaT / MAP at 6436 | Exact matches to C5 SPaT at 6436 | Median stick / C5 payload pilot score at 6436 |
| --- | ---: | ---: | ---: |
| Turned | 92 / 23 | 26 / 41 | 0.938 / 0.929 |
| Unturned | 60 / 1 | 9 / 35 | 0.749 / 0.931 |
| Turned again, retry | 90 / 11 | 9 / 14 | 0.913 / 0.924 |

At 6436 the stick matched about 64% of aligned C5 payloads in each turned
sample and 26% unturned. The C5 pilot score was similar across positions.
The stick pilot score dropped unturned and returned near the C5 score
after turning back. All stick SPaT and MAP came from 6436. At 6461 the
stick matched SCI for 5 of 6, 5 of 17 and 15 of 18 aligned C5 transmissions
in order, with zero exact payloads in each position. Turning the laptop
improves reception from 6436 at this location. The experiment leaves
antenna orientation, laptop shielding and local reflections as possible
mechanisms. Use the turned position for reception from 6436 at this spot.
[Initial comparison](../esp32-capture/captures/paired-confirmed-orientation-20261210T013323Z.ngamwdiw/orientation-comparison.csv)
· [Full turned retry](../esp32-capture/captures/paired-confirmed-orientation-20261210T013323Z.ngamwdiw/returned-retry/orientation-comparison.csv)

## Laptop orientation check, 2026-12-09

Three 15-second stick samples at 5915 MHz, 40 MS/s and default gain.
The logger recorded movement cues. Afterward Jacob recalled that the laptop
was likely already turned during the first sample and unturned during both
later samples. Use that recollection for the physical orientation and the
segment timestamps for the capture order. The C5 listened continuously and
exported 1,597 records. All three stick segments completed without overruns
(7.20 GB total).

| Segment and recalled orientation | Stick SPaT / MAP | C5 SPaT in window | Exact stick payloads among aligned C5 packets |
| --- | ---: | ---: | ---: |
| First, likely turned | 118 / 17 | 16 | 3 / 16 |
| Second, likely unturned | 0 / 0 | 26 | Alignment unverified |
| Third, likely unturned | 6 / 0 | 18 | 0 / 18 |

All stick messages were from 6436. In the first segment, the stick matched
SCI for six of eight C5 SPaT from 6461. It decoded no payloads from that site
in any phase. The second segment had only one candidate clock anchor. A replay
using the clock drift from the baseline recovered no payloads and produced
no additional alignment anchors. Its C5 count in the table uses host
timestamps. The strong first segment and weak later segments are consistent
with an orientation effect at 6436. The test lacks a confirmed return to the
first position.
[Orientation capture and decoder outputs](../esp32-capture/captures/paired-orientation-20261210T011631Z.dbg1xyha/)

### Confirmed orientation repeat

1. Wait for Jacob's start signal. Use 5915 MHz, 40 MS/s and default gain on
   the stick. Keep the C5 in one position with continuous `V2XRX` capture.
2. Use the position from the strong first sample as `turned`. Confirm it
   with Jacob before starting the first 15-second stick sample.
3. Capture `unturned`, then `turned` again for 15 seconds each. Wait for
   Jacob to confirm each move is complete before opening the next stick
   segment. Record the confirmed position and the actual capture start time.
   Keep the stick plugged in, and move the laptop between segments.
4. Compare C5-aligned payload matches and pilot scores by site, along with the
   raw scan SPaT and MAP counts. Look for the recovery at 6436 to repeat in
   both turned samples. Check 6461 separately.

## Live sample-rate comparison, 2026-12-09

Alternated 20, 40, 20 and 40 MS/s in four 8-second raw captures at 5915 MHz
and default gain. All stick segments completed without overruns (3.84 GB total).
The C5 listened continuously and stopped with 529 records. Compare decoded
physical transmissions after removing duplicate overlapping decoder windows.

| Stick sample rate | Stick SPaT / MAP, raw scan | Aligned C5 SPaT / MAP | Matching SCI | Exact stick payloads after replay |
| --- | ---: | ---: | ---: | ---: |
| 20 MS/s, first | 7 / 0 | 20 / 0 | 16 | 0 |
| 40 MS/s, first | 17 / 0 | 27 / 0 | 26 | 5 |
| 20 MS/s, second | 2 / 0 | 30 / 0 | 23 | 0 |
| 40 MS/s, second | 13 / 0 | 22 / 0 | 21 | 1 |

At 20 MS/s the stick decoded nine SPaT in the raw scan and matched zero of
50 aligned C5 payloads. At 40 MS/s it decoded 30 SPaT in the raw scan and
matched six of 49 aligned C5 payloads after replay. All stick SPaT were from
6436. At 6461, the stick matched SCI for 11 of 12 C5 SPaT at 20 MS/s and
15 of 16 at 40 MS/s, with zero matched payloads at either rate. No MAP was
observed in the compared windows. On the matched SCI bursts, median stick
payload pilot agreement at 6436 rose from 0.581 to 0.714 at 40 MS/s. At
6461 it rose from 0.391 to 0.462. The C5 scored higher on all 86 matched
SCI bursts. Keep 40 MS/s at default gain for field captures. The two
hardware rates use different receive filters, so this result does not
isolate sampling rate from filter behavior.
[Per-burst sample-rate comparison](../esp32-capture/captures/paired-rate-20261210T010844Z.rnfyn28f/rate-sweep-comparison.csv)

## Fixed-position gain sweep, 2026-12-09

Alternated default gain and the manual preset (LNA 4, LPF 8, digital 0) at
5915 MHz and 40 MS/s. All four 12-second raw stick segments completed without
overruns (7.68 GB total). The C5 recorded continuously and stopped with 786
records. Independent clock fits for the stick segments used 48, 11, seven and
seven anchors, with maximum residuals below 1.4 µs.

| Segment | Stick SPaT / MAP, raw scan | Aligned C5 SPaT / MAP | Matching SCI | Exact stick payloads after replay | Median stick pilot score |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default 1 | 97 / 0 | 54 / 2 | 51 | 22 | 0.772 |
| LNA 4 1 | 0 / 0 | 41 / 0 | 33 | 0 | 0.462 |
| Default 2 | 1 / 0 | 32 / 0 | 29 | 0 | 0.491 |
| LNA 4 2 | 0 / 0 | 38 / 0 | 31 | 0 | 0.421 |

Counts are physical transmissions with overlapping decoder windows deduplicated.
The raw stick scan can hear packets absent from the C5 export. Matching SCI and
exact payload counts use only the aligned C5 set. The C5 had the cleaner payload
pilots on all 144 matched SCI bursts. Median pilot score on those bursts was
0.936 for the C5 and 0.685 for the stick at default, and 0.935 and 0.441 with
the stick at LNA 4. All 98 stick SPaT were from 6436. Neither stick setting
decoded a MAP or any SPaT from 6461.

The manual preset recovered zero of 79 aligned payloads. Default recovered
22 of 88, all during the first segment. Median raw stick RMS across aligned
subframes was 332 counts at default and 29 at LNA 4, with no output-rail samples
in either mode. Default's second segment had higher RMS but worse pilot
agreement than its first. Keep default gain for field recordings. The
variation between the default runs leaves the size of the gain effect and the
cause of the quality swing unmeasured. A stable bench source would let us test
one gain code or input level at a time.
[Gain sweep captures and per-burst CSV](../esp32-capture/captures/paired-gain-sweep-20261210T005738Z.ump2ai37/gain-sweep-comparison.csv)

### Offline sample-rate and timing checks

Upsampled the 167 aligned C5 recordings to 40 MS/s and sent them through the
same floating-point decoder path used for stick I/Q. All 167 retained their
exact payloads. On the stick's matching raw windows, FIR resampling to 30.72
or 20 MS/s yielded 21 exact C5 payloads in each mode. Searching nearby FFT
timings on the 40 MS/s input got back to 22, all already found in the prior
gain-sweep replay. These controls point away from the nominal input rate,
resampler and tested timing shifts as the primary causes of the gap.

For the next live comparison, alternate actual 20 and 40 MS/s acquisitions
at 5915 MHz and default gain while the C5 listens continuously. Keep the
position and orientation fixed. Compare matched-packet pilot quality, SCI and
exact payloads by intersection. BirriaSDR changes its analog and digital
filter settings with sample rate, so this hardware comparison tests a
different receive path than offline downsampling. Test stick placement or
orientation separately, with the sample rate held fixed.
[Replay CSVs](../esp32-capture/captures/paired-gain-sweep-20261210T005738Z.ump2ai37/channel-replay/)
· [BirriaSDR filter profiles](https://github.com/luigifcruz/BirriaSDR/blob/3b227724d7a8ea9f447248b45ce8c586f818ed5f/docs/mt7921.md#filtering)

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
