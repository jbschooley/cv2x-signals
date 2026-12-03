//! Time-bounded random-mutation fuzzing (no nightly needed): mutated real inputs must never panic.
//! FUZZ_SECS (default 5) per target; run long with `FUZZ_SECS=120 cargo test --release --test fuzz -- --nocapture`.

use std::fs;
use std::time::{Duration, Instant};

use cv2x::{l2, Decoder, Parser};

const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../v2x-capture-android/app/src/test/resources/");

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Flip bits, overwrite bytes, truncate, duplicate or splice in random bytes.
fn mutate(r: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..1 + r.below(8) {
        match r.below(6) {
            0 if !v.is_empty() => { let i = r.below(v.len()); v[i] ^= 1 << r.below(8); }
            1 if !v.is_empty() => { let i = r.below(v.len()); v[i] = r.next() as u8; }
            2 => { let n = r.below(v.len() + 1); v.truncate(n); }
            3 if !v.is_empty() => { let i = r.below(v.len()); let j = (i + r.below(64)).min(v.len()); let s = v[i..j].to_vec(); v.splice(i..i, s); }
            4 => { let i = r.below(v.len() + 1); let n = r.below(16); v.splice(i..i, (0..n).map(|_| r.next() as u8)); }
            _ if !v.is_empty() => { let i = r.below(v.len()); v[i] = [0, 0xff, 0x7f, 0x80][r.below(4)]; }
            _ => {}
        }
    }
    v
}

fn secs() -> Duration {
    Duration::from_secs(std::env::var("FUZZ_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(5))
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

#[test]
fn fuzz_itsq_stream() {
    let seed = fs::read(format!("{FIX}phy_records.bin")).unwrap();
    let mut r = Rng(0x1234_5678_9abc_def1);
    let (t, mut n) = (Instant::now(), 0u64);
    while t.elapsed() < secs() {
        let cut = seed.len().min(4096 + r.below(seed.len()));
        let m = mutate(&mut r, &seed[..cut]);
        let mut p = Parser::new();
        let mut i = 0;
        while i < m.len() {
            let k = 1 + r.below(600); // random BLE-like chunking
            p.feed(&m[i..(i + k).min(m.len())]);
            i += k;
        }
        n += 1;
    }
    eprintln!("fuzz itsq: {n} mutated streams, no panic");
}

#[test]
fn fuzz_l2_uper() {
    let seeds: Vec<Vec<u8>> = fs::read_to_string(format!("{FIX}l2_cases.jsonl")).unwrap().lines()
        .map(|l| hex(serde_json::from_str::<serde_json::Value>(l).unwrap()["tb"].as_str().unwrap())).collect();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let (t, mut n, mut ok) = (Instant::now(), 0u64, 0u64);
    while t.elapsed() < secs() {
        let i = r.below(seeds.len());
        let m = mutate(&mut r, &seeds[i]);
        if l2::decode(&m, 2026).is_ok_and(|v| !v.is_empty()) { ok += 1; }
        n += 1;
    }
    eprintln!("fuzz l2/uper: {n} mutated TBs, {ok} still decoded to messages, no panic");
}

#[test]
fn fuzz_phy_captures() {
    let recs = Parser::new().feed(&fs::read(format!("{FIX}phy_records.bin")).unwrap());
    let mut d = Decoder::new();
    let mut r = Rng(0xdead_beef_cafe_f00d);
    let (t, mut n) = (Instant::now(), 0u64);
    while t.elapsed() < secs() {
        let s = &recs[r.below(recs.len())];
        let iq = mutate(&mut r, &s.iq);
        let fs = match r.below(4) { 0 => s.sample_rate, 1 => r.next() as u32, 2 => 1_000_000 + r.below(39_000_000) as u32, _ => [7_680_000, 15_360_000, 30_720_000, 12_345_678][r.below(4)] };
        let foff = if r.below(2) == 0 { s.foff_hz } else { r.next() as i32 };
        d.decode(&iq, fs, foff);
        n += 1;
    }
    eprintln!("fuzz phy: {n} mutated captures, no panic");
}
