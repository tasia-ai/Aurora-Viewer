//! CPU-side conversion only: this does not submit or render the plaza.
//!
//! The compact opaque shader consumes object-space positions, packed normals
//! and UVs, then applies the draw record's model matrix. It does not consume
//! tangents or the other material channels.

use aurora_render::types::Vertex;
use glam::{Mat4, Vec3};

use crate::demo_plaza::{Material, VolumeInstance};

/// One texture-entry face, with absolute indices into `Geometry::vertices`.
pub struct Face {
    pub local_id: u32,
    pub face_index: usize,
    pub first_index: u32,
    pub index_count: u32,
    pub model: [[f32; 4]; 4],
    pub material: Material,
}

#[derive(Default)]
pub struct Geometry {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub faces: Vec<Face>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidAttributes,
    InvalidIndex,
    IndexOverflow,
    InvalidTransform,
}

fn checked_end(start: usize, count: usize) -> Result<u32, Error> {
    u32::try_from(start.checked_add(count).ok_or(Error::IndexOverflow)?).map_err(|_| Error::IndexOverflow)
}

/// Convert each native mesher face without changing winding or texture coordinates.
/// The returned model must be used as the corresponding shader draw record model.
pub fn convert(instances: &[VolumeInstance]) -> Result<Geometry, Error> {
    let mut result = Geometry::default();
    for instance in instances {
        let scale = Vec3::from_array(instance.scale);
        let position = Vec3::from_array(instance.position);
        if !scale.is_finite() || !position.is_finite() || scale.min_element() <= 0.0 {
            return Err(Error::InvalidTransform);
        }
        let model = Mat4::from_scale_rotation_translation(scale, glam::Quat::IDENTITY, position).to_cols_array_2d();
        for (face_index, face) in instance.mesh.faces.iter().enumerate() {
            let count = face.positions.len();
            if count != face.normals.len()
                || count != face.uvs.len()
                || face
                    .positions
                    .iter()
                    .flatten()
                    .chain(face.normals.iter().flatten())
                    .chain(face.uvs.iter().flatten())
                    .any(|x| !x.is_finite())
                || face.indices.len() % 3 != 0
            {
                return Err(Error::InvalidAttributes);
            }
            if face.indices.iter().any(|&i| usize::from(i) >= count) {
                return Err(Error::InvalidIndex);
            }
            let base = u32::try_from(result.vertices.len()).map_err(|_| Error::IndexOverflow)?;
            checked_end(result.vertices.len(), count)?;
            let first_index = u32::try_from(result.indices.len()).map_err(|_| Error::IndexOverflow)?;
            checked_end(result.indices.len(), face.indices.len())?;
            let index_count = u32::try_from(face.indices.len()).map_err(|_| Error::IndexOverflow)?;
            result.vertices.extend(
                face.positions
                    .iter()
                    .zip(&face.normals)
                    .zip(&face.uvs)
                    .map(|((&pos, &normal), &uv)| Vertex::new(pos, normal, uv)),
            );
            result.indices.extend(face.indices.iter().map(|&i| base + u32::from(i)));
            result.faces.push(Face {
                local_id: instance.local_id,
                face_index,
                first_index,
                index_count,
                model,
                material: instance.material,
            });
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaza_conversion_preserves_faces_vertices_indices_and_transforms() {
        let instances = crate::demo_plaza::volumes(20.0, 3);
        let geometry = convert(&instances).expect("native plaza converts");
        let mut vertex_base = 0usize;
        let mut face_cursor = 0usize;
        for instance in &instances {
            for (face_index, source) in instance.mesh.faces.iter().enumerate() {
                let face = &geometry.faces[face_cursor];
                assert_eq!(
                    (face.local_id, face.face_index, face.material),
                    (instance.local_id, face_index, instance.material)
                );
                assert_eq!(face.index_count as usize, source.indices.len());
                let model = Mat4::from_cols_array_2d(&face.model);
                for (i, ((pos, normal), uv)) in source.positions.iter().zip(&source.normals).zip(&source.uvs).enumerate() {
                    let vertex = &geometry.vertices[vertex_base + i];
                    assert_eq!(vertex.pos, *pos);
                    assert_eq!(vertex.uv, *uv);
                    assert_eq!(vertex.normal, Vertex::new(*pos, *normal, *uv).normal);
                    let expected = Vec3::from_array(*pos) * Vec3::from_array(instance.scale) + Vec3::from_array(instance.position);
                    assert!((model.transform_point3(Vec3::from_array(*pos)) - expected).length() < 0.0001);
                }
                let start = face.first_index as usize;
                for (actual, source_index) in geometry.indices[start..start + source.indices.len()].iter().zip(&source.indices) {
                    assert_eq!(*actual as usize, vertex_base + usize::from(*source_index));
                }
                vertex_base += source.positions.len();
                face_cursor += 1;
            }
        }
        assert_eq!(vertex_base, geometry.vertices.len());
        assert_eq!(face_cursor, geometry.faces.len());
        assert!(!geometry.indices.is_empty());
    }

    #[test]
    fn malformed_mesh_and_overflow_are_rejected() {
        let mut instances = crate::demo_plaza::volumes(20.0, 0);
        instances[0].mesh.faces[0].indices.push(u16::MAX);
        assert!(matches!(convert(&instances), Err(Error::InvalidAttributes)));
        instances[0].mesh.faces[0].indices.extend([u16::MAX, u16::MAX]);
        assert!(matches!(convert(&instances), Err(Error::InvalidIndex)));
        assert_eq!(checked_end(u32::MAX as usize, 1), Err(Error::IndexOverflow));
        assert_eq!(checked_end(usize::MAX, 1), Err(Error::IndexOverflow));
        instances[0].scale[0] = 0.0;
        assert!(matches!(convert(&instances), Err(Error::InvalidTransform)));
    }
}
