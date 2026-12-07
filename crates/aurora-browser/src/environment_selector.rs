//! Offline environment selection; unsupported native layers never silently apply.

use crate::eep::{self, DayCycle, SkyFrame, WaterFrame};
use crate::eep_transition_shared::{self, SharedSlot, SourceKind};

/// This offline selector has no editor, experience or photo environment owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedLayer {
    Edit,
    Push,
    Photo,
}

/// The legacy simulator sun is the actual offline demo input.
pub struct Selector {
    shown: (SkyFrame, WaterFrame),
    source: SourceKind,
    fade: Option<((SkyFrame, WaterFrame), f64, f32)>,
}

impl Default for Selector {
    fn default() -> Self {
        Self {
            shown: (SkyFrame::with_sun(crate::demo_lighting::sun_direction()), WaterFrame::default()),
            source: SourceKind::Shared,
            fade: None,
        }
    }
}

impl Selector {
    /// Report unavailable owners rather than treating them as empty layers.
    pub fn unsupported(&self, layer: UnsupportedLayer) -> Result<(), UnsupportedLayer> {
        Err(layer)
    }

    /// Select a shared day or local override and advance the native frame blend.
    /// `changed` includes generation changes, even when the kind is unchanged.
    #[allow(clippy::too_many_arguments)]
    pub fn sample(
        &mut self,
        now: f64,
        eep_region: Option<bool>,
        parcel: Option<&DayCycle>,
        region: Option<&DayCycle>,
        built_in: Option<&DayCycle>,
        local: Option<(&DayCycle, Option<SkyFrame>, Option<WaterFrame>)>,
        altitudes: &[f32; 4],
        altitude: f32,
        position: f32,
        changed: bool,
    ) -> (SkyFrame, WaterFrame) {
        let shared = match eep_transition_shared::select_shared_slot(eep_region, parcel.is_some(), region.is_some(), built_in.is_some()) {
            SharedSlot::Parcel => parcel,
            SharedSlot::Region => region,
            SharedSlot::BuiltIn => built_in,
            SharedSlot::Legacy => None,
        };
        let (source, target) = if let Some((day, sky, water)) = local {
            let (_, sky, water) = eep::local_frames(Some(day), sky, water, altitudes, altitude, position);
            (SourceKind::Manual, (sky, water))
        } else if let Some(day) = shared {
            let (_, sky, water) = eep::local_frames(Some(day), None, None, altitudes, altitude, position);
            (SourceKind::Shared, (sky, water))
        } else {
            (
                SourceKind::Shared,
                (SkyFrame::with_sun(crate::demo_lighting::sun_direction()), WaterFrame::default()),
            )
        };
        if changed || source != self.source {
            let (duration, _) = eep_transition_shared::transition_duration(
                self.source,
                source,
                !changed && source == self.source,
                false,
                false,
                5.0,
                5.0,
                5.0,
            );
            self.fade = (duration > 0.0).then_some((self.shown, now, duration));
            self.source = source;
        }
        self.shown = eep_transition_shared::blend_frame(&mut self.fade, target, now, |(a, b), (c, d), t| (a.lerp(&c, t), b.lerp(&d, t)));
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_layers_are_explicit() {
        let selector = Selector::default();
        for layer in [UnsupportedLayer::Edit, UnsupportedLayer::Push, UnsupportedLayer::Photo] {
            assert_eq!(selector.unsupported(layer), Err(layer));
        }
    }

    #[test]
    fn local_override_fades_from_the_demo_sky() {
        let mut selector = Selector::default();
        let initial = selector.shown.0.gamma;
        let day = DayCycle::fixed(SkyFrame::default(), WaterFrame::default());
        let sky = SkyFrame {
            gamma: 4.0,
            ..Default::default()
        };
        let sample = |s: &mut Selector, now, changed| {
            s.sample(
                now,
                None,
                None,
                None,
                None,
                Some((&day, Some(sky), None)),
                &[0.0; 4],
                0.0,
                0.0,
                changed,
            )
        };
        assert_eq!(sample(&mut selector, 0.0, true).0.gamma, initial);
        assert_eq!(sample(&mut selector, 2.5, false).0.gamma, (initial + 4.0) / 2.0);
        assert_eq!(sample(&mut selector, 5.0, false).0.gamma, 4.0);
    }

    #[test]
    fn shared_precedence_and_legacy_fallback_use_selected_desktop_frames() {
        let parcel = DayCycle::fixed(
            SkyFrame {
                gamma: 2.0,
                ..Default::default()
            },
            WaterFrame::default(),
        );
        let region = DayCycle::fixed(
            SkyFrame {
                gamma: 3.0,
                ..Default::default()
            },
            WaterFrame::default(),
        );
        let built_in = DayCycle::fixed(
            SkyFrame {
                gamma: 4.0,
                ..Default::default()
            },
            WaterFrame::default(),
        );
        let sample = |eep_region, parcel, region, built_in| {
            Selector::default()
                .sample(0.0, eep_region, parcel, region, built_in, None, &[0.0; 4], 0.0, 0.0, false)
                .0
                .gamma
        };
        assert_eq!(sample(Some(true), Some(&parcel), Some(&region), Some(&built_in)), 2.0);
        assert_eq!(sample(Some(true), None, Some(&region), Some(&built_in)), 3.0);
        assert_eq!(sample(Some(true), None, None, Some(&built_in)), 4.0);
        assert_eq!(
            sample(Some(false), Some(&parcel), Some(&region), Some(&built_in)),
            SkyFrame::with_sun(crate::demo_lighting::sun_direction()).gamma,
        );
    }

    #[test]
    fn selected_and_interpolated_frames_produce_eep_sky_parameters() {
        let mut selector = Selector::default();
        let day = DayCycle::fixed(SkyFrame::default(), WaterFrame::default());
        let target = SkyFrame {
            gamma: 4.0,
            cloud_shadow: 0.8,
            ..Default::default()
        };
        let mut sample = |now, changed| {
            let (sky, _) = selector.sample(
                now,
                None,
                None,
                None,
                None,
                Some((&day, Some(target), None)),
                &[0.0; 4],
                0.0,
                0.0,
                changed,
            );
            (sky, crate::eep_sky_params::sky_params(&sky, glam::Vec2::new(0.2, 0.3)))
        };
        let (initial, _) = sample(0.0, true);
        let (mid, params) = sample(2.5, false);
        assert_eq!(params.gamma, (initial.gamma + target.gamma) / 2.0);
        assert_eq!(params.cloud_shadow, mid.cloud_shadow);
        assert_eq!(params.cloud_pos_density1, mid.cloud_pos_density1 + glam::Vec3::new(-0.2, 0.3, 0.0));
        let (last, params) = sample(5.0, false);
        assert_eq!(params.gamma, target.gamma);
        assert_eq!(params.sun_dir, last.sun_direction());
        assert_eq!(params.no_post, last.probe_ambiance == 0.0);
    }
}
