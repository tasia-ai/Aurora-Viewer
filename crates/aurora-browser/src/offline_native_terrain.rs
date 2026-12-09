//! Fixed synthetic data only: no ingress, session, authorization or network.

use crate::{native_terrain::TerrainState, terrain_decoder, terrain_geometry};

// Emit a fixed-size synthetic flat DCT patch per cell. Values vary by cell so
// the resulting mesh demonstrates placement as well as native decoding.
fn fixture() -> Vec<u8> {
    let mut bits = Vec::new();
    let mut push = |v: u32, n: u32| {
        for byte in 0..n.div_ceil(8) {
            let count = (n - byte * 8).min(8);
            for bit in (0..count).rev() {
                bits.push(((v >> (byte * 8 + bit)) & 1) as u8);
            }
        }
    };
    for (v, n) in [(264, 16), (16, 8), (u32::from(b'L'), 8)] {
        push(v, n);
    }
    for y in 0..16 {
        for x in 0..16 {
            let h = 18.0 + ((x + y) % 4) as f32 * 0.5;
            for (v, n) in [(0x11, 8), (h.to_bits(), 32), (0, 16), ((x << 5) | y, 10), (1, 1), (0, 1)] {
                push(v, n);
            }
        }
    }
    push(97, 8);
    let mut bytes = vec![0; bits.len().div_ceil(8)];
    for (i, bit) in bits.into_iter().enumerate() {
        bytes[i / 8] |= bit << (7 - i % 8);
    }
    bytes
}

pub(crate) fn demo() -> Result<terrain_geometry::Geometry, ()> {
    let patches = terrain_decoder::decode_land_layer(b'L', &fixture());
    if patches.len() != 256 {
        return Err(());
    }
    let mut state = TerrainState::default();
    let generation = state.begin(256, 256).map_err(|_| ())?;
    for (i, patch) in patches.iter().enumerate() {
        state.apply(generation, i as u64 + 1, patch).map_err(|_| ())?;
    }
    terrain_geometry::from_staged(&state).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_decoder_to_renderer_geometry_keeps_patch_positions() {
        let geometry = demo().unwrap();
        assert_eq!(geometry.chunks.len(), 64);
        assert_eq!(geometry.vertices[0].pos, [0.0, 0.0, 18.0]);
        assert_eq!(geometry.vertices[16].pos, [16.0, 0.0, 18.5]);
        assert_eq!(geometry.vertices[16 * 33].pos, [0.0, 16.0, 18.5]);
        assert_eq!(&geometry.indices[..6], &[0, 1, 34, 0, 34, 33]);
    }

    #[test]
    fn incomplete_staging_never_becomes_preview_geometry() {
        let mut state = TerrainState::default();
        state.begin(256, 256).unwrap();
        assert!(matches!(
            terrain_geometry::from_staged(&state),
            Err(terrain_geometry::Error::IncompleteHeightfield)
        ));
        state.close();
        assert!(matches!(
            terrain_geometry::from_staged(&state),
            Err(terrain_geometry::Error::IncompleteHeightfield)
        ));
    }
}
