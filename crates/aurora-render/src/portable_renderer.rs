//! Browser-only resource owner for the portable post pass.
//!
//! This is not a scene renderer: no scene submission or presentation is
//! exposed until the remaining frame graph has its own validated wiring.

use crate::pipeline_cache::CachedPipelines;
use crate::portable_post::{self, PortablePost, PortablePostTargets};

const OFFLINE_REVERSE_DEPTH_CLEAR: f32 = 0.0;

// Three native cascade tiles occupy a 2x2 atlas; the fourth tile is unused
// until a real projector producer exists.
struct OfflineShadow {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    matrices: [glam::Mat4; 3],
    splits: [f32; 3],
    tile_size: u32,
    produced_frame: Option<(u32, u32, u64)>,
}

fn shadow_atlas_side(cascade: u32, limit: u32) -> Result<u32, String> {
    let side = cascade.checked_mul(2).ok_or("shadow atlas size overflow")?;
    if cascade == 0 || side > limit {
        return Err("shadow atlas exceeds device limits".into());
    }
    Ok(side)
}

fn validate_shadow_casters(alpha: bool, skinned: bool) -> Result<(), &'static str> {
    if alpha {
        return Err("alpha shadow casters are unsupported");
    }
    if skinned {
        return Err("skinned shadow casters are unsupported");
    }
    Ok(())
}

fn shadow_tile(cascade: usize, size: u32) -> (u32, u32) {
    ((cascade as u32 % 2) * size, (cascade as u32 / 2) * size)
}

fn shadow_mvp_matrices(cascades: &[glam::Mat4; 3], faces: &[PlazaFace]) -> [Vec<[[f32; 4]; 4]>; 3] {
    cascades.map(|cascade| {
        faces
            .iter()
            .map(|face| (cascade * glam::Mat4::from_cols_array_2d(&face.model)).to_cols_array_2d())
            .chain(std::iter::once(cascade.to_cols_array_2d()))
            .collect()
    })
}

/// Bounded diagnostic categories; driver messages never leave the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticMapError {
    ValidationCopy,
    ValidationRenderPass,
    ValidationPipeline,
    ValidationBindGroup,
    ValidationBuffer,
    ValidationTexture,
    ValidationOther,
    OutOfMemory,
    MapFailed,
    MappedRangeUnavailable,
}

impl DiagnosticMapError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ValidationCopy => "map:validation-copy",
            Self::ValidationRenderPass => "map:validation-render-pass",
            Self::ValidationPipeline => "map:validation-pipeline",
            Self::ValidationBindGroup => "map:validation-bind-group",
            Self::ValidationBuffer => "map:validation-buffer",
            Self::ValidationTexture => "map:validation-texture",
            Self::ValidationOther => "map:validation-other",
            Self::OutOfMemory => "map:out-of-memory",
            Self::MapFailed => "map:failed",
            Self::MappedRangeUnavailable => "mapped-range:unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticStage {
    Hdr,
    Final,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfflineDiagnostic {
    Complete {
        width: u32,
        height: u32,
        hdr_nonzero: usize,
        final_nonzero: usize,
    },
    Failed {
        stage: DiagnosticStage,
        error: DiagnosticMapError,
    },
}

impl OfflineDiagnostic {
    /// Only fixed categories and synthetic pixel counts are exposed.
    pub fn summary(&self) -> String {
        match self {
            Self::Complete {
                width,
                height,
                hdr_nonzero,
                final_nonzero,
            } => format!("gpu_complete width={width} height={height} hdr_nonzero={hdr_nonzero} final_nonzero={final_nonzero}"),
            Self::Failed { stage, error } => format!(
                "gpu:{}-{}",
                match stage {
                    DiagnosticStage::Hdr => "hdr",
                    DiagnosticStage::Final => "final",
                },
                error.as_str()
            ),
        }
    }
}

#[allow(dead_code)] // Kept separate from native startup until the frame graph exists.
pub struct PortableRenderer<'window> {
    surface: wgpu::Surface<'window>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    post: PortablePost,
    scene: SceneKind,
    plaza_buffers: Option<PlazaBuffers>,
    terrain_buffers: Option<PlazaBuffers>,
    plaza_material: Option<crate::portable_opaque::PlazaMaterial>,
    plaza_draws: Option<PlazaDraws>,
    camera_ready: bool,
    ao_projection: Option<glam::Mat4>,
    offline_ao: Option<OfflineAo>,
    offline_shadow: Option<OfflineShadow>,
    offline_terrain_pipeline: Option<crate::portable_opaque::OfflineTerrain>,
    limited_terrain: Option<crate::portable_opaque::LimitedOfflineTerrain>,
    demo_lighting: Option<crate::portable_demo_lighting::DemoLighting>,
    offline_probe: Option<crate::portable_demo_lighting::ProbeTargets>,
    // The producer retains the initial journal until a consumer is ready.
    #[cfg(target_arch = "wasm32")]
    producer: Option<crate::frame_producer::PortableProducer>,
    // None after a failed surface reconfiguration: never use mismatched targets.
    targets: Option<PortablePostTargets>,
}

#[allow(dead_code)]
impl<'window> PortableRenderer<'window> {
    /// Storage availability does not imply captured or filtered lighting.
    pub fn offline_probe_storage_available(&self) -> bool {
        self.offline_probe.is_some()
    }

    /// Initialize only the portable resources, not the guarded scene renderer.
    #[cfg(target_arch = "wasm32")]
    pub async fn start<W>(window: std::sync::Arc<W>, width: u32, height: u32) -> Result<PortableRenderer<'static>, String>
    where
        W: wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle + Send + Sync + 'static,
    {
        Self::start_with_mode(window, width, height, StartupMode::Full).await
    }

    /// Offline demo initialization only: compact opaque pipeline, no producer,
    /// scene submission or presentation. This is not the normal viewer renderer.
    #[cfg(target_arch = "wasm32")]
    pub async fn start_offline_opaque<W>(window: std::sync::Arc<W>, width: u32, height: u32) -> Result<PortableRenderer<'static>, String>
    where
        W: wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle + Send + Sync + 'static,
    {
        Self::start_with_mode(window, width, height, StartupMode::OfflineOpaque).await
    }

    #[cfg(target_arch = "wasm32")]
    async fn start_with_mode<W>(
        window: std::sync::Arc<W>,
        width: u32,
        height: u32,
        mode: StartupMode,
    ) -> Result<PortableRenderer<'static>, String>
    where
        W: wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle + Send + Sync + 'static,
    {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = crate::BACKENDS;
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window).map_err(|_| "startup:surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(|_| "startup:adapter")?;
        let (device, queue) = adapter
            .request_device(&crate::main_thread::portable_device_descriptor(&adapter.limits()))
            .await
            .map_err(|_| "startup:device")?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .or_else(|| caps.formats.first().copied())
            .ok_or("startup:surface-format")?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: Default::default(),
            width: width.max(1),
            height: height.max(1),
            present_mode: crate::present::choose(&caps.present_modes, true, crate::present::forced()),
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portable post uniforms"),
            size: crate::renderer::portable_post_uniform_size(),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        PortableRenderer::new_with_mode(surface, device, queue, config, sampler, uniform, mode).await
    }

    /// The caller supplies the device and post inputs belonging to this surface.
    /// This does not bypass the native renderer's device guard.
    pub(crate) async fn new(
        surface: wgpu::Surface<'window>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        sampler: wgpu::Sampler,
        uniform: wgpu::Buffer,
    ) -> Result<Self, String> {
        Self::new_with_mode(surface, device, queue, config, sampler, uniform, StartupMode::Full).await
    }

    async fn new_with_mode(
        surface: wgpu::Surface<'window>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        sampler: wgpu::Sampler,
        uniform: wgpu::Buffer,
        mode: StartupMode,
    ) -> Result<Self, String> {
        let (post, targets) = portable_post::create_with_targets(&device, config.format, config.width, config.height, &sampler, &uniform)
            .await
            .map_err(|_| "startup:post")?;
        let scene = match mode {
            StartupMode::Full => SceneKind::Full(SceneResources::create(&device).await.map_err(|_| "startup:scene")?),
            StartupMode::OfflineOpaque => SceneKind::OfflineOpaque(
                crate::portable_opaque::OfflineOpaque::create(&device)
                    .await
                    .map_err(|_| "startup:offline-opaque")?,
            ),
        };
        // Storage is optional and does not make probe lighting available.
        let offline_probe = if matches!(mode, StartupMode::OfflineOpaque) {
            crate::portable_demo_lighting::ProbeTargets::allocate(&device).await.ok()
        } else {
            None
        };
        #[cfg(target_arch = "wasm32")]
        let producer = match mode {
            StartupMode::Full => Some(create_scene_producer(&device).await?),
            StartupMode::OfflineOpaque => None,
        };
        configure(&surface, &device, &config).await.map_err(|_| "startup:configure")?;
        Ok(Self {
            surface,
            device,
            queue,
            config,
            sampler,
            uniform,
            post,
            scene,
            plaza_buffers: None,
            terrain_buffers: None,
            plaza_material: None,
            plaza_draws: None,
            camera_ready: false,
            ao_projection: None,
            offline_ao: None,
            offline_shadow: None,
            offline_terrain_pipeline: None,
            limited_terrain: None,
            demo_lighting: None,
            offline_probe,
            #[cfg(target_arch = "wasm32")]
            producer,
            targets: Some(targets),
        })
    }

    /// Upload converted offline plaza geometry on this renderer's device.
    /// This retains buffers only; it does not bind or draw them.
    pub async fn upload_plaza_geometry(&mut self, vertices: &[crate::types::Vertex], indices: &[u32]) -> Result<(), String> {
        self.offline_ao = None;
        self.offline_shadow = None;
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("plaza upload requires the offline opaque renderer".into());
        }
        let (vertex_size, index_size) = plaza_buffer_sizes(vertices.len(), indices.len(), self.device.limits().max_buffer_size)?;
        validate_plaza_indices(vertices.len(), indices)?;
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let vertex = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline plaza vertices"),
            size: vertex_size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline plaza indices"),
            size: index_size,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&vertex, 0, bytemuck::cast_slice(vertices));
        self.queue.write_buffer(&index, 0, bytemuck::cast_slice(indices));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("plaza buffer upload failed: {error}"));
        }
        self.plaza_buffers = Some(PlazaBuffers {
            vertex,
            index,
            index_count: indices.len(),
        });
        self.plaza_draws = None;
        Ok(())
    }

    /// Retain the real offline terrain mesh separately from plaza resources.
    /// A mesh alone is not a terrain material: it is not drawn until the
    /// desktop terrain textures and composition bindings are available.
    pub async fn upload_offline_terrain_geometry(&mut self, vertices: &[crate::types::Vertex], indices: &[u32]) -> Result<(), String> {
        self.offline_ao = None;
        self.offline_shadow = None;
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("terrain upload requires the offline opaque renderer".into());
        }
        let (vertex_size, index_size) = plaza_buffer_sizes(vertices.len(), indices.len(), self.device.limits().max_buffer_size)?;
        validate_plaza_indices(vertices.len(), indices)?;
        terrain_index_count(indices.len())?;
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let vertex = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline terrain vertices"),
            size: vertex_size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline terrain indices"),
            size: index_size,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&vertex, 0, bytemuck::cast_slice(vertices));
        self.queue.write_buffer(&index, 0, bytemuck::cast_slice(indices));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if invalid.or(out_of_memory).is_some() {
            return Err("terrain buffer upload failed".into());
        }
        self.terrain_buffers = Some(PlazaBuffers {
            vertex,
            index,
            index_count: indices.len(),
        });
        Ok(())
    }

    /// Upload the camera prefix to the compact pipeline's own frame binding.
    /// This does not submit a scene or present a frame.
    pub async fn upload_offline_camera(
        &mut self,
        view: glam::Mat4,
        projection: glam::Mat4,
        eye: glam::Vec3,
        sun: glam::Vec3,
    ) -> Result<(), String> {
        self.offline_ao = None;
        self.offline_shadow = None;
        let SceneKind::OfflineOpaque(scene) = &self.scene else {
            return Err("camera upload requires the offline opaque renderer".into());
        };
        self.camera_ready = false;
        self.ao_projection = None;
        scene.upload_camera(&self.device, &self.queue, view, projection, eye, sun).await?;
        if let Some(terrain) = &self.limited_terrain {
            let lighting = self.demo_lighting.as_ref().ok_or("limited terrain lighting is missing")?;
            terrain.upload_frame(&self.queue, projection * view, sun, &lighting.sky)?;
        }
        self.camera_ready = true;
        self.ao_projection = Some(projection);
        Ok(())
    }

    /// Opt in only for the offline renderer; camera upload is required afterwards.
    pub async fn enable_limited_offline_terrain(&mut self) -> Result<(), String> {
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("limited terrain requires the offline renderer".into());
        }
        self.camera_ready = false;
        self.limited_terrain = Some(crate::portable_opaque::LimitedOfflineTerrain::create(&self.device).await?);
        Ok(())
    }

    /// Upload the plaza's built-in blank material; arbitrary assets are not accepted.
    pub async fn upload_plaza_material(&mut self) -> Result<(), String> {
        self.offline_ao = None;
        let SceneKind::OfflineOpaque(scene) = &self.scene else {
            return Err("plaza material requires the offline opaque renderer".into());
        };
        let material = scene.plaza_material(&self.device, &self.queue).await?;
        self.plaza_material = Some(material);
        Ok(())
    }

    /// Upload only the offline demo's bounded opaque face records.
    pub async fn upload_plaza_draws(&mut self, draws: &[PlazaFace]) -> Result<(), String> {
        self.offline_ao = None;
        self.offline_shadow = None;
        let SceneKind::OfflineOpaque(scene) = &self.scene else {
            return Err("plaza draws require the offline opaque renderer".into());
        };
        let buffers = self.plaza_buffers.as_ref().ok_or("plaza geometry is missing")?;
        validate_faces(draws, buffers.index_count, self.device.limits().max_storage_buffer_binding_size)?;
        let records: Vec<crate::types::DrawRecord> = draws
            .iter()
            .map(|face| {
                let mut record = crate::types::DrawRecord {
                    model: face.model,
                    base_color: face.color,
                    ..Default::default()
                };
                record.flags[0] = u32::from(face.fullbright);
                record
            })
            .collect();
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline plaza face records"),
            size: std::mem::size_of_val(records.as_slice()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&records));
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("offline plaza face records"),
            layout: &scene.layouts[1],
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("plaza face upload failed: {error}"));
        }
        self.plaza_draws = Some(PlazaDraws {
            _buffer: buffer,
            bind_group,
            faces: draws.to_vec(),
        });
        Ok(())
    }

    /// Present the explicitly limited, static offline opaque preview only.
    pub async fn present_offline_plaza(&self, diagnose: bool) -> Result<Option<OfflineDiagnostic>, String> {
        let SceneKind::OfflineOpaque(scene) = &self.scene else {
            return Err("offline plaza presentation is not available in full viewer mode".into());
        };
        // The ordinary offline startup still presents the plaza alone; terrain
        // is drawn only in the explicit limited preview, which needs its mesh.
        let limited = self.limited_terrain.as_ref();
        terrain_preview_ready(limited.is_some(), self.terrain_buffers.is_some())?;
        let terrain = self.terrain_buffers.as_ref();
        let terrain_count = match limited {
            Some(_) => {
                let terrain = terrain.ok_or("offline terrain geometry is missing")?;
                Some(terrain_index_count(terrain.index_count)?)
            }
            None => None,
        };
        let targets = self.targets.as_ref().ok_or("surface targets unavailable")?;
        let geometry = self.plaza_buffers.as_ref().ok_or("plaza geometry is missing")?;
        let material = self.plaza_material.as_ref().ok_or("plaza material is missing")?;
        let draws = self.plaza_draws.as_ref().ok_or("plaza faces are missing")?;
        if !self.camera_ready {
            return Err("plaza camera is missing".into());
        }
        let target = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            _ => return Err("offline plaza surface acquisition failed".into()),
        };
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut post = [0.0f32; 24];
        post[0] = 1.0;
        post[1] = if self.config.format.is_srgb() { 1.0 } else { 0.0 };
        post[2] = 2.0;
        post[7] = 1.0;
        post[13] = 1.0;
        self.queue.write_buffer(&self.uniform, 0, bytemuck::cast_slice(&post));
        let view = target.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offline plaza"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline plaza opaque"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(OFFLINE_REVERSE_DEPTH_CLEAR),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if let (Some(limited), Some(terrain), Some(count)) = (limited, terrain, terrain_count) {
                limited.draw(&mut pass, &terrain.vertex, &terrain.index, count);
            }
            pass.set_pipeline(&scene.pipeline);
            pass.set_bind_group(0, &scene.frame_bind_group, &[]);
            pass.set_bind_group(1, &draws.bind_group, &[]);
            pass.set_bind_group(2, &material.bind_group, &[]);
            pass.set_vertex_buffer(0, geometry.vertex.slice(..));
            pass.set_index_buffer(geometry.index.slice(..), wgpu::IndexFormat::Uint32);
            for (i, face) in draws.faces.iter().enumerate() {
                pass.draw_indexed(face.first_index..face.first_index + face.index_count, 0, i as u32..i as u32 + 1);
            }
        }
        let readbacks = if diagnose {
            if !matches!(
                self.config.format,
                wgpu::TextureFormat::Bgra8Unorm
                    | wgpu::TextureFormat::Bgra8UnormSrgb
                    | wgpu::TextureFormat::Rgba8Unorm
                    | wgpu::TextureFormat::Rgba8UnormSrgb
            ) {
                return Err("offline diagnostic surface format unsupported".into());
            }
            let width = self.config.width.min(32);
            let height = self.config.height.min(32);
            let hdr = diagnostic_buffer(&self.device, height);
            let final_color = diagnostic_buffer(&self.device, height);
            // Browser canvas textures need not support COPY_SRC. Render the
            // identical post pass into an owned texture for diagnostic readback.
            let final_texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("offline diagnostic post"),
                size: wgpu::Extent3d {
                    width: self.config.width,
                    height: self.config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            diagnostic_copy(
                &mut encoder,
                &targets.scene,
                &hdr,
                self.config.width,
                self.config.height,
                width,
                height,
            );
            Some((hdr, final_color, final_texture, width, height))
        } else {
            None
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline plaza post"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.post.pipeline);
            pass.set_bind_group(0, &targets.scene_group, &[]);
            pass.set_bind_group(1, &targets.bloom_group, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some((_, final_color, final_texture, width, height)) = &readbacks {
            let diagnostic_view = final_texture.create_view(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offline diagnostic post"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &diagnostic_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.post.pipeline);
                pass.set_bind_group(0, &targets.scene_group, &[]);
                pass.set_bind_group(1, &targets.bloom_group, &[]);
                pass.draw(0..3, 0..1);
            }
            diagnostic_copy(
                &mut encoder,
                final_texture,
                final_color,
                self.config.width,
                self.config.height,
                *width,
                *height,
            );
        }
        self.queue.submit(Some(encoder.finish()));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid {
            return Err(format!("gpu:render-copy:{}", diagnostic_validation_class(&error.to_string())));
        }
        if out_of_memory.is_some() {
            return Err("gpu:render-copy:out-of-memory".into());
        }
        self.queue.present(target);
        let result = if let Some((hdr, final_color, _final_texture, width, height)) = readbacks {
            match diagnostic_map(&self.device, &hdr).await {
                Err(error) => Some(OfflineDiagnostic::Failed {
                    stage: DiagnosticStage::Hdr,
                    error,
                }),
                Ok(hdr_bytes) => match diagnostic_map(&self.device, &final_color).await {
                    Err(error) => Some(OfflineDiagnostic::Failed {
                        stage: DiagnosticStage::Final,
                        error,
                    }),
                    Ok(final_bytes) => Some(OfflineDiagnostic::Complete {
                        width,
                        height,
                        hdr_nonzero: diagnostic_count(&hdr_bytes, width, height, 8),
                        final_nonzero: diagnostic_count(&final_bytes, width, height, 4),
                    }),
                },
            }
        } else {
            None
        };
        Ok(result)
    }

    /// Allocate first, then configure. Invalid sizes or allocation failures
    /// retain the old resources; a failed configuration disables all targets.
    pub async fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.offline_ao = None;
        self.offline_shadow = None;
        let targets = self.post.targets(&self.device, width, height, &self.sampler, &self.uniform).await?;
        let mut config = self.config.clone();
        config.width = width;
        config.height = height;
        install_after_configure(&mut self.targets, targets, configure(&self.surface, &self.device, &config).await)?;
        self.config = config;
        Ok(())
    }

    /// Prepare actual ordered scene draws from this renderer's packet. Until
    /// the frame globals and remaining passes are wired, do not consume its
    /// journal, acquire a surface image, or present a partial frame.
    #[cfg(target_arch = "wasm32")]
    pub(crate) async fn prepare_packet(&self, packet: &crate::packet::FramePacket) -> Result<(), String> {
        let SceneKind::Full(scene) = &self.scene else {
            return Err("offline opaque scene submission is not connected".into());
        };
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let prepared = scene.prepare_draws(&self.device, packet);
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("portable scene preparation failed: {error}"));
        }
        let _draws = prepared.map_err(|error| format!("portable scene preparation failed: {error:?}"))?;
        Err("portable scene not ready: frame globals, terrain, sky, water and submission are not connected".into())
    }
    /// Compute the native cascade transforms for an offline shadow producer.
    /// This does not create or enable the still-missing shadow resources.
    pub fn offline_shadow_transforms(
        &self,
        lighting: &crate::portable_demo_lighting::DemoLighting,
        camera: crate::shadow_transforms::ShadowCamera,
    ) -> Result<([glam::Mat4; 3], [f32; 3]), &'static str> {
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("shadow transforms require the offline renderer");
        }
        Ok(lighting.shadow_transforms(camera))
    }

    /// Allocate the native-layout depth atlas on this renderer's device.
    /// Allocation alone does not render casters or enable shadow sampling.
    pub async fn allocate_offline_shadow(&mut self, camera: crate::shadow_transforms::ShadowCamera) -> Result<(), String> {
        self.offline_shadow = None;
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("shadow atlas requires the offline renderer".into());
        }
        if self.targets.is_none() || (camera.width, camera.height) != (self.config.width, self.config.height) {
            return Err("shadow camera viewport mismatch".into());
        }
        let side = shadow_atlas_side(camera.shadow_size, self.device.limits().max_texture_dimension_2d)?;
        let (matrices, splits) = crate::shadow_transforms::cascade_matrices(camera);
        if !matrices.iter().all(|m| m.is_finite()) || !splits.iter().all(|s| s.is_finite()) {
            return Err("invalid shadow transforms".into());
        }
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offline shadow atlas"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if invalid.is_some() || out_of_memory.is_some() {
            return Err("shadow atlas allocation failed".into());
        }
        self.offline_shadow = Some(OfflineShadow {
            _texture: texture,
            view,
            matrices,
            splits,
            tile_size: camera.shadow_size,
            produced_frame: None,
        });
        Ok(())
    }

    /// Render only the uploaded static opaque demo geometry into the atlas.
    /// This does not connect the atlas to lighting or support the full viewer.
    /// The caller must report unsupported caster categories rather than silently
    /// treating their absence as a complete shadow map.
    pub async fn produce_offline_shadow(&mut self, alpha_casters: bool, skinned_casters: bool, generation: u64) -> Result<(), String> {
        if let Some(shadow) = &mut self.offline_shadow {
            shadow.produced_frame = None;
        }
        validate_shadow_casters(alpha_casters, skinned_casters)?;
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("shadow pass requires the offline renderer".into());
        }
        let shadow = self.offline_shadow.as_ref().ok_or("shadow atlas is missing")?;
        let plaza = self.plaza_buffers.as_ref().ok_or("plaza geometry is missing")?;
        let terrain = self.terrain_buffers.as_ref().ok_or("terrain geometry is missing")?;
        let draws = self.plaza_draws.as_ref().ok_or("plaza faces are missing")?;
        validate_faces(
            &draws.faces,
            plaza.index_count,
            self.device.limits().max_storage_buffer_binding_size,
        )?;
        if draws.faces.len() >= u32::MAX as usize {
            return Err("too many shadow faces".into());
        }
        let terrain_count = terrain_index_count(terrain.index_count)?;
        let matrices = shadow_mvp_matrices(&shadow.matrices, &draws.faces);
        let bytes = matrices[0].len().checked_mul(64).ok_or("shadow matrix buffer overflow")?;
        if bytes as u64 > self.device.limits().max_storage_buffer_binding_size || bytes as u64 > self.device.limits().max_buffer_size {
            return Err("shadow matrix buffer exceeds device limits".into());
        }
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("offline shadow transforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("offline shadow"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("offline shadow"),
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var<storage, read> transforms: array<mat4x4<f32>>;\n\
                 @vertex fn vs(@location(0) position: vec3<f32>, @builtin(instance_index) i: u32) -> @builtin(position) vec4<f32> {\n\
                 return transforms[i] * vec4<f32>(position, 1.0); }"
                    .into(),
            ),
        });
        const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
        let pipeline = self.device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
            label: Some("offline shadow"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::types::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ATTRIBUTES,
                })],
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let buffers: Vec<_> = matrices
            .iter()
            .map(|m| {
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("offline shadow transforms"),
                    size: bytes as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.queue.write_buffer(&buffer, 0, bytemuck::cast_slice(m));
                buffer
            })
            .collect();
        let groups: Vec<_> = buffers
            .iter()
            .map(|buffer| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("offline shadow transforms"),
                    layout: &layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                })
            })
            .collect();
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offline shadow"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &shadow.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            for (cascade, group) in groups.iter().enumerate() {
                let (x, y) = shadow_tile(cascade, shadow.tile_size);
                pass.set_viewport(x as f32, y as f32, shadow.tile_size as f32, shadow.tile_size as f32, 0.0, 1.0);
                pass.set_scissor_rect(x, y, shadow.tile_size, shadow.tile_size);
                pass.set_bind_group(0, group, &[]);
                pass.set_vertex_buffer(0, plaza.vertex.slice(..));
                pass.set_index_buffer(plaza.index.slice(..), wgpu::IndexFormat::Uint32);
                for (i, face) in draws.faces.iter().enumerate() {
                    pass.draw_indexed(face.first_index..face.first_index + face.index_count, 0, i as u32..i as u32 + 1);
                }
                pass.set_vertex_buffer(0, terrain.vertex.slice(..));
                pass.set_index_buffer(terrain.index.slice(..), wgpu::IndexFormat::Uint32);
                let i = draws.faces.len() as u32;
                pass.draw_indexed(0..terrain_count, 0, i..i + 1);
            }
        }
        self.queue.submit(Some(encoder.finish()));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if invalid.is_some() || out_of_memory.is_some() {
            return Err("offline shadow pass failed".into());
        }
        if let Some(shadow) = &mut self.offline_shadow {
            shadow.produced_frame = Some((self.config.width, self.config.height, generation));
        }
        Ok(())
    }

    /// An allocated or failed atlas is not a shadow result for any frame.
    pub(crate) fn offline_shadow_view(&self, width: u32, height: u32, generation: u64) -> Result<&wgpu::TextureView, &'static str> {
        let shadow = self.offline_shadow.as_ref().ok_or("offline shadow atlas is missing")?;
        validate_shadow_frame(shadow.produced_frame, (width, height, generation))?;
        Ok(&shadow.view)
    }

    /// Encode the compact terrain slice only when both producers belong to this
    /// frame. This does not make the incomplete scene presentation ready.
    pub(crate) async fn draw_offline_terrain(
        &self,
        generation: u64,
        view_proj: glam::Mat4,
        camera_pos: glam::Vec3,
        sun_dir: glam::Vec3,
        sky: &crate::types::SkyParams,
        light: &crate::portable_opaque::TerrainLightingInputs,
        shadow_flags: u32,
    ) -> Result<(), String> {
        let size = (self.config.width, self.config.height);
        if light.viewport != [size.0, size.1] {
            return Err("terrain viewport mismatch".into());
        }
        let shadow = self.offline_shadow.as_ref().ok_or("offline shadow atlas is missing")?;
        validate_shadow_frame(shadow.produced_frame, (size.0, size.1, generation))?;
        let ao = self.offline_terrain_ao_binding(size.0, size.1, generation)?;
        let terrain = self.terrain_buffers.as_ref().ok_or("terrain geometry is missing")?;
        let count = terrain_index_count(terrain.index_count)?;
        let pipeline = self
            .offline_terrain_pipeline
            .as_ref()
            .ok_or("offline terrain pipeline unavailable")?;
        let targets = self.targets.as_ref().ok_or("surface targets unavailable")?;
        let shadow_group = pipeline
            .bind_shadow(
                &self.device,
                &self.queue,
                &shadow.view,
                &shadow.matrices,
                shadow.splits,
                shadow_flags,
            )
            .await?;
        pipeline
            .upload_frame(&self.device, &self.queue, view_proj, camera_pos, sun_dir, sky, light)
            .await?;
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offline terrain slice"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline terrain slice"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pipeline.draw(&mut pass, ao, &shadow_group, &terrain.vertex, &terrain.index, count);
        }
        self.queue.submit(Some(encoder.finish()));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline terrain draw failed: {error}"));
        }
        Ok(())
    }

    /// Retain the supplied environment without enabling the incomplete terrain pass.
    pub fn set_demo_lighting(&mut self, lighting: crate::portable_demo_lighting::DemoLighting) -> Result<(), &'static str> {
        if !matches!(&self.scene, SceneKind::OfflineOpaque(_)) {
            return Err("demo lighting requires the offline renderer");
        }
        lighting.require_spatial_resources()?;
        self.demo_lighting = Some(lighting);
        if self.limited_terrain.is_some() {
            self.camera_ready = false;
        }
        Ok(())
    }

    /// The opt-in terrain shader consumes only sky parameters, not full EEP
    /// effects. Keep this separate from the fail-closed full lighting path.
    pub fn set_limited_terrain_lighting(&mut self, lighting: crate::portable_demo_lighting::DemoLighting) -> Result<(), &'static str> {
        limited_lighting_allowed(matches!(&self.scene, SceneKind::OfflineOpaque(_)), self.limited_terrain.is_some())?;
        self.demo_lighting = Some(lighting);
        self.camera_ready = false;
        Ok(())
    }

    /// Produce GTAO for the plaza and uploaded terrain, not a complete
    /// world-lighting frame. No presentation or terrain readiness is implied.
    pub async fn produce_offline_plaza_ao(&mut self, quality: u8, generation: u64) -> Result<(), String> {
        let previous = self.offline_ao.take();
        let SceneKind::OfflineOpaque(scene) = &self.scene else {
            return Err("offline AO requires the offline renderer".into());
        };
        let projection = self.ao_projection.ok_or("offline AO camera is missing")?;
        validate_ao_projection(projection, quality)?;
        let targets = self.targets.as_ref().ok_or("surface targets unavailable")?;
        let geometry = self.plaza_buffers.as_ref().ok_or("plaza geometry is missing")?;
        let terrain = self.terrain_buffers.as_ref().ok_or("offline AO terrain geometry is missing")?;
        let terrain_count = terrain_index_count(terrain.index_count)?;
        let material = self.plaza_material.as_ref().ok_or("plaza material is missing")?;
        let draws = self.plaza_draws.as_ref().ok_or("plaza faces are missing")?;
        // Never expose an earlier frame if allocation, encoding or submission fails.
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (gtao, mut ao) = match previous {
            Some(previous)
                if previous.width == self.config.width && previous.height == self.config.height && previous.quality == quality =>
            {
                (previous._gtao, previous.targets)
            }
            _ => {
                let gtao = crate::gtao::Gtao::new(&self.device);
                let ao = gtao.targets(
                    &self.device,
                    &targets.depth_view,
                    None,
                    self.config.width,
                    self.config.height,
                    quality,
                );
                (gtao, ao)
            }
        };
        gtao.write(
            &self.queue,
            &mut ao,
            projection,
            glam::Mat4::IDENTITY,
            0.0,
            crate::gtao::Frame {
                index: generation,
                temporal: false,
                previous_camera: false,
            },
            None,
            None,
            false,
        );
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offline plaza AO"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline plaza AO depth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(OFFLINE_REVERSE_DEPTH_CLEAR),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&scene.pipeline);
            pass.set_bind_group(0, &scene.frame_bind_group, &[]);
            pass.set_bind_group(1, &draws.bind_group, &[]);
            pass.set_bind_group(2, &material.bind_group, &[]);
            pass.set_vertex_buffer(0, geometry.vertex.slice(..));
            pass.set_index_buffer(geometry.index.slice(..), wgpu::IndexFormat::Uint32);
            for (i, face) in draws.faces.iter().enumerate() {
                pass.draw_indexed(face.first_index..face.first_index + face.index_count, 0, i as u32..i as u32 + 1);
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offline terrain AO depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&scene.terrain_depth_pipeline);
            pass.set_bind_group(0, &scene.frame_bind_group, &[]);
            pass.set_vertex_buffer(0, terrain.vertex.slice(..));
            pass.set_index_buffer(terrain.index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..terrain_count, 0, 0..1);
        }
        gtao.encode(&mut encoder, &ao, false);
        self.queue.submit(Some(encoder.finish()));
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if invalid.or(out_of_memory).is_some() {
            return Err("offline AO GPU allocation or encoding failed".into());
        }
        // Create both resources on the renderer's device, only after the
        // producer submission succeeded. The terrain draw remains guarded.
        if self.offline_terrain_pipeline.is_none() {
            self.offline_terrain_pipeline = Some(crate::portable_opaque::OfflineTerrain::create(&self.device).await?);
        }
        let terrain_pipeline = self
            .offline_terrain_pipeline
            .as_ref()
            .ok_or("offline terrain pipeline unavailable")?;
        let terrain_ao = terrain_pipeline.bind_ao(&self.device, &ao.result).await?;
        self.offline_ao = Some(OfflineAo {
            _gtao: gtao,
            targets: ao,
            terrain_ao,
            width: self.config.width,
            height: self.config.height,
            quality,
            generation,
        });
        Ok(())
    }

    /// Only the exact produced frame may consume this texture.
    pub(crate) fn offline_plaza_ao(&self, width: u32, height: u32, generation: u64) -> Option<&wgpu::TextureView> {
        self.offline_ao
            .as_ref()
            .filter(|ao| ao_frame_matches((ao.width, ao.height, ao.generation), (width, height, generation)))
            .map(|ao| &ao.targets.result)
    }

    /// A frame must name the generation it intends to consume.
    pub(crate) fn offline_terrain_ao_binding(&self, width: u32, height: u32, generation: u64) -> Result<&wgpu::BindGroup, &'static str> {
        let ao = self.offline_ao.as_ref().ok_or("offline terrain AO is missing")?;
        validate_ao_frame(Some((ao.width, ao.height, ao.generation)), (width, height, generation))?;
        Ok(&ao.terrain_ao)
    }
}

struct OfflineAo {
    _gtao: crate::gtao::Gtao,
    targets: crate::gtao::Targets,
    terrain_ao: wgpu::BindGroup,
    width: u32,
    height: u32,
    quality: u8,
    generation: u64,
}

fn ao_frame_matches(produced: (u32, u32, u64), requested: (u32, u32, u64)) -> bool {
    produced.0 != 0 && produced.1 != 0 && produced == requested
}

fn validate_shadow_frame(produced: Option<(u32, u32, u64)>, requested: (u32, u32, u64)) -> Result<(), &'static str> {
    let produced = produced.ok_or("offline shadow frame is missing")?;
    if !ao_frame_matches(produced, requested) {
        return Err("offline shadow generation or size mismatch");
    }
    Ok(())
}

fn validate_ao_frame(produced: Option<(u32, u32, u64)>, requested: (u32, u32, u64)) -> Result<(), &'static str> {
    let produced = produced.ok_or("offline terrain AO is missing")?;
    if !ao_frame_matches(produced, requested) {
        return Err("offline terrain AO generation or size mismatch");
    }
    Ok(())
}

fn terrain_index_count(count: usize) -> Result<u32, String> {
    u32::try_from(count).map_err(|_| "terrain index count exceeds draw limit".into())
}

fn validate_ao_projection(projection: glam::Mat4, quality: u8) -> Result<(), String> {
    // GTAO reconstructs view depth from the native reversed perspective matrix.
    if quality > 3
        || !projection.is_finite()
        || projection.x_axis.x == 0.0
        || projection.y_axis.y == 0.0
        || projection.w_axis.z <= 0.0
        || projection.z_axis.z < 0.0
        || projection.z_axis.w != -1.0
        || projection.x_axis.w != 0.0
        || projection.y_axis.w != 0.0
        || projection.w_axis.w != 0.0
        || projection.x_axis.z != 0.0
        || projection.y_axis.z != 0.0
    {
        return Err("unsupported offline AO projection or quality".into());
    }
    Ok(())
}

#[cfg(test)]
mod offline_ao_tests {
    use super::*;

    #[test]
    fn shadow_atlas_requires_a_successful_matching_frame() {
        let frame = (640, 480, 12);
        assert_eq!(validate_shadow_frame(None, frame), Err("offline shadow frame is missing"));
        assert!(validate_shadow_frame(Some(frame), frame).is_ok());
        assert!(validate_shadow_frame(Some(frame), (640, 480, 13)).is_err());
        assert!(validate_shadow_frame(Some(frame), (480, 640, 12)).is_err());
        assert!(validate_shadow_frame(Some((0, 480, 12)), (0, 480, 12)).is_err());
    }

    #[test]
    fn terrain_ao_requires_the_submitted_generation_and_size() {
        let frame = (640, 480, 12);
        assert_eq!(validate_ao_frame(None, frame), Err("offline terrain AO is missing"));
        assert!(validate_ao_frame(Some(frame), frame).is_ok());
        assert!(validate_ao_frame(Some(frame), (640, 480, 13)).is_err());
        assert!(validate_ao_frame(Some(frame), (480, 640, 12)).is_err());
        assert!(validate_ao_frame(Some((0, 480, 12)), (0, 480, 12)).is_err());
    }

    #[test]
    fn ao_requires_native_reversed_perspective_and_supported_quality() {
        let projection = glam::Mat4::from_cols_array(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.1, 0.0]);
        assert!(validate_ao_projection(projection, 0).is_ok());
        assert!(validate_ao_projection(projection, 3).is_ok());
        assert!(validate_ao_projection(projection, 4).is_err());
        assert!(validate_ao_projection(glam::Mat4::IDENTITY, 1).is_err());
        let mut bad = projection;
        bad.w_axis.z = f32::NAN;
        assert!(validate_ao_projection(bad, 1).is_err());
        bad = projection;
        bad.w_axis.z = -0.1;
        assert!(validate_ao_projection(bad, 1).is_err());
    }

    #[test]
    fn ao_result_is_bound_to_its_exact_frame_and_size() {
        assert!(ao_frame_matches((800, 600, 7), (800, 600, 7)));
        assert!(!ao_frame_matches((800, 600, 7), (800, 600, 8)));
        assert!(!ao_frame_matches((800, 600, 7), (600, 800, 7)));
        assert!(!ao_frame_matches((0, 600, 7), (0, 600, 7)));
    }

    #[test]
    fn terrain_draw_count_is_not_truncated() {
        assert_eq!(terrain_index_count(6).unwrap(), 6);
        if let Some(over) = (u32::MAX as usize).checked_add(1) {
            assert!(terrain_index_count(over).is_err());
        }
    }
}

// The opt-in limited preview may use selected sky parameters alone; the
// complete lighting path keeps requiring the real effect resources.
fn limited_lighting_allowed(offline: bool, opted_in: bool) -> Result<(), &'static str> {
    if offline && opted_in {
        Ok(())
    } else {
        Err("limited terrain lighting requires an opted-in offline renderer")
    }
}

// The ordinary offline startup presents the plaza without terrain. Terrain is
// drawn only in the explicit limited preview, which requires its uploaded mesh.
fn terrain_preview_ready(opted_in: bool, has_geometry: bool) -> Result<(), String> {
    if opted_in && !has_geometry {
        return Err("offline terrain geometry is missing".into());
    }
    Ok(())
}

#[cfg(test)]
mod limited_preview_tests {
    #[test]
    fn incomplete_lighting_is_confined_to_opted_in_offline_preview() {
        assert!(super::limited_lighting_allowed(false, false).is_err());
        assert!(super::limited_lighting_allowed(false, true).is_err());
        assert!(super::limited_lighting_allowed(true, false).is_err());
        assert!(super::limited_lighting_allowed(true, true).is_ok());
        let lighting = crate::portable_demo_lighting::DemoLighting::desktop_default();
        assert_eq!(lighting.require_spatial_resources(), Err("effect state unavailable"));
    }

    #[test]
    fn terrain_geometry_is_required_only_for_the_opted_in_preview() {
        assert!(super::terrain_preview_ready(false, false).is_ok());
        assert!(super::terrain_preview_ready(false, true).is_ok());
        assert!(super::terrain_preview_ready(true, true).is_ok());
        assert_eq!(
            super::terrain_preview_ready(true, false).unwrap_err(),
            "offline terrain geometry is missing"
        );
    }
}

// Never publish a driver message: it may contain labels or private source.
fn diagnostic_validation_class(message: &str) -> &'static str {
    let message = message.to_ascii_lowercase();
    if message.contains("copy") {
        "validation-copy"
    } else if message.contains("render pass") {
        "validation-render-pass"
    } else if message.contains("pipeline") {
        "validation-pipeline"
    } else if message.contains("bind group") {
        "validation-bind-group"
    } else if message.contains("buffer") {
        "validation-buffer"
    } else if message.contains("texture") {
        "validation-texture"
    } else {
        "validation-other"
    }
}

// A bounded centre crop of synthetic offline content; no pixels leave this process.
fn diagnostic_buffer(device: &wgpu::Device, height: u32) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offline diagnostic readback"),
        size: crate::readback::readback_size(256 * u64::from(height)),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    })
}

fn diagnostic_copy(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
    full_width: u32,
    full_height: u32,
    width: u32,
    height: u32,
) {
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: (full_width - width) / 2,
                y: (full_height - height) / 2,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

async fn diagnostic_map(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Result<Vec<u8>, DiagnosticMapError> {
    use std::sync::{Arc, Mutex};
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let state = Arc::new(Mutex::new((None, None::<std::task::Waker>)));
    let callback = state.clone();
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        let mut state = callback.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = Some(result.is_ok());
        if let Some(waker) = state.1.take() {
            waker.wake();
        }
    });
    let invalid = validation.pop().await;
    let out_of_memory = oom.pop().await;
    let success = std::future::poll_fn(|cx| {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        match state.0 {
            Some(ok) => std::task::Poll::Ready(ok),
            None => {
                state.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    })
    .await;
    if let Some(error) = invalid {
        if success {
            buffer.unmap();
        }
        return Err(diagnostic_map_validation(&error.to_string()));
    }
    if out_of_memory.is_some() {
        if success {
            buffer.unmap();
        }
        return Err(DiagnosticMapError::OutOfMemory);
    }
    if !success {
        return Err(DiagnosticMapError::MapFailed);
    }
    let bytes = match buffer.slice(..).get_mapped_range() {
        Ok(range) => range.to_vec(),
        Err(_) => {
            buffer.unmap();
            return Err(DiagnosticMapError::MappedRangeUnavailable);
        }
    };
    buffer.unmap();
    Ok(bytes)
}

fn diagnostic_map_validation(message: &str) -> DiagnosticMapError {
    match diagnostic_validation_class(message) {
        "validation-copy" => DiagnosticMapError::ValidationCopy,
        "validation-render-pass" => DiagnosticMapError::ValidationRenderPass,
        "validation-pipeline" => DiagnosticMapError::ValidationPipeline,
        "validation-bind-group" => DiagnosticMapError::ValidationBindGroup,
        "validation-buffer" => DiagnosticMapError::ValidationBuffer,
        "validation-texture" => DiagnosticMapError::ValidationTexture,
        _ => DiagnosticMapError::ValidationOther,
    }
}
// RGB nonzero samples, ignoring alpha, row padding and the sign bit of HDR zero.
fn diagnostic_count(bytes: &[u8], width: u32, height: u32, stride: usize) -> usize {
    (0..height as usize)
        .flat_map(|y| (0..width as usize).map(move |x| y * 256 + x * stride))
        .filter(|&i| {
            if stride == 8 {
                (0..3).any(|c| u16::from_le_bytes([bytes[i + c * 2], bytes[i + c * 2 + 1]]) & 0x7fff != 0)
            } else {
                bytes[i..i + 3].iter().any(|&v| v != 0)
            }
        })
        .count()
}

struct PlazaBuffers {
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
    index_count: usize,
}

#[derive(Clone, Debug)]
pub struct PlazaFace {
    pub first_index: u32,
    pub index_count: u32,
    pub model: [[f32; 4]; 4],
    pub color: [f32; 4],
    pub fullbright: bool,
}

struct PlazaDraws {
    _buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    faces: Vec<PlazaFace>,
}

fn validate_faces(faces: &[PlazaFace], indices: usize, limit: u64) -> Result<(), String> {
    let bytes = faces
        .len()
        .checked_mul(std::mem::size_of::<crate::types::DrawRecord>())
        .and_then(|n| u64::try_from(n).ok())
        .ok_or("plaza records overflow")?;
    if faces.is_empty() || faces.len() > u32::MAX as usize || bytes > limit {
        return Err("plaza records exceed device limits or are empty".into());
    }
    for face in faces {
        let end = face.first_index.checked_add(face.index_count).ok_or("plaza face range overflow")?;
        if face.index_count == 0
            || face.index_count % 3 != 0
            || end as usize > indices
            || face.model.iter().flatten().chain(face.color.iter()).any(|x| !x.is_finite())
            || face.color[3] != 1.0
        {
            return Err("unsupported or invalid offline plaza face".into());
        }
    }
    Ok(())
}

fn validate_plaza_indices(vertices: usize, indices: &[u32]) -> Result<(), String> {
    if indices.iter().any(|&index| u64::from(index) >= vertices as u64) {
        return Err("plaza index refers to a missing vertex".into());
    }
    Ok(())
}

fn plaza_buffer_sizes(vertices: usize, indices: usize, limit: u64) -> Result<(u64, u64), String> {
    fn size(count: usize, element: usize, limit: u64, name: &str) -> Result<u64, String> {
        let bytes = count
            .checked_mul(element)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| format!("plaza {name} buffer size overflow"))?;
        if bytes == 0 {
            return Err(format!("plaza {name} buffer is empty"));
        }
        if bytes > limit {
            return Err(format!("plaza {name} buffer exceeds device limit"));
        }
        Ok(bytes)
    }
    Ok((
        size(vertices, std::mem::size_of::<crate::types::Vertex>(), limit, "vertex")?,
        size(indices, std::mem::size_of::<u32>(), limit, "index")?,
    ))
}

#[cfg(test)]
mod plaza_size_tests {
    use super::*;

    #[test]
    fn shadow_only_accepts_supported_casters_and_places_native_tiles() {
        assert!(validate_shadow_casters(false, false).is_ok());
        assert!(validate_shadow_casters(true, false).is_err());
        assert!(validate_shadow_casters(false, true).is_err());
        assert_eq!(
            (shadow_tile(0, 64), shadow_tile(1, 64), shadow_tile(2, 64)),
            ((0, 0), (64, 0), (0, 64))
        );
    }

    #[test]
    fn shadow_matrices_apply_each_face_model_and_leave_terrain_in_world_space() {
        let cascades = [
            glam::Mat4::from_scale(glam::Vec3::splat(2.0)),
            glam::Mat4::IDENTITY,
            glam::Mat4::from_translation(glam::Vec3::Y),
        ];
        let model = glam::Mat4::from_translation(glam::Vec3::X);
        let face = PlazaFace {
            first_index: 0,
            index_count: 3,
            model: model.to_cols_array_2d(),
            color: [1.0; 4],
            fullbright: false,
        };
        let matrices = shadow_mvp_matrices(&cascades, &[face]);
        for i in 0..3 {
            assert_eq!(matrices[i][0], (cascades[i] * model).to_cols_array_2d());
            assert_eq!(matrices[i][1], cascades[i].to_cols_array_2d());
        }
    }

    #[test]
    fn sizes_reject_empty_overflow_and_device_limit() {
        let vertex = std::mem::size_of::<crate::types::Vertex>() as u64;
        assert_eq!(plaza_buffer_sizes(2, 3, vertex * 2).unwrap(), (vertex * 2, 12));
        assert!(plaza_buffer_sizes(0, 3, u64::MAX).is_err());
        assert!(plaza_buffer_sizes(1, 0, u64::MAX).is_err());
        assert!(plaza_buffer_sizes(usize::MAX, 1, u64::MAX).is_err());
        assert!(plaza_buffer_sizes(1, usize::MAX, u64::MAX).is_err());
        assert!(plaza_buffer_sizes(2, 3, vertex * 2 - 1).is_err());
        assert!(plaza_buffer_sizes(1, 100, vertex).is_err());
    }

    #[test]
    fn indices_must_refer_to_uploaded_vertices() {
        assert!(validate_plaza_indices(3, &[0, 1, 2]).is_ok());
        assert!(validate_plaza_indices(3, &[0, 3]).is_err());
        assert!(validate_plaza_indices(0, &[0]).is_err());
    }

    #[test]
    fn faces_reject_unsupported_and_out_of_bounds_draws() {
        assert_eq!(OFFLINE_REVERSE_DEPTH_CLEAR, 0.0);
        let face = PlazaFace {
            first_index: 0,
            index_count: 3,
            model: glam::Mat4::IDENTITY.to_cols_array_2d(),
            color: [1.0; 4],
            fullbright: false,
        };
        let size = std::mem::size_of::<crate::types::DrawRecord>() as u64;
        assert!(validate_faces(std::slice::from_ref(&face), 3, size).is_ok());
        assert!(validate_faces(&[], 3, size).is_err());
        assert!(validate_faces(std::slice::from_ref(&face), 2, size).is_err());
        assert!(validate_faces(std::slice::from_ref(&face), 3, size - 1).is_err());
        let mut bad = face.clone();
        bad.color[3] = 0.5;
        assert!(validate_faces(&[bad], 3, size).is_err());
        let mut bad = face;
        bad.first_index = u32::MAX;
        assert!(validate_faces(&[bad], 3, size).is_err());
    }
}

#[cfg(target_arch = "wasm32")]
async fn create_scene_producer(device: &wgpu::Device) -> Result<crate::frame_producer::PortableProducer, String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let stores = crate::main_thread::SceneStores::new_portable(device, crate::textures::slot_capacity(None))
        .map(|stores| crate::frame_producer::PortableProducer::new(device, stores));
    let invalid = validation.pop().await;
    let out_of_memory = oom.pop().await;
    finish_scene_allocation(
        stores,
        invalid.map(|e| e.to_string()).or_else(|| out_of_memory.map(|e| e.to_string())),
    )
}

#[cfg(any(test, target_arch = "wasm32"))]
fn finish_scene_allocation<T>(stores: Result<T, String>, gpu_error: Option<String>) -> Result<T, String> {
    if let Some(error) = gpu_error {
        return Err(format!("portable scene allocation failed: {error}"));
    }
    stores.map_err(|error| format!("portable scene allocation failed: {error}"))
}

// These are the layouts consumed by the existing portable scene pipelines,
// which still use the renderer's frame and record shader interfaces. This
// full interface can exceed browser limits; scoped validation rejects it.
// Owning it does not imply that bind groups or frame submission exist.
#[allow(dead_code)]
struct SceneResources {
    frame_layout: wgpu::BindGroupLayout,
    records_layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
}

// This retains the pipelines and their packet-owned buffers until encoding.
// The scene pass must only be opened once all other required passes and the
// frame bind group have also been validated.
#[cfg(target_arch = "wasm32")]
struct PreparedDraws(Vec<(crate::renderer::PortableBlendScene, crate::renderer::PreparedPortableBlend)>);

#[cfg(target_arch = "wasm32")]
impl PreparedDraws {
    #[allow(dead_code)]
    fn encode(&self, pass: &mut wgpu::RenderPass<'_>, globals: &wgpu::BindGroup, blend_sided: &[bool]) {
        for (index, (pipeline, draws)) in self.0.iter().enumerate() {
            let (all_double, sided) = draw_sidedness(index);
            pipeline.encode(draws, pass, globals, if sided { blend_sided } else { &[] }, all_double);
        }
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn draw_sidedness(index: usize) -> (bool, bool) {
    (index == 1 || index == 3, index == 4)
}

fn scene_entries() -> (Vec<wgpu::BindGroupLayoutEntry>, Vec<wgpu::BindGroupLayoutEntry>) {
    use wgpu::{BindingType as B, BufferBindingType as Buf, ShaderStages as S, TextureSampleType as T, TextureViewDimension as D};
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
    let texture = |sample_type, view_dimension| B::Texture {
        sample_type,
        view_dimension,
        multisampled: false,
    };
    let float = T::Float { filterable: true };
    let unfilterable = T::Float { filterable: false };
    let mut frame = vec![
        entry(0, S::VERTEX_FRAGMENT, buffer(Buf::Uniform)),
        entry(1, S::VERTEX_FRAGMENT, texture(T::Depth, D::D2)),
        entry(2, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Comparison)),
        entry(4, S::VERTEX_FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Filtering)),
        entry(11, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Filtering)),
        entry(16, S::VERTEX_FRAGMENT, buffer(Buf::Storage { read_only: true })),
        entry(17, S::VERTEX_FRAGMENT, buffer(Buf::Uniform)),
    ];
    for binding in [3, 5, 6, 7, 13, 14, 19, 21, 23, 31, 32] {
        frame.push(entry(binding, S::FRAGMENT, texture(float, D::D2)));
    }
    for binding in [8, 20, 22, 29] {
        frame.push(entry(binding, S::FRAGMENT, texture(T::Depth, D::D2)));
    }
    for binding in [9, 24] {
        frame.push(entry(binding, S::FRAGMENT, buffer(Buf::Storage { read_only: true })));
    }
    for binding in [10, 12] {
        frame.push(entry(binding, S::FRAGMENT, texture(float, D::CubeArray)));
    }
    for binding in [15, 28] {
        frame.push(entry(binding, S::VERTEX_FRAGMENT, texture(float, D::D2)));
    }
    for binding in [18, 26, 27] {
        frame.push(entry(binding, S::VERTEX_FRAGMENT, texture(unfilterable, D::D2)));
    }
    for binding in [25, 30] {
        frame.push(entry(binding, S::FRAGMENT, texture(T::Uint, D::D2)));
    }
    for binding in [33, 34] {
        frame.push(entry(binding, S::FRAGMENT, texture(float, D::D3)));
    }
    frame.push(entry(35, S::FRAGMENT, texture(unfilterable, D::D2)));
    frame.push(entry(36, S::FRAGMENT, texture(float, D::D2Array)));
    let records = (0..6)
        .map(|binding| {
            entry(
                binding,
                if binding == 0 { S::VERTEX_FRAGMENT } else { S::VERTEX },
                buffer(Buf::Storage { read_only: true }),
            )
        })
        .collect();
    (frame, records)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupMode {
    Full,
    // Constructed by the wasm-only offline startup.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    OfflineOpaque,
}

#[allow(dead_code)]
enum SceneKind {
    Full(SceneResources),
    OfflineOpaque(crate::portable_opaque::OfflineOpaque),
}

// A stage limit applies across all groups, not to each group separately.
// Count the actual layout so a later native-interface change cannot silently
// invalidate the portable startup check.
fn check_frame_texture_limit(frame: &[wgpu::BindGroupLayoutEntry], limit: u32) -> Result<(), String> {
    let count = frame
        .iter()
        .filter(|entry| entry.visibility.contains(wgpu::ShaderStages::FRAGMENT) && matches!(entry.ty, wgpu::BindingType::Texture { .. }))
        .map(|entry| entry.count.map_or(1, |count| count.get()))
        .sum::<u32>();
    if count > limit {
        return Err(format!(
            "portable scene unavailable: native frame layout requires {count} fragment textures, device grants {limit}; a smaller pass-specific layout is required"
        ));
    }
    Ok(())
}

impl SceneResources {
    async fn create(device: &wgpu::Device) -> Result<Self, String> {
        let (frame, records) = scene_entries();
        check_frame_texture_limit(&frame, device.limits().max_sampled_textures_per_shader_stage)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable scene frame"),
            entries: &frame,
        });
        let records_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable scene records"),
            entries: &records,
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portable scene frame uniforms"),
            size: crate::renderer::portable_frame_uniform_size(),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(error.to_string());
        }
        Ok(Self {
            frame_layout,
            records_layout,
            frame_buffer,
        })
    }

    /// Prepare the existing opaque, mask and ordered blend pipelines using
    /// the exact resource snapshots carried by the frame, never fresh stores.
    #[cfg(target_arch = "wasm32")]
    fn prepare_draws(
        &self,
        device: &wgpu::Device,
        packet: &crate::packet::FramePacket,
    ) -> Result<PreparedDraws, crate::textures::portable::Error> {
        use crate::textures::portable::Error;
        let dynamic = packet
            .portable_dynamic
            .as_ref()
            .ok_or(Error::MissingFrame)?
            .as_ref()
            .map_err(Clone::clone)?;
        if dynamic.frame != packet.index {
            return Err(Error::InvalidFrame);
        }
        let mut slots = vec![0];
        slots.extend(dynamic.slots.projectors.iter().flatten().copied());
        slots.extend(dynamic.slots.snow.iter().copied());
        slots.sort_unstable();
        slots.dedup();
        let limits = device.limits();
        let prepare = |frame: Option<&Result<crate::textures::portable::FrameBlend, Error>>, opaque, masked| {
            let frame = frame.ok_or(Error::MissingFrame)?.as_ref().map_err(Clone::clone)?;
            if frame.frame != packet.index {
                return Err(Error::InvalidFrame);
            }
            let pipeline = crate::renderer::PortableBlendScene::new(
                device,
                &self.frame_layout,
                &self.records_layout,
                limits.max_sampled_textures_per_shader_stage.saturating_sub(29),
                limits.max_samplers_per_shader_stage.saturating_sub(3),
                dynamic,
                &slots,
                &frame.material_locations,
                opaque,
                masked,
            )?;
            let draws = pipeline.prepare(device, &self.records_layout, packet, frame)?;
            Ok((pipeline, draws))
        };
        let mut draws = Vec::with_capacity(5);
        for (index, frame) in packet.portable_opaque.iter().enumerate() {
            draws.push(prepare(frame.as_ref(), true, index >= 2)?);
        }
        draws.push(prepare(packet.portable_blend.as_ref(), false, false)?);
        Ok(PreparedDraws(draws))
    }
}

fn install_after_configure<T>(current: &mut Option<T>, replacement: T, configured: Result<(), String>) -> Result<(), String> {
    match configured {
        Ok(()) => {
            *current = Some(replacement);
            Ok(())
        }
        Err(error) => {
            *current = None;
            Err(error)
        }
    }
}

async fn configure(surface: &wgpu::Surface<'_>, device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> Result<(), String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(device, config);
    let invalid = validation.pop().await;
    let out_of_memory = oom.pop().await;
    if let Some(error) = invalid.or(out_of_memory) {
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn shadow_atlas_enforces_full_native_tile_dimensions() {
        assert_eq!(super::shadow_atlas_side(2048, 4096), Ok(4096));
        assert!(super::shadow_atlas_side(2048, 4095).is_err());
        assert!(super::shadow_atlas_side(0, 4096).is_err());
        assert!(super::shadow_atlas_side(u32::MAX, u32::MAX).is_err());
    }
    #[test]
    fn plaza_presentation_is_not_gated_on_full_terrain_lighting() {
        // The ordinary startup presents the plaza alone; the full terrain pass
        // keeps its own guard for the missing composition and EEP inputs.
        assert!(super::terrain_preview_ready(false, false).is_ok());
    }
    use super::{check_frame_texture_limit, draw_sidedness, finish_scene_allocation, install_after_configure, scene_entries};

    #[test]
    fn diagnostic_map_categories_are_bounded_for_both_stages() {
        use super::{DiagnosticMapError as E, DiagnosticStage as S, OfflineDiagnostic as D, diagnostic_map_validation};
        for (message, class) in [
            ("copy PRIVATE", E::ValidationCopy),
            ("render pass PRIVATE", E::ValidationRenderPass),
            ("pipeline PRIVATE", E::ValidationPipeline),
            ("bind group PRIVATE", E::ValidationBindGroup),
            ("buffer PRIVATE", E::ValidationBuffer),
            ("texture PRIVATE", E::ValidationTexture),
            ("PRIVATE", E::ValidationOther),
        ] {
            assert_eq!(diagnostic_map_validation(message), class);
        }
        for stage in [S::Hdr, S::Final] {
            for error in [
                E::ValidationCopy,
                E::ValidationRenderPass,
                E::ValidationPipeline,
                E::ValidationBindGroup,
                E::ValidationBuffer,
                E::ValidationTexture,
                E::ValidationOther,
                E::OutOfMemory,
                E::MapFailed,
                E::MappedRangeUnavailable,
            ] {
                let summary = D::Failed { stage, error }.summary();
                assert!(summary.starts_with(match stage {
                    S::Hdr => "gpu:hdr-",
                    S::Final => "gpu:final-",
                }));
                assert!(!summary.contains("PRIVATE"));
                assert!(!summary.contains("gpu_complete"));
            }
        }
        assert!(
            D::Complete {
                width: 1,
                height: 1,
                hdr_nonzero: 1,
                final_nonzero: 1
            }
            .summary()
            .starts_with("gpu_complete")
        );
    }

    #[test]
    fn native_frame_layout_is_not_a_browser_sized_layout() {
        let (frame, _) = scene_entries();
        let error = check_frame_texture_limit(&frame, 16).unwrap_err();
        assert!(error.contains("requires 29 fragment textures"));
        assert!(check_frame_texture_limit(&frame, 29).is_ok());
        assert!(check_frame_texture_limit(&frame, 28).is_err());
    }

    #[test]
    fn ordered_scene_passes_preserve_sidedness() {
        assert_eq!(
            (0..5).map(draw_sidedness).collect::<Vec<_>>(),
            [(false, false), (true, false), (false, false), (true, false), (false, true),]
        );
    }

    #[test]
    fn scene_allocation_propagates_cpu_and_gpu_errors_without_installing_stores() {
        assert_eq!(finish_scene_allocation(Ok(7), None), Ok(7));
        assert!(
            finish_scene_allocation(Ok(7), Some("validation".into()))
                .unwrap_err()
                .contains("validation")
        );
        assert!(
            finish_scene_allocation::<u32>(Err("reserved slot".into()), None)
                .unwrap_err()
                .contains("reserved slot")
        );
        assert!(
            finish_scene_allocation::<u32>(Err("reserved slot".into()), Some("out of memory".into()))
                .unwrap_err()
                .contains("out of memory")
        );
    }

    #[test]
    fn scene_layouts_cover_the_existing_frame_and_record_interfaces() {
        let (mut frame, records) = scene_entries();
        frame.sort_by_key(|entry| entry.binding);
        assert_eq!(
            frame.iter().map(|entry| entry.binding).collect::<Vec<_>>(),
            (0..=36).collect::<Vec<_>>()
        );
        assert_eq!(
            records.iter().map(|entry| entry.binding).collect::<Vec<_>>(),
            (0..6).collect::<Vec<_>>()
        );
        assert!(crate::renderer::portable_frame_uniform_size() > 0);
        assert_eq!(frame[0].visibility, wgpu::ShaderStages::VERTEX_FRAGMENT);
        assert!(matches!(
            frame[0].ty,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                ..
            }
        ));
        assert!(matches!(
            frame[10].ty,
            wgpu::BindingType::Texture {
                view_dimension: wgpu::TextureViewDimension::CubeArray,
                ..
            }
        ));
        assert!(records.iter().all(|entry| matches!(
            entry.ty,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                ..
            }
        )));
    }

    #[test]
    fn configuration_failure_discards_both_old_and_new_targets() {
        let mut current = Some(1);
        assert!(install_after_configure(&mut current, 2, Err("invalid surface".into())).is_err());
        assert_eq!(current, None);
        assert!(install_after_configure(&mut current, 3, Ok(())).is_ok());
        assert_eq!(current, Some(3));
    }
}
