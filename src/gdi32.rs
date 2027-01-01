//! Drawing (gdi32.dll and msimg32.dll), all in software into 32-bit surfaces.
//!
//! Not supported: palettes of the screen, metafiles, printing, paths, rotated text.
#![allow(non_snake_case)]
pub mod bitmap;
pub mod region;
mod text;

use crate::kernel32::{fail, str_a, str_w, Bool};
use crate::modules::{api, Handle};
use crate::user32::{self, Hwnd};
use bitmap::{combine, stride_of, Bitmap, Copy, View};
use region::{Rect, Region};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex};
use text::{mix, Description, Font};

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;

// There is no kernel driver that could be asked.
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
unsafe extern "win64" fn D3DKMTOpenAdapterFromLuid(_data: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}
unsafe extern "win64" fn D3DKMTQueryAdapterInfo(_data: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}
unsafe extern "win64" fn D3DKMTCloseAdapter(_data: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}
unsafe extern "win64" fn D3DKMTEnumAdapters2(_data: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}

api! {
    D3DKMTOpenAdapterFromLuid D3DKMTQueryAdapterInfo D3DKMTCloseAdapter D3DKMTEnumAdapters2
    GetDeviceGammaRamp SetDeviceGammaRamp GetICMProfileA GetICMProfileW
    CreateCompatibleDC CreateDCA CreateDCW DeleteDC SaveDC RestoreDC GetDeviceCaps GdiFlush GdiSetBatchLimit GetObjectType
    CreateCompatibleBitmap CreateBitmap CreateDIBSection CreateDIBitmap GetDIBits SetDIBits SetDIBColorTable
    GetBitmapBits GetDIBColorTable
    SetDIBitsToDevice StretchDIBits BitBlt StretchBlt PatBlt AlphaBlend GdiAlphaBlend TransparentBlt GdiTransparentBlt
    SelectObject DeleteObject GetObjectA GetObjectW GetStockObject GetCurrentObject
    CreateSolidBrush CreateBrushIndirect CreateHatchBrush CreatePatternBrush CreatePen CreatePenIndirect ExtCreatePen
    CreateFontA CreateFontW CreateFontIndirectA CreateFontIndirectW
    EnumFontFamiliesA EnumFontFamiliesW EnumFontFamiliesExA EnumFontFamiliesExW
    TextOutA TextOutW ExtTextOutA ExtTextOutW GetTextMetricsA GetTextMetricsW GetOutlineTextMetricsA GetOutlineTextMetricsW GetTextFaceA GetTextFaceW
    GetTextExtentPoint32A GetTextExtentPoint32W GetTextExtentPointA GetTextExtentPointW GetTextExtentExPointW
    GetCharABCWidthsA GetCharABCWidthsW GetCharABCWidthsI GetGlyphOutlineA GetGlyphOutlineW
    GetCharWidth32A GetCharWidth32W GetCharWidthA GetCharWidthW
    SetTextColor GetTextColor SetBkColor GetBkColor SetBkMode GetBkMode SetTextAlign GetTextAlign
    SetTextCharacterExtra SetDCBrushColor SetDCPenColor
    MoveToEx LineTo Polyline PolyPolyline Polygon Rectangle Ellipse RoundRect SetPixel SetPixelV GetPixel GetCurrentPositionEx
    SetROP2 GetROP2 SetPolyFillMode SetStretchBltMode GetStretchBltMode
    SetBrushOrgEx GetBrushOrgEx GetDCOrgEx MaskBlt CreateICA SetGraphicsMode
    SetMapMode GetMapMode SetViewportOrgEx GetViewportOrgEx SetWindowOrgEx GetWindowOrgEx OffsetViewportOrgEx
    SetViewportExtEx SetWindowExtEx DPtoLP LPtoDP
    CreateRectRgn CreateRoundRectRgn CreateRectRgnIndirect SetRectRgn CombineRgn OffsetRgn EqualRgn GetRgnBox PtInRegion FillRgn
    SelectClipRgn ExtSelectClipRgn IntersectClipRect ExcludeClipRect GetClipBox GetClipRgn PtVisible RectVisible
    AddFontMemResourceEx RemoveFontMemResourceEx AddFontResourceA AddFontResourceW AddFontResourceExA AddFontResourceExW
    RemoveFontResourceA RemoveFontResourceW RemoveFontResourceExA RemoveFontResourceExW
    GdiEntry13 GetRandomRgn GetRegionData RectInRegion SetLayout GetLayout GetTextCharset GetTextCharsetInfo CreateICW
    CreatePalette SelectPalette RealizePalette GetSystemPaletteEntries
    ChoosePixelFormat SetPixelFormat GetPixelFormat DescribePixelFormat SwapBuffers
}

// --- Objects ---

#[derive(Clone)]
enum Brush {
    Null,
    Solid(u32),
    Pattern(Arc<Bitmap>),
    /// The colour set by SetDCBrushColor.
    Dc,
}
#[derive(Clone, std::marker::Copy)]
struct Pen {
    /// None draws nothing.
    color: Option<u32>,
    width: i32,
    style: u32,
    is_dc: bool,
}
#[derive(Clone)]
enum Object {
    Dc(Arc<Mutex<Dc>>),
    Bitmap(Arc<Bitmap>),
    Brush(Brush),
    Pen(Pen),
    Font(Arc<Font>),
    Region(Region),
}

static OBJECTS: LazyLock<Mutex<(HashMap<Handle, Object>, Handle)>> =
    LazyLock::new(|| Mutex::new((HashMap::new(), FIRST_HANDLE)));
const STOCK: Handle = 0x0180_0000;
const SYSTEM_COLOR_BRUSHES: Handle = 0x0181_0000;
const FIRST_HANDLE: Handle = 0x0200_0000;

const BLACK_PEN: Handle = STOCK + 7;
const SYSTEM_FONT: Handle = STOCK + 13;
/// The bitmap that a new memory device context has.
const EMPTY_BITMAP: Handle = STOCK + 20;

fn stock(index: usize) -> Option<Object> {
    static FONTS: LazyLock<[Arc<Font>; 3]> = LazyLock::new(|| {
        [(-13, "Courier New"), (16, "Tahoma"), (-11, "Tahoma")].map(|(h, f)| Arc::new(Font::new(Description::new(h, f))))
    });
    static EMPTY: LazyLock<Arc<Bitmap>> = LazyLock::new(|| Arc::new(Bitmap::new(1, 1, 1).expect("no memory")));
    let brush = |gray: u32| Some(Object::Brush(Brush::Solid(gray * 0x10101)));
    let pen = |color| Some(Object::Pen(Pen { color, width: 1, style: 0, is_dc: false }));
    match index {
        0 => brush(0xff),
        1 => brush(0xc0),
        2 => brush(0x80),
        3 => brush(0x40),
        4 => brush(0),
        5 => Some(Object::Brush(Brush::Null)),
        6 => pen(Some(0xffffff)),
        7 => pen(Some(0)),
        8 => pen(None),
        10 | 11 | 16 => Some(Object::Font(FONTS[0].clone())),
        12 | 17 => Some(Object::Font(FONTS[2].clone())),
        13 | 14 => Some(Object::Font(FONTS[1].clone())),
        18 => Some(Object::Brush(Brush::Dc)),
        19 => Some(Object::Pen(Pen { color: Some(0), width: 1, style: 0, is_dc: true })),
        20 => Some(Object::Bitmap(EMPTY.clone())),
        _ => None,
    }
}
fn add(object: Object) -> Handle {
    let mut objects = OBJECTS.lock().unwrap();
    let handle = objects.1;
    objects.1 += 4;
    objects.0.insert(handle, object);
    handle
}
fn object(handle: Handle) -> Option<Object> {
    match handle {
        STOCK..=EMPTY_BITMAP => stock(handle - STOCK),
        SYSTEM_COLOR_BRUSHES..FIRST_HANDLE => {
            Some(Object::Brush(Brush::Solid(system_color((handle - SYSTEM_COLOR_BRUSHES) as i32))))
        }
        _ => OBJECTS.lock().unwrap().0.get(&handle).cloned(),
    }
}
fn bitmap(handle: Handle) -> Option<Arc<Bitmap>> {
    match object(handle) {
        Some(Object::Bitmap(b)) => Some(b),
        _ => None,
    }
}
fn region_of(handle: Handle) -> Option<Region> {
    match object(handle) {
        Some(Object::Region(r)) => Some(r),
        _ => None,
    }
}
fn brush_of(handle: Handle) -> Option<Brush> {
    match object(handle) {
        Some(Object::Brush(b)) => Some(b),
        _ => None,
    }
}

/// COLORREF is 0x00BBGGRR. The same function converts back.
pub fn swap_color(c: u32) -> u32 {
    (c & 0xff) << 16 | c & 0xff00 | c >> 16 & 0xff
}

/// The colours of the system, as 0xRRGGBB.
pub fn system_color(index: i32) -> u32 {
    match index {
        0 => 0xc8c8c8,                                      // scroll bar
        1 | 6 | 7 | 8 | 9 | 18 | 23 | 21 => 0x000000,       // texts and frames
        2 => 0x99b4d1,                                      // active caption
        3 => 0xbfcddb,                                      // inactive caption
        5 | 14 | 20 => 0xffffff,                            // window, selected text, highlight
        10 => 0xb4b4b4,
        11 => 0xf4f7fc,
        12 => 0xababab,
        13 | 29 => 0x0078d7,                                // selection
        16 => 0xa0a0a0,                                     // shadow
        17 => 0x6d6d6d,                                     // gray text
        19 => 0x434e54,
        22 => 0xe3e3e3,
        24 => 0xffffe1,                                     // tooltip
        26 => 0x0066cc,
        _ => 0xf0f0f0,                                      // buttons, menus
    }
}
pub fn system_color_brush(index: i32) -> Handle {
    SYSTEM_COLOR_BRUSHES + (index & 0xff) as usize
}

// --- Device contexts ---

#[derive(Clone)]
struct State {
    pen: (Handle, Pen),
    brush: (Handle, Brush),
    font: (Handle, Arc<Font>),
    dc_brush: u32,
    dc_pen: u32,
    text: u32,
    background: u32,
    opaque: bool,
    align: u32,
    extra: i32,
    rop2: i32,
    fill_mode: i32,
    stretch_mode: i32,
    position: (i32, i32),
    map_mode: i32,
    window_origin: (i32, i32),
    window_extent: (i32, i32),
    viewport_origin: (i32, i32),
    viewport_extent: (i32, i32),
    brush_origin: (i32, i32),
    /// Chosen by the program, relative to the device context.
    clip: Option<Region>,
}

enum Target {
    /// Only for measuring.
    Screen,
    Memory(Handle, Arc<Bitmap>),
    Window(WindowTarget),
}
struct WindowTarget {
    hwnd: Hwnd,
    flags: u32,
    /// The area to repaint, between BeginPaint and EndPaint.
    paint: Option<Region>,
    /// What `user32` says about the window, valid as long as the version is the same.
    layout: Option<(usize, user32::Layout)>,
}

struct Dc {
    target: Target,
    state: State,
    saved: Vec<State>,
}

/// Everything needed to draw. All coordinates in it are those of the surface.
struct Canvas {
    view: View,
    clip: Region,
    /// A scale as (numerator, denominator), then an offset.
    x: (i32, i32, i32, i32),
    y: (i32, i32, i32, i32),
    monochrome: bool,
}

impl Dc {
    fn new(target: Target) -> Dc {
        let Some(Object::Font(font)) = stock(SYSTEM_FONT - STOCK) else { unreachable!() };
        let Some(Object::Pen(pen)) = stock(BLACK_PEN - STOCK) else { unreachable!() };
        let state = State {
            pen: (BLACK_PEN, pen),
            brush: (STOCK, Brush::Solid(0xffffff)),
            font: (SYSTEM_FONT, font),
            dc_brush: 0xffffff,
            dc_pen: 0,
            text: 0,
            background: 0xffffff,
            opaque: true,
            align: 0,
            extra: 0,
            rop2: 13,
            fill_mode: 1,
            stretch_mode: 1,
            position: (0, 0),
            map_mode: 1,
            window_origin: (0, 0),
            window_extent: (1, 1),
            viewport_origin: (0, 0),
            viewport_extent: (1, 1),
            brush_origin: (0, 0),
            clip: None,
        };
        Dc { target, state, saved: Vec::new() }
    }
    /// The offset of the device context in its surface, the visible area there, and the pixels.
    fn surface(&mut self, draw: bool) -> Option<((i32, i32), Region, Arc<Bitmap>)> {
        match &mut self.target {
            Target::Screen => None,
            Target::Memory(_, b) => Some(((0, 0), Rect::new(0, 0, b.width, b.height).into(), b.clone())),
            Target::Window(w) => {
                let version = user32::layout_version();
                if w.layout.as_ref().is_none_or(|(v, _)| *v != version) {
                    w.layout = user32::layout(w.hwnd, w.flags).map(|l| (version, l));
                }
                let (_, layout) = w.layout.as_ref()?;
                let mut visible = layout.visible.clone();
                if let Some(paint) = &w.paint {
                    visible = visible.intersect(&paint.offset(layout.origin.0, layout.origin.1));
                }
                if draw {
                    layout.surface.mark_dirty();
                }
                Some((layout.origin, visible, layout.surface.bitmap.clone()))
            }
        }
    }
    fn canvas(&mut self, draw: bool) -> Option<Canvas> {
        let (origin, mut clip, bitmap) = self.surface(draw)?;
        let s = &self.state;
        if let Some(own) = &s.clip {
            clip = clip.intersect(&own.offset(origin.0, origin.1));
        }
        let x = (s.viewport_extent.0, s.window_extent.0, -s.window_origin.0, s.viewport_origin.0 + origin.0);
        let y = (s.viewport_extent.1, s.window_extent.1, -s.window_origin.1, s.viewport_origin.1 + origin.1);
        Some(Canvas { view: bitmap.view(), clip, x, y, monochrome: bitmap.monochrome })
    }
    fn brush_color(&self, x: i32, y: i32) -> Option<u32> {
        match &self.state.brush.1 {
            Brush::Null => None,
            Brush::Solid(c) => Some(*c),
            Brush::Dc => Some(self.state.dc_brush),
            Brush::Pattern(b) => {
                let (ox, oy) = self.state.brush_origin;
                let c = b.view().get((x - ox).rem_euclid(b.width), (y - oy).rem_euclid(b.height));
                Some(match (b.monochrome, c) {
                    (true, 0) => self.state.text,
                    (true, _) => self.state.background,
                    _ => c,
                })
            }
        }
    }
    fn solid_brush(&self) -> Option<u32> {
        match self.state.brush.1 {
            Brush::Solid(c) => Some(c),
            Brush::Dc => Some(self.state.dc_brush),
            _ => None,
        }
    }
    fn pen_color(&self) -> Option<u32> {
        let pen = &self.state.pen.1;
        if pen.is_dc { Some(self.state.dc_pen) } else { pen.color }
    }
    /// The pen width in pixels.
    fn pen_width(&self, c: &Canvas) -> i32 {
        c.size_x(self.state.pen.1.width).abs().max(1)
    }
    /// The code for `combine` that does the same as SetROP2, with the pen as the pattern.
    fn rop2(&self) -> u8 {
        let bits = (self.state.rop2 - 1) as u8 & 15;
        // ROP2 codes have the bits (pen, destination), the others (pattern, source, destination).
        (0..8).filter(|i| bits >> ((i >> 2) << 1 | i & 1) & 1 != 0).fold(0, |all, i| all | 1 << i)
    }
}

fn scale(value: i32, (up, down, before, after): (i32, i32, i32, i32)) -> i32 {
    let value = value.wrapping_add(before);
    let value = if up == down || down == 0 { value } else { (i64::from(value) * i64::from(up) / i64::from(down)) as i32 };
    value.wrapping_add(after)
}
impl Canvas {
    fn point(&self, x: i32, y: i32) -> (i32, i32) {
        (scale(x, self.x), scale(y, self.y))
    }
    fn size_x(&self, w: i32) -> i32 {
        scale(w, (self.x.0, self.x.1, 0, 0))
    }
    fn size_y(&self, h: i32) -> i32 {
        scale(h, (self.y.0, self.y.1, 0, 0))
    }
    fn rect(&self, r: Rect) -> Rect {
        let ((left, top), (right, bottom)) = (self.point(r.left, r.top), self.point(r.right, r.bottom));
        Rect { left, top, right, bottom }
    }
    /// A rectangle given by its position and its size, which may be negative.
    fn area(&self, x: i32, y: i32, w: i32, h: i32) -> Rect {
        let (left, top) = self.point(x, y);
        Rect::new(left, top, left + self.size_x(w), top + self.size_y(h))
    }
    fn fill(&self, r: Rect, color: u32) {
        self.clip.intersect_rect(r).intersect_rect(self.view.rect()).rects().iter().for_each(|r| self.view.fill(*r, color));
    }
    fn change(&self, r: Rect, f: impl Fn(i32, i32, u32) -> u32) {
        for r in self.clip.intersect_rect(r).intersect_rect(self.view.rect()).rects() {
            for y in r.top..r.bottom {
                (r.left..r.right).for_each(|x| self.view.put(x, y, f(x, y, self.view.get(x, y))));
            }
        }
    }
    fn paint(&self, r: Rect, dc: &Dc, rop: u8) {
        match dc.solid_brush() {
            Some(color) if rop == 0xf0 => self.fill(r, color),
            _ => self.change(r, |x, y, old| dc.brush_color(x, y).map_or(old, |c| combine(rop, c, 0, old))),
        }
    }
    fn draw_with_pen(&self, r: Rect, color: u32, rop: u8) {
        if rop == 0xf0 { self.fill(r, color) } else { self.change(r, |_, _, old| combine(rop, color, 0, old)) }
    }
    /// A line without its last point, as in GDI.
    fn line(&self, dc: &Dc, from: (i32, i32), to: (i32, i32)) {
        let Some(color) = dc.pen_color() else { return };
        let (rop, width) = (dc.rop2(), dc.pen_width(self));
        let half = width / 2;
        let (dx, dy) = ((to.0 - from.0).abs(), (to.1 - from.1).abs());
        if dx == 0 || dy == 0 {
            // Without the last point: on the left or at the top for lines that go there.
            let mut r = Rect::new(from.0.min(to.0), from.1.min(to.1), from.0.max(to.0), from.1.max(to.1));
            if to.0 < from.0 {
                (r.left, r.right) = (r.left + 1, r.right + 1);
            }
            if to.1 < from.1 {
                (r.top, r.bottom) = (r.top + 1, r.bottom + 1);
            }
            if dy == 0 && dx > 0 {
                (r.top, r.bottom) = (from.1 - half, from.1 - half + width);
            } else if dx == 0 && dy > 0 {
                (r.left, r.right) = (from.0 - half, from.0 - half + width);
            }
            if dc.state.pen.1.style & 15 == 0 || width > 1 {
                return self.draw_with_pen(r, color, rop);
            }
        }
        if dx.max(dy) > 1 << 16 {
            return; // far outside of any surface
        }
        let (step_x, step_y) = ((to.0 - from.0).signum(), (to.1 - from.1).signum());
        let (mut x, mut y) = from;
        let mut error = dx - dy;
        for i in 0..dx.max(dy) {
            // Dashes and dots, for lines of width 1.
            let on = width > 1 || match dc.state.pen.1.style & 15 {
                1 => i % 24 < 18,
                2 => i % 6 < 3,
                3 | 4 => i % 18 < 9 || (12..15).contains(&(i % 18)),
                _ => true,
            };
            if on {
                self.draw_with_pen(Rect::new(x - half, y - half, x - half + width, y - half + width), color, rop);
            }
            let twice = 2 * error;
            if twice > -dy {
                error -= dy;
                x += step_x;
            }
            if twice < dx {
                error += dx;
                y += step_y;
            }
        }
    }
    /// Fills a shape with the brush and draws its outline with the pen.
    /// `row(y, inset)` gives the left and right end of the shape, made smaller by `inset`.
    fn shape(&self, dc: &Dc, r: Rect, row: impl Fn(i32, i32) -> Option<(i32, i32)>) {
        let pen = dc.pen_color();
        let width = if pen.is_some() { dc.pen_width(self) } else { 0 };
        let rop = dc.rop2();
        let clip = self.clip.bounds();
        for y in r.top.max(clip.top)..r.bottom.min(clip.bottom) {
            let Some((left, right)) = row(y, 0) else { continue };
            let (inner_left, inner_right) = row(y, width).unwrap_or((right, right));
            self.paint(Rect::new(inner_left, y, inner_right, y + 1), dc, rop);
            if let Some(color) = pen {
                self.draw_with_pen(Rect::new(left, y, inner_left, y + 1), color, rop);
                self.draw_with_pen(Rect::new(inner_right, y, right, y + 1), color, rop);
            }
        }
    }
}

fn new_dc(target: Target) -> Handle {
    add(Object::Dc(Arc::new(Mutex::new(Dc::new(target)))))
}
pub fn window_dc(hwnd: Hwnd, flags: u32, paint: Option<Region>) -> Handle {
    new_dc(Target::Window(WindowTarget { hwnd, flags, paint, layout: None }))
}
pub fn screen_dc() -> Handle {
    new_dc(Target::Screen)
}
pub fn is_screen(dc: Handle) -> bool {
    with(dc, false, |dc| matches!(dc.target, Target::Screen))
}
/// The window that a device context draws to.
pub fn window_of(dc: Handle) -> Option<Hwnd> {
    with(dc, None, |dc| match &dc.target {
        Target::Window(w) => Some(w.hwnd),
        _ => None,
    })
}
pub fn delete_dc(dc: Handle) -> bool {
    let mut objects = OBJECTS.lock().unwrap();
    matches!(objects.0.get(&dc), Some(Object::Dc(_))) && objects.0.remove(&dc).is_some()
}
fn with<T>(dc: Handle, otherwise: T, f: impl FnOnce(&mut Dc) -> T) -> T {
    match object(dc) {
        Some(Object::Dc(dc)) => f(&mut dc.lock().unwrap()),
        _ => fail(ERROR_INVALID_HANDLE, otherwise),
    }
}
/// Draws. Without a surface, as for the screen, nothing happens, but it counts as a success.
fn draw(dc: Handle, f: impl FnOnce(&mut Dc, &Canvas)) -> Bool {
    with(dc, 0, |dc| {
        if let Some(canvas) = dc.canvas(true) {
            f(dc, &canvas);
        }
        1
    })
}

/// A device context with a copy of pixels, whose rows are padded to 4 bytes.
pub fn dc_with_pixels(pixels: &[u8], width: u32, height: u32, bits: u32, is_565: bool) -> Handle {
    const MASKS_565: [u32; 3] = [0xf800, 0x7e0, 0x1f];
    let masks = match (bits, is_565) {
        (16, true) => MASKS_565,
        (16, false) => bitmap::MASKS_555,
        _ => bitmap::MASKS_888,
    };
    let like = View::new(std::ptr::null_mut(), width as i32, height as i32, bits as u16, false, masks, Arc::default());
    let Some(new) = Bitmap::section(&like, false) else { return 0 };
    let len = pixels.len().min(new.stride() * height as usize);
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), new.bits, len) };
    new_dc(Target::Memory(0, Arc::new(new)))
}
/// Gives the pixels back, and deletes the device context.
pub fn end_dc_with_pixels(dc: Handle, pixels: &mut [u8]) {
    with(dc, (), |dc| {
        if let Target::Memory(0, b) = &dc.target {
            let len = pixels.len().min(b.stride() * b.height as usize);
            unsafe { std::ptr::copy_nonoverlapping(b.bits, pixels.as_mut_ptr(), len) };
        }
    });
    delete_dc(dc);
}
unsafe extern "win64" fn CreateCompatibleDC(_like: Handle) -> Handle {
    let Some(Object::Bitmap(empty)) = stock(EMPTY_BITMAP - STOCK) else { unreachable!() };
    new_dc(Target::Memory(EMPTY_BITMAP, empty))
}
unsafe extern "win64" fn CreateDCA(_driver: usize, _device: usize, _port: usize, _mode: usize) -> Handle {
    screen_dc()
}
unsafe extern "win64" fn CreateDCW(_driver: usize, _device: usize, _port: usize, _mode: usize) -> Handle {
    screen_dc()
}
/// For information only, but the screen is not drawn to in any case.
unsafe extern "win64" fn CreateICA(_driver: usize, _device: usize, _port: usize, _mode: usize) -> Handle {
    screen_dc()
}
unsafe extern "win64" fn CreateICW(_driver: usize, _device: usize, _port: usize, _mode: usize) -> Handle {
    screen_dc()
}
/// Drawing from right to left is not supported. Returns the layout from before.
unsafe extern "win64" fn SetLayout(dc: Handle, _layout: u32) -> u32 {
    const GDI_ERROR: u32 = u32::MAX;
    with(dc, GDI_ERROR, |_| 0)
}
unsafe extern "win64" fn GetLayout(dc: Handle) -> u32 {
    const GDI_ERROR: u32 = u32::MAX;
    with(dc, GDI_ERROR, |_| 0)
}
/// The fonts that the program has added: from memory by handle, and from files by path.
static OWN_FONTS: Mutex<Vec<(FontKey, text::OwnFont)>> = Mutex::new(Vec::new());
#[derive(PartialEq)]
enum FontKey {
    Handle(usize),
    Path(String),
}
unsafe extern "win64" fn AddFontMemResourceEx(data: *const u8, size: u32, _reserved: usize, count: *mut u32) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    if data.is_null() || size == 0 || count.is_null() {
        return 0;
    }
    let Some(font) = text::OwnFont::new(std::slice::from_raw_parts(data, size as usize)) else { return 0 };
    let handle = NEXT.fetch_add(1, SeqCst);
    OWN_FONTS.lock().unwrap().push((FontKey::Handle(handle), font));
    *count = 1;
    handle
}
fn remove_font(key: FontKey) -> i32 {
    let mut all = OWN_FONTS.lock().unwrap();
    let Some(at) = all.iter().position(|(k, _)| *k == key) else { return 0 };
    all.remove(at);
    1
}
unsafe extern "win64" fn RemoveFontMemResourceEx(handle: usize) -> i32 {
    remove_font(FontKey::Handle(handle))
}
/// Returns the number of fonts that were added.
fn add_font_file(path: String) -> i32 {
    let Some(data) = crate::kernel32::files::std_path(&path).and_then(|unix| std::fs::read(unix).ok()) else { return 0 };
    let Some(font) = text::OwnFont::new(&data) else { return 0 };
    OWN_FONTS.lock().unwrap().push((FontKey::Path(path), font));
    1
}
unsafe extern "win64" fn AddFontResourceA(path: *const i8) -> i32 {
    add_font_file(str_a(path))
}
unsafe extern "win64" fn AddFontResourceW(path: *const u16) -> i32 {
    add_font_file(str_w(path))
}
unsafe extern "win64" fn AddFontResourceExA(path: *const i8, _flags: u32, _reserved: usize) -> i32 {
    add_font_file(str_a(path))
}
unsafe extern "win64" fn AddFontResourceExW(path: *const u16, _flags: u32, _reserved: usize) -> i32 {
    add_font_file(str_w(path))
}
unsafe extern "win64" fn RemoveFontResourceA(path: *const i8) -> i32 {
    remove_font(FontKey::Path(str_a(path)))
}
unsafe extern "win64" fn RemoveFontResourceW(path: *const u16) -> i32 {
    remove_font(FontKey::Path(str_w(path)))
}
unsafe extern "win64" fn RemoveFontResourceExA(path: *const i8, _flags: u32, _reserved: usize) -> i32 {
    remove_font(FontKey::Path(str_a(path)))
}
unsafe extern "win64" fn RemoveFontResourceExW(path: *const u16, _flags: u32, _reserved: usize) -> i32 {
    remove_font(FontKey::Path(str_w(path)))
}
unsafe extern "win64" fn GetTextCharset(dc: Handle) -> i32 {
    GetTextCharsetInfo(dc, std::ptr::null_mut(), 0)
}
unsafe extern "win64" fn GetTextCharsetInfo(dc: Handle, sig: *mut [u32; 6], _flags: u32) -> i32 {
    const ANSI_CHARSET: i32 = 0;
    const DEFAULT_CHARSET: i32 = 1;
    let is_valid = with(dc, false, |_| true);
    if !is_valid {
        return DEFAULT_CHARSET;
    }
    if !sig.is_null() {
        sig.write_unaligned([1, 0, 0, 0, 1, 0]);
    }
    ANSI_CHARSET
}
unsafe extern "win64" fn DeleteDC(dc: Handle) -> Bool {
    delete_dc(dc) as Bool
}
unsafe extern "win64" fn SaveDC(dc: Handle) -> i32 {
    with(dc, 0, |dc| {
        dc.saved.push(dc.state.clone());
        dc.saved.len() as i32
    })
}
/// A positive number names a saved state, a negative one counts back from the last.
unsafe extern "win64" fn RestoreDC(dc: Handle, which: i32) -> Bool {
    with(dc, 0, |dc| {
        let index = if which < 0 { dc.saved.len() as i32 + which } else { which - 1 };
        if index < 0 || index as usize >= dc.saved.len() {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        dc.saved.truncate(index as usize + 1);
        dc.state = dc.saved.pop().unwrap();
        1
    })
}
// The colors of the screen are left to macOS, so the ramp is always the straight line.
unsafe extern "win64" fn GetDeviceGammaRamp(_dc: Handle, out: *mut [[u16; 256]; 3]) -> Bool {
    *out = [std::array::from_fn(|i| i as u16 * 0x101); 3];
    1
}
unsafe extern "win64" fn SetDeviceGammaRamp(_dc: Handle, _ramp: usize) -> Bool {
    0
}
unsafe extern "win64" fn GetICMProfileA(_dc: Handle, _len: usize, _out: usize) -> Bool {
    0
}
unsafe extern "win64" fn GetICMProfileW(_dc: Handle, _len: usize, _out: usize) -> Bool {
    0
}
unsafe extern "win64" fn GetDeviceCaps(_dc: Handle, what: i32) -> i32 {
    let screen = crate::cocoa::screen();
    match what {
        0 => 0x4000,                     // DRIVERVERSION
        2 => 1,                          // TECHNOLOGY: a screen
        4 => screen.width() * 254 / 10 / crate::cocoa::dpi() as i32, // HORZSIZE in millimetres
        6 => screen.height() * 254 / 10 / crate::cocoa::dpi() as i32,
        8 | 118 => screen.width(),
        10 | 117 => screen.height(),
        12 => 32,        // BITSPIXEL
        14 => 1,         // PLANES
        24 => -1,        // NUMCOLORS
        26 => 0x0e99,    // RASTERCAPS without palettes
        88 | 90 => crate::cocoa::dpi() as i32, // LOGPIXELSX, LOGPIXELSY
        116 => 60,       // VREFRESH
        _ => 0,
    }
}
/// A number that is another one after each change of the screen. WPF calls it without checking that it exists.
unsafe extern "win64" fn GdiEntry13() -> u32 {
    1
}
/// Returns the old limit. Nothing is put off here, so there is always none.
unsafe extern "win64" fn GdiSetBatchLimit(_limit: u32) -> u32 {
    1
}
unsafe extern "win64" fn GdiFlush() -> Bool {
    user32::present_all();
    1
}
unsafe extern "win64" fn GetObjectType(handle: Handle) -> u32 {
    match object(handle) {
        Some(Object::Pen(_)) => 1,
        Some(Object::Brush(_)) => 2,
        Some(Object::Dc(dc)) => match dc.lock().unwrap().target {
            Target::Memory(..) => 10,
            _ => 3,
        },
        Some(Object::Font(_)) => 6,
        Some(Object::Bitmap(_)) => 7,
        Some(Object::Region(_)) => 8,
        None => fail(ERROR_INVALID_HANDLE, 0),
    }
}

// --- Selecting ---

unsafe extern "win64" fn SelectObject(dc: Handle, handle: Handle) -> Handle {
    let Some(object) = object(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    with(dc, 0, |dc| {
        let s = &mut dc.state;
        match object {
            Object::Pen(p) => std::mem::replace(&mut s.pen, (handle, p)).0,
            Object::Brush(b) => std::mem::replace(&mut s.brush, (handle, b)).0,
            Object::Font(f) => std::mem::replace(&mut s.font, (handle, f)).0,
            Object::Bitmap(b) => match &mut dc.target {
                Target::Memory(old, old_bitmap) => {
                    *old_bitmap = b;
                    std::mem::replace(old, handle)
                }
                _ => 0,
            },
            Object::Region(r) => {
                let kind = complexity(&r);
                s.clip = Some(r);
                kind as Handle
            }
            Object::Dc(_) => 0,
        }
    })
}
unsafe extern "win64" fn GetCurrentObject(dc: Handle, kind: u32) -> Handle {
    with(dc, 0, |dc| match kind {
        1 => dc.state.pen.0,
        2 => dc.state.brush.0,
        6 => dc.state.font.0,
        7 => match &dc.target {
            Target::Memory(handle, _) => *handle,
            _ => 0,
        },
        _ => 0,
    })
}
unsafe extern "win64" fn GetStockObject(index: i32) -> Handle {
    match stock(index as usize) {
        Some(_) if index < 20 => STOCK + index as usize,
        _ => 0,
    }
}
unsafe extern "win64" fn DeleteObject(handle: Handle) -> Bool {
    if (STOCK..FIRST_HANDLE).contains(&handle) {
        return 1; // these stay
    }
    // Contexts that have the object selected keep it alive.
    OBJECTS.lock().unwrap().0.remove(&handle).is_some() as Bool
}

#[repr(C)]
struct BitmapInfo {
    kind: i32,
    width: i32,
    height: i32,
    stride: i32,
    planes: u16,
    bpp: u16,
    bits: usize,
}
narrow::shape!(BitmapInfo { kind: i32, width: i32, height: i32, stride: i32, planes: u16, bpp: u16, bits: usize });
#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct LogFont<T> {
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strike_out: u8,
    char_set: u8,
    out_precision: u8,
    clip_precision: u8,
    quality: u8,
    pitch_and_family: u8,
    face: [T; 32],
}
narrow::same!(LogFont<u8>, LogFont<u16>);
impl<T: std::marker::Copy + Default + PartialEq> LogFont<T> {
    fn new(d: &Description, name: impl Iterator<Item = T>) -> LogFont<T> {
        let mut face = [T::default(); 32];
        face.iter_mut().take(31).zip(name).for_each(|(to, from)| *to = from);
        LogFont {
            height: d.height, width: 0, escapement: 0, orientation: 0, weight: d.weight, italic: d.italic as u8,
            underline: d.underline as u8, strike_out: d.strike_out as u8, char_set: d.char_set, out_precision: 0,
            clip_precision: 0, quality: d.quality, pitch_and_family: d.pitch_and_family, face,
        }
    }
    fn describe(&self, face: fn(&[T]) -> String) -> Description {
        let len = self.face.iter().position(|c| *c == T::default()).unwrap_or(32);
        Description {
            height: self.height, weight: if self.weight == 0 { 400 } else { self.weight }, italic: self.italic != 0,
            underline: self.underline != 0, strike_out: self.strike_out != 0, char_set: self.char_set,
            quality: self.quality, pitch_and_family: self.pitch_and_family, face: face(&self.face[..len]),
        }
    }
}

/// Copies a structure if there is room for it, and returns its size.
unsafe fn give<T: narrow::Shape>(mut value: T, room: i32, out: *mut u8) -> i32 {
    let size = narrow::types::size::<T>();
    if out.is_null() {
        return size as i32;
    }
    let len = size.min(room.max(0) as usize);
    narrow::types::lend(&mut value, |value| std::ptr::copy_nonoverlapping(value as *const u8, out, len));
    len as i32
}
unsafe fn get_object(handle: Handle, room: i32, out: *mut u8, wide: bool) -> i32 {
    match object(handle) {
        Some(Object::Bitmap(b)) => {
            let info = BitmapInfo {
                kind: 0, width: b.width, height: b.height, stride: b.stride() as i32, planes: 1, bpp: b.bpp,
                bits: if b.is_section { b.bits as usize } else { 0 },
            };
            #[repr(C)]
            struct Section {
                info: BitmapInfo,
                header: Header,
                masks: [u32; 3],
                handle: usize,
                offset: u32,
            }
            narrow::shape!(Section { info: BitmapInfo, header: Header, masks: [u32; 3], handle: usize, offset: u32 });
            if b.is_section && room as usize >= narrow::types::size::<Section>() {
                return give(Section { info, header: Header::of(&b), masks: [0; 3], handle: 0, offset: 0 }, room, out);
            }
            give(info, room, out)
        }
        Some(Object::Font(f)) if wide => give(LogFont::new(&f.description, f.description.face.encode_utf16()), room, out),
        Some(Object::Font(f)) => give(LogFont::new(&f.description, f.description.face.bytes()), room, out),
        Some(Object::Pen(p)) => give([p.style, p.width as u32, 0, swap_color(p.color.unwrap_or(0))], room, out),
        Some(Object::Brush(b)) => {
            let (style, color) = match b {
                Brush::Null => (1u32, 0),
                Brush::Solid(c) => (0, swap_color(c)),
                Brush::Pattern(_) => (3, 0),
                Brush::Dc => (0, 0xffffff),
            };
            give(LogBrush { style, color, hatch: 0 }, room, out)
        }
        _ => fail(ERROR_INVALID_HANDLE, 0),
    }
}
unsafe extern "win64" fn GetObjectA(handle: Handle, room: i32, out: *mut u8) -> i32 {
    get_object(handle, room, out, false)
}
unsafe extern "win64" fn GetObjectW(handle: Handle, room: i32, out: *mut u8) -> i32 {
    get_object(handle, room, out, true)
}

// --- Brushes, pens, fonts ---

unsafe extern "win64" fn CreateSolidBrush(color: u32) -> Handle {
    add(Object::Brush(Brush::Solid(swap_color(color))))
}
unsafe extern "win64" fn CreatePatternBrush(handle: Handle) -> Handle {
    bitmap(handle).map_or(0, |b| add(Object::Brush(Brush::Pattern(b))))
}
unsafe extern "win64" fn CreateHatchBrush(style: i32, color: u32) -> Handle {
    let b = Bitmap::new(8, 8, 32).expect("no memory");
    let view = b.view();
    for (x, y) in (0..64).map(|i| (i % 8, i / 8)) {
        let on = match style {
            0 => y == 3,
            1 => x == 3,
            2 => x == y,
            3 => x + y == 7,
            4 => x == 3 || y == 3,
            _ => x == y || x + y == 7,
        };
        view.put(x, y, if on { swap_color(color) } else { 0xffffff });
    }
    add(Object::Brush(Brush::Pattern(Arc::new(b))))
}
#[repr(C)]
struct LogBrush {
    style: u32,
    color: u32,
    hatch: usize,
}
narrow::shape!(LogBrush { style: u32, color: u32, hatch: usize });
unsafe extern "win64" fn CreateBrushIndirect(b: *const LogBrush) -> Handle {
    let b = &*b;
    match b.style {
        0 => CreateSolidBrush(b.color),
        1 => add(Object::Brush(Brush::Null)),
        2 => CreateHatchBrush(b.hatch as i32, b.color),
        3 => CreatePatternBrush(b.hatch),
        _ => fail(ERROR_INVALID_PARAMETER, 0),
    }
}
unsafe extern "win64" fn CreatePen(style: i32, width: i32, color: u32) -> Handle {
    const PS_NULL: u32 = 5;
    let style = style as u32;
    let color = (style & 15 != PS_NULL).then(|| swap_color(color));
    add(Object::Pen(Pen { color, width: width.max(0), style, is_dc: false }))
}
#[repr(C)]
struct LogPen {
    style: u32,
    width: (i32, i32),
    color: u32,
}
narrow::same!(LogPen);
unsafe extern "win64" fn CreatePenIndirect(p: *const LogPen) -> Handle {
    CreatePen((*p).style as i32, (*p).width.0, (*p).color)
}
unsafe extern "win64" fn ExtCreatePen(style: u32, width: u32, brush: *const LogBrush, _n: u32, _dashes: usize) -> Handle {
    CreatePen(style as i32, width as i32, (*brush).color)
}

fn add_font(description: Description) -> Handle {
    // Programs often create the same font again and again.
    static CACHE: Mutex<Vec<Arc<Font>>> = Mutex::new(Vec::new());
    const CACHED: usize = 32;
    let mut cache = CACHE.lock().unwrap();
    let font = match cache.iter().find(|f| f.description == description) {
        Some(font) => font.clone(),
        None => {
            if cache.len() == CACHED {
                cache.remove(0);
            }
            cache.push(Arc::new(Font::new(description)));
            cache[cache.len() - 1].clone()
        }
    };
    add(Object::Font(font))
}
unsafe extern "win64" fn CreateFontIndirectA(f: *const LogFont<u8>) -> Handle {
    add_font((*f).describe(|name| String::from_utf8_lossy(name).into()))
}
unsafe extern "win64" fn CreateFontIndirectW(f: *const LogFont<u16>) -> Handle {
    add_font((*f).describe(String::from_utf16_lossy))
}
/// The parameters of CreateFont in their order, without the name.
macro_rules! create_font {
    ($name:ident, $char:ty, $read:ident) => {
        unsafe extern "win64" fn $name(
            height: i32, _width: i32, _escapement: i32, _orientation: i32, weight: i32, italic: u32, underline: u32,
            strike_out: u32, char_set: u32, _out: u32, _clip: u32, quality: u32, pitch_and_family: u32, face: *const $char,
        ) -> Handle {
            add_font(Description {
                height, weight: if weight == 0 { 400 } else { weight }, italic: italic != 0, underline: underline != 0,
                strike_out: strike_out != 0, char_set: char_set as u8, quality: quality as u8,
                pitch_and_family: pitch_and_family as u8,
                face: if face.is_null() { String::new() } else { $read(face) },
            })
        }
    };
}
// parameters: 14 CreateFontA CreateFontW
create_font!(CreateFontA, i8, str_a);
create_font!(CreateFontW, u16, str_w);

// --- Settings ---

macro_rules! setting {
    ($set:ident, $get:ident, $field:ident, $t:ty) => {
        unsafe extern "win64" fn $set(dc: Handle, value: $t) -> $t {
            with(dc, 0, |dc| std::mem::replace(&mut dc.state.$field, value))
        }
        unsafe extern "win64" fn $get(dc: Handle) -> $t {
            with(dc, 0, |dc| dc.state.$field)
        }
    };
}
// parameters: 1 GetTextAlign GetROP2 GetStretchBltMode
// parameters: 2 SetTextAlign SetROP2 SetStretchBltMode SetTextColor SetBkColor SetDCBrushColor SetDCPenColor
setting!(SetTextAlign, GetTextAlign, align, u32);
setting!(SetROP2, GetROP2, rop2, i32);
setting!(SetStretchBltMode, GetStretchBltMode, stretch_mode, i32);

macro_rules! color_setting {
    ($set:ident, $field:ident) => {
        unsafe extern "win64" fn $set(dc: Handle, color: u32) -> u32 {
            with(dc, u32::MAX, |dc| swap_color(std::mem::replace(&mut dc.state.$field, swap_color(color))))
        }
    };
}
color_setting!(SetTextColor, text);
color_setting!(SetBkColor, background);
color_setting!(SetDCBrushColor, dc_brush);
color_setting!(SetDCPenColor, dc_pen);
unsafe extern "win64" fn GetTextColor(dc: Handle) -> u32 {
    with(dc, u32::MAX, |dc| swap_color(dc.state.text))
}
unsafe extern "win64" fn GetBkColor(dc: Handle) -> u32 {
    with(dc, u32::MAX, |dc| swap_color(dc.state.background))
}
const TRANSPARENT: i32 = 1;
const OPAQUE: i32 = 2;
unsafe extern "win64" fn SetBkMode(dc: Handle, mode: i32) -> i32 {
    with(dc, 0, |dc| if std::mem::replace(&mut dc.state.opaque, mode == OPAQUE) { OPAQUE } else { TRANSPARENT })
}
unsafe extern "win64" fn GetBkMode(dc: Handle) -> i32 {
    with(dc, 0, |dc| if dc.state.opaque { OPAQUE } else { TRANSPARENT })
}
unsafe extern "win64" fn SetTextCharacterExtra(dc: Handle, extra: i32) -> i32 {
    with(dc, i32::MIN, |dc| std::mem::replace(&mut dc.state.extra, extra))
}
unsafe extern "win64" fn SetPolyFillMode(dc: Handle, mode: i32) -> i32 {
    with(dc, 0, |dc| std::mem::replace(&mut dc.state.fill_mode, mode))
}
/// Only the ordinary mode exists. Rotation needs the other one.
unsafe extern "win64" fn SetGraphicsMode(_dc: Handle, mode: i32) -> i32 {
    (mode == 1) as i32
}

type Point = (i32, i32);
/// Stores the previous value if the program wants it.
unsafe fn replace_point(dc: Handle, new: Point, old: *mut Point, field: fn(&mut State) -> &mut Point) -> Bool {
    with(dc, 0, |dc| {
        let previous = std::mem::replace(field(&mut dc.state), new);
        if !old.is_null() {
            *old = previous;
        }
        1
    })
}
unsafe extern "win64" fn GetBrushOrgEx(dc: Handle, out: *mut Point) -> Bool {
    let Some(at) = with(dc, None, |dc| Some(dc.state.brush_origin)) else { return 0 };
    *out = at;
    1
}
/// Where the drawing of a device context begins on the screen.
unsafe extern "win64" fn GetDCOrgEx(dc: Handle, out: *mut Point) -> Bool {
    *out = window_of(dc).map_or((0, 0), crate::user32::place_on_screen);
    1
}
unsafe extern "win64" fn SetBrushOrgEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    replace_point(dc, (x, y), old, |s| &mut s.brush_origin)
}
unsafe extern "win64" fn SetViewportOrgEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    replace_point(dc, (x, y), old, |s| &mut s.viewport_origin)
}
unsafe extern "win64" fn SetWindowOrgEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    replace_point(dc, (x, y), old, |s| &mut s.window_origin)
}
unsafe extern "win64" fn OffsetViewportOrgEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    let now = with(dc, (0, 0), |dc| dc.state.viewport_origin);
    SetViewportOrgEx(dc, now.0 + x, now.1 + y, old)
}
unsafe extern "win64" fn GetViewportOrgEx(dc: Handle, out: *mut Point) -> Bool {
    *out = with(dc, (0, 0), |dc| dc.state.viewport_origin);
    1
}
unsafe extern "win64" fn GetWindowOrgEx(dc: Handle, out: *mut Point) -> Bool {
    *out = with(dc, (0, 0), |dc| dc.state.window_origin);
    1
}
unsafe extern "win64" fn GetCurrentPositionEx(dc: Handle, out: *mut Point) -> Bool {
    *out = with(dc, (0, 0), |dc| dc.state.position);
    1
}
const MM_TEXT: i32 = 1;
const MM_ISOTROPIC: i32 = 7;
/// The modes with real units count as pixels.
unsafe extern "win64" fn SetMapMode(dc: Handle, mode: i32) -> i32 {
    with(dc, 0, |dc| {
        if mode < MM_ISOTROPIC {
            (dc.state.window_extent, dc.state.viewport_extent) = ((1, 1), (1, 1));
        }
        std::mem::replace(&mut dc.state.map_mode, mode)
    })
}
unsafe extern "win64" fn GetMapMode(dc: Handle) -> i32 {
    with(dc, 0, |dc| dc.state.map_mode)
}
unsafe fn set_extent(dc: Handle, new: Point, old: *mut Point, field: fn(&mut State) -> &mut Point) -> Bool {
    let mode = with(dc, MM_TEXT, |dc| dc.state.map_mode);
    if mode < MM_ISOTROPIC || new.0 == 0 || new.1 == 0 {
        return 1; // ignored
    }
    replace_point(dc, new, old, field)
}
unsafe extern "win64" fn SetViewportExtEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    set_extent(dc, (x, y), old, |s| &mut s.viewport_extent)
}
unsafe extern "win64" fn SetWindowExtEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    set_extent(dc, (x, y), old, |s| &mut s.window_extent)
}
unsafe extern "win64" fn LPtoDP(dc: Handle, points: *mut Point, n: i32) -> Bool {
    with(dc, 0, |dc| {
        let s = &dc.state;
        for p in std::slice::from_raw_parts_mut(points, n.max(0) as usize) {
            p.0 = scale(p.0, (s.viewport_extent.0, s.window_extent.0, -s.window_origin.0, s.viewport_origin.0));
            p.1 = scale(p.1, (s.viewport_extent.1, s.window_extent.1, -s.window_origin.1, s.viewport_origin.1));
        }
        1
    })
}
unsafe extern "win64" fn DPtoLP(dc: Handle, points: *mut Point, n: i32) -> Bool {
    with(dc, 0, |dc| {
        let s = &dc.state;
        for p in std::slice::from_raw_parts_mut(points, n.max(0) as usize) {
            p.0 = scale(p.0, (s.window_extent.0, s.viewport_extent.0, -s.viewport_origin.0, s.window_origin.0));
            p.1 = scale(p.1, (s.window_extent.1, s.viewport_extent.1, -s.viewport_origin.1, s.window_origin.1));
        }
        1
    })
}

// --- Lines and shapes ---

unsafe extern "win64" fn MoveToEx(dc: Handle, x: i32, y: i32, old: *mut Point) -> Bool {
    replace_point(dc, (x, y), old, |s| &mut s.position)
}
unsafe extern "win64" fn LineTo(dc: Handle, x: i32, y: i32) -> Bool {
    let ok = draw(dc, |dc, c| {
        let from = dc.state.position;
        c.line(dc, c.point(from.0, from.1), c.point(x, y));
    });
    with(dc, (), |dc| dc.state.position = (x, y));
    ok
}
unsafe extern "win64" fn Polyline(dc: Handle, points: *const Point, n: i32) -> Bool {
    let points = std::slice::from_raw_parts(points, n.max(0) as usize);
    draw(dc, |dc, c| {
        for pair in points.windows(2) {
            c.line(dc, c.point(pair[0].0, pair[0].1), c.point(pair[1].0, pair[1].1));
        }
    })
}
unsafe extern "win64" fn PolyPolyline(dc: Handle, points: *const Point, counts: *const u32, lines: u32) -> Bool {
    let mut first = 0;
    for i in 0..lines as usize {
        let n = *counts.add(i);
        if Polyline(dc, points.add(first), n as i32) == 0 {
            return 0;
        }
        first += n as usize;
    }
    1
}
unsafe extern "win64" fn Polygon(dc: Handle, points: *const Point, n: i32) -> Bool {
    const WINDING: i32 = 2;
    let points = std::slice::from_raw_parts(points, n.max(0) as usize);
    draw(dc, |dc, c| {
        let points: Vec<Point> = points.iter().map(|p| c.point(p.0, p.1)).collect();
        let edges: Vec<(Point, Point)> =
            points.iter().copied().zip(points.iter().copied().cycle().skip(1)).take(points.len()).collect();
        let clip = c.clip.bounds();
        let top = points.iter().map(|p| p.1).min().unwrap_or(0).max(clip.top);
        let bottom = points.iter().map(|p| p.1).max().unwrap_or(0).min(clip.bottom);
        for y in top..bottom {
            // Where the middle of this row crosses the edges, and in which direction.
            let middle = f64::from(y) + 0.5;
            let mut crossings: Vec<(f64, i32)> = edges.iter()
                .filter(|(a, b)| (f64::from(a.1) < middle) != (f64::from(b.1) < middle))
                .map(|(a, b)| {
                    let part = (middle - f64::from(a.1)) / f64::from(b.1 - a.1);
                    (f64::from(a.0) + part * f64::from(b.0 - a.0), (b.1 - a.1).signum())
                })
                .collect();
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for (i, pair) in crossings.windows(2).enumerate() {
                winding += pair[0].1;
                let inside = if dc.state.fill_mode == WINDING { winding != 0 } else { i % 2 == 0 };
                if inside {
                    c.paint(Rect::new(pair[0].0.round() as i32, y, pair[1].0.round() as i32, y + 1), dc, dc.rop2());
                }
            }
        }
        edges.iter().for_each(|(a, b)| c.line(dc, *a, *b));
    })
}
unsafe extern "win64" fn Rectangle(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> Bool {
    RoundRect(dc, left, top, right, bottom, 0, 0)
}
unsafe extern "win64" fn Ellipse(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> Bool {
    RoundRect(dc, left, top, right, bottom, i32::MAX, i32::MAX)
}
unsafe extern "win64" fn RoundRect(
    dc: Handle, left: i32, top: i32, right: i32, bottom: i32, corner_width: i32, corner_height: i32,
) -> Bool {
    draw(dc, |dc, c| {
        let r = c.rect(Rect::new(left, top, right, bottom)).normalized();
        let corner = |size: i32, scaled: i32, limit: i32| {
            f64::from(if size == i32::MAX { limit } else { scaled.abs().min(limit) }) / 2.0
        };
        let radius_x = corner(corner_width, c.size_x(corner_width), r.width());
        let radius_y = corner(corner_height, c.size_y(corner_height), r.height());
        c.shape(dc, r, |y, inset| {
            let r = Rect::new(r.left + inset, r.top + inset, r.right - inset, r.bottom - inset);
            if r.is_empty() || y < r.top || y >= r.bottom {
                return None;
            }
            let (rx, ry) = (radius_x - f64::from(inset), radius_y - f64::from(inset));
            let middle = f64::from(y) + 0.5;
            // How far the row is into the round part at the top or the bottom.
            let into = (f64::from(r.top) + ry - middle).max(middle - (f64::from(r.bottom) - ry));
            let cut = if into > 0.0 && rx > 0.0 && ry > 0.0 {
                (rx - rx * (1.0 - (into / ry).powi(2)).max(0.0).sqrt()).round() as i32
            } else {
                0
            };
            Some((r.left + cut, r.right - cut))
        });
    })
}
unsafe extern "win64" fn SetPixelV(dc: Handle, x: i32, y: i32, color: u32) -> Bool {
    draw(dc, |_, c| {
        let (x, y) = c.point(x, y);
        c.fill(Rect::new(x, y, x + 1, y + 1), swap_color(color));
    })
}
unsafe extern "win64" fn SetPixel(dc: Handle, x: i32, y: i32, color: u32) -> u32 {
    SetPixelV(dc, x, y, color);
    color & 0xffffff
}
unsafe extern "win64" fn GetPixel(dc: Handle, x: i32, y: i32) -> u32 {
    const CLR_INVALID: u32 = u32::MAX;
    with(dc, CLR_INVALID, |dc| {
        let Some(c) = dc.canvas(false) else { return CLR_INVALID };
        let (x, y) = c.point(x, y);
        let inside = c.clip.contains(x, y) && c.view.rect().contains(x, y);
        if inside { swap_color(c.view.get(x, y)) } else { CLR_INVALID }
    })
}

/// Fills with a brush, or with a system colour if `brush` is its number plus 1.
pub fn fill_rect(dc: Handle, r: Rect, brush: Handle) -> Bool {
    let brush = if brush <= 32 && brush > 0 { system_color_brush(brush as i32 - 1) } else { brush };
    let Some(brush) = brush_of(brush) else { return fail(ERROR_INVALID_HANDLE, 0) };
    draw(dc, |dc, c| {
        let own = std::mem::replace(&mut dc.state.brush.1, brush);
        c.paint(c.rect(r), dc, 0xf0);
        dc.state.brush.1 = own;
    })
}
pub fn invert_rect(dc: Handle, r: Rect) -> Bool {
    draw(dc, |_, c| c.change(c.rect(r), |_, _, old| old ^ 0xffffff))
}

// --- Bitmaps ---

#[repr(C)]
struct Header {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bpp: u16,
    compression: u32,
    image_size: u32,
    per_meter: [i32; 2],
    colors: [u32; 2],
}
narrow::same!(Header);
impl Header {
    fn of(b: &Bitmap) -> Header {
        Header {
            size: size_of::<Header>() as u32, width: b.width, height: if b.is_section && !b.bottom_up { -b.height } else { b.height },
            planes: 1, bpp: b.bpp, compression: 0, image_size: b.stride() as u32 * b.height as u32, per_meter: [0; 2],
            colors: [0; 2],
        }
    }
}

fn add_bitmap(b: Option<Bitmap>) -> Handle {
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    b.map_or_else(|| fail(ERROR_NOT_ENOUGH_MEMORY, 0), |b| add(Object::Bitmap(Arc::new(b))))
}
unsafe extern "win64" fn CreateCompatibleBitmap(dc: Handle, width: i32, height: i32) -> Handle {
    let monochrome = with(dc, false, |dc| matches!(&dc.target, Target::Memory(_, b) if b.monochrome));
    CreateBitmap(width, height, 1, if monochrome { 1 } else { 32 }, std::ptr::null())
}
/// The pixels are packed as in the memory of old graphics cards: from the top, rows padded to 2 bytes.
pub unsafe extern "win64" fn CreateBitmap(width: i32, height: i32, planes: u32, bpp: u32, bits: *const u8) -> Handle {
    let (width, height) = (width.abs().max(1), height.abs().max(1));
    if planes != 1 || !matches!(bpp, 1 | 32) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let b = Bitmap::new(width, height, bpp as u16);
    if let (Some(b), false) = (&b, bits.is_null()) {
        let row = (width as usize * bpp as usize).div_ceil(16) * 2;
        for y in 0..height as usize {
            std::ptr::copy_nonoverlapping(bits.add(y * row), b.bits.add(y * b.stride()), row);
        }
    }
    add_bitmap(b)
}
unsafe extern "win64" fn GetBitmapBits(handle: Handle, room: i32, out: *mut u8) -> i32 {
    let Some(b) = bitmap(handle) else { return 0 };
    let len = b.stride() * b.height as usize;
    if out.is_null() {
        return len as i32;
    }
    let len = len.min(room.max(0) as usize);
    std::ptr::copy_nonoverlapping(b.bits, out, len);
    len as i32
}
unsafe extern "win64" fn CreateDIBSection(
    _dc: Handle, info: *const u8, _usage: u32, bits: *mut usize, _section: Handle, _offset: u32,
) -> Handle {
    let Some((view, bottom_up)) = View::from_info(info, std::ptr::null_mut()) else {
        return fail(ERROR_INVALID_PARAMETER, 0);
    };
    let section = Bitmap::section(&view, bottom_up);
    if !bits.is_null() {
        *bits = section.as_ref().map_or(0, |b| b.bits as usize);
    }
    add_bitmap(section)
}
unsafe extern "win64" fn CreateDIBitmap(
    dc: Handle, header: *const Header, init: u32, bits: *mut u8, info: *const u8, usage: u32,
) -> Handle {
    const CBM_INIT: u32 = 4;
    let handle = CreateCompatibleBitmap(dc, (*header).width, (*header).height);
    if init & CBM_INIT != 0 && !bits.is_null() {
        SetDIBits(dc, handle, 0, (*header).height.unsigned_abs(), bits, info, usage);
    }
    handle
}
unsafe fn copy_all(to: &View, from: &View, to_y: i32) {
    let to_rect = from.rect().offset(0, to_y);
    Copy { to, to_rect, from, from_rect: from.rect(), clip: &to.rect().into() }.run(None);
}
/// Pixels given by a program that hold only some rows of a picture. Also returns the first one from the top.
unsafe fn rows(info: *const u8, bits: *mut u8, start: u32, lines: u32) -> Option<(View, i32)> {
    let (view, bottom_up) = View::from_info(info, bits)?;
    let lines = (lines as i32).min(view.height - start as i32);
    if lines <= 0 {
        return None;
    }
    // The first row in memory is number `start`, counted from the bottom if they are stored that way.
    let mut part = view.clone();
    part.height = lines;
    if bottom_up {
        part.move_rows(view.height - lines);
        return Some((part, view.height - start as i32 - lines));
    }
    Some((part, start as i32))
}
unsafe extern "win64" fn SetDIBits(
    _dc: Handle, handle: Handle, start: u32, lines: u32, bits: *mut u8, info: *const u8, _usage: u32,
) -> i32 {
    let Some(b) = bitmap(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some((view, y)) = rows(info, bits, start, lines) else { return 0 };
    copy_all(&b.view(), &view, y);
    view.height
}
/// Creates a bitmap from a packed DIB (BITMAPINFOHEADER, optional palette or masks, then pixels).
pub unsafe fn bitmap_from_dib(info: *const u8) -> Handle {
    if info.is_null() {
        return 0;
    }
    let u32_at = |at: usize| (info.add(at) as *const u32).read_unaligned();
    let u16_at = |at: usize| (info.add(at) as *const u16).read_unaligned();
    let header = u32_at(0) as usize;
    let (width, height, bpp, compression, used, entry) = match header {
        12 => (u16_at(4) as i32, u16_at(6) as i32, u16_at(10), 0u32, 0usize, 3usize),
        40.. => (u32_at(4) as i32, u32_at(8) as i32, u16_at(14), u32_at(16), u32_at(32) as usize, 4usize),
        _ => return 0,
    };
    let palette_bytes = if bpp <= 8 {
        let count = if used == 0 { 1usize << bpp } else { used.min(1 << bpp) };
        count * entry
    } else if header == 40 && compression == 3 {
        12
    } else {
        used * entry
    };
    let bits = info.add(header + palette_bytes) as *mut u8;
    let handle = CreateBitmap(width, height.abs(), 1, 32, std::ptr::null());
    if handle != 0 {
        SetDIBits(0, handle, 0, height.unsigned_abs(), bits, info, 0);
    }
    handle
}
pub fn bitmap_size(handle: Handle) -> Option<(i32, i32)> {
    bitmap(handle).map(|b| (b.width, b.height))
}
pub fn draw_bitmap(dc: Handle, handle: Handle, dst: Rect) -> bool {
    let Some(b) = bitmap(handle) else { return false };
    draw(dc, |dc, c| {
        let to_rect = c.rect(dst);
        let from = b.view();
        copy_to(dc, c, to_rect, &from, from.rect(), 0xcc_0020);
    }) != 0
}
pub fn select_object(dc: Handle, handle: Handle) -> Handle {
    unsafe { SelectObject(dc, handle) }
}
pub fn stock_object(index: i32) -> Handle {
    unsafe { GetStockObject(index) }
}
pub fn delete_object(handle: Handle) -> bool {
    unsafe { DeleteObject(handle) != 0 }
}
pub fn set_bk_mode(dc: Handle, mode: i32) -> i32 {
    unsafe { SetBkMode(dc, mode) }
}
pub fn set_text_color(dc: Handle, color: u32) -> u32 {
    unsafe { SetTextColor(dc, color) }
}
pub fn create_font(height: i32, weight: i32, italic: bool, face: &str) -> Handle {
    add_font(Description {
        height, weight: if weight == 0 { 400 } else { weight }, italic, underline: false, strike_out: false,
        char_set: 1, quality: 5, pitch_and_family: 0, face: face.into(),
    })
}
unsafe extern "win64" fn GetDIBits(
    _dc: Handle, handle: Handle, start: u32, lines: u32, bits: *mut u8, info: *mut u8, _usage: u32,
) -> i32 {
    let Some(b) = bitmap(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let header = &mut *(info as *mut Header);
    const BI_BITFIELDS: u32 = 3;
    if header.bpp == 0 {
        let compression = if matches!(b.bpp, 16 | 32) { BI_BITFIELDS } else { 0 };
        *header = Header { size: header.size, compression, ..Header::of(&b) };
        return b.height;
    }
    if header.compression == BI_BITFIELDS {
        // Tells which bits belong to which color.
        const MASKS_565: [u32; 3] = [0xf800, 0x07e0, 0x001f];
        let masks = if b.bpp == header.bpp {
            b.masks
        } else if header.bpp == 16 {
            MASKS_565
        } else {
            [0xff0000, 0xff00, 0xff]
        };
        (info.add(40) as *mut [u32; 3]).write_unaligned(masks);
    }
    header.image_size = (stride_of(header.width, header.bpp) * header.height.unsigned_abs() as usize) as u32;
    if header.bpp <= 8 {
        // The palette for the result: that of the bitmap, or shades of gray.
        let palette = b.palette.lock().unwrap().clone();
        let count = 1usize << header.bpp;
        let table = info.add(header.size as usize) as *mut u32;
        for i in 0..count {
            let color = if b.bpp == header.bpp { palette.get(i).copied() } else { None };
            table.add(i).write_unaligned(color.unwrap_or((i * 255 / (count - 1)) as u32 * 0x10101));
        }
    }
    if bits.is_null() {
        return b.height;
    }
    let Some((view, y)) = rows(info, bits, start, lines) else { return 0 };
    copy_all(&view, &b.view(), -y);
    view.height
}
unsafe extern "win64" fn SetDIBColorTable(dc: Handle, start: u32, n: u32, colors: *const u32) -> u32 {
    with(dc, 0, |dc| {
        let Target::Memory(_, b) = &dc.target else { return 0 };
        let mut palette = b.palette.lock().unwrap();
        let mut new = palette.to_vec();
        let mut count = 0;
        for i in 0..n as usize {
            if let Some(color) = new.get_mut(start as usize + i) {
                *color = colors.add(i).read_unaligned() & 0xffffff;
                count += 1;
            }
        }
        *palette = Arc::new(new);
        count
    })
}
unsafe extern "win64" fn GetDIBColorTable(dc: Handle, start: u32, n: u32, colors: *mut u32) -> u32 {
    with(dc, 0, |dc| {
        let Target::Memory(_, b) = &dc.target else { return 0 };
        let palette = b.palette.lock().unwrap().clone();
        let part = palette.iter().skip(start as usize).take(n as usize);
        part.enumerate().map(|(i, c)| colors.add(i).write_unaligned(*c)).count() as u32
    })
}

/// Copies pixels to a device context with a raster operation.
fn copy_to(dc: &Dc, c: &Canvas, to_rect: Rect, from: &View, from_rect: Rect, rop: u32) {
    const SRCCOPY: u8 = 0xcc;
    let rop = (rop >> 16) as u8;
    let copy = Copy { to: &c.view, to_rect, from, from_rect, clip: &c.clip };
    if rop == SRCCOPY {
        return copy.run(None);
    }
    copy.run(Some(&|x, y, s, d| combine(rop, dc.brush_color(x, y).unwrap_or(d), s, d)));
}
/// The source of a copy between device contexts, and its area.
fn source(dc: Handle, x: i32, y: i32, w: i32, h: i32) -> Option<(Canvas, Rect, u32)> {
    with(dc, None, |dc| {
        let c = dc.canvas(false)?;
        let area = c.area(x, y, w, h);
        Some((c, area, dc.state.background))
    })
}
/// Copies from one device context to the top left corner of another.
pub fn copy_picture(dc: Handle, width: i32, height: i32, from: Handle, x: i32, y: i32) -> bool {
    const SRCCOPY: u32 = 0xcc_0020;
    unsafe { BitBlt(dc, 0, 0, width, height, from, x, y, SRCCOPY) != 0 }
}
unsafe extern "win64" fn BitBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, rop: u32,
) -> Bool {
    StretchBlt(dc, x, y, w, h, from, from_x, from_y, w, h, rop)
}
/// Copies through a mask with one bit for each pixel. Where it is black, another operation counts, mostly "nothing".
unsafe extern "win64" fn MaskBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, mask: Handle, mask_x: i32,
    mask_y: i32, rop: u32,
) -> Bool {
    const WHITE: u32 = 0xff_ffff;
    const NOTHING: u32 = 0xaa;
    let front = rop & 0xff_ffff;
    if mask == 0 {
        return BitBlt(dc, x, y, w, h, from, from_x, from_y, front);
    }
    if rop >> 24 != NOTHING {
        gunnlod::once("suttung: MaskBlt only leaves out what the mask hides".into());
    }
    let mask_dc = CreateCompatibleDC(dc);
    let old = SelectObject(mask_dc, mask);
    let mut result = 1;
    // Neighbours with the same colour in the mask are copied together.
    for row in 0..h.max(0) {
        let mut start = 0;
        while start < w {
            let is_shown = GetPixel(mask_dc, mask_x + start, mask_y + row) & WHITE == WHITE;
            let same = |x: &i32| (GetPixel(mask_dc, mask_x + x, mask_y + row) & WHITE == WHITE) == is_shown;
            let end = start + (start..w).take_while(same).count().max(1) as i32;
            if is_shown {
                result &= BitBlt(dc, x + start, y + row, end - start, 1, from, from_x + start, from_y + row, front);
            }
            start = end;
        }
    }
    SelectObject(mask_dc, old);
    DeleteDC(mask_dc);
    result
}
unsafe extern "win64" fn StretchBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, from_w: i32, from_h: i32, rop: u32,
) -> Bool {
    let code = (rop >> 16) as u8;
    let uses_source = (code >> 2 ^ code) & 0x33 != 0;
    if !uses_source {
        return PatBlt(dc, x, y, w, h, rop);
    }
    // Before the target is locked, since both may be the same.
    let Some((mut from, from_rect, from_background)) = source(from, from_x, from_y, from_w, from_h) else { return 1 };
    draw(dc, |dc, c| {
        let to_rect = c.area(x, y, w, h);
        if from.monochrome && !c.monochrome {
            from.view.palette = Arc::new(vec![dc.state.text, dc.state.background]);
        }
        if c.monochrome && !from.monochrome {
            // White where the source has its background colour.
            let convert = |x, y, s: u32, d| {
                let s = if s & 0xffffff == from_background { 0xffffff } else { 0 };
                combine(code, dc.brush_color(x, y).unwrap_or(d), s, d)
            };
            return Copy { to: &c.view, to_rect, from: &from.view, from_rect, clip: &c.clip }.run(Some(&convert));
        }
        copy_to(dc, c, to_rect, &from.view, from_rect, rop);
    })
}
unsafe extern "win64" fn PatBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, rop: u32) -> Bool {
    draw(dc, |dc, c| {
        let r = c.area(x, y, w, h).normalized();
        match (rop >> 16) as u8 {
            0x00 => c.fill(r, 0),
            0xff => c.fill(r, 0xffffff),
            0x55 => c.change(r, |_, _, old| old ^ 0xffffff),
            code => c.paint(r, dc, code),
        }
    })
}
unsafe extern "win64" fn StretchDIBits(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from_x: i32, from_y: i32, from_w: i32, from_h: i32, bits: *mut u8,
    info: *const u8, _usage: u32, rop: u32,
) -> i32 {
    let Some((view, bottom_up)) = View::from_info(info, bits) else { return 0 };
    if bits.is_null() {
        return 0;
    }
    // The position in the picture counts from its first row in memory.
    let top = if bottom_up { view.height - from_y - from_h } else { from_y };
    let from_rect = Rect::new(from_x, top, from_x + from_w, top + from_h);
    let ok = draw(dc, |dc, c| copy_to(dc, c, c.area(x, y, w, h), &view, from_rect, rop));
    if ok != 0 { view.height } else { 0 }
}
unsafe extern "win64" fn SetDIBitsToDevice(
    dc: Handle, x: i32, y: i32, w: u32, h: u32, from_x: i32, from_y: i32, start: u32, lines: u32, bits: *mut u8,
    info: *const u8, _usage: u32,
) -> i32 {
    const SRCCOPY: u32 = 0xcc0020;
    let Some((whole, bottom_up)) = View::from_info(info, bits) else { return 0 };
    let Some((part, first)) = rows(info, bits, start, lines) else { return 0 };
    let (w, h) = (w as i32, h as i32);
    let top = if bottom_up { whole.height - from_y - h } else { from_y } - first;
    let from_rect = Rect::new(from_x, top, from_x + w, top + h);
    let ok = draw(dc, |dc, c| {
        let (x, y) = c.point(x, y); // the size is not scaled
        copy_to(dc, c, Rect::new(x, y, x + w, y + h), &part, from_rect, SRCCOPY)
    });
    if ok != 0 { part.height } else { 0 }
}
unsafe extern "win64" fn GdiAlphaBlend(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, from_w: i32, from_h: i32, blend: u32,
) -> Bool {
    let (constant, per_pixel) = (blend >> 16 & 0xff, blend >> 24 & 1 != 0);
    let Some((from, from_rect, _)) = source(from, from_x, from_y, from_w, from_h) else { return 0 };
    draw(dc, |_, c| {
        let f = |_, _, s: u32, d: u32| {
            if !per_pixel {
                return mix(d, s, constant);
            }
            // The colours are already multiplied by their alpha.
            let alpha = (s >> 24) * constant / 255;
            let part = |shift: u32| {
                let (s, d) = (s >> shift & 0xff, d >> shift & 0xff);
                ((s * constant + d * (255 - alpha) + 127) / 255).min(255) << shift
            };
            part(16) | part(8) | part(0) | (alpha + (d >> 24) * (255 - alpha) / 255) << 24
        };
        Copy { to: &c.view, to_rect: c.area(x, y, w, h), from: &from.view, from_rect, clip: &c.clip }.run(Some(&f));
    })
}
unsafe extern "win64" fn AlphaBlend(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, from_w: i32, from_h: i32, blend: u32,
) -> Bool {
    GdiAlphaBlend(dc, x, y, w, h, from, from_x, from_y, from_w, from_h, blend)
}
unsafe extern "win64" fn GdiTransparentBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, from_w: i32, from_h: i32, key: u32,
) -> Bool {
    let key = swap_color(key);
    let Some((from, from_rect, _)) = source(from, from_x, from_y, from_w, from_h) else { return 0 };
    draw(dc, |_, c| {
        let f = |_, _, s: u32, d: u32| if s & 0xffffff == key { d } else { s };
        Copy { to: &c.view, to_rect: c.area(x, y, w, h), from: &from.view, from_rect, clip: &c.clip }.run(Some(&f));
    })
}
unsafe extern "win64" fn TransparentBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, from_x: i32, from_y: i32, from_w: i32, from_h: i32, key: u32,
) -> Bool {
    GdiTransparentBlt(dc, x, y, w, h, from, from_x, from_y, from_w, from_h, key)
}

// --- Text ---

/// Text of the program with a length in units.
pub unsafe fn text_a(text: *const u8, len: i32) -> Vec<u16> {
    if text.is_null() || len <= 0 {
        return Vec::new();
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(text, len as usize)).encode_utf16().collect()
}
pub unsafe fn text_w(text: *const u16, len: i32) -> Vec<u16> {
    if text.is_null() || len <= 0 { Vec::new() } else { std::slice::from_raw_parts(text, len as usize).to_vec() }
}

/// Draws one line at a logical position, as the text alignment says.
pub fn text_out(dc: Handle, x: i32, y: i32, options: u32, area: Option<Rect>, text: &[u16], spacing: Option<&[i32]>) -> Bool {
    const ETO_OPAQUE: u32 = 2;
    const ETO_CLIPPED: u32 = 4;
    const TA_UPDATECP: u32 = 1;
    draw(dc, |dc, c| {
        let font = dc.state.font.1.clone();
        let extra = dc.state.extra;
        let widened: Option<Vec<i32>> =
            (spacing.is_none() && extra != 0).then(|| font.advances(text).iter().map(|w| w + extra).collect());
        let spacing = spacing.or(widened.as_deref());
        let width = spacing.map_or_else(|| font.width(text), |s| s.iter().take(text.len()).sum());
        let align = dc.state.align;
        let from_position = align & TA_UPDATECP != 0;
        let (x, y) = if from_position { dc.state.position } else { (x, y) };
        let (mut left, mut top) = c.point(x, y);
        match align & 6 {
            2 => left -= width,
            6 => left -= width / 2,
            _ => {}
        }
        match align & 24 {
            8 => top -= font.height(),
            24 => top -= font.ascent,
            _ => {}
        }
        if from_position && align & 6 != 6 {
            dc.state.position.0 += if align & 6 == 2 { -width } else { width };
        }
        let area = area.map(|r| c.rect(r).normalized());
        if let (Some(area), true) = (area, options & ETO_OPAQUE != 0) {
            c.fill(area, dc.state.background);
        }
        let clip = match area {
            Some(area) if options & ETO_CLIPPED != 0 => c.clip.intersect_rect(area),
            _ => c.clip.clone(),
        };
        if dc.state.opaque {
            let cell = Rect::new(left, top, left + width, top + font.height());
            let inside = clip.intersect_rect(cell).intersect_rect(c.view.rect());
            inside.rects().iter().for_each(|r| c.view.fill(*r, dc.state.background));
        }
        font.draw(&c.view, &clip, left, top, text, dc.state.text, spacing);
    })
}
unsafe extern "win64" fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, len: i32) -> Bool {
    text_out(dc, x, y, 0, None, &text_a(text, len), None)
}
unsafe extern "win64" fn TextOutW(dc: Handle, x: i32, y: i32, text: *const u16, len: i32) -> Bool {
    text_out(dc, x, y, 0, None, &text_w(text, len), None)
}
unsafe extern "win64" fn ExtTextOutA(
    dc: Handle, x: i32, y: i32, options: u32, area: *const Rect, text: *const u8, len: u32, spacing: *const i32,
) -> Bool {
    // One entry per byte. It only fits if each byte is a character.
    let units = text_a(text, len as i32);
    let spacing = (!spacing.is_null() && units.len() == len as usize).then(|| std::slice::from_raw_parts(spacing, len as usize));
    text_out(dc, x, y, options, area.as_ref().copied(), &units, spacing)
}
unsafe extern "win64" fn ExtTextOutW(
    dc: Handle, x: i32, y: i32, options: u32, area: *const Rect, text: *const u16, len: u32, spacing: *const i32,
) -> Bool {
    let units = text_w(text, len as i32);
    let spacing = (!spacing.is_null()).then(|| std::slice::from_raw_parts(spacing, len as usize));
    text_out(dc, x, y, options, area.as_ref().copied(), &units, spacing)
}

/// The size of a line of text.
pub fn text_size(dc: Handle, text: &[u16]) -> Option<(i32, i32)> {
    with(dc, None, |dc| {
        let font = &dc.state.font.1;
        Some((font.width(text) + dc.state.extra * text.len() as i32, font.height()))
    })
}
unsafe fn give_size(size: Option<(i32, i32)>, out: *mut Point) -> Bool {
    let Some(size) = size else { return 0 };
    *out = size;
    1
}
unsafe extern "win64" fn GetTextExtentPoint32A(dc: Handle, text: *const u8, len: i32, out: *mut Point) -> Bool {
    give_size(text_size(dc, &text_a(text, len)), out)
}
unsafe extern "win64" fn GetTextExtentPoint32W(dc: Handle, text: *const u16, len: i32, out: *mut Point) -> Bool {
    give_size(text_size(dc, &text_w(text, len)), out)
}
unsafe extern "win64" fn GetTextExtentPointA(dc: Handle, text: *const u8, len: i32, out: *mut Point) -> Bool {
    GetTextExtentPoint32A(dc, text, len, out)
}
unsafe extern "win64" fn GetTextExtentPointW(dc: Handle, text: *const u16, len: i32, out: *mut Point) -> Bool {
    GetTextExtentPoint32W(dc, text, len, out)
}
/// Also tells how many characters fit into a width, and where each one ends.
unsafe extern "win64" fn GetTextExtentExPointW(
    dc: Handle, text: *const u16, len: i32, room: i32, fits: *mut i32, ends: *mut i32, out: *mut Point,
) -> Bool {
    let text = text_w(text, len);
    let widths = with(dc, Vec::new(), |dc| dc.state.font.1.advances(&text));
    let mut end = 0;
    let mut count = 0;
    for (i, width) in widths.iter().enumerate() {
        end += width;
        if !fits.is_null() && end > room {
            break;
        }
        count += 1;
        if !ends.is_null() {
            *ends.add(i) = end;
        }
    }
    if !fits.is_null() {
        *fits = count;
    }
    give_size(text_size(dc, &text), out)
}
/// For each character: the room on the left of its ink, the width of that, and the room on the right.
unsafe fn abc_widths(dc: Handle, all: impl Iterator<Item = u16>, is_glyph: bool, out: *mut [i32; 3]) -> Bool {
    let widths = with(dc, Vec::new(), |dc| {
        let font = &dc.state.font.1;
        all.map(|c| font.ink(c, is_glyph)).map(|i| [i.left, i.width, i.advance - i.left - i.width]).collect()
    });
    std::ptr::copy_nonoverlapping(widths.as_ptr(), out, widths.len());
    !widths.is_empty() as Bool
}
unsafe extern "win64" fn GetCharABCWidthsW(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> Bool {
    abc_widths(dc, (first..=last).map(|c| c as u16), false, out)
}
unsafe extern "win64" fn GetCharABCWidthsA(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> Bool {
    GetCharABCWidthsW(dc, first, last, out)
}
/// By the numbers of glyphs: `count` of them after `first`, or those of a list.
unsafe extern "win64" fn GetCharABCWidthsI(dc: Handle, first: u32, count: u32, list: *const u16, out: *mut [i32; 3]) -> Bool {
    if list.is_null() {
        abc_widths(dc, (first..first + count).map(|c| c as u16), true, out)
    } else {
        abc_widths(dc, (0..count as usize).map(|i| *list.add(i)), true, out)
    }
}
#[repr(C)]
struct GlyphMetrics {
    width: u32,
    height: u32,
    origin: [i32; 2],
    advance: [i16; 2],
}
narrow::same!(GlyphMetrics);
/// Returns the size of the picture. The matrix is taken for the one that changes nothing.
unsafe extern "win64" fn GetGlyphOutlineW(
    dc: Handle, unit: u32, format: u32, metrics: *mut GlyphMetrics, room: u32, out: *mut u8, matrix: *const [u16; 8],
) -> u32 {
    const GDI_ERROR: u32 = u32::MAX;
    const METRICS: u32 = 0;
    const BITMAP: u32 = 1;
    const GLYPH_INDEX: u32 = 0x80;
    // Each number is a fraction and a whole part.
    const NO_CHANGE: [u16; 8] = [0, 1, 0, 0, 0, 0, 0, 1];
    if !matrix.is_null() && *matrix != NO_CHANGE {
        gunnlod::once("GetGlyphOutline cannot turn or stretch letters".into());
    }
    let Some(ink) = with(dc, None, |dc| Some(dc.state.font.1.ink(unit as u16, format & GLYPH_INDEX != 0))) else {
        return GDI_ERROR;
    };
    // The number of the steps between nothing and covered.
    let steps = match format & 0x7f {
        METRICS | BITMAP => 1,
        4 => 4,
        5 => 16,
        6 => 64,
        other => {
            gunnlod::once(format!("GetGlyphOutline: format {other} is missing"));
            return GDI_ERROR;
        }
    };
    if !metrics.is_null() {
        let (width, height) = (ink.width.max(1) as u32, ink.height.max(1) as u32);
        metrics.write(GlyphMetrics { width, height, origin: [ink.left, ink.top], advance: [ink.advance as i16, 0] });
    }
    if format & 0x7f == METRICS {
        return 0;
    }
    let (width, height) = (ink.width as usize, ink.height as usize);
    let row = if steps == 1 { width.div_ceil(32) * 4 } else { width.next_multiple_of(4) };
    let size = row * height;
    if out.is_null() || room == 0 {
        return size as u32;
    }
    if (room as usize) < size {
        return GDI_ERROR;
    }
    let picture = std::slice::from_raw_parts_mut(out, size);
    picture.fill(0);
    for (i, covered) in ink.coverage.iter().enumerate() {
        let (x, y) = (i % width, i / width);
        if steps > 1 {
            picture[y * row + x] = ((u32::from(*covered) * steps + 127) / 255) as u8;
        } else if *covered >= 128 {
            picture[y * row + x / 8] |= 0x80 >> (x % 8);
        }
    }
    size as u32
}
unsafe extern "win64" fn GetGlyphOutlineA(
    dc: Handle, unit: u32, format: u32, metrics: *mut GlyphMetrics, room: u32, out: *mut u8, matrix: *const [u16; 8],
) -> u32 {
    GetGlyphOutlineW(dc, unit, format, metrics, room, out, matrix)
}
unsafe extern "win64" fn GetCharWidth32W(dc: Handle, first: u32, last: u32, out: *mut i32) -> Bool {
    let text: Vec<u16> = (first..=last).map(|c| c as u16).collect();
    let widths = with(dc, Vec::new(), |dc| dc.state.font.1.advances(&text));
    std::ptr::copy_nonoverlapping(widths.as_ptr(), out, widths.len());
    !widths.is_empty() as Bool
}
unsafe extern "win64" fn GetCharWidth32A(dc: Handle, first: u32, last: u32, out: *mut i32) -> Bool {
    GetCharWidth32W(dc, first, last, out)
}
unsafe extern "win64" fn GetCharWidthW(dc: Handle, first: u32, last: u32, out: *mut i32) -> Bool {
    GetCharWidth32W(dc, first, last, out)
}
unsafe extern "win64" fn GetCharWidthA(dc: Handle, first: u32, last: u32, out: *mut i32) -> Bool {
    GetCharWidth32W(dc, first, last, out)
}

#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct TextMetric<T> {
    height: i32,
    ascent: i32,
    descent: i32,
    internal_leading: i32,
    external_leading: i32,
    average_width: i32,
    maximum_width: i32,
    weight: i32,
    overhang: i32,
    aspect: [i32; 2],
    /// First, last, default and break character.
    characters: [T; 4],
    italic: u8,
    underlined: u8,
    struck_out: u8,
    pitch_and_family: u8,
    char_set: u8,
}
narrow::same!(TextMetric<u8>, TextMetric<u16>);
fn metrics<T>(dc: Handle, characters: [T; 4]) -> Option<TextMetric<T>> {
    const VARIABLE_PITCH: u8 = 1;
    const VECTOR_AND_TRUETYPE: u8 = 6;
    let font = with(dc, None, |dc| Some(dc.state.font.1.clone()))?;
    let d = &font.description;
    let size = if d.height < 0 { -d.height } else { font.height() * 5 / 6 };
    let one = |c: char| font.width(&[c as u16]);
    Some(TextMetric {
        height: font.height(),
        ascent: font.ascent,
        descent: font.descent,
        internal_leading: (font.height() - size).max(0),
        external_leading: font.leading,
        average_width: one('x').max(1),
        maximum_width: one('W').max(font.height()),
        weight: d.weight,
        overhang: 0,
        aspect: [96; 2],
        characters,
        italic: d.italic as u8,
        underlined: d.underline as u8,
        struck_out: d.strike_out as u8,
        pitch_and_family: if font.monospace { 0x30 } else { 0x20 | VARIABLE_PITCH } | VECTOR_AND_TRUETYPE,
        char_set: d.char_set,
    })
}
unsafe extern "win64" fn GetTextMetricsA(dc: Handle, out: *mut TextMetric<u8>) -> Bool {
    metrics(dc, [0x20, 0xff, 0x1f, 0x20]).map(|m| out.write(m)).is_some() as Bool
}
unsafe extern "win64" fn GetTextMetricsW(dc: Handle, out: *mut TextMetric<u16>) -> Bool {
    metrics(dc, [0x20, 0xfffd, 0x1f, 0x20]).map(|m| out.write(m)).is_some() as Bool
}
/// OUTLINETEXTMETRIC: the usual numbers, more about the shape, and the offsets of four names that follow at the end.
unsafe fn outline_metrics<T: std::marker::Copy>(
    dc: Handle, room: u32, out: usize, characters: [T; 4], units: fn(&str) -> Vec<T>,
) -> u32 {
    let Some(m) = metrics(dc, characters) else { return 0 };
    let names = with(dc, None, |dc| {
        let d = &dc.state.font.1.description;
        let style = match (d.weight > 500, d.italic) {
            (false, false) => "Regular",
            (true, false) => "Bold",
            (false, true) => "Italic",
            (true, true) => "Bold Italic",
        };
        Some([d.face.clone(), d.face.clone(), style.into(), format!("{} {style}", d.face)])
    });
    let Some(names) = names else { return 0 };
    let names = names.map(|n| units(&(n + "\0")));
    let (usual, address) = (std::mem::size_of::<TextMetric<T>>(), if narrow::is_on() { 4 } else { 8 });
    // A byte for alignment and ten that classify the font come between the usual numbers and these.
    let more = (4 + usual + 1 + 10).next_multiple_of(4);
    const NUMBERS: usize = 31;
    let offsets = (more + NUMBERS * 4).next_multiple_of(address);
    let fixed = offsets + 4 * address;
    let size = fixed + names.iter().map(|n| std::mem::size_of_val(&n[..])).sum::<usize>();
    if out == 0 {
        return size as u32;
    }
    if (room as usize) < size {
        return 0;
    }
    std::ptr::write_bytes(out as *mut u8, 0, size);
    let size_em = m.height - m.internal_leading;
    let style = if m.weight > 500 { 0x20 } else { 0x40 } | (m.italic != 0) as i32;
    let part = |n: i32| size_em * n / 100;
    let numbers: [i32; NUMBERS] = [
        style, 0, 1, 0, 0, 2048, m.ascent, -m.descent, m.external_leading, part(70), part(50), 0, m.ascent, m.maximum_width, -m.descent,
        m.ascent, -m.descent, m.external_leading, 9, part(65), part(60), 0, part(15), part(65), part(60), 0, part(35), part(5).max(1),
        part(26), part(5).max(1), -part(10),
    ];
    (out as *mut u32).write_unaligned(size as u32);
    ((out + 4) as *mut TextMetric<T>).write_unaligned(m);
    ((out + more) as *mut [i32; NUMBERS]).write_unaligned(numbers);
    let mut at = fixed;
    for (i, name) in names.iter().enumerate() {
        std::ptr::copy_nonoverlapping(name.as_ptr(), (out + at) as *mut T, name.len());
        std::ptr::copy_nonoverlapping(at.to_le_bytes().as_ptr(), (out + offsets + i * address) as *mut u8, address);
        at += std::mem::size_of_val(&name[..]);
    }
    size as u32
}
unsafe extern "win64" fn GetOutlineTextMetricsA(dc: Handle, room: u32, out: usize) -> u32 {
    outline_metrics(dc, room, out, [0x20, 0xff, 0x1f, 0x20], |s| s.as_bytes().to_vec())
}
unsafe extern "win64" fn GetOutlineTextMetricsW(dc: Handle, room: u32, out: usize) -> u32 {
    outline_metrics(dc, room, out, [0x20u16, 0xfffd, 0x1f, 0x20], |s| s.encode_utf16().collect())
}
unsafe fn face<T: std::marker::Copy + Default>(dc: Handle, room: i32, out: *mut T, units: fn(&str) -> Vec<T>) -> i32 {
    let mut name = with(dc, Vec::new(), |dc| units(&dc.state.font.1.description.face));
    name.push(T::default());
    if !out.is_null() {
        name.truncate(room.max(1) as usize);
        *name.last_mut().unwrap() = T::default();
        std::ptr::copy_nonoverlapping(name.as_ptr(), out, name.len());
    }
    name.len() as i32
}
unsafe extern "win64" fn GetTextFaceA(dc: Handle, room: i32, out: *mut u8) -> i32 {
    face(dc, room, out, |s| s.as_bytes().to_vec())
}
unsafe extern "win64" fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32 {
    face(dc, room, out, |s| s.encode_utf16().collect())
}
#[repr(C)]
struct EnumLogFontEx<T> {
    log: LogFont<T>,
    full: [T; 64],
    style: [T; 32],
    script: [T; 32],
}
narrow::same!(EnumLogFontEx<u8>, EnumLogFontEx<u16>);
#[repr(C)]
struct NewTextMetricEx<T> {
    metric: TextMetric<T>,
    flags: u32,
    size_em: u32,
    cell_height: u32,
    avg_width: u32,
    signature: [u32; 6],
}
narrow::same!(NewTextMetricEx<u8>, NewTextMetricEx<u16>);
type EnumFontProc<T> = unsafe extern "win64" fn(*const EnumLogFontEx<T>, *const NewTextMetricEx<T>, u32, isize) -> i32;
unsafe fn enum_fonts<T: std::marker::Copy + Default + PartialEq>(
    dc: Handle, wanted: &str, callback: Option<EnumFontProc<T>>, param: isize, characters: [T; 4],
    units: fn(&str) -> Vec<T>,
) -> i32 {
    const TRUETYPE_FONTTYPE: u32 = 4;
    let Some(callback) = callback else { return 0 };
    let Some(metric) = metrics(dc, characters) else { return 0 };
    let families: Vec<&str> = if wanted.is_empty() {
        vec!["Tahoma", "Arial", "Segoe UI", "Courier New", "MS Shell Dlg"]
    } else {
        vec![wanted]
    };
    let mut last = 1;
    let copy_to = |dst: &mut [T], text: &str| {
        let limit = dst.len() - 1;
        dst.iter_mut().take(limit).zip(units(text)).for_each(|(to, from)| *to = from);
    };
    for name in families {
        let mut entry = EnumLogFontEx {
            log: LogFont::new(&Description::new(16, name), units(name).into_iter()),
            full: [T::default(); 64],
            style: [T::default(); 32],
            script: [T::default(); 32],
        };
        copy_to(&mut entry.full, name);
        copy_to(&mut entry.style, "Regular");
        copy_to(&mut entry.script, "Western");
        let tm = NewTextMetricEx {
            metric, flags: 0x40, size_em: 2048, cell_height: 16, avg_width: metric.average_width as u32,
            signature: [1, 0, 0, 0, 1, 0],
        };
        last = callback(&entry, &tm, TRUETYPE_FONTTYPE, param);
        if last == 0 {
            break;
        }
    }
    last
}
unsafe extern "win64" fn EnumFontFamiliesA(
    dc: Handle, family: *const i8, callback: Option<EnumFontProc<u8>>, param: isize,
) -> i32 {
    let wanted = if family.is_null() { String::new() } else { str_a(family) };
    enum_fonts(dc, &wanted, callback, param, [0x20, 0xff, 0x1f, 0x20], |s| s.as_bytes().to_vec())
}
unsafe extern "win64" fn EnumFontFamiliesW(
    dc: Handle, family: *const u16, callback: Option<EnumFontProc<u16>>, param: isize,
) -> i32 {
    let wanted = if family.is_null() { String::new() } else { str_w(family) };
    enum_fonts(dc, &wanted, callback, param, [0x20, 0xfffd, 0x1f, 0x20], |s| s.encode_utf16().collect())
}
unsafe extern "win64" fn EnumFontFamiliesExA(
    dc: Handle, log: *const LogFont<u8>, callback: Option<EnumFontProc<u8>>, param: isize, _flags: u32,
) -> i32 {
    let wanted = if log.is_null() { String::new() } else { (*log).describe(|s| String::from_utf8_lossy(s).into()).face };
    enum_fonts(dc, &wanted, callback, param, [0x20, 0xff, 0x1f, 0x20], |s| s.as_bytes().to_vec())
}
unsafe extern "win64" fn EnumFontFamiliesExW(
    dc: Handle, log: *const LogFont<u16>, callback: Option<EnumFontProc<u16>>, param: isize, _flags: u32,
) -> i32 {
    let wanted = if log.is_null() { String::new() } else { (*log).describe(String::from_utf16_lossy).face };
    enum_fonts(dc, &wanted, callback, param, [0x20, 0xfffd, 0x1f, 0x20], |s| s.encode_utf16().collect())
}

// --- Regions ---

const ERROR_REGION: i32 = 0;
fn complexity(r: &Region) -> i32 {
    match r.rects().len() {
        0 => 1, // NULLREGION
        1 => 2, // SIMPLEREGION
        _ => 3, // COMPLEXREGION
    }
}
pub fn add_region(r: Region) -> Handle {
    add(Object::Region(r))
}
/// The area of a region object.
pub fn region_from(handle: Handle) -> Option<Region> {
    region_of(handle)
}
/// Changes a region object and returns its new complexity.
pub fn set_region(handle: Handle, new: Region) -> i32 {
    match OBJECTS.lock().unwrap().0.get_mut(&handle) {
        Some(Object::Region(r)) => {
            *r = new;
            complexity(r)
        }
        _ => ERROR_REGION,
    }
}
unsafe extern "win64" fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Handle {
    add_region(Rect::new(left, top, right, bottom).normalized().into())
}
/// The corners stay sharp.
unsafe extern "win64" fn CreateRoundRectRgn(left: i32, top: i32, right: i32, bottom: i32, _w: i32, _h: i32) -> Handle {
    CreateRectRgn(left, top, right, bottom)
}
unsafe extern "win64" fn CreateRectRgnIndirect(r: *const Rect) -> Handle {
    add_region((*r).normalized().into())
}
unsafe extern "win64" fn SetRectRgn(region: Handle, left: i32, top: i32, right: i32, bottom: i32) -> Bool {
    (set_region(region, Rect::new(left, top, right, bottom).normalized().into()) != ERROR_REGION) as Bool
}
fn combined(a: &Region, b: impl FnOnce() -> Option<Region>, mode: i32) -> Option<Region> {
    let mut result = a.clone();
    match mode {
        1 => return Some(a.intersect(&b()?)),
        2 => result.add(&b()?),
        3 => {
            let b = b()?;
            result.subtract(&b);
            let mut rest = b;
            rest.subtract(a);
            result.add(&rest);
        }
        4 => result.subtract(&b()?),
        5 => {}
        _ => return None,
    }
    Some(result)
}
unsafe extern "win64" fn CombineRgn(to: Handle, a: Handle, b: Handle, mode: i32) -> i32 {
    let result = region_of(a).and_then(|a| combined(&a, || region_of(b), mode));
    result.map_or(ERROR_REGION, |r| set_region(to, r))
}
unsafe extern "win64" fn OffsetRgn(region: Handle, x: i32, y: i32) -> i32 {
    region_of(region).map_or(ERROR_REGION, |r| set_region(region, r.offset(x, y)))
}
unsafe extern "win64" fn EqualRgn(a: Handle, b: Handle) -> Bool {
    const RGN_XOR: i32 = 3;
    let difference = region_of(a).and_then(|a| combined(&a, || region_of(b), RGN_XOR));
    difference.is_some_and(|d| d.is_empty()) as Bool
}
unsafe extern "win64" fn GetRgnBox(region: Handle, out: *mut Rect) -> i32 {
    let Some(r) = region_of(region) else { return ERROR_REGION };
    *out = r.bounds();
    complexity(&r)
}
unsafe extern "win64" fn PtInRegion(region: Handle, x: i32, y: i32) -> Bool {
    region_of(region).is_some_and(|r| r.contains(x, y)) as Bool
}
unsafe extern "win64" fn FillRgn(dc: Handle, region: Handle, brush: Handle) -> Bool {
    let Some(r) = region_of(region) else { return 0 };
    r.rects().iter().all(|r| fill_rect(dc, *r, brush) != 0) as Bool
}

/// Changes the clipping. `None` stands for the whole area.
fn change_clip(dc: Handle, f: impl FnOnce(&mut Dc, Region) -> Option<Region>) -> i32 {
    with(dc, ERROR_REGION, |dc| {
        let whole = Region::from(Rect::new(-(1 << 27), -(1 << 27), 1 << 27, 1 << 27));
        let now = dc.state.clip.clone().unwrap_or(whole);
        dc.state.clip = f(dc, now);
        dc.state.clip.as_ref().map_or(2, complexity)
    })
}
/// From logical coordinates to those of the device context.
fn to_device(dc: &Dc, r: Rect) -> Rect {
    let s = &dc.state;
    let x = (s.viewport_extent.0, s.window_extent.0, -s.window_origin.0, s.viewport_origin.0);
    let y = (s.viewport_extent.1, s.window_extent.1, -s.window_origin.1, s.viewport_origin.1);
    Rect::new(scale(r.left, x), scale(r.top, y), scale(r.right, x), scale(r.bottom, y)).normalized()
}
unsafe extern "win64" fn SelectClipRgn(dc: Handle, region: Handle) -> i32 {
    const RGN_COPY: i32 = 5;
    ExtSelectClipRgn(dc, region, RGN_COPY)
}
unsafe extern "win64" fn ExtSelectClipRgn(dc: Handle, region: Handle, mode: i32) -> i32 {
    const RGN_COPY: i32 = 5;
    if region == 0 {
        return if mode == RGN_COPY { change_clip(dc, |_, _| None) } else { ERROR_REGION };
    }
    let Some(r) = region_of(region) else { return ERROR_REGION };
    change_clip(dc, |_, now| if mode == RGN_COPY { Some(r) } else { combined(&now, || Some(r), mode) })
}
unsafe extern "win64" fn IntersectClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32 {
    change_clip(dc, |dc, now| Some(now.intersect_rect(to_device(dc, Rect::new(left, top, right, bottom)))))
}
unsafe extern "win64" fn ExcludeClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32 {
    change_clip(dc, |dc, mut now| {
        now.subtract_rect(to_device(dc, Rect::new(left, top, right, bottom)));
        Some(now)
    })
}
unsafe extern "win64" fn GetClipRgn(dc: Handle, region: Handle) -> i32 {
    match with(dc, None, |dc| Some(dc.state.clip.clone())) {
        None => -1,
        Some(None) => 0,
        Some(Some(clip)) => (set_region(region, clip) != ERROR_REGION) as i32,
    }
}
/// The visible part in logical coordinates.
fn visible_part(dc: &mut Dc) -> Region {
    let Some((origin, visible, _)) = dc.surface(false) else { return crate::cocoa::screen().into() };
    let mut visible = visible.offset(-origin.0, -origin.1);
    if let Some(own) = &dc.state.clip {
        visible = visible.intersect(own);
    }
    let s = &dc.state;
    visible.offset(s.window_origin.0 - s.viewport_origin.0, s.window_origin.1 - s.viewport_origin.1)
}
unsafe extern "win64" fn GetClipBox(dc: Handle, out: *mut Rect) -> i32 {
    with(dc, ERROR_REGION, |dc| {
        let visible = visible_part(dc);
        *out = visible.bounds();
        complexity(&visible)
    })
}
unsafe extern "win64" fn PtVisible(dc: Handle, x: i32, y: i32) -> Bool {
    with(dc, 0, |dc| visible_part(dc).contains(x, y) as Bool)
}
unsafe extern "win64" fn RectVisible(dc: Handle, r: *const Rect) -> Bool {
    with(dc, 0, |dc| !visible_part(dc).intersect_rect(*r).is_empty() as Bool)
}

/// Also clipped by other windows of the program, in coordinates of the screen.
unsafe extern "win64" fn GetRandomRgn(dc: Handle, region: Handle, what: i32) -> i32 {
    const SYSRGN: i32 = 4;
    if what != SYSRGN {
        return fail(ERROR_INVALID_PARAMETER, -1);
    }
    let visible = with(dc, None, |dc| {
        let window = match &dc.target {
            Target::Window(w) => Some(w.hwnd),
            _ => None,
        };
        let visible = dc.surface(false).map(|(origin, visible, _)| visible.offset(-origin.0, -origin.1));
        Some((window, visible.unwrap_or_else(|| crate::cocoa::screen().into())))
    });
    let Some((window, visible)) = visible else { return -1 };
    // The lock of the device context must be free here, as user32 has its own.
    let (x, y) = window.map_or((0, 0), user32::paint::origin_on_screen);
    if set_region(region, visible.offset(x, y)) == ERROR_REGION { -1 } else { 1 }
}
/// RGNDATA: a header with the length of itself, the kind, how many rectangles follow, their size and the bounds.
unsafe extern "win64" fn GetRegionData(region: Handle, room: u32, out: *mut u8) -> u32 {
    const HEADER_LENGTH: u32 = 32;
    const RDH_RECTANGLES: u32 = 1;
    let Some(r) = region_of(region) else { return 0 };
    let size = r.rects().len() as u32 * size_of::<Rect>() as u32;
    if out.is_null() {
        return HEADER_LENGTH + size;
    }
    if room < HEADER_LENGTH + size {
        return 0;
    }
    (out as *mut [u32; 4]).write_unaligned([HEADER_LENGTH, RDH_RECTANGLES, r.rects().len() as u32, size]);
    (out.add(16) as *mut Rect).write_unaligned(r.bounds());
    let rects = r.rects();
    std::ptr::copy_nonoverlapping(rects.as_ptr() as *const u8, out.add(HEADER_LENGTH as usize), size as usize);
    HEADER_LENGTH + size
}
unsafe extern "win64" fn RectInRegion(region: Handle, r: *const Rect) -> Bool {
    region_of(region).is_some_and(|region| !region.intersect_rect((*r).normalized()).is_empty()) as Bool
}

// --- Palettes, which screens with all colours do not have ---

unsafe extern "win64" fn CreatePalette(_palette: usize) -> Handle {
    0
}
unsafe extern "win64" fn SelectPalette(_dc: Handle, _palette: Handle, _background: Bool) -> Handle {
    0
}
unsafe extern "win64" fn RealizePalette(_dc: Handle) -> u32 {
    0
}
unsafe extern "win64" fn GetSystemPaletteEntries(_dc: Handle, _start: u32, _count: u32, _out: usize) -> u32 {
    0
}

// --- OpenGL, which does not exist here yet ---

unsafe extern "win64" fn ChoosePixelFormat(_dc: Handle, _wanted: usize) -> i32 {
    0
}
unsafe extern "win64" fn SetPixelFormat(_dc: Handle, _format: i32, _description: usize) -> Bool {
    0
}
unsafe extern "win64" fn GetPixelFormat(_dc: Handle) -> i32 {
    0
}
unsafe extern "win64" fn DescribePixelFormat(_dc: Handle, _format: i32, _size: u32, _out: usize) -> i32 {
    0
}
unsafe extern "win64" fn SwapBuffers(_dc: Handle) -> Bool {
    0
}
