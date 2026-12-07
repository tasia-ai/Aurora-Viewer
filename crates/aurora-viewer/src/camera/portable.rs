//! The desktop camera's final view and reverse-Z projection transforms.
//! Camera controller state and movement remain with their respective callers.

use glam::{Mat4, Vec3};

pub fn view(position: Vec3, direction: Vec3, up: Vec3) -> Mat4 {
    glam::camera::rh::view::look_to_mat4(position, direction, up)
}

pub fn projection(fov_y: f32, aspect: f32, near: f32) -> Mat4 {
    glam::camera::rh::proj::directx::perspective_infinite_reverse(fov_y, aspect.max(0.1), near)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_view_and_reverse_z_projection_are_preserved() {
        let eye = Vec3::new(132.0, 126.0, 26.0);
        let direction = Vec3::new(0.8, 0.4, -0.2).normalize();
        let view = view(eye, direction, Vec3::Z);
        assert!(view.transform_point3(eye).length() < 0.0001);
        assert!((view.transform_point3(eye + direction).z + 1.0).abs() < 0.0001);
        let proj = projection(1.0, 0.01, 0.1);
        assert_eq!(proj, projection(1.0, 0.1, 0.1));
        let near = proj * glam::Vec4::new(0.0, 0.0, -0.1, 1.0);
        assert!((near.z / near.w - 1.0).abs() < 0.00001);
    }
}
