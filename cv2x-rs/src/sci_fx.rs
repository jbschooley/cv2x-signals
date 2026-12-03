//! Fixed-point SCI (PSCCH) receiver: the part an ESP32-C5 (RV32IMAC, no FPU) would run to learn
//! each roadside unit's reservations and schedule captures on them.
//!
//! Datapath: symbol grids as Q15 with one block exponent per OFDM symbol (what a block-floating-
//! point FFT outputs) -> integer DMRS correlation search (i16 x i16 -> i64) -> integer channel
//! estimate, 5-tap smoothing and ZF (one integer division per subcarrier) -> Q15 24-point DFT ->
//! i16 LLRs -> i32-metric Viterbi. Scalar float remains only per candidate: the CFO phase step
//! (atan2 of an integer correlation, then cos/sin of 14 angles) and the final score ratio; on the
//! ESP32 those are a handful of soft-float or CORDIC operations per capture.
//!
//! shortcut: the front end (resample, FFT, CP timing) is still the f32 `Subframe`; its grids are
//! quantized here. An ESP32 build needs that front end in fixed point too (block-float radix-2 FFT,
//! integer polyphase resampler): see the crate notes.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::PI;

use crate::lte;
use crate::num::{cdot_conj, energy, Q15, Sample};
use crate::phy::{Subframe, Tables, DATA_SYMS, DMRS_SYMS, NRB};

/// Q15 grids keyed by window start, with each window's block exponent (value = q * 2^exp).
#[derive(Default)]
struct QGrids {
    g: BTreeMap<isize, (Vec<Q15>, i32)>,
}

impl QGrids {
    /// Quantize the f32 grid of symbol `l` at the subframe's current t0 (once per window).
    fn get<'a>(&'a mut self, sf: &Subframe, l: usize) -> Option<(&'a [Q15], i32)> {
        let (a, g) = sf.grid_of(l)?;
        let e = self.g.entry(a).or_insert_with(|| {
            let mx = g.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-30);
            // leave 1 bit of headroom: max magnitude lands in [0.25, 0.5) of full scale
            let exp = libm::ceilf(libm::log2f(mx)) as i32 + 1;
            let s = libm::exp2f(-exp as f32);
            (g.iter().map(|&v| Q15::from_f32(v * s)).collect(), exp)
        });
        Some((&e.0, e.1))
    }
}

/// Q15 symbol grids at the current t0 (value = q * 2^exp, exp per symbol), from either front end.
trait Grids {
    /// Make symbols `ls` at the current t0 available to `sub`.
    fn prepare(&mut self, ls: &[usize]);
    /// Channel subcarriers kch0 .. kch0+count-1 of symbol l at frequency offset delta (same index
    /// math as `Subframe::sub`), with the symbol's block exponent.
    fn sub(&self, l: usize, kch0: isize, count: usize, delta: isize) -> Option<(&[Q15], i32)>;
}

/// The f32 `Subframe` front end, its grids quantized once per window.
struct F32Grids<'a> {
    sf: Subframe,
    q: QGrids,
    t: &'a Tables,
}

impl Grids for F32Grids<'_> {
    fn prepare(&mut self, ls: &[usize]) {
        self.sf.prepare_pub(ls, self.t);
        for &l in ls {
            let _ = self.q.get(&self.sf, l);
        }
    }

    fn sub(&self, l: usize, kch0: isize, count: usize, delta: isize) -> Option<(&[Q15], i32)> {
        let b = self.sf.bin(kch0, count, delta)?;
        let (a, _) = self.sf.grid_of(l)?;
        let (g, e) = self.q.g.get(&a)?;
        Some((&g[2 * b..2 * (b + count)], *e))
    }
}

/// Q15 copies of the 4 PSCCH DMRS sequences (|d| = 1 scaled to 0.99).
fn pscch_dmrs_q(t: &Tables) -> [Vec<Q15>; 4] {
    core::array::from_fn(|c| t.pscch_dmrs()[c].iter().map(|&v| Q15::from_f32(v * 0.99)).collect())
}

/// Best (score, prb, ncs index, delta) by integer non-coherent DMRS correlation.
fn find_pscch_fx<G: Grids>(g: &G, prbs: &[usize], dq: &[Vec<Q15>; 4], deltas: core::ops::RangeInclusive<isize>, ops: &mut u64) -> Option<(f64, usize, usize, isize)> {
    let mut best: Option<(f64, usize, usize, isize)> = None;
    for delta in deltas {
        for &prb in prbs {
            let ys: [Option<(&[Q15], i32)>; 4] = core::array::from_fn(|i| g.sub(DMRS_SYMS[i], 12 * prb as isize - 600, 24, delta));
            let got = ys.iter().flatten().count();
            if got < 2 {
                continue;
            }
            // per-symbol block exponents fold into the float conversion of the (few) accumulators
            // 2^(2 ex) by scalbn: exact, and no soft-float exp2 per candidate on the ESP32
            let e: f64 = ys.iter().flatten().map(|(y, ex)| Q15::acc_f64(energy(y, 24)) * libm::scalbn(1.0, 2 * *ex)).sum();
            *ops += 48 * got as u64;
            if e <= 0.0 {
                continue;
            }
            for (c, d) in dq.iter().enumerate() {
                let mut sum = 0f64;
                for (y, ex) in ys.iter().flatten() {
                    let (re, im) = cdot_conj(y, d, 24);
                    let s = libm::scalbn(1.0, 2 * *ex);
                    let (re, im) = (Q15::acc_f64(re), Q15::acc_f64(im));
                    sum += (re * re + im * im) * s;
                }
                *ops += 4 * 24 * got as u64;
                let score = sum / (e * 24.0);
                if best.map_or(true, |bb| score > bb.0) {
                    best = Some((score, prb, c, delta));
                }
            }
        }
    }
    best
}

/// Round-to-nearest Q15 multiply of two i16 values.
#[inline]
fn qmul(a: i32, b: i32) -> i32 {
    (a * b + (1 << 14)) >> 15
}

/// Fixed-point equalize + DFT24 + QPSK LLRs for the PSCCH at (prb, ncs, delta, alias).
/// LLRs are i16 in units of 1/4096 of a unit-amplitude symbol (the Viterbi is scale invariant).
fn pscch_llr_fx<G: Grids>(g: &G, prb: usize, d: &[Q15], delta: isize, alias: i32, tw: &[Q15]) -> Option<Vec<i16>> {
    let kch0 = 12 * prb as isize - 600;
    // per-DMRS-symbol LS estimate h = y * conj(d), all brought to the largest block exponent
    let mut hs: [Option<(Vec<i32>, i32)>; 4] = Default::default();
    for (i, h) in hs.iter_mut().enumerate() {
        let Some((y, e)) = g.sub(DMRS_SYMS[i], kch0, 24, delta) else { continue };
        let mut v = vec![0i32; 48];
        for k in 0..24 {
            let (yr, yi, dr, di) = (y[2 * k].0 as i32, y[2 * k + 1].0 as i32, d[2 * k].0 as i32, d[2 * k + 1].0 as i32);
            v[2 * k] = qmul(yr, dr) + qmul(yi, di);
            v[2 * k + 1] = qmul(yi, dr) - qmul(yr, di);
        }
        *h = Some((v, e));
    }
    let have: Vec<usize> = (0..4).filter(|&i| hs[i].is_some()).collect();
    let emax = have.iter().map(|&i| hs[i].as_ref().map_or(i32::MIN, |h| h.1)).max()?;
    for h in hs.iter_mut().flatten() {
        let sh = (emax - h.1).min(31) as u32;
        h.0.iter_mut().for_each(|v| *v >>= sh);
        h.1 = emax;
    }
    // residual CFO: mean phase step between consecutive DMRS (integer correlation, one atan2 each)
    let (mut step_sum, mut steps) = (0f64, 0);
    for w in have.windows(2) {
        let (a, b) = (&hs[w[0]].as_ref()?.0, &hs[w[1]].as_ref()?.0);
        let (mut re, mut im) = (0i64, 0i64);
        for k in 0..24 {
            re += a[2 * k] as i64 * b[2 * k] as i64 + a[2 * k + 1] as i64 * b[2 * k + 1] as i64;
            im += a[2 * k] as i64 * b[2 * k + 1] as i64 - a[2 * k + 1] as i64 * b[2 * k] as i64;
        }
        step_sum += libm::atan2(im as f64, re as f64) / (DMRS_SYMS[w[1]] - DMRS_SYMS[w[0]]) as f64;
        steps += 1;
    }
    let w = if steps > 0 { step_sum / steps as f64 } else { 0.0 } + alias as f64 * 2.0 * PI / 3.0;
    let rot = |ang: f64| ((libm::cos(ang) * 32767.0) as i32, (libm::sin(ang) * 32767.0) as i32);
    // average the de-rotated estimates, then 5-tap smoothing (integer)
    let mut h = vec![0i32; 48];
    let nh = have.len() as i32;
    for &i in &have {
        let hi = &hs[i].as_ref()?.0;
        let (c, s) = rot(-w * DMRS_SYMS[i] as f64);
        for k in 0..24 {
            h[2 * k] += (qmul(hi[2 * k], c) - qmul(hi[2 * k + 1], s)) / nh;
            h[2 * k + 1] += (qmul(hi[2 * k], s) + qmul(hi[2 * k + 1], c)) / nh;
        }
    }
    let mut hsm = vec![0i32; 48];
    for k in 0..24 {
        let (mut r, mut im) = (0i32, 0i32);
        for j in -2isize..=2 {
            let q2 = (k as isize + j).clamp(0, 23) as usize;
            r += h[2 * q2];
            im += h[2 * q2 + 1];
        }
        hsm[2 * k] = r / 5;
        hsm[2 * k + 1] = im / 5;
    }
    let mut llr = vec![0i16; DATA_SYMS.len() * 24 * 2];
    let clip = (20.0 / (2.0 * core::f64::consts::SQRT_2) * 4096.0) as i32; // float path clips LLRs at +-20
    for (si, &l) in DATA_SYMS.iter().enumerate() {
        if l == 13 {
            continue;
        }
        let Some((y, ey)) = g.sub(l, kch0, 24, delta) else { continue };
        let (c, s) = rot(w * l as f64);
        // ZF: z = y * conj(h') / |h'|^2 in Q12, h' = h rotated to this symbol; exponents cancel
        // except for the difference between this symbol's and the DMRS block exponent
        let mut z = [0i32; 48];
        let shift = ey - emax;
        for k in 0..24 {
            let (hr, hi) = (qmul(hsm[2 * k], c) - qmul(hsm[2 * k + 1], s), qmul(hsm[2 * k], s) + qmul(hsm[2 * k + 1], c));
            let (yr, yi) = (y[2 * k].0 as i64, y[2 * k + 1].0 as i64);
            let den = hr as i64 * hr as i64 + hi as i64 * hi as i64;
            if den == 0 {
                continue;
            }
            let (nr, ni) = (yr * hr as i64 + yi * hi as i64, yi * hr as i64 - yr * hi as i64);
            let sc = |n: i64| -> i32 {
                let n = if shift >= 0 { n << shift.min(20) } else { n >> (-shift).min(62) };
                ((n << 12) / den).clamp(-(1 << 20), 1 << 20) as i32
            };
            z[2 * k] = sc(nr);
            z[2 * k + 1] = sc(ni);
        }
        // 24-point IDFT (undo transform precoding) with Q15 twiddles, scaled by 1/sqrt(24)
        let inv_sqrt24 = (32768.0 / libm::sqrt(24.0)) as i64;
        for n in 0..24 {
            let (mut re, mut im) = (0i64, 0i64);
            let mut idx = 0;
            for k in 0..24 {
                let (cr, ci) = (tw[2 * idx].0 as i64, tw[2 * idx + 1].0 as i64);
                re += z[2 * k] as i64 * cr - z[2 * k + 1] as i64 * ci;
                im += z[2 * k] as i64 * ci + z[2 * k + 1] as i64 * cr;
                idx = (idx + n) % 24;
            }
            let re = ((re >> 15) * inv_sqrt24) >> 15;
            let im = ((im >> 15) * inv_sqrt24) >> 15;
            let o = (si * 24 + n) * 2;
            llr[o] = (re as i32).clamp(-clip, clip) as i16;
            llr[o + 1] = (im as i32).clamp(-clip, clip) as i16;
        }
    }
    Some(llr)
}

/// i32-metric version of `lte::tbcc_decode` (same trellis, same wrap-around).
fn tbcc_decode_i(llr: &[Vec<i32>; 3]) -> Vec<u8> {
    let k = llr[0].len();
    let n = 3 * k;
    let mut metric = [0i32; 64];
    let mut surv = vec![0u8; n * 64];
    let (next, out) = lte::tbcc_tables_ref();
    for j in 0..n {
        let kk = j % k;
        let (l0, l1, l2) = (llr[0][kk], llr[1][kk], llr[2][kk]);
        let mut nw = [i32::MIN; 64];
        for s in 0..64 {
            for u in 0..2 {
                let o = out[s][u];
                let v = metric[s] + o[0] as i32 * l0 + o[1] as i32 * l1 + o[2] as i32 * l2;
                let ns = next[s][u] as usize;
                if v > nw[ns] {
                    nw[ns] = v;
                    surv[j * 64 + ns] = ((s as u8) << 1) | u as u8;
                }
            }
        }
        let mx = *nw.iter().max().unwrap_or(&0);
        for s in 0..64 {
            metric[s] = nw[s] - mx; // keeps metrics bounded: no overflow over any length
        }
    }
    let mut s = (0..64).fold(0, |b, i| if metric[i] > metric[b] { i } else { b });
    let mut bits = vec![0u8; n];
    for j in (0..n).rev() {
        let e = surv[j * 64 + s];
        bits[j] = e & 1;
        s = (e >> 1) as usize;
    }
    bits[k..2 * k].to_vec()
}

/// Integer descramble + deinterleave + rate dematch + Viterbi + CRC16.
fn decode_sci_bits(llr: &[i16]) -> Option<([u8; 32], u32)> {
    let c = lte::gold(510, llr.len());
    let v: Vec<i32> = llr.iter().zip(&c).map(|(&x, &s)| if s != 0 { -(x as i32) } else { x as i32 }).collect();
    let (qm, cmux) = (2, 10);
    let rmux = v.len() / qm / cmux;
    let mut de = vec![0i32; v.len()];
    for col in 0..cmux {
        for r in 0..rmux {
            let (src, dst) = ((col * rmux + r) * qm, (r * cmux + col) * qm);
            de[dst..dst + qm].copy_from_slice(&v[src..src + qm]);
        }
    }
    let buf = lte::cc_buffer_index(48);
    let mut acc = vec![0i32; 3 * 48];
    for (i, &x) in de.iter().enumerate() {
        acc[buf[i % buf.len()]] += x;
    }
    let d = [acc[..48].to_vec(), acc[48..96].to_vec(), acc[96..].to_vec()];
    let bits = tbcc_decode_i(&d);
    if lte::crc(&bits, lte::CRC16) != 0 {
        return None;
    }
    let mut sci = [0u8; 32];
    sci.copy_from_slice(&bits[..32]);
    Some((sci, lte::bits_to_int(&bits[32..48])))
}

/// Counters for the ESP32 estimate.
#[derive(Default, Debug, Clone, Copy)]
pub struct FxStats {
    /// integer multiply-accumulates in the DMRS search
    pub search_macs: u64,
    /// decode attempts (equalize + DFT24 + Viterbi)
    pub attempts: u64,
    /// optional microsecond clock: then `us` gets time in timing, grids (resample+FFT), search, decode
    pub clock: Option<fn() -> u64>,
    pub us: [u64; 4],
}

impl FxStats {
    fn lap(&mut self, last: &mut u64, k: usize) {
        if let Some(c) = self.clock {
            let now = c();
            self.us[k] += now - *last;
            *last = now;
        }
    }
}

/// Fixed-point SCI receive with the same search strategy as `phy::receive_sci`.
pub fn receive_sci_fx(raw: &[u8], fs: u32, foff_hz: i32, t: &Tables, st: &mut FxStats) -> Option<([u8; 32], u32)> {
    let dq = pscch_dmrs_q(t);
    let tw: Vec<Q15> = (0..24)
        .flat_map(|k| { let a = 2.0 * PI * k as f64 / 24.0; [Q15::from_f32(libm::cos(a) as f32 * 0.99997), Q15::from_f32(libm::sin(a) as f32 * 0.99997)] })
        .collect();
    for conj in [false, true] {
        let mut sf = Subframe::new(raw, fs, foff_hz, conj, t);
        let mut cand = alloc::collections::BTreeSet::new();
        for p in sf.occupied_prbs_pub(t) {
            for d in -10isize..=2 {
                let q = p as isize + d;
                if q >= 0 && q < NRB as isize - 1 {
                    cand.insert(q as usize);
                }
            }
        }
        if cand.is_empty() {
            cand.extend(0..NRB - 1);
        }
        let prbs: Vec<usize> = cand.into_iter().collect();
        let aligns = sf.alignments_pub();
        let mut g = F32Grids { sf, q: QGrids::default(), t };
        let mut tops = Vec::new();
        let mut smax = 0f64;
        for t0 in aligns {
            g.sf.set_t0(t0);
            g.prepare(&DMRS_SYMS);
            if let Some(b) = find_pscch_fx(&g, &prbs, &dq, -8..=8, &mut st.search_macs) {
                tops.push((b.0, b.1, b.2, b.3, t0));
                smax = smax.max(b.0);
            }
        }
        tops.sort_by(|p, r| r.0.partial_cmp(&p.0).unwrap_or(core::cmp::Ordering::Equal));
        for (score, prb, ncs, delta, t0) in tops {
            if score < 0.3 * smax {
                break;
            }
            g.sf.set_t0(t0);
            g.prepare(&DATA_SYMS);
            for alias in [0, 1, -1] {
                st.attempts += 1;
                let Some(llr) = pscch_llr_fx(&g, prb, &dq[ncs], delta, alias, &tw) else { break };
                if let Some(r) = decode_sci_bits(&llr) {
                    return Some(r);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Fully fixed-point SCI receive: the `fx` resampler/FFT as front end, nothing stored at the
// resampled rate. What an ESP32-C5 runs to learn a unit's schedule.

use crate::fx::{self, FxTab};
use crate::phy::{Sched, DF};

/// Search pruning from where f32 decodes land on the drive recordings (examples/search_stats):
/// PSCCH frequency offset delta and the whole-symbol shift of the CP timing.
pub const SCI_DELTAS: core::ops::RangeInclusive<isize> = -3..=1;
pub const SCI_SHIFTS: [isize; 13] = [-9, -8, -7, -6, -2, -1, 0, 1, 2, 6, 7, 8, 9];

/// Constants built once (PSCCH DMRS, 24-point DFT twiddles): the same values `receive_sci_fx` uses.
pub struct SciTabs {
    dq: [Vec<Q15>; 4],
    tw: Vec<Q15>,
}

impl SciTabs {
    pub fn new() -> Self {
        let d = |c| lte::dmrs(8, 24, c).expect("PSCCH DMRS");
        let dq = [d(0), d(3), d(6), d(9)].map(|v| v.iter().map(|&x| Q15::from_f32(x * 0.99)).collect());
        let tw = (0..24)
            .flat_map(|k| { let a = 2.0 * PI * k as f64 / 24.0; [Q15::from_f32(libm::cos(a) as f32 * 0.99997), Q15::from_f32(libm::sin(a) as f32 * 0.99997)] })
            .collect();
        SciTabs { dq, tw }
    }
}

impl Default for SciTabs {
    fn default() -> Self {
        Self::new()
    }
}

/// Bytes of cached grids; at least `keep` grids (4 DMRS in the search, 14 in decode) are kept.
const CACHE_BYTES: usize = 16 * 1024;

/// Fixed-point `Subframe`: CP timing and fractional CFO, then Q15 grids per window (bins
/// blo..bhi only) from `fx::symbol`.
struct FxFront<'a> {
    inp: fx::Input<'a>,
    s: Sched,
    g: fx::Geo,
    t: FxTab<'a>,
    win_off: [isize; 14],
    l_len: isize,
    t0cp: isize,
    t0: isize,
    blo: usize,
    bhi: usize,
    cache: Vec<(isize, Vec<Q15>, i32)>,
    keep: usize,
    ar: Vec<i32>,
    ops: fx::Ops,
}

impl<'a> FxFront<'a> {
    fn new(raw: &'a [u8], fs: u32, foff_hz: i32, conj: bool, t: FxTab<'a>) -> Option<Self> {
        let n = if fs as f64 <= 7.68e6 { 512 } else if fs as f64 <= 15.36e6 { 1024 } else { 2048 };
        let fs2 = DF * n as f64;
        let k = libm::round((foff_hz as f64 - 0.5 * DF) / DF) as isize;
        let inp = fx::Input::new(raw, conj);
        let ni = n as isize;
        let (cp0, cp) = (160 * ni / 2048, 144 * ni / 2048);
        let (mut sym_pos, mut sym_cp, mut pos) = ([0isize; 14], [0isize; 14], 0isize);
        for l in 0..14 {
            let c = if l % 7 == 0 { cp0 } else { cp };
            sym_pos[l] = pos;
            sym_cp[l] = c;
            pos += c + ni;
        }
        let l_len = (raw.len() as u64 * 15_000 * n as u64 / fs as u64) as isize;
        let mut s = Sched { fs, foff_hz, conj, nfft: n, k, cfo: 0.0, t0: 0, delta: 0, kch0: 0, msc: n, qm: 2, a: 0, nx: 0, dmrs_nssf: 0, dmrs_rel: false, nssf: 0, rv: 0, alias: 0 };
        let (t0cp, cr, ci) = timing(&inp, &s, &t, &sym_pos, &sym_cp, l_len, pos)?;
        // the f32 path mixes by f_mix before timing: its correlation is ours turned by 2 pi f_mix / DF
        let f_mix = foff_hz as f64 - 0.5 * DF - k as f64 * DF;
        let (c, sn) = (libm::cos(2.0 * PI * f_mix / DF), libm::sin(2.0 * PI * f_mix / DF));
        s.cfo = libm::atan2(cr * sn + ci * c, cr * c - ci * sn) / (2.0 * PI * n as f64 / fs2);
        let f_tot = f_mix - s.cfo;
        let mix = libm::round(f_tot / fs2 * 4294967296.0) as i64 as u32;
        let g = fx::Geo { m: n, r: 1, b0: 0, cen: 0, mix, rho: 1 << 16 };
        let win_off = core::array::from_fn(|l| sym_pos[l] + sym_cp[l]);
        Some(FxFront { inp, s, g, t, win_off, l_len, t0cp, t0: t0cp, blo: 0, bhi: n, cache: Vec::new(), keep: 4, ar: vec![0i32; n], ops: fx::Ops::default() })
    }

    fn window(&self, l: usize) -> Option<usize> {
        let a = self.t0 + self.win_off[l];
        (a >= 0 && a + self.s.nfft as isize <= self.l_len).then_some(a as usize)
    }

    /// Full shifted grid of window `a` in `ar` (i16 pairs), and its block exponent.
    fn grid(&mut self, a: usize) -> i32 {
        fx::symbol(&self.inp, &self.s, &self.g, &self.t, a, &mut self.ar, &mut self.ops)
    }

    /// `Subframe::occupied_prbs` on the fixed grids at the CP timing.
    fn occupied_prbs(&mut self) -> Vec<usize> {
        let n = self.s.nfft as isize;
        let mut e = [0f64; NRB];
        self.t0 = self.t0cp;
        for l in 0..14 {
            let Some(a) = self.window(l) else { continue };
            let ex = self.grid(a);
            let y = &fx::as_i16(&mut self.ar)[..2 * n as usize];
            let sc = libm::scalbn(1.0, 2 * ex);
            for (p, ep) in e.iter_mut().enumerate() {
                let b = 12 * p as isize - 600 - self.s.k + n / 2;
                if b < 0 || b + 12 > n {
                    continue;
                }
                let s: i64 = y[2 * b as usize..2 * (b as usize + 12)].iter().map(|&v| v as i64 * v as i64).sum();
                *ep += s as f64 * sc / 12.0;
            }
        }
        let mut inside: Vec<f64> = e.iter().copied().filter(|&v| v > 0.0).collect();
        if inside.is_empty() {
            return Vec::new();
        }
        inside.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
        let m = inside.len();
        let floor = if m % 2 == 1 { inside[m / 2] } else { (inside[m / 2 - 1] + inside[m / 2]) / 2.0 };
        let thr = floor * libm::pow(10.0, 0.6);
        (0..NRB).filter(|&p| e[p] > 0.0 && e[p] > thr).collect()
    }

    /// Keep only bins the candidates (prb, delta) read; drops the cached grids.
    fn set_band(&mut self, cands: impl Iterator<Item = (usize, isize)>) {
        let n = self.s.nfft as isize;
        let (mut lo, mut hi) = (n, 0);
        for (p, d) in cands {
            let b = 12 * p as isize - 600 - self.s.k - d + n / 2;
            (lo, hi) = (lo.min(b), hi.max(b + 24));
        }
        self.blo = lo.clamp(0, n) as usize;
        self.bhi = hi.clamp(self.blo as isize, n) as usize;
        self.cache.clear();
    }
}

impl Grids for FxFront<'_> {
    fn prepare(&mut self, ls: &[usize]) {
        // grids that must stay: the requested ones (search), or all of this t0's (decode)
        let keep_ls: &[usize] = if self.keep >= 14 { &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13] } else { ls };
        let need: Vec<usize> = keep_ls.iter().filter_map(|&l| self.window(l)).collect();
        for &l in ls {
            let Some(a) = self.window(l) else { continue };
            if self.cache.iter().any(|c| c.0 == a as isize) {
                continue;
            }
            let cap = (CACHE_BYTES / (4 * (self.bhi - self.blo).max(1))).max(self.keep);
            if self.cache.len() >= cap {
                // drop the oldest grid that need not stay (none: grow past the cap)
                if let Some(i) = self.cache.iter().position(|c| !need.contains(&(c.0 as usize))) {
                    self.cache.remove(i);
                }
            }
            let ex = self.grid(a);
            let (lo, hi) = (self.blo, self.bhi);
            let y = &fx::as_i16(&mut self.ar)[2 * lo..2 * hi];
            self.cache.push((a as isize, y.iter().map(|&v| Q15(v)).collect(), ex));
        }
    }

    fn sub(&self, l: usize, kch0: isize, count: usize, delta: isize) -> Option<(&[Q15], i32)> {
        let a = self.window(l)? as isize;
        let (_, g, e) = self.cache.iter().find(|c| c.0 == a)?;
        let b = kch0 - self.s.k - delta + (self.s.nfft / 2) as isize - self.blo as isize;
        if b < 0 || b as usize + count > self.bhi - self.blo {
            return None;
        }
        Some((&g[2 * b as usize..2 * (b as usize + count)], *e))
    }
}

/// `Subframe::timing` without the resampled signal: a coarse CP-correlation search on the raw
/// capture (lag and positions rounded to whole input samples, integer sliding sums), then the
/// exact metric at the nfft rate around the best coarse position. Returns (t0, correlation).
fn timing(inp: &fx::Input, s: &Sched, t: &FxTab, sym_pos: &[isize; 14], sym_cp: &[isize; 14], l_len: isize, sf_len: isize) -> Option<(isize, f64, f64)> {
    let n = s.nfft as isize;
    let cpmax = sym_cp[0];
    let (lo, hi) = (-sf_len + 3 * (n + cpmax), l_len - 3 * (n + cpmax));
    if lo >= hi {
        return None;
    }
    let raw = inp.raw;
    let nr = raw.len() as isize;
    let r = s.fs as f64 / (DF * n as f64); // input samples per nfft-rate sample
    let lag = libm::round(n as f64 * r) as isize;
    let pp: [isize; 13] = core::array::from_fn(|l| libm::round(sym_pos[l] as f64 * r) as isize);
    let cc: [isize; 13] = core::array::from_fn(|l| (libm::round(sym_cp[l] as f64 * r) as isize).max(1));
    // DC-removed sample in Q4 (the mean is Q8)
    let x = |i: isize| -> (i32, i32) {
        if i < 0 || i >= nr {
            return (0, 0);
        }
        let v = raw[i as usize];
        let q = (((v << 4) as i8) >> 4) as i32;
        let q = if inp.conj { -q } else { q };
        ((((v as i8) >> 4) as i32) * 16 - (inp.mi >> 4), q * 16 - (inp.mq >> 4))
    };
    let p = |i: isize| -> (i32, i32, i32) {
        let ((ar, ai), (br, bi)) = (x(i + lag), x(i));
        (ar * br + ai * bi, ai * br - ar * bi, (ar * ar + ai * ai + br * br + bi * bi))
    };
    let (rlo, rhi) = (libm::floor(lo as f64 * r) as isize, libm::ceil(hi as f64 * r) as isize);
    let mut sums = [(0i64, 0i64, 0i64); 13]; // CP correlation (re, im) and 2x energy per symbol
    for l in 0..13 {
        for i in 0..cc[l] {
            let (a, b, e) = p(rlo + pp[l] + i);
            sums[l] = (sums[l].0 + a as i64, sums[l].1 + b as i64, sums[l].2 + e as i64);
        }
    }
    let (mut best, mut bt) = (-1f64, rlo);
    for tr in rlo..rhi {
        let (mut ar, mut ai, mut e, mut cnt) = (0i64, 0i64, 0i64, 0);
        for l in 0..13 {
            let a = tr + pp[l];
            if a >= 0 && a + cc[l] + lag <= nr {
                ar += sums[l].0;
                ai += sums[l].1;
                e += sums[l].2;
                cnt += 1;
            }
            let (a1, b1, e1) = p(a + cc[l]);
            let (a0, b0, e0) = p(a);
            sums[l] = (sums[l].0 + (a1 - a0) as i64, sums[l].1 + (b1 - b0) as i64, sums[l].2 + (e1 - e0) as i64);
        }
        if cnt >= 4 && e > 0 {
            let m = libm::sqrt((ar as f64) * (ar as f64) + (ai as f64) * (ai as f64)) / e as f64;
            if m > best {
                (best, bt) = (m, tr);
            }
        }
    }
    // refine at the nfft rate: the f32 metric for t within a few samples of the coarse peak
    let tc = libm::round(bt as f64 / r) as isize;
    let rr = libm::ceil(1.0 / r) as isize + 3;
    let (t_lo, t_hi) = ((tc - rr).max(lo), (tc + rr + 1).min(hi));
    // resampled CP segment of one symbol at a time for the candidate range, summed into per-t totals
    let nt = (t_hi - t_lo).max(0) as usize;
    let span = nt + cpmax as usize;
    let mut seg: Vec<(i32, i32)> = vec![(0, 0); 2 * span];
    let mut acc: Vec<(i64, i64, i64, u32)> = vec![(0, 0, 0, 0); nt]; // corr re, im, 2x energy, symbols
    for l in 0..13 {
        let base = t_lo + sym_pos[l];
        for (h, off) in [(0usize, 0isize), (1, n)] {
            for i in 0..span {
                let j = base + off + i as isize;
                seg[h * span + i] = if j >= 0 && j < l_len { fx::interp_at(inp, s, t, j as usize) } else { (0, 0) };
            }
        }
        for (o, ac) in acc.iter_mut().enumerate() {
            let (a, c) = (t_lo + o as isize + sym_pos[l], sym_cp[l]);
            if a < 0 || a + c + n > l_len {
                continue;
            }
            for i in 0..c as usize {
                let (xr, xi) = seg[o + i];
                let (yr, yi) = seg[span + o + i];
                ac.0 += yr as i64 * xr as i64 + yi as i64 * xi as i64;
                ac.1 += yi as i64 * xr as i64 - yr as i64 * xi as i64;
                ac.2 += xr as i64 * xr as i64 + xi as i64 * xi as i64 + yr as i64 * yr as i64 + yi as i64 * yi as i64;
            }
            ac.3 += 1;
        }
    }
    let (mut best, mut out) = (-1f64, None);
    for (o, &(ar, ai, e, cnt)) in acc.iter().enumerate() {
        let tt = t_lo + o as isize;
        if cnt >= 4 && e > 0 {
            let m = libm::sqrt((ar as f64) * (ar as f64) + (ai as f64) * (ai as f64)) / e as f64;
            if m > best {
                (best, out) = (m, Some((tt, ar as f64, ai as f64)));
            }
        }
    }
    out
}

/// Fixed-point SCI receive with fixed-point front end and the pruned search (SCI_DELTAS,
/// SCI_SHIFTS): (32 SCI bits, CRC = n_ID^X).
pub fn receive_sci_fixed(raw: &[u8], fs: u32, foff_hz: i32, t: &FxTab, st_t: &SciTabs, st: &mut FxStats) -> Option<([u8; 32], u32)> {
    if raw.len() < 64 || !(1_000_000..=30_720_000).contains(&fs) {
        return None;
    }
    let mut last = st.clock.map_or(0, |c| c());
    for conj in [false, true] {
        let fr = FxFront::new(raw, fs, foff_hz, conj, *t);
        st.lap(&mut last, 0);
        let Some(mut fr) = fr else { continue };
        let occ = fr.occupied_prbs();
        st.lap(&mut last, 1);
        let mut cand = alloc::collections::BTreeSet::new();
        for p in occ {
            for d in -10isize..=2 {
                let q = p as isize + d;
                if q >= 0 && q < NRB as isize - 1 {
                    cand.insert(q as usize);
                }
            }
        }
        if cand.is_empty() {
            cand.extend(0..NRB - 1);
        }
        let prbs: Vec<usize> = cand.into_iter().collect();
        fr.set_band(prbs.iter().flat_map(|&p| SCI_DELTAS.map(move |d| (p, d))));
        let per = (fr.s.nfft + 144 * fr.s.nfft / 2048) as isize;
        let mut tops = Vec::new();
        let mut smax = 0f64;
        for sh in SCI_SHIFTS {
            fr.t0 = fr.t0cp + sh * per;
            fr.prepare(&DMRS_SYMS);
            st.lap(&mut last, 1);
            if let Some(b) = find_pscch_fx(&fr, &prbs, &st_t.dq, SCI_DELTAS, &mut st.search_macs) {
                tops.push((b.0, b.1, b.2, b.3, fr.t0));
                smax = smax.max(b.0);
            }
            st.lap(&mut last, 2);
        }
        tops.sort_by(|p, r| r.0.partial_cmp(&p.0).unwrap_or(core::cmp::Ordering::Equal));
        tops.retain(|tp| tp.0 >= 0.3 * smax);
        // decode phase: only the bins the remaining candidates read, so all their windows stay cached;
        // candidates spread too wide for the cache get their own 24 bins each instead
        fr.set_band(tops.iter().map(|tp| (tp.1, tp.3)));
        fr.keep = 14;
        let each = 14 * 4 * (fr.bhi - fr.blo) > CACHE_BYTES;
        for (_, prb, ncs, delta, t0) in tops {
            if each {
                fr.set_band(core::iter::once((prb, delta)));
            }
            fr.t0 = t0;
            fr.prepare(&DMRS_SYMS);
            fr.prepare(&DATA_SYMS);
            st.lap(&mut last, 1);
            for alias in [0, 1, -1] {
                st.attempts += 1;
                let Some(llr) = pscch_llr_fx(&fr, prb, &st_t.dq[ncs], delta, alias, &st_t.tw) else { break };
                if let Some(r) = decode_sci_bits(&llr) {
                    st.lap(&mut last, 3);
                    return Some(r);
                }
            }
            st.lap(&mut last, 3);
        }
    }
    None
}

/// On-chip check vector: capture + the SCI the Mac's `receive_sci_fixed` found (or none).
pub fn write_sci_vec(out: &mut Vec<u8>, fs: u32, foff_hz: i32, raw: &[u8], sci: Option<&([u8; 32], u32)>) {
    for v in [fs, foff_hz as u32, raw.len() as u32, sci.is_some() as u32, sci.map_or(0, |s| s.1)] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&sci.map_or([0u8; 32], |s| s.0));
    out.extend_from_slice(raw);
}

/// (fs, foff_hz, raw, expected SCI, bytes used) from `write_sci_vec` output.
#[allow(clippy::type_complexity)]
pub fn read_sci_vec(b: &[u8]) -> Option<(u32, i32, &[u8], Option<([u8; 32], u32)>, usize)> {
    let w = |i: usize| b.get(4 * i..4 * i + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()));
    let (fs, foff, n, has, nid) = (w(0)?, w(1)? as i32, w(2)? as usize, w(3)?, w(4)?);
    let mut sci = [0u8; 32];
    sci.copy_from_slice(b.get(20..52)?);
    let raw = b.get(52..52 + n)?;
    Some((fs, foff, raw, (has != 0).then_some((sci, nid)), 52 + n))
}

#[cfg(test)]
mod tests {
    /// scalbn(1, k) is the exp2(k) the search used before, for every exponent the grids produce.
    #[test]
    fn scalbn_is_exp2_for_integers() {
        for k in -200..200 {
            assert_eq!(libm::scalbn(1.0, k), libm::exp2(k as f64), "k={k}");
        }
    }
}
