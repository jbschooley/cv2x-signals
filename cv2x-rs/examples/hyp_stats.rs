//! Which PSSCH hypotheses (alias, rv vs the SCI's retx flag, nssf search) decode: guides pruning.
use cv2x::{phy, Parser};
use std::collections::BTreeMap;
fn main() {
    let mut t = phy::Tables::new();
    let mut c: BTreeMap<String, usize> = BTreeMap::new();
    for path in std::env::args().skip(1) {
        for r in Parser::new().feed(&std::fs::read(&path).unwrap()) {
            let Some(mut s) = phy::receive_sci(&r.iq, r.sample_rate, r.foff_hz, &mut t) else { continue };
            let retx = phy::sci_fields(&s.sci)[5];
            let rel = phy::pssch_plan(&mut s, &mut t).map(|p| p.0.dmrs_rel).unwrap_or(false);
            let k = match phy::decode_pssch_sched(&mut s, &mut t) {
                Some((_, sc)) => format!("ok alias={} rv={} (retx={}) nssf_searched={}", sc.alias, sc.rv, retx, rel),
                None => format!("FAILED nssf_searched={}", rel),
            };
            *c.entry(k).or_default() += 1;
        }
    }
    for (k, v) in c { println!("{v:6}  {k}"); }
}
