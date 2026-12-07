//! Compact browser opaque interface, not connected to scene submission.
//! Only ordinary unrigged, non-planar, non-animated opaque faces are eligible;
//! lighting and non-base material channels remain incomplete.

#![allow(dead_code)]

const SOURCE: &str = include_str!("shaders/portable_opaque.wgsl");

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
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
    let buffer = |ty| B::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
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
    entries().map(|entries| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("portable opaque"),
        entries: &entries,
    }))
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

/// Pipeline resources only. No scene, bind groups, or presentation are implied.
pub(crate) struct OfflineOpaque {
    pub(crate) layouts: [wgpu::BindGroupLayout; 3],
    pub(crate) pipeline: wgpu::RenderPipeline,
}

impl OfflineOpaque {
    pub(crate) async fn create(device: &wgpu::Device) -> Result<Self, String> {
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layouts = create_layouts(device);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("offline opaque"),
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("offline opaque"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("offline opaque"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_opaque"),
                compilation_options: Default::default(),
                buffers: &[vertex_layout()],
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
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if let Some(error) = invalid.or(out_of_memory) {
            return Err(format!("offline opaque initialization failed: {error}"));
        }
        Ok(Self { layouts, pipeline })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_opaque_pipeline_initializes_on_a_default_limit_device() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("offline opaque test requires a GPU adapter");
        let (device, _queue) = pollster::block_on(adapter.request_device(&Default::default()))
            .expect("offline opaque test device");
        let resources = pollster::block_on(OfflineOpaque::create(&device))
            .expect("compact opaque pipeline must initialize");
        assert_eq!(resources.layouts.len(), 3);
    }

    #[test]
    fn portable_opaque_validates_and_layout_matches_shader() {
        let module = naga::front::wgsl::parse_str(SOURCE).unwrap_or_else(|e| panic!("{}", e.emit_to_string(SOURCE)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module).expect("portable opaque shader");
        assert!(module.entry_points.iter().any(|e| e.name == "vs_opaque"));
        assert!(module.entry_points.iter().any(|e| e.name == "fs_opaque"));
        let mut actual: Vec<_> = module.global_variables.iter().filter_map(|(_, v)| v.binding.as_ref().map(|b| (b.group, b.binding))).collect();
        actual.sort_unstable();
        let expected: Vec<_> = entries().iter().enumerate().flat_map(|(group, entries)| entries.iter().map(move |e| (group as u32, e.binding))).collect();
        assert_eq!(actual, expected);
        assert_eq!(entries()[2].iter().filter(|e| matches!(e.ty, wgpu::BindingType::Texture { .. })).count(), 4);
        assert_eq!(depth_state().depth_write_enabled, Some(true));
        assert_eq!(depth_state().depth_compare, Some(wgpu::CompareFunction::GreaterEqual));
        let record = module.types.iter().find(|(_, ty)| ty.name.as_deref() == Some("DrawRecord")).expect("record").1;
        let naga::TypeInner::Struct { span, .. } = &record.inner else { panic!("record is not a struct") };
        assert_eq!(*span as usize, std::mem::size_of::<crate::types::DrawRecord>());
        assert_eq!(vertex_layout().array_stride, 24);
        assert_eq!(VERTEX_ATTRIBUTES.map(|a| a.offset), [0, 12, 16]);
    }
}
