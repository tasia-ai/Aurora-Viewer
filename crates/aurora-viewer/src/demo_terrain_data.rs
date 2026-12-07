//! Pure terrain inputs for the existing offline demo, shared with the browser.

/// Options selected by the desktop demo before generating its terrain.
#[derive(Clone, Copy, Debug, Default)]
pub struct TerrainOptions {
    pub altitude: f32,
    pub slopes: bool,
    pub sea: bool,
}

/// Height at a region-local point, in metres.
pub fn height(x: f32, y: f32, options: TerrainOptions) -> f32 {
    let hill = 14.0 * (-((x - 190.0).powi(2) + (y - 170.0).powi(2)) / 2500.0).exp();
    let dune = 2.5 * (x / 23.0).sin() * (y / 31.0).cos();
    let shore = ((x - 75.0) / 9.0).clamp(-6.0, 9.0);
    let relief = if options.slopes {
        7.0 * (-((x - 123.0).powi(2) / 9.0 + (y - 49.0).powi(2) / 25.0)).exp()
            - 2.0 * (-((x - 128.0).powi(2) + (y - 46.0).powi(2)) / 8.0).exp()
    } else {
        0.0
    };
    let island = if options.sea {
        let r2 = (x - 26.0).powi(2) + (y - 152.0).powi(2);
        let lake2 = (x - 150.0).powi(2) / 1.6 + (y - 80.0).powi(2);
        7.5 * (-r2 / 220.0).exp() - 14.0 * (-lake2 / 1400.0).exp()
    } else {
        0.0
    };
    21.5 + shore + hill + dune + relief + island + options.altitude
}

/// A 16×16 patch, in the same row-major order as desktop terrain events.
pub fn patch(px: u32, py: u32, options: TerrainOptions) -> Option<Vec<f32>> {
    if px >= 16 || py >= 16 {
        return None;
    }
    let mut heights = Vec::with_capacity(256);
    for j in 0..16 {
        for i in 0..16 {
            heights.push(height((px * 16 + i) as f32, (py * 16 + j) as f32, options));
        }
    }
    Some(heights)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_are_ordered_and_bounded() {
        let options = TerrainOptions::default();
        let p = patch(3, 5, options).unwrap();
        assert_eq!(p.len(), 256);
        assert_eq!(p[0], height(48.0, 80.0, options));
        assert_eq!(p[255], height(63.0, 95.0, options));
        assert!(patch(16, 0, options).is_none());
    }

    #[test]
    fn options_change_only_the_intended_relief() {
        let base = TerrainOptions::default();
        let raised = TerrainOptions { altitude: 100.0, ..base };
        assert!((height(123.0, 49.0, raised) - height(123.0, 49.0, base) - 100.0).abs() < 0.0001);
        assert!(height(123.0, 49.0, TerrainOptions { slopes: true, ..base }) > height(123.0, 49.0, base));
        assert!(height(26.0, 152.0, TerrainOptions { sea: true, ..base }) > height(26.0, 152.0, base));
    }
}
