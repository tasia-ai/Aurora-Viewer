//! Aurora Viewer — a Second Life client in Rust (wgpu / Vulkan).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

include!("viewer.rs");

// Android starts the library through NativeActivity, not the desktop binary.
#[cfg(target_os = "android")]
fn main() {}
