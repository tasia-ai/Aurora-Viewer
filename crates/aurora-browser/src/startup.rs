//! Start the actual viewer renderer on the page's canvas, without a grid session.

use std::{cell::RefCell, sync::Arc};

use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys},
    window::{Window, WindowId},
};

thread_local! {
    // The surface and device must outlive the asynchronous initialization.
    static RENDERER: RefCell<Option<aurora_render::Renderer>> = const { RefCell::new(None) };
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
        wasm_bindgen_futures::spawn_local(async move {
            match aurora_render::Renderer::new_async(window, width, height, true, "", false).await {
                Ok(renderer) => {
                    RENDERER.with_borrow_mut(|slot| *slot = Some(renderer));
                    // A device is not a presented scene frame.
                    status("Renderer initialized; scene submission is not connected yet.");
                }
                Err(error) => status(&format!("Renderer unavailable: {error}")),
            }
        });
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let WindowEvent::Resized(size) = event {
            if size.width > 0 && size.height > 0 {
                RENDERER.with_borrow_mut(|slot| {
                    if let Some(renderer) = slot.as_mut() {
                        renderer.resize(size.width, size.height);
                    }
                });
            }
        }
    }
}

#[wasm_bindgen]
pub fn start_renderer() -> Result<(), JsValue> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("Browser document unavailable"))?;
    let canvas = document
        .get_element_by_id("viewer-canvas")
        .ok_or_else(|| JsValue::from_str("Viewer canvas unavailable"))?
        .dyn_into::<web_sys::HtmlCanvasElement>()?;
    let event_loop = EventLoop::new().map_err(|error| JsValue::from_str(&error.to_string()))?;
    event_loop.spawn_app(App {
        canvas: Some(canvas),
        window: None,
    });
    Ok(())
}
