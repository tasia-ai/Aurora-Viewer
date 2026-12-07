//! Inputs supplied by the offline demo, independently of environment rendering.

/// The simulator sun event used by the ordinary desktop demo.
pub fn sun_direction() -> glam::Vec3 {
    glam::Vec3::new(0.55, 0.35, 0.6).normalize()
}

#[cfg(test)]
mod tests {
    #[test]
    fn demo_sun_is_normalized_and_retains_its_direction() {
        let sun = super::sun_direction();
        assert!((sun.length() - 1.0).abs() < 1e-6);
        assert!((sun - glam::Vec3::new(0.55, 0.35, 0.6).normalize()).length() < 1e-6);
    }
}
