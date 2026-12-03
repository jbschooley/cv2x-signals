"""SL-SCH channel coding (3GPP TS 36.212 5.1.2, 5.1.3.2, 5.1.4.1) and TBS (36.213 7.1.7, 8.6.1).

Run this file for encode -> decode self-tests.
"""
import json
import os
import numpy as np
import lte

_HERE = os.path.dirname(os.path.abspath(__file__))
QPP = {int(k): tuple(v) for k, v in json.load(open(os.path.join(_HERE, "qpp_table.json"))).items()}
TBS = {tuple(map(int, k.split(","))): v for k, v in json.load(open(os.path.join(_HERE, "tbs_table.json"))).items()}
KS = sorted(QPP)


def mcs_to_qm_itbs(mcs):
    """36.213 Table 8.6.1-1, modulation capped at 16QAM for PSSCH (36.213 14.1.1)."""
    if mcs <= 10:
        return 2, mcs
    if mcs <= 20:
        return 4, mcs - 1
    if mcs <= 28:
        return 4, mcs - 2  # 64QAM rows, capped to Q'=4
    raise ValueError("reserved MCS")


def tbs(mcs, nprb):
    return TBS[(mcs_to_qm_itbs(mcs)[1], nprb)]


def qpp(K):
    f1, f2 = QPP[K]
    i = np.arange(K, dtype=np.int64)
    return (f1 * i + f2 * i * i) % K


# ── segmentation (5.1.2) ─────────────────────────────────────────────────────


def segment_sizes(B):
    """36.212 5.1.2: list of code block sizes K_r and filler bit count F."""
    Z = 6144
    if B <= Z:
        C, Bp = 1, B
    else:
        C = -(-B // (Z - 24))
        Bp = B + C * 24
    Kp = next(k for k in KS if C * k >= Bp)
    if C == 1:
        Ks = [Kp]
    else:
        Km = max(k for k in KS if k < Kp)
        Cm = (C * Kp - Bp) // (Kp - Km)
        Ks = [Km] * Cm + [Kp] * (C - Cm)
    return Ks, sum(Ks) - Bp


# ── RSC constituent encoder, g0 = 13 (feedback), g1 = 15 (octal) ─────────────


def _rsc(bits):
    s1 = s2 = s3 = 0
    z = np.zeros(len(bits), np.uint8)
    for k, x in enumerate(bits):
        a = int(x) ^ s2 ^ s3
        z[k] = a ^ s1 ^ s3
        s1, s2, s3 = a, s1, s2
    tx, tz = [], []
    for _ in range(3):
        x = s2 ^ s3          # makes the feedback zero
        a = 0
        tx.append(x)
        tz.append(a ^ s1 ^ s3)
        s1, s2, s3 = a, s1, s2
    return z, tx, tz


def turbo_encode(c):
    K = len(c)
    z, tx, tz = _rsc(c)
    z2, tx2, tz2 = _rsc(c[qpp(K)])
    d = np.zeros((3, K + 4), np.uint8)
    d[0, :K], d[1, :K], d[2, :K] = c, z, z2
    d[0, K:] = [tx[0], tz[1], tx2[0], tz2[1]]
    d[1, K:] = [tz[0], tx[2], tz2[0], tx2[2]]
    d[2, K:] = [tx[1], tz[2], tx2[1], tz2[2]]
    return d


# trellis: state = (s1, s2, s3) as s1*4 + s2*2 + s3
_NS, _OUTZ = np.zeros((8, 2), int), np.zeros((8, 2), int)
for _s in range(8):
    _s1, _s2, _s3 = (_s >> 2) & 1, (_s >> 1) & 1, _s & 1
    for _x in (0, 1):
        _a = _x ^ _s2 ^ _s3
        _OUTZ[_s, _x] = _a ^ _s1 ^ _s3
        _NS[_s, _x] = _a * 4 + _s1 * 2 + _s2


def _bcjr(ls, lp, la, tail_s, tail_p):
    """Max-log-MAP for one RSC; LLRs positive = bit 0. Returns extrinsic LLRs for the K info bits."""
    K = len(ls)
    xs = np.concatenate([ls + la, tail_s])
    ps = np.concatenate([lp, tail_p])
    n = len(xs)
    # branch metric for input x, parity z: 0.5*(Lx*(1-2x) + Lp*(1-2z))
    sx = np.array([1.0, -1.0])
    alpha = np.full((n + 1, 8), -np.inf)
    alpha[0, 0] = 0
    beta = np.full((n + 1, 8), -np.inf)
    beta[n, 0] = 0
    gam = np.zeros((n, 8, 2))
    for k in range(n):
        gam[k] = 0.5 * (xs[k] * sx[None, :] + ps[k] * (1 - 2 * _OUTZ))
    for k in range(n):
        a = np.full(8, -np.inf)
        for s in range(8):
            for x in (0, 1):
                if k >= K and x != ((s >> 1) & 1) ^ (s & 1):
                    continue  # tail: input forced to s2^s3
                v = alpha[k, s] + gam[k, s, x]
                ns = _NS[s, x]
                if v > a[ns]:
                    a[ns] = v
        alpha[k + 1] = a - a.max()
    for k in range(n - 1, -1, -1):
        b = np.full(8, -np.inf)
        for s in range(8):
            for x in (0, 1):
                if k >= K and x != ((s >> 1) & 1) ^ (s & 1):
                    continue
                v = beta[k + 1, _NS[s, x]] + gam[k, s, x]
                if v > b[s]:
                    b[s] = v
        beta[k] = b - b.max()
    m = np.empty((K, 8, 2))
    for x in (0, 1):
        m[:, :, x] = alpha[:K] + gam[:K, :, x] + beta[1:K + 1][:, _NS[:, x]]
    llr = m[:, :, 0].max(1) - m[:, :, 1].max(1)
    return llr - ls - la


def turbo_decode(d_llr, iters=8):
    """d_llr: (3, K+4) LLRs (positive = 0). Returns hard bits of the K info bits."""
    K = d_llr.shape[1] - 4
    pi = qpp(K)
    ls, l1, l2 = d_llr[0, :K], d_llr[1, :K], d_llr[2, :K]
    t1s = np.array([d_llr[0, K], d_llr[2, K], d_llr[1, K + 1]])
    t1p = np.array([d_llr[1, K], d_llr[0, K + 1], d_llr[2, K + 1]])
    t2s = np.array([d_llr[0, K + 2], d_llr[2, K + 2], d_llr[1, K + 3]])
    t2p = np.array([d_llr[1, K + 2], d_llr[0, K + 3], d_llr[2, K + 3]])
    le2 = np.zeros(K)
    for _ in range(iters):
        le1 = _bcjr(ls, l1, le2, t1s, t1p)
        e2 = _bcjr(ls[pi], l2, le1[pi], t2s, t2p)
        le2 = np.zeros(K)
        le2[pi] = e2
    return ((ls + le1 + le2) < 0).astype(np.uint8)


# ── rate matching (5.1.4.1) ──────────────────────────────────────────────────

_PERM_TC = [0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30,
            1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31]


def _buffer(D, F):
    """Circular buffer w as indices into the flattened (3, D) coded bits, -1 = NULL.
    The first F positions of streams 0 and 1 are filler bits (NULL)."""
    C = 32
    R = -(-D // C)
    KP = R * C
    ND = KP - D
    v = []
    for i in range(2):
        y = np.array([-1] * ND + [i * D + k if not (k < F) else -1 for k in range(D)])
        v.append(y.reshape(R, C)[:, _PERM_TC].T.reshape(-1))
    y2 = np.array([-1] * ND + [2 * D + k for k in range(D)])
    k = np.arange(KP)
    pi2 = (np.array(_PERM_TC)[k // R] + C * (k % R) + 1) % KP
    v.append(y2[pi2])
    w = np.empty(3 * KP, int)
    w[:KP] = v[0]
    w[KP::2] = v[1]
    w[KP + 1::2] = v[2]
    return w, R


def rate_match_index(D, F, E, rv):
    w, R = _buffer(D, F)
    ncb = len(w)
    k0 = R * (2 * -(-ncb // (8 * R)) * rv + 2)
    out, j = [], 0
    while len(out) < E:
        idx = w[(k0 + j) % ncb]
        if idx >= 0:
            out.append(idx)
        j += 1
    return np.array(out)


def rate_match(d, F, E, rv):
    return d.reshape(-1)[rate_match_index(d.shape[1], F, E, rv)]


def rate_dematch(e_llr, D, F, rv):
    acc = np.zeros(3 * D)
    np.add.at(acc, rate_match_index(D, F, len(e_llr), rv), e_llr)
    return acc.reshape(3, D)


# ── whole transport block ────────────────────────────────────────────────────


def _e_sizes(G, qm, C):
    """36.212 5.1.4.1.2 rate matching output length per code block (one layer)."""
    Gp = G // qm
    g = Gp % C
    return [qm * (Gp // C) if r <= C - g - 1 else qm * -(-Gp // C) for r in range(C)]


def encode_tb(a, G, qm, rv=0):
    b = np.concatenate([a, lte.crc(a, lte.CRC24A)])
    Ks, F = segment_sizes(len(b))
    C = len(Ks)
    bits = np.concatenate([np.zeros(F, np.uint8), b])
    out, pos = [], 0
    for r, (K, E) in enumerate(zip(Ks, _e_sizes(G, qm, C))):
        n = K - (24 if C > 1 else 0)
        c = bits[pos:pos + n]
        pos += n
        if C > 1:
            c = np.concatenate([c, lte.crc(c, lte.CRC24B)])
        out.append(rate_match(turbo_encode(c), F if r == 0 else 0, E, rv))
    return np.concatenate(out)


def decode_tb(e_llr, A, qm, rv=0, iters=8):
    """e_llr: LLRs of the G rate-matched bits. Returns (ok, A info bits)."""
    Ks, F = segment_sizes(A + 24)
    C = len(Ks)
    bits, pos = [], 0
    for r, (K, E) in enumerate(zip(Ks, _e_sizes(len(e_llr), qm, C))):
        f = F if r == 0 else 0
        d = rate_dematch(e_llr[pos:pos + E], K + 4, f, rv)
        pos += E
        d[0, :f] += 50.0  # filler bits are known zeros
        c = turbo_decode(d, iters)
        if C > 1:
            if lte.crc(c, lte.CRC24B).any():
                return False, None
            c = c[:-24]
        bits.append(c)
    b = np.concatenate(bits)[F:]
    return not lte.crc(b, lte.CRC24A).any(), b[:A]


def _selftest():
    rng = np.random.default_rng(2)
    assert tbs(5, 18) == TBS[(5, 18)]
    cases = ((TBS[(5, 18)], 18 * 12 * 10 * 2, 2, 0), (TBS[(5, 18)], 18 * 12 * 10 * 2, 2, 2),
             (328, 6 * 12 * 10 * 2, 2, 0), (TBS[(15, 48)], 48 * 12 * 10 * 4, 4, 0))
    for A, G, qm, rv in cases:
        a = rng.integers(0, 2, A).astype(np.uint8)
        e = encode_tb(a, G, qm, rv)
        assert len(e) == G
        llr = (1 - 2 * e.astype(float)) * 2 + rng.normal(0, 0.7, len(e))
        llr[-len(llr) // 10:] = 0  # last symbol column not transmitted
        ok, b = decode_tb(llr, A, qm, rv)
        assert ok and (b == a).all(), f"TB round trip failed A={A} rv={rv}"
    print("turbo.py self-tests passed; segmentation of TBS(15,48) =", TBS[(15, 48)], segment_sizes(TBS[(15, 48)] + 24))


if __name__ == "__main__":
    _selftest()
