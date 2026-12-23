//! C-V2X sidelink receiver for one ITSQ capture: nibble IQ -> resample to 15 kHz * Nfft -> shift
//! channel subcarriers onto FFT bins -> CP timing + fractional CFO -> PSCCH (SCI format 1) search
//! and decode -> PSSCH decode -> transport block. Complex vectors are interleaved re/im.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::PI;

use crate::lte;
use crate::turbo;
use crate::F;

pub const DF: f64 = 15e3;
pub const NRB: usize = 100;
pub const NSUB: usize = 10;
pub const SUBSIZE: usize = 10;
pub const DMRS_SYMS: [usize; 4] = [2, 5, 8, 11];
pub const DATA_SYMS: [usize; 10] = [0, 1, 3, 4, 6, 7, 9, 10, 12, 13]; // 13 counted, not transmitted

/// Polyphase table resolution of the resampler: fractional delays are rounded to 1/PHASES sample.
const PHASES: usize = 1024;
const HW: usize = 16; // windowed-sinc half width (taps per side)

/// Tables shared by every capture. Build once, reuse (holds ~140 KB of f32 tables).
pub struct Tables {
    sinc: Vec<F>,                  // PHASES * 2HW windowed-sinc taps
    fft_tw: BTreeMap<usize, Vec<F>>,
    dft_tw: BTreeMap<usize, Vec<F>>,
    pscch_dmrs: [Vec<F>; 4],
}

impl Default for Tables {
    fn default() -> Self {
        Self::new()
    }
}

impl Tables {
    pub fn new() -> Self {
        let mut sinc = vec![0 as F; PHASES * 2 * HW];
        for ph in 0..PHASES {
            let frac = ph as f64 / PHASES as f64;
            for (i, tap) in sinc[ph * 2 * HW..(ph + 1) * 2 * HW].iter_mut().enumerate() {
                let t = frac + HW as f64 - 1.0 - i as f64; // k = k0 - HW + 1 + i, t = u - k
                *tap = if t == 0.0 {
                    1.0
                } else {
                    let a = PI * t;
                    (libm::sin(a) / a * (0.42 + 0.5 * libm::cos(a / HW as f64) + 0.08 * libm::cos(2.0 * a / HW as f64))) as F
                };
            }
        }
        let fft_tw = [512usize, 1024, 2048]
            .iter()
            .map(|&m| {
                let mut t = vec![0 as F; m];
                for k in 0..m / 2 {
                    let a = -2.0 * PI * k as f64 / m as f64;
                    t[2 * k] = libm::cos(a) as F;
                    t[2 * k + 1] = libm::sin(a) as F;
                }
                (m, t)
            })
            .collect();
        let d = |c| lte::dmrs(8, 24, c).expect("PSCCH DMRS");
        Tables { sinc, fft_tw, dft_tw: BTreeMap::new(), pscch_dmrs: [d(0), d(3), d(6), d(9)] }
    }

    pub(crate) fn pscch_dmrs(&self) -> &[Vec<F>; 4] {
        &self.pscch_dmrs
    }

    fn dft_tw(&mut self, m: usize) -> &[F] {
        self.dft_tw.entry(m).or_insert_with(|| {
            let mut t = vec![0 as F; 2 * m];
            for k in 0..m {
                let a = 2.0 * PI * k as f64 / m as f64;
                t[2 * k] = libm::cos(a) as F;
                t[2 * k + 1] = libm::sin(a) as F;
            }
            t
        })
    }
}

/// In-place radix-2 FFT (forward), n a power of two, `tw` from `Tables`.
fn fft(x: &mut [F], n: usize, tw: &[F]) {
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            x.swap(2 * i, 2 * j);
            x.swap(2 * i + 1, 2 * j + 1);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = n / len;
        let half = len / 2;
        for i in (0..n).step_by(len) {
            for k in 0..half {
                let (wr, wi) = (tw[2 * k * step], tw[2 * k * step + 1]);
                let (a, b) = (2 * (i + k), 2 * (i + k + half));
                let (br, bi) = (x[b], x[b + 1]);
                let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                x[b] = x[a] - vr;
                x[b + 1] = x[a + 1] - vi;
                x[a] += vr;
                x[a + 1] += vi;
            }
        }
        len <<= 1;
    }
}

/// Nibble IQ (I high, Q low, signed 4-bit) -> complex, mean removed.
pub fn iq(raw: &[u8], conj: bool) -> Vec<F> {
    let mut x = Vec::with_capacity(2 * raw.len());
    let (mut mr, mut mi) = (0f64, 0f64);
    let s4 = |v: u8| if v > 7 { v as F - 16.0 } else { v as F };
    for &v in raw {
        let (i, q) = (s4(v >> 4), s4(v & 15) * if conj { -1.0 } else { 1.0 });
        mr += i as f64;
        mi += q as f64;
        x.push(i);
        x.push(q);
    }
    let n = raw.len().max(1) as f64;
    let (mr, mi) = ((mr / n) as F, (mi / n) as F);
    for c in x.chunks_exact_mut(2) {
        c[0] -= mr;
        c[1] -= mi;
    }
    x
}

/// Little-endian signed 16-bit complex IQ (`cs16`) -> complex `f32`, mean removed and normalized
/// to nibble-comparable RMS (~4.0) while preserving full 16-bit dynamic range.
pub fn iq_cs16(raw: &[u8], conj: bool) -> Vec<F> {
    let n = raw.len() / 4;
    let mut x = Vec::with_capacity(2 * n);
    let (mut mr, mut mi) = (0f64, 0f64);
    let q_sign = if conj { -1.0 } else { 1.0 };
    for s in raw.chunks_exact(4) {
        let i = i16::from_le_bytes([s[0], s[1]]) as F;
        let q = i16::from_le_bytes([s[2], s[3]]) as F * q_sign;
        mr += i as f64;
        mi += q as f64;
        x.push(i);
        x.push(q);
    }
    let nf = n.max(1) as f64;
    let (mr, mi) = ((mr / nf) as F, (mi / nf) as F);
    let mut power = 0f64;
    for c in x.chunks_exact_mut(2) {
        c[0] -= mr;
        c[1] -= mi;
        power += (c[0] * c[0] + c[1] * c[1]) as f64;
    }
    let rms = libm::sqrt(power / nf).max(1e-6);
    let scale = (4.0 / rms) as F;
    for v in &mut x {
        *v *= scale;
    }
    x
}

/// Band-limited interpolation from fs to fs2 (always an upsampling here) with the polyphase table.
/// shortcut: windowed sinc, not scipy's long Kaiser filter; the CRCs show it is good enough.
fn resample(x: &[F], fs: f64, fs2: f64, t: &Tables) -> Vec<F> {
    let n = x.len() / 2;
    let m = libm::floor(n as f64 * fs2 / fs) as usize;
    let mut y = vec![0 as F; 2 * m];
    let step = fs / fs2;
    for j in 0..m {
        let u = j as f64 * step;
        let k0 = libm::floor(u) as isize;
        let ph = (((u - k0 as f64) * PHASES as f64) + 0.5) as usize;
        // rounding up to a whole sample moves the window by one
        let (k0, ph) = if ph >= PHASES { (k0 + 1, 0) } else { (k0, ph) };
        let taps = &t.sinc[ph * 2 * HW..(ph + 1) * 2 * HW];
        let first = k0 - HW as isize + 1;
        let (mut re, mut im) = (0 as F, 0 as F);
        if first >= 0 && (first as usize + 2 * HW) <= n {
            let xs = &x[2 * first as usize..2 * (first as usize + 2 * HW)];
            for (i, &w) in taps.iter().enumerate() {
                re += xs[2 * i] * w;
                im += xs[2 * i + 1] * w;
            }
        } else {
            for (i, &w) in taps.iter().enumerate() {
                let k = first + i as isize;
                if k < 0 || k as usize >= n {
                    continue;
                }
                re += x[2 * k as usize] * w;
                im += x[2 * k as usize + 1] * w;
            }
        }
        y[2 * j] = re;
        y[2 * j + 1] = im;
    }
    y
}

/// x *= exp(j 2 pi f n / fs), with a rotating phasor renormalised every 1024 samples.
fn mix(x: &mut [F], f: f64, fs: f64) {
    let w = 2.0 * PI * f / fs;
    for (blk, chunk) in x.chunks_mut(2048).enumerate() {
        let n0 = blk as f64 * 1024.0;
        let (mut c, mut s) = (libm::cos(w * n0), libm::sin(w * n0));
        let (dc, ds) = (libm::cos(w), libm::sin(w));
        for p in chunk.chunks_exact_mut(2) {
            let (re, im) = (p[0] as f64, p[1] as f64);
            p[0] = (re * c - im * s) as F;
            p[1] = (re * s + im * c) as F;
            (c, s) = (c * dc - s * ds, c * ds + s * dc);
        }
    }
}

/// One subframe found in a capture.
#[derive(Clone)]
pub struct Subframe {
    pub nfft: usize,
    pub k: isize,
    pub conj: bool,
    pub fs: u32,
    pub foff_hz: i32,
    fs2: f64,
    x: Vec<F>,
    sym_pos: [isize; 14],
    sym_cp: [isize; 14],
    pub cp_metric: f64,
    pub cfo: f64,
    pub t0cp: isize,
    pub t0: isize,
    /// FFT'd, fftshifted, phase-corrected symbol grids keyed by window start sample.
    cache: BTreeMap<isize, Vec<F>>,
    pub ffts: usize,
}

impl Subframe {
    pub fn new(raw: &[u8], fs: u32, foff_hz: i32, conj: bool, t: &Tables) -> Self {
        Self::from_iq(&iq(raw, conj), fs, foff_hz, conj, t)
    }

    pub fn new_cs16(raw: &[u8], fs: u32, foff_hz: i32, conj: bool, t: &Tables) -> Self {
        Self::from_iq(&iq_cs16(raw, conj), fs, foff_hz, conj, t)
    }

    fn from_iq(raw_iq: &[F], fs: u32, foff_hz: i32, conj: bool, t: &Tables) -> Self {
        let nfft = if fs as f64 <= 7.68e6 { 512 } else if fs as f64 <= 15.36e6 { 1024 } else { 2048 };
        let fs2 = DF * nfft as f64;
        let mut x = resample(raw_iq, fs as f64, fs2, t);
        // channel subcarrier k sits at (k + 1/2)*DF - foff in capture baseband; shift to integer bins
        let k = libm::round((foff_hz as f64 - 0.5 * DF) / DF) as isize;
        mix(&mut x, foff_hz as f64 - 0.5 * DF - k as f64 * DF, fs2);
        let n = nfft as isize;
        let (cp0, cp) = (160 * n / 2048, 144 * n / 2048);
        let (mut sym_pos, mut sym_cp, mut pos) = ([0isize; 14], [0isize; 14], 0isize);
        for l in 0..14 {
            let c = if l % 7 == 0 { cp0 } else { cp };
            sym_pos[l] = pos;
            sym_cp[l] = c;
            pos += c + n;
        }
        let mut sf = Subframe { nfft, k, conj, fs, foff_hz, fs2, x, sym_pos, sym_cp, cp_metric: 0.0, cfo: 0.0, t0cp: 0, t0: 0, cache: BTreeMap::new(), ffts: 0 };
        sf.timing(pos);
        sf
    }

    /// Subframe start maximising CP correlation over the symbols inside the capture; fractional CFO.
    fn timing(&mut self, sf_len: isize) {
        let n = self.nfft as isize;
        let l_len = (self.x.len() / 2) as isize;
        let cpmax = self.sym_cp[0];
        let x = &self.x;
        let ln = (l_len - n + 1).max(1) as usize;
        let (mut csr, mut csi) = (vec![0f64; ln], vec![0f64; ln]);
        for i in 0..(l_len - n).max(0) as usize {
            let (ar, ai) = (x[2 * (i + n as usize)] as f64, x[2 * (i + n as usize) + 1] as f64);
            let (br, bi) = (x[2 * i] as f64, x[2 * i + 1] as f64);
            csr[i + 1] = csr[i] + ar * br + ai * bi;
            csi[i + 1] = csi[i] + ai * br - ar * bi;
        }
        let mut en = vec![0f64; l_len as usize + 1];
        for i in 0..l_len as usize {
            en[i + 1] = en[i] + (x[2 * i] * x[2 * i] + x[2 * i + 1] * x[2 * i + 1]) as f64;
        }
        let (mut best, mut bar, mut bai, mut bt) = (-1f64, 0f64, 0f64, 0isize);
        for t in (-sf_len + 3 * (n + cpmax))..(l_len - 3 * (n + cpmax)) {
            let (mut ar, mut ai, mut e, mut cnt) = (0f64, 0f64, 0f64, 0);
            for l in 0..13 {
                let (a, c) = (t + self.sym_pos[l], self.sym_cp[l]);
                if a < 0 || a + c + n > l_len {
                    continue;
                }
                let (a, c, nu) = (a as usize, c as usize, n as usize);
                ar += csr[a + c] - csr[a];
                ai += csi[a + c] - csi[a];
                e += (en[a + c] - en[a] + en[a + nu + c] - en[a + nu]) / 2.0;
                cnt += 1;
            }
            if cnt >= 4 && e > 0.0 {
                let m = libm::hypot(ar, ai) / e;
                if m > best {
                    (best, bt, bar, bai) = (m, t, ar, ai);
                }
            }
        }
        self.cp_metric = best;
        self.cfo = libm::atan2(bai, bar) / (2.0 * PI * n as f64 / self.fs2);
        let (cfo, fs2) = (self.cfo, self.fs2);
        mix(&mut self.x, -cfo, fs2);
        self.t0cp = bt;
        self.t0 = bt;
    }

    pub fn set_t0(&mut self, t: isize) {
        self.t0 = t;
    }

    fn window(&self, l: usize) -> isize {
        self.t0 + self.sym_pos[l] + self.sym_cp[l]
    }

    /// Make sure the grids of symbols `ls` at the current t0 are computed.
    fn prepare(&mut self, ls: &[usize], t: &Tables) {
        let n = self.nfft;
        let l_len = (self.x.len() / 2) as isize;
        for &l in ls {
            let a = self.window(l);
            if a < 0 || a + n as isize > l_len || self.cache.contains_key(&a) {
                continue;
            }
            let mut buf = self.x[2 * a as usize..2 * (a as usize + n)].to_vec();
            fft(&mut buf, n, &t.fft_tw[&n]);
            self.ffts += 1;
            // the half-subcarrier shift restarts at each symbol's CP end (36.211 5.6) but was applied
            // as one continuous mix: undo the resulting per-symbol phase. A capture centred off the channel
            // (foff != 0) also carries its integer offset continuously: k + 1 bins more than a centred one (k = -1)
            let s = 1.0 / libm::sqrt(n as f64);
            let ph = PI * ((a * (1 + 2 * (self.k + 1))).rem_euclid(2 * n as isize)) as f64 / n as f64;
            let (cr, ci) = ((libm::cos(ph) * s) as F, (libm::sin(ph) * s) as F);
            let mut g = vec![0 as F; 2 * n];
            for k in 0..n {
                let src = (k + n / 2) % n; // fftshift
                let (re, im) = (buf[2 * src], buf[2 * src + 1]);
                g[2 * k] = re * cr - im * ci;
                g[2 * k + 1] = re * ci + im * cr;
            }
            self.cache.insert(a, g);
        }
    }

    /// Grid values for channel subcarriers kch0 .. kch0+count-1 (-600..599) in symbol l, if the
    /// symbol is inside the capture and `prepare`d.
    fn sub(&self, l: usize, kch0: isize, count: usize, delta: isize) -> Option<&[F]> {
        let g = self.cache.get(&self.window(l))?;
        let b = kch0 - self.k - delta + (self.nfft / 2) as isize;
        if b < 0 || b as usize + count > self.nfft {
            return None;
        }
        Some(&g[2 * b as usize..2 * (b as usize + count)])
    }

    /// Grid index of channel subcarrier kch0 for `count` subcarriers, if inside the FFT.
    pub(crate) fn bin(&self, kch0: isize, count: usize, delta: isize) -> Option<usize> {
        let b = kch0 - self.k - delta + (self.nfft / 2) as isize;
        (b >= 0 && b as usize + count <= self.nfft).then_some(b as usize)
    }

    /// (window start, whole f32 grid) of symbol l at the current t0, if `prepare`d.
    pub(crate) fn grid_of(&self, l: usize) -> Option<(isize, &[F])> {
        let a = self.window(l);
        self.cache.get(&a).map(|g| (a, &g[..]))
    }

    pub(crate) fn prepare_pub(&mut self, ls: &[usize], t: &Tables) {
        self.prepare(ls, t)
    }

    pub(crate) fn alignments_pub(&self) -> [isize; 27] {
        self.alignments()
    }

    pub(crate) fn occupied_prbs_pub(&mut self, t: &Tables) -> Vec<usize> {
        self.occupied_prbs(t)
    }

    /// Candidate t0 for every whole-symbol shift of the CP timing.
    fn alignments(&self) -> [isize; 27] {
        let per = (self.nfft + 144 * self.nfft / 2048) as isize;
        core::array::from_fn(|i| self.t0cp + (i as isize - 13) * per)
    }

    fn occupied_prbs(&mut self, t: &Tables) -> Vec<usize> {
        self.prepare(&(0..14).collect::<Vec<_>>(), t);
        let mut e = [0 as F; NRB];
        let mut inside = Vec::new();
        for (p, ep) in e.iter_mut().enumerate() {
            for l in 0..14 {
                if let Some(y) = self.sub(l, 12 * p as isize - 600, 12, 0) {
                    *ep += y.iter().map(|v| v * v).sum::<F>() / 12.0;
                }
            }
            if *ep > 0.0 {
                inside.push(*ep);
            }
        }
        if inside.is_empty() {
            return Vec::new();
        }
        inside.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
        let floor = prb_noise_floor(&inside);
        let thr = floor * libm::pow(10.0, 0.6) as F;
        (0..NRB).filter(|&p| e[p] > 0.0 && e[p] > thr).collect()
    }
}

/// Estimate the per-PRB thermal noise floor from sorted positive PRB energies.
/// Wideband C-V2X grants (e.g. 50-70 PRB MAP frames or concurrent transmitters)
/// lift the median into the signal; the 25th percentile stays in the noise floor
/// while avoiding 20 MS/s band-edge filter tilt that can trigger false PRBs.
pub(crate) fn prb_noise_floor<T: Copy>(sorted_inside: &[T]) -> T {
    sorted_inside[sorted_inside.len() / 4]
}

/// (score, prb, ncs index, delta) by non-coherent DMRS correlation.
fn find_pscch(sf: &Subframe, prbs: &[usize], t: &Tables) -> Option<(F, usize, usize, isize)> {
    let mut best: Option<(F, usize, usize, isize)> = None;
    for delta in -8..=8 {
        for &prb in prbs {
            let ys: [Option<&[F]>; 4] = core::array::from_fn(|i| sf.sub(DMRS_SYMS[i], 12 * prb as isize - 600, 24, delta));
            let got = ys.iter().flatten().count();
            let e: F = ys.iter().flatten().map(|y| y.iter().map(|v| v * v).sum::<F>()).sum();
            if got < 2 || e <= 0.0 {
                continue;
            }
            for (c, d) in t.pscch_dmrs.iter().enumerate() {
                let score = crate::num::dmrs_score::<F>(&ys, d, e as f64) as F;
                if best.map_or(true, |b| score > b.0) {
                    best = Some((score, prb, c, delta));
                }
            }
        }
    }
    best
}

/// ZF equalization: one frequency response averaged over the DMRS symbols times a linear phase ramp
/// in time (residual CFO) fitted from the DMRS; the per-symbol step is known modulo 2 pi / 3 (DMRS
/// are 3 symbols apart), so `alias` picks the branch. z per DATA_SYMS entry (None = not available),
/// or None if no DMRS symbol is in the capture.
fn equalize(sf: &Subframe, kch0: isize, count: usize, dmrs: &[Vec<F>; 4], delta: isize, alias: i32) -> Option<Vec<Option<Vec<F>>>> {
    let mut hs_by: [Option<Vec<F>>; 4] = Default::default();
    let mut have = Vec::new();
    for i in 0..4 {
        let Some(y) = sf.sub(DMRS_SYMS[i], kch0, count, delta) else { continue };
        let d = &dmrs[i];
        let mut h = vec![0 as F; 2 * count];
        for k in 0..count {
            h[2 * k] = y[2 * k] * d[2 * k] + y[2 * k + 1] * d[2 * k + 1];
            h[2 * k + 1] = y[2 * k + 1] * d[2 * k] - y[2 * k] * d[2 * k + 1];
        }
        hs_by[i] = Some(h);
        have.push(i);
    }
    if have.is_empty() {
        return None;
    }
    let (mut step_sum, mut steps) = (0f64, 0);
    for w in have.windows(2) {
        let (a, b) = (hs_by[w[0]].as_ref()?, hs_by[w[1]].as_ref()?);
        let (mut re, mut im) = (0f64, 0f64);
        for k in 0..count {
            re += (a[2 * k] * b[2 * k] + a[2 * k + 1] * b[2 * k + 1]) as f64;
            im += (a[2 * k] * b[2 * k + 1] - a[2 * k + 1] * b[2 * k]) as f64;
        }
        step_sum += libm::atan2(im, re) / (DMRS_SYMS[w[1]] - DMRS_SYMS[w[0]]) as f64;
        steps += 1;
    }
    let w = if steps > 0 { step_sum / steps as f64 } else { 0.0 } + alias as f64 * 2.0 * PI / 3.0;
    let mut h = vec![0 as F; 2 * count];
    let nh = have.len() as F;
    for &i in &have {
        let hi = hs_by[i].as_ref()?;
        let (c, s) = (libm::cos(-w * DMRS_SYMS[i] as f64) as F, libm::sin(-w * DMRS_SYMS[i] as f64) as F);
        for k in 0..count {
            h[2 * k] += (hi[2 * k] * c - hi[2 * k + 1] * s) / nh;
            h[2 * k + 1] += (hi[2 * k] * s + hi[2 * k + 1] * c) / nh;
        }
    }
    let hw: isize = 4;
    let mut hs = vec![0 as F; 2 * count]; // 9-tap moving average, edges padded
    for k in 0..count {
        for j in -hw..=hw {
            let q = (k as isize + j).clamp(0, count as isize - 1) as usize;
            hs[2 * k] += h[2 * q] / (2 * hw + 1) as F;
            hs[2 * k + 1] += h[2 * q + 1] / (2 * hw + 1) as F;
        }
    }
    // MMSE instead of ZF: noise variance per subcarrier from the DMRS residual around the smoothed
    // response, then the usual unbiasing so the constellation keeps unit scale
    let mut nv = 0f64;
    {
        for &i in &have {
            let hi = hs_by[i].as_ref()?;
            let (c, s) = (libm::cos(-w * DMRS_SYMS[i] as f64) as F, libm::sin(-w * DMRS_SYMS[i] as f64) as F);
            for k in 0..count {
                let (r, im) = (hi[2 * k] * c - hi[2 * k + 1] * s - hs[2 * k], hi[2 * k] * s + hi[2 * k + 1] * c - hs[2 * k + 1]);
                nv += (r * r + im * im) as f64;
            }
        }
        nv /= (have.len() * count) as f64;
    }
    let nv = nv as F;
    let bias = (0..count).map(|k| { let p = hs[2 * k] * hs[2 * k] + hs[2 * k + 1] * hs[2 * k + 1]; p / (p + nv) }).sum::<F>() / count as F;
    let mut out = Vec::with_capacity(DATA_SYMS.len());
    for &l in &DATA_SYMS {
        let y = match sf.sub(l, kch0, count, delta) {
            Some(y) if l != 13 => y,
            _ => {
                out.push(None);
                continue;
            }
        };
        let (c, s) = (libm::cos(w * l as f64) as F, libm::sin(w * l as f64) as F);
        let mut z = vec![0 as F; 2 * count];
        for k in 0..count {
            let (hr, hi) = (hs[2 * k] * c - hs[2 * k + 1] * s, hs[2 * k] * s + hs[2 * k + 1] * c);
            let den = (hr * hr + hi * hi + nv) * bias + 1e-30;
            z[2 * k] = (y[2 * k] * hr + y[2 * k + 1] * hi) / den;
            z[2 * k + 1] = (y[2 * k + 1] * hr - y[2 * k] * hi) / den;
        }
        out.push(Some(z));
    }
    Some(out)
}

/// Per data symbol: IDFT (undo transform precoding) and LLRs clipped to +-20; missing symbols give
/// zeros. shortcut: direct O(M^2) IDFT (M = 2^a 3^b 5^c); fine for the 2-sub-channel allocations
/// seen, slow for full-band ones: a mixed-radix FFT would fix that.
fn demod(zs: &[Option<Vec<F>>], m: usize, qm: usize, t: &mut Tables) -> Vec<F> {
    let tw = t.dft_tw(m).to_vec();
    let mut llr = vec![0 as F; zs.len() * m * qm];
    let sc = 1.0 / libm::sqrt(m as f64) as F;
    let a = libm::sqrt(10.0) as F;
    for (s, z) in zs.iter().enumerate() {
        let Some(z) = z else { continue };
        for n in 0..m {
            let (mut re, mut im) = (0 as F, 0 as F);
            let mut idx = 0;
            for k in 0..m {
                let (c, si) = (tw[2 * idx], tw[2 * idx + 1]);
                re += z[2 * k] * c - z[2 * k + 1] * si;
                im += z[2 * k] * si + z[2 * k + 1] * c;
                idx += n;
                if idx >= m {
                    idx -= m;
                }
            }
            let (re, im) = (re * sc, im * sc);
            let o = (s * m + n) * qm;
            if qm == 2 {
                let f = (2.0 * libm::sqrt(2.0)) as F;
                llr[o] = f * re;
                llr[o + 1] = f * im;
            } else {
                let (i, q, f) = (re * a, im * a, 2.0 / a);
                llr[o] = f * i;
                llr[o + 1] = f * q;
                llr[o + 2] = f * (2.0 - i.abs());
                llr[o + 3] = f * (2.0 - q.abs());
            }
            for v in &mut llr[o..o + qm] {
                *v = v.clamp(-20.0, 20.0);
            }
        }
    }
    llr
}

fn descramble(llr: &mut [F], c_init: u32) {
    let c = lte::gold(c_init, llr.len());
    for (v, c) in llr.iter_mut().zip(c) {
        if c != 0 {
            *v = -*v;
        }
    }
}

/// A successful PSCCH decode.
pub struct Sci {
    pub sf: Subframe,
    pub sci: [u8; 32],
    pub n_id_x: u32,
    pub prb: usize,
    pub ncs: usize,
    pub delta: isize,
    pub t0: isize,
    pub score: F,
}

fn decode_pscch(sf: &Subframe, prb: usize, ncs_idx: usize, delta: isize, t: &mut Tables) -> Option<([u8; 32], u32)> {
    let d = t.pscch_dmrs[ncs_idx].clone();
    let dm = [d.clone(), d.clone(), d.clone(), d];
    for alias in [0, 1, -1] {
        let zs = equalize(sf, 12 * prb as isize - 600, 24, &dm, delta, alias)?;
        let mut llr = demod(&zs, 24, 2, t);
        descramble(&mut llr, 510);
        let c = lte::tbcc_decode(&lte::cc_rate_dematch(&lte::deinterleave(&llr, 2, 10), 48));
        if lte::crc(&c, lte::CRC16) == 0 {
            let mut sci = [0u8; 32];
            sci.copy_from_slice(&c[..32]);
            return Some((sci, lte::bits_to_int(&c[32..48])));
        }
    }
    None
}

/// Both IQ orientations, every whole-symbol alignment whose DMRS score is near the best one (shifts
/// of 3 symbols also correlate), stopping at the first CRC pass.
pub fn receive_sci(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables) -> Option<Sci> {
    receive_sci_at(raw, fs, foff_hz, t, false)
}

/// Same as `receive_sci`, taking little-endian `cs16` bytes directly without 4-bit quantization.
pub fn receive_sci_cs16(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables) -> Option<Sci> {
    receive_scis_inner(raw, fs, foff_hz, t, false, true, 1).into_iter().next()
}

/// Like `receive_sci`, but continues searching uncovered occupied sub-channels in the same
/// subframe to decode overlapping transmissions from multiple transmitters.
pub fn receive_all_scis(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables) -> Vec<Sci> {
    receive_scis_inner(raw, fs, foff_hz, t, false, false, 5)
}

/// Multi-SCI search directly over little-endian `cs16` IQ bytes.
pub fn receive_all_scis_cs16(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables) -> Vec<Sci> {
    receive_scis_inner(raw, fs, foff_hz, t, false, true, 5)
}

/// `receive_sci`; `gapfree`: an ESPsoup V2XC window (`Record::gapfree`), which opens 60 us before the burst's onset in
/// the non-conjugated orientation, so only subframe starts within a symbol of that are searched. On the 2026-12-05
/// drives 99% of V2XC decodes started there; searching only those took 10.0 ms per capture against 17.0 (Mac) and
/// decoded 2,106 of 2,116 transport blocks.
pub fn receive_sci_at(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables, gapfree: bool) -> Option<Sci> {
    receive_scis_inner(raw, fs, foff_hz, t, gapfree, false, 1).into_iter().next()
}

fn candidate_pscch_prbs(sources: &[usize], excluded: Option<&[bool; NRB]>) -> Vec<usize> {
    let mut cand = alloc::collections::BTreeSet::new();
    for &p in sources {
        for d in -10isize..=2 {
            let q = p as isize + d;
            if q >= 0 && q < NRB as isize - 1 {
                let qu = q as usize;
                if excluded.is_none_or(|ex| !ex[qu] && !ex[qu + 1]) {
                    cand.insert(qu);
                }
            }
        }
    }
    if cand.is_empty() && excluded.is_none() {
        cand.extend(0..NRB - 1);
    }
    cand.into_iter().collect()
}

fn mark_covered_prbs(sci: &Sci, covered: &mut [bool; NRB]) {
    let m = sci.prb / SUBSIZE;
    let f = sci_fields(&sci.sci);
    let len = riv_decode(f[2]).map_or(1, |(_, l)| l);
    let start = (m * SUBSIZE).min(NRB);
    let end = ((m + len) * SUBSIZE).min(NRB);
    for slot in &mut covered[start..end] {
        *slot = true;
    }
}

fn search_subframe(mut sf: Subframe, gapfree: bool, t: &mut Tables, max_scis: usize) -> Vec<Sci> {
    let occupied = sf.occupied_prbs(t);
    let prbs = candidate_pscch_prbs(&occupied, None);
    let mut tops = Vec::new(); // score, prb, ncs, delta, t0
    let mut smax = 0 as F;
    let fs2 = 30.72e6 * sf.nfft as f64 / 2048.0;
    for t0 in sf.alignments() {
        if gapfree && !(-15.0..=135.0).contains(&(t0 as f64 / fs2 * 1e6)) {
            continue; // window start + 60 us, +- one 71 us symbol
        }
        sf.set_t0(t0);
        sf.prepare(&DMRS_SYMS, t); // DMRS-first: only these 4 symbols are needed for the search
        if let Some(b) = find_pscch(&sf, &prbs, t) {
            tops.push((b.0, b.1, b.2, b.3, t0));
            smax = smax.max(b.0);
        }
    }
    tops.sort_by(|p, q| q.0.partial_cmp(&p.0).unwrap_or(core::cmp::Ordering::Equal));
    let mut first = None;
    for (score, prb, ncs, delta, t0) in tops {
        if score < 0.3 * smax {
            break;
        }
        sf.set_t0(t0);
        sf.prepare(&DATA_SYMS, t);
        if let Some((sci, n_id_x)) = decode_pscch(&sf, prb, ncs, delta, t) {
            first = Some(Sci { sf: sf.clone(), sci, n_id_x, prb, ncs: ncs * 3, delta, t0, score });
            break;
        }
    }
    let Some(first_sci) = first else {
        return Vec::new();
    };
    let mut out = vec![first_sci];
    if max_scis > 1 {
        decode_additional_scis(&mut sf, &occupied, t, max_scis - 1, &mut out);
    }
    out
}

fn decode_additional_scis(
    sf: &mut Subframe,
    occupied: &[usize],
    t: &mut Tables,
    budget: usize,
    out: &mut Vec<Sci>,
) {
    let mut covered = [false; NRB];
    let mut tried = [false; NRB];
    for sci in out.iter() {
        mark_covered_prbs(sci, &mut covered);
        tried[sci.prb] = true;
    }
    let per = (sf.nfft + 144 * sf.nfft / 2048) as isize;
    let first_t0 = out[0].t0;
    let alignments = sf.alignments();
    let t0_cands: Vec<isize> = [first_t0, first_t0 - per, first_t0 + per]
        .into_iter()
        .filter(|t0| alignments.contains(t0))
        .collect();

    for _ in 0..budget {
        let uncovered: Vec<usize> = occupied
            .iter()
            .copied()
            .filter(|&p| p < NRB && !covered[p])
            .collect();
        if uncovered.is_empty() {
            break;
        }
        let mut combined_excl = [false; NRB];
        for i in 0..NRB {
            combined_excl[i] = covered[i] || tried[i];
        }
        let rem_prbs = candidate_pscch_prbs(&uncovered, Some(&combined_excl));
        if rem_prbs.is_empty() {
            break;
        }
        let mut extra_tops = Vec::new();
        for &t0 in &t0_cands {
            sf.set_t0(t0);
            sf.prepare(&DMRS_SYMS, t);
            if let Some(b) = find_pscch(sf, &rem_prbs, t) {
                extra_tops.push((b.0, b.1, b.2, b.3, t0));
            }
        }
        extra_tops.sort_by(|p, q| q.0.partial_cmp(&p.0).unwrap_or(core::cmp::Ordering::Equal));
        let mut found_one = false;
        for (score, prb, ncs, delta, t0) in extra_tops {
            if score < 0.20 {
                break;
            }
            tried[prb] = true;
            sf.set_t0(t0);
            sf.prepare(&DATA_SYMS, t);
            if let Some((sci, n_id_x)) = decode_pscch(sf, prb, ncs, delta, t) {
                let is_dup = out.iter().any(|s| s.prb == prb && s.n_id_x == n_id_x && s.t0 == t0);
                if !is_dup {
                    let s = Sci { sf: sf.clone(), sci, n_id_x, prb, ncs: ncs * 3, delta, t0, score };
                    mark_covered_prbs(&s, &mut covered);
                    out.push(s);
                    found_one = true;
                    break;
                }
            }
        }
        if !found_one {
            break;
        }
    }
}

fn receive_scis_inner(
    raw: &[u8],
    fs: u32,
    foff_hz: i32,
    t: &mut Tables,
    gapfree: bool,
    is_cs16: bool,
    max_scis: usize,
) -> Vec<Sci> {
    for conj in [false, true] {
        if gapfree && conj {
            break;
        }
        let sf = if is_cs16 {
            Subframe::new_cs16(raw, fs, foff_hz, conj, t)
        } else {
            Subframe::new(raw, fs, foff_hz, conj, t)
        };
        let scis = search_subframe(sf, gapfree, t, max_scis);
        if !scis.is_empty() {
            return scis;
        }
    }
    Vec::new()
}

/// 36.213 14.1.1.4C: RIV -> (start sub-channel, length).
pub fn riv_decode(riv: u32) -> Option<(usize, usize)> {
    let n = NSUB;
    for l in 1..=n {
        for s in 0..=n - l {
            let r = if l - 1 <= n / 2 { n * (l - 1) + s } else { n * (n - l + 1) + n - 1 - s };
            if r == riv as usize {
                return Some((s, l));
            }
        }
    }
    None
}

fn valid_dft(mut n: usize) -> bool {
    for p in [2, 3, 5] {
        while n % p == 0 {
            n /= p;
        }
    }
    n == 1
}

/// SCI format 1 fields for 10 sub-channels: priority, reservation, freqRes, timeGap, mcs, retx.
pub fn sci_fields(s: &[u8; 32]) -> [u32; 6] {
    let f = |a: usize, n: usize| lte::bits_to_int(&s[a..a + n]);
    [f(0, 3), f(3, 4), f(7, 6), f(13, 4), f(17, 5), f(22, 1)]
}

pub(crate) fn pssch_dmrs(nx: u32, nssf: usize, msc: usize, relative: bool) -> Option<[Vec<F>; 4]> {
    let (fss, ncs) = ((nx as usize / 16) % 30, (nx as usize / 2) % 8);
    let ns: [usize; 4] = core::array::from_fn(|m| if relative { m } else { 4 * nssf + m });
    let fgh = lte::group_hop_fgh(nx, &ns);
    let mut d: [Vec<F>; 4] = Default::default();
    for i in 0..4 {
        d[i] = lte::dmrs((fgh[i] + fss) % 30, msc, ncs)?;
        if nx % 2 == 1 && i % 2 == 1 {
            d[i].iter_mut().for_each(|v| *v = -*v); // OCC [+1 -1 +1 -1]
        }
    }
    Some(d)
}

/// Everything a scheduled (SPS) capture of the same transmission would already know from an earlier
/// SCI: where the subframe starts, the frequency correction, the PSSCH allocation and the codec
/// parameters. Lets `fx::decode_known` skip the blind search.
#[derive(Clone, Debug)]
pub struct Sched {
    pub fs: u32,
    pub foff_hz: i32,
    pub conj: bool,
    pub nfft: usize,
    /// integer subcarrier shift (`Subframe::k`) and the fractional CFO estimated by CP correlation
    pub k: isize,
    pub cfo: f64,
    /// subframe start in resampled samples, and the integer frequency offset of the PSCCH search
    pub t0: isize,
    pub delta: isize,
    pub kch0: isize,
    pub msc: usize,
    pub qm: usize,
    /// transport block size in bits
    pub a: usize,
    pub nx: u32,
    pub dmrs_nssf: usize,
    pub dmrs_rel: bool,
    pub nssf: usize,
    pub rv: usize,
    pub alias: i32,
}

/// Transport block bytes for a decoded SCI, or None.
pub fn decode_pssch(r: &mut Sci, t: &mut Tables) -> Option<Vec<u8>> {
    decode_pssch_sched(r, t).map(|(tb, _)| tb)
}

/// `decode_pssch`, also returning the parameters that decoded it.
pub fn decode_pssch_sched(r: &mut Sci, t: &mut Tables) -> Option<(Vec<u8>, Sched)> {
    let (base, dm, nssfs, rvs) = pssch_plan(r, t)?;
    let sf = &r.sf;
    let (kch0, msc, qm, a, nx, delta) = (base.kch0, base.msc, base.qm, base.a, base.nx, base.delta);
    for alias in [0, 1, -1] {
        let zs = equalize(sf, kch0, msc, &dm, delta, alias)?;
        let llr = demod(&zs, msc, qm, t);
        for nssf in nssfs.clone() {
            let mut l2 = llr.clone();
            descramble(&mut l2, nx.wrapping_mul(1 << 14).wrapping_add(nssf as u32 * (1 << 9)).wrapping_add(510));
            let l2 = lte::deinterleave(&l2, qm, 10);
            for rv in rvs {
                if let Some(bits) = turbo::decode_tb(&l2, a, qm, rv, 8) {
                    let mut tb = vec![0u8; a / 8];
                    for (i, &b) in bits.iter().enumerate() {
                        tb[i / 8] |= b << (7 - i % 8);
                    }
                    return Some((tb, Sched { nssf, rv, alias, ..base }));
                }
            }
        }
    }
    None
}

/// One PSSCH transmission's soft values, kept when it did not decode alone, for combining with the other transmission of
/// the same transport block (SCI format 1: a first transmission and, timeGap subframes later, a retransmission).
#[derive(Clone, Debug)]
pub struct SoftCopy {
    /// subframe start, microseconds on the capture clock
    pub t_us: i64,
    pub retx: u32,
    pub gap_ms: u32,
    /// transport block bits, modulation order, sub-channels
    pub a: usize,
    pub qm: usize,
    pub len: usize,
    pub soft: Vec<Vec<F>>,
}

/// Soft buffer of the transmission at its most likely decode parameters (no alias, the DMRS's nssf, the rv this SCI
/// implies), or None when the nssf is not known (relative DMRS) or the plan fails.
pub fn pssch_soft(r: &mut Sci, t: &mut Tables, t_us: i64) -> Option<SoftCopy> {
    let (base, dm, nssfs, rvs) = pssch_plan(r, t)?;
    if nssfs.start() != nssfs.end() {
        return None;
    }
    let f = sci_fields(&r.sci);
    let (_, len) = riv_decode(f[2])?;
    let zs = equalize(&r.sf, base.kch0, base.msc, &dm, base.delta, 0)?;
    let mut llr = demod(&zs, base.msc, base.qm, t);
    descramble(&mut llr, base.nx.wrapping_mul(1 << 14).wrapping_add(base.nssf as u32 * (1 << 9)).wrapping_add(510));
    let l2 = lte::deinterleave(&llr, base.qm, 10);
    let soft = turbo::soft_buffer(&l2, base.a, base.qm, rvs[0])?;
    let t_us = t_us + libm::round(r.t0 as f64 * 1e6 / r.sf.fs2) as i64;
    Some(SoftCopy { t_us, retx: f[5], gap_ms: f[3], a: base.a, qm: base.qm, len, soft })
}

/// The PSSCH decode setup shared by the f32 and fixed-point receivers: allocation, MCS, DMRS
/// (nssf by differential correlation), and the scrambling-nssf and rv candidates to try.
#[allow(clippy::type_complexity)]
pub fn pssch_plan(r: &mut Sci, t: &mut Tables) -> Option<(Sched, [Vec<F>; 4], core::ops::RangeInclusive<usize>, [usize; 2])> {
    r.sf.set_t0(r.t0);
    r.sf.prepare(&DATA_SYMS, t);
    r.sf.prepare(&DMRS_SYMS, t);
    let sf = &r.sf;
    let f = sci_fields(&r.sci);
    let (_, len) = riv_decode(f[2])?;
    let m = r.prb / SUBSIZE;
    let p0 = SUBSIZE * m + 2;
    let mut nprb = (SUBSIZE * len).checked_sub(2)?; // adjacent PSCCH: beta = 2
    while nprb > 0 && !valid_dft(nprb) {
        nprb -= 1;
    }
    if nprb == 0 {
        return None;
    }
    let (msc, kch0) = (12 * nprb, 12 * p0 as isize - 600);
    let (qm, _) = turbo::mcs_to_qm_itbs(f[4])?; // reserved MCS: not a decodable SCI
    let a = turbo::tbs(f[4], nprb)?;
    let (nx, delta) = (r.n_id_x, r.delta);
    // nssf (and the ns convention) by differential DMRS correlation, insensitive to timing slope
    let ys: [Option<&[F]>; 4] = core::array::from_fn(|i| sf.sub(DMRS_SYMS[i], kch0, msc, delta));
    let (mut best, mut best_nssf, mut best_rel) = (0f64, 0usize, false);
    for pass in 0..11 {
        let rel = pass == 10;
        let d = pssch_dmrs(nx, if rel { 0 } else { pass }, msc, rel)?;
        let (mut score, mut got) = (0f64, 0);
        for (i, y) in ys.iter().enumerate() {
            let Some(y) = y else { continue };
            let di = &d[i];
            let (mut pr0r, mut pr0i, mut re, mut im, mut e) = (0f64, 0f64, 0f64, 0f64, 0f64);
            for k in 0..msc {
                let (yr, yi, dr, dim) = (y[2 * k] as f64, y[2 * k + 1] as f64, di[2 * k] as f64, di[2 * k + 1] as f64);
                let (pr, pi) = (yr * dr + yi * dim, yi * dr - yr * dim);
                if k > 0 {
                    re += pr0r * pr + pr0i * pi;
                    im += pr0r * pi - pr0i * pr;
                }
                (pr0r, pr0i) = (pr, pi);
                e += yr * yr + yi * yi;
            }
            score += libm::hypot(re, im) / (e + 1e-12);
            got += 1;
        }
        if got == 0 {
            return None;
        }
        score /= got as f64;
        if score > best {
            (best, best_nssf, best_rel) = (score, if rel { 0 } else { pass }, rel);
        }
    }
    let dm = pssch_dmrs(nx, best_nssf, msc, best_rel)?;
    let rvs = if f[5] == 0 { [0, 2] } else { [2, 0] };
    let nssfs = if best_rel { 0..=9 } else { best_nssf..=best_nssf }; // scrambling needs nssf
    let base = Sched { fs: sf.fs, foff_hz: sf.foff_hz, conj: sf.conj, nfft: sf.nfft, k: sf.k, cfo: sf.cfo, t0: r.t0, delta,
        kch0, msc, qm, a, nx, dmrs_nssf: best_nssf, dmrs_rel: best_rel, nssf: best_nssf, rv: rvs[0], alias: 0 };
    Some((base, dm, nssfs, rvs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prb_noise_floor_handles_wideband_occupancy() {
        // 50 noise PRBs (around 1.0, with slight band-edge rolloff down to 0.7)
        // + 50 signal PRBs (+14 dB = 25.0). Median would be ~13.0, lifting +6 dB
        // threshold to ~52.0 and hiding all 50 signal PRBs.
        let mut inside = Vec::with_capacity(100);
        for _ in 0..4 {
            inside.push(0.7f32);
        }
        for _ in 0..46 {
            inside.push(1.0f32);
        }
        for _ in 0..50 {
            inside.push(25.0f32);
        }
        let floor = prb_noise_floor(&inside);
        let thr = floor * libm::pow(10.0, 0.6) as f32;
        assert!((floor - 1.0).abs() < 1e-6, "floor={floor}");
        assert!(thr < 25.0 && thr > 1.0, "thr={thr}");

        // Even at 70% PRB occupancy, the 25th percentile stays in noise.
        let mut wide = vec![1.0f32; 30];
        wide.extend(core::iter::repeat(25.0f32).take(70));
        assert!((prb_noise_floor(&wide) - 1.0).abs() < 1e-6);

        // Small slices never panic.
        assert_eq!(prb_noise_floor(&[42.0f32]), 42.0);
    }
}
