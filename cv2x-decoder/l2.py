"""LTE-V2X sidelink transport block -> application message.

Layers, each validated before going on (a failure says where it stopped):
  MAC   TS 36.321 6.1.6/6.2.4: V=0011, SRC 24, DST 24, R/R/E/LCID[/F/L] subheaders, padding LCID 31
  RLC   TS 36.322 UM, 5-bit SN: FI(2) E(1) SN(5)
  PDCP  TS 36.323 6.2.10 SLRB one-to-many: SDU type(3) PGK index(5) PTK identity(16) SN(16)
  non-IP type: 1 byte, V2X message family (TS 24.386 7.1): 1 = IEEE 1609
  WSMP  IEEE 1609.3: N-header (subtype 4, option indicator 1, version 3), TPID, PSID (p-encoded),
        length (1 or 2 bytes), data
  1609.2 COER: Ieee1609Dot2Data v3, unsecuredData or signedData{hashId, tbsData{payload{data}}};
        shortcut: signatures are not verified
  J2735 MessageFrame UPER: messageId 15 bits + open type; SPAT/MapData decoded with the ETSI DSRC
        modules (asn1/, structurally the J2735 SPAT/MapData)
"""
import os

MSG = {18: "MAP", 19: "SPAT", 20: "BSM", 29: "SRM", 30: "SSM", 31: "TIM", 32: "PSM", 27: "RTCM"}


class Stop(Exception):
    """Parsing stopped at a layer; args: (layer, reason)."""


def mac(b):
    if len(b) < 8 or b[0] >> 4 != 3:
        raise Stop("mac", "version %d" % (b[0] >> 4))
    src, dst = b[1:4].hex(), b[4:7].hex()
    i, subs = 7, []
    while True:
        if i >= len(b):
            raise Stop("mac", "header runs past end")
        e, lcid = (b[i] >> 5) & 1, b[i] & 0x1F
        i += 1
        if e and lcid != 31:
            if b[i] & 0x80:
                ln = ((b[i] & 0x7F) << 8) | b[i + 1]
                i += 2
            else:
                ln = b[i]
                i += 1
            subs.append((lcid, ln))
        else:
            subs.append((lcid, None))  # padding or the last subheader (its SDU runs to the end)
        if not e:
            break
    sdus = []
    for lcid, ln in subs:
        if lcid == 31:
            continue
        ln = len(b) - i if ln is None else ln
        if i + ln > len(b):
            raise Stop("mac", "SDU length %d past end" % ln)
        sdus.append((lcid, b[i:i + ln]))
        i += ln
    if not sdus:
        raise Stop("mac", "no SDU")
    return src, dst, sdus


def rlc_um5(b):
    """RLC UM PDU, 5-bit SN (TS 36.322 6.2.1.3) -> (SN, first complete SDU).

    Header FI(2) E(1) SN(5), then while E=1 an E(1)+LI(11) field per SDU but the last. FI says whether
    the first data element starts an SDU (bit 1 clear) and the last one ends it (bit 0 clear); an
    element cut off by either edge belongs to an SDU split across PDUs and is skipped.
    """
    fi, e, sn = b[0] >> 6, (b[0] >> 5) & 1, b[0] & 0x1F
    lis, pos = [], 8
    while e:
        e = (b[pos // 8] >> (7 - pos % 8)) & 1
        li = 0
        for k in range(1, 12):
            q = pos + k
            li = (li << 1) | ((b[q // 8] >> (7 - q % 8)) & 1)
        lis.append(li)
        pos += 12
    i = (pos + 7) // 8
    sizes = lis + [len(b) - i - sum(lis)]
    if sizes[-1] < 0:
        raise Stop("rlc", "LIs past end")
    last = len(sizes) - 1
    for k, n in enumerate(sizes):
        if (k > 0 or not fi & 2) and (k < last or not fi & 1) and n > 0:
            return sn, b[i:i + n]
        i += n
    raise Stop("rlc", "no complete SDU (FI=%d, %d elements)" % (fi, len(sizes)))


def pdcp_sl(b):
    sdu_type = b[0] >> 5
    if sdu_type != 3:
        raise Stop("pdcp", "SDU type %d, not non-IP" % sdu_type)
    return int.from_bytes(b[3:5], "big"), b[5:]


def nonip(b):
    if b[0] != 1:
        raise Stop("nonip", "V2X message family %d, not IEEE 1609" % b[0])
    return b[1:]


def psid_p(b):
    """IEEE 1609.12 p-encoded PSID -> (hex as transmitted, PSID value, bytes used)."""
    n = 1 if b[0] < 0x80 else 2 if b[0] < 0xC0 else 3 if b[0] < 0xE0 else 4
    raw = int.from_bytes(b[:n], "big")
    base = {1: 0, 2: 0x8000 - 0x80, 3: 0xC00000 - 0x4080, 4: 0xE0000000 - 0x204080}[n]
    return "0x" + b[:n].hex(), raw - base, n


def wsmp(b):
    sub, opt, ver = b[0] >> 4, (b[0] >> 3) & 1, b[0] & 7
    if ver != 3:
        raise Stop("wsmp", "N-header %02x" % b[0])
    i = 1
    if opt:  # WAVE extension fields (e.g. channel, data rate, tx power): count, then id + length + value each
        count = b[i]
        i += 1
        for _ in range(count):
            i += 2 + b[i + 1]
    tpid = b[i]
    if tpid != 0:
        raise Stop("wsmp", "TPID %d" % tpid)
    psid_hex, psid, n = psid_p(b[i + 1:])
    i += 1 + n
    if b[i] & 0x80:
        ln = ((b[i] & 0x3F) << 8) | b[i + 1]
        i += 2
    else:
        ln = b[i]
        i += 1
    if i + ln != len(b):
        raise Stop("wsmp", "length %d, %d bytes left" % (ln, len(b) - i))
    return psid_hex, psid, b[i:]


def _oer_len(b, i):
    if b[i] < 0x80:
        return b[i], i + 1
    n = b[i] & 0x7F
    return int.from_bytes(b[i + 1:i + 1 + n], "big"), i + 1 + n


def dot2(b, depth=0):
    """Ieee1609Dot2Data -> (security, payload). Signed data's inner unsecuredData is returned."""
    if b[0] != 3:
        raise Stop("1609.2", "protocol version %d" % b[0])
    tag = b[1]
    if tag == 0x80:
        ln, i = _oer_len(b, 2)
        if i + ln > len(b):
            raise Stop("1609.2", "opaque length past end")
        return "unsecured", b[i:i + ln]
    if tag == 0x81 and depth == 0:
        if b[2] != 0x00:
            raise Stop("1609.2", "hashId %d" % b[2])
        pre = b[3]  # SignedDataPayload preamble: ext, data present, extDataHash present
        if not pre & 0x40:
            raise Stop("1609.2", "signed payload has no data")
        sec, inner = dot2(b[4:], depth + 1)
        return "signed", inner
    raise Stop("1609.2", "content tag %02x" % tag)


def message_frame(b):
    """J2735 MessageFrame UPER header -> (messageId, value bytes)."""
    bits = int.from_bytes(b, "big")
    nb = len(b) * 8
    get = lambda pos, n: (bits >> (nb - pos - n)) & ((1 << n) - 1)
    if get(0, 1):
        raise Stop("j2735", "MessageFrame extension bit set")
    msg_id = get(1, 15)
    pos = 16
    if get(pos, 1) == 0:
        ln, pos = get(pos + 1, 7), pos + 8
    elif get(pos, 2) == 0b10:
        ln, pos = get(pos + 2, 14), pos + 16
    else:
        raise Stop("j2735", "fragmented open type")
    if pos + ln * 8 > nb:
        raise Stop("j2735", "open type length %d past end" % ln)
    value = ((bits >> (nb - pos - ln * 8)) & ((1 << (ln * 8)) - 1)).to_bytes(ln, "big")
    return msg_id, value


_asn = None


def asn():
    global _asn
    if _asn is None:
        import asn1tools
        d = os.path.join(os.path.dirname(os.path.abspath(__file__)), "asn1")
        _asn = asn1tools.compile_files([os.path.join(d, f) for f in
                                        ("DSRC.asn", "DSRC-region.asn", "DSRC-addgrp-C.asn", "ETSI-ITS-CDD.asn")], "uper")
    return _asn


def parse(tb):
    """Transport block bytes -> dict of everything decoded; 'stop' says where it ended, if early."""
    r = {}
    try:
        r["src"], r["dst"], sdus = mac(tb)
        lcid, sdu = sdus[0]
        r["lcid"] = lcid
        r["rlc_sn"], p = rlc_um5(sdu)
        r["pdcp_sn"], p = pdcp_sl(p)
        p = nonip(p)
        r["psid_hex"], r["psid"], p = wsmp(p)
        r["security"], frame = dot2(p)
        if r["psid"] == 0x87:  # IEEE 1609.3 WAVE Service Advertisement, not a J2735 MessageFrame
            r["msg"] = "WSA"
            return r
        r["msg_id"], value = message_frame(frame)
        r["msg"] = MSG.get(r["msg_id"], str(r["msg_id"]))
        if r["msg"] in ("SPAT", "MAP"):
            r["value"] = asn().decode("SPAT" if r["msg"] == "SPAT" else "MapData", value)
    except Stop as e:
        r["stop"] = "%s: %s" % e.args
    except Exception as e:  # asn1tools decode errors
        r["stop"] = "j2735 decode: %s" % str(e)[:120]
    return r


def _selftest():
    assert psid_p(bytes([0x20]))[1] == 0x20               # BSM
    assert psid_p(bytes([0x80, 0x02]))[1] == 0x82          # SPAT/MAP: p-encoded 0x8002
    # MAC: one SDU of 3 bytes with a length field, then padding
    b = bytes([0x30, 1, 2, 3, 0xAA, 0xAA, 0xAA, 0x23, 0x03, 0x1F, 9, 8, 7, 0, 0])
    src, dst, sdus = mac(b)
    assert src == "010203" and sdus == [(3, bytes([9, 8, 7]))]
    # WSMP length must match exactly
    w = bytes([0x03, 0x00, 0x80, 0x02, 0x02, 0xAB, 0xCD])
    assert wsmp(w) == ("0x8002", 0x82, bytes([0xAB, 0xCD]))
    # MessageFrame: id 19, 2-byte open type
    mf = (19 << 8 | 2).to_bytes(3, "big") + b"\x12\x34"   # ext bit 0, id 19 in 15 bits, length 2
    assert message_frame(mf) == (19, b"\x12\x34")
    # a real UDOT TB, if the decoder output is present
    p = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out", "tb_drive_3844BE0D489E.csv")
    if os.path.exists(p):
        row = open(p).read().splitlines()[1].split(",")
        r = parse(bytes.fromhex(row[4]))
        assert "stop" not in r, r.get("stop")
        assert r["msg"] in ("SPAT", "MAP"), r["msg"]
    print("l2.py self-tests passed")


if __name__ == "__main__":
    _selftest()
