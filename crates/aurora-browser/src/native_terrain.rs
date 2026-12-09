//! Disconnected staging of native decoded terrain, not an authorization boundary.
//!
//! The caller must enforce session and data-sharing permissions before opening a
//! generation, and must deliver an increasing sequence from one ordered ingress.
//! Tokens prevent old queued work from crossing revocation or region transitions.
//! No assets, identifiers, network, browser ABI or rendering are involved.

use crate::terrain_decoder::TerrainPatch;
use std::sync::atomic::{AtomicU64, Ordering};

const CELL: usize = 16;
const MAX_SIDE: u32 = 1024;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generation(u64);

struct Cell {
    sequence: u64,
    heights: Box<[f32; CELL * CELL]>,
}

/// One bounded region, closed by default. This is not a permission authority.
#[derive(Default)]
pub struct TerrainState {
    generation: u64,
    dimensions: Option<(usize, usize)>,
    cells: Vec<Option<Cell>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    ClosedOrStale,
    GenerationExhausted,
    UnsupportedRegion,
    UnsupportedPatch,
    InvalidPatch,
    InvalidSequence,
}

/// Numbers of 16m cells changed and retained from newer or equal updates.
#[derive(Debug, PartialEq, Eq)]
pub struct ApplyStatus {
    pub updated: usize,
    pub retained: usize,
}

impl TerrainState {
    /// Begin a new session/region/grant generation, discarding the old one.
    /// Call only after the actual permission authority permits this operation.
    pub fn begin(&mut self, width: u32, height: u32) -> Result<Generation, Error> {
        self.close();
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || !width.is_multiple_of(16) || !height.is_multiple_of(16) {
            return Err(Error::UnsupportedRegion);
        }
        let next = NEXT_GENERATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::GenerationExhausted)?
            + 1;
        self.generation = next;
        let (w, h) = (width as usize / CELL, height as usize / CELL);
        self.cells.resize_with(w * h, || None);
        self.dimensions = Some((w, h));
        Ok(Generation(next))
    }

    /// Immediately discard all state and invalidate outstanding work.
    pub fn close(&mut self) {
        self.dimensions = None;
        self.cells.clear();
    }

    /// Validate the whole patch first, then reconcile each overlapping cell.
    /// Assign unique, increasing nonzero sequences at a single ordered ingress,
    /// not at decode completion. Equal sequences retain the existing cell, even
    /// if their contents differ: they must never be treated as a fresh update.
    pub fn apply(&mut self, generation: Generation, sequence: u64, patch: &TerrainPatch) -> Result<ApplyStatus, Error> {
        let (width, height) = self
            .dimensions
            .filter(|_| generation.0 == self.generation)
            .ok_or(Error::ClosedOrStale)?;
        if patch.size != 16 && patch.size != 32 {
            return Err(Error::UnsupportedPatch);
        }
        let size = patch.size as usize;
        let span = size / CELL;
        let x = (patch.x as usize).checked_mul(span).ok_or(Error::InvalidPatch)?;
        let y = (patch.y as usize).checked_mul(span).ok_or(Error::InvalidPatch)?;
        if x.checked_add(span).is_none_or(|v| v > width)
            || y.checked_add(span).is_none_or(|v| v > height)
            || patch.heights.len() != size * size
            || patch.heights.iter().any(|v| !v.is_finite())
        {
            return Err(Error::InvalidPatch);
        }
        if sequence == 0 {
            return Err(Error::InvalidSequence);
        }
        let mut status = ApplyStatus { updated: 0, retained: 0 };
        for dy in 0..span {
            for dx in 0..span {
                let index = (y + dy) * width + x + dx;
                if self.cells[index].as_ref().is_some_and(|cell| sequence <= cell.sequence) {
                    status.retained += 1;
                    continue;
                }
                let mut values = Box::new([0.0; CELL * CELL]);
                for row in 0..CELL {
                    let src = (dy * CELL + row) * size + dx * CELL;
                    values[row * CELL..(row + 1) * CELL].copy_from_slice(&patch.heights[src..src + CELL]);
                }
                self.cells[index] = Some(Cell { sequence, heights: values });
                status.updated += 1;
            }
        }
        Ok(status)
    }

    pub fn height(&self, x: usize, y: usize) -> Option<f32> {
        let (width, height) = self.dimensions?;
        if x >= width * CELL || y >= height * CELL {
            return None;
        }
        let cell = self.cells[(y / CELL) * width + x / CELL].as_ref()?;
        Some(cell.heights[(y % CELL) * CELL + x % CELL])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(x: u32, y: u32, size: u32) -> TerrainPatch {
        TerrainPatch {
            x,
            y,
            size,
            heights: (0..size * size).map(|i| i as f32).collect(),
        }
    }

    #[test]
    fn native_terrain_revocation_and_region_change_reject_old_work() {
        let mut state = TerrainState::default();
        let old = state.begin(256, 256).unwrap();
        state.apply(old, 1, &patch(0, 0, 16)).unwrap();
        state.close();
        assert_eq!(state.apply(old, 2, &patch(0, 0, 16)), Err(Error::ClosedOrStale));
        let new = state.begin(512, 256).unwrap();
        assert_eq!(state.apply(old, 2, &patch(0, 0, 16)), Err(Error::ClosedOrStale));
        assert_eq!(state.height(0, 0), None);
        let next = state.begin(256, 256).unwrap();
        assert_eq!(state.apply(new, 1, &patch(0, 0, 16)), Err(Error::ClosedOrStale));
        state.apply(next, 1, &patch(0, 0, 16)).unwrap();
        let mut other = TerrainState::default();
        other.begin(256, 256).unwrap();
        assert_eq!(other.apply(next, 1, &patch(0, 0, 16)), Err(Error::ClosedOrStale));
    }

    #[test]
    fn native_terrain_overlaps_are_atomic_and_ordered() {
        let mut state = TerrainState::default();
        let token = state.begin(64, 64).unwrap();
        state.apply(token, 5, &patch(1, 0, 16)).unwrap();
        assert_eq!(state.apply(token, 4, &patch(0, 0, 32)), Ok(ApplyStatus { updated: 3, retained: 1 }));
        assert_eq!(state.height(0, 0), Some(0.0));
        assert_eq!(state.height(17, 2), Some(33.0));
        assert_eq!(state.height(2, 17), Some(546.0));
        assert_eq!(state.height(17, 17), Some(561.0));
        let mut invalid = patch(0, 0, 32);
        invalid.heights[1023] = f32::NAN;
        assert_eq!(state.apply(token, 6, &invalid), Err(Error::InvalidPatch));
        assert_eq!(state.height(17, 2), Some(33.0));
        assert_eq!(state.height(2, 17), Some(546.0));
        state.apply(token, 6, &patch(0, 0, 32)).unwrap();
        assert_eq!(state.apply(token, 6, &patch(1, 0, 16)), Ok(ApplyStatus { updated: 0, retained: 1 }));
        assert_eq!(state.height(17, 2), Some(81.0));
        assert_eq!(state.height(2, 17), Some(546.0));
        state.apply(token, 7, &patch(1, 0, 16)).unwrap();
        assert_eq!(state.height(17, 2), Some(33.0));
        assert_eq!(state.height(2, 17), Some(546.0));
    }

    #[test]
    fn native_terrain_rejects_bad_inputs_and_supports_large_finite_heights() {
        let mut state = TerrainState::default();
        assert_eq!(state.begin(1025, 256), Err(Error::UnsupportedRegion));
        let token = state.begin(1024, 512).unwrap();
        let mut p = patch(63, 31, 16);
        p.heights[0] = f32::MAX;
        state.apply(token, 1, &p).unwrap();
        assert_eq!(state.height(1008, 496), Some(f32::MAX));
        p.heights[0] = f32::NAN;
        assert_eq!(state.apply(token, 2, &p), Err(Error::InvalidPatch));
        assert_eq!(state.height(1008, 496), Some(f32::MAX));
        p.heights.pop();
        assert_eq!(state.apply(token, 2, &p), Err(Error::InvalidPatch));
        assert_eq!(state.apply(token, 2, &patch(u32::MAX, 0, 32)), Err(Error::InvalidPatch));
        assert_eq!(state.apply(token, 2, &patch(0, 0, 8)), Err(Error::UnsupportedPatch));
        assert_eq!(state.height(1024, 0), None);
        assert_eq!(state.begin(0, 256), Err(Error::UnsupportedRegion));
        assert_eq!(state.apply(token, 3, &patch(0, 0, 16)), Err(Error::ClosedOrStale));
    }

    #[test]
    fn native_terrain_accepts_native_layer_decoder_output() {
        for (size, code, id, id_bits, width, height, x, y) in [
            (16, b'L', (3 << 5) | 4, 10, 256, 256, 48, 64),
            (32, b'M', (31 << 16) | 15, 32, 1024, 512, 992, 480),
        ] {
            let mut bits = Vec::new();
            let mut push = |v: u32, n: u32| {
                for byte in 0..n.div_ceil(8) {
                    let count = (n - byte * 8).min(8);
                    for bit in (0..count).rev() {
                        bits.push(((v >> (byte * 8 + bit)) & 1) as u8);
                    }
                }
            };
            for (v, n) in [
                (264, 16),
                (size, 8),
                (u32::from(code), 8),
                (0x11, 8),
                (20.0f32.to_bits(), 32),
                (0, 16),
                (id, id_bits),
                (1, 1),
                (0, 1),
                (97, 8),
            ] {
                push(v, n);
            }
            let mut bytes = vec![0; bits.len().div_ceil(8)];
            for (i, bit) in bits.into_iter().enumerate() {
                bytes[i / 8] |= bit << (7 - i % 8);
            }
            let decoded = aurora_net::terrain::decode_land_layer(code, &bytes);
            assert_eq!(decoded.len(), 1);
            let mut state = TerrainState::default();
            let token = state.begin(width, height).unwrap();
            state.apply(token, 1, &decoded[0]).unwrap();
            assert!((state.height(x, y).unwrap() - 20.0).abs() < 0.001);
            assert!((state.height(x + size as usize - 1, y + size as usize - 1).unwrap() - 20.0).abs() < 0.001);
        }
    }
}
