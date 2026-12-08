//! Platform-independent local broker frame bounds.

pub(super) const MAX_FRAME: usize = 256;

pub(super) fn allowed(len: usize) -> bool {
    (1..=MAX_FRAME).contains(&len)
}

#[cfg(test)]
mod tests {
    #[test]
    fn broker_frame_bounds_are_closed_at_both_ends() {
        assert!(!super::allowed(0));
        assert!(super::allowed(1));
        assert!(super::allowed(256));
        assert!(!super::allowed(257));
        assert!(!super::allowed(usize::MAX));
    }
}
