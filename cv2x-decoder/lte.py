"""LTE building blocks for C-V2X sidelink (3GPP TS 36.211 / 36.212 Rel-14).

Everything here is spec arithmetic with no capture-specific assumptions; run this file to execute
the encode -> decode self-tests.
"""
import numpy as np

# ── 36.211 7.2 pseudo-random (Gold) sequence ─────────────────────────────────


def gold(c_init, n):
    nc = 1600
    x1 = np.zeros(nc + n + 31, np.uint8)
    x2 = np.zeros(nc + n + 31, np.uint8)
    x1[0] = 1
    for i in range(31):
        x2[i] = (c_init >> i) & 1
    for i in range(n + nc):
        x1[i + 31] = x1[i + 3] ^ x1[i]
        x2[i + 31] = x2[i + 3] ^ x2[i + 2] ^ x2[i + 1] ^ x2[i]
    return x1[nc:nc + n] ^ x2[nc:nc + n]


# ── 36.212 5.1.1 CRC ─────────────────────────────────────────────────────────

CRC16 = (16, 0x1021)          # gCRC16: D^16 + D^12 + D^5 + 1
CRC24A = (24, 0x864CFB)       # gCRC24A
CRC24B = (24, 0x800063)       # gCRC24B


def crc(bits, poly):
    """CRC of a bit array (MSB first), returns the parity bits as an array (MSB first)."""
    L, g = poly
    reg = 0
    for b in bits:
        top = ((reg >> (L - 1)) & 1) ^ int(b)
        reg = ((reg << 1) & ((1 << L) - 1)) ^ (g if top else 0)
    return np.array([(reg >> (L - 1 - i)) & 1 for i in range(L)], np.uint8)


def bits_to_int(bits):
    v = 0
    for b in bits:
        v = (v << 1) | int(b)
    return v


# ── 36.212 5.1.3.1 tail-biting convolutional code (K=7, rate 1/3) ────────────

G = (0o133, 0o171, 0o165)


def _parity(x):
    return bin(x).count("1") & 1


def tbcc_encode(c):
    K = len(c)
    s = 0
    for i in range(6):  # initial state = last 6 information bits
        s |= int(c[K - 1 - i]) << (5 - i)  # newest bit on top, matching the update below
    d = np.zeros((3, K), np.uint8)
    for k in range(K):
        reg = (int(c[k]) << 6) | s
        for i, g in enumerate(G):
            d[i, k] = _parity(reg & g)
        s = (reg >> 1) & 0x3F
    return d


# transition tables: for state s (last 6 bits, newest at bit 5) and input u
_NEXT = np.zeros((64, 2), np.int16)
_OUT = np.zeros((64, 2, 3), np.int8)
for _s in range(64):
    for _u in (0, 1):
        _reg = (_u << 6) | _s
        _NEXT[_s, _u] = (_reg >> 1) & 0x3F
        for _i, _g in enumerate(G):
            _OUT[_s, _u, _i] = 1 - 2 * _parity(_reg & _g)  # bit 0 -> +1, bit 1 -> -1


def tbcc_decode(llr):
    """llr: (3, K) soft values, positive = bit 0. Wrap-around Viterbi over three copies."""
    K = llr.shape[1]
    rep = np.concatenate([llr, llr, llr], axis=1)
    metric = np.zeros(64)
    surv = np.zeros((3 * K, 64), np.int8)   # input bit
    prev = np.zeros((3 * K, 64), np.int16)  # previous state
    for k in range(3 * K):
        bm = np.einsum("sui,i->su", _OUT, rep[:, k])  # branch metrics
        cand = metric[:, None] + bm
        new = np.full(64, -np.inf)
        ps = np.zeros(64, np.int16)
        pu = np.zeros(64, np.int8)
        for s in range(64):
            for u in (0, 1):
                ns = _NEXT[s, u]
                if cand[s, u] > new[ns]:
                    new[ns] = cand[s, u]
                    ps[ns] = s
                    pu[ns] = u
        metric = new - new.max()
        surv[k] = pu
        prev[k] = ps
    s = int(np.argmax(metric))
    out = np.zeros(3 * K, np.uint8)
    for k in range(3 * K - 1, -1, -1):
        out[k] = surv[k, s]
        s = prev[k, s]
    return out[K:2 * K]


# ── 36.212 5.1.4.2 rate matching for convolutional codes ─────────────────────

_PERM_CC = [1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31,
            0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30]


def _cc_buffer_index(D):
    """Index of each circular-buffer position into the 3*D coded bits (-1 = NULL)."""
    C = 32
    R = -(-D // C)
    ND = R * C - D
    idx = []
    for stream in range(3):
        y = [-1] * ND + [stream * D + k for k in range(D)]
        mat = np.array(y).reshape(R, C)
        idx.extend(mat[:, _PERM_CC].T.reshape(-1))
    return np.array([i for i in idx if i >= 0])


def cc_rate_match(d, E):
    flat = d.reshape(-1)
    buf = _cc_buffer_index(d.shape[1])
    return flat[buf[np.arange(E) % len(buf)]]


def cc_rate_dematch(llr, D):
    buf = _cc_buffer_index(D)
    acc = np.zeros(3 * D)
    np.add.at(acc, buf[np.arange(len(llr)) % len(buf)], llr)
    return acc.reshape(3, D)


# ── 36.212 5.2.2.8 channel interleaver (no control info) ─────────────────────


def interleave(bits, qm, cmux):
    """Coded bits -> transmission order. Vectors of qm bits are written row by row into a
    matrix with cmux columns and read out column by column."""
    sym = bits.reshape(-1, qm)
    rmux = len(sym) // cmux
    return sym.reshape(rmux, cmux, qm).transpose(1, 0, 2).reshape(-1)


def deinterleave(vals, qm, cmux):
    sym = vals.reshape(-1, qm)
    rmux = len(sym) // cmux
    return sym.reshape(cmux, rmux, qm).transpose(1, 0, 2).reshape(-1)


# ── 36.211 5.5.1 reference signal base sequences ─────────────────────────────

PHI24 = {  # Table 5.5.1.2-2 (M_sc^RS = 24), only the groups we need are filled in on demand
    8: [-3, 1, 3, -3, 1, -1, -3, 3, -3, 3, -1, -1, -1, -1, 1, -3, -3, -3, 1, -3, -3, -3, 1, -3],
}

_PRIMES = [p for p in range(2, 2000) if all(p % q for q in range(2, int(p ** 0.5) + 1))]


def base_seq(u, m_sc, v=0, phi24=None):
    """r_bar_{u,v}(n) for a DMRS of m_sc subcarriers."""
    if m_sc == 24:
        phi = (phi24 or PHI24)[u]
        return np.exp(1j * np.pi * np.array(phi) / 4)
    if m_sc < 36:
        raise ValueError("table-based sequences for 12 subcarriers not needed here")
    nzc = max(p for p in _PRIMES if p < m_sc)
    qbar = nzc * (u + 1) / 31
    q = int(np.floor(qbar + 0.5)) + v * (-1) ** int(np.floor(2 * qbar))
    m = np.arange(nzc)
    xq = np.exp(-1j * np.pi * q * m * (m + 1) / nzc)
    return xq[np.arange(m_sc) % nzc]


def dmrs(u, m_sc, ncs, v=0):
    alpha = 2 * np.pi * ncs / 12
    return np.exp(1j * alpha * np.arange(m_sc)) * base_seq(u, m_sc, v)


def group_hop_fgh(n_id_rs, ns_list):
    """36.211 5.5.1.3 group hopping f_gh(ns) for each slot number in ns_list."""
    c = gold(n_id_rs // 30, 8 * (max(ns_list) + 1) + 8)
    return [sum(int(c[8 * ns + i]) << i for i in range(8)) % 30 for ns in ns_list]


# ── modulation (36.211 7.1) ──────────────────────────────────────────────────


def qpsk_llr(z, noise_var=1.0):
    """LLRs (positive = bit 0) for QPSK symbols (1/sqrt2)(1-2b0) + j(1-2b1)/sqrt2."""
    s = np.sqrt(2) * 2 / noise_var
    return np.stack([s * z.real, s * z.imag], axis=1).reshape(-1)


def qam16_llr(z, noise_var=1.0):
    """Max-log LLRs for 36.211 16QAM: b0,b2 on I, b1,b3 on Q; levels +-1, +-3 over sqrt10."""
    a = np.sqrt(10)
    i, q = z.real * a, z.imag * a
    s = 2 / noise_var / a
    return np.stack([s * i, s * q, s * (2 - np.abs(i)), s * (2 - np.abs(q))], axis=1)[:, [0, 1, 2, 3]].reshape(-1)


# ── self-tests ───────────────────────────────────────────────────────────────


def _selftest():
    rng = np.random.default_rng(1)
    # 36.211 Gold sequence: known first bits for c_init=510 aren't in the spec, so test properties
    assert gold(510, 100).sum() > 20
    # CRC: appending parity gives zero remainder
    a = rng.integers(0, 2, 32).astype(np.uint8)
    p = crc(a, CRC16)
    assert not crc(np.concatenate([a, p]), CRC16).any()
    # TBCC + rate matching + interleaving + scrambling round trip, SCI format 1 sizes
    c = np.concatenate([a, p])                       # 48 bits
    d = tbcc_encode(c)
    E = 24 * 10 * 2                                  # 2 PRB, 10 symbol columns, QPSK
    e = cc_rate_match(d, E)
    h = interleave(e, 2, 10)
    scr = gold(510, E)
    b = h ^ scr
    llr = (1 - 2 * b.astype(float)) * 4.0
    llr[-48:] = 0                                    # last symbol column is never transmitted...
    # (it is the last column in transmission order, i.e. the final 24 symbols = 48 bits)
    llr = llr * (1 - 2 * scr.astype(float))          # descramble
    dd = cc_rate_dematch(deinterleave(llr, 2, 10), 48)
    cc = tbcc_decode(dd)
    assert (cc == c).all(), "TBCC chain round trip failed"
    assert not crc(cc, CRC16).any()
    # interleaver inverse
    x = rng.integers(0, 2, 480).astype(np.uint8)
    assert (deinterleave(interleave(x, 2, 10), 2, 10) == x).all()
    # DMRS has unit modulus
    assert np.allclose(np.abs(dmrs(8, 24, 3)), 1)
    assert np.allclose(np.abs(dmrs(5, 120, 2)), 1)
    print("lte.py self-tests passed")


if __name__ == "__main__":
    _selftest()
