// Restricted, unrigged opaque slice. This is not the native object shader:
// planar/animated UVs, skinning, masks, probes and full lighting are not yet
// implemented. The caller must exclude those faces until they are supported.
// Frame is the prefix of common.wgsl's Frame; DrawRecord has its full stride.
struct Frame {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye_view_proj: mat4x4<f32>,
    inv_view_proj_rot: mat4x4<f32>,
    eye: vec4<f32>,
    camera_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    sky_zenith: vec4<f32>,
};
struct DrawRecord {
    model: mat4x4<f32>,
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    uv_st: vec4<f32>,
    params: vec4<f32>,
    tex: vec4<u32>,
    flags: vec4<u32>,
    mat_uv: vec4<f32>,
    spec_uv: vec4<f32>,
    legacy: vec4<f32>,
    spec_color: vec4<f32>,
    anim: vec4<u32>,
    anim_xf: vec4<f32>,
    rez: vec4<u32>,
    portal_clip: vec4<f32>,
    identity: vec4<u32>,
};
// Layers correspond to the four record.tex slots, resolved from the same
// texture-table snapshot as the four bound page views.
struct MaterialLayers { layers: vec4<u32> };
@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var<storage, read> records: array<DrawRecord>;
@group(2) @binding(0) var base_map: texture_2d_array<f32>;
@group(2) @binding(1) var normal_map: texture_2d_array<f32>;
@group(2) @binding(2) var mr_map: texture_2d_array<f32>;
@group(2) @binding(3) var emissive_map: texture_2d_array<f32>;
@group(2) @binding(4) var material_sampler: sampler;
@group(2) @binding(5) var<uniform> material: MaterialLayers;

struct VertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @builtin(instance_index) instance: u32,
};
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) @interpolate(flat) record: u32,
};
@vertex
fn vs_opaque(input: VertexIn) -> VertexOut {
    let rec = records[input.instance];
    var model = rec.model;
    model[3] = vec4<f32>(model[3].xyz - frame.eye.xyz, model[3].w);
    var output: VertexOut;
    output.position = frame.eye_view_proj * model * vec4<f32>(input.pos, 1.0);
    let a = model[0].xyz;
    let b = model[1].xyz;
    let c = model[2].xyz;
    output.normal = normalize(mat3x3<f32>(cross(b, c), cross(c, a), cross(a, b)) * input.normal.xyz);
    output.uv = input.uv;
    output.record = input.instance;
    return output;
}
fn base_uv(uv: vec2<f32>, rec: DrawRecord) -> vec2<f32> {
    let c = cos(rec.params.x);
    let s = sin(rec.params.x);
    if ((rec.flags.x & 8u) != 0u) {
        let p = vec2<f32>(uv.x, 1.0 - uv.y) * rec.uv_st.xy;
        return vec2<f32>(c * p.x + s * p.y, -s * p.x + c * p.y) + rec.uv_st.zw;
    }
    let p = uv - vec2<f32>(0.5);
    let rotated = vec2<f32>(c * p.x + s * p.y, -s * p.x + c * p.y);
    let result = rotated * rec.uv_st.xy + rec.uv_st.zw + vec2<f32>(0.5);
    return vec2<f32>(result.x, 1.0 - result.y);
}
fn linear(c: vec3<f32>) -> vec3<f32> {
    return select(c / 12.92, pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), c > vec3<f32>(0.04045));
}
@fragment
fn fs_opaque(input: VertexOut) -> @location(0) vec4<f32> {
    let rec = records[input.record];
    let uv = base_uv(input.uv, rec);
    let base = textureSample(base_map, material_sampler, uv, i32(material.layers.x));
    let pbr = (rec.flags.x & 8u) != 0u;
    let color = select(linear(base.rgb * rec.base_color.rgb), linear(base.rgb) * rec.base_color.rgb, pbr);
    let light = frame.sky_zenith.rgb + frame.sun_color.rgb * max(dot(normalize(input.normal), frame.sun_dir.xyz), 0.0);
    let lit = select(color * light, color, (rec.flags.x & 1u) != 0u);
    return vec4<f32>(lit + rec.emissive.rgb, 1.0);
}
