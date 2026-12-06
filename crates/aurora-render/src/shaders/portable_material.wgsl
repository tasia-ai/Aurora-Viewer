// Group 2 matches textures::portable::Bindings. The caller supplies the
// corresponding Plan::layers element for each draw, not texture slots.
@group(2) @binding(0) var material_base: texture_2d_array<f32>;
@group(2) @binding(1) var material_normal: texture_2d_array<f32>;
@group(2) @binding(2) var material_specular: texture_2d_array<f32>;
@group(2) @binding(3) var material_emissive: texture_2d_array<f32>;
@group(2) @binding(4) var material_sampler: sampler;
// Updated for every direct draw by textures::portable::BlendPass.
@group(3) @binding(0) var<uniform> portable_draw_layers: vec4<u32>;

// The slot argument keeps the native and portable call sites identical; the
// corresponding page and layer were resolved from that slot for this draw.
fn portable_base_sample(slot: u32, uv: vec2<f32>, bias: f32) -> vec4<f32> {
    return textureSampleBias(material_base, material_sampler, uv, portable_draw_layers.x, bias);
}

fn portable_emissive_sample(slot: u32, uv: vec2<f32>, bias: f32) -> vec4<f32> {
    return textureSampleBias(material_emissive, material_sampler, uv, portable_draw_layers.w, bias);
}

struct MaterialSamples {
    base: vec4<f32>,
    normal: vec4<f32>,
    specular: vec4<f32>,
    emissive: vec4<f32>,
}

// DrawRecord::tex order and object.wgsl's distinct UV sets and mip bias.
fn portable_material_sample(layers: vec4<u32>, uv: vec2<f32>, uv_n: vec2<f32>,
                            uv_s: vec2<f32>, uv_e: vec2<f32>, bias: f32) -> MaterialSamples {
    return MaterialSamples(
        textureSampleBias(material_base, material_sampler, uv, layers.x, bias),
        textureSampleBias(material_normal, material_sampler, uv_n, layers.y, bias),
        textureSampleBias(material_specular, material_sampler, uv_s, layers.z, bias),
        textureSampleBias(material_emissive, material_sampler, uv_e, layers.w, bias),
    );
}
