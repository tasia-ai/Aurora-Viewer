//! Portable placement inputs for the existing offline demo plaza.
//!
//! These are synthetic demo objects, not data from a grid or a user's cache.

/// One of the eight identical pillar/light pairs around the plaza.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pillar {
    pub column_id: u32,
    pub light_id: u32,
    pub x: f32,
    pub y: f32,
    pub violet: bool,
}

pub const CENTER: (f32, f32) = (140.0, 130.0);
pub const FLOOR_ID: u32 = 100;
pub const PILLAR_COUNT: u32 = 8;

/// Desktop demo avatar updates; these are not substitute body geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Avatar {
    pub local_id: u32,
    pub position: [f32; 2],
    pub floor_height: f32,
    pub center_above_floor: f32,
    pub yaw: f32,
    pub scale: [f32; 3],
}

pub const AVATARS: [Avatar; 2] = [
    Avatar {
        local_id: 9000,
        position: [132.0, 126.0],
        floor_height: 0.35,
        center_above_floor: 0.84,
        yaw: 0.3,
        scale: [0.45, 0.6, 1.9],
    },
    Avatar {
        local_id: 9001,
        position: [136.0, 128.5],
        floor_height: 0.35,
        center_above_floor: 0.84,
        yaw: 3.4,
        scale: [0.45, 0.6, 1.9],
    },
];

/// Dimensions and appearance of the repeated plaza prims.
pub const FLOOR_SIZE: [f32; 3] = [24.0, 24.0, 0.5];
pub const COLUMN_SIZE: [f32; 3] = [0.6, 0.6, 5.5];
pub const LIGHT_SIZE: [f32; 3] = [0.9, 0.9, 0.9];
pub const FLOOR_COLOR: [f32; 4] = [0.12, 0.13, 0.22, 1.0];
pub const VIOLET: [f32; 4] = [0.545, 0.361, 0.965, 1.0];
pub const INDIGO: [f32; 4] = [0.31, 0.275, 0.898, 1.0];
pub const TEAL: [f32; 4] = [0.369, 0.918, 0.831, 1.0];

/// Inputs to the desktop prim construction, not a replacement tessellation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub color: [f32; 4],
    pub shiny: u8,
    pub fullbright: bool,
    pub glow: f32,
}

pub const FLOOR_MATERIAL: Material = Material {
    color: FLOOR_COLOR,
    shiny: 2,
    fullbright: false,
    glow: 0.0,
};
pub const VIOLET_COLUMN_MATERIAL: Material = Material {
    color: VIOLET,
    shiny: 1,
    fullbright: false,
    glow: 0.0,
};
pub const INDIGO_COLUMN_MATERIAL: Material = Material {
    color: INDIGO,
    shiny: 1,
    fullbright: false,
    glow: 0.0,
};
pub const LIGHT_MATERIAL: Material = Material {
    color: TEAL,
    shiny: 0,
    fullbright: true,
    glow: 0.6,
};
pub const FLOOR_ABOVE_TERRAIN: f32 = 0.1;
pub const COLUMN_ABOVE_TERRAIN: f32 = 3.0;
pub const LIGHT_ABOVE_TERRAIN: f32 = 6.0;
pub const LIGHT_COLOR: [f32; 4] = [0.37, 0.92, 0.83, 1.0];
pub const LIGHT_RADIUS: f32 = 9.0;
pub const LIGHT_CUTOFF: f32 = 0.0;
pub const LIGHT_FALLOFF: f32 = 0.75;

/// Volume profiles passed to the desktop prim mesher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Cylinder,
    Sphere,
}

impl Shape {
    /// The exact volume parameters used by the desktop demo object updates.
    pub fn volume(self) -> aurora_prim::VolumeParams {
        use aurora_prim::params::{LL_PCODE_PATH_CIRCLE, LL_PCODE_PATH_LINE, LL_PCODE_PROFILE_CIRCLE, LL_PCODE_PROFILE_CIRCLE_HALF};
        let (path_curve, profile_curve) = match self {
            Self::Cylinder => (LL_PCODE_PATH_LINE, LL_PCODE_PROFILE_CIRCLE),
            Self::Sphere => (LL_PCODE_PATH_CIRCLE, LL_PCODE_PROFILE_CIRCLE_HALF),
        };
        aurora_prim::RawShape {
            path_curve,
            profile_curve,
            path_scale_x: 100,
            path_scale_y: 100,
            ..Default::default()
        }
        .to_params()
    }

    /// The native scene's procedural volume, retaining its individual TE faces.
    #[allow(dead_code)] // The browser consumes this shared construction.
    pub fn mesh(self, lod: u8) -> aurora_prim::VolumeMesh {
        aurora_prim::volume::generate_volume_lod(&self.volume(), lod)
    }
}

pub const FLOOR_SHAPE: Shape = Shape::Cylinder;
pub const COLUMN_SHAPE: Shape = Shape::Cylinder;
pub const LIGHT_SHAPE: Shape = Shape::Sphere;

/// One desktop plaza volume and its unchanged texture-entry inputs.
#[allow(dead_code)] // The browser consumes these shared instances.
pub struct VolumeInstance {
    pub local_id: u32,
    pub position: [f32; 3],
    pub scale: [f32; 3],
    pub material: Material,
    pub mesh: aurora_prim::VolumeMesh,
}

/// Build the plaza's real unit-space volumes at one native LOD. The caller
/// supplies the same terrain height at CENTER used by the desktop demo.
#[allow(dead_code)] // The desktop feeds the same inputs through object updates.
pub fn volumes(terrain_height: f32, lod: u8) -> Vec<VolumeInstance> {
    let cylinder = Shape::Cylinder.mesh(lod);
    let sphere = Shape::Sphere.mesh(lod);
    let mut result = Vec::with_capacity(1 + PILLAR_COUNT as usize * 2);
    result.push(VolumeInstance {
        local_id: FLOOR_ID,
        position: [CENTER.0, CENTER.1, terrain_height + FLOOR_ABOVE_TERRAIN],
        scale: FLOOR_SIZE,
        material: FLOOR_MATERIAL,
        mesh: cylinder.clone(),
    });
    for pillar in pillars() {
        result.push(VolumeInstance {
            local_id: pillar.column_id,
            position: [pillar.x, pillar.y, terrain_height + COLUMN_ABOVE_TERRAIN],
            scale: COLUMN_SIZE,
            material: if pillar.violet {
                VIOLET_COLUMN_MATERIAL
            } else {
                INDIGO_COLUMN_MATERIAL
            },
            mesh: cylinder.clone(),
        });
        result.push(VolumeInstance {
            local_id: pillar.light_id,
            position: [pillar.x, pillar.y, terrain_height + LIGHT_ABOVE_TERRAIN],
            scale: LIGHT_SIZE,
            material: LIGHT_MATERIAL,
            mesh: sphere.clone(),
        });
    }
    result
}

/// Default AgentMovementComplete inputs, before the viewer's camera controller.
pub const START_POSITION: [f32; 2] = [132.0, 126.0];
pub const START_FLOOR_ABOVE_TERRAIN: f32 = 0.35;
pub const START_CENTER_ABOVE_FLOOR: f32 = 0.84;
pub const START_LOOK: [f32; 3] = [0.8, 0.4, 0.0];

/// Placement order and IDs match the desktop demo's original object updates.
pub fn pillars() -> impl Iterator<Item = Pillar> {
    (0..PILLAR_COUNT).map(|k| {
        let a = k as f32 / 8.0 * std::f32::consts::TAU;
        Pillar {
            column_id: FLOOR_ID + 1 + k * 2,
            light_id: FLOOR_ID + 2 + k * 2,
            x: CENTER.0 + a.cos() * 10.0,
            y: CENTER.1 + a.sin() * 10.0,
            violet: k % 2 == 0,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_plaza_ids_and_positions_are_stable() {
        let pillars: Vec<_> = pillars().collect();
        assert_eq!(pillars.len(), 8);
        assert_eq!((pillars[0].column_id, pillars[0].light_id), (101, 102));
        assert_eq!((pillars[7].column_id, pillars[7].light_id), (115, 116));
        assert_eq!((pillars[0].x, pillars[0].y), (150.0, 130.0));
        assert!(pillars.iter().enumerate().all(|(i, p)| p.violet == (i % 2 == 0)));
    }

    #[test]
    fn desktop_avatar_and_plaza_geometry_inputs_are_stable() {
        assert_eq!(AVATARS[0].local_id, 9000);
        assert_eq!(AVATARS[1].position, [136.0, 128.5]);
        assert_eq!(AVATARS[1].yaw, 3.4);
        assert_eq!(AVATARS[0].scale, [0.45, 0.6, 1.9]);
        assert_eq!(FLOOR_SIZE, [24.0, 24.0, 0.5]);
        assert_eq!(COLUMN_SIZE, [0.6, 0.6, 5.5]);
        assert_eq!(LIGHT_SIZE, [0.9; 3]);
    }

    #[test]
    fn desktop_material_and_movement_inputs_are_preserved() {
        assert_eq!((FLOOR_MATERIAL.shiny, FLOOR_MATERIAL.fullbright), (2, false));
        assert_eq!((VIOLET_COLUMN_MATERIAL.color, INDIGO_COLUMN_MATERIAL.color), (VIOLET, INDIGO));
        assert_eq!((LIGHT_MATERIAL.fullbright, LIGHT_MATERIAL.glow), (true, 0.6));
        assert_eq!((LIGHT_RADIUS, LIGHT_CUTOFF, LIGHT_FALLOFF), (9.0, 0.0, 0.75));
        assert_eq!((FLOOR_ABOVE_TERRAIN, COLUMN_ABOVE_TERRAIN, LIGHT_ABOVE_TERRAIN), (0.1, 3.0, 6.0));
        assert_eq!(
            (FLOOR_SHAPE, COLUMN_SHAPE, LIGHT_SHAPE),
            (Shape::Cylinder, Shape::Cylinder, Shape::Sphere)
        );
        assert_eq!(START_POSITION, [132.0, 126.0]);
        assert_eq!(START_LOOK, [0.8, 0.4, 0.0]);
    }

    #[test]
    fn plaza_meshes_use_the_native_volume_mesher_and_keep_faces() {
        for shape in [Shape::Cylinder, Shape::Sphere] {
            for lod in 0..4 {
                let mesh = shape.mesh(lod);
                assert_eq!(
                    mesh,
                    aurora_prim::generate_volume(&shape.volume(), aurora_prim::volume::DETAIL_SCALES[lod as usize])
                );
                assert!(mesh.triangle_count() > 0);
                assert!(mesh.faces.iter().any(|face| !face.indices.is_empty()));
                for face in &mesh.faces {
                    assert_eq!(face.positions.len(), face.normals.len());
                    assert_eq!(face.positions.len(), face.uvs.len());
                    assert!(face.indices.iter().all(|index| usize::from(*index) < face.positions.len()));
                }
            }
        }
        let instances = volumes(20.0, 3);
        assert_eq!(instances.len(), 17);
        assert_eq!(
            (instances[0].local_id, instances[0].position, instances[0].material),
            (100, [140.0, 130.0, 20.1], FLOOR_MATERIAL)
        );
        assert_eq!((instances[1].local_id, instances[1].material), (101, VIOLET_COLUMN_MATERIAL));
        assert_eq!((instances[2].local_id, instances[2].material), (102, LIGHT_MATERIAL));
        assert_eq!(instances[16].local_id, 116);
    }
}
