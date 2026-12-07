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
}
