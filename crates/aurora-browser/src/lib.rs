//! Browser entry for the viewer's calculator and renderer startup.

#[cfg(target_arch = "wasm32")]
mod startup;

// Compile the actual module used by chat and Build fields, including its tests.
#[allow(dead_code)]
#[path = "../../aurora-viewer/src/cmdline/calc.rs"]
mod calc;

// Shared interpretation is private: no session, capability or raw response is
// exported to JavaScript. The fixture connector is not wired into the browser.
#[allow(dead_code)]
#[path = "../../aurora-net/src/login/response.rs"]
mod login_response;

// The shared connector resolves this private adapter in both targets.
mod login {
    pub(crate) fn inspect_synthetic_login(bytes: &[u8], peer: std::net::SocketAddr) -> Result<bool, ()> {
        // The fixed fixture never exposes or uses a seed URL; no request is sent.
        super::login_response::inspect_synthetic_login(bytes, peer, |n| n.clamp(256, 4096), str::to_owned)
    }
}

#[allow(dead_code)]
#[path = "../../aurora-net/src/browser_bridge/fixture_connector.rs"]
mod fixture_connector;

/// Inspect a fixed synthetic response in memory. No input, network or session
/// data crosses this ABI; 1 means parsed, 0 means the fixture failed.
// SAFETY: this name is unique in the cdylib and forms its browser ABI.
#[unsafe(no_mangle)]
pub extern "C" fn browser_offline_fixture_inspect() -> u32 {
    use fixture_connector::{Connector, Fixture, FixtureAuthority, Kind, SyntheticLogin};
    use std::{
        net::{Ipv4Addr, SocketAddr},
        time::Duration,
    };

    struct LocalAuthority;
    impl FixtureAuthority<()> for LocalAuthority {
        fn permits(&self, _: &(), kind: Kind, peer: SocketAddr) -> bool {
            kind == Kind::Login && peer == SocketAddr::from((Ipv4Addr::LOCALHOST, 1234))
        }
    }
    static FIXTURES: &[Fixture] = &[Fixture {
        kind: Kind::Login,
        request: b"offline-synthetic",
        status: 200,
        response: b"<methodResponse><params><param><value><struct>\
            <member><name>login</name><value><string>true</string></value></member>\
            <member><name>agent_id</name><value><string>00000000-0000-0000-0000-000000000001</string></value></member>\
            <member><name>sim_ip</name><value><string>127.0.0.1</string></value></member>\
            <member><name>sim_port</name><value><int>1234</int></value></member>\
            </struct></value></param></params></methodResponse>",
    }];
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 1234));
    let now = Duration::ZERO;
    let result = Connector::new((), LocalAuthority, peer, FIXTURES, now)
        .and_then(|mut connector| connector.inspect_login(peer, b"offline-synthetic", now));
    u32::from(matches!(result, Ok(SyntheticLogin::ParsedSuccess)))
}

#[path = "../../aurora-viewer/src/demo_lighting_data.rs"]
pub mod demo_lighting;
/// Pure inputs shared with the desktop offline demo; no grid session is opened.
#[path = "../../aurora-viewer/src/demo_terrain_data.rs"]
pub mod demo_terrain;
/// EEP ambient calculation shared with the desktop environment.
#[path = "../../aurora-viewer/src/eep_lighting_shared.rs"]
pub mod eep_lighting_shared;
#[path = "../../aurora-viewer/src/eep_transition_shared.rs"]
pub mod eep_transition_shared;

// Preserve the native EEP module's existing parent path without duplicating
// its frame defaults, interpolation, asset decoding or day-track selection.
mod env {
    pub(crate) use crate::eep_lighting_shared;
}

/// Desktop EEP frames and day-cycle sampling, compiled unchanged for the browser.
#[path = "../../aurora-viewer/src/world/eep.rs"]
pub mod eep;

/// The same EEP-to-renderer sky conversion used by the native environment.
#[path = "../../aurora-viewer/src/world/eep_sky_params.rs"]
pub mod eep_sky_params;

/// Offline selection of the shared desktop EEP frames.
pub mod environment_selector;

#[cfg(test)]
mod eep_browser_tests {
    use super::eep::{DayCycle, SkyFrame, WaterFrame};

    #[test]
    fn desktop_day_tracks_and_frame_blends_are_available_to_browser() {
        let a = SkyFrame {
            gamma: 1.0,
            ..Default::default()
        };
        let b = SkyFrame { gamma: 3.0, ..a };
        let water_a = WaterFrame {
            fog_density: 2.0,
            ..Default::default()
        };
        let water_b = WaterFrame {
            fog_density: 6.0,
            ..water_a
        };
        let mut day = DayCycle::fixed(a, water_a);
        day.sky_tracks[0].push((0.5, b));
        day.water.push((0.5, water_b));
        assert!(day.is_valid());
        assert_eq!(day.track_for_altitude(&[0.0, 100.0, 200.0, 300.0], 500.0), 0);
        assert_eq!(day.sky_at(0.25, 0).gamma, 2.0);
        assert_eq!(day.water_at(0.25).fog_density, 4.0);
        assert_eq!(day.sky_at(0.75, 0).gamma, 2.0);
    }

    #[test]
    fn browser_uses_native_slot_overrides_and_transition_blending() {
        use super::eep_transition_shared::{SharedSlot, blend_frame, select_shared_slot};
        assert_eq!(select_shared_slot(None, true, true, false), SharedSlot::Parcel);
        assert_eq!(select_shared_slot(None, false, true, false), SharedSlot::Region);
        let day = DayCycle::fixed(SkyFrame::default(), WaterFrame::default());
        let fixed = SkyFrame {
            gamma: 4.0,
            ..Default::default()
        };
        let (_, sky, water) = super::eep::local_frames(Some(&day), Some(fixed), None, &[0.0; 4], 0.0, 0.0);
        assert_eq!(sky.gamma, 4.0);
        assert_eq!(water.fog_density, day.water_at(0.0).fog_density);
        let mut fade = Some(((SkyFrame::default(), water), 0.0, 4.0));
        let (mid, _) = blend_frame(&mut fade, (sky, water), 2.0, |(a, b), (c, d), t| (a.lerp(&c, t), b.lerp(&d, t)));
        assert_eq!(mid.gamma, (SkyFrame::default().gamma + 4.0) / 2.0);
    }
}

/// Placements of the desktop demo's real plaza, with no network access.
#[path = "../../aurora-viewer/src/demo_plaza_data.rs"]
pub mod demo_plaza;

/// Conversion of the shared native plaza meshes to the compact GPU layout.
pub mod plaza_geometry;

/// Offline demo terrain patch meshing for the compact renderer.
pub mod terrain_geometry;

// Reuse the native decoder itself on wasm without importing the network stack.
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
#[path = "../../aurora-net/src/terrain.rs"]
mod terrain_decoder;
#[cfg(not(target_arch = "wasm32"))]
use aurora_net::terrain as terrain_decoder;

/// Disconnected terrain staging; not an authorization boundary.
pub mod native_terrain;
#[cfg(any(target_arch = "wasm32", test))]
mod offline_native_terrain;

/// Atomic, synthetic-only scene inputs for the limited offline preview.
pub mod offline_scene;

/// Final desktop camera transforms, shared without the native input controller.
#[path = "../../aurora-viewer/src/camera/portable.rs"]
pub mod camera_transform;

#[cfg(any(target_arch = "wasm32", test))]
use std::cell::RefCell;

#[cfg(any(target_arch = "wasm32", test))]
thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<String> = const { RefCell::new(String::new()) };
}

#[cfg(any(target_arch = "wasm32", test))]
const MAX_INPUT: usize = 4096;

#[cfg(any(target_arch = "wasm32", test))]
fn calculate(input: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(input).ok()?;
    let value = calc::eval(text)?;
    Some(calc::format_result(value))
}

// SAFETY: these names are unique in this cdylib and form its browser ABI.
#[cfg(any(target_arch = "wasm32", test))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_input_clear() {
    INPUT.with_borrow_mut(Vec::clear);
}

// SAFETY: these names are unique in this cdylib and form its browser ABI.
#[cfg(any(target_arch = "wasm32", test))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_input_byte(byte: u32) -> u32 {
    INPUT.with_borrow_mut(|input| {
        if input.len() >= MAX_INPUT || byte > 255 {
            return 0;
        }
        input.push(byte as u8);
        1
    })
}

// SAFETY: these names are unique in this cdylib and form its browser ABI.
#[cfg(any(target_arch = "wasm32", test))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_calculate() -> u32 {
    let result = INPUT.with_borrow(|input| calculate(input));
    OUTPUT.with_borrow_mut(|output| {
        *output = result.unwrap_or_default();
        u32::from(!output.is_empty())
    })
}

// SAFETY: these names are unique in this cdylib and form its browser ABI.
#[cfg(any(target_arch = "wasm32", test))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_output_len() -> u32 {
    OUTPUT.with_borrow(|output| output.len() as u32)
}

// SAFETY: these names are unique in this cdylib and form its browser ABI.
#[cfg(any(target_arch = "wasm32", test))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_output_byte(index: u32) -> u32 {
    OUTPUT.with_borrow(|output| output.as_bytes().get(index as usize).copied().unwrap_or(0).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_uses_shared_native_xmlrpc_response_codec() {
        let response = b"<methodResponse><params><param><value><struct>\
            <member><name>login</name><value><string>false</string></value></member>\
            </struct></value></param></params></methodResponse>";
        let parsed = aurora_llsd::xmlrpc::parse_response(response).expect("synthetic response");
        assert_eq!(parsed["login"].as_str(), "false");
        assert!(aurora_llsd::xmlrpc::parse_response(b"not xml").is_err());
    }

    #[test]
    fn offline_browser_fixture_calls_shared_connector_and_parser() {
        assert_eq!(browser_offline_fixture_inspect(), 1);
    }

    #[test]
    fn browser_entry_uses_the_viewer_calculator() {
        browser_input_clear();
        for byte in b"2*3+1" {
            assert_eq!(browser_input_byte(u32::from(*byte)), 1);
        }
        assert_eq!(browser_calculate(), 1);
        let output: Vec<_> = (0..browser_output_len()).map(|i| browser_output_byte(i) as u8).collect();
        assert_eq!(output, b"7");
        browser_input_clear();
        assert_eq!(browser_calculate(), 0);
        assert_eq!(browser_output_len(), 0);
    }

    #[test]
    fn invalid_utf8_and_oversized_input_are_rejected() {
        assert_eq!(calculate(&[255]), None);
        browser_input_clear();
        for _ in 0..MAX_INPUT {
            assert_eq!(browser_input_byte(b'1'.into()), 1);
        }
        assert_eq!(browser_input_byte(b'1'.into()), 0);
    }
}
