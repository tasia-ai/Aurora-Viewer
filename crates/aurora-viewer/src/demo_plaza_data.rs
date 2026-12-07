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
}
