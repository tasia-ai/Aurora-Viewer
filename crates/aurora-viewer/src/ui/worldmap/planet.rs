//! The World Map's globe camera and its reversible grid projection.
//!
//! The viewer's region coordinates are never changed: a grid metre maps to
//! a point on an abstract sphere and back again. This is only how the map is
//! drawn; teleports, region handles, sim coordinates and grid messages keep
//! using the original values. The stereographic mapping is the inverse of
//! `crates/aurora-render/src/shaders/planet.wgsl::grid_metres`.

use egui::{ColorImage, Pos2, Rect, Vec2, pos2};
use glam::{DMat4, DQuat, DVec3, DVec4, Vec3, Vec4Swizzles};
use std::sync::Arc;

/// Earth-sized reference sphere. The globe is a viewer-side presentation of
/// the grid, not a claim that the simulator publishes a planet radius.
const RADIUS: f64 = aurora_render::curvature::EARTH_RADIUS as f64;
/// Grid metres mapped to one stereographic unit while the grid is still
/// empty. A known region extent replaces it on entering the globe.
const DEFAULT_SCALE: f64 = 4096.0;
/// Distance from the centre of the globe when the whole planet is shown.
const FULL_ALTITUDE: f64 = RADIUS * 2.6;
const MIN_ALTITUDE: f64 = 60.0;
const MAX_ALTITUDE: f64 = RADIUS * 8.0;
/// Altitude a search result, landmark, avatar or tracking beacon flies to.
const LOCAL_ALTITUDE: f64 = 1200.0;
/// Above this altitude the local map detail has faded out completely.
const DETAIL_FAR: f64 = RADIUS * 1.6;
const DETAIL_NEAR: f64 = RADIUS * 0.18;

/// Deterministic grid metres to a unit sphere normal. The grid origin is the
/// north pole of the presentation sphere; X is east, Y north. The mapping is
/// continuous at every finite grid coordinate and neighbours stay neighbours.
pub fn grid_to_normal(x: f64, y: f64, scale: f64) -> DVec3 {
    let s = scale.max(1.0);
    let dx = x / s;
    let dy = y / s;
    let d2 = dx * dx + dy * dy;
    let k = 2.0 / (1.0 + d2);
    DVec3::new(dx * k, dy * k, (1.0 - d2) / (1.0 + d2)).normalize()
}

/// Exact inverse of `grid_to_normal` for every finite point except the far
/// pole, which has no finite grid coordinate.
pub fn normal_to_grid(n: DVec3, scale: f64) -> (f64, f64) {
    let d = 1.0 + n.z;
    if d <= 1e-12 {
        return (f64::MAX, f64::MAX);
    }
    (n.x / d * scale, n.y / d * scale)
}

fn detail_at(altitude: f64) -> f64 {
    ((DETAIL_FAR - altitude) / (DETAIL_FAR - DETAIL_NEAR)).clamp(0.0, 1.0)
}

fn east_at(n: DVec3) -> DVec3 {
    let e = DVec3::new(-n.y, n.x, 0.0);
    if e.length_squared() > 1e-12 { e.normalize() } else { DVec3::X }
}

fn north_at(n: DVec3) -> DVec3 {
    n.cross(east_at(n)).normalize()
}

/// Great-circle interpolation. A normalised lerp collapses to zero at the
/// antipode; a flight to the other side of the globe must never produce a NaN
/// camera or jump across the sphere in one frame.
fn rotate_towards(from: DVec3, to: DVec3, k: f64) -> DVec3 {
    let from = from.normalize();
    let to = to.normalize();
    let dot = from.dot(to).clamp(-1.0, 1.0);
    if dot > 0.999999 {
        return to;
    }
    let axis = if dot < -0.999999 {
        // Every axis perpendicular to `from` is a shortest path to its
        // antipode; pick a deterministic one instead of a zero cross product.
        let candidate = if from.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
        from.cross(candidate).normalize()
    } else {
        from.cross(to).normalize()
    };
    let full = DQuat::from_axis_angle(axis, dot.acos());
    DQuat::IDENTITY.slerp(full, k.clamp(0.0, 1.0)) * from
}

/// Orbital camera. It holds the focus and the distance above the sphere; its
/// `Frame` is the only authority used by both the GPU pass and the map marks.
#[derive(Clone)]
pub struct Camera {
    radius: f64,
    scale: f64,
    focus: DVec3,
    target_focus: DVec3,
    altitude: f64,
    target_altitude: f64,
    roll: f64,
    target_roll: f64,
    /// Angular velocity left by a released left drag, in radians per second.
    spin: DVec3,
    dragging: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self::new()
    }
}

impl Camera {
    pub fn new() -> Self {
        Camera {
            radius: RADIUS,
            scale: DEFAULT_SCALE,
            focus: DVec3::Z,
            target_focus: DVec3::Z,
            altitude: FULL_ALTITUDE,
            target_altitude: FULL_ALTITUDE,
            roll: 0.0,
            target_roll: 0.0,
            spin: DVec3::ZERO,
            dragging: false,
        }
    }

    /// Entering 3D always shows the whole sphere, even offline or with no
    /// region data. `grid_span` is the longest side of the known grid, in
    /// metres: it keeps a sparse grid from collapsing to one point without
    /// ever changing a simulator coordinate.
    pub fn enter_at(&mut self, x: f64, y: f64, grid_span: Option<f64>) {
        if let Some(span) = grid_span
            && span.is_finite()
            && span > 0.0
        {
            self.scale = (span * 0.5).clamp(128.0, RADIUS * 0.25);
        }
        self.focus = grid_to_normal(x, y, self.scale);
        self.target_focus = self.focus;
        self.altitude = FULL_ALTITUDE;
        self.target_altitude = FULL_ALTITUDE;
        self.roll = 0.0;
        self.target_roll = 0.0;
        self.spin = DVec3::ZERO;
    }

    /// Full-globe control: zoom out around what is already under the camera.
    /// Recentring on the grid origin here would make a local view jump to the
    /// other side of the planet for no reason. `Me` is the return-to-avatar
    /// control; this one only changes altitude and orientation.
    pub fn show_globe(&mut self) {
        self.target_focus = self.focus;
        self.target_altitude = FULL_ALTITUDE;
        self.target_roll = 0.0;
        self.spin = DVec3::ZERO;
    }

    /// Animated fly-to from search, landmarks, tracking and avatars. The
    /// altitude never jumps: a far view closes in, a local view stays local.
    pub fn fly_to(&mut self, x: f64, y: f64) {
        self.target_focus = grid_to_normal(x, y, self.scale);
        self.target_altitude = self.target_altitude.min(LOCAL_ALTITUDE);
        self.spin = DVec3::ZERO;
    }

    /// egui reports a drag across frames; releasing it keeps a little of the
    /// last orbit as momentum. While the button is down the momentum is held
    /// back so a drag never applies the same motion twice.
    pub fn set_dragging(&mut self, dragging: bool) {
        if dragging {
            self.spin = DVec3::ZERO;
        }
        self.dragging = dragging;
    }

    /// Left drag rotates the globe under the camera. The angular speed falls
    /// with altitude, so a local drag does not spin the whole world.
    pub fn orbit(&mut self, delta: Vec2, rect: Rect) {
        self.orbit_at(delta, rect, self.altitude);
    }

    fn orbit_at(&mut self, delta: Vec2, rect: Rect, altitude: f64) {
        let span = rect.width().min(rect.height()).max(1.0) as f64;
        let speed = (0.6 + 0.8 * (altitude / self.radius).max(1.0).ln().max(0.0)) / span;
        let n = self.target_focus;
        let e = east_at(n);
        let north = n.cross(e).normalize();
        let change = e * (-delta.x as f64 * speed) + north * (delta.y as f64 * speed);
        self.target_focus = (n + change).normalize();
        // A drag's last frame becomes about half a second of decayed motion.
        self.spin = change * 45.0;
        let speed_sq = self.spin.length_squared();
        if speed_sq > 6.25 {
            self.spin *= 2.5 / speed_sq.sqrt();
        }
    }

    /// Right drag adjusts the view's orientation without moving its focus.
    pub fn orient(&mut self, delta: Vec2) {
        let next = self.target_roll + (delta.x as f64 * 0.006 + delta.y as f64 * 0.003).clamp(-0.02, 0.02);
        let turn = std::f64::consts::PI;
        self.target_roll = ((next + turn).rem_euclid(turn * 2.0)) - turn;
    }

    pub fn zoom(&mut self, scroll: f32) {
        let factor = (-(scroll as f64) * 0.0015).clamp(-1.0, 1.0).exp();
        self.target_altitude = (self.target_altitude * factor).clamp(MIN_ALTITUDE, MAX_ALTITUDE);
    }

    /// Wheel zoom keeps the grid point under the pointer under the pointer.
    /// One or two small corrections are enough because a wheel step is small;
    /// zooming over space simply closes in on the current focus.
    pub fn zoom_at(&mut self, scroll: f32, pointer: Pos2, rect: Rect) {
        let Some((gx, gy)) = self.frame(rect).pick(pointer) else {
            self.zoom(scroll);
            return;
        };
        self.zoom(scroll);
        for _ in 0..2 {
            let Some(shot) = self.target_frame(rect).project(gx, gy) else {
                break;
            };
            let delta = pointer - shot;
            if delta.length_sq() < 0.25 {
                break;
            }
            self.orbit_at(delta, rect, self.target_altitude);
        }
        // The anchoring correction is a command, not leftover drag momentum.
        self.spin = DVec3::ZERO;
    }

    pub fn zoom_steps(&mut self, steps: f32) {
        let factor = (-(steps as f64) * 0.55).exp();
        self.target_altitude = (self.target_altitude * factor).clamp(MIN_ALTITUDE, MAX_ALTITUDE);
    }

    pub fn reset_orientation(&mut self) {
        self.target_roll = 0.0;
    }

    /// The compact controls bind to the same targets the animation uses.
    pub fn target_altitude_mut(&mut self) -> &mut f64 {
        &mut self.target_altitude
    }

    pub fn orientation_mut(&mut self) -> &mut f64 {
        &mut self.target_roll
    }

    pub fn altitude_range() -> std::ops::RangeInclusive<f64> {
        MIN_ALTITUDE..=MAX_ALTITUDE
    }

    pub fn orientation_range() -> std::ops::RangeInclusive<f64> {
        -std::f64::consts::PI..=std::f64::consts::PI
    }

    pub fn update(&mut self, dt: f64) {
        let k_focus = 1.0 - (-dt * 3.6).exp();
        let k_slow = 1.0 - (-dt * 4.8).exp();
        if !self.dragging && self.spin.length_squared() > 1e-8 {
            let n = self.target_focus;
            let tangent = self.spin - n * self.spin.dot(n);
            self.target_focus = (n + tangent * dt).normalize();
            self.spin *= (-dt * 5.5).exp();
            if self.spin.length_squared() < 1e-6 {
                self.spin = DVec3::ZERO;
            }
        }
        self.focus = rotate_towards(self.focus, self.target_focus, k_focus);
        self.altitude += (self.target_altitude - self.altitude) * k_slow;
        self.roll += (self.target_roll - self.roll) * k_slow;
    }

    pub fn is_moving(&self) -> bool {
        self.focus.dot(self.target_focus) < 0.999999
            || (self.altitude - self.target_altitude).abs() > 0.5
            || (self.roll - self.target_roll).abs() > 0.001
            || self.spin.length_squared() > 1e-6
    }

    pub fn frame(&self, rect: Rect) -> Frame {
        self.frame_with(self.focus, self.altitude, self.roll, rect)
    }

    /// The frame the camera is animating towards: zoom anchoring must compare
    /// the pointer's surface point against where it will be, not where it was.
    fn target_frame(&self, rect: Rect) -> Frame {
        self.frame_with(self.target_focus, self.target_altitude, self.target_roll, rect)
    }

    fn frame_with(&self, focus: DVec3, altitude: f64, roll: f64, rect: Rect) -> Frame {
        let n = focus.normalize();
        let eye = n * (self.radius + altitude);
        let forward = -n;
        let up0 = north_at(n);
        let (sr, cr) = roll.sin_cos();
        let right0 = forward.cross(up0).normalize();
        let up = (up0 * cr + right0 * sr).normalize();
        let right = forward.cross(up).normalize();
        let view = DMat4::from_cols(
            DVec4::new(right.x, up.x, -forward.x, 0.0),
            DVec4::new(right.y, up.y, -forward.y, 0.0),
            DVec4::new(right.z, up.z, -forward.z, 0.0),
            DVec4::new(-right.dot(eye), -up.dot(eye), forward.dot(eye), 1.0),
        );
        let aspect = (rect.width().max(1.0) / rect.height().max(1.0)) as f64;
        let detail = detail_at(altitude);
        let fov = 0.78 + 0.27 * detail;
        let near = (altitude * 0.01).clamp(0.5, 10_000.0);
        let far = 2.0 * (self.radius + altitude) + 1000.0;
        let f = 1.0 / (fov * 0.5).tan();
        let proj = DMat4::from_cols(
            DVec4::new(f / aspect, 0.0, 0.0, 0.0),
            DVec4::new(0.0, f, 0.0, 0.0),
            DVec4::new(0.0, 0.0, far / (near - far), -1.0),
            DVec4::new(0.0, 0.0, near * far / (near - far), 0.0),
        );
        let view_proj = proj * view;
        let inv = view_proj.inverse();
        let heading = up0.dot(up).atan2(up0.dot(right)).to_degrees().rem_euclid(360.0);
        Frame {
            rect,
            eye,
            view_proj,
            inv_view_proj: inv,
            radius: self.radius,
            scale: self.scale,
            detail,
            heading,
        }
    }

    pub fn heading(&self, rect: Rect) -> f64 {
        self.frame(rect).heading_degrees()
    }
}

/// Existing map tiles for one finite part of the grid.
pub struct Surface {
    pub image: Option<Arc<ColorImage>>,
    pub center: [f32; 2],
    pub half_extent: f32,
    pub version: u64,
}

/// One camera frame. Every marker uses it; the GPU pass receives the same
/// matrices, so a pin cannot drift away from the surface it belongs to.
#[derive(Clone)]
pub struct Frame {
    rect: Rect,
    eye: DVec3,
    view_proj: DMat4,
    inv_view_proj: DMat4,
    radius: f64,
    scale: f64,
    detail: f64,
    heading: f64,
}

impl Frame {
    pub fn detail(&self) -> f64 {
        self.detail
    }

    /// Grid coordinate under the camera: the centre of the visible hemisphere.
    /// The eye lies along the focus normal; negating it would ask for the
    /// antipode and put the live mask on the far side of the globe.
    pub fn centre_grid(&self) -> (f64, f64) {
        normal_to_grid(self.eye.normalize(), self.scale)
    }

    pub fn heading_degrees(&self) -> f64 {
        self.heading
    }

    pub fn renderer_view(
        &self,
        surface: Surface,
        live: super::live_mask::MaskView,
        quality: u8,
        time: f32,
    ) -> aurora_render::planet::PlanetView {
        let eye = self.eye.as_vec3();
        let sun = Vec3::new(0.52, 0.36, 0.78).normalize();
        aurora_render::planet::PlanetView {
            view_proj: mat4_array(&self.view_proj),
            inv_view_proj: mat4_array(&self.inv_view_proj),
            eye: eye.to_array(),
            sun: [sun.x, sun.y, sun.z, self.radius as f32],
            texture_center: surface.center,
            texture_half_extent: surface.half_extent,
            projection_scale: self.scale as f32,
            texture: surface.image,
            texture_version: surface.version,
            live_mask: Some(live.image),
            live_mask_center: live.center,
            live_mask_half_extent: live.half_extent,
            live_mask_version: live.version,
            quality,
            time,
        }
    }

    /// Project a grid position, or `None` when it is beyond the horizon or
    /// behind the camera. Opposite-side marks are never drawn.
    pub fn project(&self, x: f64, y: f64) -> Option<Pos2> {
        let n = grid_to_normal(x, y, self.scale);
        let surface = n * self.radius;
        if n.dot(self.eye - surface) <= 0.0 {
            return None;
        }
        let clip = self.view_proj * DVec4::new(surface.x, surface.y, surface.z, 1.0);
        if clip.w <= 0.0 {
            return None;
        }
        let ndc = clip.xyz() / clip.w;
        if !(-1.0..=1.0).contains(&ndc.x) || !(-1.0..=1.0).contains(&ndc.y) || !(0.0..=1.0).contains(&ndc.z) {
            return None;
        }
        Some(pos2(
            self.rect.center().x + ndc.x as f32 * self.rect.width() * 0.5,
            self.rect.center().y - ndc.y as f32 * self.rect.height() * 0.5,
        ))
    }

    /// Ray-sphere pick. A click on space does not invent a grid coordinate.
    pub fn pick(&self, p: Pos2) -> Option<(f64, f64)> {
        let x = ((p.x - self.rect.left()) / self.rect.width() * 2.0 - 1.0) as f64;
        let y = (1.0 - (p.y - self.rect.top()) / self.rect.height() * 2.0) as f64;
        let far = self.inv_view_proj * DVec4::new(x, y, 1.0, 1.0);
        let dir = (far.xyz() / far.w - self.eye).normalize();
        let b = self.eye.dot(dir);
        let c = self.eye.length_squared() - self.radius * self.radius;
        let disc = b * b - c;
        if disc < 0.0 {
            return None;
        }
        let root = disc.sqrt();
        let t = if b < 0.0 { -b - root } else { -b + root };
        if t <= 0.0 {
            return None;
        }
        let hit = (self.eye + dir * t) / self.radius;
        Some(normal_to_grid(hit.normalize(), self.scale))
    }
}

/// A mark competing for room on the globe. Priority is also its draw order:
/// important marks survive a cluster and are painted over the others.
#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub pos: Pos2,
    pub priority: u8,
}

/// One visible cluster after density limiting. `count` lets the caller draw a
/// compact badge instead of pretending the hidden marks do not exist.
#[derive(Clone, Copy, Debug)]
pub struct Cluster {
    pub index: usize,
    pub count: usize,
    pub priority: u8,
}

/// Group nearby marks into cells, keep the busiest priority first and cap the
/// number drawn. The result is back-to-front, so a tracked point is not hidden
/// by an event under it. Deterministic: ties keep the first mark's index.
pub fn cluster_marks(marks: &[Marker], max: usize, cell: f32) -> Vec<Cluster> {
    let cell = cell.max(1.0);
    let mut cells: Vec<((i32, i32), Cluster)> = Vec::new();
    for (index, mark) in marks.iter().enumerate() {
        let key = ((mark.pos.x / cell).floor() as i32, (mark.pos.y / cell).floor() as i32);
        if let Some((_, cluster)) = cells.iter_mut().find(|(k, _)| *k == key) {
            cluster.count += 1;
            if mark.priority > cluster.priority {
                cluster.index = index;
                cluster.priority = mark.priority;
            }
        } else {
            cells.push((
                key,
                Cluster {
                    index,
                    count: 1,
                    priority: mark.priority,
                },
            ));
        }
    }
    let mut chosen: Vec<Cluster> = cells.into_iter().map(|(_, c)| c).collect();
    chosen.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.index.cmp(&b.index)));
    chosen.truncate(max);
    chosen.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.index.cmp(&b.index)));
    chosen
}

/// Smooth distance fade for a layer that only appears as the camera closes in.
pub fn fade(detail: f64, start: f64, end: f64) -> f32 {
    if start >= end {
        return 1.0;
    }
    let t = ((detail - start) / (end - start)).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

fn mat4_array(m: &DMat4) -> [f32; 16] {
    let mut out = [0.0; 16];
    for (dst, src) in out.iter_mut().zip(m.to_cols_array()) {
        *dst = src as f32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_mapping_is_reversible_neighbours_and_precise() {
        let s = RADIUS;
        for (x, y) in [(0.0, 0.0), (256.0, 0.0), (-123_456.75, 78_901.25), (s * 0.001, -s * 0.002)] {
            let n = grid_to_normal(x, y, s);
            let (gx, gy) = normal_to_grid(n, s);
            assert!((gx - x).abs() < x.abs().max(1.0) * 1e-8, "x {x} -> {gx}");
            assert!((gy - y).abs() < y.abs().max(1.0) * 1e-8, "y {y} -> {gy}");
        }
        let a = grid_to_normal(0.0, 0.0, s);
        let b = grid_to_normal(256.0, 0.0, s);
        let c = grid_to_normal(0.0, 256.0, s);
        assert!(a.distance(b) > 0.0 && a.distance(c) > 0.0);
        assert!((a.distance(b) - a.distance(c)).abs() < 1e-12);
    }

    #[test]
    fn globe_starts_full_and_pick_matches_the_projection() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        assert_eq!(cam.altitude, FULL_ALTITUDE);
        cam.enter_at(256.0, 512.0, None);
        assert_eq!(cam.altitude, FULL_ALTITUDE);
        let frame = cam.frame(rect);
        let sp = frame.project(256.0, 512.0).unwrap();
        let (x, y) = frame.pick(sp).unwrap();
        assert!((x - 256.0).abs() < 0.01, "{x}");
        assert!((y - 512.0).abs() < 0.01, "{y}");
        // The antipode is on the far side and must never produce a mark.
        let (mx, my) = normal_to_grid(-grid_to_normal(256.0, 512.0, RADIUS), RADIUS);
        assert!(frame.project(mx, my).is_none());
    }

    #[test]
    fn fly_to_and_zoom_are_smooth_and_bounded() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        let first = cam.frame(rect).project(1_000.0, 2_000.0).unwrap();
        cam.fly_to(1_000.0, 2_000.0);
        for _ in 0..240 {
            cam.update(1.0 / 60.0);
        }
        assert!(cam.is_moving() || cam.altitude <= LOCAL_ALTITUDE + 1.0);
        let next = cam.frame(rect).project(1_000.0, 2_000.0).unwrap();
        assert!(first.distance(next) > 1.0);
        for _ in 0..100 {
            cam.zoom(100.0);
        }
        assert!(cam.target_altitude >= MIN_ALTITUDE);
        for _ in 0..100 {
            cam.zoom(-100.0);
        }
        assert!(cam.target_altitude <= MAX_ALTITUDE);
    }

    #[test]
    fn markers_cluster_by_proximity_and_keep_priority() {
        let marks = vec![
            Marker {
                pos: pos2(10.0, 10.0),
                priority: 20,
            },
            Marker {
                pos: pos2(14.0, 12.0),
                priority: 90,
            },
            Marker {
                pos: pos2(90.0, 90.0),
                priority: 30,
            },
            Marker {
                pos: pos2(180.0, 180.0),
                priority: 10,
            },
        ];
        let clusters = cluster_marks(&marks, 2, 24.0);
        assert_eq!(clusters.len(), 2);
        assert!(clusters.iter().any(|c| c.index == 1 && c.count == 2));
        assert!(clusters.iter().any(|c| c.index == 2));
        assert!(clusters.windows(2).all(|w| w[0].priority <= w[1].priority));
    }

    #[test]
    fn detail_fade_is_smooth_and_bounded() {
        assert_eq!(fade(0.0, 0.2, 0.8), 0.0);
        assert_eq!(fade(1.0, 0.2, 0.8), 1.0);
        let mid = fade(0.5, 0.2, 0.8);
        assert!(mid > 0.0 && mid < 1.0);
    }

    #[test]
    fn orbit_and_orientation_change_only_what_they_should() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        let before = cam.target_focus;
        cam.orbit(Vec2::new(24.0, -12.0), rect);
        assert!(before.distance(cam.target_focus) > 0.0);
        assert_eq!(cam.target_altitude, FULL_ALTITUDE);
        cam.orient(Vec2::new(30.0, 0.0));
        assert!(cam.target_roll > 0.0);
        for _ in 0..1000 {
            cam.orient(Vec2::new(30.0, 0.0));
        }
        assert!(cam.target_roll.abs() <= std::f64::consts::PI);
        cam.reset_orientation();
        assert_eq!(cam.target_roll, 0.0);
    }

    #[test]
    fn centre_grid_is_the_visible_surface_not_its_antipode() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        cam.enter_at(12_000.0, -8_000.0, None);
        let frame = cam.frame(rect);
        let (x, y) = frame.centre_grid();
        assert!(frame.project(x, y).is_some());
        assert!((x - 12_000.0).abs() < 0.01 && (y + 8_000.0).abs() < 0.01);
    }

    #[test]
    fn a_flight_to_the_antipode_does_not_collapse_the_camera() {
        let from = DVec3::Z;
        let step = rotate_towards(from, -from, 0.25);
        assert!(step.is_finite() && (step.length() - 1.0).abs() < 1e-9);
        assert!(step.z < 0.9);
        let mut cam = Camera::new();
        cam.target_focus = -from;
        for _ in 0..120 {
            cam.update(1.0 / 60.0);
        }
        assert!(cam.focus.is_finite());
        assert!(cam.focus.dot(-from) > 0.99);
    }

    #[test]
    fn show_globe_zooms_out_without_jumping_to_another_focus() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        cam.fly_to(9_000.0, 3_000.0);
        for _ in 0..120 {
            cam.update(1.0 / 60.0);
        }
        let before = cam.focus;
        cam.orient(Vec2::new(40.0, 0.0));
        cam.show_globe();
        assert_eq!(cam.target_focus, before);
        assert_eq!(cam.target_altitude, FULL_ALTITUDE);
        assert_eq!(cam.target_roll, 0.0);
        // The zoom out is animated: the flew-to point is outside the narrow
        // local viewport until the camera has risen to the whole globe. The
        // easing is exponential, so this needs longer than the fly-in to get
        // within a metre of the whole-globe altitude.
        for _ in 0..240 {
            cam.update(1.0 / 60.0);
        }
        assert!((cam.altitude - FULL_ALTITUDE).abs() < 1.0);
        assert!(cam.frame(rect).project(9_000.0, 3_000.0).is_some());
    }

    #[test]
    fn wheel_zoom_keeps_the_point_under_the_pointer() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
        let mut cam = Camera::new();
        cam.enter_at(1_000.0, 2_000.0, None);
        let before = cam.frame(rect);
        let pointer = before.project(1_050.0, 1_950.0).unwrap();
        let picked = before.pick(pointer).unwrap();
        cam.zoom_at(220.0, pointer, rect);
        for _ in 0..240 {
            cam.update(1.0 / 60.0);
        }
        let after = cam.frame(rect).project(picked.0, picked.1).unwrap();
        assert!(after.distance(pointer) < 14.0, "pointer {pointer:?}, after {after:?}");
    }

    #[test]
    fn a_released_drag_keeps_a_short_momentum() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cam = Camera::new();
        cam.set_dragging(true);
        cam.orbit(Vec2::new(40.0, 0.0), rect);
        let held = cam.target_focus;
        for _ in 0..5 {
            cam.update(1.0 / 60.0);
        }
        assert_eq!(cam.target_focus, held);
        cam.set_dragging(false);
        for _ in 0..10 {
            cam.update(1.0 / 60.0);
        }
        assert!(cam.target_focus.distance(held) > 0.0);
        for _ in 0..300 {
            cam.update(1.0 / 60.0);
        }
        assert!(!cam.is_moving());
    }
}
