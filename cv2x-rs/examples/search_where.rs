//! Per decoded SCI: sample rate, spectrum orientation tried, alignment shift k (whole symbols from the CP
//! estimate) and subframe start in microseconds from the window start: how much of the blind search a capture
//! path actually needs.   cargo run --release --example search_where -- <raw.bin>
use cv2x::{phy, Parser};
fn main() {
    let path = std::env::args().nth(1).expect("usage: search_where <raw.bin>");
    let mut t = phy::Tables::new();
    println!("seq,fs,conj,k,t0_us");
    for r in Parser::new().feed(&std::fs::read(path).unwrap()) {
        if let Some(s) = phy::receive_sci(&r.iq, r.sample_rate, r.foff_hz, &mut t) {
            let per = (s.sf.nfft + 144 * s.sf.nfft / 2048) as isize;
            let fs2 = 30.72e6 * s.sf.nfft as f64 / 2048.0;
            println!("{},{},{},{},{:.1}", r.seq, r.sample_rate, s.sf.conj as u8, (s.t0 - s.sf.t0cp) / per, s.t0 as f64 / fs2 * 1e6);
        }
    }
}
