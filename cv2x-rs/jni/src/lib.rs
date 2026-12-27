//! JNI entry points for the Android app: `dev.local.v2xcapture.RustDecoder.decode` and `decodeCs16`.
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

fn resolve_tb(attempt: Result<Vec<u8>, cv2x::phy::SoftCopy>) -> Option<Vec<u8>> {
    match attempt {
        Ok(tb) => Some(tb),
        Err(c) => {
            let pair = HARQ.lock().ok()?.get_or_insert_with(Default::default).pair(c);
            let (a, b) = pair?;
            cv2x::combine(&a, &b)
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn messages_to_jstring(env: JNIEnv, msgs: Option<Vec<(cv2x::Message, Vec<u8>, &'static str)>>) -> jstring {
    let Some(msgs) = msgs else { return std::ptr::null_mut() };
    let items: Vec<String> = msgs
        .iter()
        .map(|(m, uper, radio)| {
            let s = m.to_json();
            if let Some(body) = s.strip_suffix('}') {
                if uper.is_empty() {
                    format!("{body},\"radio\":\"{radio}\"}}")
                } else {
                    format!("{body},\"radio\":\"{radio}\",\"uper\":\"{}\"}}", hex_lower(uper))
                }
            } else {
                s
            }
        })
        .collect();
    let json = format!("[{}]", items.join(","));
    env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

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
        let attempt = DECODER.with(|d| d.borrow_mut().decode_tb_attempt(&bytes, sample_rate as u32, foff_hz, uptime_us, gapfree != 0))?;
        let tb = resolve_tb(attempt)?;
        let decoded = RLC.lock().ok()?.get_or_insert_with(Default::default).feed_with_uper(&tb, uptime_us, year);
        let tagged = decoded.unwrap_or_default().into_iter().map(|(m, u)| (m, u, "CV2X")).collect();
        Some(tagged)
    }))
    .unwrap_or(None);
    messages_to_jstring(env, msgs)
}

/// One `cs16` IQ burst -> null when zero messages decode, else a JSON array of `{"map":…}` / `{"spat":…}` objects.
/// At 40 MS/s (centered at 5915 MHz), decodes both Ch 183 C-V2X (5905–5925 MHz) and Ch 180 802.11p DSRC (5895–5905 MHz).
#[no_mangle]
pub extern "system" fn Java_dev_local_v2xcapture_RustDecoder_decodeCs16(
    env: JNIEnv,
    _class: JClass,
    cs16: JByteArray,
    sample_rate: jint,
    year: jint,
    uptime_us: jlong,
) -> jstring {
    let Ok(bytes) = env.convert_byte_array(&cs16) else { return std::ptr::null_mut() };
    let msgs = catch_unwind(AssertUnwindSafe(|| {
        let mut decoded_any = false;
        let mut out: Vec<(cv2x::Message, Vec<u8>, &'static str)> = Vec::new();
        if cv2x::screener::passes_live_cp_prescreen(&bytes, sample_rate as u32) {
            let attempts = DECODER.with(|d| d.borrow_mut().decode_all_cs16_attempts(&bytes, sample_rate as u32, uptime_us));
            for attempt in attempts {
                if let Some(tb) = resolve_tb(attempt) {
                    decoded_any = true;
                    let mut rlc = RLC.lock().ok()?;
                    if let Ok(decoded) = rlc.get_or_insert_with(Default::default).feed_with_uper(&tb, uptime_us, year) {
                        out.extend(decoded.into_iter().map(|(m, u)| (m, u, "CV2X")));
                    }
                }
            }
        }
        if sample_rate == 40_000_000 {
            let dsrc_msgs = cv2x::dsrc::decode_ch180_cs16_with_uper(&bytes, year);
            if !dsrc_msgs.is_empty() {
                decoded_any = true;
                out.extend(dsrc_msgs.into_iter().map(|(m, u)| (m, u, "DSRC")));
            }
        }
        decoded_any.then_some(out)
    }))
    .unwrap_or(None);
    messages_to_jstring(env, msgs)
}
