//! Offline demo terrain geometry. This is not the desktop terrain material pass.
//!
//! Matches `world::terrain::build_chunk`'s grid, winding, clamped outer
//! boundary and `terrain_normal` diagonal stencil. The compact preview uses
//! region-space UVs instead of the desktop terrain shader's composition UVs.

use aurora_render::types::Vertex;
use glam::Vec3;

use crate::demo_terrain::{TerrainOptions, patch};

const SIZE: usize = 256;
const PATCH: usize = 16;
const CHUNK: usize = 32;

/// One desktop-sized chunk, with absolute indices and a region-space AABB.
pub struct Chunk {
    pub first_index: u32,
    pub index_count: u32,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

pub struct Geometry {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    NonFiniteHeight,
}

/// Assemble all 256 desktop demo patches before calculating boundary normals.
pub fn generate(options: TerrainOptions) -> Result<Geometry, Error> {
    let mut heights = vec![0.0; SIZE * SIZE];
    for py in 0..SIZE / PATCH {
        for px in 0..SIZE / PATCH {
            let values = patch(px as u32, py as u32, options).ok_or(Error::NonFiniteHeight)?;
            if values.iter().any(|v| !v.is_finite()) {
                return Err(Error::NonFiniteHeight);
            }
            for y in 0..PATCH {
                let dst = (py * PATCH + y) * SIZE + px * PATCH;
                heights[dst..dst + PATCH].copy_from_slice(&values[y * PATCH..(y + 1) * PATCH]);
            }
        }
    }
    Ok(mesh(&heights))
}

fn mesh(heights: &[f32]) -> Geometry {
    let height = |x: i32, y: i32| heights[y.clamp(0, SIZE as i32 - 1) as usize * SIZE + x.clamp(0, SIZE as i32 - 1) as usize];
    let mut geometry = Geometry {
        vertices: Vec::new(),
        indices: Vec::new(),
        chunks: Vec::new(),
    };
    for cy in 0..SIZE / CHUNK {
        for cx in 0..SIZE / CHUNK {
            let base = geometry.vertices.len() as u32;
            let first_index = geometry.indices.len() as u32;
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for j in 0..=CHUNK {
                for i in 0..=CHUNK {
                    let x = (cx * CHUNK + i) as i32;
                    let y = (cy * CHUNK + j) as i32;
                    let p = Vec3::new(x as f32, y as f32, height(x, y));
                    let sw = height(x - 2, y - 2);
                    let se = height(x + 2, y - 2);
                    let nw = height(x - 2, y + 2);
                    let ne = height(x + 2, y + 2);
                    let normal = Vec3::new(sw + nw - se - ne, sw + se - nw - ne, 8.0).normalize_or(Vec3::Z);
                    min = min.min(p);
                    max = max.max(p);
                    geometry.vertices.push(Vertex::new(
                        p.to_array(),
                        normal.to_array(),
                        [x as f32 / SIZE as f32, y as f32 / SIZE as f32],
                    ));
                }
            }
            for j in 0..CHUNK {
                for i in 0..CHUNK {
                    let a = base + (j * (CHUNK + 1) + i) as u32;
                    let b = a + 1;
                    let c = a + (CHUNK + 1) as u32;
                    let d = c + 1;
                    geometry.indices.extend_from_slice(&[a, b, d, a, d, c]);
                }
            }
            geometry.chunks.push(Chunk {
                first_index,
                index_count: geometry.indices.len() as u32 - first_index,
                min: min.to_array(),
                max: max.to_array(),
            });
        }
    }
    geometry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_patches_form_bounded_desktop_winding_and_continuous_chunks() {
        let options = TerrainOptions::default();
        let mesh = generate(options).unwrap();
        assert_eq!(mesh.chunks.len(), 64);
        assert_eq!(mesh.vertices.len(), 64 * 33 * 33);
        assert_eq!(mesh.indices.len(), 64 * 32 * 32 * 6);
        assert_eq!(&mesh.indices[..6], &[0, 1, 34, 0, 34, 33]);
        assert_eq!(mesh.vertices[16].pos[2], patch(1, 0, options).unwrap()[0]);
        for chunk in &mesh.chunks {
            for &index in &mesh.indices[chunk.first_index as usize..(chunk.first_index + chunk.index_count) as usize] {
                let vertex = &mesh.vertices[index as usize];
                for axis in 0..3 {
                    assert!((chunk.min[axis]..=chunk.max[axis]).contains(&vertex.pos[axis]));
                }
            }
        }
        for y in 0..=CHUNK {
            let left = &mesh.vertices[y * 33 + 32];
            let right = &mesh.vertices[33 * 33 + y * 33];
            assert_eq!(left.pos, right.pos);
            assert_eq!(left.normal, right.normal);
            assert_eq!(left.uv, right.uv);
        }
        assert_eq!(mesh.vertices.last().unwrap().uv, [1.0, 1.0]);
    }

    #[test]
    fn flat_plane_and_invalid_altitude() {
        let mesh = mesh(&vec![4.0; SIZE * SIZE]);
        assert_eq!(
            mesh.vertices[0].normal,
            Vertex::new([0.0, 0.0, 4.0], [0.0, 0.0, 1.0], [0.0, 0.0]).normal
        );
        assert!(matches!(
            generate(TerrainOptions {
                altitude: f32::NAN,
                ..Default::default()
            }),
            Err(Error::NonFiniteHeight)
        ));
    }
}
