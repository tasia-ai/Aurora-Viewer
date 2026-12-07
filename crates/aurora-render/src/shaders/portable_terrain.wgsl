// Compact classic terrain building blocks from env.wgsl::terrain_color and
// common.wgsl::ll_classic_sun_ambient. This is not a complete terrain pass:
// callers must provide the desktop ramp samples and per-fragment lighting.
// In particular, atmospheric sunlight/ambient, shadow, AO, sky visibility,
// indirect light and sunlight transmission are not interchangeable defaults.

fn terrain_srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn terrain_linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let cl = max(c, vec3<f32>(0.0));
    let lo = cl * 12.92;
    let hi = 1.055 * pow(cl, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, cl <= vec3<f32>(0.0031308));
}

// Samples are terrain_ramp(clamp(comp, 0, 3)), terrain_ramp(c - 2),
// and terrain_ramp(c - 1), respectively, with desktop filtering.
fn compact_terrain_weights(a1: f32, a2: f32, af: f32) -> vec4<f32> {
    return vec4<f32>(af * a1, af * (1.0 - a1), (1.0 - af) * a2, (1.0 - af) * (1.0 - a2));
}

fn compact_terrain_palette(w: vec4<f32>) -> vec3<f32> {
    let p0 = vec3<f32>(0.62, 0.55, 0.40);
    let p1 = vec3<f32>(0.20, 0.32, 0.14);
    let p2 = vec3<f32>(0.30, 0.25, 0.18);
    let p3 = vec3<f32>(0.42, 0.42, 0.44);
    return terrain_srgb_to_linear(p0 * w.x + p1 * w.y + p2 * w.z + p3 * w.w) * 1.6;
}

struct CompactTerrainLight {
    sun_dir: vec3<f32>,
    sunlit: vec3<f32>,
    amblit: vec3<f32>,
    indirect: vec3<f32>,
    shadow: f32,
    shadow_lift: f32,
    sun_glass: f32,
    ao: f32,
    sky_visibility: f32,
    classic_mode: bool,
    colored_sky_ambient: bool,
}

// Returns only ll_classic_sun_ambient * ll_final_scale, before local lights,
// atmospheric haze, water effects and fog. n must already be normalized, as
// in terrain_color; sun_dir has exactly the desktop frame's convention.
fn compact_terrain_sun_ambient(base: vec3<f32>, n: vec3<f32>, light: CompactTerrainLight) -> vec3<f32> {
    let nl_sun = max(dot(n, light.sun_dir), 0.0);
    let a = min(abs(dot(n, light.sun_dir)), 1.0) * 0.5;
    let ambient_lighting = 1.0 - a * a;
    if (light.classic_mode) {
        let sunlit = light.sunlit * 1.35 * light.sun_glass;
        let ambient = light.amblit * ambient_lighting;
        let occluded = min(ambient * 0.6, vec3<f32>(0.18));
        let effect = occluded - vec3<f32>(0.2 * (occluded.r + occluded.g + occluded.b) / 3.0);
        let irr = mix(effect, ambient, light.ao) * light.sky_visibility;
        let nl = pow(nl_sun, 1.2);
        let lit = min(nl, light.shadow);
        let sun_contrib = vec3<f32>(lit + (nl - lit) * light.shadow_lift);
        return (terrain_srgb_to_linear(irr * 0.9 + terrain_linear_to_srgb(sun_contrib) * sunlit * 0.7) + light.indirect) * base * 1.1;
    }
    let amb_lin = terrain_srgb_to_linear(light.amblit * ambient_lighting);
    let amb_grey = vec3<f32>(dot(amb_lin, vec3<f32>(0.2126, 0.7152, 0.0722)));
    let ambient = select(amb_grey, amb_lin, light.colored_sky_ambient);
    let occluded = min(ambient * 0.6, vec3<f32>(0.18));
    let effect = occluded - vec3<f32>(0.2 * (occluded.r + occluded.g + occluded.b) / 3.0);
    let irr = mix(effect, ambient, light.ao) * light.sky_visibility;
    let lit = min(nl_sun, light.shadow);
    return (irr + (lit + (nl_sun - lit) * light.shadow_lift) * terrain_srgb_to_linear(light.sunlit) * light.sun_glass + light.indirect) * base;
}
