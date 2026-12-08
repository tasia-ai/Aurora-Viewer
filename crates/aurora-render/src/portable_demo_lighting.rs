//! Offline lighting handoff. Missing screen-space effects are not neutral samples.

use crate::SkyParams;

/// Offline capture allocations only. They are never exposed as lighting until
/// all six faces and the filtering passes have actually produced their contents.
// Allocated ahead of the capture pass; nothing reads them yet (TASKS.md).
#[allow(dead_code)]
pub(crate) struct ProbeTargets {
    _capture: wgpu::Texture,
    _faces: Vec<wgpu::TextureView>,
    _capture_view: wgpu::TextureView,
    _depth: wgpu::Texture,
    _depth_view: wgpu::TextureView,
    _irr_capture: wgpu::Texture,
    _irr_faces: Vec<wgpu::TextureView>,
    _irr_depth: wgpu::Texture,
    _irr_depth_view: wgpu::TextureView,
    _radiance: wgpu::Texture,
    _radiance_view: wgpu::TextureView,
    _irradiance: wgpu::Texture,
    _irradiance_view: wgpu::TextureView,
}

// Kept for the probe pass that is not wired yet (TASKS.md).
#[allow(dead_code)]
fn probe_limits(limits: &wgpu::Limits) -> Result<(), &'static str> {
    if limits.max_texture_dimension_2d < crate::probes::CAPTURE_RES || limits.max_texture_array_layers < 6 {
        return Err("probe device limits unavailable");
    }
    Ok(())
}

#[allow(dead_code)]
impl ProbeTargets {
    pub async fn allocate(device: &wgpu::Device) -> Result<Self, &'static str> {
        use crate::probes::{CAPTURE_RES, IRR_CAPTURE_RES, IRRADIANCE_RES, PROBE_FORMAT, PROBE_MIPS, PROBE_RES};
        probe_limits(&device.limits())?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cube = |label, size, mips, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 6,
                },
                mip_level_count: mips,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: PROBE_FORMAT,
                usage,
                view_formats: &[],
            })
        };
        let capture = cube(
            "offline probe capture",
            CAPTURE_RES,
            PROBE_MIPS + 1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let face_views = |texture: &wgpu::Texture| {
            (0..6)
                .map(|face| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("offline probe capture face"),
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_mip_level: 0,
                        mip_level_count: Some(1),
                        base_array_layer: face,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect()
        };
        let faces = face_views(&capture);
        let cube_view = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::Cube),
                ..Default::default()
            })
        };
        let capture_view = cube_view(&capture);
        let depth_of = |size| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("offline probe depth"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let depth = depth_of(CAPTURE_RES);
        let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
        let irr_capture = cube(
            "offline probe irradiance capture",
            IRR_CAPTURE_RES,
            PROBE_MIPS,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let irr_faces = face_views(&irr_capture);
        let irr_depth = depth_of(IRR_CAPTURE_RES);
        let irr_depth_view = irr_depth.create_view(&wgpu::TextureViewDescriptor::default());
        let filtered = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING;
        let radiance = cube("offline probe radiance", PROBE_RES, PROBE_MIPS, filtered);
        let irradiance = cube("offline probe irradiance", IRRADIANCE_RES, 1, filtered);
        let array_view = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::CubeArray),
                ..Default::default()
            })
        };
        let radiance_view = array_view(&radiance);
        let irradiance_view = array_view(&irradiance);
        let invalid = validation.pop().await;
        let out_of_memory = oom.pop().await;
        if invalid.is_some() || out_of_memory.is_some() {
            return Err("probe allocation unavailable");
        }
        Ok(Self {
            _capture: capture,
            _faces: faces,
            _capture_view: capture_view,
            _depth: depth,
            _depth_view: depth_view,
            _irr_capture: irr_capture,
            _irr_faces: irr_faces,
            _irr_depth: irr_depth,
            _irr_depth_view: irr_depth_view,
            _radiance: radiance,
            _radiance_view: radiance_view,
            _irradiance: irradiance,
            _irradiance_view: irradiance_view,
        })
    }
}

/// Desktop cube-face convention; invalid faces are not silently wrapped.
pub fn probe_face_view(origin: glam::Vec3, face: u32) -> Option<glam::Mat4> {
    (face < 6 && origin.is_finite()).then(|| crate::probes::face_view(origin, face))
}

/// Match the desktop capture's infinite reverse-depth projection and near floor.
pub fn probe_face_view_projection(origin: glam::Vec3, face: u32, near: f32) -> Option<glam::Mat4> {
    if !near.is_finite() {
        return None;
    }
    let view = probe_face_view(origin, face)?;
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(std::f32::consts::FRAC_PI_2, 1.0, near.max(0.1));
    Some(projection * view)
}

/// Allocating textures alone never makes a probe sample available.
pub fn require_probe_lighting() -> Result<(), &'static str> {
    Err("probe face rendering and filtering unavailable")
}

/// Effect choices and fragment samples belong to the renderer that produced
/// them, not to the sky. `None` means that producer is not connected.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EffectState {
    pub shadows: Option<bool>,
    pub ambient_occlusion: Option<bool>,
    pub indirect: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FragmentLighting {
    pub shadow: f32,
    pub shadow_lift: f32,
    pub sun_glass: f32,
    pub ao: f32,
    pub sky_visibility: f32,
    pub indirect: glam::Vec3,
}

/// One producer-owned screen-space frame. Its dimensions and generation must
/// match the draw target: reusing samples after a resize or another frame
/// would silently attach lighting to the wrong fragments.
#[derive(Clone, Debug)]
pub struct SpatialLightingFrame {
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub samples: Vec<FragmentLighting>,
}

impl SpatialLightingFrame {
    pub fn validate(&self, lighting: &DemoLighting, width: u32, height: u32, generation: u64) -> Result<(), &'static str> {
        lighting.require_effect_state()?;
        if width == 0 || height == 0 || self.width != width || self.height != height || self.generation != generation {
            return Err("spatial lighting frame mismatch");
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or("spatial lighting frame too large")?;
        if self.samples.len() != count {
            return Err("incomplete spatial lighting frame");
        }
        for sample in &self.samples {
            lighting.fragment_inputs(Some(*sample))?;
        }
        Ok(())
    }
}

/// Frame-wide sky and effect state; fragment data must remain spatial.
#[derive(Clone, Debug)]
pub struct DemoLighting {
    pub sky: SkyParams,
    pub effects: EffectState,
}

impl DemoLighting {
    /// Fit the native shadow cascades for the offline camera. This does not
    /// create a shadow map or make incomplete effect resources available.
    pub fn shadow_transforms(&self, camera: crate::shadow_transforms::ShadowCamera) -> ([glam::Mat4; 3], [f32; 3]) {
        crate::shadow_transforms::cascade_matrices(camera)
    }

    /// The desktop renderer's default sky, without inventing effect settings.
    pub fn desktop_default() -> Self {
        Self {
            sky: SkyParams::default(),
            effects: EffectState::default(),
        }
    }

    /// Unknown renderer choices must not be interpreted as disabled effects.
    pub fn require_effect_state(&self) -> Result<(), &'static str> {
        if self.effects.shadows.is_none() || self.effects.ambient_occlusion.is_none() || self.effects.indirect.is_none() {
            return Err("effect state unavailable");
        }
        Ok(())
    }

    /// The offline renderer has no desktop effect-resource producer yet.
    pub fn require_spatial_resources(&self) -> Result<(), &'static str> {
        self.require_effect_state()?;
        if self.effects.shadows == Some(true) {
            return Err("shadow producer unavailable");
        }
        if self.effects.indirect == Some(true) {
            return Err("indirect lighting producer unavailable");
        }
        Err("spatial lighting resources unavailable")
    }

    /// A frame-wide value cannot stand in for per-pixel shadow, AO or GI.
    pub fn fragment_inputs(&self, sample: Option<FragmentLighting>) -> Result<FragmentLighting, &'static str> {
        self.require_effect_state()?;
        let sample = sample.ok_or("per-fragment lighting unavailable")?;
        if !sample.indirect.is_finite()
            || ![
                sample.shadow,
                sample.shadow_lift,
                sample.sun_glass,
                sample.ao,
                sample.sky_visibility,
            ]
            .iter()
            .all(|value| value.is_finite())
        {
            return Err("invalid per-fragment lighting");
        }
        Ok(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_caps_faces_and_readiness_are_explicit() {
        let mut limits = wgpu::Limits {
            max_texture_dimension_2d: crate::probes::CAPTURE_RES,
            max_texture_array_layers: 6,
            ..Default::default()
        };
        assert_eq!(probe_limits(&limits), Ok(()));
        limits.max_texture_array_layers = 5;
        assert!(probe_limits(&limits).is_err());
        limits.max_texture_array_layers = 6;
        limits.max_texture_dimension_2d = crate::probes::CAPTURE_RES - 1;
        assert!(probe_limits(&limits).is_err());
        let origin = glam::Vec3::new(1.0, 2.0, 3.0);
        for face in 0..6 {
            assert_eq!(probe_face_view(origin, face), Some(crate::probes::face_view(origin, face)));
            assert_eq!(
                probe_face_view_projection(origin, face, 0.01),
                probe_face_view_projection(origin, face, 0.1)
            );
        }
        assert_eq!(probe_face_view(origin, 6), None);
        assert_eq!(probe_face_view(glam::Vec3::splat(f32::NAN), 0), None);
        assert_eq!(probe_face_view_projection(origin, 0, f32::NAN), None);
        assert!(require_probe_lighting().is_err());
    }

    #[test]
    fn default_sky_is_the_desktop_sky_and_effects_are_unknown() {
        let state = DemoLighting::desktop_default();
        let sky = SkyParams::default();
        assert_eq!(state.sky.light_norm, sky.light_norm);
        assert_eq!(state.sky.object_sunlight, sky.object_sunlight);
        assert_eq!(state.sky.ambient, sky.ambient);
        assert_eq!(state.sky.blue_density, sky.blue_density);
        assert_eq!(state.sky.classic, sky.classic);
        assert_eq!(state.effects, EffectState::default());
        assert_eq!(state.require_effect_state(), Err("effect state unavailable"));
        assert_eq!(state.fragment_inputs(None), Err("effect state unavailable"));
    }

    #[test]
    fn known_effect_flags_do_not_invent_fragment_samples() {
        let mut state = DemoLighting::desktop_default();
        state.effects = EffectState {
            shadows: Some(true),
            ambient_occlusion: Some(false),
            indirect: Some(true),
        };
        assert_eq!(state.require_effect_state(), Ok(()));
        assert_eq!(state.require_spatial_resources(), Err("shadow producer unavailable"));
        assert_eq!(state.fragment_inputs(None), Err("per-fragment lighting unavailable"));
        let sample = FragmentLighting {
            shadow: 0.2,
            shadow_lift: 0.3,
            sun_glass: 0.4,
            ao: 0.5,
            sky_visibility: 0.6,
            indirect: glam::Vec3::new(0.1, 0.2, 0.3),
        };
        assert_eq!(state.fragment_inputs(Some(sample)), Ok(sample));
        assert!(state.fragment_inputs(Some(FragmentLighting { ao: f32::NAN, ..sample })).is_err());
    }

    #[test]
    fn missing_enabled_producers_are_reported_individually() {
        let mut state = DemoLighting::desktop_default();
        state.effects = EffectState {
            shadows: Some(false),
            ambient_occlusion: Some(true),
            indirect: Some(true),
        };
        assert_eq!(state.require_spatial_resources(), Err("indirect lighting producer unavailable"));
        state.effects.shadows = Some(true);
        assert_eq!(state.require_spatial_resources(), Err("shadow producer unavailable"));
        state.effects.shadows = Some(false);
        state.effects.indirect = Some(false);
        assert_eq!(state.require_spatial_resources(), Err("spatial lighting resources unavailable"));
    }

    #[test]
    fn spatial_producer_must_match_the_draw_and_supply_every_valid_pixel() {
        let mut lighting = DemoLighting::desktop_default();
        lighting.effects = EffectState {
            shadows: Some(true),
            ambient_occlusion: Some(true),
            indirect: Some(true),
        };
        let sample = FragmentLighting {
            shadow: 0.2,
            shadow_lift: 0.3,
            sun_glass: 0.4,
            ao: 0.5,
            sky_visibility: 0.6,
            indirect: glam::Vec3::new(0.1, 0.2, 0.3),
        };
        let mut frame = SpatialLightingFrame {
            width: 2,
            height: 1,
            generation: 7,
            samples: vec![sample; 2],
        };
        frame.samples[1].shadow = 0.8;
        assert_eq!(frame.validate(&lighting, 2, 1, 7), Ok(()));
        assert_eq!(frame.validate(&lighting, 2, 1, 8), Err("spatial lighting frame mismatch"));
        assert_eq!(frame.validate(&lighting, 1, 2, 7), Err("spatial lighting frame mismatch"));
        frame.samples.pop();
        assert_eq!(frame.validate(&lighting, 2, 1, 7), Err("incomplete spatial lighting frame"));
        frame.samples.push(FragmentLighting { ao: f32::NAN, ..sample });
        assert_eq!(frame.validate(&lighting, 2, 1, 7), Err("invalid per-fragment lighting"));
        lighting.effects.indirect = None;
        assert_eq!(frame.validate(&lighting, 2, 1, 7), Err("effect state unavailable"));
    }
}
