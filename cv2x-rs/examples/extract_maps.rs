//! Extract unique raw J2735 MapData UPER payloads from all ITSQ `raw.bin` files under a directory.
//!
//!   cargo run --release --example extract_maps -- <dir> [out.csv] [threads]
//!
//! Writes `id,name,lat,lon,uper_hex` (one row per unique intersection ID) compatible with
//! `scripts/upload_otm_maps.py`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

use cv2x::{l2, Decoder, HarqCache, Message, Parser};

fn find_raw_bins(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            find_raw_bins(&p, out);
        } else if p.file_name().is_some_and(|n| n == "raw.bin") {
            if e.metadata().is_ok_and(|m| m.len() > 0) {
                out.push(p);
            }
        }
    }
}

fn hex_lower(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 0x0f) as usize] as char);
    }
    s
}

struct MapEntry {
    name: String,
    lat: f64,
    lon: f64,
    uper: Vec<u8>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: extract_maps <dir> [out.csv] [threads]");
        std::process::exit(2);
    }
    let dir = PathBuf::from(&args[0]);
    let out_path = args.get(1).cloned().unwrap_or_else(|| "/tmp/extracted_maps.csv".into());
    let threads: usize = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));

    let mut files = Vec::new();
    find_raw_bins(&dir, &mut files);
    files.sort();
    eprintln!("Found {} non-empty raw.bin files under {}", files.len(), dir.display());

    let next_file = AtomicUsize::new(0);
    let maps: Mutex<BTreeMap<u32, MapEntry>> = Mutex::new(BTreeMap::new());
    let done_files = AtomicUsize::new(0);
    let total_files = files.len();

    std::thread::scope(|s| {
        for _ in 0..threads.min(total_files.max(1)) {
            s.spawn(|| {
                let mut dec = Decoder::new();
                loop {
                    let idx = next_file.fetch_add(1, Relaxed);
                    if idx >= files.len() {
                        break;
                    }
                    let path = &files[idx];
                    let Ok(bytes) = std::fs::read(path) else { continue };
                    let mut parser = Parser::new();
                    let recs = parser.feed(&bytes);
                    let mut harq = HarqCache::default();
                    let mut rlc = l2::RlcReassembler::default();
                    let mut local: BTreeMap<u32, MapEntry> = BTreeMap::new();
                    for r in recs {
                        let tb = match dec.decode_tb_attempt(&r.iq, r.sample_rate, r.foff_hz, r.uptime_us as i64, r.gapfree) {
                            Some(Ok(tb)) => Some(tb),
                            Some(Err(c)) => harq.pair(c).and_then(|(a, b)| cv2x::combine(&a, &b)),
                            None => None,
                        };
                        let Some(tb) = tb else { continue };
                        if let Ok(decoded) = rlc.feed_with_uper(&tb, r.uptime_us as i64, 2026) {
                            for (m, uper) in decoded {
                                if let Message::Map(i) = m {
                                    let replace = local.get(&i.id).is_none_or(|e| uper.len() > e.uper.len());
                                    if replace {
                                        local.insert(i.id, MapEntry { name: i.name, lat: i.lat, lon: i.lon, uper });
                                    }
                                }
                            }
                        }
                    }
                    if !local.is_empty() {
                        let mut g = maps.lock().unwrap();
                        for (id, entry) in local {
                            if g.get(&id).is_none_or(|e| entry.uper.len() > e.uper.len()) {
                                g.insert(id, entry);
                            }
                        }
                    }
                    let n = done_files.fetch_add(1, Relaxed) + 1;
                    if n % 10 == 0 || n == total_files {
                        let count = maps.lock().unwrap().len();
                        eprintln!("  [{n}/{total_files}] files scanned, {count} unique MAPs so far");
                    }
                }
            });
        }
    });

    let maps = maps.into_inner().unwrap();
    let mut f = std::fs::File::create(&out_path).expect("create output CSV");
    writeln!(f, "id,name,lat,lon,uper_hex").unwrap();
    for (id, e) in &maps {
        let name = e.name.replace('"', "'");
        writeln!(f, "{id},\"{name}\",{:.7},{:.7},{}", e.lat, e.lon, hex_lower(&e.uper)).unwrap();
    }
    eprintln!("Wrote {} unique MAPs to {}", maps.len(), out_path);
}
