// Group 2 matches textures::portable::Bindings. The caller supplies the
// corresponding Plan::layers element for each draw, not texture slots.
@group(2) @binding(0) var material_base: texture_2d_array<f32>;
@group(2) @binding(1) var material_normal: texture_2d_array<f32>;
@group(2) @binding(2) var material_specular: texture_2d_array<f32>;
@group(2) @binding(3) var material_emissive: texture_2d_array<f32>;
@group(2) @binding(4) var material_sampler: sampler;
// Updated for every direct draw by textures::portable::BlendPass.
@group(3) @binding(0) var<uniform> portable_draw_layers: vec4<u32>;

struct PortableMaterialSamples {
    base: vec4<f32>,
    normal: vec4<f32>,
    specular: vec4<f32>,
    emissive: vec4<f32>,
}

// DrawRecord::tex order and object.wgsl's distinct UV sets and mip bias.
fn portable_material_sample(layers: vec4<u32>, uv: vec2<f32>, uv_n: vec2<f32>,
                            uv_s: vec2<f32>, uv_e: vec2<f32>, bias: f32) -> PortableMaterialSamples {
    return PortableMaterialSamples(
        textureSampleBias(material_base, material_sampler, uv, layers.x, bias),
        textureSampleBias(material_normal, material_sampler, uv_n, layers.y, bias),
        textureSampleBias(material_specular, material_sampler, uv_s, layers.z, bias),
        textureSampleBias(material_emissive, material_sampler, uv_e, layers.w, bias),
    );
}
