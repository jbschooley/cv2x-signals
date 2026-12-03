# C-V2X sidelink decoder for V2X2MAP ESP32 captures

Decodes LTE-V2X (3GPP Rel-14, transmission mode 3/4) PSCCH and PSSCH from the ESP32-C5's
`ITSQ` capture records, written from the specs in `specs/` (TS 36.211/212/213 v14.4.0).

## Files

| file | what |
|---|---|
| `itsq.py` | load `ITSQ` records (USB or BLE `raw.bin`) |
| `lte.py` | Gold sequence, CRC16/24A/24B, tail-biting conv code + rate matching, channel interleaver, DMRS sequences, group hopping, QPSK/16QAM LLRs. `python lte.py` runs self-tests |
| `turbo.py` | SL-SCH: TBS (`tbs_table.json`), segmentation, turbo encode/decode (QPP table `qpp_table.json`), turbo rate matching. `python turbo.py` runs self-tests |
| `rx.py` | receiver: resample, timing, CFO, FFT grid, PSCCH search/decode, SCI format 1 parsing, PSSCH decode |
| `run_sci.py raw.bin [n]` | SCI decode per capture |
| `run_pssch.py raw.bin [n] [tb.csv]` | SCI + transport block decode; optional CSV of decoded TBs (seq, uptime_us, n_ID^X, TBS, hex) |
| `test_rx.py` | regression on real MK6 captures (SCI + TB must pass) |
| `out/` | results of runs on the captures |

## Capture format findings

- Samples: one byte each, signed 4-bit I (high nibble) / Q (low nibble).
- Sample rate 20 MHz / decimation (header byte 22); header i32 @28 is the capture center offset
  from 5915 MHz in Hz (78.125 kHz steps). Each capture is ~1 ms (one subframe), usually not
  aligned to the subframe start.

## Receiver details that mattered

- **Symbol index ambiguity:** CP correlation finds symbol boundaries but not which symbol is which;
  all 27 whole-symbol alignments are tried. DMRS on symbols 2,5,8,11 are 3 apart, so shifts of 3
  also correlate; the CRC picks the right one.
- **SC-FDMA half-subcarrier shift** restarts at every symbol's CP end (36.211 5.6): applying it as
  one continuous mix leaves a per-symbol phase that must be undone (`grid *= exp(j*pi*a/N)`).
- **Residual CFO** is estimated from the DMRS phase step, which is only known modulo 120° per
  symbol (DMRS 3 symbols apart); the 3 aliases are tried.
- **PSSCH DMRS score** must use differential correlation over subcarriers (timing slope).
- US preconfig seen on both MK6 and UDOT RSUs: **10 sub-channels × 10 PRBs**, PSCCH adjacent at the
  lowest 2 PRBs of the sub-channel, PSSCH = largest 2^a·3^b·5^c ≤ 10·L − 2 PRBs.
- Group hopping for PSSCH uses ns = 4·n_ssf + m (absolute), confirmed by DMRS correlation.

## Results

See the summary at the end of the session report; numbers are reproduced by the `run_*.py` scripts.

## Step 4: transport block → J2735 (`l2.py`, `run_l2.py`)

`python fetch_asn1.sh` once (ETSI DSRC/CDD ASN.1, BSD-3-Clause, kept out of git), then
`python run_l2.py` parses every `out/tb_*.csv` into `out/msgs_*.jsonl`. `python l2.py` runs the
self-tests.

Layers as found on UDOT RSUs (each checked against the spec, lengths validated):

| Layer | Bytes on the air | Notes |
|---|---|---|
| MAC (36.321 6.1.6) | `30` SRC(3) `aaaaaa` | V=3, DST `aaaaaa` on every RSU TB |
| MAC subheaders | `23 81 5c` `1f` | LCID 3, F=1, 15-bit L; then padding (LCID 31) |
| RLC UM (36.322) | 1 byte | FI=0, E=0, 5-bit SN |
| PDCP SLRB (36.323 6.2.10) | `60 0000 0000` | SDU type 011 non-IP, no ciphering |
| non-IP type (24.386 7.1) | `01` | V2X message family 1 = IEEE 1609 |
| WSMP (1609.3) | `03 00 8002 814f` | v3, TPID 0, PSID p-encoded 0x8002 (= 0x82), 2-byte length |
| 1609.2 (COER) | `03 81 00 40 03 80 81e7` | signedData → unsecuredData; signature not verified |
| J2735 MessageFrame (UPER) | messageId 19/18 | SPAT/MapData decoded with the ETSI DSRC modules |

PSID 0x8007 (0x87) messages are 1609.3 WAVE Service Advertisements (17 bytes, advertising PSID
0x8002); they are labelled `WSA` and not decoded further.
