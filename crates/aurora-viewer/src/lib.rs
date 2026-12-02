//! Native Android library entry point. Desktop builds use the binary instead.

#![cfg(target_os = "android")]

include!("viewer.rs");

mod android_startup;

/// Called by android-activity on the NativeActivity thread.
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    let Some(data_dir) = app.internal_data_path() else {
        return;
    };
    if !accept_android_data_dir(&ANDROID_DATA_DIR, data_dir) {
        return;
    }
    android_startup::begin();
    aurora_i18n::select("en", None);
    static LOGGING: std::sync::Once = std::sync::Once::new();
    LOGGING.call_once(logging::init);
    // Install before run_viewer starts any background network clients.
    // A changed process-wide rule requires a process restart, not an activity
    // recreation that could silently keep an older, less private rule.
    if !proxy::install_android() {
        log::error!("Android proxy settings changed or could not be installed; restart the process");
        return;
    }
    if let Err(error) = run_viewer(app) {
        log::error!("Android viewer startup / event loop error: {error:#}");
    }
    logging::drain(logging::DRAIN_WAIT);
}
