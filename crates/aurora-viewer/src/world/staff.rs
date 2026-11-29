//! The staff Aurora marks: the Aurora team, with an aurora on their name
//! plate (`ui/nameplate/aurora.rs`), and Linden Lab's employees, with
//! twinkling stars and a running shine (`ui/nameplate/linden.rs`), on the
//! Second Life grids only (Agni and Aditi); each
//! with its tag next to their name in the lists, the chat and their
//! profile (`ui/staff.rs`). Only Aurora draws them: the team's list ships
//! with the viewer and nothing is sent to the grid. Aurora's own; the
//! Legacy Viewer only colours Linden names (`ui::colors::is_linden`).

use super::World;
use std::sync::{
    OnceLock, RwLock,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

/// The agent is on a Second Life grid (Agni or Aditi): the only grids
/// whose "Linden" last name is Linden Lab's. Set by the app with the grid
/// it logged in to (`set_second_life`); off until then.
static SECOND_LIFE: AtomicBool = AtomicBool::new(false);

/// The grid of the session is Second Life's (Agni or Aditi), or not.
pub fn set_second_life(on: bool) {
    SECOND_LIFE.store(on, Ordering::Relaxed);
}

/// The grid of this session, used together with the UUID to select a public
/// profile record. Empty record values mean Second Life.
#[derive(Clone, Default)]
struct SessionGrid {
    url: String,
    name: String,
}

fn session_grid() -> &'static RwLock<SessionGrid> {
    static GRID: OnceLock<RwLock<SessionGrid>> = OnceLock::new();
    GRID.get_or_init(|| {
        RwLock::new(SessionGrid {
            url: "secondlife.com".into(),
            name: "Second Life".into(),
        })
    })
}

pub fn set_grid(url: &str, name: &str) {
    if let Ok(mut grid) = session_grid().write() {
        grid.url = url.to_owned();
        grid.name = name.to_owned();
    }
}

fn normalized_grid_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let input = if value.contains("://") {
        value.to_owned()
    } else {
        format!("https://{value}")
    };
    let url = reqwest::Url::parse(&input).ok()?;
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    let port = url.port_or_known_default().unwrap_or(443);
    Some(format!("{host}:{port}"))
}

fn normalized_grid_name(value: &str) -> Option<String> {
    let folded: String = value
        .trim()
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if folded.is_empty() {
        return None;
    }
    Some(match folded.as_str() {
        "sl" | "agni" | "secondlife" => "secondlife".to_owned(),
        "aditi" | "secondlifebeta" => "secondlifebeta".to_owned(),
        _ => folded,
    })
}

/// Whether a public profile record names the grid `url` / `name`.
/// Empty record fields and `secondlife.com` / `secondlife` both name Second
/// Life, as do its beta names. Kept pure for the unit tests.
fn grid_matches_values(url: &str, name: &str, mark: &profile_marks::ProfileMark) -> bool {
    let session_url = normalized_grid_url(url);
    let session_name = normalized_grid_name(name);
    let record_url = normalized_grid_url(&mark.grid_url);
    let record_name = normalized_grid_name(&mark.grid_name);
    let is_sl = |u: Option<&String>, n: Option<&String>| {
        u.map(String::as_str) == Some("secondlife.com:443")
            || n.is_some_and(|name| matches!(name.as_str(), "secondlife" | "secondlifebeta"))
    };
    let record_sl = is_sl(record_url.as_ref(), record_name.as_ref()) || (record_url.is_none() && record_name.is_none());
    let session_sl = is_sl(session_url.as_ref(), session_name.as_ref()) || (session_url.is_none() && session_name.is_none());
    if record_sl != session_sl {
        return false;
    }
    if record_sl {
        return true;
    }
    if let (Some(record), Some(session)) = (record_url, session_url)
        && record != session
    {
        return false;
    }
    if let (Some(record), Some(session)) = (record_name, session_name)
        && record != session
    {
        return false;
    }
    true
}

/// A profile mark belongs to the connected grid.
pub fn grid_matches(mark: &profile_marks::ProfileMark) -> bool {
    let (url, name) = session_grid()
        .read()
        .ok()
        .map(|grid| (grid.url.clone(), grid.name.clone()))
        .unwrap_or_default();
    grid_matches_values(&url, &name, mark)
}

/// The team's avatar keys.
const TEAM: &[Uuid] = &[
    uuid::uuid!("348d7782-8438-4480-b482-608ca731b3a8"),
    uuid::uuid!("eb902302-0a1a-4f51-9ca6-7148822d9e95"),
    uuid::uuid!("322be05d-8851-4eaf-b4f2-a3347ebde023"),
    uuid::uuid!("2401c1a6-0dde-4daf-b60f-420473687744"),
    uuid::uuid!("d94d9882-b0bb-400b-9299-e51e021e921e"),
    uuid::uuid!("64043ec6-40a2-44f2-8b50-d88c82b00548"),
    uuid::uuid!("79e97f63-2410-43d0-aab2-92486a31b309"),
    uuid::uuid!("b62dc313-c65b-44dd-9553-5dc222143024"),
    uuid::uuid!("56d7b1aa-4153-4d71-971b-c908993f818b"),
    uuid::uuid!("9ef25c56-4c18-42c4-b660-791ad002cca4"),
    uuid::uuid!("14875901-87e0-4078-b5b7-199d155b1012"),
];

/// Whose staff a resident is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// The Aurora team.
    Aurora,
    /// An explicitly configured Tasia profile mark, never a simulator role.
    Tasia(Uuid),
    /// A Linden Lab employee: the last name "Linden" (LLMuteList::isLinden),
    /// on the Second Life grids only (OpenSim names are anyone's).
    Linden,
}

/// Whether `id` is a member of the Aurora team.
pub fn is_staff(id: &Uuid) -> bool {
    !id.is_nil() && (TEAM.contains(id) || crate::demo::staff::is_staff(id))
}

/// The mark of `id`, if any: the Aurora team by key; Linden Lab by the
/// legacy name of the cached avatar name (a display name can say anything).
pub fn mark(world: &World, id: &Uuid) -> Option<Mark> {
    if crate::tasia_public_config::profile_mark(id).is_some() {
        return Some(Mark::Tasia(*id));
    }
    if is_staff(id) {
        return Some(Mark::Aurora);
    }
    let names = &world.social.avatar_names;
    let linden = SECOND_LIFE.load(Ordering::Relaxed)
        && names
            .get(id)
            .is_some_and(|n| super::mutes::is_linden(&n.user_name_for_display(&names.options)));
    (linden || crate::demo::staff::is_linden(id)).then_some(Mark::Linden)
}

/// The mark of a resident whose legacy name is `legacy` (the name plates,
/// which already have it).
pub fn mark_named(id: &Uuid, legacy: &str) -> Option<Mark> {
    mark_on(SECOND_LIFE.load(Ordering::Relaxed), id, legacy)
}

/// `mark_named` on a grid that is Second Life's (`second_life`) or not.
fn mark_on(second_life: bool, id: &Uuid, legacy: &str) -> Option<Mark> {
    if crate::tasia_public_config::profile_mark(id).is_some() {
        Some(Mark::Tasia(*id))
    } else if is_staff(id) {
        Some(Mark::Aurora)
    } else if (second_life && super::mutes::is_linden(legacy)) || crate::demo::staff::is_linden(id) {
        Some(Mark::Linden)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_staff_by_default() {
        assert!(!is_staff(&Uuid::nil()));
        assert!(!is_staff(&Uuid::from_u128(1)));
        assert!(TEAM.iter().all(|id| !id.is_nil()));
    }

    #[test]
    fn the_team_is_marked_by_key() {
        assert!(TEAM.iter().all(is_staff));
        for (i, id) in TEAM.iter().enumerate() {
            assert!(!TEAM[i + 1..].contains(id), "{id} twice");
            // whatever their name says, on any grid
            assert_eq!(mark_on(true, id, "Someone Linden"), Some(Mark::Aurora));
            assert_eq!(mark_on(false, id, "Someone Linden"), Some(Mark::Aurora));
        }
    }

    #[test]
    fn lindens_are_marked_by_their_last_name_on_second_life_only() {
        let id = Uuid::from_u128(7);
        assert_eq!(mark_on(true, &id, "Philip Linden"), Some(Mark::Linden));
        assert_eq!(mark_on(true, &id, "philip.linden"), Some(Mark::Linden));
        assert_eq!(mark_on(true, &id, "Lindenberg Resident"), None);
        assert_eq!(mark_on(true, &id, "Nova Example"), None);
        // an OpenSim or other grid: anyone may be named "Linden"
        assert_eq!(mark_on(false, &id, "Philip Linden"), None);
        assert_eq!(mark_on(false, &id, "philip.linden"), None);
    }
}

/// Token-free profile metadata from a caller-supplied Tasia configuration.
///
/// Configuration is supplied by the explicit Tasia public-config loader.
/// The parser and snapshot replacement behavior are independently testable.
#[allow(dead_code)] // Snapshot refresh helpers are reserved for later periodic refresh.
pub mod profile_marks {
    use serde::Deserialize;
    use std::sync::Arc;
    use uuid::Uuid;

    pub const MAX_RECORDS: usize = 512;
    pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;

    #[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
    #[serde(default)]
    pub struct ProfileMark {
        pub uuid: String,
        pub display_name: String,
        pub username: String,
        /// Deliberately ignored: the public `page_name` is not an identity.
        pub page_name: String,
        pub account_type: String,
        pub custom_title: String,
        pub badge_name: String,
        pub badge_icon: String,
        pub profile_text: String,
        pub tooltip: String,
        pub tag_color: String,
        pub banner_url: String,
        /// The UUID identifies the record together with these two fields.
        /// Empty values mean Second Life, as does `secondlife.com`.
        pub grid_url: String,
        pub grid_name: String,
    }

    impl ProfileMark {
        /// Prefer the configured title, then the account type or badge name.
        pub fn label(&self) -> Option<&str> {
            [
                &self.custom_title,
                &self.account_type,
                &self.badge_name,
                &self.display_name,
                &self.username,
            ]
            .into_iter()
            .map(String::as_str)
            .find(|value| !value.is_empty())
        }

        pub fn id(&self) -> Option<Uuid> {
            Uuid::parse_str(&self.uuid).ok().filter(|id| !id.is_nil())
        }

        /// `badge_icon` is the operator's full URL; the common case is the
        /// named PNG published by the Tasia badge service.
        pub fn badge_url(&self) -> Option<String> {
            if !self.badge_icon.is_empty() {
                return Some(self.badge_icon.clone());
            }
            let name = self.badge_name.trim();
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.')
            {
                return None;
            }
            Some(format!("{BADGE_ICON_BASE}{name}.png"))
        }

        fn bounded(mut self) -> Self {
            fn clean(value: &mut String, max: usize) {
                *value = value
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(max)
                    .collect::<String>()
                    .trim()
                    .to_owned();
            }

            clean(&mut self.account_type, 100);
            clean(&mut self.display_name, 100);
            clean(&mut self.username, 100);
            clean(&mut self.custom_title, 100);
            clean(&mut self.profile_text, 300);
            clean(&mut self.tooltip, 300);
            clean(&mut self.badge_name, 80);
            clean(&mut self.grid_url, 256);
            clean(&mut self.grid_name, 100);
            self.badge_name
                .retain(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-' || character == '.');
            self.page_name.clear();
            self.tag_color = self.tag_color.trim().chars().take(16).collect();
            self.banner_url = https_url(&self.banner_url);
            self.badge_icon = https_url(&self.badge_icon);
            self
        }
    }

    const BADGE_ICON_BASE: &str = "https://api.tasiaviewer.work/viewer/profile/badge/";

    fn https_url(value: &str) -> String {
        let value = value.trim();
        if value.len() > 2048 || value.chars().any(char::is_control) {
            return String::new();
        }
        reqwest::Url::parse(value)
            .ok()
            .filter(|url| {
                url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.as_str().len() <= 2048
            })
            .map_or_else(String::new, |url| url.to_string())
    }

    #[derive(Debug)]
    pub enum ParseError {
        TooLarge,
        InvalidDocument(serde_json::Error),
    }

    impl std::fmt::Display for ParseError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::TooLarge => f.write_str("profile mark document exceeds size limit"),
                Self::InvalidDocument(error) => write!(f, "invalid profile mark document: {error}"),
            }
        }
    }

    impl std::error::Error for ParseError {}

    #[derive(Deserialize)]
    struct Document {
        users: Vec<serde_json::Value>,
    }

    /// A complete, bounded snapshot. No global state and no network I/O.
    #[derive(Debug, Clone, Default)]
    pub struct ProfileMarks {
        marks: Vec<Arc<ProfileMark>>,
    }

    /// The UUID alone is not a key: the operator may publish the same avatar
    /// on several grids, so the last valid record per UUID and grid wins.
    fn identity(mark: &ProfileMark) -> (Option<String>, Option<String>) {
        (
            super::normalized_grid_url(&mark.grid_url),
            super::normalized_grid_name(&mark.grid_name),
        )
    }

    impl ProfileMarks {
        /// Invalid or nil UUIDs and malformed individual rows are ignored.
        /// At most the first 512 rows are examined; the last valid duplicate
        /// wins, matching the legacy map publication behavior.
        pub fn from_json(bytes: &[u8]) -> Result<Self, ParseError> {
            if bytes.len() > MAX_DOCUMENT_BYTES {
                return Err(ParseError::TooLarge);
            }
            let document: Document = serde_json::from_slice(bytes).map_err(ParseError::InvalidDocument)?;
            let mut marks: Vec<Arc<ProfileMark>> = Vec::with_capacity(document.users.len().min(MAX_RECORDS));
            for value in document.users.into_iter().take(MAX_RECORDS) {
                let Ok(mark) = serde_json::from_value::<ProfileMark>(value) else {
                    continue;
                };
                let Some(id) = mark.id() else { continue };
                let mark = Arc::new(mark.bounded());
                let key = (Some(id), identity(&mark));
                if let Some(existing) = marks.iter_mut().find(|current| (current.id(), identity(current.as_ref())) == key) {
                    *existing = mark;
                } else {
                    marks.push(mark);
                }
            }
            Ok(Self { marks })
        }

        pub fn get(&self, id: &Uuid) -> Option<&ProfileMark> {
            self.marks.iter().rev().find(|mark| mark.id() == Some(*id)).map(Arc::as_ref)
        }

        /// The record whose grid fields name the connected session. A shared
        /// copy can leave the configuration lock while a window lays out.
        pub fn get_arc(&self, id: &Uuid) -> Option<Arc<ProfileMark>> {
            self.marks
                .iter()
                .rev()
                .find(|mark| mark.id() == Some(*id) && super::grid_matches(mark))
                .cloned()
        }

        pub fn len(&self) -> usize {
            self.marks.len()
        }

        pub fn is_empty(&self) -> bool {
            self.marks.is_empty()
        }

        /// Failed refreshes leave the last good snapshot intact. An explicit
        /// successful empty users list clears it.
        pub fn replace_from_json(&mut self, bytes: &[u8]) -> Result<(), ParseError> {
            let next = Self::from_json(bytes)?;
            *self = next;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        fn parse(value: serde_json::Value) -> ProfileMarks {
            ProfileMarks::from_json(&serde_json::to_vec(&value).unwrap()).unwrap()
        }

        #[test]
        fn profile_mark_preserves_account_title_badge_and_banner() {
            let id = Uuid::from_u128(1);
            let marks = parse(json!({"users": [{
                "uuid": id.to_string(),
                "display_name": "Example Resident",
                "username": "example.resident",
                "account_type": "I-Grid",
                "custom_title": "Builder",
                "badge_name": "Member",
                "badge_icon": "https://example.invalid/badge.png",
                "profile_text": "Hello",
                "tag_color": "#ff00ff",
                "banner_url": "https://example.invalid/banner.png"
            }]}));
            let mark = marks.get(&id).unwrap();
            assert_eq!(mark.display_name, "Example Resident");
            assert_eq!(mark.username, "example.resident");
            assert_eq!(mark.account_type, "I-Grid");
            assert_eq!(mark.custom_title, "Builder");
            assert_eq!(mark.badge_name, "Member");
            assert_eq!(mark.badge_icon, "https://example.invalid/badge.png");
            assert_eq!(mark.profile_text, "Hello");
            assert_eq!(mark.tag_color, "#ff00ff");
            assert_eq!(mark.banner_url, "https://example.invalid/banner.png");
        }

        #[test]
        fn profile_mark_keeps_tooltip_badge_url_and_ignores_page_name() {
            let id = Uuid::from_u128(11);
            let marks = parse(json!({"users": [{
                "uuid": id.to_string(),
                "tooltip": "Verified resident",
                "profile_text": "Hello",
                "badge_name": "Member",
                "page_name": "not-an-identity"
            }]}));
            let mark = marks.get(&id).unwrap();
            assert_eq!(mark.tooltip, "Verified resident");
            assert!(mark.page_name.is_empty());
            assert_eq!(
                mark.badge_url().as_deref(),
                Some("https://api.tasiaviewer.work/viewer/profile/badge/Member.png")
            );
        }

        #[test]
        fn grid_identity_selects_the_record_for_the_session() {
            let id = Uuid::from_u128(12);
            let marks = parse(json!({"users": [
                {"uuid": id.to_string(), "custom_title": "Second Life", "grid_url": "https://secondlife.com", "grid_name": "Second Life"},
                {"uuid": id.to_string(), "custom_title": "Example", "grid_url": "https://grid.example:8002", "grid_name": "Example Grid"}
            ]}));
            assert_eq!(marks.len(), 2);
            assert_eq!(marks.get_arc(&id).unwrap().custom_title, "Second Life");
        }

        #[test]
        fn grid_matching_treats_second_life_aliases_as_one_grid() {
            let mark = |url: &str, name: &str| ProfileMark {
                grid_url: url.into(),
                grid_name: name.into(),
                ..ProfileMark::default()
            };
            let matches = |session_url, session_name, record| crate::world::staff::grid_matches_values(session_url, session_name, record);
            let empty = mark("", "");
            let alias = mark("secondlife.com", "SL");
            let wrong = mark("secondlife.com", "Second Life");
            let example = mark("https://grid.example:8002", "Example Grid");
            assert!(matches("https://secondlife.com", "Second Life", &empty));
            assert!(matches("https://secondlife.com", "Second Life", &alias));
            assert!(!matches("https://grid.example:8002", "Example Grid", &wrong));
            assert!(matches("https://grid.example:8002", "Example Grid", &example));
        }

        #[test]
        fn invalid_rows_are_ignored_and_last_valid_duplicate_wins() {
            let id = Uuid::from_u128(2);
            let marks = parse(json!({"users": [
                {"uuid": "not-a-uuid"},
                {"uuid": Uuid::nil().to_string()},
                {"uuid": id.to_string(), "custom_title": "First"},
                {"uuid": id.to_string(), "custom_title": 42},
                {"uuid": id.to_string(), "custom_title": "Last"},
                null
            ]}));
            assert_eq!(marks.len(), 1);
            assert_eq!(marks.get(&id).unwrap().custom_title, "Last");
            assert!(marks.get(&Uuid::nil()).is_none());
        }

        #[test]
        fn text_is_bounded_by_characters_and_unsafe_image_urls_are_rejected() {
            let id = Uuid::from_u128(3);
            let marks = parse(json!({"users": [{
                "uuid": id.to_string(),
                "account_type": " I-\nGrid\u{0000} ",
                "display_name": "é".repeat(150),
                "profile_text": "x".repeat(400),
                "tag_color": "#ff00ff\n",
                "banner_url": "http://example.invalid/banner.png",
                "badge_icon": "https://user:pass@example.invalid/badge.png"
            }]}));
            let mark = marks.get(&id).unwrap();
            assert_eq!(mark.account_type, "I-Grid");
            assert_eq!(mark.display_name.chars().count(), 100);
            assert_eq!(mark.profile_text.len(), 300);
            assert_eq!(mark.tag_color, "#ff00ff");
            assert!(mark.banner_url.is_empty());
            assert!(mark.badge_icon.is_empty());
        }

        #[test]
        fn profile_marks_enforce_document_and_record_limits() {
            let users: Vec<_> = (1..=MAX_RECORDS + 1)
                .map(|i| json!({"uuid": Uuid::from_u128(i as u128).to_string()}))
                .collect();
            let marks = parse(json!({"users": users}));
            assert_eq!(marks.len(), MAX_RECORDS);
            assert!(marks.get(&Uuid::from_u128((MAX_RECORDS + 1) as u128)).is_none());
            assert!(matches!(
                ProfileMarks::from_json(&vec![b' '; MAX_DOCUMENT_BYTES + 1]),
                Err(ParseError::TooLarge)
            ));
        }

        #[test]
        fn invalid_refresh_keeps_last_good_and_empty_refresh_clears() {
            let id = Uuid::from_u128(4);
            let mut marks = parse(json!({"users": [{"uuid": id.to_string()}]}));
            assert!(marks.replace_from_json(b"not json").is_err());
            assert!(marks.replace_from_json(b"{}").is_err());
            assert!(marks.get(&id).is_some());
            marks.replace_from_json(br#"{"users":[]}"#).unwrap();
            assert!(marks.is_empty());
        }
    }
}
