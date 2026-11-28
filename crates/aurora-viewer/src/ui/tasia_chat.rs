//! Tasia Chat in a clean, in-viewer browser session.

use crate::theme::Palette;
use crate::ui::web_view::WebView;
use crate::ui::widgets::Floater;
use aurora_media::{BrowserSettings, MediaPlugin, PluginPaths};
use egui::{Pos2, Vec2};

pub const WINDOW: &str = "tasia_chat";
const URL: &str = "https://chat.tasiaviewer.work/";

#[derive(Default)]
pub struct TasiaChat {
    open: bool,
    view: WebView,
    /// Initial handoff URL for the current avatar, not the page's navigation history.
    identity_url: String,
}

impl TasiaChat {
    pub fn open(&mut self, url: &str) {
        if self.open {
            // A reconnect or changed display name must not leave an old avatar
            // handoff in the already-open browser. Keep the current page when
            // the handoff is unchanged so unsent chat text is not lost.
            if self.identity_url != url {
                self.view.navigate_again(url);
                self.identity_url = url.to_owned();
            }
            return;
        }
        self.open = true;
        self.identity_url = url.to_owned();
        self.view = WebView::private(crate::settings::cache_dir().join(crate::media::private_profile::ROOT));
        self.view.navigate_again(url);
    }

    pub fn show(&mut self, ctx: &egui::Context, p: &Palette, paths: Option<&PluginPaths>, browser: &BrowserSettings) {
        if !self.open {
            return;
        }

        let mut open = true;
        Floater::new(
            WINDOW,
            aurora_i18n::tr!("tasia-chat-title"),
            Pos2::new(140.0, 100.0),
            Vec2::new(900.0, 680.0),
        )
        .show(ctx, p, &mut open, |ui| {
            let size = ui.available_size();
            self.view.show(ui, p, paths, browser, None, size);
        });
        self.open = open;
        if !open {
            self.view.close();
        }
    }

    pub fn focused_web(&mut self) -> Option<&mut MediaPlugin> {
        if self.open && self.view.focused {
            self.view.plugin_mut()
        } else {
            None
        }
    }

    pub fn web_has_focus(&self) -> bool {
        self.open && self.view.focused
    }
}

/// Read the avatar's canonical, session-bound names, never the saved login
/// field or UI-formatted/aliased name. GetDisplayNames may arrive after login,
/// so fall back to the simulator's login reply until it does.
pub fn session_names(canonical: Option<(&str, &str)>, first_name: &str, last_name: &str) -> (String, String) {
    let fallback = crate::world::social::format_name(first_name.trim(), last_name.trim());
    let username = canonical
        .map(|name| name.0.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(&fallback)
        .to_owned();
    let display = canonical
        .map(|name| name.1.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(&fallback)
        .to_owned();
    (username, display)
}

/// Build the owner-confirmed Chat handoff query. `Url` encodes every value so
/// names containing spaces, plus signs or non-ASCII text remain unambiguous.
pub fn identity_url(agent: uuid::Uuid, username: &str, display: &str, grid: &str) -> String {
    // URL is a fixed, source-controlled HTTPS constant.
    let mut url = reqwest::Url::parse(URL).expect("static Tasia Chat URL is valid");
    url.query_pairs_mut()
        .append_pair("uuid", &agent.to_string())
        .append_pair("username", username)
        .append_pair("display", if display.is_empty() { username } else { display })
        .append_pair("hud", "1")
        .append_pair("grid", grid);
    url.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_names_prefer_live_account_identity_not_saved_login_or_aliases() {
        assert_eq!(
            session_names(Some(("jane.doe", "Jane + 雪")), "Old", "Account"),
            ("jane.doe".to_owned(), "Jane + 雪".to_owned())
        );
        assert_eq!(
            session_names(Some(("  ", "")), "Jane", "Resident"),
            ("Jane".to_owned(), "Jane".to_owned())
        );
        assert_eq!(
            session_names(None, "John", "Smith"),
            ("John Smith".to_owned(), "John Smith".to_owned())
        );
    }

    #[test]
    fn reopening_a_chat_with_a_new_identity_updates_the_handoff_url() {
        let mut chat = TasiaChat::default();
        chat.open("https://chat.tasiaviewer.work/?uuid=old");
        assert_eq!(chat.identity_url, "https://chat.tasiaviewer.work/?uuid=old");
        chat.open("https://chat.tasiaviewer.work/?uuid=new");
        assert_eq!(chat.identity_url, "https://chat.tasiaviewer.work/?uuid=new");
    }

    #[test]
    fn identity_url_encodes_identity_and_uses_username_as_display_fallback() {
        let agent = uuid::Uuid::from_u128(0x1234);
        let url = reqwest::Url::parse(&identity_url(agent, "Jane Doe", "Jane + 雪", "opensim-grid")).expect("chat URL");
        let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params.get("uuid"), Some(&agent.to_string()));
        assert_eq!(params.get("username").map(String::as_str), Some("Jane Doe"));
        assert_eq!(params.get("display").map(String::as_str), Some("Jane + 雪"));
        assert_eq!(params.get("hud").map(String::as_str), Some("1"));
        assert_eq!(params.get("grid").map(String::as_str), Some("opensim-grid"));
        assert!(!params.contains_key("password"));

        let fallback = reqwest::Url::parse(&identity_url(agent, "Jane", "", "agni")).expect("chat URL");
        assert!(fallback.query_pairs().any(|(key, value)| key == "display" && value == "Jane"));
    }
}
