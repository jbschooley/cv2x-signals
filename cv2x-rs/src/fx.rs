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
use crate::phy::{Sched, DATA_SYMS, DF, DMRS_SYMS};
use crate::turbo;

/// Resampler phases (taps per phase = 2 * HW). 256 phases: 16 KB of i16 taps (flash on an ESP32).
pub const PH: usize = 256;
pub const HW: usize = 16;
/// Sine table length (one full turn).
pub const SIN_N: usize = 1024;
/// interpolator table h(q / PH) for q = 0..=HW*PH (h is even), zero-padded past the end by
/// SINC_PAD to cover the low-pass span's overhang
pub const SINC_PAD: usize = 512;
pub const SINC_LEN: usize = HW * PH + 1 + SINC_PAD;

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
    /// interpolator h(q / PH) at `sinc[|q|]`, q in -HW*PH..=HW*PH, zero-padded by SINC_PAD
    pub sinc: &'a [i16],
    /// sum of each phase's taps: the DC-removal term when all taps are inside the capture
    pub sinc_sum: &'a [i32],
    pub tw512: &'a [i16],
    pub tw1024: &'a [i16],
    pub tw2048: &'a [i16],
    pub sin: &'a [i16],
}

impl<'a> FxTab<'a> {
    /// Borrow an image written by `FxTables::to_bytes`; None if its size or 4-byte alignment is off.
    #[cfg(target_endian = "little")]
    pub fn from_bytes(b: &'a [u8]) -> Option<FxTab<'a>> {
        let lens = [SINC_LEN, 512, 1024, 2048, SIN_N]; // i16 counts: sinc, tw512, tw1024, tw2048, sin
        if !(b.as_ptr() as usize).is_multiple_of(4) || b.len() != 4 * PH + 2 * lens.iter().sum::<usize>() {
            return None;
        }
        // SAFETY: aligned, in bounds, and every bit pattern is a valid i16/i32
        let sinc_sum = unsafe { core::slice::from_raw_parts(b.as_ptr() as *const i32, PH) };
        let mut o = 4 * PH;
        let mut take = |n: usize| {
            let s = unsafe { core::slice::from_raw_parts(b[o..].as_ptr() as *const i16, n) };
            o += 2 * n;
            s
        };
        let (sinc, tw512, tw1024, tw2048, sin) = (take(lens[0]), take(lens[1]), take(lens[2]), take(lens[3]), take(lens[4]));
        Some(FxTab { sinc, sinc_sum, tw512, tw1024, tw2048, sin })
    }
}

/// Owned tables (host). `view()` lends them as an `FxTab`.
pub struct FxTables {
    pub sinc: Vec<i16>,
    pub sinc_sum: Vec<i32>,
    pub tw512: Vec<i16>,
    pub tw1024: Vec<i16>,
    pub tw2048: Vec<i16>,
    pub sin: Vec<i16>,
}

fn q15(x: f64) -> i16 {
    libm::round(x * 32767.0).clamp(-32768.0, 32767.0) as i16
}

/// Blackman-windowed sinc at t samples.
fn sinc_h(t: f64) -> f64 {
    if t == 0.0 {
        return 1.0;
    }
    let a = PI * t;
    libm::sin(a) / a * (0.42 + 0.5 * libm::cos(a / HW as f64) + 0.08 * libm::cos(2.0 * a / HW as f64))
}

impl FxTables {
    pub fn new() -> Self {
        let sinc = (0..SINC_LEN).map(|q| if q <= HW * PH { q15(sinc_h(q as f64 / PH as f64)) } else { 0 }).collect::<Vec<_>>();
        let tw = |m: usize| (0..m / 2).flat_map(|k| { let a = -2.0 * PI * k as f64 / m as f64; [q15(libm::cos(a)), q15(libm::sin(a))] }).collect();
        let sin = (0..SIN_N).map(|i| q15(libm::sin(2.0 * PI * i as f64 / SIN_N as f64))).collect();
        let sinc_sum = (0..PH).map(|ph| (0..2 * HW).map(|i| sinc[(ph as isize + (PH * (HW - 1)) as isize - (PH * i) as isize).unsigned_abs()] as i32).sum()).collect();
        FxTables { sinc, sinc_sum, tw512: tw(512), tw1024: tw(1024), tw2048: tw(2048), sin }
    }

    /// The tables as one little-endian image a microcontroller build can keep in flash
    /// (`FxTab::from_bytes`): sinc_sum as i32, then sinc, tw512, tw1024, tw2048, sin as i16.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.sinc_sum.iter().flat_map(|v| v.to_le_bytes()).collect();
        for t in [&self.sinc, &self.tw512, &self.tw1024, &self.tw2048, &self.sin] {
            out.extend(t.iter().flat_map(|v| v.to_le_bytes()));
        }
        out
    }

    pub fn view(&self) -> FxTab<'_> {
        FxTab { sinc: &self.sinc, sinc_sum: &self.sinc_sum, tw512: &self.tw512, tw1024: &self.tw1024, tw2048: &self.tw2048, sin: &self.sin }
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

/// (cos, sin) of a Q32 turn in Q30, by an integer Taylor series on the nearest quarter turn
/// (|error| < 1e-8): no soft-float trig on a microcontroller.
fn cos_sin_q30(turn: u32) -> (i64, i64) {
    const TWO_PI_Q30: i64 = 6_746_518_852; // 2 pi * 2^30
    const ONE: i64 = 1 << 30;
    let q = turn.wrapping_add(1 << 29) >> 30;
    let r = turn.wrapping_sub(q << 30) as i32 as i64; // within +-1/8 turn
    let th = (r * TWO_PI_Q30) >> 32;
    let x2 = (th * th) >> 30;
    let m = |a: i64, b: i64| (a * b) >> 30; // Q30 product
    let sn = m(th, ONE - m(x2, ONE - m(x2, ONE - x2 / 42) / 20) / 6);
    let cs = ONE - m(x2, ONE - m(x2, ONE - m(x2, ONE - x2 / 56) / 30) / 12) / 2;
    match q & 3 { 0 => (cs, sn), 1 => (-sn, cs), 2 => (-cs, -sn), _ => (sn, -cs) }
}

/// round(v * k / 2^30), halves away from zero, as `q15` does.
fn q15_of(v: i64, k: i64) -> i16 {
    let p = v as i128 * k as i128;
    let m = (p.unsigned_abs() + (1 << 29)) >> 30;
    (if p < 0 { -(m as i64) } else { m as i64 }).clamp(-32768, 32767) as i16
}

/// The Q15 DMRS of `phy::pssch_dmrs`, computed from exact phases.
fn dmrs_q15(s: &Sched) -> Option<[Vec<i16>; 4]> {
    let (nx, msc) = (s.nx, s.msc);
    let (fss, ncs) = ((nx as usize / 16) % 30, (nx as usize / 2) % 8);
    let ns: [usize; 4] = core::array::from_fn(|m| if s.dmrs_rel { m } else { 4 * s.dmrs_nssf + m });
    let fgh = lte::group_hop_fgh(nx, &ns);
    let mut dm: [Vec<i16>; 4] = Default::default();
    for i in 0..4 {
        let occ = if nx % 2 == 1 && i % 2 == 1 { 1u32 << 31 } else { 0 }; // OCC [+1 -1 +1 -1]
        let tu = lte::dmrs_turns((fgh[i] + fss) % 30, msc, ncs)?;
        dm[i] = tu.iter().flat_map(|&t| { let (c, sn) = cos_sin_q30(t.wrapping_add(occ)); [q15_of(c, 32439), q15_of(sn, 32439)] }).collect(); // 0.99 * 32767
    }
    Some(dm)
}

pub fn prepare(s: &Sched) -> Option<Prepared> {
    let dm = dmrs_q15(s)?;
    let tw_m = (0..s.msc as u64).flat_map(|k| {
        let (c, sn) = cos_sin_q30((((k << 32) + s.msc as u64 / 2) / s.msc as u64) as u32);
        [q15_of(c, 32767), q15_of(sn, 32767)]
    }).collect();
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
/// `tw` is the half-circle table of an FFT `ts` times larger (stride `ts`).
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn fft_bfp(x: &mut [i16], n: usize, tw: &[i16], ts: usize, ops: &mut Ops) -> i32 {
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
    let x = &mut x[..2 * n];
    assert!(tw.len() >= n * ts);
    let mut exp = 0;
    let mut len = 2;
    let mut big = x.iter().any(|v| v.unsigned_abs() > 13000);
    while len <= n {
        // a butterfly grows a value by up to 1 + sqrt2: keep the block under 32767 / 2.42
        if big {
            x.iter_mut().for_each(|v| *v >>= 1);
            exp += 1;
        }
        let mut mx = 0i32; // largest |output| of this stage decides the next shift
        let step = n / len * ts;
        for blk in x.chunks_exact_mut(2 * len) {
            let (lo, hi) = blk.split_at_mut(len);
            for (k, (a, b)) in lo.chunks_exact_mut(2).zip(hi.chunks_exact_mut(2)).enumerate() {
                let (wr, wi) = (tw[2 * k * step] as i32, tw[2 * k * step + 1] as i32);
                let (br, bi) = (b[0] as i32, b[1] as i32);
                let vr = (br * wr - bi * wi + (1 << 14)) >> 15;
                let vi = (br * wi + bi * wr + (1 << 14)) >> 15;
                let (ar, ai) = (a[0] as i32, a[1] as i32);
                let (o0, o1, o2, o3) = (ar + vr, ai + vi, ar - vr, ai - vi);
                a[0] = o0 as i16;
                a[1] = o1 as i16;
                b[0] = o2 as i16;
                b[1] = o3 as i16;
                mx = mx.max((o0 as i16 as i32).abs()).max((o1 as i16 as i32).abs()).max((o2 as i16 as i32).abs()).max((o3 as i16 as i32).abs());
            }
        }
        big = mx > 13000;
        ops.fft_bfly += (n / 2) as u64;
        len <<= 1;
    }
    exp
}

/// Input of one capture as the resampler sees it: signed nibbles; the DC mean (Q8) and the conj
/// are applied after filtering, which is linear, so the tap loop is just two multiply-adds.
pub(crate) struct Input<'a> {
    pub(crate) raw: &'a [u8],
    pub(crate) conj: bool,
    pub(crate) mi: i32,
    pub(crate) mq: i32,
}

impl<'a> Input<'a> {
    /// The capture with its DC mean (Q8) measured, as `decode_known` uses it.
    pub(crate) fn new(raw: &'a [u8], conj: bool) -> Self {
        let s4 = |x: u8| if x > 7 { x as i32 - 16 } else { x as i32 };
        let (mut si, mut sq) = (0i32, 0i32);
        for &v in raw {
            si += s4(v >> 4);
            sq += s4(v & 15);
        }
        if conj {
            sq = -sq;
        }
        let nin = raw.len().max(1) as i32;
        Input { raw, conj, mi: (si << 8) / nin, mq: (sq << 8) / nin }
    }
}

/// Where the allocation is computed: an `m`-point FFT (the smallest power of two holding the
/// allocation plus a guard) of every `r`-th sample at the schedule's `nfft` rate, after mixing the
/// allocation's centre (`cen` bins from DC) to DC. `rho` (Q16) < 1 scales the interpolator into an
/// anti-alias low-pass when the FFT rate is below the capture rate.
pub(crate) struct Geo {
    pub(crate) m: usize,
    pub(crate) r: usize,
    pub(crate) b0: usize,
    pub(crate) cen: isize,
    pub(crate) mix: u32,
    pub(crate) rho: u32,
}

fn geo(s: &Sched, p: &Prepared, b0: usize) -> Geo {
    let (n, msc) = (s.nfft, s.msc);
    let m = (msc + 32).next_power_of_two().clamp(128, n);
    let cen = b0 as isize + (msc / 2) as isize - (n / 2) as isize;
    let mix = p.mix_step.wrapping_sub((cen as i64 * (1i64 << 32) / n as i64) as u32);
    let rho = ((15_000u64 * m as u64) << 16) / s.fs as u64;
    Geo { m, r: n / m, b0: (m - msc) / 2, cen, mix, rho: rho.min(1 << 16) as u32 }
}

/// One symbol window: resample + mix `n` samples starting at resampled index `a`, FFT, and return
/// the `msc` channel bins from `b0` with the half-subcarrier phase applied, plus the block exponent.
/// Scratch length (i16) `symbol` needs for the mixed input samples of one window.
fn mix_len(s: &Sched, g: &Geo) -> usize {
    if g.rho >= 1 << 16 { return 0 }
    let span = ((HW as u64) << 16) / g.rho as u64 + 1;
    2 * ((s.fs as u64 * g.m as u64 * g.r as u64) / (15_000 * s.nfft as u64) + 2 * span + 2) as usize
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
/// The capture interpolated at nfft-rate sample `jj` (fs <= nfft rate), DC removed, not mixed:
/// the same arithmetic as `symbol`'s interpolation path, before its mixer.
pub(crate) fn interp_at(inp: &Input, s: &Sched, t: &FxTab, jj: usize) -> (i32, i32) {
    let step = ((s.fs as u64) << 32) / (15_000u64 * s.nfft as u64);
    let pos = jj as u64 * step;
    let nin = inp.raw.len() as isize;
    let (mut k0, mut ph) = ((pos >> 32) as isize, (((pos & 0xffff_ffff) * PH as u64 + (1 << 31)) >> 32) as usize);
    if ph >= PH {
        k0 += 1;
        ph = 0;
    }
    let top = (ph + PH * (HW - 1)) as isize;
    let first = k0 - HW as isize + 1;
    let (lo, hi) = ((-first).clamp(0, 2 * HW as isize) as usize, (nin - first).clamp(0, 2 * HW as isize) as usize);
    let (mut re, mut im, mut ws) = (0i32, 0i32, 0i32);
    for i in lo..hi {
        let v = inp.raw[(first + i as isize) as usize];
        let w = t.sinc[(top - (PH * i) as isize).unsigned_abs()] as i32;
        re += ((v as i8) >> 4) as i32 * w;
        im += (((v << 4) as i8) >> 4) as i32 * w;
        ws += w;
    }
    if inp.conj {
        im = -im;
    }
    let re = ((((re as i64) << 8) - inp.mi as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
    let im = ((((im as i64) << 8) - inp.mq as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
    (re, im)
}

/// i32 scratch seen as i16 (alignment and size are compatible).
pub(crate) fn as_i16(x: &mut [i32]) -> &mut [i16] {
    // SAFETY: i16 has weaker alignment than i32 and the length covers the same bytes
    unsafe { core::slice::from_raw_parts_mut(x.as_mut_ptr() as *mut i16, 2 * x.len()) }
}

/// The `msc` allocated bins of window `a`, left as i16 pairs at the start of `ar` (FFT buffer:
/// words 0..m, mixer scratch after it). Returns the block exponent.
pub(crate) fn symbol(inp: &Input, s: &Sched, g: &Geo, t: &FxTab, a: usize, ar: &mut [i32], ops: &mut Ops) -> i32 {
    let (n, m) = (s.nfft, g.m);
    let msc = s.msc;
    let (fa, rest) = ar.split_at_mut(m);
    let buf = as_i16(fa);
    let mx = as_i16(rest);
    let fs2 = 15_000u64 * n as u64;
    let step = ((s.fs as u64) << 32) / fs2; // input samples per nfft-rate sample, Q32
    let nin = inp.raw.len() as isize;
    let buf = &mut buf[..2 * m];
    if g.rho < 1 << 16 {
        // low-pass case: mix the window's input samples to baseband first (one rotation each),
        // then filter with real taps; DC removed before mixing. Same Q8 scale as the other path.
        let span = (((HW as u64) << 16) / g.rho as u64 + 1) as isize;
        let pos0 = a as u64 * step;
        let pos1 = (a + (m - 1) * g.r) as u64 * step;
        let k_lo = ((pos0 >> 32) as isize - span + 1).max(0);
        let k_hi = ((pos1 >> 32) as isize + span).min(nin - 1);
        let step_in = ((g.mix as i32 as i64 * fs2 as i64) / s.fs as i64) as u32; // turns per input sample
        let cnt = (k_hi - k_lo + 1).max(0) as usize;
        let mx = &mut mx[..2 * cnt];
        for (i, &v) in inp.raw[k_lo as usize..k_lo as usize + cnt].iter().enumerate() {
            let xr = ((((v as i8) >> 4) as i32) << 8) - inp.mi;
            let xi = (((((v << 4) as i8) >> 4) as i32) << 8) * if inp.conj { -1 } else { 1 } - inp.mq;
            let (c, sn) = rot(t.sin, step_in.wrapping_mul((k_lo as usize + i) as u32));
            mx[2 * i] = ((xr * c - xi * sn + (1 << 14)) >> 15) as i16;
            mx[2 * i + 1] = ((xr * sn + xi * c + (1 << 14)) >> 15) as i16;
        }
        ops.mix_rot += cnt as u64;
        let du = (g.rho as i64) << 8;
        for j in 0..m {
            let pos = (a + j * g.r) as u64 * step;
            let kc = (pos >> 32) as isize;
            let (klo, khi) = ((kc - span + 1).max(k_lo), (kc + span).min(k_hi));
            let (mut re, mut im) = (0i32, 0i32);
            if klo <= khi {
                // tap k weighs h(rho (pos - k)): u in Q24 of a sample, one table step is 2^16
                let mut u = (((pos as i64 - ((klo as i64) << 32)) as i128 * g.rho as i128) >> 24) as i64;
                let o = (klo - k_lo) as usize;
                u += 1 << 15; // table index in Q16, rounded
                let xs = &mx[2 * o..2 * (o + (khi - klo) as usize + 1)];
                // |q| stays under HW*PH + SINC_PAD for these k (span = HW/rho + 1), so no range check
                let lim = SINC_LEN as i64;
                assert!((u >> 16).abs() < lim && ((u - du * (xs.len() / 2 - 1) as i64) >> 16).abs() < lim);
                let (u, du) = (u as i32, du as i32); // |u| < SINC_LEN << 16: fits, and RV32 has no 64-bit ops
                // taps with q = u >> 16 >= 0 read sinc[q]; the rest sinc[-floor(x / 2^16)], from -x upwards
                let npos = if u < 0 { 0 } else { (u / du + 1) as usize }.min(xs.len() / 2);
                let (xp, xn) = xs.split_at(2 * npos);
                let mut q = u;
                for xy in xp.chunks_exact(2) {
                    let w = unsafe { *t.sinc.get_unchecked((q >> 16) as usize) } as i32;
                    q -= du;
                    re += xy[0] as i32 * w;
                    im += xy[1] as i32 * w;
                }
                let mut v = -q + 0xffff; // = -(x) + 2^16 - 1: v >> 16 = ceil(-x / 2^16)
                for xy in xn.chunks_exact(2) {
                    let w = unsafe { *t.sinc.get_unchecked((v >> 16) as usize) } as i32;
                    v += du;
                    re += xy[0] as i32 * w;
                    im += xy[1] as i32 * w;
                }
                ops.resample_mac += 2 * (khi - klo + 1) as u64;
            }
            buf[2 * j] = ((re + (1 << 12)) >> 13).clamp(-32768, 32767) as i16;
            buf[2 * j + 1] = ((im + (1 << 12)) >> 13).clamp(-32768, 32767) as i16;
        }
    }
    for j in 0..if g.rho < 1 << 16 { 0 } else { m } {
        let jj = (a + j * g.r) as u64;
        let pos = jj * step;
        let (mut re, mut im, mut ws) = (0i32, 0i32, 0i32);
        {
            let (mut k0, mut ph) = ((pos >> 32) as isize, (((pos & 0xffff_ffff) * PH as u64 + (1 << 31)) >> 32) as usize);
            if ph >= PH {
                k0 += 1;
                ph = 0;
            }
            let top = (ph + PH * (HW - 1)) as isize; // tap i at |top - PH i|
            let first = k0 - HW as isize + 1;
            let (lo, hi) = ((-first).clamp(0, 2 * HW as isize) as usize, (nin - first).clamp(0, 2 * HW as isize) as usize);
            if lo < hi {
                let x = &inp.raw[(first + lo as isize) as usize..(first + hi as isize) as usize];
                // tap i reads sinc[top - PH i] while that is >= 0, then sinc[PH i - top]
                let npos = ((top as usize / PH + 1).max(lo).min(hi)) - lo;
                let (xp, xn) = x.split_at(npos);
                let mut q = (top as usize).wrapping_sub(PH * lo); // unused when xp is empty
                for &v in xp {
                    let w = t.sinc[q] as i32;
                    q = q.wrapping_sub(PH);
                    re += ((v as i8) >> 4) as i32 * w; // signed high nibble (I)
                    im += (((v << 4) as i8) >> 4) as i32 * w; // signed low nibble (Q)
                }
                let mut q = (PH * (lo + npos)).wrapping_sub(top as usize); // unused when xn is empty
                for &v in xn {
                    let w = t.sinc[q] as i32;
                    q += PH;
                    re += ((v as i8) >> 4) as i32 * w;
                    im += (((v << 4) as i8) >> 4) as i32 * w;
                }
                ws = if lo == 0 && hi == 2 * HW { t.sinc_sum[ph] } else { (lo..hi).map(|i| t.sinc[(top - (PH * i) as isize).unsigned_abs()] as i32).sum() };
            }
            ops.resample_mac += 2 * 2 * HW as u64;
        }
        if inp.conj {
            im = -im;
        }
        // sum((x*256 - mean) * w), as the per-tap form would give, then Q8*Q15 >> 13
        let re = ((((re as i64) << 8) - inp.mi as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
        let im = ((((im as i64) << 8) - inp.mq as i64 * ws as i64 + (1 << 12)) >> 13) as i32;
        let (c, sn) = rot(t.sin, g.mix.wrapping_mul(jj as u32));
        buf[2 * j] = ((re * c - im * sn + (1 << 14)) >> 15).clamp(-32768, 32767) as i16;
        buf[2 * j + 1] = ((re * sn + im * c + (1 << 14)) >> 15).clamp(-32768, 32767) as i16;
        ops.mix_rot += 1;
    }
    ops.mark(1);
    let (tw, ts) = match m { 2048 => (t.tw2048, 1), 1024 => (t.tw1024, 1), _ => (t.tw512, 512 / m) };
    let exp = fft_bfp(buf, m, tw, ts, ops);
    // fftshift + the per-symbol phase of the half-subcarrier and centring shifts, pi a (1 + 2 cen) / n
    let ph = (((a as i64 * (1 + 2 * g.cen as i64)).rem_euclid(2 * n as i64) as u64) << 32) / (2 * n as u64);
    let (c, sn) = rot(t.sin, ph as u32);
    buf.rotate_left(2 * ((g.b0 + m / 2) % m)); // the allocation's first bin to the front
    for v in buf[..2 * msc].chunks_exact_mut(2) {
        let (re, im) = (v[0] as i32, v[1] as i32);
        v[0] = ((re * c - im * sn + (1 << 14)) >> 15) as i16;
        v[1] = ((re * sn + im * c + (1 << 14)) >> 15) as i16;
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

/// One forward step of the LTE RSC trellis for a data bit (u = x+p, v = x-p), written out from
/// NS/PZ: `fwd(.., false)` without the table lookups or the renormalisation (`norm`, once per
/// window: metrics grow by < 2^16 a step, and only their differences are used).
#[inline(always)]
fn fwd_d(a: &[i32], u: i32, v: i32) -> [i32; 8] {
    [
        (a[0] + u).max(a[1] - u),
        (a[2] - v).max(a[3] + v),
        (a[4] + v).max(a[5] - v),
        (a[6] - u).max(a[7] + u),
        (a[0] - u).max(a[1] + u),
        (a[2] + v).max(a[3] - v),
        (a[4] - v).max(a[5] + v),
        (a[6] + u).max(a[7] - u),
    ]
}

/// One backward step for a data bit: `bwd(.., false)` before renormalisation.
#[inline(always)]
fn bwd_d(b: &[i32; 8], u: i32, v: i32) -> [i32; 8] {
    [
        (b[0] + u).max(b[4] - u),
        (b[4] + u).max(b[0] - u),
        (b[5] + v).max(b[1] - v),
        (b[1] + v).max(b[5] - v),
        (b[2] + v).max(b[6] - v),
        (b[6] + v).max(b[2] - v),
        (b[7] + u).max(b[3] - u),
        (b[3] + u).max(b[7] - u),
    ]
}

#[inline(always)]
fn norm(a: [i32; 8]) -> [i32; 8] {
    let m = a[0];
    a.map(|x| (x - m).max(LOW))
}

/// One constituent decoder, windowed max-log-MAP. The systematic input of step j is
/// ls[i] + w[i] (1/16 LLR units) with i = j, or i = pi(j) when `qpp` is
/// given (decoder 2); its extrinsic replaces w[i] in place: w[i] is last read at the step that
/// writes it. With `hard`, also sets bit i (MSB first) when its a-posteriori LLR is negative.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn bcjr_fx(ls: &[i8], lp: &[i8], w: &mut [i8], qpp: Option<Qpp>, tail_s: [i16; 3], tail_p: [i16; 3], mut hard: Option<&mut [u8]>, alpha: &mut [i32], ops: &mut Ops) {
    let k = w.len();
    let n = k + 3;
    let win = WIN;
    let gam = |j: usize| -> [i32; 4] {
        let (x, p) = (tail_s[j - k] as i32, tail_p[j - k] as i32);
        [x + p, x - p, -x + p, -x - p]
    };
    let mut lsa = [0i32; 2 * WIN]; // systematic+a-priori input of steps w0..e
    let mut idx = [0u16; 2 * WIN];
    let mut q = qpp;
    let mut filled = 0; // steps staged so far; [w1, e) of one window is [w0, ..) of the next
    let mut a_cur = [LOW; 8];
    a_cur[0] = 0;
    let mut w0 = 0;
    while w0 < n {
        let w1 = (w0 + win).min(n);
        let e = (w1 + win).min(n);
        if w0 > 0 {
            // still valid: the last window wrote w[] only at its own steps' indices
            lsa.copy_within(win..2 * win, 0);
            idx.copy_within(win..2 * win, 0);
        }
        for j in filled..e.min(k) {
            let i = match q.as_mut() { Some(q) => q.next(), None => j };
            idx[j - w0] = i as u16;
            lsa[j - w0] = ls[i] as i32 + w[i] as i32;
        }
        filled = filled.max(e.min(k));
        alpha[..8].copy_from_slice(&a_cur);
        for j in w0..w1 {
            let o = (j - w0) * 8;
            let nxt = if j < k {
                let (x, p) = (lsa[j - w0], lp[j] as i32);
                fwd_d(&alpha[o..o + 8], x + p, x - p)
            } else {
                fwd(&norm(alpha[o..o + 8].try_into().unwrap()), &gam(j), true)
            };
            alpha[o + 8..o + 16].copy_from_slice(&nxt);
        }
        ops.turbo_acs += 16 * (w1 - w0) as u64;
        a_cur = norm(alpha[(w1 - w0) * 8..(w1 - w0) * 8 + 8].try_into().unwrap());
        let mut b = [0i32; 8];
        if e == n {
            b = [LOW; 8];
            b[0] = 0;
        }
        for j in (w1..e).rev() {
            b = if j < k { let (x, p) = (lsa[j - w0], lp[j] as i32); bwd_d(&b, x + p, x - p) } else { bwd(&norm(b), &gam(j), true) };
        }
        b = norm(b);
        for j in (w0..w1).rev() {
            if j < k {
                let (x, p) = (lsa[j - w0], lp[j] as i32);
                let (u, v) = (x + p, x - p);
                let a = &alpha[(j - w0) * 8..(j - w0) * 8 + 8];
                // x=0 and x=1 branch sums, from NS/PZ (u on states 0,1,6,7; v on 2..5)
                let m0 = (u + (a[0] + b[0]).max(a[1] + b[4]).max(a[6] + b[7]).max(a[7] + b[3]))
                    .max(v + (a[2] + b[5]).max(a[3] + b[1]).max(a[4] + b[2]).max(a[5] + b[6]));
                let m1 = (-u + (a[0] + b[4]).max(a[1] + b[0]).max(a[6] + b[3]).max(a[7] + b[7]))
                    .max(-v + (a[2] + b[1]).max(a[3] + b[5]).max(a[4] + b[6]).max(a[5] + b[2]));
                let ext = (((m0 - m1) >> 1) - x).clamp(-127, 127); // as i8: costs no decodes on the recordings
                let i = idx[j - w0] as usize;
                w[i] = ext as i8;
                if let Some(h) = hard.as_deref_mut() {
                    if x + ext < 0 { h[i / 8] |= 0x80 >> (i % 8) }
                }
                b = bwd_d(&b, u, v);
            } else {
                b = bwd(&norm(b), &gam(j), true);
            }
        }
        ops.turbo_acs += (16 * (e - w0) + 16 * (w1 - w0)) as u64;
        w0 = w1;
    }
}
/// Turbo window length (steps). 64 keeps the alpha buffer at 2 KB.
pub const WIN: usize = 64;

/// Decode the G rate-matched i8 LLRs (1/16 units), returning the transport block if its CRC passes.
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
pub fn decode_tb_fx(e_llr: Vec<i8>, a: usize, qm: usize, rv: usize, iters: usize, ops: &mut Ops) -> Option<Vec<u8>> {
    let g = e_llr.len();
    decode_rate_matched(e_llr.into_iter(), g, a, qm, rv, iters, ops)
}

#[cfg_attr(feature = "iram", link_section = ".rwtext")]
fn decode_rate_matched(
    llr: impl Iterator<Item = i8>, g: usize, a: usize, qm: usize, rv: usize, iters: usize, ops: &mut Ops,
) -> Option<Vec<u8>> {
    // one code block at a time: dematch it (i8, 1/16 LLR units), decode it, keep its bits packed
    let mut llr = Some(llr);
    let (seg, f) = turbo::segment_sizes(a + 24)?;
    let c = seg.len();
    let e = turbo::e_sizes(g, qm, c);
    let mut tb = vec![0u8; (f + a + 24).div_ceil(8)];
    let mut nb = 0; // bits written to tb
    let mut alpha = vec![0i32; (WIN + 1) * 8];
    for r in 0..c {
        let k = seg[r];
        let d = k + 4;
        let fr = if r == 0 { f } else { 0 };
        let rr = d.div_ceil(32);
        let kp = rr * 32;
        let nd = (kp - d) as isize;
        let ncb = 3 * kp;
        let mut q = rr * (2 * ncb.div_ceil(8 * rr) * rv + 2) % ncb;
        let mut acc = vec![0i8; 3 * d];
        let mut visited = 0usize;
        let input = llr.as_mut()?;
        for _ in 0..e[r] {
            let value = input.next()?;
            loop {
                let idx = rm_index(q, d, fr, rr, kp, nd);
                q += 1;
                if q == ncb {
                    q = 0;
                }
                visited += 1;
                if let Some(idx) = idx {
                    acc[idx] = acc[idx].saturating_add(value);
                    break;
                }
            }
        }
        ops.dematch += visited as u64;
        if r == c - 1 {
            drop(llr.take()); // free the LLRs before the last turbo decode
        }
        for v in &mut acc[..fr] {
            *v = i8::MAX; // filler bits are known zeros
        }
        ops.mark(5);
        let poly = if c > 1 { lte::CRC24B } else { lte::CRC24A };
        let cb = turbo_fx(&acc, k, iters, poly, &mut alpha, ops);
        drop(acc);
        ops.mark(6);
        if c > 1 && crc_bits(&cb, 0, k, lte::CRC24B) != 0 {
            return None;
        }
        let keep = if c > 1 { k - 24 } else { k };
        for i in 0..keep {
            if cb[i / 8] & (0x80 >> (i % 8)) != 0 { tb[(nb + i) / 8] |= 0x80 >> ((nb + i) % 8) }
        }
        nb += keep;
    }
    if crc_bits(&tb, f, a + 24, lte::CRC24A) != 0 {
        return None;
    }
    Some((0..a / 8).map(|i| (0..8).fold(0u8, |v, b| { let x = f + 8 * i + b; v << 1 | (tb[x / 8] >> (7 - x % 8)) & 1 })).collect())
}

/// `lte::crc` of `n` packed (MSB-first) bits starting at bit `off`.
fn crc_bits(b: &[u8], off: usize, n: usize, (l, g): lte::Poly) -> u32 {
    let mask = (1u32 << l) - 1;
    let mut reg = 0u32;
    for x in off..off + n {
        let top = ((reg >> (l - 1)) & 1) ^ ((b[x / 8] >> (7 - x % 8)) & 1) as u32;
        reg = ((reg << 1) & mask) ^ if top != 0 { g } else { 0 };
    }
    reg
}

/// QPP interleaver positions streamed: (f1*i + f2*i^2) mod K via d(i) = f1 + f2*(2i+1).
/// QPP interleaver pi(j) stepped forward without a division: p, d < k and the increments are < k.
#[derive(Clone, Copy)]
struct Qpp {
    p: usize,
    d: usize,
    f22: usize,
    k: usize,
}

impl Qpp {
    fn new(k: usize) -> Self {
        let (f1, f2) = turbo::qpp_params(k).expect("K from segment_sizes is always in the table");
        Qpp { p: 0, d: (f1 + f2) % k, f22: (2 * f2) % k, k }
    }

    #[inline(always)]
    fn next(&mut self) -> usize {
        let out = self.p;
        self.p += self.d;
        if self.p >= self.k { self.p -= self.k }
        self.d += self.f22;
        if self.d >= self.k { self.d -= self.k }
        out
    }
}

/// One code block. Three k-length buffers: `a` holds systematic + a-priori for the next half
/// iteration, `e1` / `e2` the extrinsics; the QPP permutation is streamed, never stored.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "iram", link_section = ".rwtext")]
/// Decode one code block from its dematched streams `acc` = d0|d1|d2 (each k+4, 1/16 LLR units):
/// the hard bits, packed MSB first. State: one in-place extrinsic buffer and the packed bits.
fn turbo_fx(acc: &[i8], k: usize, iters: usize, poly: lte::Poly, alpha: &mut [i32], ops: &mut Ops) -> Vec<u8> {
    let d = k + 4;
    let (d0, rest) = acc.split_at(d);
    let (d1, d2) = rest.split_at(d);
    let t = |v: i8| v as i16;
    let t1s = [t(d0[k]), t(d2[k]), t(d1[k + 1])];
    let t1p = [t(d1[k]), t(d0[k + 1]), t(d2[k + 1])];
    let t2s = [t(d0[k + 2]), t(d2[k + 2]), t(d1[k + 3])];
    let t2p = [t(d1[k + 2]), t(d0[k + 3]), t(d2[k + 3])];
    let ls = &d0[..k];
    let mut w = vec![0i8; k]; // decoder 2's extrinsic for decoder 1 and back, natural order
    let mut hard = vec![0u8; k.div_ceil(8)];
    for _ in 0..iters {
        ops.turbo_iters += 1;
        bcjr_fx(ls, &d1[..k], &mut w, None, t1s, t1p, None, alpha, ops);
        hard.fill(0);
        bcjr_fx(ls, &d2[..k], &mut w, Some(Qpp::new(k)), t2s, t2p, Some(&mut hard), alpha, ops);
        if crc_bits(&hard, 0, k, poly) == 0 {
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
    let tw_k = |q: usize, k: usize, v: (i32, i32)| if k == 0 { v } else { cm(v, q * k * ts) };
    if p == 2 {
        for k in 0..m {
            let (i0, i1) = (2 * k, 2 * (m + k));
            let (a, b) = (out[i0], out[i0 + 1]);
            let (c, d) = tw_k(1, k, (out[i1], out[i1 + 1]));
            out[i0] = a.wrapping_add(c);
            out[i0 + 1] = b.wrapping_add(d);
            out[i1] = a.wrapping_sub(c);
            out[i1 + 1] = b.wrapping_sub(d);
        }
        ops.idft_mac += 4 * m as u64;
        return;
    }
    if p == 3 {
        // W = e^{+j 2pi/3}: y1 W + y2 W^2 = -(y1 + y2)/2 +- j sqrt(3)/2 (y1 - y2)
        const S3: i64 = 28378; // sqrt(3)/2, Q15
        for k in 0..m {
            let (i0, i1, i2) = (2 * k, 2 * (m + k), 2 * (2 * m + k));
            let (y0r, y0i) = (out[i0], out[i0 + 1]);
            let (y1r, y1i) = tw_k(1, k, (out[i1], out[i1 + 1]));
            let (y2r, y2i) = tw_k(2, k, (out[i2], out[i2 + 1]));
            let (tr, ti) = (y1r.wrapping_add(y2r), y1i.wrapping_add(y2i));
            let (ar, ai) = (y0r.wrapping_sub(tr >> 1), y0i.wrapping_sub(ti >> 1));
            let br = ((y1r.wrapping_sub(y2r) as i64 * S3) >> 15) as i32;
            let bi = ((y1i.wrapping_sub(y2i) as i64 * S3) >> 15) as i32;
            out[i0] = y0r.wrapping_add(tr);
            out[i0 + 1] = y0i.wrapping_add(ti);
            out[i1] = ar.wrapping_sub(bi);
            out[i1 + 1] = ai.wrapping_add(br);
            out[i2] = ar.wrapping_add(bi);
            out[i2 + 1] = ai.wrapping_sub(br);
        }
        ops.idft_mac += 9 * m as u64;
        return;
    }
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
    let inp = Input::new(raw, s.conj); // DC mean, as Q8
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
    let g = geo(s, p, b0);
    // one scratch for FFT + mixer, then (per data symbol) bins | z | IDFT output
    let mut ar = vec![0i32; (g.m + mix_len(s, &g).div_ceil(2)).max(4 * msc)];
    // channel estimate from the DMRS symbols (h = y * conj(d), aligned to the largest exponent)
    // stored as i16, saturating: the FFT's block scaling keeps |h| well inside it in practice
    let mut hs: [Option<(Vec<i16>, i32)>; 4] = Default::default();
    for i in 0..4 {
        let Some(a) = win(DMRS_SYMS[i]) else { continue };
        ops.mark(0);
        let e = symbol(&inp, s, &g, t, a, &mut ar, ops);
        let y = &as_i16(&mut ar)[..2 * msc];
        let d = &p.dm[i];
        let mut h = vec![0i16; 2 * msc];
        for kk in 0..msc {
            let (yr, yi, dr, di) = (y[2 * kk] as i32, y[2 * kk + 1] as i32, d[2 * kk] as i32, d[2 * kk + 1] as i32);
            h[2 * kk] = (qmul(yr, dr) + qmul(yi, di)).clamp(-32768, 32767) as i16;
            h[2 * kk + 1] = (qmul(yi, dr) - qmul(yr, di)).clamp(-32768, 32767) as i16;
        }
        ops.eq_mac += 4 * msc as u64;
        hs[i] = Some((h, e));
        ops.mark(3);
    }
    let have: Vec<usize> = (0..4).filter(|&i| hs[i].is_some()).collect();
    let emax = have.iter().filter_map(|&i| hs[i].as_ref().map(|h| h.1)).max()?;
    // h of DMRS i at index x, aligned to the largest exponent
    let hv = |h: &(Vec<i16>, i32), x: usize| -> i32 { (h.0[x] as i32) >> (emax - h.1).min(31) };
    // residual CFO step between DMRS symbols, plus the known alias branch
    let (mut step_sum, mut steps) = (0f64, 0);
    for w in have.windows(2) {
        let (ha, hb) = (hs[w[0]].as_ref()?, hs[w[1]].as_ref()?);
        let (mut re, mut im) = (0i64, 0i64);
        for kk in 0..msc {
            let (ar_, ai, br, bi) = (hv(ha, 2 * kk) as i64, hv(ha, 2 * kk + 1) as i64, hv(hb, 2 * kk) as i64, hv(hb, 2 * kk + 1) as i64);
            re += ar_ * br + ai * bi;
            im += ar_ * bi - ai * br;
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
        let hi = hs[i].as_ref()?;
        let (c, sn) = rot(t.sin, phase(-wstep * DMRS_SYMS[i] as f64));
        for kk in 0..msc {
            let (xr, xi) = (hv(hi, 2 * kk), hv(hi, 2 * kk + 1));
            h[2 * kk] += (qmul(xr, c) - qmul(xi, sn)) / nh;
            h[2 * kk + 1] += (qmul(xr, sn) + qmul(xi, c)) / nh;
        }
        ops.eq_mac += 4 * msc as u64;
    }
    drop(hs);
    let mut hsm = vec![0i16; 2 * msc]; // saturating, like hs
    for kk in 0..msc {
        let (mut r, mut im) = (0i32, 0i32);
        for j in -2isize..=2 {
            let q2 = (kk as isize + j).clamp(0, msc as isize - 1) as usize;
            r += h[2 * q2];
            im += h[2 * q2 + 1];
        }
        hsm[2 * kk] = (r / 5).clamp(-32768, 32767) as i16;
        hsm[2 * kk + 1] = (im / 5).clamp(-32768, 32767) as i16;
    }
    ops.eq_mac += 10 * msc as u64;
    drop(h);
    // one reciprocal per subcarrier: |h|^2 is the same in every symbol (rotation keeps the magnitude)
    let inv: Vec<i32> = (0..msc)
        .map(|kk| {
            let den = hsm[2 * kk] as i64 * hsm[2 * kk] as i64 + hsm[2 * kk + 1] as i64 * hsm[2 * kk + 1] as i64;
            if den == 0 { 0 } else { ((1i64 << 46) / den).min(1 << 30) as i32 }
        })
        .collect();
    ops.div += msc as u64;
    let qm = s.qm;
    if !matches!(qm, 2 | 4) {
        return None;
    }
    // The interleaver counts the final guard symbol and any data symbols outside this capture.
    // Store only received symbols, then supply zero LLRs for the absent columns during dematching.
    let ns = DATA_SYMS.len();
    let windows = DATA_SYMS.map(|l| if l == 13 { None } else { win(l) });
    let stride = windows.iter().flatten().count() * qm;
    let mut llr = vec![0i8; msc * stride];
    let mut gold = lte::gold_iter(s.nx.wrapping_mul(1 << 14).wrapping_add(s.nssf as u32 * (1 << 9)).wrapping_add(510));
    let mut column = 0;
    for (&l, a) in DATA_SYMS.iter().zip(windows) {
        let Some(a) = a else {
            gold.nth(msc * qm - 1);
            continue;
        };
        ops.mark(3);
        let ey = symbol(&inp, s, &g, t, a, &mut ar, ops);
        // words: bins (i16 pairs) in 0..msc, z in 2msc..4msc, then the IDFT output over 0..2msc
        let (lo, hi4) = ar.split_at_mut(2 * msc);
        let y = &as_i16(lo)[..2 * msc];
        let z = &mut hi4[..2 * msc];
        let (c, sn) = rot(t.sin, phase(wstep * l as f64));
        let shift = ey - emax;
        for kk in 0..msc {
            let (h0, h1) = (hsm[2 * kk] as i32, hsm[2 * kk + 1] as i32);
            let (hr, hi) = (qmul(h0, c) - qmul(h1, sn), qmul(h0, sn) + qmul(h1, c));
            let (yr, yi) = (y[2 * kk] as i64, y[2 * kk + 1] as i64);
            let (nr, ni) = (yr * hr as i64 + yi * hi as i64, yi * hr as i64 - yr * hi as i64);
            let sc = |num: i64| -> i32 {
                let v = (num * inv[kk] as i64) >> 34; // num * 2^12 / |h|^2
                let v = if shift >= 0 { v << shift.min(20) } else { v >> (-shift).min(62) };
                v.clamp(-(1 << 19), 1 << 19) as i32 // headroom for the 1200-point IDFT sum
            };
            z[2 * kk] = sc(nr);
            z[2 * kk + 1] = sc(ni);
        }
        ops.eq_mac += 10 * msc as u64;
        ops.mark(3);
        // IDFT (undo transform precoding): mixed-radix, Q12 in and out, scaled by 1/sqrt(msc)
        let zt = &mut lo[..2 * msc];
        mr_dft(z, 1, msc, zt, &p.tw_m, 1, msc, ops);
        for nn in 0..msc {
            let re = ((zt[2 * nn] as i64 * p.inv_sqrt_m) >> 15) as i32;
            let im = ((zt[2 * nn + 1] as i64 * p.inv_sqrt_m) >> 15) as i32;
            let o = nn * stride + column;
            // LLRs in 1/16 units, clipped at +-20 like the float path; z has 1.0 = 4096
            const CLIP: i32 = 320;
            let v: [i32; 4] = if qm == 2 {
                [(re * 362 + (1 << 14)) >> 15, (im * 362 + (1 << 14)) >> 15, 0, 0] // 2*sqrt2*16/4096
            } else {
                [re >> 7, im >> 7, (2591 - re.abs()) >> 7, (2591 - im.abs()) >> 7] // 2*re*16, (4/sqrt10 - 2|re|)*16
            };
            for b in 0..qm {
                // stored as i8 (+-7.9): clipping there costs no decodes on the recordings, while
                // coarser steps (1/8) do
                let x = v[b].clamp(-CLIP, CLIP).clamp(-127, 127) as i8;
                llr[o + b] = if gold.next() == Some(1) { -x } else { x };
            }
        }
        column += qm;
        ops.llr += (msc * qm) as u64;
        ops.mark(4);
    }
    debug_assert_eq!(column, stride);
    drop(ar);
    drop(hsm);
    drop(inv);
    let mut packed = llr.into_iter();
    let llr = (0..msc).flat_map(move |_| {
        let mut row = [0; DATA_SYMS.len() * 4];
        for (slot, window) in row[..ns * qm].chunks_exact_mut(qm).zip(windows) {
            if window.is_some() {
                for llr in slot {
                    *llr = packed.next().expect("one LLR per received bit");
                }
            }
        }
        row.into_iter().take(ns * qm)
    });
    decode_rate_matched(llr, msc * ns * qm, s.a, qm, s.rv, 8, ops)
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

    /// The half table holds exactly the values of the old full (phase, tap) table: h is even.
    #[test]
    fn sinc_half_table_is_exact() {
        let t = FxTables::new();
        for ph in 0..PH {
            for i in 0..2 * HW {
                let full = q15(sinc_h(ph as f64 / PH as f64 + HW as f64 - 1.0 - i as f64));
                assert_eq!(t.sinc[(ph as isize + (PH * (HW - 1)) as isize - (PH * i) as isize).unsigned_abs()], full, "ph {ph} i {i}");
            }
        }
    }

    /// The flash image round-trips to the same tables.
    #[test]
    fn table_image_round_trips() {
        let t = FxTables::new();
        let img = t.to_bytes();
        let mut al = vec![0u32; img.len().div_ceil(4)]; // 4-byte aligned copy
        unsafe { core::ptr::copy_nonoverlapping(img.as_ptr(), al.as_mut_ptr() as *mut u8, img.len()) };
        let b = unsafe { core::slice::from_raw_parts(al.as_ptr() as *const u8, img.len()) };
        let (v, f) = (t.view(), FxTab::from_bytes(b).unwrap());
        assert!(v.sinc == f.sinc && v.sinc_sum == f.sinc_sum && v.tw512 == f.tw512 && v.tw1024 == f.tw1024 && v.tw2048 == f.tw2048 && v.sin == f.sin);
    }

    /// The integer DMRS and twiddles are the float ones to within one Q15 step.
    #[test]
    fn prepare_matches_float() {
        let (mut worst, mut n) = (0i32, 0);
        for &msc in &[24usize, 96, 216, 324, 432, 576, 1152] {
            for nx in [0u32, 1, 77, 510, 4095, 30000, 65535] {
                for rel in [false, true] {
                    let s = Sched { fs: 5_000_000, foff_hz: 0, conj: false, nfft: 512, k: 0, cfo: 0.0, t0: 0, delta: 0, kch0: 0, msc, qm: 2, a: 0,
                        nx, dmrs_nssf: 3, dmrs_rel: rel, nssf: 3, rv: 0, alias: 0 };
                    let (Some(p), Some(d)) = (prepare(&s), crate::phy::pssch_dmrs(nx, 3, msc, rel)) else { continue };
                    for i in 0..4 {
                        for (a, &b) in p.dm[i].iter().zip(&d[i]) { worst = worst.max((*a as i32 - q15(b as f64 * 0.99) as i32).abs()); n += 1 }
                    }
                    for k in 0..msc {
                        let a = 2.0 * PI * k as f64 / msc as f64;
                        worst = worst.max((p.tw_m[2 * k] as i32 - q15(libm::cos(a)) as i32).abs()).max((p.tw_m[2 * k + 1] as i32 - q15(libm::sin(a)) as i32).abs());
                    }
                }
            }
        }
        assert!(n > 10000 && worst <= 1, "worst {worst} over {n}");
    }

    /// The fixed-point turbo decoder round-trips the encoder like the float one.
    #[test]
    fn fx_turbo_round_trips() {
        for (a_len, g, qm) in [(1544usize, 4320usize, 2usize), (3112, 8640, 4), (8504, 23040, 4)] {
            let a: Vec<u8> = (0..a_len).map(|i| ((i * 2654435761usize) >> 7 & 1) as u8).collect();
            for rv in [0, 2] {
                let tx = turbo::encode_tb(&a, g, qm, rv);
                let llr: Vec<i8> = tx.iter().map(|&b| if b == 0 { 48 } else { -48 }).collect();
                let mut ops = Ops::default();
                let want: Vec<u8> = a.chunks(8).map(|c| c.iter().fold(0, |v, &b| v << 1 | b)).collect();
                assert_eq!(decode_tb_fx(llr, a_len, qm, rv, 8, &mut ops).as_deref(), Some(&want[..]), "A={a_len} rv={rv}");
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
