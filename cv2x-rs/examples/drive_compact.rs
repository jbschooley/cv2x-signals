use cv2x::screener::{
    self, Burst, Screener, BASE_RATE, BASE_WINDOW, DEDUP_CONTRAST_MIN, DEDUP_PEAK_MIN,
    DEFAULT_NMS_BLOCKS, PRE_US,
};
use cv2x::{l2, phy, HarqCache, Message};
use std::collections::{BTreeSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;
use std::{env, thread};

const READ_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const ARCHIVE_REPORT_BLOCKS: u64 = 28_000; // ~2 s of 72 us blocks

enum PhyOutcome {
    Direct(Vec<u8>),
    Soft(phy::SoftCopy),
    Failed,
}

struct SciMeta {
    sample: u64,
    window_sample: u64,
    peak: f32,
    contrast: f32,
    n_id_x: u32,
    prb: usize,
    mcs: u32,
    conj: u8,
    outcome: PhyOutcome,
}

fn format_tb_line(
    meta: &SciMeta,
    tb: Option<&[u8]>,
    rate: u32,
    rlc: &Mutex<l2::RlcReassembler>,
) -> String {
    let mut line = format!(
        "{},{},{:.4},{:.4},{:04x},{},{},{},",
        meta.sample,
        meta.window_sample,
        meta.peak,
        meta.contrast,
        meta.n_id_x,
        meta.prb,
        meta.mcs,
        meta.conj,
    );
    let Some(tb) = tb else {
        line += "0,,,";
        return line;
    };
    line += "1,";
    for b in tb.get(1..4).unwrap_or_default() {
        line += &format!("{b:02x}");
    }
    line += ",";
    let t_us = (meta.sample as i128 * 1_000_000 / rate as i128) as i64;
    let res = rlc.lock().unwrap().feed(tb, t_us, 2026);
    let payload = match res {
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
    line += &payload;
    line += ",";
    for b in tb {
        line += &format!("{b:02x}");
    }
    line
}

fn decode_window_cs16(
    cs16: &[u8],
    window_sample: u64,
    rate: u32,
    peak: f32,
    contrast: f32,
    tables: &mut phy::Tables,
) -> Vec<SciMeta> {
    let window_t_us = (window_sample as i128 * 1_000_000 / rate as i128) as i64;
    let mut out = Vec::new();
    for mut sci in phy::receive_all_scis_cs16(cs16, rate, 0, tables) {
        let sample = (window_sample as i64 + sci.t0 as i64 * rate as i64 / 30_720_000).max(0) as u64;
        let fields = phy::sci_fields(&sci.sci);
        let meta_prb = sci.prb;
        let meta_nid = sci.n_id_x;
        let meta_conj = u8::from(sci.sf.conj);
        let outcome = if let Some(tb) = phy::decode_pssch(&mut sci, tables) {
            PhyOutcome::Direct(tb)
        } else if let Some(soft) = phy::pssch_soft(&mut sci, tables, window_t_us) {
            PhyOutcome::Soft(soft)
        } else {
            PhyOutcome::Failed
        };
        out.push(SciMeta {
            sample,
            window_sample,
            peak,
            contrast,
            n_id_x: meta_nid,
            prb: meta_prb,
            mcs: fields[4],
            conj: meta_conj,
            outcome,
        });
    }
    out
}

fn read_chunk(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = input.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn spawn_stdin_reader(
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut total_bytes: u64 = 0;
        loop {
            let mut buf = vec![0u8; READ_CHUNK_BYTES];
            let n = read_chunk(&mut input, &mut buf)?;
            if n == 0 {
                break;
            }
            total_bytes += n as u64;
            buf.truncate(n);
            if tx.send(buf).is_err() {
                return Ok(());
            }
        }
        if total_bytes % 4 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete CS16 sample",
            ));
        }
        Ok(())
    })
}

fn create(path: &str) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn write_burst_archive(
    iq: &mut BufWriter<File>,
    index: &mut BufWriter<File>,
    burst: &Burst,
) -> io::Result<()> {
    iq.write_all(&burst.iq)?;
    writeln!(index, "{},{},{}", burst.window_sample, burst.cp_peak, burst.cp_contrast)
}

fn archive(path: &str, rate: u32) -> io::Result<()> {
    let mut screener = Screener::new(rate).expect("validated sample rate");
    let window = screener.window_samples();
    let mut iq = BufWriter::with_capacity(1024 * 1024, create(path)?);
    let mut index = BufWriter::new(create(&format!("{path}.windows.csv"))?);
    writeln!(index, "sample,cp_peak,cp_contrast")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    let reader = spawn_stdin_reader(tx);
    let mut retained: u64 = 0;
    let mut next_report = ARCHIVE_REPORT_BLOCKS;
    while let Ok(bytes) = rx.recv() {
        for burst in screener.feed(&bytes) {
            write_burst_archive(&mut iq, &mut index, &burst)?;
            retained += 1;
        }
        let scanned = screener.scanned_blocks();
        if scanned >= next_report {
            iq.flush()?;
            index.flush()?;
            eprintln!("archive scanned={scanned} retained={retained}");
            while scanned >= next_report {
                next_report += ARCHIVE_REPORT_BLOCKS;
            }
        }
    }
    reader.join().expect("reader panicked")?;
    for burst in screener.finish() {
        write_burst_archive(&mut iq, &mut index, &burst)?;
        retained += 1;
    }
    iq.flush()?;
    index.flush()?;
    eprintln!(
        "archive final scanned={} retained={retained} bytes={}",
        screener.scanned_blocks(),
        retained * 4 * window as u64
    );
    Ok(())
}

struct BurstQueue {
    state: Mutex<(VecDeque<Burst>, bool)>,
    cv: Condvar,
    cap: usize,
}

impl BurstQueue {
    fn new(cap: usize) -> Self {
        Self {
            state: Mutex::new((VecDeque::with_capacity(cap), false)),
            cv: Condvar::new(),
            cap: cap.max(1),
        }
    }

    fn push(&self, burst: Burst) {
        let mut g = self.state.lock().unwrap();
        while g.0.len() >= self.cap && !g.1 {
            g = self.cv.wait(g).unwrap();
        }
        if !g.1 {
            g.0.push_back(burst);
            self.cv.notify_all();
        }
    }

    fn pop(&self) -> Option<Burst> {
        let mut g = self.state.lock().unwrap();
        loop {
            if let Some(b) = g.0.pop_front() {
                self.cv.notify_all();
                return Some(b);
            }
            if g.1 {
                return None;
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    fn close(&self) {
        let mut g = self.state.lock().unwrap();
        g.1 = true;
        self.cv.notify_all();
    }
}

fn live(rate: u32, workers: usize) -> io::Result<()> {
    let t0 = Instant::now();
    let mut screener = Screener::new(rate).expect("validated sample rate");
    let queue = BurstQueue::new(workers * 4);
    let harq = Mutex::new(HarqCache::default());
    let rlc = Mutex::new(l2::RlcReassembler::default());
    let bursts_total = AtomicU64::new(0);
    let sci_total = AtomicU64::new(0);
    let tb_total = AtomicU64::new(0);
    let harq_total = AtomicU64::new(0);

    {
        let mut out = io::stdout().lock();
        writeln!(
            out,
            "sample,window_sample,cp_peak,cp_contrast,nid,prb,mcs,conj,tb,source,message,hex"
        )?;
    }

    let scanned_samples = thread::scope(|scope| -> io::Result<u64> {
        let mut jobs = Vec::with_capacity(workers);
        for _ in 0..workers {
            jobs.push(scope.spawn(|| -> io::Result<()> {
                let mut tables = phy::Tables::new();
                while let Some(burst) = queue.pop() {
                    let scis = decode_window_cs16(
                        &burst.iq,
                        burst.window_sample,
                        rate,
                        burst.cp_peak,
                        burst.cp_contrast,
                        &mut tables,
                    );
                    for mut meta in scis {
                        sci_total.fetch_add(1, Ordering::Relaxed);
                        let outcome = std::mem::replace(&mut meta.outcome, PhyOutcome::Failed);
                        let tb = match outcome {
                            PhyOutcome::Direct(tb) => {
                                tb_total.fetch_add(1, Ordering::Relaxed);
                                Some(tb)
                            }
                            PhyOutcome::Soft(soft) => {
                                let pair = harq.lock().unwrap().pair(soft);
                                if let Some((a, b)) = pair {
                                    if let Some(tb) = cv2x::combine(&a, &b) {
                                        harq_total.fetch_add(1, Ordering::Relaxed);
                                        tb_total.fetch_add(1, Ordering::Relaxed);
                                        Some(tb)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                            PhyOutcome::Failed => None,
                        };
                        let line = format_tb_line(&meta, tb.as_deref(), rate, &rlc);
                        let mut out = io::stdout().lock();
                        writeln!(out, "{line}")?;
                    }
                }
                Ok(())
            }));
        }

        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        let reader = spawn_stdin_reader(tx);
        while let Ok(bytes) = rx.recv() {
            for burst in screener.feed(&bytes) {
                bursts_total.fetch_add(1, Ordering::Relaxed);
                queue.push(burst);
            }
        }
        let read_res = reader.join().expect("reader panicked");
        if read_res.is_ok() {
            for burst in screener.finish() {
                bursts_total.fetch_add(1, Ordering::Relaxed);
                queue.push(burst);
            }
        }
        queue.close();
        for job in jobs {
            job.join().expect("decoder worker panicked")?;
        }
        read_res?;
        Ok(screener.scanned_samples())
    })?;

    let seconds = scanned_samples as f64 / rate as f64;
    let rlc_total = rlc.lock().unwrap().reassembled;
    eprintln!(
        "live final seconds={seconds:.2} bursts={} sci={} tb={} harq={} rlc={} wall_ms={}",
        bursts_total.load(Ordering::Relaxed),
        sci_total.load(Ordering::Relaxed),
        tb_total.load(Ordering::Relaxed),
        harq_total.load(Ordering::Relaxed),
        rlc_total,
        t0.elapsed().as_millis()
    );
    Ok(())
}

struct DedupCand {
    idx: usize,
    est_sample: u64,
    rank: f32,
    ct: f32,
    center_dist: u64,
}

fn select_dedup_indices(
    file: &File,
    entries: &[(u64, f32, f32)],
    rate: u32,
    window: usize,
    workers: usize,
) -> io::Result<Vec<usize>> {
    let factor = (rate / BASE_RATE) as u64;
    let pre_samples = (PRE_US as u64 * rate as u64) / 1_000_000;
    let nms_samples = (DEFAULT_NMS_BLOCKS * 90 * 16) as u64 * factor;
    let next = AtomicUsize::new(0);

    let mut cands = thread::scope(|scope| -> io::Result<Vec<DedupCand>> {
        let jobs: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> io::Result<Vec<DedupCand>> {
                    let mut bytes = vec![0u8; 4 * window];
                    let mut local = Vec::new();
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(window_sample, _, _)) = entries.get(idx) else {
                            break;
                        };
                        file.read_exact_at(&mut bytes, (4 * idx * window) as u64)?;
                        if let Some(ws) = screener::score_window_13sym(&bytes, rate) {
                            if ws.cp_peak >= DEDUP_PEAK_MIN && ws.cp_contrast >= DEDUP_CONTRAST_MIN {
                                local.push(DedupCand {
                                    idx,
                                    est_sample: (window_sample as i64 + ws.offset_samples as i64)
                                        .max(0) as u64,
                                    rank: ws.rank,
                                    ct: ws.cp_contrast,
                                    center_dist: ws.offset_samples.abs_diff(pre_samples as isize)
                                        as u64,
                                });
                            }
                        }
                    }
                    Ok(local)
                })
            })
            .collect();
        let mut all = Vec::new();
        for job in jobs {
            all.extend(job.join().expect("dedup prescreen panicked")?);
        }
        Ok(all)
    })?;

    cands.sort_by(|a, b| {
        b.rank
            .total_cmp(&a.rank)
            .then_with(|| b.ct.total_cmp(&a.ct))
            .then_with(|| a.center_dist.cmp(&b.center_dist))
            .then_with(|| a.idx.cmp(&b.idx))
    });

    let mut accepted_samples = BTreeSet::new();
    let mut selected = Vec::new();
    for c in cands {
        let lo = c.est_sample.saturating_sub(nms_samples);
        let hi = c.est_sample + nms_samples;
        if accepted_samples.range(lo..=hi).next().is_none() {
            accepted_samples.insert(c.est_sample);
            selected.push(c.idx);
        }
    }
    selected.sort_unstable();
    eprintln!("replay dedup kept={}/{}", selected.len(), entries.len());
    Ok(selected)
}

fn replay(path: &str, rate: u32, workers: usize, dedup: bool) -> io::Result<()> {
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
    let window = BASE_WINDOW * (rate as usize / BASE_RATE as usize);
    if file.metadata()?.len() != (4 * window * entries.len()) as u64
        || entries.windows(2).any(|p| p[0].0 >= p[1].0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "compact archive and index differ",
        ));
    }

    let indices: Vec<usize> = if dedup {
        select_dedup_indices(&file, &entries, rate, window, workers)?
    } else {
        (0..entries.len()).collect()
    };

    let next = AtomicUsize::new(0);
    let multi_sci_windows = AtomicU64::new(0);
    let mut all_scis = thread::scope(|scope| -> io::Result<Vec<SciMeta>> {
        let jobs: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> io::Result<Vec<SciMeta>> {
                    let mut bytes = vec![0; 4 * window];
                    let mut tables = phy::Tables::new();
                    let mut local = Vec::new();
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&n) = indices.get(k) else {
                            break;
                        };
                        let (sample, peak, contrast) = entries[n];
                        file.read_exact_at(&mut bytes, (4 * n * window) as u64)?;
                        let scis = decode_window_cs16(&bytes, sample, rate, peak, contrast, &mut tables);
                        if scis.len() > 1 {
                            multi_sci_windows.fetch_add(1, Ordering::Relaxed);
                        }
                        local.extend(scis);
                    }
                    Ok(local)
                })
            })
            .collect();
        let mut all = Vec::new();
        for job in jobs {
            all.extend(job.join().expect("decoder worker panicked")?);
        }
        Ok(all)
    })?;

    all_scis.sort_by_key(|s| (s.sample, s.window_sample, s.prb));

    let mut harq = HarqCache::default();
    let rlc = Mutex::new(l2::RlcReassembler::default());
    let sci_count = all_scis.len();
    let (mut tb_direct, mut tb_harq) = (0u64, 0u64);
    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(
        out,
        "sample,window_sample,cp_peak,cp_contrast,nid,prb,mcs,conj,tb,source,message,hex"
    )?;
    for mut meta in all_scis {
        let outcome = std::mem::replace(&mut meta.outcome, PhyOutcome::Failed);
        let tb = match outcome {
            PhyOutcome::Direct(tb) => {
                tb_direct += 1;
                Some(tb)
            }
            PhyOutcome::Soft(soft) => {
                if let Some((a, b)) = harq.pair(soft) {
                    if let Some(tb) = cv2x::combine(&a, &b) {
                        harq.combined += 1;
                        tb_harq += 1;
                        Some(tb)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            PhyOutcome::Failed => None,
        };
        let line = format_tb_line(&meta, tb.as_deref(), rate, &rlc);
        writeln!(out, "{line}")?;
    }
    out.flush()?;
    let rlc_reassembled = rlc.lock().unwrap().reassembled;
    eprintln!(
        "replay summary sci={sci_count} tb_direct={tb_direct} tb_harq={tb_harq} rlc_reassembled={rlc_reassembled} multi_sci_windows={}",
        multi_sci_windows.load(Ordering::Relaxed)
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "use archive PATH RATE | replay PATH RATE WORKERS [--dedup] | live RATE WORKERS (rate 20000000 or 40000000)",
        )
    };
    let valid_rate = |s: &str| -> Option<u32> {
        let r = s.parse().ok()?;
        [20_000_000, 40_000_000].contains(&r).then_some(r)
    };
    let valid_workers = |s: &str| -> Option<usize> {
        let w = s.parse().ok()?;
        (w > 0).then_some(w)
    };
    match args.as_slice() {
        [mode, path, rate] if mode == "archive" => {
            let rate = valid_rate(rate).ok_or_else(usage)?;
            archive(path, rate)
        }
        [mode, path, rate, workers] if mode == "replay" => {
            let rate = valid_rate(rate).ok_or_else(usage)?;
            let workers = valid_workers(workers).ok_or_else(usage)?;
            replay(path, rate, workers, false)
        }
        [mode, path, rate, workers, flag] if mode == "replay" && flag == "--dedup" => {
            let rate = valid_rate(rate).ok_or_else(usage)?;
            let workers = valid_workers(workers).ok_or_else(usage)?;
            replay(path, rate, workers, true)
        }
        [mode, rate, workers] if mode == "live" => {
            let rate = valid_rate(rate).ok_or_else(usage)?;
            let workers = valid_workers(workers).ok_or_else(usage)?;
            live(rate, workers)
        }
        _ => Err(usage()),
    }
}
