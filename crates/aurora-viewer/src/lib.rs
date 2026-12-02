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
    if let Err(error) = init_android_tls(&app) {
        log::error!("Android TLS initialization failed: {error}");
        return;
    }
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

fn init_android_tls(app: &winit::platform::android::activity::AndroidApp) -> jni::errors::Result<()> {
    use jni::{objects::JObject, refs::Global};

    // SAFETY: android-activity supplies the process JVM, valid for the process lifetime.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread_for_scope(|env| {
        let raw_activity = app.activity_as_ptr() as jni::sys::jobject;
        // SAFETY: android-activity owns this global reference for the lifetime of app.
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw_activity)? };
        let context = env
            .call_method(
                &activity,
                jni::jni_str!("getApplicationContext"),
                jni::jni_sig!("()Landroid/content/Context;"),
                &[],
            )?
            .l()?;
        rustls_platform_verifier::android::init_with_env(env, context)
    })
}
