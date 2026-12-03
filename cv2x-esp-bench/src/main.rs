//! On-chip benchmark of the fixed-point known-timing PSSCH decoder (cv2x::fx) on an ESP32-C5.
//! Decodes embedded test vectors (real captures + their schedule + the Mac's TB bytes), checks the
//! bytes, and prints time per stage, peak heap and peak stack over the USB serial/JTAG console.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use cv2x::fx;
use esp_hal::{clock::CpuClock, main, time::Instant};
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

static VECTORS: &[u8] = include_bytes!("../../cv2x-rs/target/fx_vectors.bin");

/// esp-alloc's heap, wrapped to track live and peak bytes.
struct Peak;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { esp_alloc::HEAP.alloc(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Relaxed) + l.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { esp_alloc::HEAP.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Peak = Peak;

fn us() -> u64 {
    Instant::now().duration_since_epoch().as_micros()
}

unsafe extern "C" {
    static _stack_end: u32;
}
const PAINT: u32 = 0xA5A5_5A5A;

/// Fill the unused stack below the current frame (minus margins) with a pattern; returns its range.
#[inline(never)]
fn paint_stack() -> (usize, usize) {
    let sp: usize;
    unsafe { core::arch::asm!("mv {}, sp", out(reg) sp) };
    let lo = (unsafe { &_stack_end } as *const u32 as usize) + 8192; // stay clear of the stack guard
    let hi = (sp - 128) & !3; // just below this frame: everything decode_known pushes lands in the painted range
    let mut p = lo;
    while p < hi {
        unsafe { (p as *mut u32).write_volatile(PAINT) };
        p += 4;
    }
    (lo, hi)
}

/// Bytes of painted stack that have been overwritten since `paint_stack`.
fn stack_used((lo, hi): (usize, usize)) -> usize {
    let mut p = lo;
    while p < hi && unsafe { (p as *const u32).read_volatile() } == PAINT {
        p += 4;
    }
    hi - p
}

#[main]
fn main() -> ! {
    let _p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    esp_alloc::heap_allocator!(size: 200 * 1024);
    // let the host open the console after the reset
    let t = us();
    while us() - t < 2_000_000 {}
    println!("BENCH start cpu={:?}", CpuClock::max());
    // calibration: 10M iterations of a 2-instruction loop (addi + bnez), ~1 cycle each when it runs
    // from cache at full speed
    let t = us();
    unsafe { core::arch::asm!("1: addi {0}, {0}, -1", "bnez {0}, 1b", inout(reg) 10_000_000u32 => _) };
    println!("BENCH calib 20M loop instrs in {} us", us() - t);
    let v: Vec<i32> = (0..4096).collect();
    let t = us();
    let mut acc = 0i32;
    for _ in 0..100 {
        for &x in &v {
            acc = acc.wrapping_add(x.wrapping_mul(3));
        }
    }
    println!("BENCH calib 409600 load+mul+add in {} us (acc {})", us() - t, core::hint::black_box(acc));

    let t = us();
    let tabs = fx::FxTables::new();
    let tab_bytes = LIVE.load(Relaxed);
    println!("BENCH tables {} B built in {} ms (would be const/flash in a product build)", tab_bytes, (us() - t) / 1000);
    let tv = tabs.view();

    let (mut off, mut i, mut pass) = (0, 0, 0);
    let mut tot_stage = [0u64; 7];
    let mut tot_us = 0u64;
    let (mut peak_heap, mut peak_stack) = (0usize, 0usize);
    while let Some((s, raw_flash, want, used)) = fx::read_vec(&VECTORS[off..]) {
        off += used;
        let raw: Vec<u8> = raw_flash.to_vec(); // the capture as it would sit in RAM
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let t0 = us();
        let pp = fx::prepare(&s).expect("schedule");
        let t_prep = us() - t0;
        let mut ops = fx::Ops::default();
        ops.clock = Some(us);
        let paint = paint_stack();
        let t1 = us();
        ops.mark(0);
        ops.cyc = [0; 7];
        let got = fx::decode_known(&raw, &s, &pp, &tv, &mut ops);
        let dt = us() - t1;
        let st = stack_used(paint);
        let heap = PEAK.load(Relaxed) - base + raw.len(); // + the capture buffer itself
        let ok = got.as_deref() == Some(want);
        pass += ok as usize;
        tot_us += dt;
        for k in 0..7 {
            tot_stage[k] += ops.cyc[k];
        }
        peak_heap = peak_heap.max(heap);
        peak_stack = peak_stack.max(st);
        println!(
            "BENCH vec={i} nfft={} msc={} qm={} A={} raw={}B ok={} decode={}us prepare={}us iters={} heap_peak={}B stack={}B",
            s.nfft, s.msc, s.qm, s.a, raw.len(), ok, dt, t_prep, ops.turbo_iters, heap, st
        );
        let mut line = alloc::string::String::new();
        for k in 0..7 {
            use core::fmt::Write;
            let _ = write!(line, " {}={}us", fx::STAGES[k], ops.cyc[k]);
        }
        println!("BENCH   stages{line}");
        drop(pp);
        i += 1;
    }
    println!("BENCH done vectors={i} pass={pass} total_decode={}us mean={}us peak_heap={}B peak_stack={}B", tot_us, tot_us / i.max(1) as u64, peak_heap, peak_stack);
    let mut line = alloc::string::String::new();
    for k in 0..7 {
        use core::fmt::Write;
        let _ = write!(line, " {}={}us", fx::STAGES[k], tot_stage[k] / i.max(1) as u64);
    }
    println!("BENCH mean stages{line}");
    println!("BENCH_END");
    loop {}
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("BENCH PANIC {info}");
    loop {}
}
