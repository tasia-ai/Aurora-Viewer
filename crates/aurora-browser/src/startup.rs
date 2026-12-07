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
}

async fn upload_camera(renderer: &mut aurora_render::PortableRenderer<'_>, width: u32, height: u32) -> Result<(), String> {
    let eye = glam::Vec3::new(132.0, 126.0, 26.0);
    let target = glam::Vec3::new(crate::demo_plaza::CENTER.0, crate::demo_plaza::CENTER.1, 20.0);
    let view = crate::camera_transform::view(eye, (target - eye).normalize(), glam::Vec3::Z);
    let projection = crate::camera_transform::projection(1.0, width as f32 / height as f32, 0.1);
    renderer.upload_offline_camera(view, projection, eye).await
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
                    Ok(()) => renderer.present_offline_plaza().await,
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
        wasm_bindgen_futures::spawn_local(async move {
            let result = aurora_render::PortableRenderer::start_offline_opaque(window.clone(), width, height).await;
            if runtime.borrow().stopped {
                return;
            }
            match result {
                Ok(mut renderer) => {
                    let geometry = match crate::plaza_geometry::convert(&crate::demo_plaza::volumes(20.0, 3)) {
                        Ok(geometry) => geometry,
                        Err(error) => {
                            status(&format!("Plaza conversion failed: {error:?}"));
                            return;
                        }
                    };
                    if let Err(error) = renderer.upload_plaza_geometry(&geometry.vertices, &geometry.indices).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    if let Err(error) = renderer.upload_plaza_material().await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    let faces: Vec<_> = geometry.faces.iter().map(|face| aurora_render::PlazaFace {
                        first_index: face.first_index,
                        index_count: face.index_count,
                        model: face.model,
                        color: face.material.color,
                        fullbright: face.material.fullbright,
                    }).collect();
                    if let Err(error) = renderer.upload_plaza_draws(&faces).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    if let Err(error) = upload_camera(&mut renderer, width, height).await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    if let Err(error) = renderer.present_offline_plaza().await {
                        status(&format!("Renderer unavailable: {error}"));
                        return;
                    }
                    if runtime.borrow().stopped {
                        return;
                    }
                    {
                        let mut state = runtime.borrow_mut();
                        state.plaza_geometry = Some(geometry);
                        state.renderer = Some(renderer);
                    }
                    status("Limited offline plaza preview: opaque geometry only; no terrain, sky, water, glow, reflections or grid.");
                    let pending = runtime.borrow().pending_size;
                    if let Some((width, height)) = pending {
                        resize(runtime.clone(), width, height);
                    }
                    window.request_redraw();
                }
                Err(error) => status(&format!("Renderer unavailable: {error}")),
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
                    if state.stopped { return; }
                    if state.resizing {
                        window.request_redraw();
                        return;
                    }
                    state.renderer.take()
                };
                let Some(renderer) = renderer else { return };
                wasm_bindgen_futures::spawn_local(async move {
                    let result = renderer.present_offline_plaza().await;
                    let pending = {
                        let mut state = runtime.borrow_mut();
                        if state.stopped { return; }
                        if let Err(error) = result {
                            status(&format!("Renderer unavailable: {error}"));
                            return;
                        }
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
    });
    Ok(())
}
