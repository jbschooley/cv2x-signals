use cv2x::{l2, phy, Message};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{env, thread};

const RATE: u64 = 20_000_000;
const WINDOW: usize = 32_000;
const STEP: usize = 10_000;
const CHUNK: usize = 500;
const GRID: usize = 16;
const LAG: usize = 1333;

fn iq(bytes: &[u8], sample: usize) -> (i32, i32) {
    let i = 4 * sample;
    (
        i16::from_le_bytes([bytes[i], bytes[i + 1]]) as i32,
        i16::from_le_bytes([bytes[i + 2], bytes[i + 3]]) as i32,
    )
}

fn prefixes(bytes: &[u8], cp: &mut Vec<(f32, f32)>, factor: usize) {
    cp.clear();
    let grid = GRID * factor;
    let lag = LAG * factor + factor - 1;
    let bins = (bytes.len() / 4 - lag) / grid;
    let mut previous = [(0_i64, 0_i64, 0_i64); 4];
    let (mut re_sum, mut im_sum, mut energy_sum) = (0_i64, 0_i64, 0_i64);
    for bin in 0..bins {
        let (mut re, mut im, mut energy) = (0_i64, 0_i64, 0_i64);
        for sample in (bin * grid..(bin + 1) * grid).step_by(2 * factor) {
            let (ai, aq) = iq(bytes, sample);
            let (bi, bq) = iq(bytes, sample + lag);
            let (ai, aq, bi, bq) = (i64::from(ai), i64::from(aq), i64::from(bi), i64::from(bq));
            re += ai * bi + aq * bq;
            im += aq * bi - ai * bq;
            energy += ai * ai + aq * aq + bi * bi + bq * bq;
        }
        let slot = &mut previous[bin % 4];
        re_sum += re - slot.0;
        im_sum += im - slot.1;
        energy_sum += energy - slot.2;
        *slot = (re, im, energy);
        if bin >= 3 {
            let scale = 2.0 / energy_sum.max(1) as f32;
            cp.push((re_sum as f32 * scale, im_sum as f32 * scale));
        }
    }
}

fn cp_score(cp: &[(f32, f32)], start: usize, factor: usize) -> (f32, f32) {
    let from = (start + 12_000 * factor) / (GRID * factor);
    let mut peak = 0.0_f32;
    let mut mean = 0.0_f32;
    for phase in from..from + 90 {
        let (mut re, mut im) = (0.0_f32, 0.0_f32);
        for dt in [0, 89, 178, 268, 357] {
            let value = cp[phase + dt];
            re += value.0;
            im += value.1;
        }
        let score = (re * re + im * im).sqrt() / 5.0;
        peak = peak.max(score);
        mean += score / 90.0;
    }
    (peak, peak - mean)
}

fn pack(bytes: &[u8], start: usize, levels: &mut Vec<i32>, packed: &mut [u8]) {
    levels.clear();
    for k in (start..start + packed.len()).step_by(packed.len() / 1000) {
        let (i, q) = iq(bytes, k);
        levels.extend([i.abs(), q.abs()]);
    }
    let rank = levels.len() * 995 / 1000;
    let (_, peak, _) = levels.select_nth_unstable(rank);
    let gain = 7.0 / (*peak).max(1) as f32;
    for (k, value) in packed.iter_mut().enumerate() {
        let (i, q) = iq(bytes, start + k);
        let i = (i as f32 * gain).round().clamp(-8.0, 7.0) as i8 as u8;
        let q = (q as f32 * gain).round().clamp(-8.0, 7.0) as i8 as u8;
        *value = (i << 4) | (q & 15);
    }
}

fn decode(
    iq: &[u8],
    absolute: u64,
    rate: u32,
    peak: f32,
    contrast: f32,
    tables: &mut phy::Tables,
) -> Option<String> {
    let mut sci = phy::receive_sci(iq, rate, 0, tables)?;
    let sample = (absolute as i64 + sci.t0 as i64 * rate as i64 / 30_720_000).max(0);
    let fields = phy::sci_fields(&sci.sci);
    let mut prefix = format!(
        "{sample},{absolute},{peak:.4},{contrast:.4},{:04x},{},{},{},",
        sci.n_id_x,
        sci.prb,
        fields[4],
        u8::from(sci.sf.conj)
    );
    if let Some(tb) = phy::decode_pssch(&mut sci, tables) {
        prefix += "1,";
        for b in tb.get(1..4).unwrap_or_default() {
            prefix += &format!("{b:02x}");
        }
        prefix += ",";
        let payload = match l2::decode(&tb, 2026) {
            Ok(messages) => messages
                .into_iter()
                .map(|m| match m {
                    Message::Map(v) => format!("MAP:{}", v.id),
                    Message::Spat(v) => format!("SPAT:{}", v.id),
                })
                .collect::<Vec<_>>()
                .join("|"),
            Err(stop) => format!("STOP:{}", stop.0.replace(',', "/")),
        };
        prefix += &payload;
        prefix += ",";
        for b in tb {
            prefix += &format!("{b:02x}");
        }
    } else {
        prefix += "0,,,";
    }
    Some(prefix)
}

fn batches(
    tx: std::sync::mpsc::SyncSender<(u64, Vec<u8>)>,
    window: usize,
    step: usize,
) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let length = 4 * (window + (CHUNK - 1) * step);
    let mut overlap = Vec::new();
    let mut sample = 0;
    loop {
        let mut batch = Vec::with_capacity(length);
        batch.extend_from_slice(&overlap);
        (&mut input)
            .take((length - batch.len()) as u64)
            .read_to_end(&mut batch)?;
        if batch.len() % 4 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete CS16 sample",
            ));
        }
        if batch.len() < 4 * window {
            return Ok(());
        }
        let count = 1 + (batch.len() / 4 - window) / step;
        overlap.clear();
        overlap.extend_from_slice(&batch[4 * count * step..]);
        if tx.send((sample, batch)).is_err() {
            return Ok(());
        }
        sample += (count * step) as u64;
    }
}

fn create(path: &str) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn archive(path: &str, rate: u32) -> io::Result<()> {
    let factor = rate as usize / RATE as usize;
    let (window, step) = (WINDOW * factor, STEP * factor);
    let contrast_min = if factor == 1 { 0.08 } else { 0.06 };
    let mut iq = BufWriter::with_capacity(1024 * 1024, create(path)?);
    let mut index = BufWriter::new(create(&format!("{path}.windows.csv"))?);
    writeln!(index, "sample,cp_peak,cp_contrast")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    let reader = thread::spawn(move || batches(tx, window, step));
    let mut cp = Vec::new();
    let (mut scanned, mut retained) = (0, 0);
    while let Ok((start, bytes)) = rx.recv() {
        let count = 1 + (bytes.len() / 4 - window) / step;
        prefixes(&bytes, &mut cp, factor);
        for i in 0..count {
            let offset = i * step;
            let (peak, contrast) = cp_score(&cp, offset, factor);
            if peak >= 0.20 && contrast >= contrast_min {
                iq.write_all(&bytes[4 * offset..4 * (offset + window)])?;
                writeln!(index, "{},{peak},{contrast}", start + offset as u64)?;
                retained += 1;
            }
        }
        scanned += count;
        if scanned % (CHUNK * 4) == 0 {
            iq.flush()?;
            index.flush()?;
            eprintln!("archive scanned={scanned} retained={retained}");
        }
    }
    reader.join().expect("reader panicked")?;
    iq.flush()?;
    index.flush()?;
    eprintln!(
        "archive final scanned={scanned} retained={retained} bytes={}",
        retained * 4 * window
    );
    Ok(())
}

fn replay(path: &str, rate: u32, workers: usize) -> io::Result<()> {
    let file = File::open(path)?;
    let index = BufReader::new(File::open(format!("{path}.windows.csv"))?);
    let entries: Vec<(u64, f32, f32)> = index
        .lines()
        .skip(1)
        .map(|line| {
            let line = line?;
            let parts: Vec<_> = line.split(',').collect();
            if let [sample, peak, contrast] = parts.as_slice() {
                if let (Ok(sample), Ok(peak), Ok(contrast)) =
                    (sample.parse(), peak.parse(), contrast.parse())
                {
                    return Ok((sample, peak, contrast));
                }
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid compact index",
            ))
        })
        .collect::<io::Result<_>>()?;
    let window = WINDOW * (rate as usize / RATE as usize);
    if file.metadata()?.len() != (4 * window * entries.len()) as u64
        || entries.windows(2).any(|p| p[0].0 >= p[1].0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "compact archive and index differ",
        ));
    }
    let next = AtomicU64::new(0);
    println!("sample,window_sample,cp_peak,cp_contrast,nid,prb,mcs,conj,tb,source,message,hex");
    thread::scope(|scope| {
        let jobs: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> io::Result<()> {
                    let mut bytes = vec![0; 4 * window];
                    let mut packed = vec![0; window];
                    let mut levels = Vec::new();
                    let mut tables = phy::Tables::new();
                    loop {
                        let n = next.fetch_add(1, Ordering::Relaxed) as usize;
                        let Some(&(sample, peak, contrast)) = entries.get(n) else {
                            break;
                        };
                        file.read_exact_at(&mut bytes, (4 * n * window) as u64)?;
                        pack(&bytes, 0, &mut levels, &mut packed);
                        if let Some(line) =
                            decode(&packed, sample, rate, peak, contrast, &mut tables)
                        {
                            println!("{line}");
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        for job in jobs {
            job.join().expect("decoder worker panicked")?;
        }
        Ok(())
    })
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "use archive PATH RATE or replay PATH RATE WORKERS (rate 20000000 or 40000000)",
        )
    };
    let rate = args
        .get(2)
        .and_then(|arg| arg.parse().ok())
        .ok_or_else(usage)?;
    if ![20_000_000, 40_000_000].contains(&rate) {
        return Err(usage());
    }
    match args.as_slice() {
        [mode, path, _] if mode == "archive" => archive(path, rate),
        [mode, path, _, workers] if mode == "replay" => {
            let workers = workers.parse::<usize>().map_err(|_| usage())?;
            if workers == 0 {
                return Err(usage());
            }
            replay(path, rate, workers)
        }
        _ => Err(usage()),
    }
}
