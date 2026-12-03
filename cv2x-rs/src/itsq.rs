//! ITSQ capture records from the receiver's byte stream (BLE notifications or USB, same bytes).
//! Layout as observed from V2X2MAP firmware 2.2.7 (not documented upstream): "ITSQ", u32 seq @8,
//! u32 uptime us @12, u16 MHz @20, u32 sample rate @24, i32 capture centre offset in Hz @28,
//! u16 samples @32, 44-byte header, then one byte per sample (signed 4-bit I high, Q low).

use alloc::vec::Vec;

pub const HDR: usize = 44;
const MAGIC: &[u8; 4] = b"ITSQ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub seq: u32,
    pub uptime_us: u32,
    pub mhz: u16,
    pub sample_rate: u32,
    pub foff_hz: i32,
    pub iq: Vec<u8>,
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Incremental reassembly: feed stream bytes in any chunking, get completed records back.
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
}

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Record> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut end = 0;
        let mut i = find(&self.buf, 0);
        while let Some(s) = i {
            if s + HDR > self.buf.len() {
                break;
            }
            let b = &self.buf;
            let n = u16::from_le_bytes([b[s + 32], b[s + 33]]) as usize;
            if s + HDR + n > b.len() {
                break; // record not complete yet
            }
            out.push(Record {
                seq: u32le(b, s + 8),
                uptime_us: u32le(b, s + 12),
                mhz: u16::from_le_bytes([b[s + 20], b[s + 21]]),
                sample_rate: u32le(b, s + 24),
                foff_hz: u32le(b, s + 28) as i32,
                iq: b[s + HDR..s + HDR + n].to_vec(),
            });
            end = s + HDR + n;
            i = find(&self.buf, end);
        }
        if end > 0 {
            self.buf.drain(..end);
        } else if self.buf.len() > 1 << 20 {
            let keep = self.buf.len() - 64; // no record in 1 MiB: keep only a tail
            self.buf.drain(..keep);
        }
        out
    }
}

fn find(b: &[u8], from: usize) -> Option<usize> {
    b.get(from..)?.windows(4).position(|w| w == MAGIC).map(|p| p + from)
}
