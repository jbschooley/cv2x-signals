# Request: publish the current source (FW2 firmware with C-V2X, Android and iOS apps) — US C-V2X test results and help offered

Hi Peter, thanks for V2X2MAP and for adding C-V2X. I'd like to ask whether you'd publish the **current source** in this repo, under the same MIT license:

- **Receiver firmware FW2** (2.2.7, with the C-V2X capture mode, `ITSQ` records, BLE/USB streaming)
- **Android app** as shipped on Play Store (1.6.3, including the `cv2xphy` native library source and the `CV2X*` decoder/stack code)
- **iOS app**

The repo is currently at the ITS-G5-only builds (v0.3.0, web flasher firmware 0.2.5).

## Why

I'm in Utah, where most UDOT RSUs are C-V2X on channel 183 (5915 MHz, 20 MHz). I tested the C-V2X mode for a day with two receivers (built-in and external antenna), a drive past UDOT intersections, and a Cohda MK6 OBU as a known transmitter.

**It works on real UDOT RSUs.** Over a ~30 min drive the app logged `ITSQ records=1657 decoded=711`, and showed SPATEM/MAPEM/CAM for some intersections. Near an RSU, almost every capture whose SCI decodes also decodes fully:

```
17:06:53.842 I/V2xCv2x : ITSQ records=387 decoded=118 dropped=0 sci=12 snr=18.5 last=5915MHz fs=5000k n=4927 rxSnr=14dB
17:07:04.050 I/V2xCv2x : ITSQ records=408 decoded=137 dropped=0 sci=19 snr=19.9 last=5915MHz fs=6666k n=13110 rxSnr=5dB
```

**What limits it** is capture coverage: only ~1.5–3 captures/s reach the phone, while an RSU sends ~10+ messages/s, so intersections often don't appear and updates lag.

With the source I'd like to work on that and contribute back, for example:

- **SPS-aware capture:** once an RSU's SCI is decoded, its resource reservation period and subchannel tell exactly when and where its next transmissions will be, so the firmware could schedule captures on them instead of sampling at random.
- **Multi-receiver support**, MAP caching and SPaT countdown extrapolation in the app.
- **US J2735** (SPaT/MAP/BSM) display.

## What I can offer

- **Data:** raw `ITSQ` captures with phone GPS from both receivers on a drive past UDOT C-V2X intersections (786 captures), plus controlled MK6 captures at known settings. I'll attach them as a zip in a comment below, with a README describing the format.
- **Testing:** transmissions from the MK6 on request (chosen payload size, MCS and rate, ETSI CAM, or J2735 via the US stack), and testing new builds against UDOT RSUs.

Thanks for considering it.
