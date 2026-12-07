//! Pure EEP transition calculations shared by native and browser selectors.
//! Follows LLEnvironment::updateEnvironment (indra/newview/llenvironment.cpp).

/// The class of a selected source; generation identity is compared separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Edit,
    Manual,
    Push,
    Shared,
}

/// Choose the fade duration and whether to consume the one-shot instant flag.
#[allow(clippy::too_many_arguments)]
pub fn transition_duration(
    previous: SourceKind,
    next: SourceKind,
    same_source: bool,
    closing: bool,
    instant: bool,
    manual: f32,
    pushed: f32,
    fallback: f32,
) -> (f32, bool) {
    if closing || same_source {
        (5.0, false)
    } else if next == SourceKind::Edit {
        (0.0, false)
    } else if previous == SourceKind::Edit {
        (5.0, false)
    } else if next == SourceKind::Manual {
        (if instant { 0.0 } else { manual }, true)
    } else if previous == SourceKind::Manual {
        (5.0, false)
    } else if next == SourceKind::Push || previous == SourceKind::Push {
        (pushed, false)
    } else {
        (fallback, false)
    }
}

/// Preserve the original subtraction, conversion, division and clamp order.
pub fn fade_progress(now: f64, start: f64, duration: f32) -> f32 {
    ((now - start) as f32 / duration).clamp(0.0, 1.0)
}

/// Shared environment selection below the edit, local and push layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedSlot {
    Legacy,
    Parcel,
    Region,
    BuiltIn,
}

/// A region slot remains usable across region changes; a parcel does not.
pub fn select_shared_slot(eep_region: Option<bool>, parcel_in_region: bool, region: bool, default_pending: bool) -> SharedSlot {
    if eep_region == Some(false) {
        SharedSlot::Legacy
    } else if parcel_in_region {
        SharedSlot::Parcel
    } else if region {
        SharedSlot::Region
    } else if eep_region == Some(true) || default_pending {
        SharedSlot::BuiltIn
    } else {
        SharedSlot::Legacy
    }
}

/// Blend from the actually shown frame, clearing a completed transition.
pub fn blend_frame<T: Copy>(
    fade: &mut Option<(T, f64, f32)>,
    target: T,
    now: f64,
    blend: impl FnOnce(T, T, f32) -> T,
) -> T {
    match *fade {
        Some((from, start, duration)) => {
            let t = fade_progress(now, start, duration);
            if t >= 1.0 {
                *fade = None;
                target
            } else {
                blend(from, target, t)
            }
        }
        None => target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_precedence_preserves_instant_until_manual_change() {
        use SourceKind::*;
        let choose = |a, b, same, close, instant| transition_duration(a, b, same, close, instant, 2.0, 3.0, 1.0);
        assert_eq!(choose(Edit, Manual, false, true, true), (5.0, false));
        assert_eq!(choose(Manual, Manual, true, false, true), (5.0, false));
        assert_eq!(choose(Push, Edit, false, false, true), (0.0, false));
        assert_eq!(choose(Edit, Manual, false, false, true), (5.0, false));
        assert_eq!(choose(Push, Manual, false, false, true), (0.0, true));
        assert_eq!(choose(Shared, Manual, false, false, false), (2.0, true));
        assert_eq!(choose(Manual, Push, false, false, true), (5.0, false));
        assert_eq!(choose(Shared, Push, false, false, true), (3.0, false));
        assert_eq!(choose(Shared, Shared, false, false, true), (1.0, false));
    }

    #[test]
    fn progress_clamps_before_and_after_fade() {
        assert_eq!(fade_progress(9.0, 10.0, 4.0), 0.0);
        assert_eq!(fade_progress(12.0, 10.0, 4.0), 0.5);
        assert_eq!(fade_progress(14.0, 10.0, 4.0), 1.0);
        assert_eq!(fade_progress(20.0, 10.0, 4.0), 1.0);
    }

    #[test]
    fn shared_slot_precedence_and_stale_parcel() {
        use SharedSlot::*;
        assert_eq!(select_shared_slot(Some(false), true, true, true), Legacy);
        assert_eq!(select_shared_slot(None, true, true, false), Parcel);
        assert_eq!(select_shared_slot(None, false, true, false), Region);
        assert_eq!(select_shared_slot(Some(true), false, false, false), BuiltIn);
        assert_eq!(select_shared_slot(None, false, false, true), BuiltIn);
        assert_eq!(select_shared_slot(None, false, false, false), Legacy);
    }

    #[test]
    fn interrupted_fade_starts_from_the_shown_frame() {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let mut fade = Some((0.0, 0.0, 4.0));
        let shown = blend_frame(&mut fade, 8.0, 2.0, lerp);
        assert_eq!(shown, 4.0);
        fade = Some((shown, 2.0, 4.0));
        assert_eq!(blend_frame(&mut fade, 12.0, 4.0, lerp), 8.0);
        assert_eq!(blend_frame(&mut fade, 16.0, 6.0, lerp), 16.0);
        assert!(fade.is_none());
    }
}
