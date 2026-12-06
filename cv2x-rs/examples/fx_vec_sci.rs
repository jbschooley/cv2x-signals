//! Blind (no schedule) SCI search on the benchmark vectors: f32 vs fixed-point, peak heap and time.
//!   cargo run --release --example fx_vec_sci -- target/fx_vectors.bin
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if !p.is_null() { PEAK.fetch_max(LIVE.fetch_add(l.size(), Relaxed) + l.size(), Relaxed); }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { LIVE.fetch_sub(l.size(), Relaxed); System.dealloc(p, l) }
}
#[global_allocator]
static A: Counting = Counting;

fn main() {
    let b = std::fs::read(std::env::args().nth(1).expect("vectors.bin")).unwrap();
    let mut d = cv2x::Decoder::new();
    let mut off = 0;
    while let Some((s, raw, _, used)) = cv2x::fx::read_vec(&b[off..]) {
        off += used;
        let mut st = cv2x::sci_fx::FxStats::default();
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let t = Instant::now();
        let fx = d.decode_sci_fixed(raw, s.fs, s.foff_hz, &mut st);
        let (dt, pk) = (t.elapsed().as_secs_f64() * 1e3, PEAK.load(Relaxed) - base);
        PEAK.store(LIVE.load(Relaxed), Relaxed);
        let base = LIVE.load(Relaxed);
        let t = Instant::now();
        let fl = d.decode_tb(raw, s.fs, s.foff_hz, false);
        println!("sci_fx ok={} {:.2} ms peak {} B search_macs {} | f32 full decode ok={} {:.2} ms peak {} B",
            fx.is_some(), dt, pk, st.search_macs, fl.is_some(), t.elapsed().as_secs_f64() * 1e3, PEAK.load(Relaxed) - base);
    }
}
