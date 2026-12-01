//! Preferences › Network › Proxy at startup: the settings and the credential
//! store give the rule every connection of this process follows
//! (`aurora_proxy`), installed before the first one. Changes take effect at
//! the next start, as in the Legacy Viewer ("Proxy settings take effect after
//! you restart", LLFloaterPreferenceProxy::onClose); the window says so.

use std::sync::OnceLock;

use aurora_proxy::{ProxySettings, Rule, SocksAuth};

static INSTALLED: OnceLock<ProxySettings> = OnceLock::new();

/// Installs the rule of `settings`, once per process (the viewer, and the
/// crash helper before it sends a report).
pub fn install(settings: &ProxySettings) {
    // the credential store is read only when the settings ask for it
    let credentials = (settings.socks_enabled && settings.socks_auth == SocksAuth::UserPass)
        .then(crate::credentials::load_proxy)
        .flatten();
    if aurora_proxy::install(Rule::from_settings(settings, credentials)) {
        let _ = INSTALLED.set(settings.clone());
    }
}

/// Android has no integrated secure proxy credential store yet. Missing
/// authentication is deliberately passed to the rule, which blocks traffic.
#[cfg(target_os = "android")]
pub fn install_android() -> bool {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = LOCK.lock() else {
        return false;
    };
    // Unlike the general settings loader, an unreadable or malformed file
    // must not silently replace a saved proxy with direct networking.
    let settings = match std::fs::read(crate::settings::Settings::path()) {
        Ok(bytes) => {
            let Ok(serde_json::Value::Object(mut document)) = serde_json::from_slice(&bytes) else {
                return false;
            };
            match document.remove("proxy") {
                Some(value) => match serde_json::from_value::<ProxySettings>(value) {
                    Ok(settings) => settings,
                    Err(_) => return false,
                },
                None => ProxySettings::default(),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ProxySettings::default(),
        Err(_) => return false,
    };
    if let Some(installed) = INSTALLED.get() {
        return installed == &settings;
    }
    if !aurora_proxy::install(Rule::from_settings(&settings, None)) {
        return false;
    }
    INSTALLED.set(settings).is_ok()
}

/// Whether the settings differ from the ones this process runs with.
pub fn restart_needed(current: &ProxySettings) -> bool {
    INSTALLED.get().is_some_and(|installed| installed != current)
}
