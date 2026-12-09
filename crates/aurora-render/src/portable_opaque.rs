//! Compact browser opaque interface, not connected to scene submission.
//! Only ordinary unrigged, non-planar, non-animated opaque faces are eligible;
//! lighting and non-base material channels remain incomplete.

#![allow(dead_code)]

use crate::pipeline_cache::CachedPipelines;

const SOURCE: &str = include_str!("shaders/portable_opaque.wgsl");
// Not yet installed in a pipeline: the caller must supply the required
// per-fragment desktop lighting and ramp values before drawing terrain.
const TERRAIN_SOURCE: &str = include_str!("shaders/portable_terrain.wgsl");
const LIMITED_TERRAIN_SOURCE: &str = include_str!("shaders/portable_limited_terrain.wgsl");

/// Separate opt-in building block, never used by the guarded full viewer path.
/// The caller must expose its limited nature before presenting it.
pub(crate) struct LimitedOfflineTerrain {
    pipeline: wgpu::RenderPipeline,
    frame_buffer: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LimitedTerrainFrame {
    view_proj: [[f32; 4]; 4],
    sun_dir: [f32; 4],
    sunlit: [f32; 4],
    amblit: [f32; 4],
    modes: [f32; 4],
}

fn limited_terrain_frame(
    view_proj: glam::Mat4,
    sun_dir: glam::Vec3,
    sky: &crate::types::SkyParams,
) -> Result<LimitedTerrainFrame, &'static str> {
    let length = sun_dir.length_squared();
    if !view_proj.is_finite() || !sun_dir.is_finite() || !length.is_finite() || length < 1.0e-12 {
        return Err("invalid limited terrain camera or sun");
    }
    let (sunlit, amblit) = terrain_atmospheric_light(sky).ok_or("invalid limited terrain atmosphere")?;
    Ok(LimitedTerrainFrame {
        view_proj: view_proj.to_cols_array_2d(),
        sun_dir: sun_dir.normalize().extend(0.0).to_array(),
        sunlit: sunlit.extend(0.0).to_array(),
        amblit: amblit.extend(0.0).to_array(),
        modes: [sky.classic as u8 as f32, sky.colored_ambient as u8 as f32, 0.0, 0.0],
    })
}

impl LimitedOfflineTerrain {
    /// Construction alone does not enable or submit the preview.
    pub(crate) async fn create(device: &wgpu::Device) -> Result<Self, String> {
        let size = std::mem::size_of::<LimitedTerrainFrame>() as u64;
        if device.limits().max_buffer_size < size || device.limits().max_uniform_buffer_binding_size < size {
            return Err("limited terrain frame exceeds device limits".into());
        }
        let (helpers, _) = TERRAIN_SOURCE
            .split_once("// Inputs must be supplied")
            .ok_or("shared terrain helpers unavailable")?;
        let source = format!("{helpers}\n{LIMITED_TERRAIN_SOURCE}");
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("limited offline terrain frame"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size),
                },
                count: None,
            }],
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("limited offline terrain frame"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("limited offline terrain frame"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("limited offline terrain"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("limited offline terrain"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
            label: Some("limited offline terrain"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_limited_terrain"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_limited_terrain"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(depth_state()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("limited terrain initialization failed: {error}"));
        }
        Ok(Self {
            pipeline,
            frame_buffer,
            frame_bind_group,
        })
    }

    pub(crate) fn upload_frame(
        &self,
        queue: &wgpu::Queue,
        view_proj: glam::Mat4,
        sun_dir: glam::Vec3,
        sky: &crate::types::SkyParams,
    ) -> Result<(), &'static str> {
        let frame = limited_terrain_frame(view_proj, sun_dir, sky)?;
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
        Ok(())
    }

    /// Uses the existing uploaded terrain vertex and index buffers, including uv.x composition.
    pub(crate) fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, vertices: &'a wgpu::Buffer, indices: &'a wgpu::Buffer, count: u32) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..count, 0, 0..1);
    }
}

/// Isolated terrain pipeline. No draw path consumes it until the missing
/// spatial atmospheric and EEP lighting inputs are available.
pub(crate) struct OfflineTerrain {
    layout: wgpu::BindGroupLayout,
    ao_layout: wgpu::BindGroupLayout,
    shadow_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    frame_buffer: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
}

/// Matches TerrainShadows in portable_terrain.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TerrainShadows {
    cascade_vp: [[[f32; 4]; 4]; 3],
    splits: [f32; 4],
    flags: [u32; 4],
}

fn terrain_shadows(matrices: &[glam::Mat4; 3], splits: [f32; 3], flags: u32) -> Result<TerrainShadows, &'static str> {
    if !matrices.iter().all(|m| m.is_finite())
        || !splits.iter().all(|s| s.is_finite() && *s > 0.0)
        || splits[0] >= splits[1]
        || splits[1] >= splits[2]
    {
        return Err("invalid terrain shadow transforms");
    }
    Ok(TerrainShadows {
        cascade_vp: matrices.map(|m| m.to_cols_array_2d()),
        splits: [splits[0], splits[1], splits[2], 0.0],
        flags: [1, flags, 0, 0],
    })
}

/// Values must come from the shared EEP/atmosphere calculations, not the
/// approximate colours used by the independent plaza preview.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TerrainFrame {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    sun_dir: [f32; 4],
    sunlit: [f32; 4],
    amblit: [f32; 4],
    indirect: [f32; 4],
    effects: [f32; 4],
    modes: [f32; 4],
    blue_density: [f32; 4],
    blue_horizon: [f32; 4],
    ambient: [f32; 4],
    glow: [f32; 4],
    sky_light: [f32; 4],
    atmosphere: [f32; 4],
    screen: [f32; 4],
}

/// Values not derivable from SkyParams must be provided explicitly by the
/// eventual scene bridge; they are not evidence that fragment lighting is ready.
pub(crate) struct TerrainLightingInputs {
    pub(crate) indirect: glam::Vec3,
    pub(crate) shadow: f32,
    pub(crate) shadow_lift: f32,
    pub(crate) sun_glass: f32,
    pub(crate) sky_visibility: f32,
    pub(crate) viewport: [u32; 2],
}

fn terrain_frame(
    view_proj: glam::Mat4,
    camera_pos: glam::Vec3,
    sun_dir: glam::Vec3,
    sky: &crate::types::SkyParams,
    light: &TerrainLightingInputs,
) -> Result<TerrainFrame, String> {
    let (sunlit, amblit) = terrain_atmospheric_light(sky).ok_or("invalid terrain atmosphere")?;
    let effects = [light.shadow, light.shadow_lift, light.sun_glass, 0.0];
    let sun_len_sq = sun_dir.length_squared();
    if !view_proj.is_finite()
        || !camera_pos.is_finite()
        || !sun_dir.is_finite()
        || !sun_len_sq.is_finite()
        || sun_len_sq < 1.0e-12
        || !sky.light_norm.is_finite()
        || !light.indirect.is_finite()
        || !sky.blue_horizon.is_finite()
        || !sky.haze_horizon.is_finite()
        || !sky.glow.is_finite()
        || !sky.sun_moon_glow_factor.is_finite()
        || !sky.distance_multiplier.is_finite()
        || !sky.hdr_scale.is_finite()
        || !effects.iter().all(|v| v.is_finite())
        || !light.sky_visibility.is_finite()
        || light.viewport.contains(&0)
    {
        return Err("invalid terrain frame inputs".into());
    }
    Ok(TerrainFrame {
        view_proj: view_proj.to_cols_array_2d(),
        camera_pos: camera_pos.extend(1.0).to_array(),
        sun_dir: sun_dir.normalize().extend(0.0).to_array(),
        sunlit: sunlit.extend(0.0).to_array(),
        amblit: amblit.extend(0.0).to_array(),
        indirect: light.indirect.extend(0.0).to_array(),
        effects,
        modes: [
            light.sky_visibility,
            sky.classic as u8 as f32,
            sky.colored_ambient as u8 as f32,
            0.0,
        ],
        blue_density: sky.blue_density.extend(sky.haze_density).to_array(),
        blue_horizon: sky.blue_horizon.extend(sky.haze_horizon).to_array(),
        ambient: sky.ambient.extend(sky.density_multiplier).to_array(),
        glow: sky.glow.extend(sky.max_y.max(1.0)).to_array(),
        sky_light: sky.light_norm.extend(sky.sun_moon_glow_factor).to_array(),
        atmosphere: [sky.distance_multiplier, sky.cloud_shadow, sky.hdr_scale, 0.0],
        screen: [
            light.viewport[0] as f32,
            light.viewport[1] as f32,
            1.0 / light.viewport[0] as f32,
            1.0 / light.viewport[1] as f32,
        ],
    })
}

/// The spatially constant terms of `ll_atmos_core` in common.wgsl. The
/// remaining fragment inputs (including shadows and indirect light) must
/// still be supplied before an offline terrain frame can be submitted.
fn terrain_atmospheric_light(sky: &crate::types::SkyParams) -> Option<(glam::Vec3, glam::Vec3)> {
    // Validate before max/pow: floating-point max may hide a NaN and produce
    // a plausible-looking uniform for an invalid environment.
    if !sky.blue_density.is_finite()
        || !sky.haze_density.is_finite()
        || !sky.density_multiplier.is_finite()
        || !sky.max_y.is_finite()
        || !sky.light_norm.is_finite()
        || !sky.object_sunlight.is_finite()
        || !sky.ambient.is_finite()
        || !sky.cloud_shadow.is_finite()
    {
        return None;
    }
    let attenuation = (sky.blue_density + glam::Vec3::splat(sky.haze_density * 0.25)) * (sky.density_multiplier * sky.max_y.max(1.0));
    let exponent = -attenuation / sky.light_norm.z.max(1.0e-6);
    let sunlit = sky.object_sunlight * glam::Vec3::new(exponent.x.exp(), exponent.y.exp(), exponent.z.exp());
    let ambient = sky.ambient + (glam::Vec3::ONE - sky.ambient) * sky.cloud_shadow * 0.5;
    let ambient = ambient.max(glam::Vec3::ZERO);
    let amblit = if sky.colored_ambient {
        ambient * 0.7
    } else {
        glam::Vec3::new(ambient.x.powf(0.9), ambient.y.powf(0.9), ambient.z.powf(0.9)) * 0.57
    };
    (sunlit.is_finite() && amblit.is_finite()).then_some((sunlit, amblit))
}

impl OfflineTerrain {
    pub(crate) async fn bind_shadow(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        matrices: &[glam::Mat4; 3],
        splits: [f32; 3],
        flags: u32,
    ) -> Result<wgpu::BindGroup, String> {
        let uniform = terrain_shadows(matrices, splits, flags)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline terrain shadows"),
            size: std::mem::size_of::<TerrainShadows>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::bytes_of(&uniform));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("offline terrain shadow comparison"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline terrain shadows"),
            layout: &self.shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline terrain shadow binding failed: {error}"));
        }
        Ok(group)
    }

    pub(crate) fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        ao: &'a wgpu::BindGroup,
        shadow: &'a wgpu::BindGroup,
        vertices: &'a wgpu::Buffer,
        indices: &'a wgpu::Buffer,
        count: u32,
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.set_bind_group(1, ao, &[]);
        pass.set_bind_group(2, shadow, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..count, 0, 0..1);
    }

    pub(crate) async fn create(device: &wgpu::Device) -> Result<Self, String> {
        const FRAME_SIZE: u64 = std::mem::size_of::<TerrainFrame>() as u64;
        if device.limits().max_buffer_size < FRAME_SIZE || device.limits().max_uniform_buffer_binding_size < FRAME_SIZE {
            return Err("offline terrain frame exceeds device limits".into());
        }
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("offline terrain frame"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(FRAME_SIZE),
                },
                count: None,
            }],
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline terrain frame"),
            size: FRAME_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline terrain frame"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            }],
        });
        // The eventual frame bridge supplies the actual AO view and linear clamp
        // sampler; there is deliberately no fabricated texture or draw wiring here.
        let ao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("offline terrain AO"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("offline terrain shadows"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<TerrainShadows>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("offline terrain"),
            bind_group_layouts: &[Some(&layout), Some(&ao_layout), Some(&shadow_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("offline terrain"),
            source: wgpu::ShaderSource::Wgsl(TERRAIN_SOURCE.into()),
        });
        let pipeline = device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
            label: Some("offline terrain"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_compact_terrain"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_compact_terrain"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(depth_state()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline terrain initialization failed: {error}"));
        }
        Ok(Self {
            layout,
            ao_layout,
            shadow_layout,
            pipeline,
            frame_buffer,
            frame_bind_group,
        })
    }

    /// Bind the producer's actual result; never substitute a neutral AO texture.
    pub(crate) async fn bind_ao(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> Result<wgpu::BindGroup, String> {
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("offline terrain AO"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline terrain AO"),
            layout: &self.ao_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline terrain AO binding failed: {error}"));
        }
        Ok(group)
    }

    pub(crate) async fn upload_frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view_proj: glam::Mat4,
        camera_pos: glam::Vec3,
        sun_dir: glam::Vec3,
        sky: &crate::types::SkyParams,
        light: &TerrainLightingInputs,
    ) -> Result<(), String> {
        let frame = terrain_frame(view_proj, camera_pos, sun_dir, sky, light)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline terrain frame upload failed: {error}"));
        }
        Ok(())
    }
}

const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Snorm8x4, 2 => Float32x2
];

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<crate::types::Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    }
}

fn entries() -> [Vec<wgpu::BindGroupLayoutEntry>; 3] {
    use wgpu::{BindingType as B, BufferBindingType as Buf, ShaderStages as S};
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    let buffer = |ty| B::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let texture = B::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension: wgpu::TextureViewDimension::D2Array,
        multisampled: false,
    };
    [
        vec![entry(0, S::VERTEX_FRAGMENT, buffer(Buf::Uniform))],
        vec![entry(0, S::VERTEX_FRAGMENT, buffer(Buf::Storage { read_only: true }))],
        vec![
            entry(0, S::FRAGMENT, texture),
            entry(1, S::FRAGMENT, texture),
            entry(2, S::FRAGMENT, texture),
            entry(3, S::FRAGMENT, texture),
            entry(4, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Filtering)),
            entry(5, S::FRAGMENT, buffer(Buf::Uniform)),
        ],
    ]
}

fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 3] {
    entries().map(|entries| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable opaque"),
            entries: &entries,
        })
    })
}

fn depth_state() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: crate::renderer::DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        // The shared desktop camera uses an infinite reverse-Z projection:
        // near is 1 and distant geometry approaches 0.
        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
        stencil: Default::default(),
        bias: Default::default(),
    }
}

/// The exact prefix consumed by the compact shader, in column-major order.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Frame {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    eye_view_proj: [[f32; 4]; 4],
    inv_view_proj_rot: [[f32; 4]; 4],
    eye: [f32; 4],
    camera_pos: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    sky_zenith: [f32; 4],
}

fn camera_frame(view: glam::Mat4, projection: glam::Mat4, eye: glam::Vec3, sun: glam::Vec3) -> Result<Frame, String> {
    let vp = projection * view;
    let relative = vp * glam::Mat4::from_translation(eye);
    if !eye.is_finite()
        || !sun.is_finite()
        || sun.length_squared() < 1.0e-12
        || !vp.is_finite()
        || !relative.is_finite()
        || vp.determinant().abs() < 1.0e-20
    {
        return Err("invalid offline camera transform".into());
    }
    let inverse = vp.inverse();
    let inverse_relative = relative.inverse();
    if !inverse.is_finite() || !inverse_relative.is_finite() {
        return Err("invalid offline camera inverse".into());
    }
    Ok(Frame {
        view_proj: vp.to_cols_array_2d(),
        inv_view_proj: inverse.to_cols_array_2d(),
        eye_view_proj: relative.to_cols_array_2d(),
        inv_view_proj_rot: inverse_relative.to_cols_array_2d(),
        eye: eye.extend(1.0).to_array(),
        camera_pos: eye.extend(1.0).to_array(),
        // Colours remain preview approximations until EEP derivation is shared.
        sun_dir: sun.normalize().extend(0.0).to_array(),
        sun_color: [0.5, 0.5, 0.5, 0.0],
        sky_zenith: [0.5, 0.5, 0.5, 0.0],
    })
}

/// Pipeline and frame resources; scene submission is not connected.
pub(crate) struct OfflineOpaque {
    pub(crate) layouts: [wgpu::BindGroupLayout; 3],
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) terrain_depth_pipeline: wgpu::RenderPipeline,
    frame_buffer: wgpu::Buffer,
    pub(crate) frame_bind_group: wgpu::BindGroup,
}

/// Only the built-in blank texture used by the shared demo plaza. This is not
/// an asset resolver and cannot accept IDs or data from a grid or a cache.
pub(crate) struct PlazaMaterial {
    _texture: wgpu::Texture,
    _view: wgpu::TextureView,
    _sampler: wgpu::Sampler,
    _layers: wgpu::Buffer,
    pub(crate) bind_group: wgpu::BindGroup,
}

impl OfflineOpaque {
    pub(crate) async fn plaza_material(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<PlazaMaterial, String> {
        let limits = device.limits();
        if limits.max_texture_dimension_2d < 1
            || limits.max_texture_array_layers < 1
            || limits.max_uniform_buffer_binding_size < 16
            || limits.max_buffer_size < 16
        {
            return Err("offline plaza material exceeds device limits".into());
        }
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offline plaza built-in blank"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &crate::textures::WHITE_TEXEL,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let layers = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline plaza material layers"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&layers, 0, bytemuck::cast_slice(&[0u32; 4]));
        // The shader currently samples only base_map. The other bindings are
        // required by its layout but never sampled; no missing material data
        // is interpreted as a real normal, metallic or emissive map.
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline plaza built-in blank material"),
            layout: &self.layouts[2],
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: layers.as_entire_binding(),
                },
            ],
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline plaza material upload failed: {error}"));
        }
        Ok(PlazaMaterial {
            _texture: texture,
            _view: view,
            _sampler: sampler,
            _layers: layers,
            bind_group,
        })
    }

    pub(crate) async fn create(device: &wgpu::Device) -> Result<Self, String> {
        let frame_size = std::mem::size_of::<Frame>() as u64;
        if frame_size > device.limits().max_buffer_size || frame_size > device.limits().max_uniform_buffer_binding_size {
            return Err("offline opaque frame exceeds device limits".into());
        }
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layouts = create_layouts(device);
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline opaque frame"),
            size: frame_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline opaque frame"),
            layout: &layouts[0],
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("offline opaque"),
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("offline opaque"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let pipeline = device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
            label: Some("offline opaque"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_opaque"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_opaque"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(depth_state()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        // Terrain vertices are already in world space. Reuse the exact camera
        // buffer of the plaza, without requiring the incomplete terrain material.
        let depth_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("offline terrain AO depth"),
            bind_group_layouts: &[Some(&layouts[0])],
            immediate_size: 0,
        });
        let depth_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("offline terrain AO depth"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/portable_terrain_depth.wgsl").into()),
        });
        let terrain_depth_pipeline = device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
            label: Some("offline terrain AO depth"),
            layout: Some(&depth_layout),
            vertex: wgpu::VertexState {
                module: &depth_shader,
                entry_point: Some("vs_terrain_depth"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            fragment: None,
            primitive: Default::default(),
            depth_stencil: Some(depth_state()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline opaque initialization failed: {error}"));
        }
        Ok(Self {
            layouts,
            pipeline,
            terrain_depth_pipeline,
            frame_buffer,
            frame_bind_group,
        })
    }

    pub(crate) async fn upload_camera(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: glam::Mat4,
        projection: glam::Mat4,
        eye: glam::Vec3,
        sun: glam::Vec3,
    ) -> Result<(), String> {
        let frame = camera_frame(view, projection, eye, sun)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline camera upload failed: {error}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_terrain_shader_is_separate_and_valid() {
        let (helpers, _) = TERRAIN_SOURCE.split_once("// Inputs must be supplied").expect("terrain helpers");
        let source = format!("{helpers}\n{LIMITED_TERRAIN_SOURCE}");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .expect("limited terrain shader");
        assert_eq!(
            module
                .global_variables
                .iter()
                .filter(|(_, variable)| variable.binding.is_some())
                .count(),
            1
        );
        let frame = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("LimitedFrame"))
            .expect("frame")
            .1;
        let naga::TypeInner::Struct { span, .. } = &frame.inner else {
            panic!("frame is not a struct")
        };
        assert_eq!(*span as usize, std::mem::size_of::<LimitedTerrainFrame>());
        assert!(LIMITED_TERRAIN_SOURCE.contains("input.uv.x"));
        assert!(LIMITED_TERRAIN_SOURCE.contains("compact_terrain_palette(weights)"));
    }

    #[test]
    fn limited_terrain_frame_uses_shared_sky_and_rejects_bad_inputs() {
        let sky = crate::types::SkyParams::default();
        let frame = limited_terrain_frame(glam::Mat4::IDENTITY, glam::Vec3::Z * 2.0, &sky).expect("frame");
        let (sun, ambient) = terrain_atmospheric_light(&sky).expect("sky");
        assert_eq!(frame.sun_dir, [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(frame.sunlit, sun.extend(0.0).to_array());
        assert_eq!(frame.amblit, ambient.extend(0.0).to_array());
        assert!(limited_terrain_frame(glam::Mat4::IDENTITY, glam::Vec3::ZERO, &sky).is_err());
        assert!(limited_terrain_frame(glam::Mat4::IDENTITY, glam::Vec3::splat(f32::NAN), &sky).is_err());
    }

    fn terrain_lighting() -> TerrainLightingInputs {
        TerrainLightingInputs {
            indirect: glam::Vec3::new(0.1, 0.2, 0.3),
            shadow: 0.4,
            shadow_lift: 0.5,
            sun_glass: 0.6,
            sky_visibility: 0.8,
            viewport: [1920, 1080],
        }
    }

    #[test]
    fn shadow_uniform_preserves_producer_cascades_and_rejects_bad_splits() {
        let matrices = [
            glam::Mat4::from_translation(glam::Vec3::X),
            glam::Mat4::from_scale(glam::Vec3::splat(2.0)),
            glam::Mat4::IDENTITY,
        ];
        let uniform = terrain_shadows(&matrices, [8.0, 30.0, 100.0], 0x2100).expect("shadow uniform");
        assert_eq!(uniform.cascade_vp, matrices.map(|m| m.to_cols_array_2d()));
        assert_eq!(uniform.splits, [8.0, 30.0, 100.0, 0.0]);
        assert_eq!(uniform.flags, [1, 0x2100, 0, 0]);
        assert!(terrain_shadows(&matrices, [8.0, 8.0, 100.0], 0).is_err());
        assert!(terrain_shadows(&matrices, [8.0, f32::NAN, 100.0], 0).is_err());
        let mut bad = matrices;
        bad[0].x_axis.x = f32::NAN;
        assert!(terrain_shadows(&bad, [8.0, 30.0, 100.0], 0).is_err());
    }

    #[test]
    fn terrain_frame_packs_sky_and_explicit_inputs() {
        let mut sky = crate::types::SkyParams {
            classic: true,
            colored_ambient: true,
            ..Default::default()
        };
        let matrix = glam::Mat4::from_translation(glam::Vec3::new(1.0, 2.0, 3.0));
        let light = terrain_lighting();
        let camera = glam::Vec3::new(4.0, 5.0, 6.0);
        let frame = terrain_frame(matrix, camera, glam::Vec3::Z * 2.0, &sky, &light).expect("frame");
        let (sun, ambient) = terrain_atmospheric_light(&sky).expect("sky");
        assert_eq!(frame.view_proj, matrix.to_cols_array_2d());
        assert_eq!(frame.camera_pos, [4.0, 5.0, 6.0, 1.0]);
        assert_eq!(frame.sun_dir, [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(frame.sunlit, sun.extend(0.0).to_array());
        assert_eq!(frame.amblit, ambient.extend(0.0).to_array());
        assert_eq!(frame.indirect, [0.1, 0.2, 0.3, 0.0]);
        assert_eq!(frame.effects, [0.4, 0.5, 0.6, 0.0]);
        assert_eq!(frame.screen, [1920.0, 1080.0, 1.0 / 1920.0, 1.0 / 1080.0]);
        assert_eq!(frame.modes, [0.8, 1.0, 1.0, 0.0]);
        assert_eq!(frame.blue_density, sky.blue_density.extend(sky.haze_density).to_array());
        assert_eq!(frame.blue_horizon, sky.blue_horizon.extend(sky.haze_horizon).to_array());
        assert_eq!(frame.glow, sky.glow.extend(sky.max_y.max(1.0)).to_array());
        assert_eq!(frame.sky_light, sky.light_norm.extend(sky.sun_moon_glow_factor).to_array());
        assert_eq!(frame.atmosphere, [sky.distance_multiplier, sky.cloud_shadow, sky.hdr_scale, 0.0]);
        assert!(terrain_frame(matrix, camera, glam::Vec3::ZERO, &sky, &light).is_err());
        let mut bad = terrain_lighting();
        bad.viewport[0] = 0;
        assert!(terrain_frame(matrix, camera, glam::Vec3::Z, &sky, &bad).is_err());
        sky.light_norm.x = f32::NAN;
        assert!(terrain_frame(matrix, camera, glam::Vec3::Z, &sky, &light).is_err());
        sky = crate::types::SkyParams::default();
        sky.distance_multiplier = f32::NAN;
        assert!(terrain_frame(matrix, camera, glam::Vec3::Z, &sky, &light).is_err());
    }

    #[test]
    fn terrain_atmospheric_terms_follow_shared_sky_and_desktop_shader() {
        let mut sky = crate::types::SkyParams::default();
        let (sun, ambient) = terrain_atmospheric_light(&sky).expect("default sky");
        let density = sky.blue_density + glam::Vec3::splat(sky.haze_density * 0.25);
        for i in 0..3 {
            let expected = sky.object_sunlight[i] * (-density[i] * sky.density_multiplier * sky.max_y / sky.light_norm.z.max(1.0e-6)).exp();
            let mixed = sky.ambient[i] + (1.0 - sky.ambient[i]) * sky.cloud_shadow * 0.5;
            assert!((sun[i] - expected).abs() < 1.0e-6);
            assert!((ambient[i] - mixed.max(0.0).powf(0.9) * 0.57).abs() < 1.0e-6);
        }
        sky.colored_ambient = true;
        let (_, colored) = terrain_atmospheric_light(&sky).expect("colored sky");
        let mixed = sky.ambient + (glam::Vec3::ONE - sky.ambient) * sky.cloud_shadow * 0.5;
        assert!((colored - mixed.max(glam::Vec3::ZERO) * 0.7).length() < 1.0e-6);
        sky.object_sunlight.x = f32::NAN;
        assert!(terrain_atmospheric_light(&sky).is_none());
    }

    #[test]
    fn terrain_atmosphere_rejects_nonfinite_inputs_before_clamping() {
        let mut sky = crate::types::SkyParams::default();
        sky.light_norm.z = f32::NAN;
        assert!(terrain_atmospheric_light(&sky).is_none());
        sky = crate::types::SkyParams::default();
        sky.ambient.x = f32::NAN;
        assert!(terrain_atmospheric_light(&sky).is_none());
        sky = crate::types::SkyParams::default();
        sky.cloud_shadow = f32::INFINITY;
        assert!(terrain_atmospheric_light(&sky).is_none());
    }

    #[test]
    fn compact_terrain_helpers_validate_and_follow_desktop_constants() {
        let module = naga::front::wgsl::parse_str(TERRAIN_SOURCE).unwrap_or_else(|e| panic!("{}", e.emit_to_string(TERRAIN_SOURCE)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .expect("compact terrain helpers");
        let desktop = include_str!("shaders/env.wgsl");
        fn ramp(source: &str) -> &str {
            let start = source.find("const TERRAIN_ALPHA_RAMP:").expect("ramp");
            let end = source[start..].find(");").expect("ramp end") + start + 2;
            &source[start..end]
        }
        assert_eq!(ramp(TERRAIN_SOURCE), ramp(desktop));
        assert!(module.entry_points.iter().any(|e| e.name == "vs_compact_terrain"));
        assert!(module.entry_points.iter().any(|e| e.name == "fs_compact_terrain"));
        let frame = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("TerrainFrame"))
            .expect("terrain frame")
            .1;
        let naga::TypeInner::Struct { span, members } = &frame.inner else {
            panic!("terrain frame is not a struct")
        };
        assert_eq!(*span as usize, std::mem::size_of::<TerrainFrame>());
        assert_eq!(
            members.iter().map(|m| m.offset).collect::<Vec<_>>(),
            [0, 64, 80, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 256, 272]
        );
        let mut bindings: Vec<_> = module
            .global_variables
            .iter()
            .filter_map(|(_, v)| v.binding.as_ref().map(|b| (b.group, b.binding)))
            .collect();
        bindings.sort_unstable();
        assert_eq!(bindings, [(0, 0), (1, 0), (1, 1), (2, 0), (2, 1), (2, 2)]);
        let shadows = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("TerrainShadows"))
            .expect("shadow uniform")
            .1;
        let naga::TypeInner::Struct { span, members } = &shadows.inner else {
            panic!("shadow uniform is not a struct")
        };
        assert_eq!(*span as usize, std::mem::size_of::<TerrainShadows>());
        assert_eq!(members.iter().map(|m| m.offset).collect::<Vec<_>>(), [0, 192, 208]);
        for expression in [
            "let texel = 2.0 / f32(textureDimensions(",
            "let spacing = clamp(half_uv * (2.0 / 3.0), 0.5 * texel, 2.0 * texel);",
            "var receiver_bias = 2.0 * texel * radius * 2.0 * depth_per_metre;",
            "let band = (end - start) * 0.15;",
            "let fade = clamp((splits.z - view_depth) / (splits.z * 0.1), 0.0, 1.0);",
        ] {
            let common = include_str!("shaders/common.wgsl");
            assert!(common.contains(expression) && TERRAIN_SOURCE.contains(expression), "{expression}");
        }
        assert!(TERRAIN_SOURCE.contains("input.clip.xy * terrain_frame.screen.zw"));
        assert!(TERRAIN_SOURCE.contains("textureSampleLevel(terrain_ao, terrain_ao_sampler"));
        assert!(TERRAIN_SOURCE.contains("terrain_frame.effects.z, ao, terrain_frame.modes.x"));
        for line in [
            "let p0 = vec3<f32>(0.62, 0.55, 0.40);",
            "let p1 = vec3<f32>(0.20, 0.32, 0.14);",
            "let p2 = vec3<f32>(0.30, 0.25, 0.18);",
            "let p3 = vec3<f32>(0.42, 0.42, 0.44);",
            "return vec4<f32>(af * a1, af * (1.0 - a1), (1.0 - af) * a2, (1.0 - af) * (1.0 - a2));",
        ] {
            assert!(desktop.contains(line), "desktop changed: {line}");
            assert!(TERRAIN_SOURCE.contains(line), "compact changed: {line}");
        }
        assert!(TERRAIN_SOURCE.contains("input.world_pos - terrain_frame.camera_pos.xyz"));
        assert!(TERRAIN_SOURCE.contains("exp(-combined * density_dist * terrain_frame.atmosphere.x)"));
        assert!(TERRAIN_SOURCE.contains("terrain_srgb_to_linear(scattered * 2.0) * terrain_frame.atmosphere.z"));
        let common = include_str!("shaders/common.wgsl");
        for line in [
            "let lo = c / 12.92;",
            "let hi = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));",
            "let effect = occluded - vec3<f32>(0.2 * (occluded.r + occluded.g + occluded.b) / 3.0);",
            "let rel_pos_norm = normalize(rel_pos + up_axis * 1e-6);",
            "let blue_weight = blue_density / combined;",
            "let haze_weight = vec3<f32>(haze_density) / combined;",
        ] {
            assert!(common.contains(line), "desktop changed: {line}");
            assert!(TERRAIN_SOURCE.contains(line), "compact changed: {line}");
        }
    }

    #[test]
    fn offline_opaque_pipeline_initializes_on_a_default_limit_device() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&Default::default())).expect("offline opaque test requires a GPU adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("offline opaque test device");
        let resources = pollster::block_on(OfflineOpaque::create(&device)).expect("compact opaque pipeline must initialize");
        let terrain = pollster::block_on(OfflineTerrain::create(&device)).expect("compact terrain pipeline must initialize");
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offline AO test depth"),
            size: wgpu::Extent3d {
                width: 32,
                height: 32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: crate::renderer::DEPTH_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let gtao = crate::gtao::Gtao::new(&device);
        let targets = gtao.targets(&device, &depth.create_view(&Default::default()), None, 32, 32, 1);
        let _ao_group = pollster::block_on(terrain.bind_ao(&device, &targets.result)).expect("actual GTAO output must bind to terrain");
        pollster::block_on(terrain.upload_frame(
            &device,
            &queue,
            glam::Mat4::IDENTITY,
            glam::Vec3::ZERO,
            glam::Vec3::Z,
            &crate::types::SkyParams::default(),
            &terrain_lighting(),
        ))
        .expect("terrain uniform upload");
        assert_eq!(resources.layouts.len(), 3);
        let eye = glam::Vec3::new(132.0, 126.0, 26.0);
        let view = glam::camera::rh::view::look_to_mat4(eye, glam::Vec3::X, glam::Vec3::Z);
        let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.0, 1.5, 0.1);
        pollster::block_on(resources.upload_camera(&device, &queue, view, projection, eye, glam::Vec3::Z)).expect("compact camera upload");
        let _material =
            pollster::block_on(resources.plaza_material(&device, &queue)).expect("built-in plaza material upload and bind group");
    }

    #[test]
    fn portable_opaque_validates_and_layout_matches_shader() {
        let module = naga::front::wgsl::parse_str(SOURCE).unwrap_or_else(|e| panic!("{}", e.emit_to_string(SOURCE)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .expect("portable opaque shader");
        assert!(module.entry_points.iter().any(|e| e.name == "vs_opaque"));
        assert!(module.entry_points.iter().any(|e| e.name == "fs_opaque"));
        let mut actual: Vec<_> = module
            .global_variables
            .iter()
            .filter_map(|(_, v)| v.binding.as_ref().map(|b| (b.group, b.binding)))
            .collect();
        actual.sort_unstable();
        let expected: Vec<_> = entries()
            .iter()
            .enumerate()
            .flat_map(|(group, entries)| entries.iter().map(move |e| (group as u32, e.binding)))
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(
            entries()[2]
                .iter()
                .filter(|e| matches!(e.ty, wgpu::BindingType::Texture { .. }))
                .count(),
            4
        );
        // The three unused bindings must not silently become fabricated maps.
        assert_eq!(SOURCE.matches("textureSample(").count(), 1);
        assert!(SOURCE.contains("textureSample(base_map,"));
        assert_eq!(crate::textures::WHITE_TEXEL, [255; 4]);
        assert_eq!(depth_state().depth_write_enabled, Some(true));
        assert_eq!(depth_state().depth_compare, Some(wgpu::CompareFunction::GreaterEqual));
        let record = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("DrawRecord"))
            .expect("record")
            .1;
        let naga::TypeInner::Struct { span, .. } = &record.inner else {
            panic!("record is not a struct")
        };
        assert_eq!(*span as usize, std::mem::size_of::<crate::types::DrawRecord>());
        assert_eq!(vertex_layout().array_stride, 24);
        assert_eq!(VERTEX_ATTRIBUTES.map(|a| a.offset), [0, 12, 16]);
        let frame = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("Frame"))
            .expect("frame")
            .1;
        let naga::TypeInner::Struct { span, members } = &frame.inner else {
            panic!("frame is not a struct")
        };
        assert_eq!(*span as usize, std::mem::size_of::<Frame>());
        assert_eq!(
            members.iter().map(|m| m.offset).collect::<Vec<_>>(),
            [0, 64, 128, 192, 256, 272, 288, 304, 320]
        );
    }

    #[test]
    fn camera_relative_matrix_matches_world_projection_and_rejects_bad_inputs() {
        let eye = glam::Vec3::new(132.0, 126.0, 26.0);
        let view = glam::camera::rh::view::look_to_mat4(eye, glam::Vec3::X, glam::Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.0, 1.5, 0.1);
        let sun = glam::Vec3::new(0.55, 0.35, 0.6);
        let frame = camera_frame(view, proj, eye, sun).unwrap();
        assert_eq!(frame.sun_dir, sun.normalize().extend(0.0).to_array());
        let p = eye + glam::Vec3::new(5.0, 1.0, 2.0);
        let a = proj * view * p.extend(1.0);
        let b = glam::Mat4::from_cols_array_2d(&frame.eye_view_proj) * (p - eye).extend(1.0);
        assert!((a - b).length() < 0.0001);
        assert!(camera_frame(view, glam::Mat4::ZERO, eye, sun).is_err());
        assert!(camera_frame(view, proj, glam::Vec3::splat(f32::NAN), sun).is_err());
        assert!(camera_frame(view, proj, eye, glam::Vec3::ZERO).is_err());
        assert!(camera_frame(view, proj, eye, glam::Vec3::splat(f32::NAN)).is_err());
    }
}
