//! C-V2X (LTE-V2X sidelink, US channel 183) receiver for ESP32-C5 ITSQ captures: PHY (SCI + PSSCH
//! with turbo decoding), L2 (MAC/RLC/PDCP/WSMP/1609.2) and SAE J2735 SPAT/MapData, producing the
//! drive view's MAP/SPaT messages. `no_std` + `alloc` (float math via `libm`), so the same core can
//! be linked into Android (JNI), iOS (C ABI / UniFFI) or a microcontroller.
//!
//! ```ignore
//! let mut d = cv2x::Decoder::new();
//! for rec in parser.feed(&bytes) {
//!     for m in d.decode(&rec.iq, rec.sample_rate, rec.foff_hz) { send(m.to_json()) }
//! }
//! ```

#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;

pub mod dsrc;
pub mod itsq;
pub mod l2;
pub mod lte;
pub mod fx;
pub mod num;
pub mod phy;
pub mod sci_fx;
pub mod screener;
mod tables;
pub mod turbo;

pub use itsq::{Parser, Record};
pub use l2::Message;

/// Sample type of the PHY. f32 halves memory traffic vs the Java's f64; parity is checked in tests.
pub type F = f32;

/// Holds the shared tables (resampler, FFT/DFT twiddles, DMRS); reuse one per thread.
pub struct Decoder {
    tables: phy::Tables,
    /// Year J2735 MinuteOfTheYear counts from (set from the phone/host clock).
    pub year: i32,
}

impl Decoder {
    pub fn new() -> Self {
        Decoder { tables: phy::Tables::new(), year: 2026 }
    }

    /// One capture -> transport block bytes (PHY only), or None.
    /// `gapfree`: the record is an ESPsoup V2XC window (`Record::gapfree`), searched only where its subframe starts.
    pub fn decode_tb(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32, gapfree: bool) -> Option<alloc::vec::Vec<u8>> {
        if iq.len() < 64 || sample_rate < 1_000_000 || sample_rate > 40_000_000 {
            return None; // not a plausible capture: refuse rather than allocate for nonsense
        }
        let mut sci = phy::receive_sci_at(iq, sample_rate, foff_hz, &mut self.tables, gapfree)?;
        phy::decode_pssch(&mut sci, &mut self.tables)
    }

    /// SCI only (PSCCH), f32: (32 SCI bits, CRC = n_ID^X), for comparing with `decode_sci_fixed`.
    pub fn decode_sci(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32) -> Option<([u8; 32], u32)> {
        if iq.len() < 64 || !(1_000_000..=40_000_000).contains(&sample_rate) {
            return None;
        }
        phy::receive_sci(iq, sample_rate, foff_hz, &mut self.tables).map(|s| (s.sci, s.n_id_x))
    }

    /// SCI only, fixed-point search/equalizer/DFT/Viterbi (front end still f32; see `sci_fx`).
    pub fn decode_sci_fixed(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32, st: &mut sci_fx::FxStats) -> Option<([u8; 32], u32)> {
        if iq.len() < 64 || !(1_000_000..=40_000_000).contains(&sample_rate) {
            return None;
        }
        sci_fx::receive_sci_fx(iq, sample_rate, foff_hz, &self.tables, st)
    }

    /// One capture -> MAP/SPaT messages (empty if nothing decodes or it's another message type).
    pub fn decode(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32) -> alloc::vec::Vec<Message> {
        self.decode_tb(iq, sample_rate, foff_hz, false).and_then(|tb| l2::decode(&tb, self.year).ok()).unwrap_or_default()
    }
}

/// Recent transmissions that did not decode alone, waiting for their other copy (`Decoder::decode_tb_combining`).
/// One per capture stream; share it (behind a lock) between decode threads, since the two copies are 3-15 ms apart
/// and may land on different threads.
#[derive(Default)]
pub struct HarqCache {
    pending: alloc::collections::VecDeque<phy::SoftCopy>,
    /// transport blocks that decoded only by combining two copies; copies offered; pairs found
    pub combined: u64,
    pub offered: u64,
    pub paired: u64,
}

impl HarqCache {
    /// Kept this long (us) around the newest copy: the largest SCI time gap is 15 subframes.
    const SPAN_US: i64 = 20_000;
    const MAX: usize = 64;

    /// later - earlier on the 32-bit microsecond clock of ITSQ headers, which wraps every 71.6 minutes.
    fn dt(later: i64, earlier: i64) -> i64 {
        later.wrapping_sub(earlier) as u32 as i32 as i64
    }

    /// `c`'s partner if cached (removed from the cache), else None with `c` kept for when the partner arrives.
    pub fn pair(&mut self, c: phy::SoftCopy) -> Option<(phy::SoftCopy, phy::SoftCopy)> {
        self.offered += 1;
        match self.take_partner(&c) {
            Some(p) => { self.paired += 1; Some((c, p)) }
            None => { self.keep(c); None }
        }
    }

    /// The other copy of `c`'s transport block, if cached: same size, modulation and allocation width, the
    /// first transmission (retx 0) timeGap ms before the retransmission (retx 1), within 300 us.
    fn take_partner(&mut self, c: &phy::SoftCopy) -> Option<phy::SoftCopy> {
        let i = self.pending.iter().position(|p| {
            p.retx != c.retx && p.gap_ms == c.gap_ms && c.gap_ms > 0 && p.a == c.a && p.qm == c.qm && p.len == c.len && {
                let (first, second) = if p.retx == 0 { (p, c) } else { (c, p) };
                (Self::dt(second.t_us, first.t_us) - first.gap_ms as i64 * 1000).abs() <= 300
            }
        })?;
        self.pending.remove(i)
    }

    fn keep(&mut self, c: phy::SoftCopy) {
        self.pending.retain(|p| Self::dt(c.t_us, p.t_us).abs() <= Self::SPAN_US);
        if self.pending.len() >= Self::MAX {
            self.pending.pop_front();
        }
        self.pending.push_back(c);
    }
}

/// Decode the sum of two copies' soft values (`HarqCache::pair`).
pub fn combine(a: &phy::SoftCopy, b: &phy::SoftCopy) -> Option<alloc::vec::Vec<u8>> {
    let sum: alloc::vec::Vec<alloc::vec::Vec<F>> =
        a.soft.iter().zip(&b.soft).map(|(x, y)| x.iter().zip(y).map(|(u, v)| u + v).collect()).collect();
    turbo::decode_soft(&sum, a.a, 8)
}

impl Decoder {
    /// `decode_tb`, keeping the soft values when the transport block fails: Ok(block), Err(copy to combine), or None
    /// (no SCI, or soft values unavailable). `t_us`: capture start on the receiver's clock (ITSQ header uptime).
    pub fn decode_tb_attempt(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32, t_us: i64, gapfree: bool) -> Option<Result<alloc::vec::Vec<u8>, phy::SoftCopy>> {
        if iq.len() < 64 || sample_rate < 1_000_000 || sample_rate > 40_000_000 {
            return None;
        }
        let mut sci = phy::receive_sci_at(iq, sample_rate, foff_hz, &mut self.tables, gapfree)?;
        if let Some(tb) = phy::decode_pssch(&mut sci, &mut self.tables) {
            return Some(Ok(tb));
        }
        phy::pssch_soft(&mut sci, &mut self.tables, t_us).map(Err)
    }

    /// `decode_tb`, and when a transmission fails alone, its soft values are combined with the other transmission
    /// of the same transport block if `cache` holds it (else kept for when that arrives). With decode threads, call
    /// `decode_tb_attempt`, then `pair` under the cache's lock and `combine` outside it. A soft-combining sweep: each
    /// copy alone fails from sigma 0.8, the two together decode up to 1.1 (turbo tests).
    pub fn decode_tb_combining(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32, t_us: i64, gapfree: bool, cache: &mut HarqCache) -> Option<alloc::vec::Vec<u8>> {
        match self.decode_tb_attempt(iq, sample_rate, foff_hz, t_us, gapfree)? {
            Ok(tb) => Some(tb),
            Err(c) => {
                let (a, b) = cache.pair(c)?;
                let tb = combine(&a, &b);
                cache.combined += tb.is_some() as u64;
                tb
            }
        }
    }

    /// Decode all SCIs/PSSCH transport blocks in a little-endian `cs16` burst, keeping soft values
    /// for HARQ combining when a transport block fails alone.
    pub fn decode_all_cs16_attempts(
        &mut self,
        cs16: &[u8],
        sample_rate: u32,
        t_us: i64,
    ) -> alloc::vec::Vec<Result<alloc::vec::Vec<u8>, phy::SoftCopy>> {
        if cs16.len() < 256 || cs16.len() % 4 != 0 || !(1_000_000..=40_000_000).contains(&sample_rate) {
            return alloc::vec::Vec::new();
        }
        let mut out = alloc::vec::Vec::new();
        for mut sci in phy::receive_all_scis_cs16(cs16, sample_rate, 0, &mut self.tables) {
            if let Some(tb) = phy::decode_pssch(&mut sci, &mut self.tables) {
                out.push(Ok(tb));
            } else if let Some(soft) = phy::pssch_soft(&mut sci, &mut self.tables, t_us) {
                out.push(Err(soft));
            }
        }
        out
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod harq_tests {
    use super::*;

    fn copy(t_us: i64, retx: u32, gap_ms: u32, a: usize) -> phy::SoftCopy {
        phy::SoftCopy { t_us, retx, gap_ms, a, qm: 2, len: 3, soft: alloc::vec![alloc::vec![retx as F]] }
    }

    #[test]
    fn pairs_first_transmission_with_its_retransmission_gap_ms_later() {
        let mut c = HarqCache::default();
        assert!(c.pair(copy(1_000_000, 0, 5, 3368)).is_none());
        assert!(c.pair(copy(1_004_000, 1, 5, 3368)).is_none(), "4 ms after a gap-5 first copy: not its partner");
        assert!(c.pair(copy(1_005_100, 1, 5, 2216)).is_none(), "different transport block size");
        assert!(c.pair(copy(1_005_200, 0, 5, 3368)).is_none(), "two first transmissions don't pair");
        let (a, b) = c.pair(copy(1_005_150, 1, 5, 3368)).expect("first copy + 5 ms, within 300 us");
        assert_eq!((a.retx, b.retx, b.t_us), (1, 0, 1_000_000));
        // the retransmission can arrive first (decode threads), and pairing works across the 32-bit clock wrap
        let mut c = HarqCache::default();
        let first = (1i64 << 32) - 2_000;
        assert!(c.pair(copy((first + 3_000) & 0xffff_ffff, 1, 3, 3368)).is_none()); // = 1000 on the wrapped clock
        assert!(c.pair(copy(first, 0, 3, 3368)).is_some());
        // SFgap 0 means the PSSCH is in the same subframe: there is no retransmission to pair with
        let mut c = HarqCache::default();
        assert!(c.pair(copy(2_000_000, 0, 0, 3368)).is_none());
        assert!(c.pair(copy(2_001_000, 1, 0, 3368)).is_none(), "gap 0 is not a retransmission");
    }
}
