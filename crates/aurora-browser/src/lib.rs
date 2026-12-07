//! Browser entry for the viewer's calculator and renderer startup.

#[cfg(target_arch = "wasm32")]
mod startup;

// Compile the actual module used by chat and Build fields, including its tests.
#[allow(dead_code)]
#[path = "../../aurora-viewer/src/cmdline/calc.rs"]
mod calc;

/// Pure inputs shared with the desktop offline demo; no grid session is opened.
#[path = "../../aurora-viewer/src/demo_terrain_data.rs"]
pub mod demo_terrain;
#[path = "../../aurora-viewer/src/demo_lighting_data.rs"]
pub mod demo_lighting;
/// EEP ambient calculation shared with the desktop environment.
#[path = "../../aurora-viewer/src/eep_lighting_shared.rs"]
pub mod eep_lighting_shared;

/// Placements of the desktop demo's real plaza, with no network access.
#[path = "../../aurora-viewer/src/demo_plaza_data.rs"]
pub mod demo_plaza;

/// Conversion of the shared native plaza meshes to the compact GPU layout.
pub mod plaza_geometry;

/// Offline demo terrain patch meshing for the compact renderer.
pub mod terrain_geometry;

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
