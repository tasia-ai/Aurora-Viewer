//! Offline lighting handoff. Missing screen-space effects are not neutral samples.

use crate::SkyParams;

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

/// Frame-wide sky and effect state; fragment data must remain spatial.
#[derive(Clone, Debug)]
pub struct DemoLighting {
    pub sky: SkyParams,
    pub effects: EffectState,
}

impl DemoLighting {
    /// The desktop renderer's default sky, without inventing effect settings.
    pub fn desktop_default() -> Self {
        Self { sky: SkyParams::default(), effects: EffectState::default() }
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
        Err("spatial lighting resources unavailable")
    }

    /// A frame-wide value cannot stand in for per-pixel shadow, AO or GI.
    pub fn fragment_inputs(&self, sample: Option<FragmentLighting>) -> Result<FragmentLighting, &'static str> {
        self.require_effect_state()?;
        let sample = sample.ok_or("per-fragment lighting unavailable")?;
        if !sample.indirect.is_finite()
            || ![sample.shadow, sample.shadow_lift, sample.sun_glass, sample.ao, sample.sky_visibility]
                .iter().all(|value| value.is_finite())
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
        state.effects = EffectState { shadows: Some(true), ambient_occlusion: Some(false), indirect: Some(true) };
        assert_eq!(state.require_effect_state(), Ok(()));
        assert_eq!(state.require_spatial_resources(), Err("spatial lighting resources unavailable"));
        assert_eq!(state.fragment_inputs(None), Err("per-fragment lighting unavailable"));
        let sample = FragmentLighting {
            shadow: 0.2, shadow_lift: 0.3, sun_glass: 0.4,
            ao: 0.5, sky_visibility: 0.6, indirect: glam::Vec3::new(0.1, 0.2, 0.3),
        };
        assert_eq!(state.fragment_inputs(Some(sample)), Ok(sample));
        assert!(state.fragment_inputs(Some(FragmentLighting { ao: f32::NAN, ..sample })).is_err());
    }
}
