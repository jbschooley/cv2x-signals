//! IEEE 802.11p DSRC (10 MHz OFDM, US Channel 180 @ 5900 MHz) receiver for `40 MS/s` `cs16`
//! captures centered at 5915 MHz (Ch 183).
//!
//! Because 40 MS/s centered at 5915 MHz spans 5895–5935 MHz, Channel 180 (5895–5905 MHz, centered
//! at -15 MHz offset) is already inside the MT7921 hardware capture bandwidth. This module mixes
//! -15 MHz to baseband, decimates 4x to 10 MS/s, demodulates 802.11p OFDM frames (STF/LTF sync,
//! CFO + pilot phase/slope tracking, 64-pt FFT, soft K=7 Viterbi, descrambler, Ethernet CRC-32),
//! extracts the WSMP (EtherType 0x88DC, EPD or LLC/SNAP) payload, and feeds it into `l2::decode_wsmp`
//! so DSRC SPaT/MAP messages flow into the Android Drive view and HUD identically to C-V2X.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;

use crate::l2::{self, Message};

#[derive(Copy, Clone, Default)]
struct C {
    re: f32,
    im: f32,
}

impl C {
    #[inline]
    const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }
    #[inline]
    fn mul(self, o: Self) -> Self {
        Self::new(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }
    #[inline]
    fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }
    #[inline]
    fn norm2(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.re * s, self.im * s)
    }
    #[inline]
    fn expj(theta: f32) -> Self {
        Self::new(libm::cosf(theta), libm::sinf(theta))
    }
}

// 31-tap symmetric Kaiser (beta=5) sinc LPF for 4x decimation (40 MS/s -> 10 MS/s, fc = 4.85 MHz;
// >72 dB rejection at 10-15 MHz to eliminate the 5915 MHz DC spur and Ch 183 C-V2X energy).
const LPF_TAPS: [f32; 31] = [
    -0.000_706_8,
    -0.001_564_6,
    -0.001_356_2,
    0.001_324_8,
    0.006_223_5,
    0.010_149_3,
    0.007_952_8,
    -0.003_771_8,
    -0.022_152_7,
    -0.036_218_9,
    -0.030_530_3,
    0.006_367_2,
    0.073_165_5,
    0.152_629_3,
    0.217_347_0,
    0.242_283_2,
    0.217_347_0,
    0.152_629_3,
    0.073_165_5,
    0.006_367_2,
    -0.030_530_3,
    -0.036_218_9,
    -0.022_152_7,
    -0.003_771_8,
    0.007_952_8,
    0.010_149_3,
    0.006_223_5,
    0.001_324_8,
    -0.001_356_2,
    -0.001_564_6,
    -0.000_706_8,
];

// Exact 8-point repeating oscillator for +15 MHz shift at 40 MS/s: exp(+j * 2*pi * 15/40 * n) = exp(+j * 3*pi/4 * n).
const SQRT1_2: f32 = core::f32::consts::FRAC_1_SQRT_2;
const MIX_15M: [C; 8] = [
    C::new(1.0, 0.0),
    C::new(-SQRT1_2, SQRT1_2),
    C::new(0.0, -1.0),
    C::new(SQRT1_2, SQRT1_2),
    C::new(-1.0, 0.0),
    C::new(SQRT1_2, -SQRT1_2),
    C::new(0.0, 1.0),
    C::new(-SQRT1_2, -SQRT1_2),
];

// IEEE 802.11a/p LTF frequency-domain sequence for subcarriers -26..+26.
const LTF_53: [i8; 53] = [
    1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1, 1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1,
    0,
    1, -1, -1, 1, 1, -1, 1, -1, 1, -1, -1, -1, -1, -1, 1, 1, -1, -1, 1, -1, 1, -1, 1, 1, 1, 1,
];

const PILOTS: [usize; 4] = [43, 57, 7, 21]; // (-21, -7, +7, +21) mod 64
const PILOT_SIGN: [f32; 4] = [1.0, 1.0, 1.0, -1.0];

const fn data_subcarriers() -> [usize; 48] {
    let mut out = [0usize; 48];
    let mut idx = 0;
    let mut k: i32 = -26;
    while k <= 26 {
        if k != 0 && k != -21 && k != -7 && k != 7 && k != 21 {
            out[idx] = ((k + 64) % 64) as usize;
            idx += 1;
        }
        k += 1;
    }
    out
}
const DATA_SC: [usize; 48] = data_subcarriers();

const fn pilot_polarity_table() -> [f32; 127] {
    let mut s = [1u8; 7];
    let mut out = [1.0f32; 127];
    let mut i = 0;
    while i < 127 {
        let b = s[6] ^ s[3];
        s[6] = s[5];
        s[5] = s[4];
        s[4] = s[3];
        s[3] = s[2];
        s[2] = s[1];
        s[1] = s[0];
        s[0] = b;
        out[i] = if b != 0 { -1.0 } else { 1.0 };
        i += 1;
    }
    out
}
const PILOT_POL: [f32; 127] = pilot_polarity_table();

// K=7 convolutional code (G0=133o, G1=171o) predecessor table: for each next_state (0..64),
// the two predecessors (prev_state, input_bit, out0_sign, out1_sign).
const fn build_viterbi_pred() -> [[(u8, u8, f32, f32); 2]; 64] {
    let mut pred = [[(0u8, 0u8, 0.0f32, 0.0f32); 2]; 64];
    let mut count = [0usize; 64];
    let mut st = 0usize;
    while st < 64 {
        let mut inp = 0usize;
        while inp < 2 {
            let reg = ((inp << 6) | st) as u32;
            let ns = (reg >> 1) as usize;
            let b0 = if ((reg & 0o133).count_ones() & 1) != 0 { 1.0 } else { -1.0 };
            let b1 = if ((reg & 0o171).count_ones() & 1) != 0 { 1.0 } else { -1.0 };
            pred[ns][count[ns]] = (st as u8, inp as u8, b0, b1);
            count[ns] += 1;
            inp += 1;
        }
        st += 1;
    }
    pred
}
const VITERBI_PRED: [[(u8, u8, f32, f32); 2]; 64] = build_viterbi_pred();

/// In-place 64-point radix-2 FFT (`inverse = false`) or unscaled IFFT (`inverse = true`).
fn fft64(buf: &mut [C; 64], inverse: bool) {
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..64 {
        let mut bit = 32usize;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            buf.swap(i, j);
        }
    }
    let sign = if inverse { 1.0f32 } else { -1.0f32 };
    let mut len = 2usize;
    while len <= 64 {
        let half = len / 2;
        let ang = sign * 2.0 * PI / len as f32;
        let wlen = C::expj(ang);
        let mut i = 0usize;
        while i < 64 {
            let mut w = C::new(1.0, 0.0);
            for k in 0..half {
                let u = buf[i + k];
                let v = buf[i + k + half].mul(w);
                buf[i + k] = u.add(v);
                buf[i + k + half] = u.sub(v);
                w = w.mul(wlen);
            }
            i += len;
        }
        len <<= 1;
    }
    if inverse {
        let inv = 1.0 / 64.0;
        for c in buf.iter_mut() {
            *c = c.scale(inv);
        }
    }
}

fn ltf_time_template() -> [C; 64] {
    let mut f = [C::default(); 64];
    for (idx, &v) in LTF_53.iter().enumerate() {
        let k = idx as i32 - 26;
        f[((k + 64) % 64) as usize] = C::new(v as f32, 0.0);
    }
    fft64(&mut f, true);
    for c in f.iter_mut() {
        *c = c.scale(8.0);
    }
    f
}

/// Mix Ch 180 (-15 MHz @ 40 MS/s) to DC, low-pass filter, and decimate 4x -> 10 MS/s.
fn downconvert_ch180(cs16: &[u8]) -> Vec<C> {
    let n40 = cs16.len() / 4;
    if n40 < 64 {
        return Vec::new();
    }
    let n10 = n40 / 4;
    let mut out = vec![C::default(); n10];
    // Polyphase decimation: evaluate 31-tap FIR only at 4*m
    for m in 4..n10.saturating_sub(4) {
        let center = m * 4;
        let mut acc_re = 0.0f32;
        let mut acc_im = 0.0f32;
        for (ti, &h) in LPF_TAPS.iter().enumerate() {
            let idx = center + ti - 15;
            let base = idx * 4;
            let re = i16::from_le_bytes([cs16[base], cs16[base + 1]]) as f32;
            let im = i16::from_le_bytes([cs16[base + 2], cs16[base + 3]]) as f32;
            let osc = MIX_15M[idx & 7];
            acc_re += h * (re * osc.re - im * osc.im);
            acc_im += h * (re * osc.im + im * osc.re);
        }
        out[m] = C::new(acc_re, acc_im);
    }
    out
}

#[derive(Copy, Clone)]
struct RateInfo {
    mod_bits: usize, // 1=BPSK, 2=QPSK, 4=16-QAM
    ncbps: usize,
    ndbps: usize,
    code_rate: u8, // 0=1/2, 1=3/4
}

fn rate_info(rate_field: u8) -> Option<RateInfo> {
    match rate_field {
        0b1101 => Some(RateInfo { mod_bits: 1, ncbps: 48, ndbps: 24, code_rate: 0 }), // 3 Mbps
        0b1111 => Some(RateInfo { mod_bits: 1, ncbps: 48, ndbps: 36, code_rate: 1 }), // 4.5 Mbps
        0b0101 => Some(RateInfo { mod_bits: 2, ncbps: 96, ndbps: 48, code_rate: 0 }), // 6 Mbps (standard DSRC)
        0b0111 => Some(RateInfo { mod_bits: 2, ncbps: 96, ndbps: 72, code_rate: 1 }), // 9 Mbps
        0b1001 => Some(RateInfo { mod_bits: 4, ncbps: 192, ndbps: 96, code_rate: 0 }), // 12 Mbps
        0b1011 => Some(RateInfo { mod_bits: 4, ncbps: 192, ndbps: 144, code_rate: 1 }), // 18 Mbps
        _ => None,
    }
}

fn deinterleave(rx: &[f32], ncbps: usize, nbpsc: usize, out: &mut [f32]) {
    let s = (nbpsc / 2).max(1);
    let col = ncbps / 16;
    for k in 0..ncbps {
        let i = col * (k % 16) + (k / 16);
        let j = s * (i / s) + (i + ncbps - (16 * i) / ncbps) % s;
        out[k] = rx[j];
    }
}

fn viterbi_decode(coded: &[f32], code_rate: u8) -> Vec<u8> {
    let dep: Vec<f32>;
    let soft = if code_rate == 1 {
        // Rate 3/4 puncture [1,1,1,0,0,1] -> 4 coded bits per 3 input bits (6 before puncture)
        let n3 = coded.len() / 4;
        dep = {
            let mut d = vec![0.0f32; n3 * 6];
            for i in 0..n3 {
                d[6 * i] = coded[4 * i];
                d[6 * i + 1] = coded[4 * i + 1];
                d[6 * i + 2] = coded[4 * i + 2];
                d[6 * i + 5] = coded[4 * i + 3];
            }
            d
        };
        &dep[..]
    } else {
        coded
    };

    let n_in = soft.len() / 2;
    let mut pm = [-1e30f32; 64];
    pm[0] = 0.0;
    let mut tb_state = vec![0u8; n_in * 64];
    let mut tb_bit = vec![0u8; n_in * 64];

    for t in 0..n_in {
        let r0 = soft[2 * t];
        let r1 = soft[2 * t + 1];
        let mut npm = [-1e30f32; 64];
        let row = t * 64;
        for ns in 0..64 {
            let (s0, i0, a0, b0) = VITERBI_PRED[ns][0];
            let (s1, i1, a1, b1) = VITERBI_PRED[ns][1];
            let m0 = pm[s0 as usize] + r0 * a0 + r1 * b0;
            let m1 = pm[s1 as usize] + r0 * a1 + r1 * b1;
            if m0 >= m1 {
                npm[ns] = m0;
                tb_state[row + ns] = s0;
                tb_bit[row + ns] = i0;
            } else {
                npm[ns] = m1;
                tb_state[row + ns] = s1;
                tb_bit[row + ns] = i1;
            }
        }
        pm = npm;
    }

    let mut st = 0usize;
    let mut bits = vec![0u8; n_in];
    for t in (0..n_in).rev() {
        let idx = t * 64 + st;
        bits[t] = tb_bit[idx];
        st = tb_state[idx] as usize;
    }
    bits
}

fn descramble_to_bytes(bits: &[u8], length: usize) -> Option<Vec<u8>> {
    if bits.len() < 16 + 8 * length {
        return None;
    }
    // Recover 7-bit scrambler seed from the first 7 zero SERVICE bits
    let mut found_seed = 0u8;
    for seed in 1u8..128 {
        let mut s = [0u8; 7];
        for k in 0..7 {
            s[k] = (seed >> k) & 1;
        }
        let mut ok = true;
        for &bit in &bits[..7] {
            let b = s[6] ^ s[3];
            s.rotate_right(1);
            s[0] = b;
            if b != bit {
                ok = false;
                break;
            }
        }
        if ok {
            found_seed = seed;
            break;
        }
    }
    if found_seed == 0 {
        return None;
    }
    let mut s = [0u8; 7];
    for k in 0..7 {
        s[k] = (found_seed >> k) & 1;
    }
    // Skip 16 SERVICE bits
    for _ in 0..16 {
        let b = s[6] ^ s[3];
        s.rotate_right(1);
        s[0] = b;
    }
    let mut out = Vec::with_capacity(length);
    for bi in 0..length {
        let mut byte = 0u8;
        for bit_idx in 0..8 {
            let b = s[6] ^ s[3];
            s.rotate_right(1);
            s[0] = b;
            let dec = bits[16 + bi * 8 + bit_idx] ^ b;
            byte |= dec << bit_idx;
        }
        out.push(byte);
    }
    Some(out)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Extract WSMP payload bytes from a validated 802.11 Data/QoS Data MPDU (FCS already stripped).
/// Supports both EPD (EtherType `88 dc` immediately after 802.11 header, standard in US DSRC)
/// and LLC/SNAP (`aa aa 03 00 00 00 88 dc`).
pub fn extract_wsmp_from_mpdu(mpdu: &[u8]) -> Option<&[u8]> {
    if mpdu.len() < 28 {
        return None;
    }
    let fc0 = mpdu[0];
    let frame_type = (fc0 >> 2) & 0x03;
    if frame_type != 2 {
        return None; // not a Data frame
    }
    let subtype = (fc0 >> 4) & 0x0f;
    let is_qos = (subtype & 0x08) != 0;
    let fc1 = mpdu[1];
    let to_from_ds = fc1 & 0x03;
    let mut off = 24usize;
    if to_from_ds == 3 {
        off += 6; // Addr4
    }
    if is_qos {
        off += 2; // QoS control
    }
    if mpdu.len() < off + 3 {
        return None;
    }
    // EPD: 2-byte EtherType 0x88DC directly
    if mpdu[off] == 0x88 && mpdu[off + 1] == 0xdc {
        return Some(&mpdu[off + 2..]);
    }
    // LLC/SNAP: AA AA 03 00 00 00 88 DC
    if mpdu.len() >= off + 9
        && mpdu[off..off + 8] == [0xaa, 0xaa, 0x03, 0x00, 0x00, 0x00, 0x88, 0xdc]
    {
        return Some(&mpdu[off + 8..]);
    }
    None
}

/// Demodulate a validated 802.11p MPDU (without 4-byte FCS) from a `40 MS/s` `cs16` burst centered
/// at 5915 MHz (reading Channel 180 at 5900 MHz / -15 MHz offset).
pub fn decode_mpdu_ch180_cs16(cs16: &[u8]) -> Option<Vec<u8>> {
    let x = downconvert_ch180(cs16);
    if x.len() < 480 {
        return None;
    }

    // Fast block-energy check to locate burst start and reject empty Ch 180 bursts immediately.
    let blk = 64usize;
    let nblk = x.len() / blk;
    let mut blk_e = vec![0.0f32; nblk];
    for b in 0..nblk {
        let mut e = 0.0f32;
        for c in &x[b * blk..(b + 1) * blk] {
            e += c.norm2();
        }
        blk_e[b] = e;
    }
    let mut sorted_e = blk_e.clone();
    sorted_e.sort_by(|a, b| a.total_cmp(b));
    let noise_e = sorted_e[nblk / 10].max(1e-6);
    let max_e = sorted_e[nblk - 1];
    if max_e < 4.0 * noise_e {
        return None;
    }
    let act_start_blk = blk_e.iter().position(|&e| e > 4.0 * noise_e)?;
    let act0 = act_start_blk * blk;

    // STF detection: lag = 16 (1.6 us) autocorrelation over 64 samples near burst start.
    let s0 = act0.saturating_sub(64);
    let s1 = (act0 + 280).min(x.len().saturating_sub(80));
    if s0 >= s1 {
        return None;
    }
    let mut best_pk = s0;
    let mut best_m = 0.0f32;
    let mut best_c16 = C::default();
    for i in s0..s1 {
        let mut corr = C::default();
        let mut pow = 1e-6f32;
        for k in 0..64 {
            let a = x[i + k];
            let b = x[i + k + 16];
            corr = corr.add(a.mul(b.conj()));
            pow += a.norm2();
        }
        let m = libm::sqrtf(corr.norm2()) / pow;
        if m > best_m {
            best_m = m;
            best_pk = i;
            best_c16 = corr;
        }
    }
    if best_m < 0.55 {
        return None;
    }

    let cfo_coarse = -libm::atan2f(best_c16.im, best_c16.re) / (2.0 * PI * 16.0);

    // Apply coarse CFO and search for LTF1 + LTF2 peak via 64-pt cross-correlation.
    let ltf_t = ltf_time_template();
    let search_lo = (best_pk + 48).min(x.len().saturating_sub(200));
    let search_hi = (best_pk + 280).min(x.len().saturating_sub(192));
    if search_lo >= search_hi {
        return None;
    }
    let mut xc = vec![C::default(); x.len()];
    let mut ph = 0.0f32;
    let dph_c = -2.0 * PI * cfo_coarse;
    for (i, &v) in x.iter().enumerate() {
        xc[i] = v.mul(C::expj(ph));
        ph += dph_c;
    }

    let mut ltf1 = search_lo;
    let mut best_ltf = -1.0f32;
    for i in search_lo..search_hi {
        let mut d1 = C::default();
        let mut d2 = C::default();
        for k in 0..64 {
            let t_conj = ltf_t[k].conj();
            d1 = d1.add(t_conj.mul(xc[i + k]));
            d2 = d2.add(t_conj.mul(xc[i + 64 + k]));
        }
        let v = libm::sqrtf(d1.norm2()) + libm::sqrtf(d2.norm2());
        if v > best_ltf {
            best_ltf = v;
            ltf1 = i;
        }
    }

    // Fine CFO from LTF1 vs LTF2 (lag = 64).
    let mut c64 = C::default();
    for k in 0..64 {
        c64 = c64.add(xc[ltf1 + k].conj().mul(xc[ltf1 + 64 + k]));
    }
    let mut cfo = cfo_coarse + libm::atan2f(c64.im, c64.re) / (2.0 * PI * 64.0);

    // Re-apply CFO and refine residual CFO via pilot phase step across the first up-to-16 data symbols.
    let apply_cfo = |freq: f32, out: &mut [C]| {
        let step = -2.0 * core::f64::consts::PI * freq as f64;
        for (i, &v) in x.iter().enumerate() {
            let p = (i as f64 * step) as f32;
            out[i] = v.mul(C::expj(p));
        }
    };
    let estimate_h = |sig: &[C], start: usize| -> [C; 64] {
        let mut y1 = [C::default(); 64];
        let mut y2 = [C::default(); 64];
        y1.copy_from_slice(&sig[start..start + 64]);
        y2.copy_from_slice(&sig[start + 64..start + 128]);
        fft64(&mut y1, false);
        fft64(&mut y2, false);
        let mut h = [C::new(1.0, 0.0); 64];
        for (idx, &v) in LTF_53.iter().enumerate() {
            let k = idx as i32 - 26;
            if k != 0 {
                let b = ((k + 64) % 64) as usize;
                let avg = y1[b].add(y2[b]).scale(0.5);
                h[b] = avg.scale(v as f32); // dividing by ±1 == multiplying by ±1
            }
        }
        h
    };

    apply_cfo(cfo, &mut xc);
    let mut h = estimate_h(&xc, ltf1);
    let sig_start = ltf1 + 128;

    // Measure average symbol-to-symbol pilot phase step to remove residual CFO (which causes ICI).
    let mut prev_pv = C::default();
    let mut step_sum = C::default();
    for si in 0..20usize {
        let ds = sig_start + (si + 1) * 80 + 16;
        if ds + 64 > xc.len() {
            break;
        }
        let mut yd = [C::default(); 64];
        yd.copy_from_slice(&xc[ds..ds + 64]);
        fft64(&mut yd, false);
        let pol = PILOT_POL[(si + 1) % 127];
        let mut pv = C::default();
        for p_idx in 0..4 {
            let bin = PILOTS[p_idx];
            let hn2 = h[bin].norm2().max(1e-9);
            let eq = yd[bin].mul(h[bin].conj()).scale(1.0 / hn2);
            pv = pv.add(eq.scale(PILOT_SIGN[p_idx] * pol));
        }
        if si > 0 {
            step_sum = step_sum.add(prev_pv.conj().mul(pv));
        }
        prev_pv = pv;
    }
    if step_sum.norm2() > 0.0 {
        let dph = libm::atan2f(step_sum.im, step_sum.re);
        cfo += dph / (2.0 * PI * 80.0);
        apply_cfo(cfo, &mut xc);
        h = estimate_h(&xc, ltf1);
    }

    // Try standard FFT timing offsets inside the CP (0, -2, -4, +1) to absorb any multipath/LTF jitter.
    for &dt in &[0isize, -2, -4, 1] {
        let ltf_off = (ltf1 as isize + dt) as usize;
        if ltf_off + 128 + 80 > xc.len() {
            continue;
        }
        let h_try = if dt == 0 { h } else { estimate_h(&xc, ltf_off) };
        let sig_s = ltf_off + 128;

        // Decode SIGNAL symbol (BPSK 1/2, 24 bits)
        let mut ys = [C::default(); 64];
        ys.copy_from_slice(&xc[sig_s + 16..sig_s + 80]);
        fft64(&mut ys, false);
        let mut p_sum = C::default();
        for p_idx in 0..4 {
            let bin = PILOTS[p_idx];
            let hn2 = h_try[bin].norm2().max(1e-9);
            let eq = ys[bin].mul(h_try[bin].conj()).scale(1.0 / hn2);
            p_sum = p_sum.add(eq.scale(PILOT_SIGN[p_idx] * PILOT_POL[0]));
        }
        let sig_rot = C::expj(-libm::atan2f(p_sum.im, p_sum.re));
        let mut sig_raw = [0.0f32; 48];
        for (j, &bin) in DATA_SC.iter().enumerate() {
            // MRC soft bit: Re(Y * conj(H) * rot)
            let eq_w = ys[bin].mul(h_try[bin].conj()).mul(sig_rot);
            sig_raw[j] = eq_w.re;
        }
        let mut sig_deint = [0.0f32; 48];
        deinterleave(&sig_raw, 48, 1, &mut sig_deint);
        let sig_bits = viterbi_decode(&sig_deint, 0);
        if sig_bits.len() < 24 {
            continue;
        }
        let parity: u8 = sig_bits[..18].iter().fold(0, |a, &b| a ^ b);
        let rate_field = (sig_bits[0] << 3) | (sig_bits[1] << 2) | (sig_bits[2] << 1) | sig_bits[3];
        let mut length = 0usize;
        for b in 0..12 {
            length |= (sig_bits[5 + b] as usize) << b;
        }
        if parity != 0 || sig_bits[4] != 0 || !(28..=2300).contains(&length) {
            continue;
        }
        let Some(ri) = rate_info(rate_field) else {
            continue;
        };
        let n_sym = (16 + 8 * length + 6).div_ceil(ri.ndbps);
        if sig_s + (n_sym + 1) * 80 > xc.len() {
            continue;
        }

        // Demodulate all DATA symbols with MRC soft weighting + pilot phase + vehicular DD channel tracking.
        for &dd_alpha in &[0.20f32, 0.0f32] {
            let mut h_cur = h_try;
            let mut coded = Vec::with_capacity(n_sym * ri.ncbps);
            let mut sym_raw = [0.0f32; 192];
            let mut sym_deint = [0.0f32; 192];
            let th16 = 2.0 / libm::sqrtf(10.0);

            for si in 0..n_sym {
                let ds = sig_s + (si + 1) * 80 + 16;
                let mut yd = [C::default(); 64];
                yd.copy_from_slice(&xc[ds..ds + 64]);
                fft64(&mut yd, false);

                let pol = PILOT_POL[(si + 1) % 127];
                let mut p_sum = C::default();
                for p_idx in 0..4 {
                    let bin = PILOTS[p_idx];
                    let hn2 = h_cur[bin].norm2().max(1e-9);
                    let eq = yd[bin].mul(h_cur[bin].conj()).scale(PILOT_SIGN[p_idx] * pol / hn2);
                    p_sum = p_sum.add(eq);
                }
                let ph0 = libm::atan2f(p_sum.im, p_sum.re);
                let rot0 = C::expj(-ph0);

                let mut w_idx = 0usize;
                for &bin in &DATA_SC {
                    let hn2 = h_cur[bin].norm2().max(1e-9);
                    let yd_rot = yd[bin].mul(rot0);
                    let eq_w = yd_rot.mul(h_cur[bin].conj());
                    match ri.mod_bits {
                        1 => {
                            sym_raw[w_idx] = eq_w.re;
                            w_idx += 1;
                            if dd_alpha > 0.0 {
                                let xhat = if eq_w.re >= 0.0 { 1.0f32 } else { -1.0f32 };
                                let h_est = yd_rot.scale(xhat);
                                h_cur[bin] = h_cur[bin].scale(1.0 - dd_alpha).add(h_est.scale(dd_alpha));
                            }
                        }
                        2 => {
                            sym_raw[w_idx] = eq_w.re;
                            sym_raw[w_idx + 1] = eq_w.im;
                            w_idx += 2;
                            if dd_alpha > 0.0 {
                                // QPSK constellation points: (±1 ± j) / sqrt(2), so 1 / x_hat = conj(x_hat)
                                let xr = if eq_w.re >= 0.0 { SQRT1_2 } else { -SQRT1_2 };
                                let xi = if eq_w.im >= 0.0 { SQRT1_2 } else { -SQRT1_2 };
                                let h_est = yd_rot.mul(C::new(xr, -xi));
                                h_cur[bin] = h_cur[bin].scale(1.0 - dd_alpha).add(h_est.scale(dd_alpha));
                            }
                        }
                        4 => {
                            let eq = eq_w.scale(1.0 / hn2);
                            sym_raw[w_idx] = eq.re * hn2;
                            sym_raw[w_idx + 1] = (th16 - libm::fabsf(eq.re)) * hn2;
                            sym_raw[w_idx + 2] = eq.im * hn2;
                            sym_raw[w_idx + 3] = (th16 - libm::fabsf(eq.im)) * hn2;
                            w_idx += 4;
                        }
                        _ => {}
                    }
                }
                if dd_alpha > 0.0 {
                    // Also track pilot subcarriers smoothly
                    for p_idx in 0..4 {
                        let bin = PILOTS[p_idx];
                        let h_est = yd[bin].mul(rot0).scale(PILOT_SIGN[p_idx] * pol);
                        h_cur[bin] = h_cur[bin].scale(1.0 - dd_alpha).add(h_est.scale(dd_alpha));
                    }
                }
                deinterleave(&sym_raw[..ri.ncbps], ri.ncbps, ri.mod_bits, &mut sym_deint[..ri.ncbps]);
                coded.extend_from_slice(&sym_deint[..ri.ncbps]);
            }

            let bits = viterbi_decode(&coded, ri.code_rate);
            let Some(payload) = descramble_to_bytes(&bits, length) else {
                continue;
            };
            if payload.len() < 4 {
                continue;
            }
            let body_len = payload.len() - 4;
            let rx_crc = u32::from_le_bytes([
                payload[body_len],
                payload[body_len + 1],
                payload[body_len + 2],
                payload[body_len + 3],
            ]);
            if crc32_ieee(&payload[..body_len]) == rx_crc {
                return Some(payload[..body_len].to_vec());
            }
        }
    }
    None
}

/// Decode any Channel 180 (5900 MHz) 802.11p DSRC SPaT/MAP messages inside a `40 MS/s` `cs16`
/// burst centered at 5915 MHz, returning each message paired with its raw J2735 UPER body bytes.
pub fn decode_ch180_cs16_with_uper(cs16: &[u8], year: i32) -> Vec<(Message, Vec<u8>)> {
    let Some(mpdu) = decode_mpdu_ch180_cs16(cs16) else {
        return Vec::new();
    };
    let Some(wsmp) = extract_wsmp_from_mpdu(&mpdu) else {
        return Vec::new();
    };
    l2::decode_wsmp_with_uper(wsmp, year).unwrap_or_default()
}

/// Decode any Channel 180 (5900 MHz) 802.11p DSRC SPaT/MAP messages inside a `40 MS/s` `cs16`
/// burst centered at 5915 MHz. Returns an empty `Vec` for non-DSRC bursts or non-SPaT/MAP frames.
pub fn decode_ch180_cs16(cs16: &[u8], year: i32) -> Vec<Message> {
    decode_ch180_cs16_with_uper(cs16, year).into_iter().map(|(m, _)| m).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_ieee_standard() {
        assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn extract_wsmp_handles_epd_and_llc_snap() {
        // 26-byte QoS Data header + 2-byte EPD (0x88DC) + WSMP bytes
        let mut epd = vec![0u8; 32];
        epd[0] = 0x88; // QoS Data
        epd[26] = 0x88;
        epd[27] = 0xdc;
        epd[28] = 0x0b;
        assert_eq!(extract_wsmp_from_mpdu(&epd), Some(&epd[28..]));

        // 24-byte Data header + 8-byte LLC/SNAP (AA AA 03 00 00 00 88 DC) + WSMP bytes
        let mut snap = vec![0u8; 36];
        snap[0] = 0x08; // Data
        snap[24..32].copy_from_slice(&[0xaa, 0xaa, 0x03, 0x00, 0x00, 0x00, 0x88, 0xdc]);
        snap[32] = 0x0b;
        assert_eq!(extract_wsmp_from_mpdu(&snap), Some(&snap[32..]));
    }

    #[test]
    fn fft64_roundtrips_ltf() {
        let mut orig = [C::default(); 64];
        for (i, &v) in LTF_53.iter().enumerate() {
            let k = i as i32 - 26;
            orig[((k + 64) % 64) as usize] = C::new(v as f32, 0.0);
        }
        let mut buf = orig;
        fft64(&mut buf, true);
        fft64(&mut buf, false);
        for i in 0..64 {
            assert!((buf[i].re - orig[i].re).abs() < 1e-4);
            assert!((buf[i].im - orig[i].im).abs() < 1e-4);
        }
    }

    #[test]
    fn decodes_real_utah_ch180_dsrc_capture_if_present() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../drive-captures/20261224-screenmate/20261224-174308/usb/mt7921.cs16"
        );
        let Ok(file) = std::fs::File::open(path) else {
            return; // optional local drive capture
        };
        use std::os::unix::fs::FileExt;
        let win_bytes = 64_000 * 4;
        let mut buf = vec![0u8; win_bytes];
        let mut mpdu_ok = 0usize;
        let mut spat_ok = 0usize;
        for idx in [12u64, 37, 72, 157, 159] {
            if file.read_exact_at(&mut buf, idx * win_bytes as u64).is_err() {
                continue;
            }
            if let Some(mpdu) = decode_mpdu_ch180_cs16(&buf) {
                mpdu_ok += 1;
                if let Some(wsmp) = extract_wsmp_from_mpdu(&mpdu) {
                    if let Ok(msgs) = l2::decode_wsmp(wsmp, 2026) {
                        for m in &msgs {
                            if let Message::Spat(s) = m {
                                spat_ok += 1;
                                assert_eq!(s.id, 6390);
                            }
                        }
                    }
                }
            }
        }
        assert!(mpdu_ok >= 2, "expected at least 2 CRC-valid DSRC MPDUs from 20261224-174308");
        assert!(spat_ok >= 2, "expected at least 2 decoded DSRC SPaT messages from 20261224-174308");
    }
}
