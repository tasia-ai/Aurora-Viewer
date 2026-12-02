//! Private, bounded startup marker. It contains only a fixed stage, never an
//! error message or user data. The Java launcher reports an incomplete start
//! on the next launch, including after an abort that Rust cannot catch.
use std::sync::atomic::{AtomicBool, Ordering};

static STARTING: AtomicBool = AtomicBool::new(false);
const MARKER: &str = "startup-status";

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(priority: i32, tag: *const std::ffi::c_char, text: *const std::ffi::c_char) -> i32;
}

fn logcat(message: &'static std::ffi::CStr) {
    // SAFETY: both pointers are valid NUL-terminated static strings for the
    // duration of the call; no user or network content enters logcat here.
    unsafe { __android_log_write(4, c"TasiaStartup".as_ptr(), message.as_ptr()) };
}

fn write(stage: &str) {
    if let Some(dir) = crate::ANDROID_DATA_DIR.get()
        && let Err(error) = std::fs::write(dir.join(MARKER), stage)
    {
        log::warn!("Android startup marker could not be written: {error}");
    }
}

pub fn begin() {
    STARTING.store(true, Ordering::Release);
    write("starting");
    logcat(c"native entry");
    log::info!("Android startup: native entry");
}

pub fn renderer() {
    write("renderer");
    logcat(c"creating renderer");
    log::info!("Android startup: creating renderer");
}

pub fn renderer_failed() {
    write("renderer-failed");
    logcat(c"renderer failed; details in private viewer log");
    log::error!("Android startup: renderer failed; see private viewer log");
}

pub fn panic() {
    if STARTING.load(Ordering::Acquire) {
        write("panic");
        logcat(c"panic during startup; details in private viewer log");
    }
}

pub fn ready() {
    STARTING.store(false, Ordering::Release);
    if let Some(dir) = crate::ANDROID_DATA_DIR.get() {
        match std::fs::remove_file(dir.join(MARKER)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("Android startup marker could not be removed: {error}"),
        }
    }
    logcat(c"first frame presented");
    log::info!("Android startup: first frame presented");
}
