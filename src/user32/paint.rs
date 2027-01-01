//! Surfaces of windows, update regions, and device contexts for windows.
use super::procedure::send;
use super::*;
use crate::gdi32;
use std::sync::atomic::AtomicBool;

const DCX_WINDOW: u32 = 1;
const DCX_CLIPCHILDREN: u32 = 8;
const DCX_CLIPSIBLINGS: u32 = 0x10;
const DCX_PARENTCLIP: u32 = 0x20;

const WM_PAINT: u32 = 0x0f;
const WM_ERASEBKGND: u32 = 0x14;

api! {
    GetDC GetDCEx GetWindowDC ReleaseDC WindowFromDC BeginPaint EndPaint
    InvalidateRect InvalidateRgn ValidateRect ValidateRgn RedrawWindow UpdateWindow GetUpdateRect GetUpdateRgn
    LockWindowUpdate ScrollWindow ScrollWindowEx PrintWindow UpdateLayeredWindow
    FillRect FrameRect InvertRect DrawTextA DrawTextW DrawTextExA DrawTextExW DrawFocusRect DrawEdge
}

/// The pixels of a top-level window.
pub struct Surface {
    pub bitmap: Arc<Bitmap>,
    native: Native,
    dirty: AtomicBool,
}
impl Surface {
    pub fn mark_dirty(&self) {
        self.dirty.store(true, SeqCst);
    }
    fn present(&self) {
        if self.dirty.swap(false, SeqCst) {
            let b = &self.bitmap;
            cocoa::present(self.native, b.width as usize, b.height as usize, b.bytes());
        }
    }
}

/// Where a window is in the surface.
pub struct Layout {
    pub surface: Arc<Surface>,
    /// The place of the point (0, 0) of the device context.
    pub origin: Point,
    pub visible: Region,
}
/// `flags` are those of GetDCEx.
pub fn layout(hwnd: Hwnd, flags: u32) -> Option<Layout> {
    let state = state();
    let w = state.windows.get(&hwnd)?;
    let root = state.root(hwnd);
    let surface = state.windows[&root].surface.clone()?;
    let root_client = state.client_on_screen(root);
    // From here on all rectangles are relative to the surface.
    let place = |h: Hwnd| state.client_on_screen(h).offset(-root_client.left, -root_client.top);
    let client = place(hwnd);

    let mut visible = Region::from(if flags & DCX_PARENTCLIP != 0 { surface.bitmap.view().rect() } else { client });
    if !state.is_shown(hwnd) {
        visible = Region::default();
    }
    for (h, w) in state.chain(hwnd).filter(|(_, w)| w.parent != 0) {
        visible = visible.intersect_rect(place(w.parent));
        let clips = w.style & WS_CLIPSIBLINGS != 0 || h == hwnd && flags & DCX_CLIPSIBLINGS != 0;
        if clips {
            let in_front = state.windows[&w.parent].children.iter().take_while(|other| **other != h);
            in_front.filter(|h| state.windows[h].is_visible()).for_each(|h| visible.subtract_rect(place(*h)));
        }
    }
    if w.style & WS_CLIPCHILDREN != 0 || flags & DCX_CLIPCHILDREN != 0 {
        let children = w.children.iter().filter(|h| state.windows[h].is_visible());
        children.for_each(|h| visible.subtract_rect(place(*h)));
    }
    let title = if flags & DCX_WINDOW != 0 { w.client().top - w.rect.top } else { 0 };
    Some(Layout { surface, origin: (client.left, client.top - title), visible })
}

/// Where the client area of a window is on the screen.
pub fn origin_on_screen(hwnd: Hwnd) -> Point {
    let state = state();
    if !state.windows.contains_key(&hwnd) {
        return (0, 0);
    }
    let client = state.client_on_screen(hwnd);
    (client.left, client.top)
}

/// Gives a top-level window a surface of the right size.
pub(super) fn fit_surface(hwnd: Hwnd) {
    let mut state = state();
    let Some(w) = state.windows.get_mut(&hwnd) else { return };
    let Some(native) = w.native else { return };
    let client = w.client();
    let (width, height) = (client.width().max(1), client.height().max(1));
    let bitmap = match &w.surface {
        Some(s) if (s.bitmap.width, s.bitmap.height) == (width, height) => return,
        Some(s) => resized(&s.bitmap, width, height),
        None => Bitmap::new(width, height, 32),
    };
    let Some(bitmap) = bitmap else { return };
    w.surface = Some(Arc::new(Surface { bitmap: Arc::new(bitmap), native, dirty: AtomicBool::new(true) }));
    layout_changed();
}
/// Marks what has to be painted after a change of size.
pub(super) fn size_changed(hwnd: Hwnd, old: Rect) {
    let mut state = state();
    let Some(w) = state.windows.get(&hwnd) else { return };
    let (style, client) = (state.class_of(w).style, w.client());
    let whole = style & CS_HREDRAW != 0 && client.width() != old.width()
        || style & CS_VREDRAW != 0 && client.height() != old.height();
    let mut area = Region::from(Rect::new(0, 0, client.width(), client.height()));
    if !whole {
        area.subtract_rect(Rect::new(0, 0, old.width(), old.height()));
    }
    invalidate(&mut state, hwnd, Some(area), true, true);
}

/// Shows what has been drawn. Windows of other threads are included, which does no harm.
pub fn present_all() {
    let surfaces: Vec<_> = state().windows.values().filter_map(|w| w.surface.clone()).collect();
    surfaces.iter().for_each(|s| s.present());
}
/// Shows a finished drawing, unless other parts of the same window still have to be painted.
fn present(hwnd: Hwnd) {
    let surface = {
        let state = state();
        let root = state.root(hwnd);
        let waiting = state.tree(root).iter().any(|h| {
            state.windows.get(h).is_some_and(|w| !w.update.is_empty()) && state.is_shown(*h)
        });
        if waiting { None } else { state.windows.get(&root).and_then(|w| w.surface.clone()) }
    };
    if let Some(surface) = surface {
        surface.present();
    }
}

// --- Update regions ---

/// Adds to the update region of a window, in its client coordinates. None is the whole window.
pub(super) fn invalidate(state: &mut State, hwnd: Hwnd, area: Option<Region>, erase: bool, children: bool) {
    let Some(w) = state.windows.get_mut(&hwnd) else { return };
    if !w.is_visible() {
        return;
    }
    let client = w.client();
    let inside = Rect::new(0, 0, client.width(), client.height());
    let area = area.map_or_else(|| inside.into(), |a| a.intersect_rect(inside));
    if area.is_empty() {
        return;
    }
    w.update.add(&area);
    w.erase |= erase;
    let thread = w.thread;
    let list = if children { w.children.clone() } else { Vec::new() };
    messages::wake(state, thread);
    for child in list {
        let Some(r) = state.windows.get(&child).map(|w| w.rect) else { continue };
        invalidate(state, child, Some(area.offset(-r.left, -r.top)), erase, true);
    }
}
fn validate(state: &mut State, hwnd: Hwnd, area: Option<&Region>, children: bool) {
    let Some(w) = state.windows.get_mut(&hwnd) else { return };
    match area {
        Some(area) => w.update.subtract(area),
        None => w.update = Region::default(),
    }
    if w.update.is_empty() {
        w.erase = false;
    }
    if children {
        for child in w.children.clone() {
            let Some(r) = state.windows.get(&child).map(|w| w.rect) else { continue };
            validate(state, child, area.map(|a| a.offset(-r.left, -r.top)).as_ref(), true);
        }
    }
}
/// The next window of a thread that has to be painted. Outer windows come first.
pub(super) fn next_to_paint(state: &State, thread: u32, wanted: impl Fn(Hwnd) -> bool) -> Option<Hwnd> {
    let needs_paint = |h: &Hwnd| {
        state.windows.get(h).is_some_and(|w| w.thread == thread && !w.update.is_empty()) && wanted(*h) && state.is_shown(*h)
    };
    // Most of the time there is nothing to paint.
    if state.windows.values().all(|w| w.update.is_empty()) {
        return None;
    }
    state.order.iter().find_map(|root| state.tree(*root).into_iter().find(needs_paint))
}
fn paint_now(hwnd: Hwnd, children: bool) {
    let list = {
        let state = state();
        if children { state.tree(hwnd) } else { vec![hwnd] }
    };
    for h in list {
        let due = {
            let state = state();
            state.windows.get(&h).is_some_and(|w| !w.update.is_empty()) && state.is_shown(h)
        };
        if due {
            send(h, WM_PAINT, 0, 0, true);
        }
    }
}

/// Without a window, all windows are meant.
fn targets(hwnd: Hwnd) -> Vec<Hwnd> {
    if hwnd == 0 { state().order.clone() } else { vec![hwnd] }
}
fn invalidate_from_program(hwnd: Hwnd, area: Option<Region>, erase: bool) -> Bool {
    let targets = targets(hwnd);
    let mut state = state();
    if hwnd != 0 && state.get(hwnd).is_none() {
        return 0;
    }
    for h in targets {
        let children = state.windows.get(&h).is_some_and(|w| w.style & WS_CLIPCHILDREN == 0);
        invalidate(&mut state, h, area.clone(), erase, children);
    }
    1
}
unsafe extern "win64" fn InvalidateRect(hwnd: Hwnd, r: *const Rect, erase: Bool) -> Bool {
    invalidate_from_program(hwnd, r.as_ref().map(|r| (*r).into()), erase != 0)
}
unsafe extern "win64" fn InvalidateRgn(hwnd: Hwnd, region: Handle, erase: Bool) -> Bool {
    invalidate_from_program(hwnd, gdi32::region_from(region), erase != 0)
}
unsafe extern "win64" fn ValidateRect(hwnd: Hwnd, r: *const Rect) -> Bool {
    let mut state = state();
    let area = r.as_ref().map(|r| Region::from(*r));
    if state.get(hwnd).is_none() {
        return 0;
    }
    validate(&mut state, hwnd, area.as_ref(), false);
    1
}
unsafe extern "win64" fn ValidateRgn(hwnd: Hwnd, region: Handle) -> Bool {
    validate(&mut state(), hwnd, gdi32::region_from(region).as_ref(), false);
    1
}
unsafe extern "win64" fn RedrawWindow(hwnd: Hwnd, r: *const Rect, region: Handle, flags: u32) -> Bool {
    const RDW_INVALIDATE: u32 = 1;
    const RDW_ERASE: u32 = 4;
    const RDW_VALIDATE: u32 = 8;
    const RDW_NOCHILDREN: u32 = 0x40;
    const RDW_ALLCHILDREN: u32 = 0x80;
    const RDW_UPDATENOW: u32 = 0x100;
    let area = gdi32::region_from(region).or(r.as_ref().map(|r| (*r).into()));
    for h in targets(hwnd) {
        {
            let mut state = state();
            let clips = state.windows.get(&h).is_some_and(|w| w.style & WS_CLIPCHILDREN != 0);
            let children = flags & RDW_NOCHILDREN == 0 && (flags & RDW_ALLCHILDREN != 0 || !clips);
            if flags & RDW_INVALIDATE != 0 {
                invalidate(&mut state, h, area.clone(), flags & RDW_ERASE != 0, children);
            } else if flags & RDW_VALIDATE != 0 {
                validate(&mut state, h, area.as_ref(), children);
            }
        }
        if flags & RDW_UPDATENOW != 0 {
            paint_now(h, flags & RDW_NOCHILDREN == 0);
        }
    }
    1
}
unsafe extern "win64" fn UpdateWindow(hwnd: Hwnd) -> Bool {
    paint_now(hwnd, true);
    1
}
unsafe extern "win64" fn GetUpdateRect(hwnd: Hwnd, out: *mut Rect, _erase: Bool) -> Bool {
    let bounds = state().get(hwnd).map_or(Rect::default(), |w| w.update.bounds());
    if !out.is_null() {
        *out = bounds;
    }
    !bounds.is_empty() as Bool
}
unsafe extern "win64" fn GetUpdateRgn(hwnd: Hwnd, region: Handle, _erase: Bool) -> i32 {
    let area = state().get(hwnd).map_or(Region::default(), |w| w.update.clone());
    gdi32::set_region(region, area)
}
unsafe extern "win64" fn LockWindowUpdate(_hwnd: Hwnd) -> Bool {
    1
}

// --- Device contexts ---

unsafe extern "win64" fn GetDCEx(hwnd: Hwnd, region: Handle, flags: u32) -> Handle {
    const DCX_EXCLUDERGN: u32 = 0x40;
    const DCX_INTERSECTRGN: u32 = 0x80;
    if hwnd == 0 || hwnd == DESKTOP {
        return gdi32::screen_dc();
    }
    if state().get(hwnd).is_none() {
        return 0;
    }
    let area = match gdi32::region_from(region) {
        Some(r) if flags & DCX_INTERSECTRGN != 0 => Some(r),
        Some(r) if flags & DCX_EXCLUDERGN != 0 => {
            let mut rest = Region::from(cocoa::screen());
            rest.subtract(&r);
            Some(rest)
        }
        _ => None,
    };
    gdi32::window_dc(hwnd, flags, area)
}
unsafe extern "win64" fn GetDC(hwnd: Hwnd) -> Handle {
    GetDCEx(hwnd, 0, 0)
}
unsafe extern "win64" fn GetWindowDC(hwnd: Hwnd) -> Handle {
    GetDCEx(hwnd, 0, DCX_WINDOW)
}
unsafe extern "win64" fn ReleaseDC(_hwnd: Hwnd, dc: Handle) -> i32 {
    let window = gdi32::window_of(dc);
    if let Some(hwnd) = window {
        present(hwnd);
        // Contexts that belong to a class or a window for good are given out again by GetDC,
        // which makes a new one here. The old one stays, since programs may go on using it.
        const CS_OWNDC: u32 = 0x20;
        const CS_CLASSDC: u32 = 0x40;
        let state = state();
        let style = state.windows.get(&hwnd).map_or(0, |w| state.class_of(w).style);
        if style & (CS_OWNDC | CS_CLASSDC) != 0 {
            return 1;
        }
    }
    gdi32::delete_dc(dc) as i32
}
unsafe extern "win64" fn WindowFromDC(dc: Handle) -> Hwnd {
    // ANGLE only takes a context that belongs to a window, and programs give it that of the screen.
    gdi32::window_of(dc).unwrap_or(if gdi32::is_screen(dc) { DESKTOP } else { 0 })
}

#[repr(C)]
struct PaintStruct {
    dc: Handle,
    erase: Bool,
    area: Rect,
    reserved: [u32; 10],
}
narrow::shape!(PaintStruct { dc: Handle, erase: Bool, area: Rect, reserved: [u32; 10] });
unsafe extern "win64" fn BeginPaint(hwnd: Hwnd, out: *mut PaintStruct) -> Handle {
    let (area, erase) = {
        let mut state = state();
        let Some(w) = state.get_mut(hwnd) else { return 0 };
        (std::mem::take(&mut w.update), std::mem::take(&mut w.erase))
    };
    let bounds = area.bounds();
    let dc = gdi32::window_dc(hwnd, 0, Some(area));
    let erased = erase && send(hwnd, WM_ERASEBKGND, dc, 0, true) != 0;
    *out = PaintStruct { dc, erase: (erase && !erased) as Bool, area: bounds, reserved: [0; 10] };
    dc
}
unsafe extern "win64" fn EndPaint(hwnd: Hwnd, p: *const PaintStruct) -> Bool {
    gdi32::delete_dc((*p).dc);
    present(hwnd);
    1
}
pub(super) unsafe fn begin_paint(hwnd: Hwnd, out: *mut u8) -> Handle {
    BeginPaint(hwnd, out as *mut PaintStruct)
}
pub(super) unsafe fn end_paint(hwnd: Hwnd, p: *const u8) -> Bool {
    EndPaint(hwnd, p as *const PaintStruct)
}
/// What DefWindowProc does for WM_PAINT.
pub(super) fn paint_nothing(hwnd: Hwnd) {
    let mut p = PaintStruct { dc: 0, erase: 0, area: Rect::default(), reserved: [0; 10] };
    unsafe {
        if BeginPaint(hwnd, &mut p) != 0 {
            EndPaint(hwnd, &p);
        }
    }
}
/// What DefWindowProc does for WM_ERASEBKGND. Returns whether there was something to do.
pub(super) fn erase(hwnd: Hwnd, dc: Handle) -> bool {
    let (brush, client) = {
        let state = state();
        let Some(w) = state.windows.get(&hwnd) else { return false };
        (state.class_of(w).brush, w.client())
    };
    brush != 0 && gdi32::fill_rect(dc, Rect::new(0, 0, client.width(), client.height()), brush) != 0
}
/// Draws the window into another device context.
unsafe extern "win64" fn PrintWindow(hwnd: Hwnd, dc: Handle, _flags: u32) -> Bool {
    const WM_PRINTCLIENT: u32 = 0x318;
    const PRF_CLIENT_ERASE_CHILDREN: isize = 4 | 8 | 16;
    send(hwnd, WM_PRINTCLIENT, dc, PRF_CLIENT_ERASE_CHILDREN, true);
    1
}

/// Moves a window and gives it a new picture. Transparent parts of that are not seen through.
unsafe extern "win64" fn UpdateLayeredWindow(
    hwnd: Hwnd, _screen: Handle, place: *const Point, size: *const Point, from: Handle, start: *const Point, _key: u32,
    _blend: *const u32, _flags: u32,
) -> Bool {
    const KEEP: u32 = SWP_NOZORDER | SWP_NOACTIVATE;
    if state().get(hwnd).is_none() {
        return 0;
    }
    let (x, y) = place.as_ref().copied().unwrap_or_default();
    let (width, height) = size.as_ref().copied().unwrap_or_default();
    let flags = if place.is_null() { SWP_NOMOVE } else { 0 } | if size.is_null() { SWP_NOSIZE } else { 0 };
    if flags != SWP_NOMOVE | SWP_NOSIZE {
        SetWindowPos(hwnd, 0, x, y, width, height, KEEP | flags);
    }
    if from == 0 {
        return 1; // only the opacity or the place changes
    }
    let (left, top) = start.as_ref().copied().unwrap_or_default();
    let (width, height) = state().get(hwnd).map_or((0, 0), |w| (w.client().width(), w.client().height()));
    let dc = gdi32::window_dc(hwnd, 0, None);
    let is_done = gdi32::copy_picture(dc, width, height, from, left, top);
    gdi32::delete_dc(dc);
    present(hwnd);
    is_done as Bool
}

/// Everything is painted again, instead of moving what is there.
unsafe extern "win64" fn ScrollWindowEx(
    hwnd: Hwnd, x: i32, y: i32, _scroll: *const Rect, clip: *const Rect, region: Handle, update: *mut Rect, flags: u32,
) -> i32 {
    const SW_SCROLLCHILDREN: u32 = 1;
    let area: Option<Region> = clip.as_ref().map(|r| (*r).into());
    let mut state = state();
    if flags & SW_SCROLLCHILDREN != 0 {
        for child in state.get(hwnd).map_or(Vec::new(), |w| w.children.clone()) {
            if let Some(w) = state.windows.get_mut(&child) {
                w.rect = w.rect.offset(x, y);
            }
        }
        layout_changed();
    }
    invalidate(&mut state, hwnd, area.clone(), true, true);
    let client = state.client_on_screen(hwnd);
    let area = area.unwrap_or(Rect::new(0, 0, client.width(), client.height()).into());
    if !update.is_null() {
        *update = area.bounds();
    }
    gdi32::set_region(region, area);
    2 // SIMPLEREGION
}
unsafe extern "win64" fn ScrollWindow(hwnd: Hwnd, x: i32, y: i32, scroll: *const Rect, clip: *const Rect) -> Bool {
    const SW_SCROLLCHILDREN: u32 = 1;
    ScrollWindowEx(hwnd, x, y, scroll, clip, 0, std::ptr::null_mut(), SW_SCROLLCHILDREN) as Bool
}

// --- Drawing helpers ---

unsafe extern "win64" fn FillRect(dc: Handle, r: *const Rect, brush: Handle) -> i32 {
    gdi32::fill_rect(dc, *r, brush)
}
/// The four edges of a rectangle.
fn edges(r: Rect, width: i32) -> [Rect; 4] {
    [
        Rect::new(r.left, r.top, r.right, r.top + width),
        Rect::new(r.left, r.bottom - width, r.right, r.bottom),
        Rect::new(r.left, r.top + width, r.left + width, r.bottom - width),
        Rect::new(r.right - width, r.top + width, r.right, r.bottom - width),
    ]
}
unsafe extern "win64" fn FrameRect(dc: Handle, r: *const Rect, brush: Handle) -> i32 {
    edges(*r, 1).into_iter().all(|e| gdi32::fill_rect(dc, e, brush) != 0) as i32
}
unsafe extern "win64" fn InvertRect(dc: Handle, r: *const Rect) -> Bool {
    gdi32::invert_rect(dc, *r)
}
unsafe extern "win64" fn DrawFocusRect(dc: Handle, r: *const Rect) -> Bool {
    // Drawing it twice removes it.
    edges(*r, 1).into_iter().all(|e| gdi32::invert_rect(dc, e) != 0) as Bool
}
unsafe extern "win64" fn DrawEdge(dc: Handle, r: *mut Rect, edge: u32, flags: u32) -> Bool {
    const COLOR_SHADOW: i32 = 16;
    const COLOR_LIGHT: i32 = 20;
    const COLOR_FACE: i32 = 15;
    const SUNKEN: u32 = 2 | 8;
    const BF_ADJUST: u32 = 0x2000;
    const BF_MIDDLE: u32 = 0x800;
    let (first, second) = if edge & SUNKEN != 0 { (COLOR_SHADOW, COLOR_LIGHT) } else { (COLOR_LIGHT, COLOR_SHADOW) };
    let color = |i: i32| gdi32::system_color_brush(i);
    let all = edges(*r, 1);
    // BF_LEFT, BF_TOP, BF_RIGHT, BF_BOTTOM
    for (flag, index, c) in [(1, 2, first), (2, 0, first), (4, 3, second), (8, 1, second)] {
        if flags & flag != 0 {
            gdi32::fill_rect(dc, all[index], color(c));
        }
    }
    let inner = Rect::new((*r).left + 1, (*r).top + 1, (*r).right - 1, (*r).bottom - 1);
    if flags & BF_MIDDLE != 0 {
        gdi32::fill_rect(dc, inner, color(COLOR_FACE));
    }
    if flags & BF_ADJUST != 0 {
        *r = inner;
    }
    1
}

const DT_CENTER: u32 = 1;
const DT_RIGHT: u32 = 2;
const DT_VCENTER: u32 = 4;
const DT_BOTTOM: u32 = 8;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_EXPANDTABS: u32 = 0x40;
const DT_NOCLIP: u32 = 0x100;
const DT_CALCRECT: u32 = 0x400;
const DT_NOPREFIX: u32 = 0x800;
const DT_ELLIPSIS: u32 = 0x8000 | 0x4_0000;

/// Breaks text into lines, at line ends and where a word does not fit any more.
fn lines(text: &[u16], flags: u32, room: i32, width: impl Fn(&[u16]) -> i32) -> Vec<Vec<u16>> {
    const CR: u16 = 13;
    const LF: u16 = 10;
    const SPACE: u16 = 32;
    if flags & DT_SINGLELINE != 0 {
        return vec![text.iter().map(|u| if matches!(*u, CR | LF) { SPACE } else { *u }).collect()];
    }
    let mut result = Vec::new();
    for line in text.split(|u| *u == LF) {
        let line = line.strip_suffix(&[CR]).unwrap_or(line);
        if flags & DT_WORDBREAK == 0 || width(line) <= room {
            result.push(line.to_vec());
            continue;
        }
        let mut current: Vec<u16> = Vec::new();
        for word in line.split_inclusive(|u| *u == SPACE) {
            let longer = [&current[..], word].concat();
            let without_space = longer.strip_suffix(&[SPACE]).unwrap_or(&longer);
            if !current.is_empty() && width(without_space) > room {
                result.push(std::mem::replace(&mut current, word.to_vec()));
            } else {
                current = longer;
            }
        }
        result.push(current);
    }
    result
}
/// Removes the `&` before a letter that would be underlined. `&&` stands for one of them.
fn without_prefixes(text: &[u16]) -> Vec<u16> {
    const AMPERSAND: u16 = 38;
    let mut result = Vec::with_capacity(text.len());
    let mut rest = text.iter();
    while let Some(&u) = rest.next() {
        if u != AMPERSAND {
            result.push(u);
        } else if let Some(&next) = rest.next() {
            result.push(next);
        }
    }
    result
}
fn draw_text(dc: Handle, text: Vec<u16>, r: &mut Rect, flags: u32) -> i32 {
    const TAB: u16 = 9;
    const ELLIPSIS: u16 = 0x2026;
    let width = |t: &[u16]| gdi32::text_size(dc, t).map_or(0, |s| s.0);
    let Some((_, line_height)) = gdi32::text_size(dc, &[]) else { return 0 };
    let mut text = if flags & DT_NOPREFIX != 0 { text } else { without_prefixes(&text) };
    if flags & DT_EXPANDTABS != 0 {
        text = text.iter().flat_map(|u| if *u == TAB { vec![32; 8] } else { vec![*u] }).collect();
    }
    let mut list = lines(&text, flags, r.width(), width);
    let height = line_height * list.len() as i32;
    if flags & DT_CALCRECT != 0 {
        r.right = r.left + list.iter().map(|l| width(l)).max().unwrap_or(0);
        r.bottom = r.top + height;
        return height;
    }
    let mut y = match flags {
        f if f & DT_SINGLELINE != 0 && f & DT_VCENTER != 0 => r.top + (r.height() - height) / 2,
        f if f & DT_SINGLELINE != 0 && f & DT_BOTTOM != 0 => r.bottom - height,
        _ => r.top,
    };
    const ETO_CLIPPED: u32 = 4;
    let options = if flags & DT_NOCLIP != 0 { 0 } else { ETO_CLIPPED };
    for line in &mut list {
        if flags & DT_ELLIPSIS != 0 && width(line) > r.width() {
            while !line.is_empty() && width(&[&line[..], &[ELLIPSIS]].concat()) > r.width() {
                line.pop();
            }
            line.push(ELLIPSIS);
        }
        let x = match flags & (DT_CENTER | DT_RIGHT) {
            0 => r.left,
            DT_CENTER => r.left + (r.width() - width(line)) / 2,
            _ => r.right - width(line),
        };
        gdi32::text_out(dc, x, y, options, Some(*r), line, None);
        y += line_height;
    }
    height
}
pub(super) unsafe fn frame_rect(dc: Handle, r: Rect, brush: Handle) -> i32 {
    FrameRect(dc, &r, brush)
}
pub(super) unsafe fn draw_edge(dc: Handle, r: &mut Rect, edge: u32, flags: u32) -> Bool {
    DrawEdge(dc, r, edge, flags)
}
pub(super) fn draw_text_w(dc: Handle, text: &[u16], r: &mut Rect, flags: u32) -> i32 {
    draw_text(dc, text.to_vec(), r, flags)
}
unsafe extern "win64" fn DrawTextA(dc: Handle, text: *const u8, len: i32, r: *mut Rect, flags: u32) -> i32 {
    let text = if len < 0 { str_a(text as *const i8).encode_utf16().collect() } else { gdi32::text_a(text, len) };
    draw_text(dc, text, &mut *r, flags)
}
unsafe extern "win64" fn DrawTextW(dc: Handle, text: *const u16, len: i32, r: *mut Rect, flags: u32) -> i32 {
    let text = if len < 0 { str_w(text).encode_utf16().collect() } else { gdi32::text_w(text, len) };
    draw_text(dc, text, &mut *r, flags)
}
unsafe extern "win64" fn DrawTextExA(
    dc: Handle, text: *const u8, len: i32, r: *mut Rect, flags: u32, _parameters: usize,
) -> i32 {
    DrawTextA(dc, text, len, r, flags)
}
unsafe extern "win64" fn DrawTextExW(
    dc: Handle, text: *const u16, len: i32, r: *mut Rect, flags: u32, _parameters: usize,
) -> i32 {
    DrawTextW(dc, text, len, r, flags)
}
