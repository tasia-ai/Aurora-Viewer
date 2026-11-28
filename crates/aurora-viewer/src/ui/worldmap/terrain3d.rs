//! Cinematic terrain camera and height-mesh painter for the World Map. The
//! scene is projected on the CPU and handed to egui as ordinary textured
//! meshes: no second renderer, no copied map assets and no GPU read-back.
//! Only height patches actually received from a connected region lift the
//! mesh; a region without them stays flat and says so on the map.

use super::DRAW_SIMINFO_THRESHOLD;
use crate::settings::{MapSettings, WorldMap3dQuality};
use crate::theme::Palette;
use crate::ui::map_tiles::{MapTiles, scale_to_level};
use crate::world::World;
use crate::world::terrain::Heightmap;
use aurora_i18n::tr;
use aurora_net::{RegionHandle, handle_to_origin};
use egui::{Color32, Pos2, Rect, Stroke, Vec2, pos2};
use glam::{DVec2, DVec3};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const FOV: f32 = 0.98;
const MIN_PITCH: f32 = 0.12;
const MAX_PITCH: f32 = 1.48;
const MIN_DISTANCE: f32 = 32.0;
const MAX_DISTANCE: f32 = 6144.0;
const CAMERA_TAU: f32 = 0.14;
const BLEND_TAU: f32 = 0.18;
const INERTIA_TAU: f32 = 0.4;
/// A short cinematic turn when the flat map becomes terrain. It stops at the
/// first deliberate camera input, so it never fights the resident.
const INTRO_SECONDS: f32 = 2.6;
const INTRO_YAW_RATE: f32 = 0.22;
/// Regions fetched around the camera. The grid is never walked in full.
const MAX_REGIONS: usize = 32;

/// A cinematic camera in global grid coordinates (X east, Y north, Z up).
#[derive(Clone, Debug)]
pub struct Camera {
    pub focus: DVec2,
    pub focus_z: f32,
    pub target_focus: DVec2,
    pub target_focus_z: f32,
    /// Distance from the focused point, in metres. This is the altitude
    /// control of the map; it never changes the resident's avatar.
    pub distance: f32,
    pub target_distance: f32,
    /// Heading around the focused point, in radians.
    pub yaw: f32,
    pub target_yaw: f32,
    /// Elevation above the horizon, in radians. Near PI/2 is top-down.
    pub pitch: f32,
    pub target_pitch: f32,
    /// 0 while the flat map is shown, 1 when the terrain has taken over.
    pub blend: f32,
    /// Drag momentum, decayed after the pointer is released.
    pub orbit_velocity: Vec2,
    pub pan_velocity: Vec2,
    /// Remaining seconds of the entrance orbit. Deliberate input clears it.
    pub intro: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            focus: DVec2::ZERO,
            focus_z: 0.0,
            target_focus: DVec2::ZERO,
            target_focus_z: 0.0,
            distance: 520.0,
            target_distance: 520.0,
            yaw: 0.0,
            target_yaw: 0.0,
            pitch: 0.82,
            target_pitch: 0.82,
            blend: 0.0,
            orbit_velocity: Vec2::ZERO,
            pan_velocity: Vec2::ZERO,
            intro: 0.0,
        }
    }
}

fn approach(current: f32, target: f32, dt: f32, tau: f32) -> f32 {
    current + (target - current) * (1.0 - (-dt / tau).exp())
}

impl Camera {
    pub fn at_agent(&mut self, x: f64, y: f64, z: f32, yaw: f32) {
        self.focus = DVec2::new(x, y);
        self.target_focus = self.focus;
        self.focus_z = z;
        self.target_focus_z = z;
        self.yaw = yaw;
        self.target_yaw = yaw;
        self.orbit_velocity = Vec2::ZERO;
        self.pan_velocity = Vec2::ZERO;
        self.intro = 0.0;
    }

    /// A mode change keeps the place under the map's centre and starts from
    /// a top-down view: entering 3D is a continuous tilt, not a cut.
    pub fn enter_terrain(&mut self, center: DVec2, scale: f32) {
        self.focus = center;
        self.target_focus = center;
        self.distance = (256.0 * 520.0 / scale.max(32.0)).clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.target_distance = self.distance;
        self.pitch = MAX_PITCH;
        self.target_pitch = 0.82;
        self.blend = 0.0;
        self.orbit_velocity = Vec2::ZERO;
        self.pan_velocity = Vec2::ZERO;
        self.intro = INTRO_SECONDS;
    }

    pub fn leave_terrain(&mut self) {
        self.target_pitch = MAX_PITCH;
        self.orbit_velocity = Vec2::ZERO;
        self.pan_velocity = Vec2::ZERO;
        self.intro = 0.0;
    }

    /// Reset the camera to north and its normal tilt. The focused place and
    /// distance stay where the resident put them.
    pub fn reset_orientation(&mut self) {
        self.target_yaw = std::f32::consts::FRAC_PI_2;
        self.target_pitch = 0.82;
        self.orbit_velocity = Vec2::ZERO;
        self.intro = 0.0;
    }

    /// Compass bearing of the view direction, clockwise from north.
    pub fn heading_degrees(yaw: f32) -> f32 {
        (std::f32::consts::FRAC_PI_2 - yaw).to_degrees().rem_euclid(360.0)
    }

    pub fn update(&mut self, dt: f32, wants_terrain: bool) {
        let dt = dt.clamp(0.0, 0.1);
        if self.intro > 0.0 && wants_terrain {
            self.target_yaw += INTRO_YAW_RATE * dt.min(self.intro);
            self.intro = (self.intro - dt).max(0.0);
        }
        // Momentum moves the target, then the target is smoothed: the last
        // velocity of a drag stays visible for a fraction of a second.
        if self.orbit_velocity.length_sq() > 0.0001 {
            self.target_yaw += self.orbit_velocity.x * dt;
            self.target_pitch = (self.target_pitch + self.orbit_velocity.y * dt).clamp(MIN_PITCH, MAX_PITCH);
            self.orbit_velocity *= (-dt / INERTIA_TAU).exp();
        }
        if self.pan_velocity.length_sq() > 0.0001 {
            self.target_focus += DVec2::new(self.pan_velocity.x as f64, self.pan_velocity.y as f64) * dt as f64;
            self.pan_velocity *= (-dt / INERTIA_TAU).exp();
        }
        self.target_pitch = self.target_pitch.clamp(MIN_PITCH, MAX_PITCH);
        self.target_distance = self.target_distance.clamp(MIN_DISTANCE, MAX_DISTANCE);
        let k = 1.0 - (-dt / CAMERA_TAU).exp2();
        self.focus += (self.target_focus - self.focus) * k as f64;
        self.focus_z += (self.target_focus_z - self.focus_z) * k;
        self.distance = approach(self.distance, self.target_distance, dt, CAMERA_TAU);
        self.yaw += (self.target_yaw - self.yaw) * k;
        self.pitch = approach(self.pitch, self.target_pitch, dt, CAMERA_TAU);
        let wanted = if wants_terrain { 1.0 } else { 0.0 };
        self.blend = approach(self.blend, wanted, dt, BLEND_TAU);
        if (self.blend - wanted).abs() < 0.01 {
            self.blend = wanted;
        }
        if !wants_terrain && self.blend == 0.0 {
            self.pitch = MAX_PITCH;
        }
    }

    /// Fly to a place without a jump: every field keeps animating from where
    /// it is. `z` is only the point of interest, never a teleport command.
    pub fn fly_to(&mut self, x: f64, y: f64, z: f32) {
        self.target_focus = DVec2::new(x, y);
        self.target_focus_z = z;
        self.orbit_velocity = Vec2::ZERO;
        self.pan_velocity = Vec2::ZERO;
        self.intro = 0.0;
    }

    pub fn orbit(&mut self, delta: Vec2, dt: f32) {
        self.intro = 0.0;
        self.target_yaw -= delta.x * 0.0045;
        self.target_pitch = (self.target_pitch + delta.y * 0.0045).clamp(MIN_PITCH, MAX_PITCH);
        if dt > 0.001 {
            self.orbit_velocity = Vec2::new(-delta.x * 0.0045, delta.y * 0.0045) / dt;
        }
    }

    pub fn pan(&mut self, delta: Vec2, rect: Rect) {
        self.intro = 0.0;
        let b = self.basis();
        let per_pixel = self.distance * 2.0 * (FOV * 0.5).tan() / rect.height().max(1.0);
        let right = DVec2::new(b.right.x, b.right.y);
        let up = DVec2::new(b.up.x, b.up.y);
        let move_by = right * (-delta.x as f64) + up * (delta.y as f64);
        let length = move_by.length();
        let move_by = if length > 0.0001 {
            move_by / length * (per_pixel * delta.length()) as f64
        } else {
            move_by
        };
        self.target_focus += move_by;
        self.pan_velocity = Vec2::new(move_by.x as f32, move_by.y as f32) / 0.12;
    }

    pub fn zoom(&mut self, scroll: f32) {
        self.intro = 0.0;
        self.target_distance = (self.target_distance * (scroll * 0.0012).exp()).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// The flat map's zoom buttons, in the same direction.
    pub fn zoom_steps(&mut self, steps: f32) {
        self.intro = 0.0;
        self.target_distance = (self.target_distance * 0.5f32.powf(steps)).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// Whether any eased field still has to move. The caller uses this to
    /// keep egui repainting while a fly-to or a transition is in progress.
    pub fn animating(&self, wants_terrain: bool) -> bool {
        let wanted = if wants_terrain { 1.0 } else { 0.0 };
        self.intro > 0.0
            || (self.blend - wanted).abs() > 0.001
            || self.target_focus.distance_squared(self.focus) > 0.01
            || (self.target_focus_z - self.focus_z).abs() > 0.01
            || (self.target_distance - self.distance).abs() > 0.1
            || (self.target_yaw - self.yaw).abs() > 0.001
            || (self.target_pitch - self.pitch).abs() > 0.001
            || self.orbit_velocity.length_sq() > 0.001
            || self.pan_velocity.length_sq() > 0.001
    }

    /// Pixels per region at the centre: keeps the 2D zoom in step with 3D.
    pub fn equivalent_scale(&self) -> f32 {
        256.0 * 520.0 / self.distance.max(MIN_DISTANCE)
    }

    pub fn distance_range() -> std::ops::RangeInclusive<f32> {
        MIN_DISTANCE..=MAX_DISTANCE
    }

    pub fn pitch_range() -> std::ops::RangeInclusive<f32> {
        MIN_PITCH..=MAX_PITCH
    }

    fn basis(&self) -> Basis {
        let eye = self.eye();
        let target = DVec3::new(self.focus.x, self.focus.y, self.focus_z as f64);
        let forward = (target - eye).normalize();
        let right = forward.cross(DVec3::Z).normalize();
        let up = right.cross(forward).normalize();
        Basis { eye, forward, right, up }
    }

    pub fn eye(&self) -> DVec3 {
        let d = self.distance as f64;
        let cp = self.pitch.cos() as f64;
        let sp = self.pitch.sin() as f64;
        DVec3::new(
            self.focus.x - d * cp * self.yaw.cos() as f64,
            self.focus.y - d * cp * self.yaw.sin() as f64,
            self.focus_z as f64 + d * sp,
        )
    }

    /// Project a world position into the map rectangle.
    pub fn project(&self, x: f64, y: f64, z: f32, rect: Rect) -> Option<Pos2> {
        let b = self.basis();
        let v = DVec3::new(x, y, z as f64) - b.eye;
        let depth = v.dot(b.forward);
        if depth <= 1.0 {
            return None;
        }
        let f = focal(rect);
        Some(pos2(
            rect.center().x + (v.dot(b.right) / depth) as f32 * f,
            rect.center().y - (v.dot(b.up) / depth) as f32 * f,
        ))
    }

    /// Where a pointer ray meets the ground, refined against received
    /// heights. A click selects a place; it never teleports.
    pub fn pick(&self, point: Pos2, rect: Rect, mut plane_z: f32, heights: &HeightField) -> Option<DVec2> {
        let b = self.basis();
        let f = focal(rect);
        let u = (point.x - rect.center().x) / f;
        let v = -(point.y - rect.center().y) / f;
        let ray = b.forward + b.right * u as f64 + b.up * v as f64;
        if ray.z > -1e-4 {
            return None;
        }
        let mut at = None;
        for _ in 0..3 {
            let t = (plane_z as f64 - b.eye.z) / ray.z;
            if t <= 0.0 {
                return None;
            }
            let hit = b.eye + ray * t;
            at = Some(DVec2::new(hit.x, hit.y));
            plane_z = heights.height(hit.x, hit.y);
        }
        at
    }
}

struct Basis {
    eye: DVec3,
    forward: DVec3,
    right: DVec3,
    up: DVec3,
}

fn focal(rect: Rect) -> f32 {
    0.5 * rect.height().max(1.0) / (FOV * 0.5).tan()
}

fn shade(color: Color32, light: f32, alpha: f32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    Color32::from_rgba_unmultiplied(
        (r as f32 * light).clamp(0.0, 255.0) as u8,
        (g as f32 * light).clamp(0.0, 255.0) as u8,
        (b as f32 * light).clamp(0.0, 255.0) as u8,
        (alpha * 255.0).clamp(0.0, 255.0) as u8,
    )
}

/// A height snapshot reused until the region's next patch arrives. Copying a
/// whole heightmap every frame would allocate megabytes per frame in a busy
/// grid; the generation keeps the snapshot honest without borrowing `World`
/// through the whole map draw.
pub type HeightCache = HashMap<RegionHandle, (u64, Arc<Heightmap>)>;

struct RegionSample {
    origin: (u32, u32),
    size: (u32, u32),
    map: Option<Arc<Heightmap>>,
    received: f32,
    water: f32,
}

impl RegionSample {
    fn height(&self, x: f64, y: f64) -> f32 {
        let Some(map) = self.map.as_deref() else {
            return self.water;
        };
        let lx = (x - self.origin.0 as f64) * map.size_x as f64 / self.size.0 as f64;
        let ly = (y - self.origin.1 as f64) * map.size_y as f64 / self.size.1 as f64;
        if lx < 0.0 || ly < 0.0 || lx >= map.size_x as f64 || ly >= map.size_y as f64 {
            return self.water;
        }
        let patch = (ly as u32 / 16 * map.patches_x + lx as u32 / 16) as usize;
        let h = map.sample(lx as f32, ly as f32);
        if !map.patch_received.get(patch).copied().unwrap_or(false) && h.abs() <= 1e-4 {
            return self.water;
        }
        h
    }
}

/// Real heights of the visible regions, copied once per frame so the map's
/// network state stays free while the painter and the pointer use them.
pub struct HeightField {
    regions: Vec<RegionSample>,
    pub water: f32,
}

impl HeightField {
    pub fn empty() -> Self {
        Self {
            regions: Vec::new(),
            water: 0.0,
        }
    }

    pub fn new(world: &World, focus: DVec2, distance: f32, cache: &mut HeightCache) -> Self {
        let reach = (distance * 2.8).max(384.0) as f64;
        let near = |x: f64, y: f64| {
            let dx = x + 128.0 - focus.x;
            let dy = y + 128.0 - focus.y;
            dx * dx + dy * dy < reach * reach
        };
        // Connected regions own the real height patches: the map's simulator
        // list can lag behind them, and a region without a sim entry still has
        // land to draw. The map block only fills in size and remote regions.
        let mut candidates: Vec<((u32, u32), (u32, u32))> = Vec::new();
        let mut push = |origin: (u32, u32), size: (u32, u32)| {
            if !near(origin.0 as f64, origin.1 as f64) {
                return;
            }
            if let Some((_, known)) = candidates.iter_mut().find(|(key, _)| *key == origin) {
                *known = (known.0.max(size.0), known.1.max(size.1));
            } else {
                candidates.push((origin, (size.0.max(1), size.1.max(1))));
            }
        };
        for region in world.regions.values() {
            let origin = handle_to_origin(region.handle);
            let hm = &region.heightmap;
            push(origin, (hm.size_x.max(1), hm.size_y.max(1)));
        }
        for (&key, sim) in &world.map.sims {
            push((key.0 * 256, key.1 * 256), (sim.size_x.max(1), sim.size_y.max(1)));
        }
        candidates.sort_by_key(|(key, _)| {
            let dx = key.0 as f64 + 128.0 - focus.x;
            let dy = key.1 as f64 + 128.0 - focus.y;
            (dx * dx + dy * dy) as u64
        });
        candidates.truncate(MAX_REGIONS);
        let water = world.main().and_then(|r| r.info.as_ref()).map_or(0.0, |i| i.water_height);
        let mut regions = Vec::with_capacity(candidates.len());
        let mut used = HashSet::new();
        for (key, size) in candidates {
            let origin = (key.0 * 256, key.1 * 256);
            let found = world
                .regions
                .iter()
                .find_map(|(handle, region)| (handle_to_origin(region.handle) == origin).then_some((*handle, region)));
            let (map, received) = if let Some((handle, region)) = found {
                let hm = &region.heightmap;
                // Only a changed generation copies the samples; a still grid
                // frame keeps the Arc and asks the cache for the same bytes.
                let snapshot = match cache.get(&handle) {
                    Some((generation, snapshot)) if *generation == hm.generation => Arc::clone(snapshot),
                    _ => {
                        let snapshot = Arc::new(hm.clone());
                        cache.insert(handle, (hm.generation, Arc::clone(&snapshot)));
                        snapshot
                    }
                };
                used.insert(handle);
                let received = snapshot.received_fraction();
                (Some(snapshot), received)
            } else {
                (None, 0.0)
            };
            regions.push(RegionSample {
                origin,
                size,
                map,
                received,
                water,
            });
        }
        cache.retain(|handle, _| used.contains(handle));
        Self { regions, water }
    }

    pub fn height(&self, x: f64, y: f64) -> f32 {
        self.regions
            .iter()
            .find(|r| {
                x >= r.origin.0 as f64 && y >= r.origin.1 as f64 && x < (r.origin.0 + r.size.0) as f64 && y < (r.origin.1 + r.size.1) as f64
            })
            .map_or(self.water, |r| r.height(x, y))
    }

    fn coverage(&self) -> Coverage {
        let mut c = Coverage::default();
        for r in &self.regions {
            if r.received > 0.0 {
                c.with_height += 1;
                if r.received < 0.999 {
                    c.partial += 1;
                }
            } else {
                c.flat += 1;
            }
        }
        c
    }
}

/// How much of the visible grid really has height samples.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Coverage {
    pub with_height: usize,
    pub flat: usize,
    pub partial: usize,
}

/// Draw the visible regions as textured height meshes over the flat map.
/// Imagery comes from the existing tile cache; regions without height data
/// are flat, never invented. The caller fades with `Camera::blend`.
pub fn paint(
    painter: &egui::Painter,
    p: &Palette,
    tiles: &mut MapTiles,
    opts: &MapSettings,
    cam: &Camera,
    heights: &HeightField,
    rect: Rect,
) -> Coverage {
    let alpha = cam.blend;
    if alpha <= 0.0 {
        return Coverage::default();
    }
    let coverage = heights.coverage();
    let level = scale_to_level(cam.equivalent_scale());
    let cols = detail_columns(opts.world_3d_quality, cam.distance);
    let tone = if coverage.with_height > 0 { Color32::WHITE } else { p.raised };
    for source in &heights.regions {
        let (gx, gy) = (source.origin.0 / 256, source.origin.1 / 256);
        let cells_x = source.size.0.div_ceil(256).max(1);
        let cells_y = source.size.1.div_ceil(256).max(1);
        let picture = tiles.region_picture(gx, gy, cells_x, cells_y).ok();
        let mesh = build_mesh(source, picture.as_ref(), cols, cam, rect, alpha, tone, p);
        if !mesh.indices.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
        }
        // Region boundary: the same grid as the flat map, on the surface.
        let corners = [
            (source.origin.0 as f64, source.origin.1 as f64),
            ((source.origin.0 + source.size.0) as f64, source.origin.1 as f64),
            ((source.origin.0 + source.size.0) as f64, (source.origin.1 + source.size.1) as f64),
            (source.origin.0 as f64, (source.origin.1 + source.size.1) as f64),
        ];
        let projected: Option<Vec<Pos2>> = corners
            .iter()
            .map(|(x, y)| cam.project(*x, *y, source.height(*x, *y), rect))
            .collect();
        if let Some(projected) = projected {
            for i in 0..4 {
                painter.line_segment(
                    [projected[i], projected[(i + 1) % 4]],
                    Stroke::new(0.8, p.raised.gamma_multiply(alpha)),
                );
            }
        }
        if level <= DRAW_SIMINFO_THRESHOLD && source.received < 0.999 && cam.distance < 700.0 {
            let center = cam.project(
                source.origin.0 as f64 + source.size.0 as f64 * 0.5,
                source.origin.1 as f64 + source.size.1 as f64 * 0.5,
                source.height(
                    source.origin.0 as f64 + source.size.0 as f64 * 0.5,
                    source.origin.1 as f64 + source.size.1 as f64 * 0.5,
                ) + 8.0,
                rect,
            );
            if let Some(at) = center.filter(|at| rect.contains(*at)) {
                let label = if source.received > 0.0 {
                    format!("{} ({:.0}%)", tr!("ui-worldmap-3d-partial-height"), source.received * 100.0)
                } else {
                    tr!("ui-worldmap-3d-no-height").to_owned()
                };
                painter.text(
                    at,
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(11.0),
                    p.ink.gamma_multiply(alpha),
                );
            }
        }
    }
    // A visible compass pill tells the resident which way the camera looks;
    // the flat map's north-up rule still holds until the blend completes.
    if alpha > 0.25 && rect.width() > 220.0 {
        let at = pos2(rect.left() + 18.0, rect.top() + 18.0);
        let north = cam.project(cam.focus.x, cam.focus.y + 256.0, cam.focus_z, rect);
        if let Some(north) = north {
            let dir = (north - at).normalized();
            painter.line_segment([at, at + dir * 22.0], Stroke::new(2.0, p.violet_light.gamma_multiply(alpha)));
            painter.circle_filled(at + dir * 24.0, 3.0, p.violet_light.gamma_multiply(alpha));
        }
    }
    coverage
}

fn detail_columns(quality: WorldMap3dQuality, distance: f32) -> u32 {
    let max = match quality {
        WorldMap3dQuality::Low => 24,
        WorldMap3dQuality::Balanced => 48,
        WorldMap3dQuality::High => 80,
    };
    let far = (distance / 45.0).max(1.0) as u32;
    (max / far).clamp(6, max)
}

#[allow(clippy::too_many_arguments)]
fn build_mesh(
    source: &RegionSample,
    texture: Option<&egui::TextureHandle>,
    cols: u32,
    cam: &Camera,
    rect: Rect,
    alpha: f32,
    tone: Color32,
    p: &Palette,
) -> egui::Mesh {
    let cols = cols.max(2);
    let mut mesh = texture.map_or_else(egui::Mesh::default, |tex| egui::Mesh::with_texture(tex.id()));
    let width = source.size.0 as f64;
    let height = source.size.1 as f64;
    let step_x = width / cols as f64;
    let step_y = height / cols as f64;
    let light_dir = glam::Vec3::new(0.35, 0.45, 0.82).normalize();
    let row = cols + 1;
    let mut projected = Vec::with_capacity(row as usize * row as usize);
    for j in 0..=cols {
        for i in 0..=cols {
            let gx = source.origin.0 as f64 + i as f64 * step_x;
            let gy = source.origin.1 as f64 + j as f64 * step_y;
            let z = source.height(gx, gy);
            projected.push(cam.project(gx, gy, z, rect));
        }
    }
    for j in 0..=cols {
        for i in 0..=cols {
            let k = (j * row + i) as usize;
            let gx = source.origin.0 as f64 + i as f64 * step_x;
            let gy = source.origin.1 as f64 + j as f64 * step_y;
            let dhx = (source.height(gx + step_x, gy) - source.height(gx - step_x, gy)) / (2.0 * step_x) as f32;
            let dhy = (source.height(gx, gy + step_y) - source.height(gx, gy - step_y)) / (2.0 * step_y) as f32;
            let normal = glam::Vec3::new(-dhx, -dhy, 1.0).normalize();
            let lit = 0.62 + 0.38 * normal.dot(light_dir).max(0.0);
            let color = if source.received > 0.0 {
                shade(tone, lit, alpha)
            } else {
                shade(p.muted, lit, alpha * 0.85)
            };
            mesh.vertices.push(egui::epaint::Vertex {
                pos: projected[k].unwrap_or(rect.min),
                uv: egui::pos2(i as f32 / cols as f32, 1.0 - j as f32 / cols as f32),
                color: if projected[k].is_some() { color } else { Color32::TRANSPARENT },
            });
        }
    }
    let mut cells: Vec<(f64, [u32; 4])> = Vec::new();
    let eye = cam.eye();
    for j in 0..cols {
        for i in 0..cols {
            let a = (j * row + i) as usize;
            let b = a + 1;
            let c = ((j + 1) * row + i + 1) as usize;
            let d = c - 1;
            if [a, b, c, d].iter().any(|k| projected[*k].is_none()) {
                continue;
            }
            let gx = source.origin.0 as f64 + (i as f64 + 0.5) * step_x;
            let gy = source.origin.1 as f64 + (j as f64 + 0.5) * step_y;
            let center = cam.project(gx, gy, source.height(gx, gy), rect);
            let Some(center) = center else { continue };
            if !rect.expand(80.0).contains(center) {
                continue;
            }
            let view = DVec3::new(gx, gy, source.height(gx, gy) as f64) - eye;
            cells.push((view.length_squared(), [a as u32, b as u32, c as u32, d as u32]));
        }
    }
    // egui's mesh painter has no depth test: far cells first keeps the near
    // relief in front when the camera is tilted.
    cells.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, [a, b, c, d]) in cells {
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(a, c, d);
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0))
    }

    #[test]
    fn a_top_down_camera_looks_at_its_focus() {
        let mut cam = Camera {
            pitch: MAX_PITCH,
            target_pitch: MAX_PITCH,
            focus: DVec2::new(1024.0, 512.0),
            target_focus: DVec2::new(1024.0, 512.0),
            ..Default::default()
        };
        cam.update(0.016, true);
        let at = cam.project(1024.0, 512.0, cam.focus_z, rect()).expect("focus in front");
        assert!((at.x - 400.0).abs() < 0.1);
        assert!((at.y - 300.0).abs() < 0.1);
    }

    #[test]
    fn a_pointer_ray_hits_the_plane_under_the_camera() {
        let cam = Camera {
            pitch: MAX_PITCH,
            // Looking north: screen right is east, as on a flat map.
            yaw: std::f32::consts::FRAC_PI_2,
            focus: DVec2::new(256.0, 256.0),
            ..Default::default()
        };
        let field = HeightField {
            regions: Vec::new(),
            water: 0.0,
        };
        let hit = cam
            .pick(pos2(420.0, 300.0), rect(), 0.0, &field)
            .expect("a downward ray hits the ground");
        assert!(hit.x > 256.0, "the pointer is right of the centre: {hit:?}");
        assert!((hit.y - 256.0).abs() < 2.0);
    }

    #[test]
    fn the_camera_never_tips_below_the_horizon_or_past_the_zenith() {
        let mut cam = Camera::default();
        cam.orbit(Vec2::new(0.0, 10000.0), 0.016);
        assert!(cam.target_pitch <= MAX_PITCH);
        cam.orbit(Vec2::new(0.0, -10000.0), 0.016);
        assert!(cam.target_pitch >= MIN_PITCH);
        for _ in 0..100 {
            cam.zoom(-100000.0);
        }
        assert!(cam.target_distance >= MIN_DISTANCE);
        for _ in 0..100 {
            cam.zoom(100000.0);
        }
        assert!(cam.target_distance <= MAX_DISTANCE);
    }

    #[test]
    fn an_animated_fly_to_actually_moves_the_camera() {
        let mut cam = Camera {
            focus: DVec2::ZERO,
            ..Default::default()
        };
        cam.fly_to(1024.0, 512.0, 30.0);
        for _ in 0..60 {
            cam.update(0.016, true);
        }
        assert!(cam.focus.x > 900.0, "the fly moved east: {:?}", cam.focus);
        assert!((cam.focus.y - 512.0).abs() < 64.0);
    }

    #[test]
    fn the_blend_reaches_both_ends_and_stays_there() {
        let mut cam = Camera::default();
        for _ in 0..60 {
            cam.update(0.016, true);
        }
        assert_eq!(cam.blend, 1.0);
        for _ in 0..60 {
            cam.update(0.016, false);
        }
        assert_eq!(cam.blend, 0.0);
    }

    #[test]
    fn detail_follows_quality_and_distance() {
        assert!(detail_columns(WorldMap3dQuality::High, 100.0) > detail_columns(WorldMap3dQuality::Balanced, 100.0));
        assert!(detail_columns(WorldMap3dQuality::Balanced, 100.0) > detail_columns(WorldMap3dQuality::Balanced, 2000.0));
        assert!(detail_columns(WorldMap3dQuality::Low, 2000.0) >= 6);
    }

    #[test]
    fn a_region_without_a_patch_stays_at_water_height() {
        let mut map = Heightmap::new(32, 32);
        map.apply_patch(0, 0, 16, &vec![42.0; 256]);
        let source = RegionSample {
            origin: (0, 0),
            size: (256, 256),
            map: Some(Arc::new(map)),
            received: 0.25,
            water: 20.0,
        };
        assert_eq!(source.height(4.0, 4.0), 42.0);
        assert_eq!(source.height(200.0, 200.0), 20.0, "no invented relief");
    }

    #[test]
    fn a_non_flat_sample_is_real_data_even_without_its_patch_flag() {
        let mut map = Heightmap::new(32, 32);
        for y in 0..16 {
            for x in 0..16 {
                map.heights[y * 32 + x] = 42.0;
            }
        }
        let source = RegionSample {
            origin: (0, 0),
            size: (256, 256),
            map: Some(Arc::new(map)),
            received: 0.25,
            water: 20.0,
        };
        assert_eq!(source.height(4.0, 4.0), 42.0);
        assert_eq!(source.height(200.0, 200.0), 20.0);
    }

    #[test]
    fn entering_terrain_orbits_until_the_resident_takes_the_camera() {
        let mut cam = Camera::default();
        cam.enter_terrain(DVec2::ZERO, 512.0);
        assert!(cam.intro > 0.0);
        let before = cam.target_yaw;
        cam.update(0.5, true);
        assert!(cam.target_yaw > before, "the entrance turn is visible");
        cam.zoom(100.0);
        assert_eq!(cam.intro, 0.0, "a zoom owns the camera from then on");
        let held = cam.target_yaw;
        cam.update(0.5, true);
        assert_eq!(cam.target_yaw, held);
        assert!(!cam.animating(true) || cam.blend < 1.0, "no leftover intro animation");
    }

    #[test]
    fn reset_orientation_faces_north_and_keeps_the_place() {
        let mut cam = Camera::default();
        cam.enter_terrain(DVec2::new(1000.0, 2000.0), 512.0);
        cam.target_yaw = 0.0;
        cam.target_pitch = MIN_PITCH;
        cam.reset_orientation();
        assert!((cam.target_yaw - std::f32::consts::FRAC_PI_2).abs() < 0.001);
        assert!((Camera::heading_degrees(cam.target_yaw)).abs() < 0.001);
        assert_eq!(cam.intro, 0.0);
        assert_eq!(cam.target_focus, DVec2::new(1000.0, 2000.0));
        assert!((Camera::heading_degrees(0.0) - 90.0).abs() < 0.001);
    }
}
