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

pub mod itsq;
pub mod l2;
pub mod lte;
pub mod fx;
pub mod num;
pub mod phy;
pub mod sci_fx;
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
    pub fn decode_tb(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32) -> Option<alloc::vec::Vec<u8>> {
        if iq.len() < 64 || sample_rate < 1_000_000 || sample_rate > 40_000_000 {
            return None; // not a plausible capture: refuse rather than allocate for nonsense
        }
        let mut sci = phy::receive_sci(iq, sample_rate, foff_hz, &mut self.tables)?;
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
        sci_fx::receive_sci_fx(iq, sample_rate, foff_hz, &mut self.tables, st)
    }

    /// One capture -> MAP/SPaT messages (empty if nothing decodes or it's another message type).
    pub fn decode(&mut self, iq: &[u8], sample_rate: u32, foff_hz: i32) -> alloc::vec::Vec<Message> {
        self.decode_tb(iq, sample_rate, foff_hz).and_then(|tb| l2::decode(&tb, self.year).ok()).unwrap_or_default()
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}
