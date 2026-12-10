//! JNI entry point for the Android app: `dev.local.v2xcapture.RustDecoder.decode`.
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;

thread_local! {
    // one decoder (tables, scratch buffers) per decode thread
    static DECODER: RefCell<cv2x::Decoder> = RefCell::new(cv2x::Decoder::new());
}

// Failed transmissions waiting for their other copy; shared because the two copies (3-15 ms apart) can land on
// different decode threads. Locked only to pair, never while decoding.
static HARQ: Mutex<Option<cv2x::HarqCache>> = Mutex::new(None);
// Stateful RLC UM 5-bit SN segment buffer for messages split across consecutive subframes.
static RLC: Mutex<Option<cv2x::l2::RlcReassembler>> = Mutex::new(None);

/// One ITSQ capture's samples -> null when no transport block decodes, else a JSON array (possibly
/// empty: a block that isn't SPaT/MAP) of `{"map":…}` / `{"spat":…}` objects. `uptime_us`: the ITSQ header's capture
/// time, for combining a transmission that fails alone with its retransmission. `gapfree`: an ESPsoup V2XC window.
#[no_mangle]
pub extern "system" fn Java_dev_local_v2xcapture_RustDecoder_decode(
    env: JNIEnv,
    _class: JClass,
    iq: JByteArray,
    sample_rate: jint,
    foff_hz: jint,
    year: jint,
    uptime_us: jlong,
    gapfree: jboolean,
) -> jstring {
    let Ok(bytes) = env.convert_byte_array(&iq) else { return std::ptr::null_mut() };
    let msgs = catch_unwind(AssertUnwindSafe(|| {
        let tb = match DECODER.with(|d| d.borrow_mut().decode_tb_attempt(&bytes, sample_rate as u32, foff_hz, uptime_us, gapfree != 0))? {
            Ok(tb) => tb,
            Err(c) => {
                let pair = HARQ.lock().ok()?.get_or_insert_with(Default::default).pair(c);
                let (a, b) = pair?;
                cv2x::combine(&a, &b)?
            }
        };
        let decoded = RLC.lock().ok()?.get_or_insert_with(Default::default).feed(&tb, uptime_us, year);
        Some(decoded.unwrap_or_default())
    }))
    .unwrap_or(None);
    let Some(msgs) = msgs else { return std::ptr::null_mut() };
    let json = format!("[{}]", msgs.iter().map(|m| m.to_json()).collect::<Vec<_>>().join(","));
    env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
