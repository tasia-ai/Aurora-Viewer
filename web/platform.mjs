// Browser event adapter. Coordinates are CSS pixels relative to the canvas.
export function viewportMetrics(width, height, scale) {
  const valid = value => Number.isFinite(value) && value > 0 ? value : 0;
  const cssWidth = valid(width);
  const cssHeight = valid(height);
  const pixelRatio = valid(scale) || 1;
  return {
    cssWidth, cssHeight, pixelRatio,
    pixelWidth: Math.round(cssWidth * pixelRatio),
    pixelHeight: Math.round(cssHeight * pixelRatio),
  };
}

export function pointerPosition(clientX, clientY, rect) {
  return { x: clientX - rect.left, y: clientY - rect.top };
}

// The consumer owns rendering and input policy. Disposing removes all listeners,
// including any in-flight frame; no settings, credentials or network are used.
export function attachPlatform(canvas, consumer, host = window) {
  let frame = null;
  let disposed = false;
  const listeners = [];
  function listen(target, type, fn, options) {
    target.addEventListener(type, fn, options);
    listeners.push(() => target.removeEventListener(type, fn, options));
  }
  function tick(time) {
    if (disposed) return;
    const rect = canvas.getBoundingClientRect();
    const metrics = viewportMetrics(rect.width, rect.height, host.devicePixelRatio);
    if (canvas.width !== metrics.pixelWidth) canvas.width = metrics.pixelWidth;
    if (canvas.height !== metrics.pixelHeight) canvas.height = metrics.pixelHeight;
    consumer.frame(time, metrics);
    if (!disposed) frame = host.requestAnimationFrame(tick);
  }
  for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel"]) {
    listen(canvas, type, event => {
      if (type === "pointerdown") {
        canvas.focus();
        canvas.setPointerCapture(event.pointerId);
      }
      consumer.pointer({
        type, id: event.pointerId, button: event.button, buttons: event.buttons,
        ...pointerPosition(event.clientX, event.clientY, canvas.getBoundingClientRect()),
      });
    });
  }
  for (const type of ["keydown", "keyup"]) {
    listen(canvas, type, event => {
      const handled = consumer.key({
        type, code: event.code, repeat: event.repeat,
        shift: event.shiftKey, control: event.ctrlKey, alt: event.altKey, meta: event.metaKey,
      });
      if (handled) event.preventDefault();
    });
  }
  listen(host, "blur", () => consumer.blur());
  frame = host.requestAnimationFrame(tick);
  return () => {
    if (disposed) return;
    disposed = true;
    if (frame !== null) host.cancelAnimationFrame(frame);
    for (const remove of listeners) remove();
  };
}
