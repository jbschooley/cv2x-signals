//! SCI (PSCCH) decode rate, f32 vs fixed point, over every raw.bin under a directory.
//!   cargo run --release --example sci_compare -- ../drive-captures

use std::time::Instant;

use cv2x::{sci_fx::FxStats, Decoder, Parser};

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
    println!("fixed search MACs per capture {:.2} M, decode attempts per capture {:.2}", st.search_macs as f64 / caps as f64 / 1e6, st.attempts as f64 / caps as f64);
}
