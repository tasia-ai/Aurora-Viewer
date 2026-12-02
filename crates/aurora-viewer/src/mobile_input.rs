//! Platform-independent foundations for mobile touch input.
//!
//! The gesture thresholds and viewport size classes follow the Android
//! migration reference in `tasia-rust/android_extract` (GPL-3.0).
//! The platform adapter assigns each complete gesture to the UI or world.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const TAP_SLOP: f32 = 18.0;
const HOLD_TIME: Duration = Duration::from_millis(500);

/// Raise egui's default interactive height for touch; custom-sized widgets
/// still need their own mobile layouts and hit targets.
pub(crate) fn apply_touch_spacing(style: &mut egui::Style) {
    style.spacing.interact_size.y = style.spacing.interact_size.y.max(48.0);
    style.spacing.item_spacing.y = style.spacing.item_spacing.y.max(8.0);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SizeClass {
    CompactPortrait,
    CompactLandscape,
    Medium,
    Expanded,
}

impl SizeClass {
    pub(crate) fn for_viewport(width: f32, height: f32) -> Self {
        if width > height && height < 500.0 {
            Self::CompactLandscape
        } else if width < 600.0 {
            Self::CompactPortrait
        } else if width < 840.0 {
            Self::Medium
        } else {
            Self::Expanded
        }
    }
}

/// Insets are logical points measured from the unmodified viewport edges.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Insets {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

/// Clip system bars and keyboard to a finite, non-inverted viewport.
/// The keyboard and bottom system bar overlap rather than stack.
pub(crate) fn usable_rect(screen: egui::Rect, insets: Insets, keyboard: f32) -> egui::Rect {
    fn inset(value: f32) -> f32 {
        if value.is_finite() { value.max(0.0) } else { 0.0 }
    }
    let left = (screen.left() + inset(insets.left)).min(screen.right());
    let top = (screen.top() + inset(insets.top)).min(screen.bottom());
    let right = (screen.right() - inset(insets.right)).max(left);
    let bottom = (screen.bottom() - inset(insets.bottom).max(inset(keyboard))).max(top);
    egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom))
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Gesture {
    pub(crate) orbit: [f32; 2],
    pub(crate) pan: [f32; 2],
    /// Change in distance between the two fingers, in logical points.
    pub(crate) pinch: f32,
    pub(crate) tap: Option<[f32; 2]>,
    pub(crate) hold: Option<[f32; 2]>,
}

#[derive(Clone, Copy)]
struct Finger {
    start: [f32; 2],
    pos: [f32; 2],
    started: Instant,
    eligible: bool,
}

/// Each instance tracks touches belonging to one owner (UI or world).
#[derive(Default)]
pub(crate) struct TouchTracker {
    fingers: BTreeMap<u64, Finger>,
}

/// Keep all fingers in a sequence with the owner chosen on the first press.
/// A world gesture interrupted by a press on UI is cancelled, not transferred
/// halfway through to either surface.
#[derive(Default)]
pub(crate) struct TouchRouter {
    fingers: std::collections::BTreeSet<u64>,
    owner: Option<Owner>,
    tracker: TouchTracker,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Ui,
    World,
    Cancelled,
}

impl TouchRouter {
    pub(crate) fn start(&mut self, id: u64, pos: [f32; 2], over_ui: bool, now: Instant) -> bool {
        if self.fingers.contains(&id) || !valid(pos) {
            self.owner = Some(Owner::Cancelled);
            self.tracker.clear();
            self.fingers.insert(id);
            return true;
        }
        if self.fingers.is_empty() {
            self.owner = Some(if over_ui { Owner::Ui } else { Owner::World });
        } else if over_ui && self.owner == Some(Owner::World) {
            self.owner = Some(Owner::Cancelled);
            self.tracker.clear();
        }
        self.fingers.insert(id);
        if self.owner == Some(Owner::World) {
            self.tracker.start(id, pos, now);
        }
        self.owner != Some(Owner::Ui)
    }

    pub(crate) fn move_to(&mut self, id: u64, pos: [f32; 2]) -> (bool, Gesture) {
        if !self.fingers.contains(&id) || !valid(pos) {
            self.cancel_sequence();
            return (true, Gesture::default());
        }
        let world = self.owner != Some(Owner::Ui);
        let action = if self.owner == Some(Owner::World) {
            self.tracker.move_to(id, pos)
        } else {
            Gesture::default()
        };
        (world, action)
    }

    pub(crate) fn end(&mut self, id: u64, pos: [f32; 2], now: Instant, cancelled: bool) -> (bool, Gesture) {
        if !self.fingers.contains(&id) {
            self.cancel_sequence();
            return (true, Gesture::default());
        }
        if (cancelled || !valid(pos)) && self.owner != Some(Owner::Ui) {
            self.cancel_sequence();
        }
        let world = self.owner != Some(Owner::Ui);
        let action = if self.owner == Some(Owner::World) && !cancelled {
            self.tracker.end(id, pos, now)
        } else {
            self.tracker.cancel(id);
            Gesture::default()
        };
        self.fingers.remove(&id);
        if self.fingers.is_empty() {
            self.owner = None;
            self.tracker.clear();
        }
        (world, action)
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Gesture {
        self.tracker.poll(now)
    }

    pub(crate) fn cancel_sequence(&mut self) {
        if !self.fingers.is_empty() {
            self.owner = Some(Owner::Cancelled);
            self.tracker.clear();
        }
    }

    pub(crate) fn cancel_world_over_ui(&mut self, over_ui: bool) {
        if over_ui && self.owner == Some(Owner::World) {
            self.cancel_sequence();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.fingers.clear();
        self.owner = None;
        self.tracker.clear();
    }
}

impl TouchTracker {
    pub(crate) fn start(&mut self, id: u64, pos: [f32; 2], now: Instant) {
        if !valid(pos) {
            return;
        }
        // A second finger invalidates all taps and holds for this gesture,
        // including the finger that remains when the other is lifted.
        let single = self.fingers.is_empty();
        if !single {
            for finger in self.fingers.values_mut() {
                finger.eligible = false;
            }
        }
        self.fingers.insert(
            id,
            Finger {
                start: pos,
                pos,
                started: now,
                eligible: single,
            },
        );
    }

    pub(crate) fn move_to(&mut self, id: u64, pos: [f32; 2]) -> Gesture {
        let mut action = Gesture::default();
        if !valid(pos) || !self.fingers.contains_key(&id) {
            return action;
        }
        let pair = if self.fingers.len() == 2 {
            let mut fingers = self.fingers.values();
            fingers.next().zip(fingers.next()).map(|(a, b)| (a.pos, b.pos))
        } else {
            None
        };
        let Some(finger) = self.fingers.get_mut(&id) else {
            return action;
        };
        let previous = finger.pos;
        finger.pos = pos;
        if distance(finger.start, pos) > TAP_SLOP {
            finger.eligible = false;
        }
        let orbiting = !finger.eligible;
        if let Some((a, b)) = pair {
            let mut fingers = self.fingers.values();
            if let Some((next_a, next_b)) = fingers.next().zip(fingers.next()) {
                let before = midpoint(a, b);
                let after = midpoint(next_a.pos, next_b.pos);
                action.pan = [after[0] - before[0], after[1] - before[1]];
                action.pinch = distance(next_a.pos, next_b.pos) - distance(a, b);
            }
        } else if self.fingers.len() == 1 && orbiting {
            action.orbit = [pos[0] - previous[0], pos[1] - previous[1]];
        }
        action
    }

    pub(crate) fn end(&mut self, id: u64, pos: [f32; 2], now: Instant) -> Gesture {
        let mut action = Gesture::default();
        if let Some(finger) = self.fingers.remove(&id)
            && valid(pos)
            && finger.eligible
            && distance(finger.start, pos) <= TAP_SLOP
        {
            if now.saturating_duration_since(finger.started) >= HOLD_TIME {
                action.hold = Some(pos);
            } else {
                action.tap = Some(pos);
            }
        }
        action
    }

    pub(crate) fn poll(&mut self, _now: Instant) -> Gesture {
        // A later cancellation or second contact must be able to suppress a hold.
        Gesture::default()
    }

    pub(crate) fn cancel(&mut self, id: u64) {
        self.fingers.remove(&id);
    }

    /// Call on focus loss, suspension, or when the owning surface is removed.
    pub(crate) fn clear(&mut self) {
        self.fingers.clear();
    }
}

fn valid(p: [f32; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn midpoint(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] * 0.5 + b[0] * 0.5, a[1] * 0.5 + b[1] * 0.5]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_spacing_keeps_larger_existing_targets() {
        let mut style = egui::Style::default();
        style.spacing.interact_size.y = 26.0;
        apply_touch_spacing(&mut style);
        assert_eq!(style.spacing.interact_size.y, 48.0);
        style.spacing.interact_size.y = 56.0;
        apply_touch_spacing(&mut style);
        assert_eq!(style.spacing.interact_size.y, 56.0);
    }

    #[test]
    fn size_classes_and_overlapping_insets() {
        assert_eq!(SizeClass::for_viewport(390.0, 844.0), SizeClass::CompactPortrait);
        assert_eq!(SizeClass::for_viewport(844.0, 390.0), SizeClass::CompactLandscape);
        assert_eq!(SizeClass::for_viewport(768.0, 1024.0), SizeClass::Medium);
        assert_eq!(SizeClass::for_viewport(1024.0, 768.0), SizeClass::Expanded);
        let screen = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(400.0, 864.0));
        let rect = usable_rect(
            screen,
            Insets {
                top: 44.0,
                bottom: 24.0,
                ..Insets::default()
            },
            300.0,
        );
        assert_eq!(rect, egui::Rect::from_min_max(egui::pos2(10.0, 64.0), egui::pos2(400.0, 564.0)));
        let clipped = usable_rect(
            screen,
            Insets {
                left: 1000.0,
                ..Insets::default()
            },
            f32::NAN,
        );
        assert!(clipped.width() >= 0.0 && clipped.height() >= 0.0);
    }

    #[test]
    fn tap_hold_and_cancellation_are_mutually_exclusive() {
        let now = Instant::now();
        let mut tracker = TouchTracker::default();
        tracker.start(1, [1.0, 2.0], now);
        assert_eq!(tracker.end(1, [1.0, 2.0], now).tap, Some([1.0, 2.0]));
        tracker.start(1, [1.0, 2.0], now);
        assert_eq!(tracker.poll(now + HOLD_TIME).hold, None);
        assert_eq!(tracker.end(1, [1.0, 2.0], now + HOLD_TIME).hold, Some([1.0, 2.0]));
        tracker.start(1, [1.0, 2.0], now);
        tracker.cancel(1);
        assert_eq!(tracker.end(1, [1.0, 2.0], now).tap, None);
    }

    #[test]
    fn slow_tap_and_interrupted_hold_are_safe() {
        let now = Instant::now();
        let mut router = TouchRouter::default();
        router.start(1, [0.0, 0.0], false, now);
        assert_eq!(
            router.end(1, [0.0, 0.0], now + Duration::from_millis(400), false).1.tap,
            Some([0.0, 0.0])
        );
        router.start(1, [0.0, 0.0], false, now);
        assert_eq!(router.poll(now + HOLD_TIME), Gesture::default());
        router.start(2, [10.0, 0.0], true, now + HOLD_TIME);
        assert_eq!(router.end(1, [0.0, 0.0], now + HOLD_TIME, false).1, Gesture::default());
        router.end(2, [10.0, 0.0], now + HOLD_TIME, false);
        router.start(3, [0.0, 0.0], false, now);
        router.end(99, [0.0, 0.0], now, false);
        assert_eq!(router.end(3, [0.0, 0.0], now, false).1, Gesture::default());
    }

    #[test]
    fn pinch_never_becomes_a_tap_and_unknown_touches_do_nothing() {
        let now = Instant::now();
        let mut tracker = TouchTracker::default();
        tracker.start(1, [0.0, 0.0], now);
        tracker.start(2, [10.0, 0.0], now);
        assert_eq!(tracker.move_to(99, [20.0, 0.0]), Gesture::default());
        let action = tracker.move_to(2, [20.0, 0.0]);
        assert_eq!(action.pinch, 10.0);
        assert_eq!(action.pan, [5.0, 0.0]);
        assert_eq!(tracker.end(2, [20.0, 0.0], now).tap, None);
        assert_eq!(tracker.end(1, [0.0, 0.0], now).tap, None);
        tracker.clear();
    }

    #[test]
    fn routing_keeps_ui_ownership_and_cancels_world_on_ui_interruption() {
        let now = Instant::now();
        let mut router = TouchRouter::default();
        assert!(!router.start(1, [1.0, 1.0], true, now));
        assert!(!router.start(2, [100.0, 100.0], false, now));
        assert!(!router.end(1, [1.0, 1.0], now, false).0);
        assert!(!router.end(2, [100.0, 100.0], now, false).0);
        assert!(router.start(3, [0.0, 0.0], false, now));
        assert!(router.start(4, [1.0, 1.0], true, now));
        assert_eq!(router.poll(now + HOLD_TIME), Gesture::default());
        assert_eq!(router.end(3, [0.0, 0.0], now, false).1, Gesture::default());
        assert_eq!(router.end(4, [1.0, 1.0], now, false).1, Gesture::default());
        assert!(router.start(5, [0.0, 0.0], false, now));
        router.clear();
        assert_eq!(router.poll(now + HOLD_TIME), Gesture::default());
    }
}
