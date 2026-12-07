//! Sky parameters shared by native EEP environment and the offline browser.
use super::eep::{self, SkyFrame};
use aurora_render::SkyParams;
use glam::{Vec2, Vec3};

/// LLPipeline::setupHWLights normalizes the light to at most white.
pub fn normalized_light(c: Vec3) -> Vec3 {
    let max = c.max_element();
    let c = if max > 1.0 { c / max } else { c };
    c.clamp(Vec3::ZERO, Vec3::ONE)
}

/// The sky portion of Environment::from_eep, before texture residency and preferences.
pub fn sky_params(sky: &SkyFrame, scroll: Vec2) -> SkyParams {
    let sun = sky.sun_direction();
    let moon = sky.moon_direction();
    let sun_up = sun.z >= 0.0;
    let moon_up = moon.z >= 0.0;
    let light = if sun_up {
        sun
    } else if moon_up {
        moon
    } else {
        Vec3::NEG_Z
    };
    let mut light_norm = light;
    if light_norm.z < -0.1 {
        light_norm.z = -0.1;
    }
    let object_sunlight = if sun_up || moon_up {
        normalized_light(sky.sunlight)
    } else {
        Vec3::ZERO
    };
    let max_y = sky.max_y;
    let tone_mapped = |probe_ambiance: f32| probe_ambiance != 0.0;
    let hdr_scale = if sky.probe_ambiance != 0.0 {
        sky.gamma.max(0.0).sqrt() * 2.0
    } else {
        1.0
    };
    SkyParams {
        light_norm,
        // skyV.glsl: "magic 0.7 to match legacy color" for the moon
        sunlight: if sun_up { sky.sunlight } else { sky.sunlight * 0.7 },
        object_sunlight,
        gamma: sky.gamma,
        ambient: sky.ambient,
        blue_horizon: sky.blue_horizon,
        blue_density: sky.blue_density,
        haze_horizon: sky.haze_horizon,
        haze_density: sky.haze_density,
        density_multiplier: sky.density_multiplier,
        distance_multiplier: sky.distance_multiplier,
        max_y,
        glow: sky.glow,
        sun_moon_glow_factor: if sun_up {
            1.0
        } else if moon_up {
            sky.moon_brightness * 0.25
        } else {
            0.0
        },
        cloud_shadow: sky.cloud_shadow,
        cloud_color: sky.cloud_color,
        cloud_scale: sky.cloud_scale,
        cloud_variance: sky.cloud_variance,
        // SL-13084: the x scroll is negated (custom cloud textures are flipped)
        cloud_pos_density1: sky.cloud_pos_density1 + Vec3::new(-scroll.x, scroll.y, 0.0),
        cloud_pos_density2: sky.cloud_pos_density2,
        // LLSettingsSky::getDomeOffset / getDomeRadius return DOME_OFFSET
        // and DOME_RADIUS, never the sky's own values: a smaller dome moves
        // the haze glow (skyF's +50 m) below the sun, and the water then
        // reflects it away from the sun's glint.
        dome_offset: eep::LEGACY_DOME_OFFSET,
        dome_radius: eep::LEGACY_DOME_RADIUS,
        hdr_scale,
        classic: sky.can_auto_adjust,
        no_post: !tone_mapped(sky.probe_ambiance),
        colored_ambient: false,
        sun_dir: sun,
        moon_dir: moon,
        sun_scale: sky.sun_scale,
        moon_scale: sky.moon_scale,
        moon_brightness: sky.moon_brightness,
        star_brightness: sky.star_brightness,
        // slots are filled by the caller once the textures are resident
        cloud_texture: 0,
        sun_texture: 0,
        moon_texture: 0,
        // LLDrawPoolWLSky::renderSkyHazeDeferred: no rainbow nor halo
        // without a light to make them
        moisture_level: if sun_up || moon_up { sky.moisture_level } else { 0.0 },
        droplet_radius: sky.droplet_radius,
        ice_level: if sun_up || moon_up { sky.ice_level } else { 0.0 },
        rainbow_texture: 0,
        halo_texture: 0,
        // set by the caller from the preferences (world/night_sky.rs)
        stars: Default::default(),
        studio_aurora: [[0.0; 4]; 4],
    }
}
