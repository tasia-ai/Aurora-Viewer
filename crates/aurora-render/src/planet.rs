//! The World Map's spherical planet, drawn on the GPU in the viewer's
//! renderer and handed to egui as a native texture. The pass owns its own
//! colour and depth attachments: the surface writes depth, the atmosphere
//! is a translucent shell and the stars are behind both. It never touches
//! the scene's draw lists or the resident's view of the world.

use crate::pipeline_cache::CachedPipelines;
use bytemuck::{Pod, Zeroable};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A frame of the planet camera. The viewer owns the projection matrices so
/// the same math places the map's marks and draws the globe.
#[derive(Clone)]
pub struct PlanetView {
    /// Column-major matrices (`Mat4::to_cols_array`).
    pub view_proj: [f32; 16],
    pub inv_view_proj: [f32; 16],
    pub eye: [f32; 3],
    /// Direction to the sun and the planet's radius, in world units.
    pub sun: [f32; 4],
    /// Grid centre of `texture`, in metres.
    pub texture_center: [f32; 2],
    /// Half-width of `texture` in grid metres.
    pub texture_half_extent: f32,
    /// Stereographic scale: grid metres per unit of the sphere's plane.
    pub projection_scale: f32,
    /// Existing map tiles, sampled by inverse stereographic projection.
    /// `None` draws an honest ocean while tiles are unavailable.
    pub texture: Option<Arc<egui::ColorImage>>,
    /// Changes only when `texture`'s pixels change.
    pub texture_version: u64,
    /// Live grid-derived land/water mask. `None` keeps the ocean backdrop.
    pub live_mask: Option<Arc<egui::ColorImage>>,
    /// Grid centre of `live_mask`, in metres.
    pub live_mask_center: [f32; 2],
    /// Half-width of `live_mask` in grid metres.
    pub live_mask_half_extent: f32,
    /// Changes only when the mask's pixels change.
    pub live_mask_version: u64,
    /// 0 low, 1 balanced, 2 high.
    pub quality: u8,
    pub time: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [f32; 16],
    inv_view_proj: [f32; 16],
    camera: [f32; 4],
    sun: [f32; 4],
    params: [f32; 4],
    texture_center: [f32; 4],
    // xy: mask centre (m), z: mask half-extent (m), w: mask enabled.
    live_mask: [f32; 4],
    // x: relief as a fraction of the radius, y: bump strength.
    terrain: [f32; 4],
}

struct Region {
    id: egui::Id,
    view: PlanetView,
}

/// Two planet callbacks are never the same outside-view picture: the camera
/// moves even when the resident leaves the map alone.
pub fn same(a: &egui::PaintCallback, b: &egui::PaintCallback) -> Option<bool> {
    let _ = (a.callback.downcast_ref::<Region>()?, b.callback.downcast_ref::<Region>()?);
    Some(false)
}

/// Add the planet's placeholder to the UI. The renderer replaces it with the
/// finished texture before egui tessellates the frame.
pub fn paint(painter: &egui::Painter, rect: egui::Rect, id: egui::Id, view: PlanetView) {
    if rect.is_positive() && painter.is_visible() {
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(Region { id, view }),
        });
    }
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}

struct Mesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

/// Samples on the MSAA attachment. Four is the viewer's usual smooth setting;
/// a low-end card that refuses it gets no planet rather than a black window.
const SAMPLES: u32 = 4;

fn sphere(device: &wgpu::Device, quality: u8) -> Mesh {
    // Relief is displaced per vertex and shaded per fragment: the higher mesh
    // keeps a coastline from looking like a straight chord on the horizon.
    let (lon, lat) = match quality {
        0 => (128, 64),
        1 => (256, 128),
        _ => (384, 192),
    };
    let mut vertices = Vec::with_capacity((lon + 1) * (lat + 1));
    for y in 0..=lat {
        let phi = y as f32 * std::f32::consts::PI / lat as f32;
        let (south, up) = phi.sin_cos();
        for x in 0..=lon {
            let theta = x as f32 * std::f32::consts::TAU / lon as f32;
            let (east, north) = theta.sin_cos();
            let normal = [south * north, south * east, up];
            vertices.push(Vertex { position: normal, normal });
        }
    }
    let mut indices = Vec::with_capacity(lon * lat * 6);
    for y in 0..lat {
        for x in 0..lon {
            let a = (y * (lon + 1) + x) as u32;
            let b = a + 1;
            let c = a + lon as u32 + 1;
            let d = c + 1;
            // Outward-facing: the surface culls back faces, the atmosphere
            // culls front faces so only its limb survives the depth test.
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    let buffer = |label, bytes: &[u8], usage| crate::gpu_alloc::buffer_init(device, label, bytes, usage);
    Mesh {
        vertices: buffer("Planet sphere", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
        indices: buffer("Planet sphere indices", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
        count: indices.len() as u32,
    }
}

struct Pipelines {
    layout: wgpu::BindGroupLayout,
    sky: wgpu::RenderPipeline,
    surface: wgpu::RenderPipeline,
    atmosphere: wgpu::RenderPipeline,
    mask_sampler: wgpu::Sampler,
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Planet"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/planet.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Planet frame"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // The live mask is sampled in the vertex stage too: real
                // heights lift the sphere, not just its fragment colour.
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Planet"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        };
        let depth = |write| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        })];
        let mesh_vertex = |entry: &'static str| wgpu::VertexState {
            module: &shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            buffers: &buffers,
        };
        let make = |label, vertex: wgpu::VertexState, entry, blend, cull, write| {
            device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex,
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { blend, ..target })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(depth(write)),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let mask_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Pipelines {
            layout,
            mask_sampler,
            sky: make(
                "Planet sky",
                wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_sky"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                "fs_sky",
                None,
                None,
                false,
            ),
            surface: make(
                "Planet surface",
                mesh_vertex("vs_surface"),
                "fs_surface",
                None,
                Some(wgpu::Face::Back),
                true,
            ),
            atmosphere: make(
                "Planet atmosphere",
                mesh_vertex("vs_atmosphere"),
                "fs_atmosphere",
                Some(wgpu::BlendState::ALPHA_BLENDING),
                Some(wgpu::Face::Front),
                false,
            ),
        }
    }
}

struct Target {
    size: [u32; 2],
    color_view: wgpu::TextureView,
    resolve_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    texture: egui::TextureId,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback: (wgpu::Texture, wgpu::TextureView),
    imagery: Option<(wgpu::Texture, wgpu::TextureView)>,
    imagery_version: u64,
    mask: Option<(wgpu::Texture, wgpu::TextureView)>,
    mask_version: u64,
}

impl Target {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, egui: &mut egui_wgpu::Renderer, size: [u32; 2]) -> Option<Self> {
        let make = |label, samples, format, usage, bytes| {
            let desc = wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            };
            crate::gpu_alloc::try_texture(device, &desc, &Default::default(), bytes, false).ok()
        };
        let bytes = u64::from(size[0]) * u64::from(size[1]) * 4 * u64::from(SAMPLES);
        let (_resolve, resolve_view) = make(
            "Planet picture",
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            bytes / u64::from(SAMPLES),
        )?;
        let (color, color_view) = make(
            "Planet smooth",
            SAMPLES,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            bytes,
        )?;
        let (depth, depth_view) = make(
            "Planet depth",
            SAMPLES,
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            bytes * 2,
        )?;
        let texture = egui.register_native_texture(device, &resolve_view, wgpu::FilterMode::Linear);
        let uniform = crate::gpu_alloc::buffer_init(
            device,
            "Planet frame",
            bytemuck::bytes_of(&Globals::zeroed()),
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let desc = wgpu::TextureDescriptor {
            label: Some("Planet ocean fallback"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        };
        let fallback = crate::gpu_alloc::try_texture(device, &desc, &Default::default(), 4, false).ok()?;
        queue.write_texture(
            fallback.0.as_image_copy(),
            &[12u8, 38, 74, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let _ = color;
        let _ = depth;
        Some(Target {
            size,
            color_view,
            resolve_view,
            depth_view,
            texture,
            uniform,
            sampler,
            fallback,
            imagery: None,
            imagery_version: u64::MAX,
            mask: None,
            mask_version: u64::MAX,
        })
    }
}

#[derive(Default)]
pub struct Cache {
    pipelines: Option<Pipelines>,
    targets: HashMap<egui::Id, Target>,
    meshes: HashMap<u8, Mesh>,
    seen: HashSet<egui::Id>,
}

impl Cache {
    /// Draw the callbacks of this frame into their textures and replace
    /// them with ordinary egui meshes. No GPU work is waited for.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        egui: &mut egui_wgpu::Renderer,
        primitives: &mut [egui::ClippedPrimitive],
        scale: f32,
    ) {
        self.seen.clear();
        for primitive in primitives.iter_mut() {
            let egui::epaint::Primitive::Callback(callback) = &primitive.primitive else {
                continue;
            };
            let Some(region) = callback.callback.downcast_ref::<Region>() else {
                continue;
            };
            let rect = callback.rect;
            if !primitive.clip_rect.intersects(rect) {
                primitive.primitive = egui::epaint::Primitive::Mesh(egui::Mesh::default());
                primitive.clip_rect = egui::Rect::NOTHING;
                continue;
            }
            let size = crate::preview::target_size(rect.size(), scale);
            if self.targets.get(&region.id).is_none_or(|t| t.size != size) {
                if let Some(old) = self.targets.remove(&region.id) {
                    egui.free_texture(&old.texture);
                }
                let Some(target) = Target::new(device, queue, egui, size) else {
                    log::warn!("planet: no room for a {size:?} map target");
                    primitive.primitive = egui::epaint::Primitive::Mesh(egui::Mesh::default());
                    primitive.clip_rect = egui::Rect::NOTHING;
                    continue;
                };
                self.targets.insert(region.id, target);
            }
            let pipelines = self.pipelines.get_or_insert_with(|| Pipelines::new(device));
            let mesh = self
                .meshes
                .entry(region.view.quality)
                .or_insert_with(|| sphere(device, region.view.quality));
            let target = self.targets.get_mut(&region.id).expect("planet target initialized");
            Self::draw(device, queue, encoder, pipelines, target, mesh, &region.view);
            self.seen.insert(region.id);
            let texture = target.texture;
            let mut image = egui::Mesh::with_texture(texture);
            image.add_rect_with_uv(
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            primitive.primitive = egui::epaint::Primitive::Mesh(image);
        }
        self.targets.retain(|id, target| {
            if self.seen.contains(id) {
                true
            } else {
                egui.free_texture(&target.texture);
                false
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &Pipelines,
        target: &mut Target,
        mesh: &Mesh,
        view: &PlanetView,
    ) {
        let globals = Globals {
            view_proj: view.view_proj,
            inv_view_proj: view.inv_view_proj,
            camera: [view.eye[0], view.eye[1], view.eye[2], view.time],
            sun: view.sun,
            params: [
                view.texture_half_extent,
                view.projection_scale,
                if view.texture.is_some() { 1.0 } else { 0.0 },
                view.time,
            ],
            texture_center: [view.texture_center[0], view.texture_center[1], 0.0, 0.0],
            live_mask: [
                view.live_mask_center[0],
                view.live_mask_center[1],
                view.live_mask_half_extent.max(1.0),
                if view.live_mask.is_some() { 1.0 } else { 0.0 },
            ],
            terrain: [0.018, 0.9, 0.0, 0.0],
        };
        queue.write_buffer(&target.uniform, 0, bytemuck::bytes_of(&globals));
        if let Some(image) = view.texture.as_deref()
            && target.imagery_version != view.texture_version
        {
            match upload_image(device, queue, image) {
                Some((texture, texture_view)) => {
                    target.imagery = Some((texture, texture_view));
                    target.imagery_version = view.texture_version;
                }
                None => {
                    log::warn!("planet: no room for the map imagery");
                    target.imagery = None;
                }
            }
        }
        if let Some(image) = view.live_mask.as_deref()
            && target.mask_version != view.live_mask_version
        {
            match upload_image(device, queue, image) {
                Some((texture, texture_view)) => {
                    target.mask = Some((texture, texture_view));
                    target.mask_version = view.live_mask_version;
                }
                None => {
                    log::warn!("planet: no room for the live land mask");
                    target.mask = None;
                }
            }
        }
        let imagery = target.imagery.as_ref().map(|(_, v)| v).unwrap_or(&target.fallback.1);
        let mask = target.mask.as_ref().map(|(_, v)| v).unwrap_or(&target.fallback.1);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Planet frame"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: target.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(imagery),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&target.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(mask),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&pipelines.mask_sampler),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Planet"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                resolve_target: Some(&target.resolve_view),
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&pipelines.sky);
        pass.draw(0..3, 0..1);
        pass.set_pipeline(&pipelines.surface);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.count, 0, 0..1);
        pass.set_pipeline(&pipelines.atmosphere);
        pass.draw_indexed(0..mesh.count, 0, 0..1);
    }
}

fn upload_image(device: &wgpu::Device, queue: &wgpu::Queue, image: &egui::ColorImage) -> Option<(wgpu::Texture, wgpu::TextureView)> {
    if image.width() == 0 || image.height() == 0 {
        return None;
    }
    let desc = wgpu::TextureDescriptor {
        label: Some("Planet map imagery"),
        size: wgpu::Extent3d {
            width: image.width() as u32,
            height: image.height() as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    let (texture, view) = crate::gpu_alloc::try_texture(
        device,
        &desc,
        &Default::default(),
        u64::from(image.width() as u32) * u64::from(image.height() as u32) * 4,
        false,
    )
    .ok()?;
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| [p.r(), p.g(), p.b(), p.a()]).collect();
    queue.write_texture(
        texture.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(image.width() as u32 * 4),
            rows_per_image: Some(image.height() as u32),
        },
        wgpu::Extent3d {
            width: image.width() as u32,
            height: image.height() as u32,
            depth_or_array_layers: 1,
        },
    );
    Some((texture, view))
}

#[cfg(test)]
mod tests {
    #[test]
    fn planet_sphere_stays_in_the_thirty_two_bit_index_range() {
        for quality in 0..=2 {
            let (lon, lat) = match quality {
                0 => (128, 64),
                1 => (256, 128),
                _ => (384, 192),
            };
            assert!((lon + 1) * (lat + 1) <= u32::MAX as usize + 1);
        }
    }
}
