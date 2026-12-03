//! LTE building blocks for C-V2X sidelink (3GPP TS 36.211 / 36.212 Rel-14), ported from
//! `cv2x-decoder/lte.py` via the Java port. Bits are `u8` 0/1; LLRs are positive for bit 0.

use alloc::vec;
use alloc::vec::Vec;

use crate::F;

/// 36.211 7.2 pseudo-random (Gold) sequence of length `n`.
pub fn gold(c_init: u32, n: usize) -> Vec<u8> {
    gold_iter(c_init).take(n).collect()
}

/// The same sequence as `gold`, streamed (no buffer).
pub fn gold_iter(c_init: u32) -> impl Iterator<Item = u8> {
    // two 31-bit LFSRs as shift registers: x1 starts at 1, x2 at c_init, both advanced Nc = 1600 times
    let (mut x1, mut x2) = (1u32, c_init & 0x7fff_ffff);
    let mut step = move || {
        let c = ((x1 ^ x2) & 1) as u8;
        let n1 = (x1 ^ (x1 >> 3)) & 1;
        let n2 = (x2 ^ (x2 >> 1) ^ (x2 >> 2) ^ (x2 >> 3)) & 1;
        x1 = (x1 >> 1) | (n1 << 30);
        x2 = (x2 >> 1) | (n2 << 30);
        c
    };
    for _ in 0..1600 {
        step();
    }
    core::iter::repeat_with(step)
}

/// CRC polynomial: (length, generator without the top bit).
pub type Poly = (u32, u32);
pub const CRC16: Poly = (16, 0x1021);
pub const CRC24A: Poly = (24, 0x86_4CFB);
pub const CRC24B: Poly = (24, 0x80_0063);

/// CRC register after running `bits` through the polynomial (0 = parity checks out).
pub fn crc(bits: &[u8], (l, g): Poly) -> u32 {
    let mask = (1u32 << l) - 1;
    let mut reg = 0u32;
    for &b in bits {
        let top = ((reg >> (l - 1)) & 1) ^ b as u32;
        reg = ((reg << 1) & mask) ^ if top != 0 { g } else { 0 };
    }
    reg
}

pub fn bits_to_int(b: &[u8]) -> u32 {
    b.iter().fold(0, |v, &x| (v << 1) | x as u32)
}

// ── 36.212 5.1.3.1 tail-biting convolutional code (K=7, rate 1/3) ────────────

const G: [u32; 3] = [0o133, 0o171, 0o165];

const fn tbcc_tables() -> ([[u8; 2]; 64], [[[i8; 3]; 2]; 64]) {
    let mut next = [[0u8; 2]; 64];
    let mut out = [[[0i8; 3]; 2]; 64];
    let mut s = 0;
    while s < 64 {
        let mut u = 0;
        while u < 2 {
            let reg = ((u << 6) | s) as u32;
            next[s][u] = ((reg >> 1) & 0x3f) as u8;
            let mut i = 0;
            while i < 3 {
                out[s][u][i] = 1 - 2 * ((reg & G[i]).count_ones() & 1) as i8;
                i += 1;
            }
            u += 1;
        }
        s += 1;
    }
    (next, out)
}
const TBCC: ([[u8; 2]; 64], [[[i8; 3]; 2]; 64]) = tbcc_tables();

/// (next state, +-1 output signs) of the TBCC trellis, for other metric types.
pub(crate) fn tbcc_tables_ref() -> &'static ([[u8; 2]; 64], [[[i8; 3]; 2]; 64]) {
    &TBCC
}

/// Coded bits `[3][K]` (tests only).
pub fn tbcc_encode(c: &[u8]) -> [Vec<u8>; 3] {
    let k = c.len();
    let mut s = 0u32;
    for i in 0..6 {
        s |= (c[k - 1 - i] as u32) << (5 - i);
    }
    let mut d = [vec![0u8; k], vec![0u8; k], vec![0u8; k]];
    for (j, &b) in c.iter().enumerate() {
        let reg = ((b as u32) << 6) | s;
        for i in 0..3 {
            d[i][j] = ((reg & G[i]).count_ones() & 1) as u8;
        }
        s = (reg >> 1) & 0x3f;
    }
    d
}

/// `llr[3][K]` -> K bits. Wrap-around Viterbi over three copies, middle copy kept.
pub fn tbcc_decode(llr: &[Vec<F>; 3]) -> Vec<u8> {
    let (next, out) = &TBCC;
    let k = llr[0].len();
    let n = 3 * k;
    let mut metric = [0 as F; 64];
    let mut surv = vec![0u8; n * 64]; // (prev state << 1) | input
    for j in 0..n {
        let kk = j % k;
        let (l0, l1, l2) = (llr[0][kk], llr[1][kk], llr[2][kk]);
        let mut nw = [F::NEG_INFINITY; 64];
        let row = &mut surv[j * 64..j * 64 + 64];
        for s in 0..64 {
            for u in 0..2 {
                let o = out[s][u];
                let v = metric[s] + o[0] as F * l0 + o[1] as F * l1 + o[2] as F * l2;
                let ns = next[s][u] as usize;
                if v > nw[ns] {
                    nw[ns] = v;
                    row[ns] = ((s as u8) << 1) | u as u8;
                }
            }
        }
        let mx = nw.iter().copied().fold(F::NEG_INFINITY, F::max);
        for s in 0..64 {
            metric[s] = nw[s] - mx;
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

// ── 36.212 5.1.4.2 rate matching for convolutional codes ─────────────────────

const PERM_CC: [usize; 32] = [1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31, 0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30];

/// Circular buffer positions as indices into the `3*D` coded bits (NULLs dropped).
pub fn cc_buffer_index(d: usize) -> Vec<usize> {
    let c = 32;
    let r = d.div_ceil(c);
    let nd = r * c - d;
    let mut idx = Vec::with_capacity(3 * d);
    for stream in 0..3 {
        for &p in &PERM_CC {
            for row in 0..r {
                let k = row * c + p;
                if k >= nd {
                    idx.push(stream * d + k - nd);
                }
            }
        }
    }
    idx
}

pub fn cc_rate_dematch(llr: &[F], d: usize) -> [Vec<F>; 3] {
    let buf = cc_buffer_index(d);
    let mut acc = vec![0 as F; 3 * d];
    for (i, &v) in llr.iter().enumerate() {
        acc[buf[i % buf.len()]] += v;
    }
    [acc[..d].to_vec(), acc[d..2 * d].to_vec(), acc[2 * d..].to_vec()]
}

pub fn cc_rate_match(d: &[Vec<u8>; 3], e: usize) -> Vec<u8> {
    let n = d[0].len();
    let buf = cc_buffer_index(n);
    (0..e).map(|i| { let j = buf[i % buf.len()]; d[j / n][j % n] }).collect()
}

// ── 36.212 5.2.2.8 channel interleaver (no control info) ─────────────────────

/// Transmission order -> coded order: vectors of `qm` values written row-wise, read column-wise.
pub fn deinterleave<T: Copy + Default>(v: &[T], qm: usize, cmux: usize) -> Vec<T> {
    let rmux = v.len() / qm / cmux;
    let mut out = vec![T::default(); v.len()];
    for c in 0..cmux {
        for r in 0..rmux {
            let (src, dst) = ((c * rmux + r) * qm, (r * cmux + c) * qm);
            out[dst..dst + qm].copy_from_slice(&v[src..src + qm]);
        }
    }
    out
}

pub fn interleave(b: &[u8], qm: usize, cmux: usize) -> Vec<u8> {
    let rmux = b.len() / qm / cmux;
    let mut out = vec![0u8; b.len()];
    for c in 0..cmux {
        for r in 0..rmux {
            let (src, dst) = ((r * cmux + c) * qm, (c * rmux + r) * qm);
            out[dst..dst + qm].copy_from_slice(&b[src..src + qm]);
        }
    }
    out
}

// ── 36.211 5.5.1 reference signal base sequences ─────────────────────────────

/// Table 5.5.1.2-2 row u=8 (PSCCH uses only this group).
const PHI24_U8: [i8; 24] = [-3, 1, 3, -3, 1, -1, -3, 3, -3, 3, -1, -1, -1, -1, 1, -3, -3, -3, 1, -3, -3, -3, 1, -3];

fn prime(p: usize) -> bool {
    p >= 2 && (2..).take_while(|q| q * q <= p).all(|q| p % q != 0)
}

/// DMRS of `msc` subcarriers, interleaved re/im: e^{j alpha n} * r_bar_u(n), alpha = 2 pi ncs / 12.
/// Returns None for sizes this receiver never needs (12 subcarriers, other 24-subcarrier groups).
pub fn dmrs(u: usize, msc: usize, ncs: usize) -> Option<Vec<F>> {
    let alpha = 2.0 * core::f64::consts::PI * ncs as f64 / 12.0;
    let (mut nzc, mut q) = (0usize, 0f64);
    if msc != 24 {
        if msc < 36 {
            return None;
        }
        nzc = msc - 1;
        while !prime(nzc) {
            nzc -= 1;
        }
        q = libm::floor(nzc as f64 * (u + 1) as f64 / 31.0 + 0.5);
    } else if u != 8 {
        return None;
    }
    let mut r = vec![0 as F; 2 * msc];
    for n in 0..msc {
        let mut ph = if msc == 24 {
            core::f64::consts::PI * PHI24_U8[n] as f64 / 4.0
        } else {
            let m = (n % nzc) as f64;
            // q*m*(m+1) reaches 1e11: reduce modulo 2*nzc before scaling to keep precision
            let num = (q as u64 * (m as u64) * (m as u64 + 1)) % (2 * nzc as u64);
            -core::f64::consts::PI * num as f64 / nzc as f64
        };
        ph += alpha * n as f64;
        r[2 * n] = libm::cos(ph) as F;
        r[2 * n + 1] = libm::sin(ph) as F;
    }
    Some(r)
}

/// `dmrs` as exact phases in Q32 turns (no floating point), for the fixed-point receiver.
pub fn dmrs_turns(u: usize, msc: usize, ncs: usize) -> Option<Vec<u32>> {
    let (mut nzc, mut q) = (0u64, 0u64);
    if msc != 24 {
        if msc < 36 {
            return None;
        }
        let mut z = msc - 1;
        while !prime(z) {
            z -= 1;
        }
        nzc = z as u64;
        q = (2 * nzc * (u as u64 + 1) + 31) / 62; // floor(nzc (u+1) / 31 + 1/2)
    } else if u != 8 {
        return None;
    }
    let turn = |num: u64, den: u64| (((num % den) << 32) + den / 2) / den; // num/den of a turn, rounded
    Some((0..msc as u64).map(|n| {
        let base = if msc == 24 {
            turn((PHI24_U8[n as usize] as i64).rem_euclid(8) as u64, 8) // pi v / 4
        } else {
            let m = n % nzc;
            (1u64 << 32) - turn(q * m * (m + 1), 2 * nzc) // -pi num / nzc
        };
        (base + turn(ncs as u64 * n, 12)) as u32
    }).collect())
}

/// 36.211 5.5.1.3 group hopping f_gh(ns) for each slot number.
pub fn group_hop_fgh(n_id_rs: u32, ns: &[usize]) -> Vec<usize> {
    let mx = ns.iter().copied().max().unwrap_or(0);
    let c = gold(n_id_rs / 30, 8 * (mx + 1) + 8);
    ns.iter().map(|&s| (0..8).fold(0usize, |v, i| v | (c[8 * s + i] as usize) << i) % 30).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tbcc_chain_round_trips() {
        // SCI format 1 sizes: 32 info + 16 CRC, 480 coded bits over 2 PRBs x 10 columns, QPSK
        let mut a: Vec<u8> = (0..32).map(|i| ((i * 7 + 3) % 5 % 2) as u8).collect();
        let p = crc(&a, CRC16);
        a.extend((0..16).map(|i| ((p >> (15 - i)) & 1) as u8));
        assert_eq!(crc(&a, CRC16), 0);
        let e = cc_rate_match(&tbcc_encode(&a), 480);
        let tx = interleave(&e, 2, 10);
        let scr = gold(510, 480);
        let mut llr: Vec<F> = tx.iter().zip(&scr).map(|(&b, &s)| (1.0 - 2.0 * (b ^ s) as F) * 4.0).collect();
        for v in &mut llr[432..] { *v = 0.0; } // the last column is never transmitted
        for (v, &s) in llr.iter_mut().zip(&scr) { if s != 0 { *v = -*v; } }
        let d = cc_rate_dematch(&deinterleave(&llr, 2, 10), 48);
        assert_eq!(tbcc_decode(&d), a);
    }

    #[test]
    fn gold_matches_reference_construction() {
        // reference: the spec's sequence form, as the Java/Python write it
        let (n, c_init) = (100, 510u32);
        let mut x1 = vec![0u8; 1600 + n + 31];
        let mut x2 = vec![0u8; 1600 + n + 31];
        x1[0] = 1;
        for i in 0..31 { x2[i] = ((c_init >> i) & 1) as u8; }
        for i in 0..n + 1600 {
            x1[i + 31] = x1[i + 3] ^ x1[i];
            x2[i + 31] = x2[i + 3] ^ x2[i + 2] ^ x2[i + 1] ^ x2[i];
        }
        let want: Vec<u8> = (0..n).map(|i| x1[1600 + i] ^ x2[1600 + i]).collect();
        assert_eq!(gold(c_init, n), want);
    }

    #[test]
    fn dmrs_unit_modulus() {
        for (u, msc, ncs) in [(8, 24, 3), (5, 120, 2), (17, 216, 7)] {
            let r = dmrs(u, msc, ncs).unwrap();
            for k in 0..msc { assert!(((r[2 * k] * r[2 * k] + r[2 * k + 1] * r[2 * k + 1]) as f64 - 1.0).abs() < 1e-5); }
        }
    }
}
