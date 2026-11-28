//! Live land and water mask for the spherical World Map.
//!
//! The globe does not invent continents. A region the grid reported is land;
//! a slot the grid reported as absent is water; a connected region whose
//! terrain patches arrived is shaded by those heights only. Everything else
//! stays unknown and is drawn as ocean by the GPU. The mask is a viewer-local
//! texture: no byte of it is sent back to the grid or written into an asset.

use crate::world::World;
use crate::world::terrain::Heightmap;
use aurora_net::origin_to_handle;
use egui::{Color32, ColorImage};
use std::sync::Arc;

/// One texel per 8 m at the closest footprint, coarse enough to redraw only
/// when grid data or the visible footprint actually changes.
const SIZE: u32 = 256;
const MIN_HALF: f64 = 1536.0;
const MAX_HALF: f64 = 8192.0;
/// Only regions near the camera contribute to the footprint size.
const NEAR: f64 = 8192.0;

#[derive(Clone, Copy)]
enum Kind<'a> {
    /// A region the map server said exists.
    Sim {
        agents: u8,
        water: f32,
        size_m: [f64; 2],
        height: Option<&'a Heightmap>,
    },
    /// A slot explicitly reported as having no region.
    Void,
}

#[derive(Clone, Copy)]
struct Shape<'a> {
    /// South-west and north-east corners, in grid metres.
    rect: [f64; 4],
    kind: Kind<'a>,
}

/// A cached raster. `version` changes only when a new raster is uploaded to
/// the renderer, never when the camera merely moves inside the footprint.
pub struct Cache {
    center: [f64; 2],
    half: f64,
    data: u64,
    version: u64,
    image: Arc<ColorImage>,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            center: [f64::MAX, f64::MAX],
            half: 0.0,
            data: u64::MAX,
            version: 0,
            image: Arc::new(ColorImage::new(
                [SIZE as usize, SIZE as usize],
                vec![Color32::TRANSPARENT; (SIZE * SIZE) as usize],
            )),
        }
    }
}

/// What the renderer needs: pixels, their grid footprint and an upload stamp.
pub struct MaskView {
    pub image: Arc<ColorImage>,
    pub center: [f32; 2],
    pub half_extent: f32,
    pub version: u64,
}

/// Build the mask covering the camera's current grid neighbourhood. A sparse
/// grid keeps a usable close-up footprint; a busy one expands up to eight
/// kilometres without lowering the texel size below eight metres.
pub fn surface(world: &World, focus: [f64; 2], cache: &mut Cache) -> MaskView {
    let half = footprint_half(world, focus);
    let shift = (cache.center[0] - focus[0]).abs().max((cache.center[1] - focus[1]).abs());
    let moved = !cache.half.is_finite() || (half - cache.half).abs() > cache.half * 0.02 || shift > cache.half * 0.125;

    let mut shapes = Vec::new();
    let mut data = 0u64;
    let min_x = focus[0] - half;
    let min_y = focus[1] - half;
    let max_x = focus[0] + half;
    let max_y = focus[1] + half;

    let mut sims: Vec<_> = world.map.sims.iter().collect();
    sims.sort_by_key(|(key, _)| **key);
    for (key, sim) in sims {
        let ox = key.0 as f64 * 256.0;
        let oy = key.1 as f64 * 256.0;
        let sx = sim.size_x.max(16) as f64;
        let sy = sim.size_y.max(16) as f64;
        if ox + sx < min_x || ox > max_x || oy + sy < min_y || oy > max_y {
            continue;
        }
        let height = world.regions.get(&origin_to_handle(key.0 * 256, key.1 * 256)).map(|r| &r.heightmap);
        hash(&mut data, key.0 as u64);
        hash(&mut data, key.1 as u64);
        hash(&mut data, sim.access as u64);
        hash(&mut data, sim.agents as u64);
        hash(&mut data, sim.water_height as u64);
        hash(&mut data, sim.size_x as u64);
        hash(&mut data, sim.size_y as u64);
        hash(&mut data, height.map_or(0, |h| h.generation));
        shapes.push(Shape {
            rect: [ox, oy, ox + sx, oy + sy],
            kind: Kind::Sim {
                agents: sim.agents,
                water: sim.water_height as f32,
                size_m: [sx, sy],
                height,
            },
        });
    }
    let mut voids: Vec<_> = world
        .map
        .null_sims
        .iter()
        .filter(|(x, y)| {
            let ox = *x as f64 * 256.0;
            let oy = *y as f64 * 256.0;
            ox + 256.0 >= min_x && ox <= max_x && oy + 256.0 >= min_y && oy <= max_y
        })
        .copied()
        .collect();
    voids.sort();
    for (x, y) in &voids {
        hash(&mut data, u64::from(*x));
        hash(&mut data, u64::from(*y));
        let ox = *x as f64 * 256.0;
        let oy = *y as f64 * 256.0;
        shapes.push(Shape {
            rect: [ox, oy, ox + 256.0, oy + 256.0],
            kind: Kind::Void,
        });
    }
    // Explicit water is painted first; a later sim reply supersedes a stale
    // null-sim flag for the same slot.
    shapes.sort_by_key(|s| match s.kind {
        Kind::Void => 0,
        Kind::Sim { .. } => 1,
    });

    if moved || data != cache.data {
        cache.image = Arc::new(rasterize(&shapes, focus, half));
        cache.center = focus;
        cache.half = half;
        cache.data = data;
        cache.version = cache.version.wrapping_add(1);
    }
    // A sub-threshold move reuses the raster, so its uniform must describe
    // the cached footprint, not the new camera position.
    MaskView {
        image: cache.image.clone(),
        center: [cache.center[0] as f32, cache.center[1] as f32],
        half_extent: cache.half as f32,
        version: cache.version,
    }
}

fn footprint_half(world: &World, focus: [f64; 2]) -> f64 {
    let mut reach = 0.0f64;
    for (key, sim) in &world.map.sims {
        let ox = key.0 as f64 * 256.0;
        let oy = key.1 as f64 * 256.0;
        if (ox - focus[0]).abs() > NEAR || (oy - focus[1]).abs() > NEAR {
            continue;
        }
        reach = reach
            .max((ox + sim.size_x as f64 - focus[0]).abs())
            .max((oy + sim.size_y as f64 - focus[1]).abs());
    }
    (reach * 1.2).clamp(MIN_HALF, MAX_HALF)
}

fn hash(into: &mut u64, value: u64) {
    *into = (*into ^ value).wrapping_mul(0x0010_0000_01B3);
}

/// R,G,B,A: land flag, elevation, occupancy or water depth, known coverage.
/// Unknown pixels are transparent so the shader keeps its ocean backdrop.
fn rasterize(shapes: &[Shape<'_>], center: [f64; 2], half: f64) -> ColorImage {
    let mut pixels = vec![Color32::from_rgba_unmultiplied(12, 38, 74, 0); (SIZE * SIZE) as usize]; // theme-guard: content — transparent texel means unknown grid space
    let step = half * 2.0 / SIZE as f64;
    let min_x = center[0] - half;
    let max_y = center[1] + half;
    for shape in shapes {
        let x0 = ((shape.rect[0] - min_x) / step).floor().max(0.0) as usize;
        let x1 = ((shape.rect[2] - min_x) / step).ceil().min(SIZE as f64) as usize;
        let y0 = ((max_y - shape.rect[3]) / step).floor().max(0.0) as usize;
        let y1 = ((max_y - shape.rect[1]) / step).ceil().min(SIZE as f64) as usize;
        for py in y0..y1 {
            let gy = max_y - (py as f64 + 0.5) * step;
            for px in x0..x1 {
                let gx = min_x + (px as f64 + 0.5) * step;
                let color = match shape.kind {
                    Kind::Void => Color32::from_rgba_unmultiplied(0, 0, 90, 150), // theme-guard: content — a reported empty slot is water, not interface chrome
                    Kind::Sim {
                        agents,
                        water,
                        size_m,
                        height,
                        ..
                    } => {
                        let real = height.and_then(|map| {
                            let lx = ((gx - shape.rect[0]) * map.size_x as f64 / size_m[0]).floor() as u32;
                            let ly = ((gy - shape.rect[1]) * map.size_y as f64 / size_m[1]).floor() as u32;
                            map.received_height(lx, ly)
                        });
                        let land = real.is_none_or(|h| h >= water);
                        let elevation = real.map_or(0.45, |h| ((h - water) / 120.0).clamp(0.0, 1.0));
                        let depth = real.map_or(0.0, |h| ((water - h) / 30.0).clamp(0.0, 1.0));
                        let blue = if land { agents.min(15) * 17 } else { (depth * 255.0) as u8 };
                        Color32::from_rgba_unmultiplied(
                            if land { 255 } else { 0 },
                            (elevation * 255.0) as u8,
                            blue,
                            if land { 255 } else { 170 },
                        )
                    }
                };
                pixels[py * SIZE as usize + px] = color;
            }
        }
    }
    let mut image = ColorImage::new([SIZE as usize, SIZE as usize], vec![Color32::TRANSPARENT; (SIZE * SIZE) as usize]);
    image.pixels = pixels;
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(image: &ColorImage, grid: [f64; 2], center: [f64; 2], half: f64) -> Color32 {
        let step = half * 2.0 / SIZE as f64;
        let px = ((grid[0] - (center[0] - half)) / step) as usize;
        let py = ((center[1] + half - grid[1]) / step) as usize;
        image.pixels[py * SIZE as usize + px]
    }

    #[test]
    fn a_reported_region_is_land_and_an_absent_slot_is_water() {
        let shapes = [
            Shape {
                rect: [0.0, 0.0, 256.0, 256.0],
                kind: Kind::Sim {
                    agents: 2,
                    water: 20.0,
                    size_m: [256.0, 256.0],
                    height: None,
                },
            },
            Shape {
                rect: [256.0, 0.0, 512.0, 256.0],
                kind: Kind::Void,
            },
        ];
        let image = rasterize(&shapes, [256.0, 128.0], 512.0);
        let land = find(&image, [128.0, 128.0], [256.0, 128.0], 512.0);
        let water = find(&image, [384.0, 128.0], [256.0, 128.0], 512.0);
        let unknown = find(&image, [700.0, -300.0], [256.0, 128.0], 512.0);
        assert_eq!(land.r(), 255);
        assert_eq!(land.a(), 255);
        assert_eq!(water.r(), 0);
        assert_eq!(water.a(), 150);
        assert_eq!(unknown.a(), 0);
    }

    #[test]
    fn a_small_move_reuses_the_cached_footprint_and_its_centre() {
        let world = World::new(std::sync::Arc::new(crate::scene::avatar::AvatarLibrary::load()));
        let mut cache = Cache::default();
        let first = surface(&world, [256_000.0, 256_000.0], &mut cache);
        let near = surface(&world, [256_020.0, 256_000.0], &mut cache);
        assert_eq!(near.version, first.version, "a sub-threshold move must not upload again");
        assert_eq!(near.center, first.center, "the uniform must describe the cached raster");
        let far = surface(&world, [257_000.0, 256_000.0], &mut cache);
        assert_eq!(far.version, first.version + 1);
        assert_eq!(far.center, [257_000.0, 256_000.0]);
    }

    #[test]
    fn real_heights_classify_water_without_inventing_terrain() {
        let mut map = Heightmap::new(16, 16);
        map.apply_patch(0, 0, 16, &vec![2.0; 256]);
        let shapes = [Shape {
            rect: [0.0, 0.0, 256.0, 256.0],
            kind: Kind::Sim {
                agents: 0,
                water: 20.0,
                size_m: [256.0, 256.0],
                height: Some(&map),
            },
        }];
        let center = [128.0, 128.0];
        let image = rasterize(&shapes, center, 256.0);
        let cell = find(&image, [128.0, 128.0], center, 256.0);
        assert_eq!(cell.r(), 0);
        assert!(cell.b() > 0, "the received depth must be visible");
    }
}
