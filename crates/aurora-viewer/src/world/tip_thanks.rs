//! Optional object-chat tip acknowledgements, matching the Legacy Viewer
//! `TasiaTipThank*` behavior from `llviewermessage.cpp`.

use aurora_net::{ChatMessage, ChatSourceType, ChatType, NetEvent};
use regex::Regex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const THROTTLE: Duration = Duration::from_secs(10);

fn tip_regex() -> &'static Regex {
    static TIP_REGEX: OnceLock<Regex> = OnceLock::new();
    TIP_REGEX.get_or_init(|| Regex::new(r"(?i)^(.+?)\s+tipped(?:\s+you)?\s+L\$\s*(\d+)").expect("the built-in tip regex is valid"))
}

/// A matched tipper and the amount, ready for the acknowledgement template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tip {
    pub name: String,
    pub amount: String,
}

/// Extract a tip notice only from ordinary object chat; typing state packets
/// and every resident/IM message are ignored.
pub fn parse(event: &NetEvent) -> Option<Tip> {
    let NetEvent::Chat(ChatMessage {
        source_type: ChatSourceType::Object,
        chat_type,
        message,
        ..
    }) = event
    else {
        return None;
    };
    if matches!(chat_type, ChatType::StartTyping | ChatType::StopTyping) {
        return None;
    }
    let captures = tip_regex().captures(message)?;
    let trimmed = captures.get(1)?.as_str().trim();
    let name = trimmed.strip_suffix(" Resident").unwrap_or(trimmed);
    let amount = captures.get(2)?.as_str();
    if name.is_empty() {
        return None;
    }
    Some(Tip {
        name: name.to_owned(),
        amount: amount.to_owned(),
    })
}

/// Enforces the Legacy Viewer limit of one automatic acknowledgement per ten
/// seconds. Kept per viewer session rather than in the parser for testability.
#[derive(Debug, Default)]
pub struct Throttle {
    last_sent: Option<Instant>,
}

impl Throttle {
    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last_sent.is_some_and(|last| now.duration_since(last) <= THROTTLE) {
            return false;
        }
        self.last_sent = Some(now);
        true
    }
}

pub fn format_message(template: &str, tip: &Tip, default_template: &str) -> String {
    let template = if template.is_empty() { default_template } else { template };
    template.replace("{NAME}", &tip.name).replace("{AMOUNT}", &tip.amount)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn object_chat(message: &str) -> NetEvent {
        NetEvent::Chat(ChatMessage {
            from_name: "Tip jar".into(),
            source_id: Uuid::from_u128(1),
            owner_id: Uuid::from_u128(2),
            source_type: ChatSourceType::Object,
            chat_type: ChatType::Normal,
            region: None,
            position: glam::Vec3::ZERO,
            message: message.into(),
        })
    }

    #[test]
    fn parses_legacy_tip_messages_case_insensitively() {
        assert_eq!(
            parse(&object_chat("Alex Resident tipped you L$ 125 at the club")),
            Some(Tip {
                name: "Alex".into(),
                amount: "125".into()
            })
        );
        assert_eq!(
            parse(&object_chat("Alex Resident TIPPED L$5")),
            Some(Tip {
                name: "Alex".into(),
                amount: "5".into()
            })
        );
    }

    #[test]
    fn ignores_non_tip_resident_im_and_typing_events() {
        assert_eq!(parse(&object_chat("Alex paid L$5")), None);
        let NetEvent::Chat(mut resident) = object_chat("Alex Resident tipped you L$5") else {
            unreachable!()
        };
        resident.source_type = ChatSourceType::Agent;
        assert_eq!(parse(&NetEvent::Chat(resident.clone())), None);
        resident.source_type = ChatSourceType::Object;
        resident.chat_type = ChatType::StartTyping;
        assert_eq!(parse(&NetEvent::Chat(resident)), None);
    }

    #[test]
    fn substitutes_name_and_amount_and_uses_default_for_empty_template() {
        let tip = Tip {
            name: "Alex Resident".into(),
            amount: "5".into(),
        };
        assert_eq!(
            format_message("Thanks {NAME}: L${AMOUNT}", &tip, "Default {NAME}"),
            "Thanks Alex Resident: L$5"
        );
        assert_eq!(format_message("", &tip, "Thanks {NAME}"), "Thanks Alex Resident");
    }

    #[test]
    fn throttle_allows_first_tip_then_one_per_ten_seconds() {
        let mut throttle = Throttle::default();
        let start = Instant::now();
        assert!(throttle.allow(start));
        assert!(!throttle.allow(start + Duration::from_secs(10)));
        assert!(throttle.allow(start + Duration::from_millis(10_001)));
    }
}
