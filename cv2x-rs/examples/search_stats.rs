//! Where successful SCI decodes land in the search space (alignment shift k, subcarrier offset
//! delta, DMRS score) vs the best score of captures that don't decode: guides pruning.
//!   cargo run --release --example search_stats -- ../drive-captures

use std::collections::BTreeMap;

use cv2x::{phy, Parser};

fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { files(&p, out) } else if p.file_name().is_some_and(|n| n == "raw.bin") { out.push(p) }
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let mut paths = Vec::new();
    files(dir.as_ref(), &mut paths);
    let mut t = phy::Tables::new();
    let (mut ks, mut ds): (BTreeMap<isize, usize>, BTreeMap<isize, usize>) = Default::default();
    let mut ok_scores = Vec::new();
    for p in &paths {
        for r in Parser::new().feed(&std::fs::read(p).unwrap()) {
            if let Some(s) = phy::receive_sci(&r.iq, r.sample_rate, r.foff_hz, &mut t) {
                let per = (s.sf.nfft + 144 * s.sf.nfft / 2048) as isize;
                *ks.entry((s.t0 - s.sf.t0cp) / per).or_default() += 1;
                *ds.entry(s.delta).or_default() += 1;
                ok_scores.push(s.score);
            }
        }
    }
    ok_scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("alignment shift k: {ks:?}");
    println!("delta: {ds:?}");
    let n = ok_scores.len();
    println!("decoded {n}; DMRS score of decodes: min {:.3} p1 {:.3} p5 {:.3} median {:.3}", ok_scores[0], ok_scores[n / 100], ok_scores[n / 20], ok_scores[n / 2]);
}
