//! Decode every raw.bin under a directory, single-threaded: totals by message type and transmitter
//! (same keys as the Java AuditTest), per-capture time (mean / p99 / max) and peak heap per capture.
//!
//!   cargo run --release --example audit -- ../drive-captures

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use cv2x::{l2, Decoder, Message, Parser};

/// System allocator that tracks live and peak bytes.
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Relaxed) + l.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        System.dealloc(p, l)
    }
}
#[global_allocator]
static A: Counting = Counting;

fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { files(&p, out) } else if p.file_name().is_some_and(|n| n == "raw.bin") { out.push(p) }
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: audit <dir>");
    let mut paths = Vec::new();
    files(dir.as_ref(), &mut paths);
    paths.sort();
    let mut d = Decoder::new();
    let (mut caps, mut tbs) = (0usize, 0usize);
    let mut times = Vec::new();
    let mut peak_cap = 0usize;
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    // HARQ=1: combine a transmission that fails alone with its other copy (Decoder::decode_tb_combining)
    let harq = std::env::var("HARQ").is_ok_and(|v| v == "1");
    let force_gapfree = std::env::var("GAPFREE").is_ok_and(|v| v == "1");
    let mut combined = 0u64;
    for p in &paths {
        let mut cache = cv2x::HarqCache::default();
        for r in Parser::new().feed(&std::fs::read(p).unwrap()) {
            caps += 1;
            let base = LIVE.load(Relaxed);
            PEAK.store(base, Relaxed);
            let t = Instant::now();
            // GAPFREE=1: treat every 20 MS/s record as V2XC, for recordings made before the firmware marked them
            let gf = r.gapfree || (force_gapfree && r.sample_rate == 20_000_000);
            let tb = if harq { d.decode_tb_combining(&r.iq, r.sample_rate, r.foff_hz, r.uptime_us as i64, gf, &mut cache) } else { d.decode_tb(&r.iq, r.sample_rate, r.foff_hz, gf) };
            times.push(t.elapsed().as_secs_f64() * 1e3);
            peak_cap = peak_cap.max(PEAK.load(Relaxed) - base);
            let Some(tb) = tb else { continue };
            tbs += 1;
            let src = format!("{:02x}{:02x}{:02x}", tb[1], tb[2], tb[3]);
            let key = match l2::decode(&tb, 2026) {
                Ok(ms) if ms.is_empty() => "no message".to_string(),
                Ok(ms) => ms.iter().map(|m| match m {
                    Message::Map(i) => format!("MAP {} {}", i.id, i.name),
                    Message::Spat(s) => format!("SPAT {}", s.id),
                }).collect::<Vec<_>>().join(", "),
                Err(e) => format!("STOP {}", e.0),
            };
            *tally.entry(format!("{src} | {key}")).or_default() += 1;
        }
        combined += cache.combined;
        if harq { eprintln!("HARQ {}: offered {} paired {} combined {}", p.display(), cache.offered, cache.paired, cache.combined); }
    }
    let (mut spat, mut map) = (0, 0);
    for (k, v) in &tally {
        if k.contains("| SPAT") { spat += v }
        if k.contains("| MAP") { map += v }
        println!("AUDIT {v:5}  {k}");
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = times.len().max(1);
    println!("TOTAL {} files, {caps} captures, {tbs} transport blocks, {spat} SPAT blocks, {map} MAP blocks", paths.len());
    if harq {
        println!("HARQ {combined} transport blocks decoded only by combining two copies");
    }
    println!("TIME per capture: mean {:.2} ms, p50 {:.2}, p99 {:.2}, max {:.2} (single thread)",
        times.iter().sum::<f64>() / n as f64, times[n / 2], times[n * 99 / 100], times[n - 1]);
    println!("HEAP peak per capture above baseline: {} KiB", peak_cap / 1024);
}
