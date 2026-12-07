//! Shared desktop and offline-browser terrain composition.
//! LLVLComposition::generateHeights and LLSurfacePatch::eval
//! (indra/newview/llvlcomposition.cpp and llsurfacepatch.cpp).

use aurora_prim::noise;

// The Legacy Viewer's bilinear weights SE along y and NW along x.
pub fn bilinear(v: [f32; 4], x: f32, y: f32) -> f32 {
    let ix = 1.0 - x;
    let iy = 1.0 - y;
    ix * iy * v[0] + x * iy * v[2] + ix * y * v[1] + x * y * v[3]
}

pub fn blend_noise(origin: [f64; 2], x: f32, y: f32) -> f32 {
    let scale = (1.0 / (4.9215_f32 * 7.0)) * 0.222_222_22;
    let vx = (((origin[0] + f64::from(x)) as f32) * scale) % 256.0;
    let vy = (((origin[1] + f64::from(y)) as f32) * scale) % 256.0;
    (noise::noise2(vx, vy) * 0.75 + 0.5).clamp(0.0, 1.0)
}

pub fn value(start_height: [f32; 4], height_range: [f32; 4], origin: [f64; 2], size: [u32; 2], x: f32, y: f32, height: f32) -> f32 {
    let start = bilinear(start_height, x / size[0] as f32, y / size[1] as f32);
    let range = bilinear(height_range, x / size[0] as f32, y / size[1] as f32);
    let vx = ((origin[0] + x as f64) as f32) * (1.0 / 4.9215);
    let vy = ((origin[1] + y as f64) as f32) * (1.0 / 4.9215);
    let mut twiddle = noise::noise2(vx * 0.222_222_22, vy * 0.222_222_22) * 6.5;
    twiddle += noise::turbulence2(vx, vy, 2.0) * (1.5 * 1.5);
    twiddle *= 2.0;
    let v = (height + twiddle - start) * 4.0 / range;
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 3.0) }
}
