//! Shared EEP lighting calculations used by the desktop and offline browser.
use glam::Vec3;

/// Defaults from LLSettingsSky::defaults, shared with `SkyFrame::default`.
pub const DEFAULT_AMBIENT: Vec3 = Vec3::splat(0.25);
pub const DEFAULT_CLOUD_SHADOW: f32 = 0.2699;

/// Default EEP ambient after the same cloud adjustment as the desktop.
pub fn default_cloud_adjusted_ambient() -> Vec3 {
    cloud_adjusted_ambient(DEFAULT_AMBIENT, DEFAULT_CLOUD_SHADOW)
}

/// Cloud-shadow contribution to the EEP ambient (calculateLightSettings).
pub fn cloud_adjusted_ambient(ambient: Vec3, cloud_shadow: f32) -> Vec3 {
    ambient + (Vec3::ONE - ambient) * cloud_shadow * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_shadow_adjusts_each_channel() {
        let ambient = Vec3::new(0.2, 0.4, 0.6);
        assert_eq!(cloud_adjusted_ambient(ambient, 0.0), ambient);
        assert!((cloud_adjusted_ambient(ambient, 1.0) - Vec3::new(0.6, 0.7, 0.8)).abs().max_element() < 1e-6);
    }
}
