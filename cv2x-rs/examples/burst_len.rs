//! Per-record burst length for V2XC windows: slices (512 samples at 20 MS/s = the board's 25.6 us slice) whose
//! power is over 3x the quietest slice of the window (the 60 us pre-onset).
//!   cargo run --release --example burst_len -- <raw.bin> > burst.csv
use cv2x::Parser;
fn main() {
    let path = std::env::args().nth(1).expect("usage: burst_len <raw.bin>");
    println!("seq,fs,slices,busy,longest");
    for r in Parser::new().feed(&std::fs::read(path).unwrap()) {
        if r.sample_rate != 20_000_000 { continue; }
        let v = |n: u8| -> i32 { let n = (n & 15) as i32; if n < 8 { n } else { n - 16 } }; // two's complement nibbles
        let p: Vec<i64> = r.iq.chunks(512).filter(|c| c.len() == 512)
            .map(|c| c.iter().map(|&b| { let (i, q) = (v(b), v(b >> 4)); (i * i + q * q) as i64 }).sum()).collect();
        let floor = *p.iter().min().unwrap_or(&0) as f64 + 1.0;
        let busy: Vec<bool> = p.iter().map(|&x| x as f64 > 3.0 * floor).collect();
        let (mut run, mut longest) = (0, 0);
        for &b in &busy { run = if b { run + 1 } else { 0 }; longest = longest.max(run); }
        println!("{},{},{},{},{}", r.seq, r.sample_rate, p.len(), busy.iter().filter(|&&b| b).count(), longest);
    }
}
