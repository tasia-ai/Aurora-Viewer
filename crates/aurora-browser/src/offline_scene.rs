//! A complete synthetic preview input, not a network world or session.
//!
//! Build both components before handing anything to the renderer. In particular,
//! a failed terrain conversion must not leave a partially uploaded plaza that
//! could be mistaken for a complete world.

use crate::{demo_plaza, demo_terrain, plaza_geometry, terrain_geometry};

pub struct Scene {
    pub plaza: plaza_geometry::Geometry,
    pub terrain: terrain_geometry::Geometry,
    pub draws: Vec<Draw>,
}

/// Renderer-independent draw data, also available to native scene tests.
pub struct Draw {
    pub first_index: u32,
    pub index_count: u32,
    pub model: [[f32; 4]; 4],
    pub color: [f32; 4],
    pub fullbright: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Plaza(plaza_geometry::Error),
    Terrain(terrain_geometry::Error),
    InvalidMaterial,
    EmptyPlaza,
}

/// Only the built-in desktop demo inputs are accepted; no asset or grid input.
pub fn demo() -> Result<Scene, Error> {
    assemble(&demo_plaza::volumes(20.0, 3), demo_terrain::TerrainOptions::default())
}

fn assemble(instances: &[demo_plaza::VolumeInstance], terrain: demo_terrain::TerrainOptions) -> Result<Scene, Error> {
    let plaza = plaza_geometry::convert(instances).map_err(Error::Plaza)?;
    if plaza.faces.is_empty() || plaza.faces.iter().any(|face| face.index_count == 0) {
        return Err(Error::EmptyPlaza);
    }
    let draws = plaza
        .faces
        .iter()
        .map(|face| {
            // The compact plaza pipeline is opaque; do not upload a scene
            // whose transparency would be rejected only after GPU allocation.
            if face.material.color[3] != 1.0 || face.material.color.iter().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)) {
                return Err(Error::InvalidMaterial);
            }
            Ok(Draw {
                first_index: face.first_index,
                index_count: face.index_count,
                model: face.model,
                color: face.material.color,
                fullbright: face.material.fullbright,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let terrain = terrain_geometry::generate(terrain).map_err(Error::Terrain)?;
    Ok(Scene { plaza, terrain, draws })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_snapshot_contains_both_renderer_inputs_and_matching_draws() {
        let scene = demo().expect("synthetic scene");
        assert!(!scene.plaza.vertices.is_empty());
        assert!(!scene.terrain.vertices.is_empty());
        assert_eq!(scene.draws.len(), scene.plaza.faces.len());
        for (draw, face) in scene.draws.iter().zip(&scene.plaza.faces) {
            assert_eq!(draw.first_index, face.first_index);
            assert_eq!(draw.index_count, face.index_count);
            assert_eq!(draw.model, face.model);
            assert_eq!(draw.color, face.material.color);
            assert_eq!(draw.fullbright, face.material.fullbright);
        }
    }

    #[test]
    fn invalid_plaza_or_material_rejects_the_whole_snapshot() {
        assert!(matches!(
            assemble(&[], demo_terrain::TerrainOptions::default()),
            Err(Error::EmptyPlaza)
        ));
        let mut instances = demo_plaza::volumes(20.0, 3);
        instances[0].scale[0] = 0.0;
        assert!(matches!(
            assemble(&instances, demo_terrain::TerrainOptions::default()),
            Err(Error::Plaza(plaza_geometry::Error::InvalidTransform))
        ));
        instances[0].scale[0] = 1.0;
        instances[0].material.color[0] = f32::NAN;
        assert!(matches!(
            assemble(&instances, demo_terrain::TerrainOptions::default()),
            Err(Error::InvalidMaterial)
        ));
        instances[0].material.color = [0.5, 0.5, 0.5, 0.5];
        assert!(matches!(
            assemble(&instances, demo_terrain::TerrainOptions::default()),
            Err(Error::InvalidMaterial)
        ));
    }

    #[test]
    fn invalid_terrain_rejects_the_whole_snapshot() {
        let instances = demo_plaza::volumes(20.0, 3);
        let options = demo_terrain::TerrainOptions {
            altitude: f32::NAN,
            ..Default::default()
        };
        assert!(matches!(
            assemble(&instances, options),
            Err(Error::Terrain(terrain_geometry::Error::NonFiniteHeight))
        ));
    }
}
