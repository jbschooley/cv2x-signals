"""Regression test on real MK6 captures: SCI and transport block CRCs must pass."""
import os
import itsq, rx

# a local MK6 recording (not in the repo): MK6_CAPTURE, else the bundle next to the repo checkout
MK6 = os.environ.get("MK6_CAPTURE") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "..",
                                                    "issue-bundle", "mk6-controlled", "usb_acme_20B_mcs0_10s.bin")

for rec in list(itsq.records(MK6))[:3]:
    r = rx.receive_sci(rec)
    assert r and r["ok"], f"SCI failed on seq {rec['seq']}"
    f = rx.parse_sci1(r["sci"], rx.NSUB)
    assert (f["mcs"], rx.riv_decode(f["freq_res"]), r["prb"]) == (5, (3, 2), 30)
    r["sf"].set_t0(r["t0"])
    p = rx.decode_pssch(r["sf"], r)
    assert p["ok"] and p["tbs"] == 1544 and p["nssf"] == 4, f"PSSCH failed on seq {rec['seq']}"
print("test_rx.py passed: 3/3 MK6 captures decode SCI + TB")
