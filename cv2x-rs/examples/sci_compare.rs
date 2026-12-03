//! SCI (PSCCH) decode rate, f32 vs fixed point, over every raw.bin under a directory.
//!   cargo run --release --example sci_compare -- ../drive-captures

use std::time::Instant;

use cv2x::{fx, sci_fx::{self, FxStats}, Decoder, Parser};

fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { files(&p, out) } else if p.file_name().is_some_and(|n| n == "raw.bin") { out.push(p) }
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: sci_compare <dir>");
    let mut paths = Vec::new();
    files(dir.as_ref(), &mut paths);
    paths.sort();
    let mut d = Decoder::new();
    let mut st = FxStats::default();
    // fully fixed point (fixed front end, pruned search): what the ESP32 runs
    let (ft, sct) = (fx::FxTables::new(), sci_fx::SciTabs::new());
    let tv = ft.view();
    let mut st2 = FxStats::default();
    let (mut y, mut y_same, mut y_differ, mut only_f_y, mut only_y, mut ty) = (0, 0, 0, 0, 0, 0f64);
    // SCI_OUT=<file>: write (capture, fixed SCI) vectors for the on-chip check, every SCI_EVERY-th capture
    let sci_out = std::env::var("SCI_OUT").ok();
    let every: usize = std::env::var("SCI_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
    let mut vecs = Vec::new();
    let (mut caps, mut f, mut x, mut both_same, mut only_f, mut only_x, mut differ) = (0, 0, 0, 0, 0, 0, 0);
    let (mut tf, mut tx) = (0f64, 0f64);
    for p in &paths {
        for r in Parser::new().feed(&std::fs::read(p).unwrap()) {
            caps += 1;
            let t = Instant::now();
            let a = d.decode_sci(&r.iq, r.sample_rate, r.foff_hz);
            tf += t.elapsed().as_secs_f64();
            let t = Instant::now();
            let b = d.decode_sci_fixed(&r.iq, r.sample_rate, r.foff_hz, &mut st);
            tx += t.elapsed().as_secs_f64();
            let t = Instant::now();
            let c = sci_fx::receive_sci_fixed(&r.iq, r.sample_rate, r.foff_hz, &tv, &sct, &mut st2);
            ty += t.elapsed().as_secs_f64();
            y += c.is_some() as usize;
            match (&a, &c) {
                (Some(a), Some(c)) if a == c => y_same += 1,
                (Some(_), Some(_)) => y_differ += 1,
                (Some(_), None) => only_f_y += 1,
                (None, Some(_)) => only_y += 1,
                _ => {}
            }
            if sci_out.is_some() && (caps % every == 0 || (c.is_some() && vecs.len() < 64 && caps % 7 == 0)) {
                sci_fx::write_sci_vec(&mut vecs, r.sample_rate, r.foff_hz, &r.iq, c.as_ref());
            }
            f += a.is_some() as usize;
            x += b.is_some() as usize;
            match (a, b) {
                (Some(a), Some(b)) if a == b => both_same += 1,
                (Some(_), Some(_)) => differ += 1,
                (Some(_), None) => only_f += 1,
                (None, Some(_)) => only_x += 1,
                _ => {}
            }
        }
    }
    println!("{caps} captures: SCI f32 {f}, fixed {x} ({:+.2}%); same SCI {both_same}, different SCI {differ}, only f32 {only_f}, only fixed {only_x}",
        100.0 * (x as f64 - f as f64) / f.max(1) as f64);
    println!("time per capture: f32 SCI {:.2} ms, fixed SCI {:.2} ms (both include the f32 front end)", 1e3 * tf / caps as f64, 1e3 * tx / caps as f64);
    println!("fully fixed (fixed front end, pruned search): SCI {y} ({:+.2}% vs f32); same {y_same}, different {y_differ}, only f32 {only_f_y}, only fixed {only_y}; {:.2} ms/capture, search MACs {:.2} M/capture",
        100.0 * (y as f64 - f as f64) / f.max(1) as f64, 1e3 * ty / caps as f64, st2.search_macs as f64 / caps as f64 / 1e6);
    if let Some(o) = sci_out { std::fs::write(&o, &vecs).unwrap(); println!("wrote {} B of SCI vectors to {o}", vecs.len()); }
    println!("fixed search MACs per capture {:.2} M, decode attempts per capture {:.2}", st.search_macs as f64 / caps as f64 / 1e6, st.attempts as f64 / caps as f64);
}
