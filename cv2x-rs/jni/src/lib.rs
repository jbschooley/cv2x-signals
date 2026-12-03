//! JNI entry point for the Android app: `dev.local.v2xcapture.RustDecoder.decode`.
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JByteArray, JClass};
use jni::sys::{jint, jstring};
use jni::JNIEnv;

thread_local! {
    // one decoder (tables, scratch buffers) per decode thread
    static DECODER: RefCell<cv2x::Decoder> = RefCell::new(cv2x::Decoder::new());
}

/// One ITSQ capture's samples -> null when no transport block decodes, else a JSON array (possibly
/// empty: a block that isn't SPaT/MAP) of `{"map":…}` / `{"spat":…}` objects.
#[no_mangle]
pub extern "system" fn Java_dev_local_v2xcapture_RustDecoder_decode(
    env: JNIEnv,
    _class: JClass,
    iq: JByteArray,
    sample_rate: jint,
    foff_hz: jint,
    year: jint,
) -> jstring {
    let Ok(bytes) = env.convert_byte_array(&iq) else { return std::ptr::null_mut() };
    let msgs = catch_unwind(AssertUnwindSafe(|| {
        DECODER.with(|d| {
            let mut d = d.borrow_mut();
            d.decode_tb(&bytes, sample_rate as u32, foff_hz)
                .map(|tb| cv2x::l2::decode(&tb, year).unwrap_or_default())
        })
    }))
    .unwrap_or(None);
    let Some(msgs) = msgs else { return std::ptr::null_mut() };
    let json = format!("[{}]", msgs.iter().map(|m| m.to_json()).collect::<Vec<_>>().join(","));
    env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
