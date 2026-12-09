//! Portable construction of the existing final post pass. This does not make
//! the scene ready: callers still need to wire scene rendering and submission.

use crate::pipeline_cache::CachedPipelines;

const SOURCE: &str = include_str!("shaders/post.wgsl");

#[allow(dead_code)] // Not wired into renderer startup yet.
pub(crate) struct PortablePost {
    pub(crate) scene_layout: wgpu::BindGroupLayout,
    pub(crate) bloom_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::RenderPipeline,
}

/// Single-sample HDR scene and its post bindings. The black auxiliary texture
/// is a placeholder for disabled glow and bloom, not an implementation of them.
#[allow(dead_code)]
pub(crate) struct PortablePostTargets {
    pub(crate) scene: wgpu::Texture,
    pub(crate) scene_view: wgpu::TextureView,
    pub(crate) depth: wgpu::Texture,
    pub(crate) depth_view: wgpu::TextureView,
    _black: wgpu::Texture,
    pub(crate) scene_group: wgpu::BindGroup,
    pub(crate) bloom_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

fn check_size(width: u32, height: u32, max: u32) -> Result<(), String> {
    if width == 0 || height == 0 || width > max || height > max {
        return Err(format!("invalid portable post target size {width}x{height} (limit {max})"));
    }
    Ok(())
}

fn depth_descriptor(width: u32, height: u32) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("portable scene depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::renderer::DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }
}

impl PortablePost {
    /// Create a complete replacement before installing it: a failed resize
    /// leaves the previous texture and both matching groups intact.
    #[allow(dead_code)]
    pub(crate) async fn targets(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        sampler: &wgpu::Sampler,
        uniform: &wgpu::Buffer,
    ) -> Result<PortablePostTargets, String> {
        check_size(width, height, device.limits().max_texture_dimension_2d)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let make_texture = |label, width, height| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let scene = make_texture("portable post HDR", width, height);
        let scene_view = scene.create_view(&Default::default());
        // The scene and its depth attachment are replaced as one transaction.
        // Portable forward pipelines use the same reverse-depth format as native.
        let depth = device.create_texture(&depth_descriptor(width, height));
        let depth_view = depth.create_view(&Default::default());
        let black = make_texture("portable post disabled effects", 1, 1);
        let black_view = black.create_view(&Default::default());
        let scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable post scene"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&black_view),
                },
            ],
        });
        let bloom_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable post disabled bloom"),
            layout: &self.bloom_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&black_view),
            }],
        });
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(error.to_string());
        }
        Ok(PortablePostTargets {
            scene,
            scene_view,
            depth,
            depth_view,
            _black: black,
            scene_group,
            bloom_group,
            width,
            height,
        })
    }
}

impl PortablePostTargets {
    #[allow(dead_code)]
    pub(crate) async fn resize(
        &mut self,
        post: &PortablePost,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        sampler: &wgpu::Sampler,
        uniform: &wgpu::Buffer,
    ) -> Result<(), String> {
        // Rebuild even at the same size: the sampler or uniform may differ.
        *self = post.targets(device, width, height, sampler, uniform).await?;
        Ok(())
    }
}

/// Construct the pipeline and its first complete set of targets together.
#[allow(dead_code)]
pub(crate) async fn create_with_targets(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    sampler: &wgpu::Sampler,
    uniform: &wgpu::Buffer,
) -> Result<(PortablePost, PortablePostTargets), String> {
    let post = create(device, format).await?;
    let targets = post.targets(device, width, height, sampler, uniform).await?;
    Ok((post, targets))
}

fn texture(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Validation is asynchronous on WebGPU. A failed scope must never be
/// interpreted as a usable pipeline.
#[allow(dead_code)]
pub(crate) async fn create(device: &wgpu::Device, format: wgpu::TextureFormat) -> Result<PortablePost, String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("portable post scene"),
        entries: &[
            texture(0),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            texture(3),
        ],
    });
    let bloom_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("portable post bloom"),
        entries: &[texture(0)],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("portable post"),
        bind_group_layouts: &[Some(&scene_layout), Some(&bloom_layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("portable post"),
        source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
    });
    let pipeline = device.create_render_pipeline_cached(&wgpu::RenderPipelineDescriptor {
        label: Some("portable post"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_post"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_post"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let invalid = validation.pop().await;
    let out_of_memory = oom.pop().await;
    if let Some(error) = invalid.or(out_of_memory) {
        return Err(error.to_string());
    }
    Ok(PortablePost {
        scene_layout,
        bloom_layout,
        pipeline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_size_rejects_zero_and_device_overflow() {
        assert!(check_size(1, 4096, 4096).is_ok());
        assert!(check_size(0, 1, 4096).is_err());
        assert!(check_size(1, 0, 4096).is_err());
        assert!(check_size(4097, 1, 4096).is_err());
    }

    #[test]
    fn scene_depth_matches_forward_pipelines_and_target_size() {
        let desc = depth_descriptor(800, 600);
        assert_eq!((desc.size.width, desc.size.height, desc.size.depth_or_array_layers), (800, 600, 1));
        assert_eq!(desc.format, crate::renderer::DEPTH_FORMAT);
        assert_eq!(desc.sample_count, 1);
        assert_eq!(
            desc.usage,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
        );
    }

    #[test]
    fn post_shader_is_portable_and_has_expected_resources() {
        let module = naga::front::wgsl::parse_str(SOURCE).unwrap_or_else(|e| panic!("{}", e.emit_to_string(SOURCE)));
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .expect("portable post shader");
        for (entry, expected) in [("vs_post", vec![]), ("fs_post", vec![(0, 0), (0, 1), (0, 2), (0, 3), (1, 0)])] {
            let index = module.entry_points.iter().position(|e| e.name == entry).expect(entry);
            let usage = info.get_entry_point(index);
            let mut bindings: Vec<_> = module
                .global_variables
                .iter()
                .filter_map(|(handle, v)| {
                    (!usage[handle].is_empty())
                        .then_some(v.binding.as_ref())
                        .flatten()
                        .map(|b| (b.group, b.binding))
                })
                .collect();
            bindings.sort_unstable();
            assert_eq!(bindings, expected, "{entry}");
        }
    }

    #[test]
    #[ignore] // Requires a GPU.
    fn gpu_validates_post_and_rejects_non_renderable_format() {
        let _gpu = crate::test_gpu::lock();
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("GPU adapter");
        let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("GPU device");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let (post, mut targets) = pollster::block_on(create_with_targets(
            &device,
            wgpu::TextureFormat::Bgra8Unorm,
            8,
            8,
            &sampler,
            &uniform,
        ))
        .expect("post pipeline and targets");
        assert_eq!((targets.depth.width(), targets.depth.height()), (8, 8));
        assert!(pollster::block_on(targets.resize(&post, &device, 16, 8, &sampler, &uniform)).is_ok());
        assert_eq!((targets.depth.width(), targets.depth.height()), (16, 8));
        assert!(pollster::block_on(targets.resize(&post, &device, 0, 8, &sampler, &uniform)).is_err());
        assert_eq!((targets.width, targets.height), (16, 8));
        assert!(pollster::block_on(create(&device, wgpu::TextureFormat::Depth32Float)).is_err());
    }
}
