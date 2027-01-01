//! What Direct3D needs from windows: a layer over the client area, and full screen.
use super::*;
use gunnlod::metal::Obj;

pub use super::system::MONITOR;

/// The macOS window that a window is in, and its client area inside of that.
fn place(hwnd: Hwnd) -> Option<(Native, Rect)> {
    let state = state();
    let root = state.root(hwnd);
    let native = state.windows.get(&root)?.native?;
    let (client, outer) = (state.client_on_screen(hwnd), state.client_on_screen(root));
    Some((native, client.offset(-outer.left, -outer.top)))
}

pub fn add_layer(hwnd: Hwnd) -> Option<Obj> {
    let (native, client) = place(hwnd)?;
    cocoa::add_layer(native, client)
}
/// Moves the layer after its window. `seen` is for remembering the last layout.
pub fn place_layer(hwnd: Hwnd, layer: &Obj, seen: &AtomicUsize) {
    let version = layout_version();
    if seen.swap(version, SeqCst) != version {
        if let Some((_, client)) = place(hwnd) {
            cocoa::place_layer(layer, client);
        }
    }
}

pub fn client_size(hwnd: Hwnd) -> (u32, u32) {
    let client = state().windows.get(&hwnd).map_or(Rect::default(), Window::client);
    ((client.right - client.left).max(0) as u32, (client.bottom - client.top).max(0) as u32)
}
/// Where the client area begins on the screen.
pub fn client_origin(hwnd: Hwnd) -> (i32, i32) {
    let client = state().client_on_screen(hwnd);
    (client.left, client.top)
}
pub fn resize(hwnd: Hwnd, width: u32, height: u32) {
    let Some(rect) = state().windows.get(&hwnd).map(|w| {
        let (client, r) = (w.client(), w.rect);
        let frame = (r.right - r.left - (client.right - client.left), r.bottom - r.top - (client.bottom - client.top));
        Rect::new(r.left, r.top, r.left + width as i32 + frame.0, r.top + height as i32 + frame.1)
    }) else {
        return;
    };
    set_position(hwnd, 0, rect, SWP_NOZORDER | SWP_NOACTIVATE, false);
}

pub fn set_fullscreen(hwnd: Hwnd, on: bool) {
    /// The style and the place of windows before they went to full screen.
    static BEFORE: Mutex<Option<HashMap<Hwnd, (u32, Rect)>>> = Mutex::new(None);
    let Some((style, rect)) = state().windows.get(&hwnd).map(|w| (w.style, w.rect)) else { return };
    let (style, rect) = if on {
        BEFORE.lock().unwrap().get_or_insert_default().insert(hwnd, (style, rect));
        (style & !(WS_CAPTION | WS_THICKFRAME), cocoa::screen())
    } else {
        let before = BEFORE.lock().unwrap().get_or_insert_default().remove(&hwnd);
        let Some((old, rect)) = before else { return };
        const FRAME: u32 = WS_CAPTION | WS_THICKFRAME;
        (style & !FRAME | old & FRAME, rect)
    };
    if let Some(w) = state().windows.get_mut(&hwnd) {
        w.style = style;
    }
    set_position(hwnd, 0, rect, SWP_FRAMECHANGED, false);
}
