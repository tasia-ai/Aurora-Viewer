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

// Exact one-dimensional desktop composition ramp (env.wgsl).
const TERRAIN_ALPHA_RAMP: array<u32, 64> = array<u32, 64>(
    0xfdfdfeffu, 0xfbfbfbfcu, 0xf9f9fafau, 0xf6f6f7f7u, 0xf3f4f4f5u, 0xf0f1f1f2u, 0xedeeeeefu, 0xeaeaebecu,
    0xe6e7e7e8u, 0xe3e3e4e5u, 0xdfe0e1e2u, 0xdbdcdddfu, 0xd7d9d9dau, 0xd3d5d5d7u, 0xcfd0d2d3u, 0xcbcccdcfu,
    0xc7c8c9cau, 0xc2c3c5c6u, 0xbebfc0c1u, 0xb9babbbdu, 0xb5b6b7b9u, 0xb0b1b2b4u, 0xabacaeafu, 0xa7a8a9abu,
    0xa2a4a4a6u, 0x9d9ea0a1u, 0x989a9b9cu, 0x94959697u, 0x8f8f9193u, 0x8a8a8c8du, 0x84868788u, 0x80818283u,
    0x7b7b7d7eu, 0x7676787au, 0x70727374u, 0x6c6c6f6fu, 0x6768696au, 0x62636466u, 0x5d5e5f61u, 0x585a5b5cu,
    0x53545657u, 0x4f505152u, 0x4a4c4d4eu, 0x45474849u, 0x41424344u, 0x3d3d3f3fu, 0x38393a3bu, 0x34353537u,
    0x2f303232u, 0x2c2c2e2fu, 0x2728292bu, 0x23242527u, 0x20212223u, 0x1d1e1e1fu, 0x19191b1cu, 0x15161718u,
    0x12131415u, 0x0f101111u, 0x0c0d0d0fu, 0x090a0a0bu, 0x06070909u, 0x04050506u, 0x02020303u, 0x00010101u,
);

fn compact_ramp_texel(i: u32) -> f32 {
    return f32((TERRAIN_ALPHA_RAMP[i >> 2u] >> ((i & 3u) * 8u)) & 0xffu) / 255.0;
}

fn compact_ramp(u: f32) -> f32 {
    let x = clamp(u * 256.0 - 0.5, 0.0, 255.0);
    let i = u32(x);
    return mix(compact_ramp_texel(i), compact_ramp_texel(min(i + 1u, 255u)), x - f32(i));
}

// Inputs must be supplied by the eventual EEP/atmosphere bridge; this bounded
// constructor is deliberately not connected to the render submission gate.
struct TerrainFrame {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sunlit: vec4<f32>,
    amblit: vec4<f32>,
    indirect: vec4<f32>,
    // shadow, shadow lift, sunlight transmission, reserved
    effects: vec4<f32>,
    // sky visibility, classic mode, colored sky ambient, reserved
    modes: vec4<f32>,
    blue_density: vec4<f32>,
    blue_horizon: vec4<f32>,
    ambient: vec4<f32>,
    glow: vec4<f32>,
    sky_light: vec4<f32>,
    atmosphere: vec4<f32>,
    screen: vec4<f32>,
}
@group(0) @binding(0) var<uniform> terrain_frame: TerrainFrame;
@group(1) @binding(0) var terrain_ao: texture_2d<f32>;
@group(1) @binding(1) var terrain_ao_sampler: sampler;

// common.wgsl cascade_shadow / shadow_factor, for the main terrain view.
// The producer supplies the same matrices, splits and diagnostic flags.
struct TerrainShadows {
    cascade_vp: array<mat4x4<f32>, 3>,
    splits: vec4<f32>,
    // enabled, light_mode.z, reserved, reserved
    flags: vec4<u32>,
}
@group(2) @binding(0) var<uniform> terrain_shadows: TerrainShadows;
@group(2) @binding(1) var terrain_shadow_map: texture_depth_2d;
@group(2) @binding(2) var terrain_shadow_sampler: sampler_comparison;

fn compact_cascade_shadow(world_pos: vec3<f32>, n: vec3<f32>, cascade: u32) -> f32 {
    let bias_n = n * (0.02 + 0.04 * f32(cascade));
    let m = terrain_shadows.cascade_vp[cascade];
    let lp = m * vec4<f32>(world_pos + bias_n, 1.0);
    let ndc = lp.xyz / lp.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
        return -1.0;
    }
    let texel = 2.0 / f32(textureDimensions(terrain_shadow_map).x);
    let radius = 1.0 / max(length(vec3<f32>(m[0].x, m[1].x, m[2].x)), 1e-6);
    let half_uv = 0.03 * 0.5 / radius;
    let spacing = clamp(half_uv * (2.0 / 3.0), 0.5 * texel, 2.0 * texel);
    let span = 3.0 * spacing;
    var taps = clamp(u32(ceil(span / texel - 1e-3)) + 1u, 4u, 7u);
    if ((terrain_shadows.flags.y & 0x100u) != 0u) {
        taps = 4u;
    }
    let step = span / f32(taps - 1u);
    let center = 0.5 * f32(taps - 1u);
    let tile = vec2<f32>(f32(cascade % 2u), f32(cascade / 2u));
    let atlas = vec2<f32>(textureDimensions(terrain_shadow_map));
    let tile_scale = vec2<f32>(0.5, atlas.x / (2.0 * atlas.y));
    let depth_per_metre = length(vec3<f32>(m[0].z, m[1].z, m[2].z));
    var receiver_bias = 2.0 * texel * radius * 2.0 * depth_per_metre;
    if ((terrain_shadows.flags.y & 0x2000u) != 0u) {
        receiver_bias = 0.0005;
    }
    var sum = 0.0;
    for (var y = 0u; y < taps; y++) {
        for (var x = 0u; x < taps; x++) {
            let o = (vec2<f32>(f32(x), f32(y)) - center) * step;
            let t = clamp(uv + o, vec2<f32>(0.5 * texel), vec2<f32>(1.0 - 0.5 * texel));
            sum += textureSampleCompareLevel(terrain_shadow_map, terrain_shadow_sampler, (t + tile) * tile_scale, ndc.z - receiver_bias);
        }
    }
    return sum / f32(taps * taps);
}

fn compact_terrain_shadow(world_pos: vec3<f32>, n: vec3<f32>) -> f32 {
    if (terrain_shadows.flags.x == 0u) { return 1.0; }
    let splits = terrain_shadows.splits;
    // Native terrain passes distance(world_pos, camera) even in legacy mode.
    let view_depth = distance(world_pos, terrain_frame.camera_pos.xyz);
    var cascade = 0u;
    if (view_depth > splits.x) { cascade = 1u; }
    if (view_depth > splits.y) { cascade = 2u; }
    if (view_depth > splits.z) { return 1.0; }
    var s = compact_cascade_shadow(world_pos, n, cascade);
    if (cascade < 2u) {
        let start = select(0.0, splits.x, cascade == 1u);
        let end = select(splits.x, splits.y, cascade == 1u);
        let band = (end - start) * 0.15;
        let t = clamp((view_depth - (end - band)) / max(band, 1e-4), 0.0, 1.0);
        if (t > 0.0) {
            let next = compact_cascade_shadow(world_pos, n, cascade + 1u);
            if (s < 0.0) { s = next; }
            else if (next >= 0.0) { s = mix(s, next, t); }
        }
    }
    if (s < 0.0) { return 1.0; }
    let fade = clamp((splits.z - view_depth) / (splits.z * 0.1), 0.0, 1.0);
    return mix(1.0, s, fade);
}

// common.wgsl ll_atmos_core and ll_haze: sunlit is the same spatially
// constant term calculated when packing the frame; attenuation and glow are
// evaluated for each fragment, not interpolated from terrain vertices.
fn compact_terrain_haze(col: vec3<f32>, rel_in: vec3<f32>) -> vec3<f32> {
    var rel_pos = rel_in;
    let up_axis = vec3<f32>(0.0, 0.0, 1.0);
    let max_y = terrain_frame.glow.w;
    let rel_up = dot(rel_pos, up_axis);
    if (abs(rel_up) > max_y) {
        rel_pos *= max_y / abs(rel_up);
    }
    let rel_pos_norm = normalize(rel_pos + up_axis * 1e-6);
    let rel_pos_len = length(rel_pos);
    let blue_density = terrain_frame.blue_density.rgb;
    let haze_density = terrain_frame.blue_density.w;
    let combined = max(blue_density + vec3<f32>(haze_density), vec3<f32>(1e-6));
    let blue_weight = blue_density / combined;
    let haze_weight = vec3<f32>(haze_density) / combined;
    let density_dist = rel_pos_len * terrain_frame.ambient.w;
    let atten = exp(-combined * density_dist * terrain_frame.atmosphere.x);
    var haze_glow = dot(rel_pos_norm, terrain_frame.sky_light.xyz);
    haze_glow *= max(0.0, dot(terrain_frame.sun_dir.xyz, rel_pos_norm));
    haze_glow = max(1.0 - haze_glow, 0.001) * terrain_frame.glow.x;
    haze_glow = clamp(pow(haze_glow, terrain_frame.glow.z), -100000.0, 100000.0) + 0.25;
    haze_glow *= terrain_frame.sky_light.w;
    let amb = terrain_frame.ambient.rgb;
    let cloud_shadow = terrain_frame.atmosphere.y;
    let tmp_ambient = amb + (vec3<f32>(1.0) - amb) * cloud_shadow * 0.5;
    let cs = terrain_frame.sunlit.rgb * (1.0 - cloud_shadow);
    let additive = terrain_frame.blue_horizon.rgb * blue_weight * (cs + tmp_ambient)
        + terrain_frame.blue_horizon.w * haze_weight * (cs * haze_glow + tmp_ambient);
    let scattered = min(additive * (vec3<f32>(1.0) - atten), vec3<f32>(10.0));
    return col * atten + terrain_srgb_to_linear(scattered * 2.0) * terrain_frame.atmosphere.z;
}

struct TerrainVertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) uv: vec2<f32>,
}
struct TerrainOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) composition: f32,
    @location(2) world_pos: vec3<f32>,
}
@vertex
fn vs_compact_terrain(input: TerrainVertex) -> TerrainOutput {
    var out: TerrainOutput;
    out.clip = terrain_frame.view_proj * vec4<f32>(input.position, 1.0);
    out.normal = input.normal.xyz;
    out.composition = input.uv.x;
    out.world_pos = input.position;
    return out;
}
@fragment
fn fs_compact_terrain(input: TerrainOutput) -> @location(0) vec4<f32> {
    let c = clamp(input.composition, 0.0, 3.0);
    let weights = compact_terrain_weights(compact_ramp(c), compact_ramp(c - 2.0), compact_ramp(c - 1.0));
    // common.wgsl screen_uv and ll_irradiance: viewport dimensions, not
    // AO texture dimensions (GTAO may run at half resolution).
    let ao = max(textureSampleLevel(terrain_ao, terrain_ao_sampler, input.clip.xy * terrain_frame.screen.zw, 0.0).r, 0.0);
    let normal = normalize(input.normal);
    let raw_shadow = compact_terrain_shadow(input.world_pos, vec3<f32>(0.0, 0.0, 1.0));
    // env.wgsl lifts the atlas shadow before non-classic terrain shading.
    let shadow = select(raw_shadow + (1.0 - raw_shadow) * terrain_frame.effects.y, raw_shadow, terrain_frame.modes.y != 0.0);
    let light = CompactTerrainLight(
        terrain_frame.sun_dir.xyz, terrain_frame.sunlit.xyz, terrain_frame.amblit.xyz,
        terrain_frame.indirect.xyz, shadow, terrain_frame.effects.y,
        terrain_frame.effects.z, ao, terrain_frame.modes.x,
        terrain_frame.modes.y != 0.0, terrain_frame.modes.z != 0.0,
    );
    let lit = compact_terrain_sun_ambient(compact_terrain_palette(weights), normal, light);
    return vec4<f32>(compact_terrain_haze(lit, input.world_pos - terrain_frame.camera_pos.xyz), 1.0);
}
