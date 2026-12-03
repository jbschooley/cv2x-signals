"""C-V2X sidelink receiver front end + PSCCH (SCI format 1) decoder for ITSQ captures.

Pipeline per capture: nibble IQ -> resample to 15 kHz * Nfft -> frequency shift so channel
subcarriers land on FFT bins (incl. SC-FDMA half-subcarrier) -> CP-correlation timing + fractional
CFO -> per-symbol FFT -> PSCCH DMRS search (PRB, ncs, integer subcarrier offset) -> equalize ->
IDFT -> QPSK LLR -> descramble -> deinterleave -> rate dematch -> TBCC Viterbi -> CRC16.
"""
from fractions import Fraction
import numpy as np
from scipy.signal import resample_poly
import lte

DF = 15e3
NRB = 100                      # 20 MHz channel
DMRS_SYMS = (2, 5, 8, 11)
DATA_SYMS = (0, 1, 3, 4, 6, 7, 9, 10, 12, 13)   # mapping order; 13 counted but not transmitted


def iq(raw, conj=False):
    v = raw.astype(np.int16)
    i = np.where((v >> 4) > 7, (v >> 4) - 16, v >> 4)
    q = np.where((v & 15) > 7, (v & 15) - 16, v & 15)
    x = (i + 1j * q).astype(np.complex64)
    return np.conj(x) if conj else x


class Subframe:
    """FFT grid of one sidelink subframe found in a capture."""

    sign_half = 1

    def __init__(self, rec, conj=False):
        fs = rec["fs"]
        self.nfft = 512 if fs <= 7.68e6 else 1024 if fs <= 15.36e6 else 2048
        fs2 = DF * self.nfft
        ratio = Fraction(fs2 / fs).limit_denominator(2000)
        x = iq(rec["raw"], conj)
        x = x - x.mean()
        x = resample_poly(x, ratio.numerator, ratio.denominator).astype(np.complex64)
        # channel subcarrier k sits at (k + 1/2)*DF - foff in capture baseband; shift to integer bins
        foff = rec["foff_hz"]
        self.K = int(round((foff - 0.5 * DF) / DF))
        s = foff - 0.5 * DF - self.K * DF
        t = np.arange(len(x)) / fs2
        x = x * np.exp(2j * np.pi * s * t)
        self.x, self.fs2 = x, fs2
        N = self.nfft
        cp0, cp = 160 * N // 2048, 144 * N // 2048
        starts, pos = [], 0
        for l in range(14):
            c = cp0 if l % 7 == 0 else cp
            starts.append((pos, c))
            pos += c + N
        self.sym_starts, self.sf_len = starts, pos
        self._timing()

    def _timing(self):
        """Pick subframe start t0 maximising CP correlation over the symbols inside the capture."""
        x, N = self.x, self.nfft
        cpmax = max(c for _, c in self.sym_starts)
        prod = x[N:] * np.conj(x[:-N])
        cs = np.concatenate([[0], np.cumsum(prod)])
        en = np.concatenate([[0], np.cumsum(np.abs(x) ** 2)])
        L = len(x)
        best = (-1, 0, 0)
        for t0 in range(-self.sf_len + 3 * (N + cpmax), L - 3 * (N + cpmax)):
            acc, e, cnt = 0j, 0.0, 0
            for l, (p, c) in enumerate(self.sym_starts):
                if l == 13:
                    continue  # guard symbol
                a = t0 + p
                if a < 0 or a + c + N > L:
                    continue
                acc += cs[a + c] - cs[a]
                e += (en[a + c] - en[a] + en[a + N + c] - en[a + N]) / 2
                cnt += 1
            if cnt >= 4 and e > 0:
                m = abs(acc) / e
                if m > best[0]:
                    best = (m, t0, acc)
        self.cp_metric, t0, acc = best
        self.cfo = np.angle(acc) / (2 * np.pi * N / self.fs2)
        t = np.arange(len(x)) / self.fs2
        self.x = x * np.exp(-2j * np.pi * self.cfo * t)
        self.t0_cp = t0
        self.set_t0(t0)

    def set_t0(self, t0):
        """Build the FFT grid for subframe start t0 (sample index, may be negative)."""
        N = self.nfft
        self.t0, self.grid = t0, {}
        for l, (p, c) in enumerate(self.sym_starts):
            a = t0 + p + c
            if a >= 0 and a + N <= len(self.x):
                # the half-subcarrier shift restarts at each symbol's CP end (36.211 5.6), but it was
                # applied as one continuous mix: undo the resulting per-symbol phase
                ph = np.exp(1j * np.pi * (self.sign_half * a) / N)
                self.grid[l] = np.fft.fftshift(np.fft.fft(self.x[a:a + N])) / np.sqrt(N) * ph

    def alignments(self):
        """CP timing finds symbol boundaries but not symbol indices: candidate t0 for every shift
        of whole symbols (slot CP differences are a few samples and absorbed by the search)."""
        per = self.nfft + 144 * self.nfft // 2048
        return [self.t0_cp + k * per for k in range(-13, 14)]

    def occupied_prbs(self, delta=0, thresh_db=6):
        e = np.zeros(NRB)
        for l in self.grid:
            for p in range(NRB):
                y = self.subcarriers(l, prb_sc(p, 1), delta)
                if y is not None:
                    e[p] += np.mean(np.abs(y) ** 2)
        inside = e > 0
        if not inside.any():
            return []
        floor = np.median(e[inside])
        return [p for p in range(NRB) if inside[p] and e[p] > floor * 10 ** (thresh_db / 10)]

    def subcarriers(self, l, k_ch, delta):
        """Grid values for channel subcarrier indices k_ch (array, -600..599) in symbol l."""
        b = k_ch - self.K - delta + self.nfft // 2
        ok = (b >= 0) & (b < self.nfft)
        if l not in self.grid or not ok.all():
            return None
        return self.grid[l][b]


def prb_sc(prb0, nprb):
    return np.arange(12 * prb0, 12 * (prb0 + nprb)) - 12 * NRB // 2


def _pscch_dmrs():
    return {ncs: lte.dmrs(8, 24, ncs) for ncs in (0, 3, 6, 9)}


PSCCH_DMRS = _pscch_dmrs()


def find_pscch(sf, deltas=range(-8, 9), prbs=None):
    """Best (score, prb, ncs, delta) by non-coherent DMRS correlation over the 4 DMRS symbols."""
    best = (0, None, None, None)
    for delta in deltas:
        for prb in (prbs if prbs is not None else range(NRB - 1)):
            ys = [sf.subcarriers(l, prb_sc(prb, 2), delta) for l in DMRS_SYMS]
            ys = [y for y in ys if y is not None]
            if len(ys) < 2:
                continue
            Y = np.array(ys)
            e = np.sum(np.abs(Y) ** 2)
            if e <= 0:
                continue
            for ncs, d in PSCCH_DMRS.items():
                c = np.abs(Y @ np.conj(d)) ** 2
                score = c.sum() / (e * 24)
                if score > best[0]:
                    best = (score, prb, ncs, delta)
    return best


def equalize(sf, sc, dmrs_seq_per_sym, delta, data_syms=DATA_SYMS, alias=0):
    """Channel = one frequency response averaged over the DMRS symbols times a linear phase ramp
    in time (residual CFO), fitted from the DMRS. ZF equalization. Returns (z per data symbol or
    None, noise variance)."""
    H = {}
    for l, d in dmrs_seq_per_sym.items():
        y = sf.subcarriers(l, sc, delta)
        if y is not None:
            H[l] = y / d
    if not H:
        return None, None
    ls = sorted(H)
    # phase step per symbol from consecutive DMRS pairs (unambiguous for |CFO| < ~2.3 kHz)
    steps = [np.angle(np.vdot(H[a], H[b])) / (b - a) for a, b in zip(ls, ls[1:])]
    # DMRS are 3 symbols apart, so the per-symbol step is only known modulo 2*pi/3
    w = (float(np.mean(steps)) if steps else 0.0) + alias * 2 * np.pi / 3
    h = np.mean([H[l] * np.exp(-1j * w * l) for l in ls], axis=0)
    k = 5  # smooth across frequency; the channel is nearly flat over a few PRBs
    h = np.convolve(np.pad(h, k // 2, mode="edge"), np.ones(k) / k, "valid")
    noise = np.mean([np.mean(np.abs(H[l] - h * np.exp(1j * w * l)) ** 2) for l in ls]) + 1e-9
    out = []
    for l in data_syms:
        y = sf.subcarriers(l, sc, delta)
        out.append(None if y is None or l == 13 else y / (h * np.exp(1j * w * l)))
    return out, noise


def demod_symbols(zs, M, qm):
    """Per data symbol: IDFT (undo transform precoding) and LLRs; missing symbols give zero LLRs."""
    llrs = []
    for z in zs:
        if z is None:
            llrs.append(np.zeros(M * qm))
            continue
        x = np.fft.ifft(z) * np.sqrt(M)
        llrs.append(lte.qpsk_llr(x) if qm == 2 else lte.qam16_llr(x))
    return np.concatenate(llrs)


def decode_pscch(sf, prb, ncs, delta):
    sc = prb_sc(prb, 2)
    r = None
    for alias in (0, 1, -1):
        zs, noise = equalize(sf, sc, {l: PSCCH_DMRS[ncs] for l in DMRS_SYMS}, delta, alias=alias)
        if zs is None:
            return None
        llr = np.clip(demod_symbols(zs, 24, 2), -20, 20)
        llr = llr * (1 - 2 * lte.gold(510, len(llr)).astype(float))
        c = lte.tbcc_decode(lte.cc_rate_dematch(lte.deinterleave(llr, 2, 10), 48))
        ok = not lte.crc(c, lte.CRC16).any()
        r = dict(ok=ok, sci=c[:32], crc=c[32:], n_id_x=lte.bits_to_int(c[32:]), alias=alias)
        if ok:
            break
    return r


def parse_sci1(bits, nsub):
    """SCI format 1 fields for a given number of subchannels."""
    nfr = int(np.ceil(np.log2(nsub * (nsub + 1) / 2)))
    f, pos = {}, 0
    for name, n in (("priority", 3), ("reservation", 4), ("freq_res", nfr), ("time_gap", 4), ("mcs", 5), ("retx", 1)):
        f[name] = lte.bits_to_int(bits[pos:pos + n])
        pos += n
    f["reserved_zero"] = not bits[pos:].any()
    return f


def receive_sci(rec, keep=0.3):
    """Try both IQ orientations and every symbol alignment whose DMRS score is near the best one
    (DMRS symbols are 3 apart, so shifts of 3 symbols also correlate); stop at the first CRC pass."""
    best = None
    for conj in (False, True):
        sf = Subframe(rec, conj)
        occ = sf.occupied_prbs()
        # PSCCH sits at the low edge of a subchannel; candidate starts around occupied PRBs
        cand = sorted({p + d for p in occ for d in range(-10, 3) if 0 <= p + d < NRB - 1}) or None
        tops = []
        for t0 in sf.alignments():
            sf.set_t0(t0)
            score, prb, ncs, delta = find_pscch(sf, prbs=cand)
            if prb is not None:
                tops.append((score, prb, ncs, delta, t0))
        if not tops:
            continue
        smax = max(t[0] for t in tops)
        for score, prb, ncs, delta, t0 in sorted(tops, reverse=True):
            if score < keep * smax:
                break
            sf.set_t0(t0)
            r = decode_pscch(sf, prb, ncs, delta) or dict(ok=False)
            r.update(score=score, prb=prb, ncs=ncs, delta=delta, conj=conj, cfo=sf.cfo, cp=sf.cp_metric, sf=sf, t0=t0)
            if best is None or (r["ok"], r["score"]) > (best["ok"], best["score"]):
                best = r
            if r["ok"]:
                return best
    return best


# ── PSSCH (step 3) ───────────────────────────────────────────────────────────

NSUB, SUBSIZE = 10, 10   # US preconfig seen on MK6 and RSU SCIs: 10 sub-channels of 10 PRBs


def riv_decode(riv, nsub=NSUB):
    """36.213 14.1.1.4C: RIV -> (start sub-channel, length)."""
    for L in range(1, nsub + 1):
        for s in range(nsub - L + 1):
            r = nsub * (L - 1) + s if (L - 1) <= nsub // 2 else nsub * (nsub - L + 1) + nsub - 1 - s
            if r == riv:
                return s, L
    return None


def _valid_dft(n):
    for p in (2, 3, 5):
        while n % p == 0:
            n //= p
    return n == 1


def pssch_prbs(sci, pscch_prb):
    """PRB range of the PSSCH in this subframe (adjacent PSCCH: the PSCCH's 2 PRBs are excluded)."""
    f = parse_sci1(sci, NSUB)
    sl = riv_decode(f["freq_res"])
    if sl is None:
        return None
    _, L = sl  # RIV start is the other (initial or re-) transmission; this one is at the PSCCH's sub-channel m
    m = pscch_prb // SUBSIZE
    p0, n = SUBSIZE * m + 2, SUBSIZE * L - 2   # adjacent PSCCH: beta = 2 (36.213 14.1.1.4C)
    while n > 0 and not _valid_dft(n):         # largest 2^a 3^b 5^c <= L*size - 2
        n -= 1
    return p0, n


def pssch_dmrs(nx, nssf, msc, relative_ns=False):
    """PSSCH DMRS per DMRS symbol (36.211 9.8, Table 9.8-1) for transmission modes 3/4."""
    fss = (nx // 16) % 30
    ncs = (nx // 2) % 8
    occ = [1, -1, 1, -1] if nx % 2 else [1, 1, 1, 1]
    ns_list = [m if relative_ns else 4 * nssf + m for m in range(4)]
    fgh = lte.group_hop_fgh(nx, ns_list)
    return {l: occ[i] * lte.dmrs((fgh[i] + fss) % 30, msc, ncs) for i, l in enumerate(DMRS_SYMS)}


def decode_pssch(sf, r):
    """r: successful receive_sci result (sf already at the right alignment). Returns dict."""
    import turbo
    f = parse_sci1(r["sci"], NSUB)
    alloc = pssch_prbs(r["sci"], r["prb"])
    if alloc is None:
        return dict(ok=False, why="allocation")
    p0, nprb = alloc
    msc = 12 * nprb
    sc = prb_sc(p0, nprb)
    qm, _ = turbo.mcs_to_qm_itbs(f["mcs"])
    A = turbo.tbs(f["mcs"], nprb)
    nx, delta = r["n_id_x"], r["delta"]
    # find nssf (and ns convention) by DMRS correlation
    best = (0, None, None)
    for rel in (False, True):
        for nssf in range(10):
            d = pssch_dmrs(nx, nssf, msc, rel)
            ys = {l: sf.subcarriers(l, sc, delta) for l in DMRS_SYMS}
            ys = {l: y for l, y in ys.items() if y is not None}
            if not ys:
                return dict(ok=False, why="no DMRS symbols in capture")
            # differential correlation: insensitive to the linear phase across subcarriers from timing
            sc_ = 0.0
            for l, y in ys.items():
                pr = y * np.conj(d[l])
                sc_ += abs(np.vdot(pr[:-1], pr[1:])) / (np.vdot(y, y).real + 1e-12)
            sc_ /= len(ys)
            if sc_ > best[0]:
                best = (sc_, nssf, rel)
            if rel:
                break  # relative ns does not depend on nssf
    score, nssf, rel = best
    out = dict(ok=False, nprb=nprb, p0=p0, qm=qm, tbs=A, dmrs_score=score, nssf=nssf, rel=rel, mcs=f["mcs"])
    dm = pssch_dmrs(nx, nssf, msc, rel)
    G = msc * 10 * qm
    for alias in (0, 1, -1):
        zs, _ = equalize(sf, sc, dm, delta, alias=alias)
        llr = np.clip(demod_symbols(zs, msc, qm), -20, 20)
        for nssf_s in ([nssf] if not rel else range(10)):  # scrambling needs nssf even with relative ns
            l2 = llr * (1 - 2 * lte.gold(nx * 2 ** 14 + nssf_s * 2 ** 9 + 510, G).astype(float))
            l2 = lte.deinterleave(l2, qm, 10)
            for rv in ((0, 2) if f["retx"] == 0 else (2, 0)):
                ok, bits = turbo.decode_tb(l2, A, qm, rv)
                if ok:
                    out.update(ok=True, bits=bits, rv=rv, alias=alias, nssf=nssf_s)
                    return out
    return out
