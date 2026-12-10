//! Decode every raw.bin under a directory: totals by message type and transmitter (same keys as the
//! Java AuditTest), per-capture time (mean / p99 / max) and peak heap per capture.
//!
//!   cargo run --release --example audit -- <dir> [threads]
//!
//! Threads default to 1. Captures are handed out in order and each thread owns a `Decoder`; HARQ
//! pairing shares one `HarqCache` behind a lock, so a pair split across threads still combines.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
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

/// One thread's partial result.
struct Part {
    caps: usize,
    tbs: usize,
    times: Vec<f64>,
    peak_cap: usize,
    tally: BTreeMap<String, usize>,
    combined: u64,
}

/// Decode one capture into `self`; `cache` is shared with the other threads.
fn audit_cap(d: &mut Decoder, r: &cv2x::Record, part: &mut Part, harq: bool, force_gapfree: bool, cache: &Mutex<cv2x::HarqCache>) {
    part.caps += 1;
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    let t = Instant::now();
    // GAPFREE=1: treat every 20 MS/s record as V2XC, for recordings made before the firmware marked them
    let gf = r.gapfree || (force_gapfree && r.sample_rate == 20_000_000);
    let tb = if harq {
        match d.decode_tb_attempt(&r.iq, r.sample_rate, r.foff_hz, r.uptime_us as i64, gf) {
            Some(Ok(tb)) => Some(tb),
            Some(Err(c)) => {
                let pair = cache.lock().unwrap().pair(c);
                pair.and_then(|(a, b)| {
                    let tb = cv2x::combine(&a, &b)?;
                    part.combined += 1;
                    Some(tb)
                })
            }
            None => None,
        }
    } else {
        d.decode_tb(&r.iq, r.sample_rate, r.foff_hz, gf)
    };
    part.times.push(t.elapsed().as_secs_f64() * 1e3);
    part.peak_cap = part.peak_cap.max(PEAK.load(Relaxed) - base);
    let Some(tb) = tb else { return };
    part.tbs += 1;
    let src = format!("{:02x}{:02x}{:02x}", tb[1], tb[2], tb[3]);
    let key = match l2::decode(&tb, 2026) {
        Ok(ms) if ms.is_empty() => "no message".to_string(),
        Ok(ms) => ms.iter().map(|m| match m {
            Message::Map(i) => format!("MAP {} {}", i.id, i.name),
            Message::Spat(s) => format!("SPAT {}", s.id),
        }).collect::<Vec<_>>().join(", "),
        Err(e) => format!("STOP {}", e.0),
    };
    *part.tally.entry(format!("{src} | {key}")).or_default() += 1;
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: audit <dir> [threads]");
    let threads = args.next().and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
    let mut paths = Vec::new();
    files(dir.as_ref(), &mut paths);
    paths.sort();
    let records: Vec<cv2x::Record> = paths.iter().flat_map(|p| Parser::new().feed(&std::fs::read(p).unwrap())).collect();
    // HARQ=1: combine a transmission that fails alone with its other copy (Decoder::decode_tb_combining)
    let harq = std::env::var("HARQ").is_ok_and(|v| v == "1");
    let force_gapfree = std::env::var("GAPFREE").is_ok_and(|v| v == "1");
    let cache = Mutex::new(cv2x::HarqCache::default());
    let next = AtomicUsize::new(0);
    let parts: Mutex<Vec<Part>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        for _ in 0..threads.min(records.len().max(1)) {
            s.spawn(|| {
                let mut d = Decoder::new();
                let mut part = Part { caps: 0, tbs: 0, times: Vec::new(), peak_cap: 0, tally: BTreeMap::new(), combined: 0 };
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    let Some(r) = records.get(i) else { break };
                    audit_cap(&mut d, r, &mut part, harq, force_gapfree, &cache);
                }
                parts.lock().unwrap().push(part);
            });
        }
    });

    let mut parts = parts.into_inner().unwrap();
    let (mut caps, mut tbs, mut peak_cap, mut combined) = (0usize, 0usize, 0usize, 0u64);
    let (mut times, mut tally) = (Vec::new(), BTreeMap::<String, usize>::new());
    for p in parts.drain(..) {
        caps += p.caps;
        tbs += p.tbs;
        peak_cap = peak_cap.max(p.peak_cap);
        combined += p.combined;
        times.extend(p.times);
        for (k, v) in p.tally {
            *tally.entry(k).or_default() += v;
        }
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
    println!("TIME per capture: mean {:.2} ms, p50 {:.2}, p99 {:.2}, max {:.2} ({} threads)",
        times.iter().sum::<f64>() / n as f64, times[n / 2], times[n * 99 / 100], times[n - 1], threads);
    println!("HEAP peak per capture above baseline: {} KiB", peak_cap / 1024);
}