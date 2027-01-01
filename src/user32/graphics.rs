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
    DRAWN.store(hwnd as usize, SeqCst);
    let layer = cocoa::add_layer(native, client);
    // A window that already has its place may fill the screen now. This can be another thread than that of the window,
    // which may wait for this one, so the window gets no messages.
    if stretch(hwnd) {
        let now = state().windows.get(&hwnd).map(|w| (w.client(), w.frame()));
        if let Some((client, frame)) = now {
            cocoa::place(native, client, frame);
        }
        input::find_cursor();
    }
    layer
}

/// The last window that Direct3D has drawn in.
static DRAWN: AtomicUsize = AtomicUsize::new(0);

/// Games without exclusive full screen open a borderless window in the corner of the screen, as large as the resolution
/// that the player has chosen. Windows would show a small picture there. Here it fills the screen.
/// Returns whether that has changed for the window.
pub(super) fn stretch(hwnd: Hwnd) -> bool {
    if DRAWN.load(SeqCst) != hwnd as usize {
        return false;
    }
    let size = state().windows.get(&hwnd).filter(|w| w.parent == 0 && w.native.is_some()).and_then(|w| {
        // A minimized window comes back to the same place.
        fills(w.rect, w.style, cocoa::screen())
    });
    let size = size.filter(|s| cocoa::screen_sizes().contains(s));
    let has_changed = cocoa::stretch(size);
    if has_changed {
        layout_changed();
        if let Some(w) = state().windows.get_mut(&hwnd) {
            // What macOS has told before was in the old pixels.
            w.reported = None;
        }
    }
    has_changed
}
/// The size of a window that is meant to fill the screen, but is smaller.
fn fills(r: Rect, style: u32, screen: Rect) -> Option<(i32, i32)> {
    let is_plain = style & WS_VISIBLE != 0 && style & (WS_THICKFRAME | WS_CHILD) == 0 && !has_caption(style);
    let is_smaller = r.width() < screen.width() && r.height() < screen.height();
    (is_plain && is_smaller && (r.left, r.top) == (screen.left, screen.top)).then(|| (r.width(), r.height()))
}
#[cfg(test)]
#[test]
fn borderless_windows_fill_the_screen() {
    let screen = Rect::new(0, 0, 2600, 1626);
    let small = Rect::new(0, 0, 1344, 840);
    assert_eq!(fills(small, WS_VISIBLE, screen), Some((1344, 840)));
    assert_eq!(fills(screen, WS_VISIBLE, screen), None);
    assert_eq!(fills(small, 0, screen), None);
    assert_eq!(fills(small, WS_VISIBLE | WS_CAPTION, screen), None);
    assert_eq!(fills(Rect::new(10, 0, 1354, 840), WS_VISIBLE, screen), None);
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
