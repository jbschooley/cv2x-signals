//! Fixed-point PSSCH receiver for scheduled (SPS) captures: the full data-channel decode an ESP32-C5
//! (RV32IMAC, no FPU, no SIMD) would run once an earlier SCI told it when and where a roadside unit
//! transmits, so no blind search is needed.
//!
//! Datapath, all integer: nibble IQ as Q8 -> polyphase resampler (Q15 taps, i32 accumulate) and
//! phase-accumulator mixer (1024-entry Q15 sine table), computed only for the 13 symbol windows that
//! are needed -> radix-2 FFT with block floating point (shift the block when it nears full scale)
//! -> LS channel estimate, 5-tap smoothing, one reciprocal per subcarrier (no per-RE division) ->
//! Q12 equalized symbols -> mixed-radix (2/3/5) IDFT (undo transform precoding) -> i16 LLRs in
//! 1/16 units, descrambled and written in deinterleaved order -> streaming rate dematch (no index
//! table) into saturating i16 -> windowed max-log-MAP turbo decoder with i32 state metrics, three
//! k-length buffers, streamed QPP and CRC early stop.
//!
//! Float that remains: per capture, up to 3 `atan2` of integer correlations (residual CFO step)
//! and a few phase conversions, soft-float on the ESP32 (inside the 0.5 ms "setup"/"chest" time);
//! per schedule, `prepare` (DMRS sequence, IDFT twiddles, mixer step), ~40 ms soft-float on an
//! ESP32-C5, once per SPS flow. The blind SCI search (`sci_fx`) still has an f32 front end.

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::PI;

use crate::lte;
use crate::phy::{self, Sched, DATA_SYMS, DF, DMRS_SYMS};
use crate::turbo;

/// Resampler phases (taps per phase = 2 * HW). 256 phases: 16 KB of i16 taps (flash on an ESP32).
pub const PH: usize = 256;
pub const HW: usize = 16;
/// Sine table length (one full turn).
pub const SIN_N: usize = 1024;

/// Operation counts of one decode, by stage (one "mac" = one integer multiply + add).
#[derive(Default, Debug, Clone, Copy)]
pub struct Ops {
    pub resample_mac: u64,
    pub mix_rot: u64,
    pub fft_bfly: u64,
    pub eq_mac: u64,
    pub div: u64,
    pub idft_mac: u64,
    pub llr: u64,
    pub dematch: u64,
    pub turbo_acs: u64,
    pub turbo_iters: u64,
    pub atan2: u64,
    /// Optional cycle clock (e.g. `mcycle` on the ESP32): when set, `cyc[stage]` accumulates the
    /// time spent in each `STAGES` entry.
    pub clock: Option<fn() -> u64>,
    pub cyc: [u64; 7],
    last: u64,
}

pub const STAGES: [&str; 7] = ["setup", "resample+mix", "fft", "chest+eq", "idft+llr", "descr+dematch", "turbo"];

impl Ops {
    /// Charge the time since the previous mark to `stage`.
    #[inline]
    pub fn mark(&mut self, stage: usize) {
        if let Some(c) = self.clock {
            let n = c();
            self.cyc[stage] += n.wrapping_sub(self.last);
            self.last = n;
        }
    }
}

impl Ops {
    /// Rough RV32IMAC instruction estimate: a Q15 mac ~3, a complex rotation ~10, a butterfly ~16,
    /// an i64 mac (IDFT, i32 x i16 -> i64) ~7, a 64-bit division ~80, an ACS ~4, a soft-float atan2
    /// ~3000. Load/store overhead is folded into these.
    pub fn instr_estimate(&self) -> u64 {
        3 * self.resample_mac + 10 * self.mix_rot + 16 * self.fft_bfly + 3 * self.eq_mac + 80 * self.div
            + 7 * self.idft_mac + 4 * self.llr + 3 * self.dematch + 4 * self.turbo_acs + 3000 * self.atan2
    }
}

/// Fixed-point tables, borrowed so a microcontroller can keep them in flash.
#[derive(Clone, Copy)]
pub struct FxTab<'a> {
    pub sinc: &'a [i16],
    pub tw512: &'a [i16],
    pub tw1024: &'a [i16],
    pub tw2048: &'a [i16],
    pub sin: &'a [i16],
}

/// Owned tables (host). `view()` lends them as an `FxTab`.
pub struct FxTables {
    pub sinc: Vec<i16>,
    pub tw512: Vec<i16>,
    pub tw1024: Vec<i16>,
    pub tw2048: Vec<i16>,
    pub sin: Vec<i16>,
}

fn q15(x: f64) -> i16 {
    libm::round(x * 32767.0).clamp(-32768.0, 32767.0) as i16
}

impl FxTables {
    pub fn new() -> Self {
        let mut sinc = vec![0i16; PH * 2 * HW];
        for ph in 0..PH {
            let frac = ph as f64 / PH as f64;
            for i in 0..2 * HW {
                let t = frac + HW as f64 - 1.0 - i as f64;
                let v = if t == 0.0 {
                    1.0
                } else {
                    let a = PI * t;
                    libm::sin(a) / a * (0.42 + 0.5 * libm::cos(a / HW as f64) + 0.08 * libm::cos(2.0 * a / HW as f64))
                };
                sinc[ph * 2 * HW + i] = q15(v);
            }
        }
        let tw = |m: usize| (0..m / 2).flat_map(|k| { let a = -2.0 * PI * k as f64 / m as f64; [q15(libm::cos(a)), q15(libm::sin(a))] }).collect();
        let sin = (0..SIN_N).map(|i| q15(libm::sin(2.0 * PI * i as f64 / SIN_N as f64))).collect();
        FxTables { sinc, tw512: tw(512), tw1024: tw(1024), tw2048: tw(2048), sin }
    }

    pub fn view(&self) -> FxTab<'_> {
        FxTab { sinc: &self.sinc, tw512: &self.tw512, tw1024: &self.tw1024, tw2048: &self.tw2048, sin: &self.sin }
    }
}

impl Default for FxTables {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-schedule constants (the same for every capture of one SPS flow): Q15 DMRS, IDFT twiddles,
/// the mixer phase step and the IDFT scale.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub dm: [Vec<i16>; 4],
    pub tw_m: Vec<i16>,
    pub mix_step: u32,
    pub inv_sqrt_m: i64,
}

pub fn prepare(s: &Sched) -> Option<Prepared> {
    let d = phy::pssch_dmrs(s.nx, s.dmrs_nssf, s.msc, s.dmrs_rel)?;
    let dm = core::array::from_fn(|i| d[i].iter().map(|&v| q15(v as f64 * 0.99)).collect());
    let tw_m = (0..s.msc).flat_map(|k| { let a = 2.0 * PI * k as f64 / s.msc as f64; [q15(libm::cos(a)), q15(libm::sin(a))] }).collect();
    let fs2 = DF * s.nfft as f64;
    let f_tot = s.foff_hz as f64 - 0.5 * DF - s.k as f64 * DF - s.cfo;
    let mix_step = libm::round(f_tot / fs2 * 4294967296.0) as i64 as u32;
    let inv_sqrt_m = (32768.0 / libm::sqrt(s.msc as f64)) as i64;
    Some(Prepared { dm, tw_m, mix_step, inv_sqrt_m })
}

#[inline]
fn rot(sin: &[i16], ph: u32) -> (i32, i32) {
    let i = (ph >> 22) as usize;
    (sin[(i + SIN_N / 4) & (SIN_N - 1)] as i32, sin[i] as i32)
}

#[inline]
fn qmul(a: i32, b: i32) -> i32 {
    (a * b + (1 << 14)) >> 15
}

/// In-place radix-2 FFT with block floating point; returns the number of right shifts applied.
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn fft_bfp(x: &mut [i16], n: usize, tw: &[i16], ops: &mut Ops) -> i32 {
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
    let mut exp = 0;
    let mut len = 2;
    while len <= n {
        // a butterfly grows a value by up to 1 + sqrt2: keep the block under 32767 / 2.42
        if x.iter().any(|v| v.unsigned_abs() > 13000) {
            x.iter_mut().for_each(|v| *v >>= 1);
            exp += 1;
        }
        let (step, half) = (n / len, len / 2);
        for i in (0..n).step_by(len) {
            for k in 0..half {
                let (wr, wi) = (tw[2 * k * step] as i32, tw[2 * k * step + 1] as i32);
                let (a, b) = (2 * (i + k), 2 * (i + k + half));
                let (br, bi) = (x[b] as i32, x[b + 1] as i32);
                let vr = (br * wr - bi * wi + (1 << 14)) >> 15;
                let vi = (br * wi + bi * wr + (1 << 14)) >> 15;
                let (ar, ai) = (x[a] as i32, x[a + 1] as i32);
                x[a] = (ar + vr) as i16;
                x[a + 1] = (ai + vi) as i16;
                x[b] = (ar - vr) as i16;
                x[b + 1] = (ai - vi) as i16;
            }
        }
        ops.fft_bfly += (n / 2) as u64;
        len <<= 1;
    }
    exp
}

/// Input of one capture as the resampler sees it: signed nibbles; the DC mean (Q8) and the conj
/// are applied after filtering, which is linear, so the tap loop is just two multiply-adds.
struct Input<'a> {
    raw: &'a [u8],
    conj: bool,
    mi: i32,
    mq: i32,
}

const NIB: [i32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, -8, -7, -6, -5, -4, -3, -2, -1];

/// One symbol window: resample + mix `n` samples starting at resampled index `a`, FFT, and return
/// the `msc` channel bins from `b0` with the half-subcarrier phase applied, plus the block exponent.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn symbol(inp: &Input, s: &Sched, p: &Prepared, t: &FxTab, a: usize, b0: usize, buf: &mut [i16], out: &mut [i16], ops: &mut Ops) -> i32 {
    let n = s.nfft;
    let fs2 = 15_000u64 * n as u64;
    let step = ((s.fs as u64) << 32) / fs2; // input samples per output sample, Q32
    let nin = inp.raw.len() as isize;
    for j in 0..n {
        let jj = (a + j) as u64;
        let pos = jj * step;
        let (mut k0, mut ph) = ((pos >> 32) as isize, (((pos & 0xffff_ffff) * PH as u64 + (1 << 31)) >> 32) as usize);
        if ph >= PH {
            k0 += 1;
            ph = 0;
        }
        let taps = &t.sinc[ph * 2 * HW..(ph + 1) * 2 * HW];
        let first = k0 - HW as isize + 1;
        let (lo, hi) = ((-first).clamp(0, 2 * HW as isize) as usize, (nin - first).clamp(0, 2 * HW as isize) as usize);
        let (mut re, mut im, mut ws) = (0i32, 0i32, 0i32);
        if lo < hi {
            let x = &inp.raw[(first + lo as isize) as usize..(first + hi as isize) as usize];
            for (&v, &w) in x.iter().zip(&taps[lo..hi]) {
                let w = w as i32;
                re += NIB[(v >> 4) as usize] * w;
                im += NIB[(v & 15) as usize] * w;
                ws += w;
            }
        }
        if inp.conj {
            im = -im;
        }
        ops.resample_mac += 2 * 2 * HW as u64;
        // sum((x*256 - mean) * w), as the per-tap form would give, then Q8*Q15 >> 13
        let re = ((((re as i64) << 8) - inp.mi as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
        let im = ((((im as i64) << 8) - inp.mq as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
        let (c, sn) = rot(t.sin, p.mix_step.wrapping_mul(jj as u32));
        buf[2 * j] = ((re * c - im * sn + (1 << 14)) >> 15).clamp(-32768, 32767) as i16;
        buf[2 * j + 1] = ((re * sn + im * c + (1 << 14)) >> 15).clamp(-32768, 32767) as i16;
        ops.mix_rot += 1;
    }
    ops.mark(1);
    let tw = match n { 512 => t.tw512, 1024 => t.tw1024, _ => t.tw2048 };
    let exp = fft_bfp(buf, n, tw, ops);
    // fftshift + the per-symbol half-subcarrier phase pi*a/n (see Subframe::prepare)
    let ph = ((a as u64 % (2 * n as u64)) << 32) / (2 * n as u64);
    let (c, sn) = rot(t.sin, ph as u32);
    let msc = out.len() / 2;
    for i in 0..msc {
        let src = (b0 + i + n / 2) % n;
        let (re, im) = (buf[2 * src] as i32, buf[2 * src + 1] as i32);
        out[2 * i] = ((re * c - im * sn + (1 << 14)) >> 15) as i16;
        out[2 * i + 1] = ((re * sn + im * c + (1 << 14)) >> 15) as i16;
    }
    ops.mix_rot += msc as u64;
    ops.mark(2);
    exp
}

/// Position `q` of the turbo circular buffer -> index into the flattened [3][d] coded bits, or None
/// for a NULL / filler position (36.212 5.1.4.1, the same mapping as `turbo::rate_match_index`).
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn rm_index(q: usize, d: usize, f: usize, r: usize, kp: usize, nd: isize) -> Option<usize> {
    let sys = |n: usize, base: usize| {
        let k = ((n % r) * 32 + turbo::PERM_TC[n / r]) as isize - nd;
        (k >= 0 && k as usize >= f).then(|| base + k as usize)
    };
    if q < kp {
        return sys(q, 0);
    }
    let q2 = q - kp;
    if q2 % 2 == 0 {
        sys(q2 / 2, d)
    } else {
        let kk = q2 / 2;
        let p = ((turbo::PERM_TC[kk / r] + 32 * (kk % r) + 1) % kp) as isize - nd;
        (p >= 0).then(|| 2 * d + p as usize)
    }
}

/// Metric of an unreachable state: far below any real one, far from i32 overflow.
const LOW: i32 = -(1 << 22);
/// LTE RSC trellis: next state for input bit x, and whether the parity output is 0.
const NS: [[usize; 2]; 8] = [[0, 4], [4, 0], [5, 1], [1, 5], [2, 6], [6, 2], [7, 3], [3, 7]];
const PZ: [[bool; 2]; 8] = [[true, false], [true, false], [false, true], [false, true], [false, true], [false, true], [true, false], [true, false]];

/// Branch metric of (state s, input x) from the four values [x=0 p=0, x=0 p=1, x=1 p=0, x=1 p=1].
#[inline(always)]
fn gm(g: &[i32; 4], s: usize, x: usize) -> i32 {
    g[2 * x + (!PZ[s][x]) as usize]
}

/// Input bit of the tail (termination) step from state s: the one that feeds back a zero.
#[inline(always)]
fn tail_x(s: usize) -> usize {
    ((s >> 1) & 1) ^ (s & 1)
}

#[inline(always)]
fn fwd(a: &[i32], g: &[i32; 4], tail: bool) -> [i32; 8] {
    let mut nxt = [LOW; 8];
    for s in 0..8 {
        for x in 0..2 {
            if !tail || x == tail_x(s) {
                let v = a[s] + gm(g, s, x);
                let t = NS[s][x];
                nxt[t] = nxt[t].max(v);
            }
        }
    }
    let m = nxt[0];
    nxt.map(|v| (v - m).max(LOW))
}

#[inline(always)]
fn bwd(b: &[i32; 8], g: &[i32; 4], tail: bool) -> [i32; 8] {
    let mut nb = [LOW; 8];
    for s in 0..8 {
        for x in 0..2 {
            if !tail || x == tail_x(s) {
                nb[s] = nb[s].max(b[NS[s][x]] + gm(g, s, x));
            }
        }
    }
    let m = nb[0];
    nb.map(|v| (v - m).max(LOW))
}

/// Windowed max-log-MAP for one RSC: `lsa` = systematic + a-priori LLR per info bit, `lp` parity,
/// then 3 tail steps. Writes the extrinsic (total - lsa). Alpha is exact (forward, window by
/// window); beta starts `win` steps past each window from equal metrics (exact at the trellis end).
/// Metrics are in doubled LLR units (branch = +-x +-p), halved at the output.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn bcjr_fx(lsa: &[i16], lp: &[i16], tail_s: [i16; 3], tail_p: [i16; 3], ext: &mut [i16], win: usize, alpha: &mut [i32], ops: &mut Ops) {
    let k = lsa.len();
    let n = k + 3;
    let gam = |j: usize| -> [i32; 4] {
        let (x, p) = if j < k { (lsa[j] as i32, lp[j] as i32) } else { (tail_s[j - k] as i32, tail_p[j - k] as i32) };
        [x + p, x - p, -x + p, -x - p]
    };
    let mut a_cur = [LOW; 8];
    a_cur[0] = 0;
    let mut w0 = 0;
    while w0 < n {
        let w1 = (w0 + win).min(n);
        alpha[..8].copy_from_slice(&a_cur);
        for j in w0..w1 {
            let o = (j - w0) * 8;
            let nxt = fwd(&alpha[o..o + 8], &gam(j), j >= k);
            alpha[o + 8..o + 16].copy_from_slice(&nxt);
        }
        ops.turbo_acs += 16 * (w1 - w0) as u64;
        a_cur.copy_from_slice(&alpha[(w1 - w0) * 8..(w1 - w0) * 8 + 8]);
        let e = (w1 + win).min(n);
        let mut b = [0i32; 8];
        if e == n {
            b = [LOW; 8];
            b[0] = 0;
        }
        for j in (w1..e).rev() {
            b = bwd(&b, &gam(j), j >= k);
        }
        for j in (w0..w1).rev() {
            let g = gam(j);
            if j < k {
                let a = &alpha[(j - w0) * 8..(j - w0) * 8 + 8];
                let (mut m0, mut m1) = (i32::MIN, i32::MIN);
                for s in 0..8 {
                    m0 = m0.max(a[s] + gm(&g, s, 0) + b[NS[s][0]]);
                    m1 = m1.max(a[s] + gm(&g, s, 1) + b[NS[s][1]]);
                }
                ext[j] = (((m0 - m1) >> 1) - lsa[j] as i32).clamp(-32767, 32767) as i16;
            }
            b = bwd(&b, &g, j >= k);
        }
        ops.turbo_acs += (16 * (e - w0) + 16 * (w1 - w0)) as u64;
        w0 = w1;
    }
}
/// Turbo window length (steps). 64 keeps the alpha buffer at 2 KB.
pub const WIN: usize = 64;

/// i16 LLRs of the G rate-matched bits (1/16 units) -> the A info bits, or None if a CRC fails.
/// Takes the LLRs by value: every code block is dematched first, then the LLR buffer is freed
/// before the turbo decoder allocates.
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
pub fn decode_tb_fx(e_llr: Vec<i16>, a: usize, qm: usize, rv: usize, iters: usize, ops: &mut Ops) -> Option<Vec<u8>> {
    let (seg, f) = turbo::segment_sizes(a + 24)?;
    let c = seg.len();
    let e = turbo::e_sizes(e_llr.len(), qm, c);
    let mut accs = Vec::with_capacity(c);
    let mut pos = 0;
    for r in 0..c {
        let d = seg[r] + 4;
        let fr = if r == 0 { f } else { 0 };
        let rr = d.div_ceil(32);
        let kp = rr * 32;
        let nd = (kp - d) as isize;
        let ncb = 3 * kp;
        let k0 = rr * (2 * ncb.div_ceil(8 * rr) * rv + 2);
        let mut acc = vec![0i16; 3 * d];
        let (mut got, mut j) = (0, 0);
        while got < e[r] {
            if let Some(idx) = rm_index((k0 + j) % ncb, d, fr, rr, kp, nd) {
                acc[idx] = acc[idx].saturating_add(e_llr[pos + got]);
                got += 1;
            }
            j += 1;
        }
        ops.dematch += j as u64;
        pos += e[r];
        for v in &mut acc[..fr] {
            *v = v.saturating_add(800); // filler bits are known zeros (+50 LLR)
        }
        accs.push(acc);
    }
    drop(e_llr);
    ops.mark(5);
    let mut b = Vec::with_capacity(a + 24 + f);
    let mut alpha = vec![0i32; (WIN + 1) * 8];
    for (r, acc) in accs.iter().enumerate() {
        let k = seg[r];
        let d = k + 4;
        let (d0, rest) = acc.split_at(d);
        let (d1, d2) = rest.split_at(d);
        let poly = if c > 1 { lte::CRC24B } else { lte::CRC24A };
        let cb = turbo_fx(d0, d1, d2, k, iters, poly, &mut alpha, ops);
        ops.mark(6);
        if c > 1 {
            if lte::crc(&cb, lte::CRC24B) != 0 {
                return None;
            }
            b.extend_from_slice(&cb[..k - 24]);
        } else {
            b.extend_from_slice(&cb);
        }
    }
    if lte::crc(&b[f..f + a + 24], lte::CRC24A) != 0 {
        return None;
    }
    Some(b[f..f + a].to_vec())
}

/// QPP interleaver positions streamed: (f1*i + f2*i^2) mod K via d(i) = f1 + f2*(2i+1).
fn qpp_iter(k: usize) -> impl Iterator<Item = usize> {
    let (f1, f2) = turbo::qpp_params(k).expect("K from segment_sizes is always in the table");
    let (mut p, mut d) = (0usize, (f1 + f2) % k);
    (0..k).map(move |_| {
        let out = p;
        p = (p + d) % k;
        d = (d + 2 * f2) % k;
        out
    })
}

/// One code block. Three k-length buffers: `a` holds systematic + a-priori for the next half
/// iteration, `e1` / `e2` the extrinsics; the QPP permutation is streamed, never stored.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn turbo_fx(d0: &[i16], d1: &[i16], d2: &[i16], k: usize, iters: usize, poly: lte::Poly, alpha: &mut [i32], ops: &mut Ops) -> Vec<u8> {
    let ls = &d0[..k];
    let sat = |x: i32| x.clamp(-32767, 32767) as i16;
    let t1s = [d0[k], d2[k], d1[k + 1]];
    let t1p = [d1[k], d0[k + 1], d2[k + 1]];
    let t2s = [d0[k + 2], d2[k + 2], d1[k + 3]];
    let t2p = [d1[k + 2], d0[k + 3], d2[k + 3]];
    let mut a = ls.to_vec();
    let (mut e1, mut e2) = (vec![0i16; k], vec![0i16; k]);
    let mut hard = vec![0u8; k];
    for _ in 0..iters {
        ops.turbo_iters += 1;
        bcjr_fx(&a, &d1[..k], t1s, t1p, &mut e1, WIN, alpha, ops);
        for (i, p) in qpp_iter(k).enumerate() {
            a[i] = sat(ls[p] as i32 + e1[p] as i32);
        }
        bcjr_fx(&a, &d2[..k], t2s, t2p, &mut e2, WIN, alpha, ops);
        for (i, p) in qpp_iter(k).enumerate() {
            a[p] = sat(ls[p] as i32 + e2[i] as i32);
        }
        for i in 0..k {
            hard[i] = ((a[i] as i32 + e1[i] as i32) < 0) as u8;
        }
        if lte::crc(&hard, poly) == 0 {
            break;
        }
    }
    hard
}

/// Mixed-radix (2, 3, 5) DFT with W = exp(+2*pi*i/n), decimation in time, Q15 twiddles from
/// `tw` = exp(+2*pi*i*j/M) for j < M, where `ts` = M/n. Reads `x` at stride `xs` (complex).
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn mr_dft(x: &[i32], xs: usize, n: usize, out: &mut [i32], tw: &[i16], ts: usize, mtot: usize, ops: &mut Ops) {
    if n == 1 {
        out[0] = x[0];
        out[1] = x[1];
        return;
    }
    let p = [2, 3, 5].into_iter().find(|p| n % p == 0).unwrap_or(n);
    let m = n / p;
    for q in 0..p {
        mr_dft(&x[2 * q * xs..], xs * p, m, &mut out[2 * q * m..2 * (q + 1) * m], tw, ts * p, mtot, ops);
    }
    // (a + ib) * tw[j]
    let cm = |(a, b): (i32, i32), j: usize| -> (i32, i32) {
        let (c, s) = (tw[2 * j] as i64, tw[2 * j + 1] as i64);
        (((a as i64 * c - b as i64 * s) >> 15) as i32, ((a as i64 * s + b as i64 * c) >> 15) as i32)
    };
    let step_p = mtot / p; // W_p = tw[M/p]
    for k in 0..m {
        let mut y = [(0i32, 0i32); 5];
        for q in 0..p {
            let v = (out[2 * (q * m + k)], out[2 * (q * m + k) + 1]);
            y[q] = if q * k == 0 { v } else { cm(v, q * k * ts) };
        }
        for r in 0..p {
            let (mut sr, mut si) = (y[0].0, y[0].1);
            for q in 1..p {
                let (a, b) = if q * r % p == 0 { y[q] } else { cm(y[q], (q * r % p) * step_p) };
                sr = sr.wrapping_add(a);
                si = si.wrapping_add(b);
            }
            out[2 * (r * m + k)] = sr;
            out[2 * (r * m + k) + 1] = si;
        }
        ops.idft_mac += (p * p) as u64;
    }
}
/// Decode one scheduled capture: `s` from an earlier decode of the same flow, `p = prepare(s)`.
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
pub fn decode_known(raw: &[u8], s: &Sched, p: &Prepared, t: &FxTab, ops: &mut Ops) -> Option<Vec<u8>> {
    ops.mark(0);
    let n = s.nfft;
    let msc = s.msc;
    // DC mean, as Q8
    let s4 = |x: u8| if x > 7 { x as i32 - 16 } else { x as i32 };
    let (mut si, mut sq) = (0i32, 0i32);
    for &v in raw {
        si += s4(v >> 4);
        sq += s4(v & 15);
    }
    if s.conj {
        sq = -sq;
    }
    let nin = raw.len().max(1) as i32;
    let inp = Input { raw, conj: s.conj, mi: (si << 8) / nin, mq: (sq << 8) / nin };
    ops.div += 2;
    let l_len = (raw.len() as u64 * 15_000 * n as u64 / s.fs as u64) as isize;
    let (cp0, cp) = ((160 * n / 2048) as isize, (144 * n / 2048) as isize);
    let mut sym_pos = [0isize; 14];
    let mut pos_acc = 0isize;
    for (l, sp) in sym_pos.iter_mut().enumerate() {
        let c = if l % 7 == 0 { cp0 } else { cp };
        *sp = pos_acc + c; // window start = symbol start + its CP
        pos_acc += c + n as isize;
    }
    let b0 = s.kch0 - s.k - s.delta + (n / 2) as isize;
    if b0 < 0 || b0 as usize + msc > n {
        return None;
    }
    let b0 = b0 as usize;
    let win = |l: usize| -> Option<usize> {
        let a = s.t0 + sym_pos[l];
        (a >= 0 && a + n as isize <= l_len).then_some(a as usize)
    };
    let mut buf = vec![0i16; 2 * n];
    let mut y = vec![0i16; 2 * msc];
    // channel estimate from the DMRS symbols (h = y * conj(d), aligned to the largest exponent)
    let mut hs: [Option<(Vec<i32>, i32)>; 4] = Default::default();
    for i in 0..4 {
        let Some(a) = win(DMRS_SYMS[i]) else { continue };
        ops.mark(0);
        let e = symbol(&inp, s, p, t, a, b0, &mut buf, &mut y, ops);
        let d = &p.dm[i];
        let mut h = vec![0i32; 2 * msc];
        for kk in 0..msc {
            let (yr, yi, dr, di) = (y[2 * kk] as i32, y[2 * kk + 1] as i32, d[2 * kk] as i32, d[2 * kk + 1] as i32);
            h[2 * kk] = qmul(yr, dr) + qmul(yi, di);
            h[2 * kk + 1] = qmul(yi, dr) - qmul(yr, di);
        }
        ops.eq_mac += 4 * msc as u64;
        hs[i] = Some((h, e));
        ops.mark(3);
    }
    let have: Vec<usize> = (0..4).filter(|&i| hs[i].is_some()).collect();
    let emax = have.iter().filter_map(|&i| hs[i].as_ref().map(|h| h.1)).max()?;
    for h in hs.iter_mut().flatten() {
        let sh = (emax - h.1).min(31) as u32;
        h.0.iter_mut().for_each(|v| *v >>= sh);
        h.1 = emax;
    }
    // residual CFO step between DMRS symbols, plus the known alias branch
    let (mut step_sum, mut steps) = (0f64, 0);
    for w in have.windows(2) {
        let (ha, hb) = (&hs[w[0]].as_ref()?.0, &hs[w[1]].as_ref()?.0);
        let (mut re, mut im) = (0i64, 0i64);
        for kk in 0..msc {
            re += ha[2 * kk] as i64 * hb[2 * kk] as i64 + ha[2 * kk + 1] as i64 * hb[2 * kk + 1] as i64;
            im += ha[2 * kk] as i64 * hb[2 * kk + 1] as i64 - ha[2 * kk + 1] as i64 * hb[2 * kk] as i64;
        }
        ops.eq_mac += 4 * msc as u64;
        ops.atan2 += 1;
        step_sum += libm::atan2(im as f64, re as f64) / (DMRS_SYMS[w[1]] - DMRS_SYMS[w[0]]) as f64;
        steps += 1;
    }
    let wstep = if steps > 0 { step_sum / steps as f64 } else { 0.0 } + s.alias as f64 * 2.0 * PI / 3.0;
    let phase = |ang: f64| -> u32 { libm::round(ang / (2.0 * PI) * 4294967296.0) as i64 as u32 };
    let mut h = vec![0i32; 2 * msc];
    let nh = have.len() as i32;
    for &i in &have {
        let hi = &hs[i].as_ref()?.0;
        let (c, sn) = rot(t.sin, phase(-wstep * DMRS_SYMS[i] as f64));
        for kk in 0..msc {
            h[2 * kk] += (qmul(hi[2 * kk], c) - qmul(hi[2 * kk + 1], sn)) / nh;
            h[2 * kk + 1] += (qmul(hi[2 * kk], sn) + qmul(hi[2 * kk + 1], c)) / nh;
        }
        ops.eq_mac += 4 * msc as u64;
    }
    drop(hs);
    let mut hsm = vec![0i32; 2 * msc];
    for kk in 0..msc {
        let (mut r, mut im) = (0i32, 0i32);
        for j in -2isize..=2 {
            let q2 = (kk as isize + j).clamp(0, msc as isize - 1) as usize;
            r += h[2 * q2];
            im += h[2 * q2 + 1];
        }
        hsm[2 * kk] = r / 5;
        hsm[2 * kk + 1] = im / 5;
    }
    ops.eq_mac += 10 * msc as u64;
    drop(h);
    // one reciprocal per subcarrier: |h|^2 is the same in every symbol (rotation keeps the magnitude)
    let inv: Vec<i64> = (0..msc)
        .map(|kk| {
            let den = hsm[2 * kk] as i64 * hsm[2 * kk] as i64 + hsm[2 * kk + 1] as i64 * hsm[2 * kk + 1] as i64;
            if den == 0 { 0 } else { ((1i64 << 46) / den).min(1 << 30) }
        })
        .collect();
    ops.div += msc as u64;
    let qm = s.qm;
    // LLRs are written descrambled straight into their deinterleaved slot: with 10 columns and msc
    // rows the channel deinterleaver is a transpose, (symbol, subcarrier) -> (subcarrier, symbol)
    let ns = DATA_SYMS.len();
    let mut llr = vec![0i16; ns * msc * qm];
    let mut gold = lte::gold_iter(s.nx.wrapping_mul(1 << 14).wrapping_add(s.nssf as u32 * (1 << 9)).wrapping_add(510));
    let mut z = vec![0i32; 2 * msc];
    let mut zt = vec![0i32; 2 * msc];
    for (si_, &l) in DATA_SYMS.iter().enumerate() {
        let a = if l == 13 { None } else { win(l) };
        let Some(a) = a else {
            gold.nth(msc * qm - 1);
            continue;
        };
        ops.mark(3);
        let ey = symbol(&inp, s, p, t, a, b0, &mut buf, &mut y, ops);
        let (c, sn) = rot(t.sin, phase(wstep * l as f64));
        let shift = ey - emax;
        for kk in 0..msc {
            let (hr, hi) = (qmul(hsm[2 * kk], c) - qmul(hsm[2 * kk + 1], sn), qmul(hsm[2 * kk], sn) + qmul(hsm[2 * kk + 1], c));
            let (yr, yi) = (y[2 * kk] as i64, y[2 * kk + 1] as i64);
            let (nr, ni) = (yr * hr as i64 + yi * hi as i64, yi * hr as i64 - yr * hi as i64);
            let sc = |num: i64| -> i32 {
                let v = (num * inv[kk]) >> 34; // num * 2^12 / |h|^2
                let v = if shift >= 0 { v << shift.min(20) } else { v >> (-shift).min(62) };
                v.clamp(-(1 << 19), 1 << 19) as i32 // headroom for the 1200-point IDFT sum
            };
            z[2 * kk] = sc(nr);
            z[2 * kk + 1] = sc(ni);
        }
        ops.eq_mac += 10 * msc as u64;
        ops.mark(3);
        // IDFT (undo transform precoding): mixed-radix, Q12 in and out, scaled by 1/sqrt(msc)
        mr_dft(&z, 1, msc, &mut zt, &p.tw_m, 1, msc, ops);
        for nn in 0..msc {
            let re = ((zt[2 * nn] as i64 * p.inv_sqrt_m) >> 15) as i32;
            let im = ((zt[2 * nn + 1] as i64 * p.inv_sqrt_m) >> 15) as i32;
            let o = (nn * ns + si_) * qm;
            // LLRs in 1/16 units, clipped at +-20 like the float path; z has 1.0 = 4096
            const CLIP: i32 = 320;
            let v: [i32; 4] = if qm == 2 {
                [(re * 362 + (1 << 14)) >> 15, (im * 362 + (1 << 14)) >> 15, 0, 0] // 2*sqrt2*16/4096
            } else {
                [re >> 7, im >> 7, (2591 - re.abs()) >> 7, (2591 - im.abs()) >> 7] // 2*re*16, (4/sqrt10 - 2|re|)*16
            };
            for b in 0..qm {
                let x = v[b].clamp(-CLIP, CLIP) as i16;
                llr[o + b] = if gold.next() == Some(1) { -x } else { x };
            }
        }
        ops.llr += (msc * qm) as u64;
        ops.mark(4);
    }
    drop(buf);
    drop(z);
    drop(zt);
    drop(hsm);
    drop(inv);
    let bits = decode_tb_fx(llr, s.a, qm, s.rv, 8, ops)?;
    let mut tb = vec![0u8; s.a / 8];
    for (i, &b) in bits.iter().enumerate() {
        tb[i / 8] |= b << (7 - i % 8);
    }
    Some(tb)
}

/// Test vector for an on-device benchmark: a scheduled capture and the bytes it must decode to.
/// Little-endian fields; `write_vec` / `read_vec` are the only (de)serializers.
pub fn write_vec(out: &mut Vec<u8>, s: &Sched, raw: &[u8], tb: &[u8]) {
    let mut w = |v: u32| out.extend_from_slice(&v.to_le_bytes());
    for v in [s.fs, s.foff_hz as u32, s.conj as u32, s.nfft as u32, s.k as u32, s.t0 as u32, s.delta as u32, s.kch0 as u32,
        s.msc as u32, s.qm as u32, s.a as u32, s.nx, s.dmrs_nssf as u32, s.dmrs_rel as u32, s.nssf as u32, s.rv as u32, s.alias as u32,
        raw.len() as u32, tb.len() as u32] {
        w(v);
    }
    out.extend_from_slice(&s.cfo.to_le_bytes());
    out.extend_from_slice(raw);
    out.extend_from_slice(tb);
}

/// Parse one vector from the front of `b`: (schedule, raw IQ, expected TB, bytes consumed).
pub fn read_vec(b: &[u8]) -> Option<(Sched, &[u8], &[u8], usize)> {
    let u = |i: usize| b.get(4 * i..4 * i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let mut f = [0u32; 19];
    for (i, v) in f.iter_mut().enumerate() {
        *v = u(i)?;
    }
    let cfo = f64::from_le_bytes(b.get(76..84)?.try_into().ok()?);
    let (rl, tl) = (f[17] as usize, f[18] as usize);
    let raw = b.get(84..84 + rl)?;
    let tb = b.get(84 + rl..84 + rl + tl)?;
    let s = Sched { fs: f[0], foff_hz: f[1] as i32, conj: f[2] != 0, nfft: f[3] as usize, k: f[4] as i32 as isize, cfo,
        t0: f[5] as i32 as isize, delta: f[6] as i32 as isize, kch0: f[7] as i32 as isize, msc: f[8] as usize, qm: f[9] as usize,
        a: f[10] as usize, nx: f[11], dmrs_nssf: f[12] as usize, dmrs_rel: f[13] != 0, nssf: f[14] as usize, rv: f[15] as usize,
        alias: f[16] as i32 };
    Some((s, raw, tb, 84 + rl + tl))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixed-point turbo decoder round-trips the encoder like the float one.
    #[test]
    fn fx_turbo_round_trips() {
        for (a_len, g, qm) in [(1544usize, 4320usize, 2usize), (3112, 8640, 4)] {
            let a: Vec<u8> = (0..a_len).map(|i| ((i * 2654435761usize) >> 7 & 1) as u8).collect();
            for rv in [0, 2] {
                let tx = turbo::encode_tb(&a, g, qm, rv);
                let llr: Vec<i16> = tx.iter().map(|&b| if b == 0 { 48 } else { -48 }).collect();
                let mut ops = Ops::default();
                assert_eq!(decode_tb_fx(llr, a_len, qm, rv, 8, &mut ops).as_deref(), Some(&a[..]), "A={a_len} rv={rv}");
            }
        }
    }

    /// The mixed-radix DFT matches a direct DFT for the PSSCH sizes (2/3/5-smooth).
    #[test]
    fn mr_dft_matches_direct() {
        for m in [12usize, 216, 360, 1200] {
            let tw: Vec<i16> = (0..m).flat_map(|k| { let a = 2.0 * PI * k as f64 / m as f64; [q15(libm::cos(a)), q15(libm::sin(a))] }).collect();
            let x: Vec<i32> = (0..2 * m).map(|i| (i * 7919 % 8191) as i32 - 4095).collect();
            let mut out = vec![0i32; 2 * m];
            mr_dft(&x, 1, m, &mut out, &tw, 1, m, &mut Ops::default());
            for k in 0..m {
                let (mut re, mut im) = (0f64, 0f64);
                for n in 0..m {
                    let a = 2.0 * PI * (k * n % m) as f64 / m as f64;
                    re += x[2 * n] as f64 * libm::cos(a) - x[2 * n + 1] as f64 * libm::sin(a);
                    im += x[2 * n] as f64 * libm::sin(a) + x[2 * n + 1] as f64 * libm::cos(a);
                }
                let tol = 2e-3 * 4095.0 * (m as f64).sqrt() + 8.0 * m as f64 / 12.0;
                assert!((out[2 * k] as f64 - re).abs() < tol && (out[2 * k + 1] as f64 - im).abs() < tol, "m={m} k={k}");
            }
        }
    }

    /// The streaming rate-dematch index equals the table version.
    #[test]
    fn rm_index_matches_table() {
        for (d, f, e, rv) in [(1572usize, 0usize, 4500usize, 0usize), (1572, 8, 4500, 2), (788, 0, 2000, 0)] {
            let tab = turbo::rate_match_index(d, f, e, rv);
            let (r, kp) = (d.div_ceil(32), d.div_ceil(32) * 32);
            let (nd, ncb) = ((kp - d) as isize, 3 * kp);
            let k0 = r * (2 * ncb.div_ceil(8 * r) * rv + 2);
            let mut got = Vec::new();
            let mut j = 0;
            while got.len() < e {
                if let Some(i) = rm_index((k0 + j) % ncb, d, f, r, kp, nd) {
                    got.push(i);
                }
                j += 1;
            }
            assert_eq!(got, tab);
        }
    }
}
