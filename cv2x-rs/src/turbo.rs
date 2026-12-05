//! SL-SCH channel coding (TS 36.212 5.1.2, 5.1.3.2, 5.1.4.1) and TBS (36.213 7.1.7, 8.6.1).
//! Max-log-MAP turbo decoding that stops as soon as the code block CRC passes.

use alloc::vec;
use alloc::vec::Vec;

use crate::lte::{crc, Poly, CRC24A, CRC24B};
use crate::tables::{QPP, TBS};
use crate::F;

/// 36.213 Table 8.6.1-1 with modulation capped at 16QAM for PSSCH: (Qm, I_TBS); None = reserved.
pub fn mcs_to_qm_itbs(mcs: u32) -> Option<(usize, usize)> {
    match mcs {
        0..=10 => Some((2, mcs as usize)),
        11..=20 => Some((4, mcs as usize - 1)),
        21..=28 => Some((4, mcs as usize - 2)),
        _ => None,
    }
}

pub fn tbs(mcs: u32, nprb: usize) -> Option<usize> {
    let (_, i) = mcs_to_qm_itbs(mcs)?;
    TBS.get(i)?.get(nprb.checked_sub(1)?).map(|&v| v as usize)
}

pub(crate) fn qpp_params(k: usize) -> Option<(usize, usize)> {
    QPP.iter().find(|q| q.0 as usize == k).map(|q| (q.1 as usize, q.2 as usize))
}

pub fn qpp(k: usize) -> Vec<u32> {
    let (f1, f2) = qpp_params(k).expect("K from segment_sizes is always in the table");
    // (f1*i + f2*i^2) mod K, incrementally: d(i) = f1 + f2*(2i+1)
    let (mut p, mut d) = (0usize, (f1 + f2) % k);
    let mut out = Vec::with_capacity(k);
    for _ in 0..k {
        out.push(p as u32);
        p = (p + d) % k;
        d = (d + 2 * f2) % k;
    }
    out
}

/// 36.212 5.1.2 code block sizes and the filler count F, or None if B is out of range.
pub fn segment_sizes(b: usize) -> Option<(Vec<usize>, usize)> {
    let z = 6144;
    let (c, bp) = if b <= z { (1, b) } else { let c = b.div_ceil(z - 24); (c, b + 24 * c) };
    let ip = QPP.iter().position(|q| c * q.0 as usize >= bp)?;
    let kp = QPP[ip].0 as usize;
    let sizes = if c == 1 {
        vec![kp]
    } else {
        let km = QPP[ip.checked_sub(1)?].0 as usize;
        let cm = (c * kp - bp) / (kp - km);
        (0..c).map(|r| if r < cm { km } else { kp }).collect()
    };
    let f = sizes.iter().sum::<usize>() - bp;
    Some((sizes, f))
}

// ── RSC constituent code, g0 = 13 (feedback), g1 = 15 (octal); state = s1*4 + s2*2 + s3 ──

const fn rsc_tables() -> ([[u8; 2]; 8], [[u8; 2]; 8]) {
    let (mut ns, mut outz) = ([[0u8; 2]; 8], [[0u8; 2]; 8]);
    let mut s = 0;
    while s < 8 {
        let (s1, s2, s3) = ((s >> 2) & 1, (s >> 1) & 1, s & 1);
        let mut x = 0;
        while x < 2 {
            let a = x ^ s2 ^ s3;
            outz[s][x] = (a ^ s1 ^ s3) as u8;
            ns[s][x] = (a * 4 + s1 * 2 + s2) as u8;
            x += 1;
        }
        s += 1;
    }
    (ns, outz)
}
const RSC: ([[u8; 2]; 8], [[u8; 2]; 8]) = rsc_tables();

/// Reused buffers for one turbo decode (no per-iteration allocation).
struct Work {
    alpha: Vec<F>,
    beta: Vec<F>,
    xs: Vec<F>,
    ps: Vec<F>,
}

/// Max-log-MAP for one RSC over K info bits + 3 tail steps; writes extrinsic LLRs into `ext`.
fn bcjr(w: &mut Work, ls: &[F], lp: &[F], la: &[F], tail_s: &[F; 3], tail_p: &[F; 3], ext: &mut [F]) {
    let (ns_t, outz) = &RSC;
    let k = ls.len();
    let n = k + 3;
    const NEG: F = F::NEG_INFINITY;
    w.xs.clear();
    w.ps.clear();
    w.xs.extend(ls.iter().zip(la).map(|(a, b)| a + b));
    w.xs.extend_from_slice(tail_s);
    w.ps.extend_from_slice(lp);
    w.ps.extend_from_slice(tail_p);
    w.alpha.clear();
    w.alpha.resize((n + 1) * 8, NEG);
    w.beta.clear();
    w.beta.resize((n + 1) * 8, NEG);
    let (alpha, beta, xs, ps) = (&mut w.alpha, &mut w.beta, &w.xs, &w.ps);
    alpha[0] = 0.0;
    beta[n * 8] = 0.0;
    let gamma = |s: usize, x: usize, hx: F, hp: F| (if x == 0 { hx } else { -hx }) + if outz[s][x] == 0 { hp } else { -hp };
    let forced = |s: usize| ((s >> 1) & 1) ^ (s & 1); // tail: the input that empties the register
    for j in 0..n {
        let (hx, hp) = (0.5 * xs[j], 0.5 * ps[j]);
        let (o, o1) = (j * 8, j * 8 + 8);
        for s in 0..8 {
            let a = alpha[o + s];
            if a == NEG {
                continue;
            }
            for x in 0..2 {
                if j >= k && x != forced(s) {
                    continue;
                }
                let v = a + gamma(s, x, hx, hp);
                let t = o1 + ns_t[s][x] as usize;
                if v > alpha[t] {
                    alpha[t] = v;
                }
            }
        }
        let mx = alpha[o1..o1 + 8].iter().copied().fold(NEG, F::max);
        for v in &mut alpha[o1..o1 + 8] {
            *v -= mx;
        }
    }
    for j in (0..n).rev() {
        let (hx, hp) = (0.5 * xs[j], 0.5 * ps[j]);
        let (o, o1) = (j * 8, j * 8 + 8);
        let mut mx = NEG;
        for s in 0..8 {
            let mut b = NEG;
            for x in 0..2 {
                if j >= k && x != forced(s) {
                    continue;
                }
                let v = beta[o1 + ns_t[s][x] as usize] + gamma(s, x, hx, hp);
                if v > b {
                    b = v;
                }
            }
            beta[o + s] = b;
            mx = mx.max(b);
        }
        for v in &mut beta[o..o + 8] {
            *v -= mx;
        }
    }
    for j in 0..k {
        let (hx, hp) = (0.5 * xs[j], 0.5 * ps[j]);
        let (o, o1) = (j * 8, j * 8 + 8);
        let (mut m0, mut m1) = (NEG, NEG);
        for s in 0..8 {
            let a = alpha[o + s];
            if a == NEG {
                continue;
            }
            m0 = m0.max(a + gamma(s, 0, hx, hp) + beta[o1 + ns_t[s][0] as usize]);
            m1 = m1.max(a + gamma(s, 1, hx, hp) + beta[o1 + ns_t[s][1] as usize]);
        }
        ext[j] = m0 - m1 - ls[j] - la[j];
    }
}

/// `d[3][K+4]` LLRs -> K hard bits; stops early once `crc_poly` checks out on the hard decision.
pub fn turbo_decode(d: &[Vec<F>; 3], iters: usize, crc_poly: Poly) -> Vec<u8> {
    let k = d[0].len() - 4;
    let pi = qpp(k);
    let ls = &d[0][..k];
    let (l1, l2) = (&d[1][..k], &d[2][..k]);
    let ls_p: Vec<F> = pi.iter().map(|&p| ls[p as usize]).collect();
    let t1s = [d[0][k], d[2][k], d[1][k + 1]];
    let t1p = [d[1][k], d[0][k + 1], d[2][k + 1]];
    let t2s = [d[0][k + 2], d[2][k + 2], d[1][k + 3]];
    let t2p = [d[1][k + 2], d[0][k + 3], d[2][k + 3]];
    let mut w = Work { alpha: Vec::new(), beta: Vec::new(), xs: Vec::new(), ps: Vec::new() };
    let (mut le1, mut le2, mut la_p, mut e2) = (vec![0.0; k], vec![0.0; k], vec![0.0; k], vec![0.0; k]);
    let mut hard = vec![0u8; k];
    for _ in 0..iters {
        bcjr(&mut w, ls, l1, &le2, &t1s, &t1p, &mut le1);
        for (i, &p) in pi.iter().enumerate() {
            la_p[i] = le1[p as usize];
        }
        bcjr(&mut w, &ls_p, l2, &la_p, &t2s, &t2p, &mut e2);
        for (i, &p) in pi.iter().enumerate() {
            le2[p as usize] = e2[i];
        }
        for i in 0..k {
            hard[i] = (ls[i] + le1[i] + le2[i] < 0.0) as u8;
        }
        if crc(&hard, crc_poly) == 0 {
            break;
        }
    }
    hard
}

// ── rate matching (5.1.4.1) ──────────────────────────────────────────────────

pub(crate) const PERM_TC: [usize; 32] = [0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30, 1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31];

/// Rate-matched positions as indices into the flattened `[3][D]` coded bits.
pub fn rate_match_index(d: usize, f: usize, e: usize, rv: usize) -> Vec<usize> {
    let c = 32;
    let r = d.div_ceil(c);
    let kp = r * c;
    let nd = (kp - d) as isize;
    let mut w = vec![usize::MAX; 3 * kp]; // MAX = NULL / filler
    for i in 0..2 {
        let mut n = 0;
        for &p in &PERM_TC {
            for row in 0..r {
                let k = (row * c + p) as isize - nd;
                let v = if k < 0 || (k as usize) < f { usize::MAX } else { i * d + k as usize };
                if i == 0 { w[n] = v } else { w[kp + 2 * n] = v }
                n += 1;
            }
        }
    }
    for k in 0..kp {
        let p = ((PERM_TC[k / r] + c * (k % r) + 1) % kp) as isize - nd;
        w[kp + 2 * k + 1] = if p < 0 { usize::MAX } else { 2 * d + p as usize };
    }
    let ncb = 3 * kp;
    let k0 = r * (2 * ncb.div_ceil(8 * r) * rv + 2);
    let mut out = Vec::with_capacity(e);
    let mut j = 0;
    while out.len() < e {
        let idx = w[(k0 + j) % ncb];
        if idx != usize::MAX {
            out.push(idx);
        }
        j += 1;
    }
    out
}

pub(crate) fn e_sizes(g: usize, qm: usize, c: usize) -> Vec<usize> {
    let gp = g / qm;
    let gr = gp % c;
    (0..c).map(|r| if r + gr < c { qm * (gp / c) } else { qm * gp.div_ceil(c) }).collect()
}

/// LLRs of the G rate-matched bits -> the A info bits, or None if a CRC fails.
pub fn decode_tb(e_llr: &[F], a: usize, qm: usize, rv: usize, iters: usize) -> Option<Vec<u8>> {
    decode_soft(&soft_buffer(e_llr, a, qm, rv)?, a, iters)
}

/// Rate-dematched soft values of one transmission, one 3(K+4) buffer per code block. Buffers of two transmissions of
/// the same transport block (e.g. rv 0 and its retransmission at rv 2) add up: `decode_soft` of the sum combines them.
pub fn soft_buffer(e_llr: &[F], a: usize, qm: usize, rv: usize) -> Option<Vec<Vec<F>>> {
    let (seg, f) = segment_sizes(a + 24)?;
    let c = seg.len();
    let e = e_sizes(e_llr.len(), qm, c);
    let mut out = Vec::with_capacity(c);
    let mut pos = 0;
    for r in 0..c {
        let d = seg[r] + 4;
        let fr = if r == 0 { f } else { 0 };
        let idx = rate_match_index(d, fr, e[r], rv);
        let mut acc = vec![0 as F; 3 * d];
        for (i, &j) in idx.iter().enumerate() {
            acc[j] += e_llr[pos + i];
        }
        pos += e[r];
        out.push(acc);
    }
    Some(out)
}

/// Turbo-decode soft buffers from `soft_buffer` (or a sum of them) into the a-bit transport block, CRCs checked.
pub fn decode_soft(soft: &[Vec<F>], a: usize, iters: usize) -> Option<Vec<u8>> {
    let (seg, f) = segment_sizes(a + 24)?;
    let c = seg.len();
    if soft.len() != c {
        return None;
    }
    let mut b = Vec::with_capacity(a + 24 + f);
    for r in 0..c {
        let k = seg[r];
        let d = k + 4;
        let fr = if r == 0 { f } else { 0 };
        let acc = &soft[r];
        if acc.len() != 3 * d {
            return None;
        }
        let mut dd = [acc[..d].to_vec(), acc[d..2 * d].to_vec(), acc[2 * d..].to_vec()];
        for v in &mut dd[0][..fr] {
            *v += 50.0; // filler bits are known zeros
        }
        // one block: its CRC24A covers the whole block (leading filler zeros don't change it)
        let cb = turbo_decode(&dd, iters, if c > 1 { CRC24B } else { CRC24A });
        if c > 1 {
            if crc(&cb, CRC24B) != 0 {
                return None;
            }
            b.extend_from_slice(&cb[..k - 24]);
        } else {
            b.extend_from_slice(&cb);
        }
    }
    if crc(&b[f..f + a + 24], CRC24A) != 0 {
        return None;
    }
    Some(b[f..f + a].to_vec())
}

// ── encoder, for tests ───────────────────────────────────────────────────────

#[cfg(test)]
pub(crate) fn encode_tb(a: &[u8], g: usize, qm: usize, rv: usize) -> Vec<u8> {
    fn rsc(bits: &[u8]) -> (Vec<u8>, [u8; 3], [u8; 3]) {
        let (mut s1, mut s2, mut s3) = (0u8, 0u8, 0u8);
        let mut z = Vec::with_capacity(bits.len());
        for &b in bits {
            let x = b ^ s2 ^ s3;
            z.push(x ^ s1 ^ s3);
            (s3, s2, s1) = (s2, s1, x);
        }
        let (mut tx, mut tz) = ([0u8; 3], [0u8; 3]);
        for i in 0..3 {
            tx[i] = s2 ^ s3;
            tz[i] = s1 ^ s3;
            (s3, s2, s1) = (s2, s1, 0);
        }
        (z, tx, tz)
    }
    let mut b = a.to_vec();
    let p = crc(a, CRC24A);
    b.extend((0..24).map(|i| ((p >> (23 - i)) & 1) as u8));
    let (seg, f) = segment_sizes(b.len()).unwrap();
    let c = seg.len();
    let mut bits = vec![0u8; f];
    bits.extend_from_slice(&b);
    let e = e_sizes(g, qm, c);
    let (mut out, mut pos) = (Vec::with_capacity(g), 0);
    for r in 0..c {
        let n = seg[r] - if c > 1 { 24 } else { 0 };
        let mut cb = bits[pos..pos + n].to_vec();
        pos += n;
        if c > 1 {
            let q = crc(&cb, CRC24B);
            cb.extend((0..24).map(|i| ((q >> (23 - i)) & 1) as u8));
        }
        let k = cb.len();
        let pi = qpp(k);
        let ci: Vec<u8> = pi.iter().map(|&p| cb[p as usize]).collect();
        let ((z1, tx, tz), (z2, tx2, tz2)) = (rsc(&cb), rsc(&ci));
        let mut d = [vec![0u8; k + 4], vec![0u8; k + 4], vec![0u8; k + 4]];
        for j in 0..k {
            (d[0][j], d[1][j], d[2][j]) = (cb[j], z1[j], z2[j]);
        }
        d[0][k..].copy_from_slice(&[tx[0], tz[1], tx2[0], tz2[1]]);
        d[1][k..].copy_from_slice(&[tz[0], tx[2], tz2[0], tx2[2]]);
        d[2][k..].copy_from_slice(&[tx[1], tz[2], tx2[1], tz2[2]]);
        let dl = k + 4;
        for j in rate_match_index(dl, if r == 0 { f } else { 0 }, e[r], rv) {
            out.push(d[j / dl][j % dl]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turbo_round_trips_one_and_two_blocks() {
        for (a_len, g, qm) in [(1544usize, 4320usize, 2usize), (3112, 8640, 4), (7480, 17280, 4)] {
            let a: Vec<u8> = (0..a_len).map(|i| ((i * 2654435761usize) >> 7 & 1) as u8).collect();
            for rv in [0, 2] {
                let tx = encode_tb(&a, g, qm, rv);
                let llr: Vec<F> = tx.iter().map(|&b| if b == 0 { 3.0 } else { -3.0 }).collect();
                assert_eq!(decode_tb(&llr, a_len, qm, rv, 8).as_deref(), Some(&a[..]), "A={a_len} rv={rv}");
            }
        }
    }

    /// Gaussian LLRs for coded bits: bit 0 -> +2/sigma^2 * (1 + n), deterministic (LCG + Box-Muller).
    fn noisy(tx: &[u8], sigma: f64, seed: &mut u64) -> Vec<F> {
        let mut u = || { *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); ((*seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64 };
        tx.iter().map(|&b| {
            let n = libm::sqrt(-2.0 * libm::log(u())) * libm::cos(2.0 * core::f64::consts::PI * u()) * sigma;
            let x = if b == 0 { 1.0 } else { -1.0 } + n;
            (2.0 * x / (sigma * sigma)) as F
        }).collect()
    }

    /// A retransmission (rv 2) added to the first copy (rv 0) decodes where neither does alone. Sweep on this block
    /// (3368 bits, QPSK, 5760 coded bits, 20 trials each): alone 0/20 from sigma 0.8, combined 20/20 up to 1.1.
    #[test]
    fn retransmission_combining_decodes_where_each_copy_fails() {
        let (a_len, g, qm) = (3368usize, 5760usize, 2usize);
        let a: Vec<u8> = (0..a_len).map(|i| ((i * 2654435761usize) >> 7 & 1) as u8).collect();
        let (t0, t2) = (encode_tb(&a, g, qm, 0), encode_tb(&a, g, qm, 2));
        for trial in 0..5u64 {
            let mut seed = trial * 7919 + 1;
            let (l0, l2) = (noisy(&t0, 0.9, &mut seed), noisy(&t2, 0.9, &mut seed));
            assert!(decode_tb(&l0, a_len, qm, 0, 8).is_none() && decode_tb(&l2, a_len, qm, 2, 8).is_none());
            let (s0, s2) = (soft_buffer(&l0, a_len, qm, 0).unwrap(), soft_buffer(&l2, a_len, qm, 2).unwrap());
            let sum: Vec<Vec<F>> = s0.iter().zip(&s2).map(|(x, y)| x.iter().zip(y).map(|(p, q)| p + q).collect()).collect();
            assert_eq!(decode_soft(&sum, a_len, 8).as_deref(), Some(&a[..]), "trial {trial}");
        }
    }

    #[test]
    fn tbs_lookup() {
        assert_eq!(tbs(11, 18), Some(TBS[10][17] as usize));
        assert_eq!(tbs(29, 10), None);
        assert_eq!(tbs(5, 0), None);
    }
}
