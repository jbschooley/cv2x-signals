//! f32 vs fixed-point PSSCH on every raw.bin under a directory, plus the known-timing replay:
//!   blind f32    : receive_sci + decode_pssch (the baseline)
//!   blind fx     : the same f32 SCI search, then the fixed-point PSSCH receiver over the same
//!                  alias / nssf / rv candidates (`fx::decode_known` per candidate)
//!   known timing : the schedule of a successful f32 decode replayed into `fx::decode_known` once,
//!                  as an SPS-scheduled capture would run it
//! Also the fixed-point SCI search (`decode_sci_fixed`) for its operation counts.
//!
//!   cargo run --release --example fx_audit -- ../drive-captures [vectors.bin N]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use cv2x::{fx, l2, phy, Decoder, Message, Parser};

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

fn kinds(tb: &[u8]) -> (usize, usize) {
    match l2::decode(tb, 2026) {
        Ok(ms) => (ms.iter().filter(|m| matches!(m, Message::Spat(_))).count(), ms.iter().filter(|m| matches!(m, Message::Map(_))).count()),
        Err(_) => (0, 0),
    }
}

#[derive(Default)]
struct Tot { tbs: usize, spat: usize, map: usize, ms: f64 }
impl Tot {
    fn add(&mut self, tb: &[u8]) { let (s, m) = kinds(tb); self.tbs += 1; self.spat += s; self.map += m; }
}

fn add_ops(a: &mut fx::Ops, b: &fx::Ops) {
    a.resample_mac += b.resample_mac; a.mix_rot += b.mix_rot; a.fft_bfly += b.fft_bfly; a.eq_mac += b.eq_mac; a.div += b.div;
    a.idft_mac += b.idft_mac; a.llr += b.llr; a.dematch += b.dematch; a.turbo_acs += b.turbo_acs; a.turbo_iters += b.turbo_iters; a.atan2 += b.atan2;
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: fx_audit <dir> [vectors.bin N]");
    let vec_out = args.next();
    let vec_n: usize = args.next().map(|v| v.parse().unwrap()).unwrap_or(8);
    let mut paths = Vec::new();
    files(dir.as_ref(), &mut paths);
    paths.sort();
    let ft = fx::FxTables::new();
    let tv = ft.view();
    let mut t = phy::Tables::new();
    let mut dec = Decoder::new();
    let (mut caps, mut f32t, mut fxb, mut known) = (0usize, Tot::default(), Tot::default(), Tot::default());
    let (mut fx_only, mut f32_only, mut disagree, mut known_miss) = (0, 0, 0, 0);
    let (mut ops_known, mut ops_blind) = (fx::Ops::default(), fx::Ops::default());
    let (mut peak_known, mut peak_blind) = (0usize, 0usize);
    let mut peak_by_msc: std::collections::BTreeMap<(usize, usize), (usize, usize, f64)> = Default::default();
    let mut known_ms = Vec::new();
    let (mut sci_f32, mut sci_fx, mut sci_macs) = (0usize, 0usize, 0u64);
    let mut vecs = Vec::new();
    let mut nvec = 0;
    for p in &paths {
        for r in Parser::new().feed(&std::fs::read(p).unwrap()) {
            caps += 1;
            let (iq, fs, foff) = (&r.iq, r.sample_rate, r.foff_hz);
            let mut st = cv2x::sci_fx::FxStats::default();
            sci_fx += dec.decode_sci_fixed(iq, fs, foff, &mut st).is_some() as usize;
            sci_macs += st.search_macs;
            // blind f32
            let t0 = Instant::now();
            let sci = phy::receive_sci(iq, fs, foff, &mut t);
            sci_f32 += sci.is_some() as usize;
            let Some(mut sci) = sci else { f32t.ms += t0.elapsed().as_secs_f64() * 1e3; continue };
            let got = phy::decode_pssch_sched(&mut sci, &mut t);
            f32t.ms += t0.elapsed().as_secs_f64() * 1e3;
            if let Some((tb, _)) = &got { f32t.add(tb) }
            // blind fx: same candidates, fixed-point receiver
            let mut fx_tb = None;
            let base_live = LIVE.load(Relaxed);
            PEAK.store(base_live, Relaxed);
            let t1 = Instant::now();
            let mut ob = fx::Ops::default();
            if let Some((base, _, nssfs, rvs)) = phy::pssch_plan(&mut sci, &mut t) {
                'c: for alias in [0, 1, -1] {
                    for nssf in nssfs.clone() {
                        for rv in rvs {
                            let s = phy::Sched { alias, nssf, rv, ..base.clone() };
                            let Some(pp) = fx::prepare(&s) else { break 'c };
                            if let Some(tb) = fx::decode_known(iq, &s, &pp, &tv, &mut ob) { fx_tb = Some(tb); break 'c }
                        }
                    }
                }
            }
            fxb.ms += t1.elapsed().as_secs_f64() * 1e3;
            peak_blind = peak_blind.max(PEAK.load(Relaxed) - base_live);
            add_ops(&mut ops_blind, &ob);
            if let Some(tb) = &fx_tb { fxb.add(tb) }
            match (&got, &fx_tb) {
                (Some((a, _)), Some(b)) if a != b => disagree += 1,
                (Some(_), None) => f32_only += 1,
                (None, Some(_)) => fx_only += 1,
                _ => {}
            }
            // known timing: replay the f32 schedule once
            let Some((tb, s)) = got else { continue };
            let pp = fx::prepare(&s).unwrap();
            let mut ok = fx::Ops::default();
            let base_live = LIVE.load(Relaxed);
            PEAK.store(base_live, Relaxed);
            let t2 = Instant::now();
            let k = fx::decode_known(iq, &s, &pp, &tv, &mut ok);
            let dt = t2.elapsed().as_secs_f64() * 1e3;
            known.ms += dt;
            known_ms.push(dt);
            let pk = PEAK.load(Relaxed) - base_live;
            peak_known = peak_known.max(pk);
            let e = peak_by_msc.entry((s.msc, s.qm)).or_default();
            e.0 += 1; e.1 = e.1.max(pk); e.2 += dt;
            add_ops(&mut ops_known, &ok);
            match &k {
                Some(b) if *b == tb => known.add(b),
                Some(_) => disagree += 1,
                None => known_miss += 1,
            }
            // FX_ALL=1: every known-timing success (the replay set for examples/fx_replay)
            let all = std::env::var_os("FX_ALL").is_some(); // every f32 success, whether or not fx decodes it
            if vec_out.is_some() && (all || k.as_ref() == Some(&tb) && (nvec < vec_n && (nvec % 2 == 0 || s.qm == 4 || tb.len() > 300))) {
                fx::write_vec(&mut vecs, &s, iq, &tb);
                if !all { eprintln!("VEC {nvec}: fs={} nfft={} msc={} qm={} A={} raw={}B tb={}B", s.fs, s.nfft, s.msc, s.qm, s.a, iq.len(), tb.len()); }
                nvec += 1;
            }
        }
    }
    let per = |o: &fx::Ops, n: usize| {
        let n = n.max(1) as u64;
        format!("resample_mac={} mix_rot={} fft_bfly={} eq_mac={} div={} idft_mac={} llr={} dematch={} turbo_acs={} iters/cap={:.2} atan2={} ~instr={}",
            o.resample_mac / n, o.mix_rot / n, o.fft_bfly / n, o.eq_mac / n, o.div / n, o.idft_mac / n, o.llr / n, o.dematch / n,
            o.turbo_acs / n, o.turbo_iters as f64 / n as f64, o.atan2 / n, o.instr_estimate() / n)
    };
    println!("captures {caps}  SCI f32 {sci_f32}  SCI fx {sci_fx}  fx SCI search MACs/capture {}", sci_macs / caps.max(1) as u64);
    println!("BLIND f32    TBs {}  SPaT {}  MAP {}  {:.2} ms/capture(all)", f32t.tbs, f32t.spat, f32t.map, f32t.ms / caps as f64);
    println!("BLIND fx     TBs {}  SPaT {}  MAP {}  (fx-only {fx_only}, f32-only {f32_only}, CRC-pass disagreements {disagree})", fxb.tbs, fxb.spat, fxb.map);
    println!("KNOWN fx     TBs {}  SPaT {}  MAP {}  of {} replayed  (miss {known_miss})  {:.2} ms/capture mean", known.tbs, known.spat, known.map, f32t.tbs, known.ms / f32t.tbs.max(1) as f64);
    known_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !known_ms.is_empty() { println!("KNOWN ms p50 {:.2} p99 {:.2} max {:.2}", known_ms[known_ms.len() / 2], known_ms[known_ms.len() * 99 / 100], known_ms[known_ms.len() - 1]); }
    println!("OPS known/capture: {}", per(&ops_known, known.tbs + known_miss));
    println!("OPS blind-fx PSSCH/capture-with-SCI: {}", per(&ops_blind, sci_f32));
    for ((m, q), (n, pk, ms)) in &peak_by_msc { println!("KNOWN msc={m} qm={q}: {n} captures, peak heap {pk} B, mean {:.2} ms", ms / *n as f64); }
    println!("HEAP peak known {} B, blind-fx PSSCH {} B", peak_known, peak_blind);
    if let Some(o) = vec_out { std::fs::write(&o, &vecs).unwrap(); eprintln!("wrote {nvec} vectors, {} B to {o}", vecs.len()); }
}
