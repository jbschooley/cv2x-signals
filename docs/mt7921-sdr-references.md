# MT7921 / MT7961 SDR and firmware references

Collected 2026-12-08 for the on-chip capture-trigger plan (see status.md). Not used by the
decoder; these are the projects to read before writing any chip code.

## On this chip

- `luigifcruz/BirriaSDR` — MIT. No vendor firmware; own 1,632-byte NDS32 program
  (`firmware/iq_stream.S`) loaded through the boot ROM. libusb, SoapySDR `driver=birria`.
  10/20/40/80 MSps, 4500–6615 MHz, 14-bit cs16. Cleanest base.
- `MtkWifiRev/Mtk79ICAP` — licence "Other" (read `LICENSE` before borrowing). Patched
  MediaTek `WIFI_RAM_CODE_MT7961_1.bin` + 7 mt76 kernel modules; `/dev/mt7921_iq_*`,
  SoapySDR `driver=mt7921`. `iq_dense=1` for continuous 80 MSps. Exposes the EDCCA / IPI
  counters the trigger plan needs.
- `Network-Weather/mt76-usb-macos` — userspace libusb driver, no kext. Not an SDR source,
  but the firmware recon: `docs/NDS32_RECON.md` (ISA is Andes NDS32, earlier Xtensa claim
  retracted), `docs/FIRMWARE_RECON.md` (region map; nothing on MT7921 is encrypted),
  `docs/FIRMWARE_FIELD_MAPS.md`, `docs/STATION_TESTMODE.md` (ICAP opmode via station CE 0x01).
  Source for the counter register offsets.
- `derv82/wifit3` — `src/wifit3/chips/mt7921au/MT7921AU.md`, chip notes.

## Same ICAP idea, other silicon

- `alphafox02/openwrt-one-sdr` — MT7981 (mt7915) ICAP to VITA 49 over UDP, kernel patch, ISC.
  Only project shipping an on-chip gate (`iq_udp` bounded kernel worker, experimental BSS
  gate). Closest prior art.
- `djObsidian/wifi-sdr` — index of WiFi ICs with raw IQ, not MT7921-specific.

## Not SDR

- `astsam/mt7921`, `pkhairkh/mt7921u` — driver backports.

## Plan gates that depend on these

- Stage 1 (host counter trace) needs the EDCCA / IPI / CCA airtime offsets from
  `mt76-usb-macos` or `Mtk79ICAP`; the docs name the fields but not the addresses.
- Stage 3 (on-chip gate) needs an NDS32 assembler; `BirriaSDR` only ships a prebuilt header
  and binutils for `--check`.