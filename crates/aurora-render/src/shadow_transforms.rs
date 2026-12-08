//! Shared directional shadow cascade transforms.

use glam::{Mat4, Vec3};

pub const CASCADES: usize = 3;

/// Inputs are the actual camera and shadow-map parameters of the frame.
#[derive(Clone, Copy, Debug)]
pub struct ShadowCamera {
    pub view: Mat4,
    pub near: f32,
    pub far: f32,
    pub shadow_distance: f32,
    pub fov_y: f32,
    pub photo_tile: Mat4,
    pub width: u32,
    pub height: u32,
    pub sun_dir: Vec3,
    pub shadow_size: u32,
}

pub(crate) fn shadow_anchor(center: Vec3, radius: f32) -> Vec3 {
    (center / radius).floor() * radius
}

/// The native cascade fitting and world-anchored texel snapping, also usable
/// by an offline renderer. This computes transforms, not shadow resources.
pub fn cascade_matrices(f: ShadowCamera) -> ([Mat4; CASCADES], [f32; CASCADES]) {
    let far = f.far.min(f.shadow_distance).max(16.0);
    let splits = [far * 0.08, far * 0.3, far];
    let aspect = (f.width as f32 * f.photo_tile.x_axis.x) / (f.height.max(1) as f32 * f.photo_tile.y_axis.y);
    let inv_view = f.view.inverse();
    let light_dir = -f.sun_dir.normalize_or(Vec3::Z);
    let mut out = [Mat4::IDENTITY; CASCADES];
    let mut near = f.near;
    for (i, &split) in splits.iter().enumerate() {
        let th = (f.fov_y * 0.5).tan();
        let mut corners = Vec::with_capacity(8);
        for &d in &[near, split] {
            let h = d * th;
            let w = h * aspect;
            for &(sx, sy) in &[(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                corners.push(inv_view.transform_point3(Vec3::new(sx * w, sy * h, -d)));
            }
        }
        let center = corners.iter().fold(Vec3::ZERO, |a, c| a + *c) / 8.0;
        let radius = corners.iter().map(|c| c.distance(center)).fold(0.0f32, f32::max).max(1.0);
        let radius = (radius * 16.0).ceil() / 16.0;
        let up = if light_dir.z.abs() > 0.99 { Vec3::Y } else { Vec3::Z };
        let eye = center - light_dir * (radius + crate::shadow_cull::CASCADE_DEPTH_PAD);
        let mut view = glam::camera::rh::view::look_at_mat4(eye, center, up);
        // Anchor near the cascade, not the region origin, to limit the motion
        // of the snapped grid as the sun turns.
        let texel = 2.0 * radius / f.shadow_size as f32;
        let anchor = shadow_anchor(center, radius);
        let origin = view.transform_point3(anchor);
        let snapped = Vec3::new((origin.x / texel).round() * texel, (origin.y / texel).round() * texel, origin.z);
        view = Mat4::from_translation(snapped - origin) * view;
        let depth = radius * 2.0 + 2.0 * crate::shadow_cull::CASCADE_DEPTH_PAD;
        let proj = glam::camera::rh::proj::directx::orthographic(-radius, radius, -radius, radius, 0.1, depth);
        out[i] = proj * view;
        near = split;
    }
    (out, splits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cascade_splits_and_vertical_light_are_finite() {
        let camera = ShadowCamera {
            view: Mat4::IDENTITY,
            near: 0.1,
            far: 256.0,
            shadow_distance: 100.0,
            fov_y: 1.0,
            photo_tile: Mat4::IDENTITY,
            width: 1280,
            height: 720,
            sun_dir: Vec3::Z,
            shadow_size: 1024,
        };
        let (matrices, splits) = cascade_matrices(camera);
        assert_eq!(splits, [100.0 * 0.08, 100.0 * 0.3, 100.0]);
        assert!(matrices.iter().all(|m| m.is_finite()));
        assert_eq!(
            cascade_matrices(ShadowCamera {
                sun_dir: Vec3::ZERO,
                ..camera
            }),
            (matrices, splits)
        );
        assert_eq!(shadow_anchor(Vec3::new(-0.1, 0.0, 0.0), 6.0), Vec3::new(-6.0, 0.0, 0.0));
        assert_eq!(
            crate::portable_demo_lighting::DemoLighting::desktop_default().shadow_transforms(camera),
            (matrices, splits)
        );
        let tile = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        assert_ne!(
            cascade_matrices(ShadowCamera {
                photo_tile: tile,
                ..camera
            })
            .0,
            matrices
        );
    }
}
