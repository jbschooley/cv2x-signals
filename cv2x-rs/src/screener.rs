//! Streaming 13-symbol cyclic-prefix (CP) burst screener and peak-picker for continuous raw
//! CS16 baseband recordings (`20 MS/s` and `40 MS/s`).
//!
//! LTE-V2X sidelink transmits 13 active OFDM symbols per 1 ms subframe (`0..12`; symbol 13 is the
//! guard period). Accumulating normalized CP correlation across all 13 transmitted symbol starts
//! sharpens the burst onset peak and narrows each subframe into one candidate window (`1.6 ms`,
//! centered with `PRE_US` lead-in) via non-maximum suppression across `72 us` blocks, instead of
//! emitting overlapping fixed-step windows.

use alloc::vec::Vec;

pub const BASE_RATE: u32 = 20_000_000;
pub const BASE_WINDOW: usize = 32_000;
/// Lead-in before the 13-symbol CP onset (`(1600 - 928) / 2` us) so all 13 transmitted symbols sit centered.
pub const PRE_US: usize = 336;
pub const DEFAULT_PEAK_MIN: f32 = 0.17;
pub const DEFAULT_CONTRAST_MIN: f32 = 0.10;
pub const DEDUP_PEAK_MIN: f32 = 0.145;
pub const DEDUP_CONTRAST_MIN: f32 = 0.10;
/// Conservative fast pre-screen thresholds for live phone decoding so Wi-Fi/OOB triggers
/// are rejected in <0.5 ms without dropping weak or edge-clipped C-V2X subframes.
pub const LIVE_PRESCREEN_PEAK_MIN: f32 = 0.135;
pub const LIVE_PRESCREEN_CONTRAST_MIN: f32 = 0.070;
/// Suppress local peaks within `+/- 10` symbol blocks (`+/- 720 us`), keeping adjacent `1.000 ms` subframes.
pub const DEFAULT_NMS_BLOCKS: usize = 10;

const GRID: usize = 16;
const LAG: usize = 1333;
const SYM_BINS: usize = 90;
/// Relative starts (in `0.8 us` CP bins) of transmitted LTE-V2X symbols `0..=12` inside a subframe.
const DT13: [usize; 13] = [0, 90, 179, 268, 357, 447, 536, 625, 715, 804, 893, 982, 1072];
const MAX_COMP_BLOCKS: u64 = 256;

/// One deduplicated `1.6 ms` burst window (raw little-endian `cs16`).
#[derive(Clone, Debug, PartialEq)]
pub struct Burst {
    /// Start of `iq` in absolute input samples (strictly increasing across a stream).
    pub window_sample: u64,
    /// Absolute sample index of the 13-symbol CP onset peak.
    pub peak_sample: u64,
    pub cp_peak: f32,
    pub cp_contrast: f32,
    pub iq: Vec<u8>,
}

#[inline]
fn read_iq(bytes: &[u8], sample: usize) -> (i32, i32) {
    let i = 4 * sample;
    (
        i16::from_le_bytes([bytes[i], bytes[i + 1]]) as i32,
        i16::from_le_bytes([bytes[i + 2], bytes[i + 3]]) as i32,
    )
}

#[inline]
fn rate_factor(sample_rate: u32) -> Option<usize> {
    match sample_rate {
        20_000_000 => Some(1),
        40_000_000 => Some(2),
        _ => None,
    }
}

/// Quantize a `cs16` IQ slice into 4-bit signed nibble pairs (`I` high, `Q` low) normalized to the
/// 99.5th percentile amplitude.
pub fn pack_cs16_nibble(cs16: &[u8], levels: &mut Vec<i32>, packed: &mut [u8]) {
    assert!(cs16.len() >= 4 * packed.len(), "cs16 shorter than packed output");
    levels.clear();
    let step = (packed.len() / 1000).max(1);
    for k in (0..packed.len()).step_by(step) {
        let (i, q) = read_iq(cs16, k);
        levels.push(i.abs());
        levels.push(q.abs());
    }
    let gain = if levels.is_empty() {
        1.0
    } else {
        let rank = levels.len() * 995 / 1000;
        let (_, &mut peak, _) = levels.select_nth_unstable(rank);
        7.0 / peak.max(1) as f32
    };
    for (k, value) in packed.iter_mut().enumerate() {
        let (i, q) = read_iq(cs16, k);
        let i = libm::roundf(i as f32 * gain).clamp(-8.0, 7.0) as i8 as u8;
        let q = libm::roundf(q as f32 * gain).clamp(-8.0, 7.0) as i8 as u8;
        *value = (i << 4) | (q & 15);
    }
}

#[derive(Clone, Debug)]
struct CpBins {
    factor: usize,
    grid: usize,
    lag: usize,
    previous: [(i64, i64, i64); 4],
    re_sum: i64,
    im_sum: i64,
    energy_sum: i64,
    bins_done: u64,
}

impl CpBins {
    fn new(factor: usize) -> Self {
        Self {
            factor,
            grid: GRID * factor,
            lag: LAG * factor + factor - 1,
            previous: [(0, 0, 0); 4],
            re_sum: 0,
            im_sum: 0,
            energy_sum: 0,
            bins_done: 0,
        }
    }

    fn push_from(&mut self, bytes: &[u8], first_local_sample: usize, cp: &mut Vec<(f32, f32)>) -> usize {
        let n_samples = bytes.len() / 4;
        if n_samples < first_local_sample + self.grid + self.lag {
            return 0;
        }
        let avail = (n_samples - first_local_sample - self.lag) / self.grid;
        let step = 2 * self.factor;
        for b in 0..avail {
            let ls = first_local_sample + b * self.grid;
            let (mut re, mut im, mut energy) = (0_i64, 0_i64, 0_i64);
            for s in (ls..ls + self.grid).step_by(step) {
                let (ai, aq) = read_iq(bytes, s);
                let (bi, bq) = read_iq(bytes, s + self.lag);
                let (ai, aq, bi, bq) = (i64::from(ai), i64::from(aq), i64::from(bi), i64::from(bq));
                re += ai * bi + aq * bq;
                im += aq * bi - ai * bq;
                energy += ai * ai + aq * aq + bi * bi + bq * bq;
            }
            let slot = &mut self.previous[(self.bins_done & 3) as usize];
            self.re_sum += re - slot.0;
            self.im_sum += im - slot.1;
            self.energy_sum += energy - slot.2;
            *slot = (re, im, energy);
            if self.bins_done >= 3 {
                let scale = 2.0 / self.energy_sum.max(1) as f32;
                cp.push((self.re_sum as f32 * scale, self.im_sum as f32 * scale));
            }
            self.bins_done += 1;
        }
        avail
    }
}

#[derive(Clone, Copy, Debug)]
struct Block {
    blk: u64,
    bp: u64,
    pk: f32,
    ct: f32,
}

#[inline]
fn score_block_at(cp: &[(f32, f32)], start_in_cp: usize, abs_cp_start: u64, blk: u64) -> Block {
    let mut pk = 0.0_f32;
    let mut sum = 0.0_f32;
    let mut bp = abs_cp_start;
    for rel in 0..SYM_BINS {
        let p = start_in_cp + rel;
        let (mut re, mut im) = (0.0_f32, 0.0_f32);
        for &dt in &DT13 {
            let v = cp[p + dt];
            re += v.0;
            im += v.1;
        }
        let sc = libm::sqrtf(re * re + im * im) / 13.0;
        if sc > pk {
            pk = sc;
            bp = abs_cp_start + rel as u64;
        }
        sum += sc;
    }
    Block {
        blk,
        bp,
        pk,
        ct: pk - sum / SYM_BINS as f32,
    }
}

#[inline]
fn better_peak(a_pk: f32, a_ct: f32, b_pk: f32, b_ct: f32) -> core::cmp::Ordering {
    b_pk.total_cmp(&a_pk).then_with(|| b_ct.total_cmp(&a_ct))
}

/// Edge-aware 13-symbol CP score for a single `1.6 ms` CS16 archive window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowScore {
    /// Signed sample offset of the estimated subframe start relative to the start of `cs16`.
    pub offset_samples: isize,
    /// Matched-filter normalized 13-symbol CP peak (`|sum| / sqrt(symbols * 13)`).
    pub cp_peak: f32,
    /// Peak minus `72 us` block mean.
    pub cp_contrast: f32,
    /// Unclipped-preferring rank (`cp_peak * sqrt(symbols / 13)` = `|sum| / 13`).
    pub rank: f32,
    /// Number of LTE-V2X symbols (`7..=13`) inside `cs16` at `offset_samples`.
    pub symbols: u8,
}

/// Score one `1.6 ms` CS16 window with an edge-aware 13-symbol CP matched filter.
pub fn score_window_13sym(cs16: &[u8], sample_rate: u32) -> Option<WindowScore> {
    let factor = rate_factor(sample_rate)?;
    let mut bins = CpBins::new(factor);
    let mut cp = Vec::new();
    bins.push_from(cs16, 0, &mut cp);
    let n = cp.len() as isize;
    if n < 990 {
        return None;
    }

    let mut best: Option<WindowScore> = None;
    let mut b0 = -540_isize;
    while b0 <= n - 540 {
        let mut pk = 0.0_f32;
        let mut mn = 0.0_f32;
        let mut bp = b0;
        let mut bc = 0_usize;
        let mut valid = 0_usize;
        for p in b0..b0 + SYM_BINS as isize {
            let (mut re, mut im) = (0.0_f32, 0.0_f32);
            let mut cnt = 0_usize;
            for &dt in &DT13 {
                let q = p + dt as isize;
                if (0..n).contains(&q) {
                    let v = cp[q as usize];
                    re += v.0;
                    im += v.1;
                    cnt += 1;
                }
            }
            if cnt < 7 {
                continue;
            }
            let sc = libm::sqrtf(re * re + im * im) / libm::sqrtf((cnt * 13) as f32);
            if sc > pk {
                pk = sc;
                bp = p;
                bc = cnt;
            }
            mn += sc;
            valid += 1;
        }
        if valid == SYM_BINS {
            let ct = pk - mn / SYM_BINS as f32;
            let rank = pk * libm::sqrtf(bc as f32 / 13.0);
            let cand = WindowScore {
                offset_samples: bp * bins.grid as isize,
                cp_peak: pk,
                cp_contrast: ct,
                rank,
                symbols: bc as u8,
            };
            if best.is_none_or(|b| better_peak(cand.rank, cand.cp_contrast, b.rank, b.cp_contrast).is_lt()) {
                best = Some(cand);
            }
        }
        b0 += SYM_BINS as isize;
    }
    best
}

/// Fast `<0.5 ms` 13-symbol CP pre-screen for live CS16 decoding.
/// Returns `true` when the window could contain a C-V2X subframe (or when the sample rate /
/// window length is unsupported by the 13-symbol scorer), and `false` for pure noise / Wi-Fi.
pub fn passes_live_cp_prescreen(cs16: &[u8], sample_rate: u32) -> bool {
    match score_window_13sym(cs16, sample_rate) {
        Some(sc) => sc.cp_peak >= LIVE_PRESCREEN_PEAK_MIN && sc.cp_contrast >= LIVE_PRESCREEN_CONTRAST_MIN,
        None => true,
    }
}

/// Streaming 13-symbol CP burst detector and non-maximum-suppression peak-picker.
pub struct Screener {
    sample_rate: u32,
    window: usize,
    pre_samples: u64,
    peak_min: f32,
    contrast_min: f32,
    nms_blocks: usize,
    bins: CpBins,
    partial: [u8; 4],
    partial_len: usize,
    iq_buf: Vec<u8>,
    sample_base: u64,
    cp: Vec<(f32, f32)>,
    cp_base: u64,
    next_blk: u64,
    prev2: Option<Block>,
    prev1: Option<Block>,
    comp: Vec<Block>,
    pending_emit: Vec<Block>,
    last_win_start: Option<u64>,
}

impl Screener {
    pub fn new(sample_rate: u32) -> Option<Self> {
        Self::with_thresholds(sample_rate, DEFAULT_PEAK_MIN, DEFAULT_CONTRAST_MIN, DEFAULT_NMS_BLOCKS)
    }

    pub fn with_thresholds(
        sample_rate: u32,
        peak_min: f32,
        contrast_min: f32,
        nms_blocks: usize,
    ) -> Option<Self> {
        let factor = rate_factor(sample_rate)?;
        Some(Self {
            sample_rate,
            window: BASE_WINDOW * factor,
            pre_samples: (PRE_US as u64 * sample_rate as u64) / 1_000_000,
            peak_min,
            contrast_min,
            nms_blocks,
            bins: CpBins::new(factor),
            partial: [0; 4],
            partial_len: 0,
            iq_buf: Vec::new(),
            sample_base: 0,
            cp: Vec::new(),
            cp_base: 0,
            next_blk: 0,
            prev2: None,
            prev1: None,
            comp: Vec::new(),
            pending_emit: Vec::new(),
            last_win_start: None,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn window_samples(&self) -> usize {
        self.window
    }

    /// Number of `72 us` symbol blocks scored so far.
    pub fn scanned_blocks(&self) -> u64 {
        self.next_blk
    }

    /// Total complete IQ samples accepted so far.
    pub fn scanned_samples(&self) -> u64 {
        self.sample_base + (self.iq_buf.len() / 4) as u64
    }

    /// Feed an arbitrary chunk of CS16 bytes and return newly finalized burst windows in ascending
    /// sample order.
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<Burst> {
        if bytes.is_empty() {
            return Vec::new();
        }
        if self.partial_len > 0 {
            let need = 4 - self.partial_len;
            let take = bytes.len().min(need);
            self.partial[self.partial_len..self.partial_len + take].copy_from_slice(&bytes[..take]);
            self.partial_len += take;
            bytes = &bytes[take..];
            if self.partial_len == 4 {
                self.iq_buf.extend_from_slice(&self.partial);
                self.partial_len = 0;
            }
        }
        let whole = (bytes.len() / 4) * 4;
        self.iq_buf.extend_from_slice(&bytes[..whole]);
        let rem = bytes.len() - whole;
        if rem > 0 {
            self.partial[..rem].copy_from_slice(&bytes[whole..]);
            self.partial_len = rem;
        }

        let first_local = (self.bins.bins_done * self.bins.grid as u64 - self.sample_base) as usize;
        self.bins.push_from(&self.iq_buf, first_local, &mut self.cp);

        let mut out = Vec::new();
        let max_dt = DT13[DT13.len() - 1] as u64;
        let cp_end = self.cp_base + self.cp.len() as u64;
        while self.next_blk * SYM_BINS as u64 + SYM_BINS as u64 - 1 + max_dt < cp_end {
            let abs_start = self.next_blk * SYM_BINS as u64;
            let start_in_cp = (abs_start - self.cp_base) as usize;
            let curr = score_block_at(&self.cp, start_in_cp, abs_start, self.next_blk);
            self.push_block(curr);
            self.next_blk += 1;
        }
        self.emit_ready(&mut out, false);
        self.compact();
        out
    }

    /// Flush the tail of the stream and emit any final bursts.
    pub fn finish(&mut self) -> Vec<Burst> {
        if let Some(p1) = self.prev1.take() {
            if p1.pk >= self.peak_min
                && p1.ct >= self.contrast_min
                && self.prev2.is_none_or(|a| p1.pk >= a.pk)
            {
                self.push_candidate(p1);
            }
        }
        self.prev2 = None;
        self.flush_component();
        let mut out = Vec::new();
        self.emit_ready(&mut out, true);
        self.iq_buf.clear();
        self.cp.clear();
        self.partial_len = 0;
        out
    }

    fn push_block(&mut self, curr: Block) {
        if let Some(p1) = self.prev1 {
            let is_max = p1.pk >= self.peak_min
                && p1.ct >= self.contrast_min
                && self.prev2.is_none_or(|a| p1.pk >= a.pk)
                && p1.pk >= curr.pk;
            if is_max {
                self.push_candidate(p1);
            }
        }
        if let Some(&first) = self.comp.first() {
            let last = *self.comp.last().expect("comp non-empty");
            if curr.blk > last.blk + self.nms_blocks as u64
                || curr.blk.saturating_sub(first.blk) >= MAX_COMP_BLOCKS
            {
                self.flush_component();
            }
        }
        self.prev2 = self.prev1;
        self.prev1 = Some(curr);
    }

    fn push_candidate(&mut self, cand: Block) {
        if let Some(&first) = self.comp.first() {
            let last = *self.comp.last().expect("comp non-empty");
            if cand.blk > last.blk + self.nms_blocks as u64
                || cand.blk.saturating_sub(first.blk) >= MAX_COMP_BLOCKS
            {
                self.flush_component();
            }
        }
        self.comp.push(cand);
    }

    fn flush_component(&mut self) {
        if self.comp.is_empty() {
            return;
        }
        let mut cands = core::mem::take(&mut self.comp);
        cands.sort_by(|a, b| better_peak(a.pk, a.ct, b.pk, b.ct).then_with(|| a.blk.cmp(&b.blk)));
        let nms = self.nms_blocks as u64;
        let mut accepted: Vec<Block> = Vec::new();
        for c in cands {
            if accepted.iter().all(|a| c.blk.abs_diff(a.blk) > nms) {
                accepted.push(c);
            }
        }
        accepted.sort_by_key(|c| c.blk);
        self.pending_emit.extend(accepted);
    }

    fn emit_ready(&mut self, out: &mut Vec<Burst>, eof: bool) {
        let total_samples = self.scanned_samples();
        let grid = self.bins.grid as u64;
        let window_u64 = self.window as u64;
        while let Some(&c) = self.pending_emit.first() {
            let peak_sample = c.bp * grid;
            let mut win_start = peak_sample.saturating_sub(self.pre_samples);
            if win_start + window_u64 > total_samples {
                if !eof {
                    break;
                }
                if total_samples < window_u64 || peak_sample > total_samples {
                    self.pending_emit.remove(0);
                    continue;
                }
                win_start = total_samples - window_u64;
            }
            self.pending_emit.remove(0);
            if win_start < self.sample_base {
                continue;
            }
            if self.last_win_start.is_some_and(|l| win_start <= l) {
                continue;
            }
            let rel = (win_start - self.sample_base) as usize;
            let end_rel = rel + self.window;
            if end_rel > self.iq_buf.len() / 4 {
                continue;
            }
            let iq = self.iq_buf[4 * rel..4 * end_rel].to_vec();
            self.last_win_start = Some(win_start);
            out.push(Burst {
                window_sample: win_start,
                peak_sample,
                cp_peak: c.pk,
                cp_contrast: c.ct,
                iq,
            });
        }
    }

    fn compact(&mut self) {
        let cp_keep_abs = self.next_blk * SYM_BINS as u64;
        if cp_keep_abs > self.cp_base + 4096 {
            let drop = (cp_keep_abs - self.cp_base) as usize;
            let drop = drop.min(self.cp.len());
            self.cp.drain(..drop);
            self.cp_base += drop as u64;
        }

        let oldest_blk = self
            .pending_emit
            .first()
            .or_else(|| self.comp.first())
            .or(self.prev1.as_ref())
            .map_or(self.next_blk, |b| b.blk);
        let earliest_win = (oldest_blk * SYM_BINS as u64 * self.bins.grid as u64)
            .saturating_sub(self.pre_samples);
        let raw_cursor = self.bins.bins_done * self.bins.grid as u64;
        let keep_from = raw_cursor.min(earliest_win);
        if keep_from > self.sample_base + 65_536 {
            let drop_samples = (keep_from - self.sample_base) as usize;
            let drop_bytes = (4 * drop_samples).min(self.iq_buf.len());
            let actual_samples = drop_bytes / 4;
            self.iq_buf.drain(..4 * actual_samples);
            self.sample_base += actual_samples as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn splitmix_u16(state: &mut u64) -> u16 {
        *state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((z ^ (z >> 31)) >> 48) as u16
    }

    fn rand_pair(state: &mut u64, scale: f32) -> (f32, f32) {
        let a = (splitmix_u16(state) as f32 / 32768.0 - 1.0) * scale;
        let b = (splitmix_u16(state) as f32 / 32768.0 - 1.0) * scale;
        (a, b)
    }

    fn make_noise_cs16(n_samples: usize, scale: f32, seed: u64) -> Vec<u8> {
        let mut st = seed;
        let mut out = Vec::with_capacity(4 * n_samples);
        for _ in 0..n_samples {
            let (re, im) = rand_pair(&mut st, scale);
            let i = re.round().clamp(-32767.0, 32767.0) as i16;
            let q = im.round().clamp(-32767.0, 32767.0) as i16;
            out.extend_from_slice(&i.to_le_bytes());
            out.extend_from_slice(&q.to_le_bytes());
        }
        out
    }

    fn add_subframe_burst(cs16: &mut [u8], rate: u32, start_sample: usize, amp: f32, cfo_rad: f32, seed: u64) {
        let scale = (rate / 20_000_000) as usize;
        let nfft = 1333 * scale + scale - 1; // exact CP correlation lag at 20 or 40 MS/s
        let mut st = seed;
        let mut pos = start_sample;
        for l in 0..13 {
            let cp = if l % 7 == 0 { 104 * scale } else { 94 * scale };
            let total = cp + nfft;
            let mut sym = vec![(0.0_f32, 0.0_f32); nfft];
            for v in &mut sym {
                *v = rand_pair(&mut st, amp);
            }
            for idx in 0..total {
                let s = pos + idx;
                if s >= cs16.len() / 4 {
                    break;
                }
                let src = if idx < cp { nfft - cp + idx } else { idx - cp };
                let (re, im) = sym[src];
                let ang = cfo_rad * (idx as f32 / nfft as f32);
                let (c, sn) = (libm::cosf(ang), libm::sinf(ang));
                let r = re * c - im * sn;
                let im2 = re * sn + im * c;
                let cur_i = i16::from_le_bytes([cs16[4 * s], cs16[4 * s + 1]]) as f32;
                let cur_q = i16::from_le_bytes([cs16[4 * s + 2], cs16[4 * s + 3]]) as f32;
                let ni = (cur_i + r).round().clamp(-32767.0, 32767.0) as i16;
                let nq = (cur_q + im2).round().clamp(-32767.0, 32767.0) as i16;
                cs16[4 * s..4 * s + 2].copy_from_slice(&ni.to_le_bytes());
                cs16[4 * s + 2..4 * s + 4].copy_from_slice(&nq.to_le_bytes());
            }
            pos += total;
        }
    }

    fn run_stream(data: &[u8], rate: u32, chunk_size: usize) -> Vec<Burst> {
        let mut scr = Screener::new(rate).expect("supported rate");
        let mut out = Vec::new();
        for ch in data.chunks(chunk_size) {
            out.extend(scr.feed(ch));
        }
        out.extend(scr.finish());
        out
    }

    #[test]
    fn noise_produces_zero_bursts() {
        for rate in [20_000_000, 40_000_000] {
            let ms = (rate / 1000) as usize;
            let iq = make_noise_cs16(25 * ms, 400.0, 0x12345678);
            let bursts = run_stream(&iq, rate, 65536);
            assert!(bursts.is_empty(), "expected 0 bursts on noise at {rate}, got {}", bursts.len());
        }
    }

    #[test]
    fn single_synthetic_burst_centered_20msps_and_40msps() {
        for rate in [20_000_000, 40_000_000] {
            let factor = (rate / 20_000_000) as usize;
            let ms = (rate / 1000) as usize;
            let start = 5 * ms + 123 * factor;
            let mut iq = make_noise_cs16(15 * ms, 120.0, 99);
            add_subframe_burst(&mut iq, rate, start, 3000.0, 0.35, 0xabc);
            let bursts = run_stream(&iq, rate, 32768);
            let summary: Vec<_> = bursts.iter().map(|b| (b.window_sample, b.peak_sample, b.cp_peak, b.cp_contrast)).collect();
            assert_eq!(bursts.len(), 1, "rate={rate} start={start} got {summary:?}");
            let b = &bursts[0];
            let grid = (GRID * factor) as u64;
            let pre = (PRE_US as u64 * rate as u64) / 1_000_000;
            assert!(
                b.peak_sample.abs_diff(start as u64) <= 2 * grid,
                "peak_sample={} start={start} grid={grid}",
                b.peak_sample
            );
            assert_eq!(b.window_sample, b.peak_sample - pre);
            assert_eq!(b.iq.len(), 4 * BASE_WINDOW * factor);
        }
    }

    #[test]
    fn back_to_back_1ms_bursts_both_survive_even_with_amplitude_gap() {
        let rate = 40_000_000;
        let ms = (rate / 1000) as usize;
        let t1 = 4 * ms;
        let t2 = 5 * ms;
        // Equal amplitude case
        let mut iq_eq = make_noise_cs16(12 * ms, 80.0, 7);
        add_subframe_burst(&mut iq_eq, rate, t1, 2500.0, 0.2, 11);
        add_subframe_burst(&mut iq_eq, rate, t2, 2500.0, -0.4, 22);
        let b_eq = run_stream(&iq_eq, rate, 65536);
        assert_eq!(b_eq.len(), 2, "equal-amp adjacent bursts: {b_eq:?}");
        assert!(b_eq[0].peak_sample.abs_diff(t1 as u64) <= 64);
        assert!(b_eq[1].peak_sample.abs_diff(t2 as u64) <= 64);

        // Strong followed by 2.5x weaker burst 1.000 ms later
        let mut iq_sw = make_noise_cs16(12 * ms, 80.0, 8);
        add_subframe_burst(&mut iq_sw, rate, t1, 4500.0, 0.1, 33);
        add_subframe_burst(&mut iq_sw, rate, t2, 1800.0, -0.5, 44);
        let b_sw = run_stream(&iq_sw, rate, 65536);
        assert_eq!(b_sw.len(), 2, "strong-then-weak adjacent bursts: {b_sw:?}");
        assert!(b_sw[0].peak_sample.abs_diff(t1 as u64) <= 64);
        assert!(b_sw[1].peak_sample.abs_diff(t2 as u64) <= 64);
    }

    #[test]
    fn streaming_chunk_invariance() {
        let rate = 40_000_000;
        let ms = (rate / 1000) as usize;
        let mut iq = make_noise_cs16(20 * ms, 100.0, 55);
        add_subframe_burst(&mut iq, rate, 2 * ms, 2800.0, 0.25, 101);
        add_subframe_burst(&mut iq, rate, 6 * ms + 400, 3200.0, -0.3, 202);
        add_subframe_burst(&mut iq, rate, 12 * ms, 2400.0, 0.15, 303);

        let whole = run_stream(&iq, rate, iq.len());
        let unaligned = run_stream(&iq, rate, 4097);
        let chunked = run_stream(&iq, rate, 65536);
        assert_eq!(whole.len(), 3);
        assert_eq!(whole, unaligned);
        assert_eq!(whole, chunked);
    }

    #[test]
    fn boundary_clamping_and_short_streams() {
        let rate = 20_000_000;
        let ms = (rate / 1000) as usize;
        // Short stream (< 1.6 ms) must not panic and emits nothing.
        let short = make_noise_cs16(ms, 100.0, 1);
        assert!(run_stream(&short, rate, 1000).is_empty());

        // BOF burst at 100 us (< PRE_US = 336 us) clamps window_sample to 0.
        let mut iq_bof = make_noise_cs16(5 * ms, 80.0, 2);
        add_subframe_burst(&mut iq_bof, rate, 2000, 3000.0, 0.0, 123);
        let b_bof = run_stream(&iq_bof, rate, 4096);
        assert_eq!(b_bof.len(), 1);
        assert_eq!(b_bof[0].window_sample, 0);

        // EOF burst whose right margin ends < 336 us before EOF is still emitted via finish().
        let total = 5 * ms;
        let eof_start = total - ms - 200; // burst ends 72 us before EOF (< 336 us post margin)
        let mut iq_eof = make_noise_cs16(total, 80.0, 3);
        add_subframe_burst(&mut iq_eof, rate, eof_start, 3000.0, 0.0, 456);
        let b_eof = run_stream(&iq_eof, rate, 4096);
        assert_eq!(b_eof.len(), 1, "EOF burst missing: {b_eof:?}");
        assert_eq!(b_eof[0].window_sample as usize, total - BASE_WINDOW);
    }

    #[test]
    fn score_window_13sym_distinguishes_burst_from_noise() {
        let rate = 40_000_000;
        let factor = 2;
        let start = PRE_US * 40;
        let mut win = make_noise_cs16(BASE_WINDOW * factor, 100.0, 77);
        let noise_score = score_window_13sym(&win, rate).expect("valid window");
        assert!(noise_score.cp_peak < DEFAULT_PEAK_MIN, "noise score too high: {noise_score:?}");

        add_subframe_burst(&mut win, rate, start, 3000.0, 0.2, 88);
        let ws = score_window_13sym(&win, rate).expect("valid window");
        assert!(
            ws.offset_samples.abs_diff(start as isize) <= 2 * GRID * factor,
            "ws={ws:?} start={start}"
        );
        assert!(ws.cp_peak > 0.4 && ws.cp_contrast > 0.3 && ws.symbols == 13, "ws={ws:?}");
    }

    #[test]
    fn score_window_13sym_handles_edge_clipped_burst_and_prefers_unclipped() {
        let rate = 40_000_000;
        let factor = 2;
        let ms = (rate / 1000) as usize;
        let win_samples = BASE_WINDOW * factor;
        let tol = 2 * GRID * factor;

        // Place one burst at 1.0 ms inside a 3 ms buffer, then slice both a left-clipped window
        // (starting 350 us *after* subframe onset, like real -388 us legacy windows) and an unclipped window.
        let mut buf = make_noise_cs16(3 * ms, 80.0, 91);
        let burst_start = ms;
        add_subframe_burst(&mut buf, rate, burst_start, 3000.0, 0.1, 105);

        let clip_win_start = burst_start + 350 * 40;
        let clipped = &buf[4 * clip_win_start..4 * (clip_win_start + win_samples)];
        let s_clip = score_window_13sym(clipped, rate).expect("clipped score");
        assert!(
            s_clip.cp_peak > 0.3 && s_clip.symbols < 13,
            "expected clipped peak with <13 symbols: {s_clip:?}"
        );
        assert!(
            s_clip.offset_samples.abs_diff(-(350 * 40)) <= tol,
            "s_clip={s_clip:?}"
        );

        let full_win_start = burst_start - 250 * 40;
        let unclipped = &buf[4 * full_win_start..4 * (full_win_start + win_samples)];
        let s_full = score_window_13sym(unclipped, rate).expect("unclipped score");
        assert_eq!(s_full.symbols, 13, "s_full={s_full:?}");
        assert!(s_full.rank > s_clip.rank, "s_full={s_full:?} s_clip={s_clip:?}");
    }

    #[test]
    fn live_cp_prescreen_rejects_noise_and_keeps_weak_burst() {
        let rate = 40_000_000;
        let factor = 2;
        let mut win = make_noise_cs16(BASE_WINDOW * factor, 100.0, 211);
        assert!(!passes_live_cp_prescreen(&win, rate));

        // Weak burst (~-3 dB wideband) must still pass the conservative live pre-screen.
        add_subframe_burst(&mut win, rate, PRE_US * 40, 120.0, 0.05, 222);
        assert!(passes_live_cp_prescreen(&win, rate));
    }
}
