// Explicitly limited offline preview: no shadow, AO, probes, textures or haze.
// The preceding shared terrain helpers provide the desktop palette and ramp.
struct LimitedFrame {
    view_proj: mat4x4<f32>,
    sun_dir: vec4<f32>,
    sunlit: vec4<f32>,
    amblit: vec4<f32>,
    modes: vec4<f32>,
}
@group(0) @binding(0) var<uniform> frame: LimitedFrame;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) uv: vec2<f32>,
}
struct Output {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) composition: f32,
}
@vertex
fn vs_limited_terrain(input: Vertex) -> Output {
    var out: Output;
    out.clip = frame.view_proj * vec4<f32>(input.position, 1.0);
    out.normal = input.normal.xyz;
    out.composition = input.uv.x;
    return out;
}
@fragment
fn fs_limited_terrain(input: Output) -> @location(0) vec4<f32> {
    let c = clamp(input.composition, 0.0, 3.0);
    let weights = compact_terrain_weights(compact_ramp(c), compact_ramp(c - 2.0), compact_ramp(c - 1.0));
    let light = CompactTerrainLight(
        frame.sun_dir.xyz, frame.sunlit.xyz, frame.amblit.xyz,
        vec3<f32>(0.0), 1.0, 0.0, 1.0, 1.0, 1.0,
        frame.modes.x != 0.0, frame.modes.y != 0.0,
    );
    return vec4<f32>(compact_terrain_sun_ambient(compact_terrain_palette(weights), normalize(input.normal), light), 1.0);
}
