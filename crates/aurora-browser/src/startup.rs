//! Start the actual viewer renderer on the page's canvas, without a grid session.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys},
    window::{Window, WindowId},
};

thread_local! {
    static RUNTIME: RefCell<Option<Rc<RefCell<Runtime>>>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Runtime {
    renderer: Option<aurora_render::PortableRenderer<'static>>,
    plaza_geometry: Option<crate::plaza_geometry::Geometry>,
    pending_size: Option<(u32, u32)>,
    resizing: bool,
    stopped: bool,
    submitted_frames: u64,
}

// Only the synthetic offline plaza is measured. No asset identifiers or URLs
// enter these attributes; "submitted" does not claim GPU completion.
fn diagnostic(name: &str, value: &str) {
    if let Some(canvas) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("viewer-canvas"))
    {
        let _ = canvas.set_attribute(name, value);
    }
}

fn camera(width: u32, height: u32) -> (glam::Vec3, glam::Mat4, glam::Mat4) {
    let eye = glam::Vec3::new(132.0, 126.0, 26.0);
    let target = glam::Vec3::new(crate::demo_plaza::CENTER.0, crate::demo_plaza::CENTER.1, 20.0);
    let view = crate::camera_transform::view(eye, (target - eye).normalize(), glam::Vec3::Z);
    let projection = crate::camera_transform::projection(1.0, width as f32 / height as f32, 0.1);
    (eye, view, projection)
}

fn projection_diagnostic(geometry: &crate::plaza_geometry::Geometry, width: u32, height: u32) {
    let (_, view, projection) = camera(width, height);
    let mut min = glam::Vec3::splat(f32::INFINITY);
    let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
    let (mut front, mut inside) = (0usize, 0usize);
    for face in &geometry.faces {
        let matrix = projection * view * glam::Mat4::from_cols_array_2d(&face.model);
        let start = face.first_index as usize;
        let end = start + face.index_count as usize;
        for &index in &geometry.indices[start..end] {
            let clip = matrix * glam::Vec3::from_array(geometry.vertices[index as usize].pos).extend(1.0);
            if clip.is_finite() && clip.w > 0.0 {
                front += 1;
                let ndc = clip.truncate() / clip.w;
                min = min.min(ndc);
                max = max.max(ndc);
                if ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && (0.0..=1.0).contains(&ndc.z) {
                    inside += 1;
                }
            }
        }
    }
    diagnostic(
        "data-offline-geometry",
        &format!(
            "vertices={} indices={} faces={} triangles={}",
            geometry.vertices.len(),
            geometry.indices.len(),
            geometry.faces.len(),
            geometry.indices.len() / 3
        ),
    );
    diagnostic(
        "data-offline-projection",
        &format!("front={front} inside={inside} ndc_min={min:?} ndc_max={max:?}"),
    );
}

async fn upload_camera(renderer: &mut aurora_render::PortableRenderer<'_>, width: u32, height: u32) -> Result<(), String> {
    let (eye, view, projection) = camera(width, height);
    renderer
        .upload_offline_camera(view, projection, eye, crate::demo_lighting::sun_direction())
        .await
}

fn resize(runtime: Rc<RefCell<Runtime>>, width: u32, height: u32) {
    {
        let mut state = runtime.borrow_mut();
        if state.stopped || width == 0 || height == 0 {
            return;
        }
        state.pending_size = Some((width, height));
        if state.resizing || state.renderer.is_none() {
            return;
        }
        state.resizing = true;
    }
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            let (mut renderer, size) = {
                let mut state = runtime.borrow_mut();
                if state.stopped {
                    return;
                }
                match (state.renderer.take(), state.pending_size.take()) {
                    (Some(renderer), Some(size)) => (renderer, size),
                    (renderer, _) => {
                        state.renderer = renderer;
                        state.resizing = false;
                        return;
                    }
                }
            };
            let result = match renderer.resize(size.0, size.1).await {
                Ok(()) => match upload_camera(&mut renderer, size.0, size.1).await {
                    Ok(()) => renderer.present_offline_plaza(false).await,
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            let mut state = runtime.borrow_mut();
            if state.stopped {
                return;
            }
            if let Err(error) = result {
                state.resizing = false;
                status(&format!("Renderer unavailable: {error}"));
                return;
            }
            state.renderer = Some(renderer);
            if let Some(geometry) = &state.plaza_geometry {
                projection_diagnostic(geometry, size.0, size.1);
            }
        }
    });
}

fn status(message: &str) {
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("renderer-status"))
    {
        element.set_text_content(Some(message));
    }
}

struct App {
    canvas: Option<web_sys::HtmlCanvasElement>,
    window: Option<Arc<Window>>,
    runtime: Rc<RefCell<Runtime>>,
    limited_terrain: bool,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(canvas) = self.canvas.take() else { return };
        let width = canvas.width().max(1);
        let height = canvas.height().max(1);
        let attributes = Window::default_attributes().with_canvas(Some(canvas));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                status(&format!("Renderer unavailable: {error}"));
                return;
            }
        };
        self.window = Some(window.clone());
        status("Starting the viewer renderer…");
        let runtime = self.runtime.clone();
        let limited_terrain = self.limited_terrain;
        wasm_bindgen_futures::spawn_local(async move {
            let result = aurora_render::PortableRenderer::start_offline_opaque(window.clone(), width, height).await;
            if runtime.borrow().stopped {
                return;
            }
            match result {
                Ok(mut renderer) => {
                    let scene = match crate::offline_scene::demo() {
                        Ok(scene) => scene,
                        Err(error) => {
                            status(&format!("Offline preview scene unavailable: {error:?}"));
                            return;
                        }
                    };
                    let geometry = &scene.plaza;
                    projection_diagnostic(geometry, width, height);
                    if let Err(error) = renderer.upload_plaza_geometry(&geometry.vertices, &geometry.indices).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    if let Err(error) = renderer.upload_plaza_material().await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    let draws: Vec<_> = scene
                        .draws
                        .into_iter()
                        .map(|draw| aurora_render::PlazaFace {
                            first_index: draw.first_index,
                            index_count: draw.index_count,
                            model: draw.model,
                            color: draw.color,
                            fullbright: draw.fullbright,
                        })
                        .collect();
                    if let Err(error) = renderer.upload_plaza_draws(&draws).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    let decoded_terrain = if limited_terrain {
                        match crate::offline_native_terrain::demo() {
                            Ok(terrain) => Some(terrain),
                            Err(_) => {
                                status("Offline synthetic decoded terrain preview unavailable");
                                return;
                            }
                        }
                    } else {
                        None
                    };
                    let terrain = decoded_terrain.as_ref().unwrap_or(&scene.terrain);
                    if renderer
                        .upload_offline_terrain_geometry(&terrain.vertices, &terrain.indices)
                        .await
                        .is_err()
                    {
                        diagnostic("data-offline-terrain", "missing:gpu-buffers");
                        status("Renderer unavailable: demo terrain buffers missing");
                        return;
                    }
                    let mut selector = crate::environment_selector::Selector::default();
                    let (sky, _) = selector.sample(0.0, None, None, None, None, None, &[0.0; 4], 0.0, 0.0, false);
                    let lighting = aurora_render::portable_demo_lighting::DemoLighting {
                        sky: crate::eep_sky_params::sky_params(&sky, glam::Vec2::ZERO),
                        effects: Default::default(),
                    };
                    diagnostic(
                        "data-offline-lighting",
                        "selected-eep-sky; missing:effect-state-and-fragment-lighting",
                    );
                    if limited_terrain {
                        status(
                            "Limited offline synthetic decoded terrain preview: AO, shadows, probes, sky, water, terrain textures and haze are absent. No grid.",
                        );
                        if let Err(error) = renderer.enable_limited_offline_terrain().await {
                            status(&format!("Renderer unavailable: {error}"));
                            return;
                        }
                        if let Err(error) = renderer.set_limited_terrain_lighting(lighting) {
                            status(&format!("Renderer unavailable: demo lighting {error}"));
                            return;
                        }
                    }
                    // The plaza's blank material is not a substitute for the
                    // terrain composition and its actual layer textures.
                    diagnostic(
                        "data-offline-terrain",
                        if limited_terrain {
                            "synthetic native decoded terrain preview: geometry uploaded; no textures, AO, shadows or probes"
                        } else {
                            "geometry uploaded; not drawn: composition ramp and per-fragment EEP lighting are not connected"
                        },
                    );
                    if let Err(error) = upload_camera(&mut renderer, width, height).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    let diagnostic_failed = match renderer.present_offline_plaza(true).await {
                        Ok(Some(summary)) => {
                            diagnostic("data-offline-gpu", &summary.summary());
                            matches!(summary, aurora_render::OfflineDiagnostic::Failed { .. })
                        }
                        Ok(None) => {
                            status("Renderer unavailable: diagnostic missing");
                            return;
                        }
                        Err(error) => {
                            if error.starts_with("offline terrain ") {
                                status(&format!("Renderer unavailable: {error}"));
                                return;
                            }
                            let category = match error.as_str() {
                                "gpu:render-copy:validation-copy"
                                | "gpu:render-copy:validation-render-pass"
                                | "gpu:render-copy:validation-pipeline"
                                | "gpu:render-copy:validation-bind-group"
                                | "gpu:render-copy:validation-buffer"
                                | "gpu:render-copy:validation-texture"
                                | "gpu:render-copy:validation-other"
                                | "gpu:render-copy:out-of-memory" => error.as_str(),
                                _ => "gpu:other",
                            };
                            diagnostic("data-offline-gpu", category);
                            status("Renderer unavailable");
                            return;
                        }
                    };
                    diagnostic(
                        "data-offline-submission",
                        if diagnostic_failed {
                            "submitted; diagnostic failed"
                        } else {
                            "GPU readback complete"
                        },
                    );
                    if runtime.borrow().stopped {
                        return;
                    }
                    {
                        let mut state = runtime.borrow_mut();
                        state.plaza_geometry = Some(scene.plaza);
                        state.renderer = Some(renderer);
                    }
                    status(if diagnostic_failed && limited_terrain {
                        "Limited offline synthetic decoded terrain preview submitted; GPU diagnostic failed. AO, shadows, probes, sky, water, terrain textures and haze are absent. No grid."
                    } else if diagnostic_failed {
                        "Offline plaza preview submitted; GPU diagnostic failed. No grid."
                    } else if limited_terrain {
                        "Limited offline synthetic decoded terrain preview: AO, shadows, probes, sky, water, terrain textures and haze are absent. No grid."
                    } else {
                        "Offline plaza preview: terrain, AO, shadows, probes, sky, water, textures and haze are absent. No grid."
                    });
                    let pending = runtime.borrow().pending_size;
                    if let Some((width, height)) = pending {
                        resize(runtime.clone(), width, height);
                    }
                    window.request_redraw();
                }
                Err(error) => {
                    // This is a fixed startup category, never an underlying driver message.
                    let category = match error.as_str() {
                        "startup:surface"
                        | "startup:adapter"
                        | "startup:device"
                        | "startup:surface-format"
                        | "startup:surface-copy-unavailable"
                        | "startup:post"
                        | "startup:scene"
                        | "startup:offline-opaque"
                        | "startup:configure" => error.as_str(),
                        _ => "startup:other",
                    };
                    diagnostic("data-offline-startup", category);
                    status("Renderer unavailable");
                }
            }
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::Resized(size) => resize(self.runtime.clone(), size.width, size.height),
            WindowEvent::RedrawRequested => {
                let Some(window) = self.window.clone() else { return };
                let runtime = self.runtime.clone();
                let renderer = {
                    let mut state = runtime.borrow_mut();
                    if state.stopped {
                        return;
                    }
                    if state.resizing {
                        window.request_redraw();
                        return;
                    }
                    state.renderer.take()
                };
                let Some(renderer) = renderer else { return };
                wasm_bindgen_futures::spawn_local(async move {
                    let result = renderer.present_offline_plaza(false).await;
                    let pending = {
                        let mut state = runtime.borrow_mut();
                        if state.stopped {
                            return;
                        }
                        if let Err(error) = result {
                            diagnostic("data-offline-submission", "submission failed");
                            status(&format!("Renderer unavailable: {error}"));
                            return;
                        }
                        state.submitted_frames += 1;
                        diagnostic("data-offline-frames", &state.submitted_frames.to_string());
                        state.renderer = Some(renderer);
                        state.pending_size
                    };
                    if let Some((width, height)) = pending {
                        resize(runtime, width, height);
                    }
                    window.request_redraw();
                });
            }
            WindowEvent::CloseRequested => {
                stop_renderer();
                event_loop.exit();
            }
            _ => {}
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        stop_renderer();
        self.window = None;
    }
}

/// Stop retaining GPU resources. In-flight initialization and resize results
/// are discarded when they complete rather than resurrecting the runtime.
#[wasm_bindgen]
pub fn stop_renderer() {
    RUNTIME.with_borrow_mut(|slot| {
        if let Some(runtime) = slot.as_ref() {
            let mut state = runtime.borrow_mut();
            state.stopped = true;
            state.pending_size = None;
            state.renderer = None;
            state.plaza_geometry = None;
        }
    });
}

#[wasm_bindgen]
pub fn start_renderer() -> Result<(), JsValue> {
    start_renderer_impl(false)
}

/// Separate explicit opt-in; the ordinary startup remains fail-closed.
#[wasm_bindgen]
pub fn start_limited_terrain_preview() -> Result<(), JsValue> {
    start_renderer_impl(true)
}

fn start_renderer_impl(limited_terrain: bool) -> Result<(), JsValue> {
    if RUNTIME.with_borrow(|slot| slot.is_some()) {
        return Err(JsValue::from_str("Renderer already started"));
    }
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("Browser document unavailable"))?;
    let canvas = document
        .get_element_by_id("viewer-canvas")
        .ok_or_else(|| JsValue::from_str("Viewer canvas unavailable"))?
        .dyn_into::<web_sys::HtmlCanvasElement>()?;
    let event_loop = EventLoop::new().map_err(|error| JsValue::from_str(&error.to_string()))?;
    let runtime = Rc::new(RefCell::new(Runtime::default()));
    RUNTIME.with_borrow_mut(|slot| *slot = Some(runtime.clone()));
    event_loop.spawn_app(App {
        canvas: Some(canvas),
        window: None,
        runtime,
        limited_terrain,
    });
    Ok(())
}
