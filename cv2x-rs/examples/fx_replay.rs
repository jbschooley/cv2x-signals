//! Replay a vectors file (fx_audit with FX_ALL=1) through the fixed-point known-timing decoder:
//! bytes must match, plus time, peak heap and op counts per allocation size. Fast parity check.
//!
//!   FX_ALL=1 cargo run --release --example fx_audit -- ../drive-captures target/fx_all.bin
//!   cargo run --release --example fx_replay -- target/fx_all.bin

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use cv2x::{fx, l2, Message};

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

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: fx_replay <vectors.bin> [pick.bin]");
    // pick.bin: a small on-chip set: 3 SPaT qm=2, 3 SPaT qm=4, 3 MAP (smallest allocations first), the widest allocation
    let pick_out = args.next();
    let mut picked: Vec<(String, usize, Vec<u8>)> = Vec::new(); // (kind, msc, vector bytes)
    let mut map_by: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let data = std::fs::read(&path).unwrap();
    let ft = fx::FxTables::new();
    let tv = ft.view();
    let (mut n, mut ok, mut wrong, mut miss, mut spat, mut map) = (0, 0, 0, 0, 0, 0);
    let mut by: BTreeMap<(usize, usize), (usize, usize, f64, usize)> = BTreeMap::new(); // (msc,qm) -> (n, peak, ms, ok)
    let (mut peak_all, mut peak_map, mut ms_tot) = (0usize, 0usize, 0f64);
    let mut ops = fx::Ops::default();
    let mut off = 0;
    while let Some((s, raw, want, used)) = fx::read_vec(&data[off..]) {
        off += used;
        n += 1;
        let pp = fx::prepare(&s).unwrap();
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let t = Instant::now();
        let got = fx::decode_known(raw, &s, &pp, &tv, &mut ops);
        let dt = t.elapsed().as_secs_f64() * 1e3;
        let pk = PEAK.load(Relaxed) - base;
        ms_tot += dt;
        let is_map = l2::decode(want, 2026).map(|m| m.iter().any(|x| matches!(x, Message::Map(_)))).unwrap_or(false);
        if is_map { *map_by.entry((s.msc, s.qm)).or_default() += 1 }
        if got.as_deref() == Some(want) {
            let kind = if is_map { "MAP" } else if s.qm == 2 { "SPaT2" } else { "SPaT4" };
            let mut v = Vec::new();
            fx::write_vec(&mut v, &s, raw, want);
            picked.push((kind.into(), s.msc, v));
        }
        let e = by.entry((s.msc, s.qm)).or_default();
        e.0 += 1; e.1 = e.1.max(pk); e.2 += dt;
        peak_all = peak_all.max(pk);
        if is_map { peak_map = peak_map.max(pk) }
        match got.as_deref() {
            Some(b) if b == want => {
                ok += 1; e.3 += 1;
                if let Ok(ms) = l2::decode(b, 2026) {
                    spat += ms.iter().filter(|m| matches!(m, Message::Spat(_))).count();
                    map += ms.iter().filter(|m| matches!(m, Message::Map(_))).count();
                }
            }
            Some(_) => wrong += 1,
            None => miss += 1,
        }
    }
    println!("REPLAY {n} vectors: ok {ok}  CRC-pass but different bytes {wrong}  miss {miss}  SPaT {spat} MAP {map}  mean {:.3} ms", ms_tot / n.max(1) as f64);
    println!("HEAP peak all {peak_all} B, MAP vectors {peak_map} B   turbo iters/vec {:.2}", ops.turbo_iters as f64 / n.max(1) as f64);
    for ((m, q), c) in &map_by { println!("  MAP vectors msc={m} qm={q}: {c}"); }
    if let Some(o) = pick_out {
        let mut out = Vec::new();
        let mut take = |kind: &str, n: usize, by_size: bool| {
            let mut c: Vec<&(String, usize, Vec<u8>)> = picked.iter().filter(|p| p.0 == kind).collect();
            if by_size { c.sort_by_key(|p| p.1) }
            for p in c.into_iter().take(n) { out.extend_from_slice(&p.2); eprintln!("PICK {} msc={}", p.0, p.1) }
        };
        take("SPaT2", 3, false);
        take("SPaT4", 3, false);
        take("MAP", 3, true);
        if let Some(w) = picked.iter().max_by_key(|p| p.1) { out.extend_from_slice(&w.2); eprintln!("PICK widest {} msc={}", w.0, w.1) }
        std::fs::write(&o, &out).unwrap();
        // the table image the firmware keeps in flash, next to the vectors
        let tp = std::path::Path::new(&o).with_file_name("fx_tables.bin");
        std::fs::write(&tp, ft.to_bytes()).unwrap();
        eprintln!("wrote {} and {}", o, tp.display());
    }
    for ((m, q), (c, pk, ms, k)) in &by { println!("  msc={m:4} qm={q}: {c:5} vecs ok {k:5} peak {pk:6} B mean {:.2} ms", ms / *c as f64); }
}
