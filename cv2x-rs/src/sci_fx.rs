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

/// Subcarrier slice of a quantized grid (same index math as `Subframe::sub`).
fn qsub<'a>(sf: &Subframe, q: &'a mut QGrids, l: usize, kch0: isize, count: usize, delta: isize) -> Option<(&'a [Q15], i32)> {
    let b = sf.bin(kch0, count, delta)?;
    let (g, e) = q.get(sf, l)?;
    Some((&g[2 * b..2 * (b + count)], e))
}

/// Q15 copies of the 4 PSCCH DMRS sequences (|d| = 1 scaled to 0.99).
fn pscch_dmrs_q(t: &Tables) -> [Vec<Q15>; 4] {
    core::array::from_fn(|c| t.pscch_dmrs()[c].iter().map(|&v| Q15::from_f32(v * 0.99)).collect())
}

/// Best (score, prb, ncs index, delta) by integer non-coherent DMRS correlation.
fn find_pscch_fx(sf: &Subframe, q: &mut QGrids, prbs: &[usize], dq: &[Vec<Q15>; 4], ops: &mut u64) -> Option<(f64, usize, usize, isize)> {
    // quantize the 4 DMRS symbols once, then read slices out of them
    let mut win: [Option<(Vec<Q15>, i32)>; 4] = Default::default();
    for (i, w) in win.iter_mut().enumerate() {
        *w = q.get(sf, DMRS_SYMS[i]).map(|(g, e)| (g.to_vec(), e));
    }
    let mut best: Option<(f64, usize, usize, isize)> = None;
    for delta in -8..=8 {
        for &prb in prbs {
            let Some(b) = sf.bin(12 * prb as isize - 600, 24, delta) else { continue };
            let ys: [Option<(&[Q15], i32)>; 4] = core::array::from_fn(|i| win[i].as_ref().map(|(g, e)| (&g[2 * b..2 * b + 48], *e)));
            let got = ys.iter().flatten().count();
            if got < 2 {
                continue;
            }
            // per-symbol block exponents fold into the float conversion of the (few) accumulators
            let e: f64 = ys.iter().flatten().map(|(y, ex)| Q15::acc_f64(energy(y, 24)) * libm::exp2(2.0 * *ex as f64)).sum();
            *ops += 48 * got as u64;
            if e <= 0.0 {
                continue;
            }
            for (c, d) in dq.iter().enumerate() {
                let mut sum = 0f64;
                for (y, ex) in ys.iter().flatten() {
                    let (re, im) = cdot_conj(y, d, 24);
                    let s = libm::exp2(2.0 * *ex as f64);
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
fn pscch_llr_fx(sf: &Subframe, q: &mut QGrids, prb: usize, d: &[Q15], delta: isize, alias: i32, tw: &[Q15]) -> Option<Vec<i16>> {
    let kch0 = 12 * prb as isize - 600;
    // per-DMRS-symbol LS estimate h = y * conj(d), all brought to the largest block exponent
    let mut hs: [Option<(Vec<i32>, i32)>; 4] = Default::default();
    for (i, h) in hs.iter_mut().enumerate() {
        let Some((y, e)) = qsub(sf, q, DMRS_SYMS[i], kch0, 24, delta) else { continue };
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
        let Some((y, ey)) = qsub(sf, q, l, kch0, 24, delta) else { continue };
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
}

/// Fixed-point SCI receive with the same search strategy as `phy::receive_sci`.
pub fn receive_sci_fx(raw: &[u8], fs: u32, foff_hz: i32, t: &mut Tables, st: &mut FxStats) -> Option<([u8; 32], u32)> {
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
        let mut q = QGrids::default();
        let mut tops = Vec::new();
        let mut smax = 0f64;
        for t0 in sf.alignments_pub() {
            sf.set_t0(t0);
            sf.prepare_pub(&DMRS_SYMS, t);
            if let Some(b) = find_pscch_fx(&sf, &mut q, &prbs, &dq, &mut st.search_macs) {
                tops.push((b.0, b.1, b.2, b.3, t0));
                smax = smax.max(b.0);
            }
        }
        tops.sort_by(|p, r| r.0.partial_cmp(&p.0).unwrap_or(core::cmp::Ordering::Equal));
        for (score, prb, ncs, delta, t0) in tops {
            if score < 0.3 * smax {
                break;
            }
            sf.set_t0(t0);
            sf.prepare_pub(&DATA_SYMS, t);
            for alias in [0, 1, -1] {
                st.attempts += 1;
                let Some(llr) = pscch_llr_fx(&sf, &mut q, prb, &dq[ncs], delta, alias, &tw) else { break };
                if let Some(r) = decode_sci_bits(&llr) {
                    return Some(r);
                }
            }
        }
    }
    None
}
