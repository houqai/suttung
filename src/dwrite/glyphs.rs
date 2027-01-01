//! Shapes of glyphs, as pictures and as outlines. Core Text has them as paths, which Core Graphics fills.
//!
//! Nothing is fitted to the pixels. The three parts of a ClearType pixel all get the same coverage.
use super::fonts::{Face, Font};
use super::*;
use std::ptr::null;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point { x: f64, y: f64 }
#[repr(C)]
struct Box { x: f64, y: f64, width: f64, height: f64 }
#[repr(C)]
struct Affine { a: f64, b: f64, c: f64, d: f64, x: f64, y: f64 }
#[repr(C)]
struct Element { kind: i32, points: *const Point }
extern "C" {
    fn CTFontCreatePathForGlyph(font: Raw, glyph: u16, matrix: *const Affine) -> Raw;
    fn CGPathCreateMutable() -> Raw;
    fn CGPathAddPath(to: Raw, matrix: *const Affine, path: Raw);
    fn CGPathIsEmpty(path: Raw) -> bool;
    fn CGPathGetPathBoundingBox(path: Raw) -> Box;
    fn CGPathApply(path: Raw, info: *mut std::ffi::c_void, f: extern "C" fn(*mut std::ffi::c_void, *const Element));
    fn CGColorSpaceCreateDeviceGray() -> Raw;
    fn CGBitmapContextCreate(data: *mut u8, w: usize, h: usize, bits: usize, stride: usize, space: Raw, info: u32) -> Raw;
    fn CGContextSetGrayFillColor(context: Raw, gray: f64, alpha: f64);
    fn CGContextSetShouldAntialias(context: Raw, on: bool);
    fn CGContextTranslateCTM(context: Raw, x: f64, y: f64);
    fn CGContextAddPath(context: Raw, path: Raw);
    fn CGContextFillPath(context: Raw);
}

/// DWRITE_GLYPH_RUN
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Run {
    face: This<Face>,
    size: f32,
    count: u32,
    ids: *const u16,
    advances: *const f32,
    offsets: *const [f32; 2],
    sideways: i32,
    level: u32,
}
narrow::shape!(Run {
    face: This<Face>, size: f32, count: u32, ids: *const u16, advances: *const f32, offsets: *const [f32; 2],
    sideways: i32, level: u32,
});

/// The outline of all glyphs together. In it, y grows upwards, as Core Graphics has it.
/// The matrix is for coordinates that grow downwards.
unsafe fn outline(font: &Font, run: &Run, scale: f32, matrix: [f32; 6]) -> Owned {
    let whole = Owned(CGPathCreateMutable());
    let [m11, m12, m21, m22, dx, dy] = matrix.map(f64::from);
    let scale = f64::from(scale);
    // The native font has the size at which one unit of its design is one point.
    let size = f64::from(run.size) * scale / font.units();
    let mut pen = 0.0;
    for i in 0..run.count as usize {
        let id = *run.ids.add(i);
        let advance = match run.advances.is_null() {
            true => font.advance(id) * size,
            false => f64::from(*run.advances.add(i)) * scale,
        };
        let [along, up] = if run.offsets.is_null() { [0.0; 2] } else { *run.offsets.add(i) };
        let is_backwards = run.level & 1 != 0;
        if is_backwards {
            pen -= advance;
        }
        let along = f64::from(if is_backwards { -along } else { along });
        let (x, y) = (pen + along * scale, -f64::from(up) * scale);
        let place = Affine {
            a: m11 * size, b: -m12 * size, c: -m21 * size, d: m22 * size,
            x: m11 * x + m21 * y + dx, y: -(m12 * x + m22 * y + dy),
        };
        let glyph = Owned(CTFontCreatePathForGlyph(font.native.0, id, &place));
        if !glyph.0.is_null() {
            CGPathAddPath(whole.0, null(), glyph.0);
        }
        if !is_backwards {
            pen += advance;
        }
    }
    whole
}

struct Analysis {
    path: Owned,
    /// Left, top, right and bottom.
    bounds: [i32; 4],
    is_aliased: bool,
}
impl Class for Analysis {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x7d97dbf7, 0xe085, 0x42d4, 0x81e3_6a883bded118);
        gunnlod::interfaces!(Analysis, "IDWriteGlyphRunAnalysis"; [ID] { TextureBounds Texture BlendParams })
    }
}
pub(super) unsafe extern "win64" fn CreateGlyphRunAnalysis(
    _: This<Factory>, run: narrow::List<Run>, scale: f32, matrix: *const [f32; 6], mode: u32, _measuring: u32,
    x: f32, y: f32, out: *mut usize,
) -> u32 {
    const ALIASED: u32 = 1;
    if out.is_null() { return E_POINTER }
    *out = 0;
    if run.is_null() { return E_INVALIDARG }
    let run = run.read();
    let Some(face) = run.face.get() else { return E_INVALIDARG };
    if run.ids.is_null() && run.count != 0 || !(scale > 0.0) { return E_INVALIDARG }
    if run.sideways != 0 {
        gunnlod::once("DirectWrite: sideways glyphs are not supported".into());
        return E_NOTIMPL;
    }
    let mut matrix = if matrix.is_null() { [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] } else { *matrix };
    matrix[4] += x * scale;
    matrix[5] += y * scale;
    let path = outline(&face.0, &run, scale, matrix);
    let mut bounds = [0; 4];
    if !CGPathIsEmpty(path.0) {
        let Box { x, y, width, height } = CGPathGetPathBoundingBox(path.0);
        bounds = [x.floor() as i32, (-y - height).floor() as i32, (x + width).ceil() as i32, (-y).ceil() as i32];
    }
    Ref::new(Analysis { path, bounds, is_aliased: mode == ALIASED }).give_to(out);
    S_OK
}
/// Glyphs without smoothing only have the texture with one byte for a pixel, the others only that with three.
const ONE_BYTE: u32 = 0;
unsafe extern "win64" fn TextureBounds(this: This<Analysis>, kind: u32, out: *mut [i32; 4]) -> u32 {
    if out.is_null() { return E_POINTER }
    if kind > 1 { return E_INVALIDARG }
    *out = if (kind == ONE_BYTE) == this.is_aliased { this.bounds } else { [0; 4] };
    S_OK
}
unsafe extern "win64" fn Texture(this: This<Analysis>, kind: u32, area: *const [i32; 4], out: *mut u8, room: u32) -> u32 {
    if area.is_null() || out.is_null() { return E_POINTER }
    let [left, top, right, bottom] = *area;
    if kind > 1 || right < left || bottom < top { return E_INVALIDARG }
    let (width, height) = (right.wrapping_sub(left) as u32 as usize, bottom.wrapping_sub(top) as u32 as usize);
    let bytes = if kind == ONE_BYTE { 1 } else { 3 };
    if width.saturating_mul(height).saturating_mul(bytes) > room as usize { return SMALL_BUFFER }
    if width == 0 || height == 0 { return S_OK }
    let mut coverage = vec![0u8; width * height];
    if (kind == ONE_BYTE) == this.is_aliased {
        let space = Owned(CGColorSpaceCreateDeviceGray());
        let context = Owned(CGBitmapContextCreate(coverage.as_mut_ptr(), width, height, 8, width, space.0, 0));
        if context.0.is_null() { return E_FAIL }
        CGContextSetGrayFillColor(context.0, 1.0, 1.0);
        CGContextSetShouldAntialias(context.0, !this.is_aliased);
        CGContextTranslateCTM(context.0, -f64::from(left), f64::from(bottom));
        CGContextAddPath(context.0, this.path.0);
        CGContextFillPath(context.0);
    }
    for (i, value) in coverage.iter().enumerate() {
        std::ptr::write_bytes(out.add(i * bytes), *value, bytes);
    }
    S_OK
}
unsafe extern "win64" fn BlendParams(
    _: This<Analysis>, params: This<Params>, gamma: *mut f32, contrast: *mut f32, level: *mut f32,
) -> u32 {
    if gamma.is_null() || contrast.is_null() || level.is_null() { return E_POINTER }
    let Some(params) = params.get() else { return E_INVALIDARG };
    (*gamma, *contrast, *level) = (params.gamma, params.contrast, params.level);
    S_OK
}

// --- Outlines ---

type Elements = Vec<(i32, [Point; 3])>;
extern "C" fn collect(all: *mut std::ffi::c_void, element: *const Element) {
    unsafe {
        let all = all as *mut Elements;
        let Element { kind, points } = *element;
        let mut own = [Point::default(); 3];
        let count = [1, 1, 2, 3, 0][kind as usize];
        for (i, p) in own.iter_mut().enumerate().take(count) {
            *p = *points.add(i);
        }
        (*all).push((kind, own));
    }
}
pub(super) unsafe extern "win64" fn GetGlyphRunOutline(
    this: This<Face>, size: f32, ids: *const u16, advances: *const f32, offsets: *const [f32; 2], count: u32,
    sideways: i32, is_backwards: i32, sink: usize,
) -> u32 {
    // The methods of ID2D1SimplifiedGeometrySink. A point is two floats in one register.
    type Mode = unsafe extern "win64" fn(usize, u32);
    type Begin = unsafe extern "win64" fn(usize, u64, u32);
    type Add = unsafe extern "win64" fn(usize, *const f32, u32);
    const WINDING: u32 = 1;
    const FILLED: u32 = 0;
    const CLOSED: u32 = 1;
    if sink == 0 || ids.is_null() && count != 0 { return E_INVALIDARG }
    if sideways != 0 { return E_NOTIMPL }
    let run = Run { face: this, size, count, ids, advances, offsets, sideways, level: is_backwards as u32 & 1 };
    let path = outline(&this.0, &run, 1.0, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let mut elements = Elements::new();
    CGPathApply(path.0, (&raw mut elements).cast(), collect);

    let fill: Mode = narrow::method(sink, 3);
    let begin: Begin = narrow::method(sink, 5);
    let lines: Add = narrow::method(sink, 6);
    let curves: Add = narrow::method(sink, 7);
    let end: Mode = narrow::method(sink, 8);
    fill(sink, WINDING);
    let (mut now, mut is_open) = (Point::default(), false);
    let flat = |p: Point| [p.x as f32, -p.y as f32];
    for (kind, p) in elements {
        match kind {
            0 => {
                if is_open { end(sink, CLOSED) }
                let [x, y] = flat(p[0]);
                begin(sink, u64::from(x.to_bits()) | u64::from(y.to_bits()) << 32, FILLED);
                (now, is_open) = (p[0], true);
            }
            1 => {
                lines(sink, flat(p[0]).as_ptr(), 1);
                now = p[0];
            }
            2 | 3 => {
                // Both handles of a curve with one are two thirds of the way to it.
                let near = |from: Point| Point { x: from.x + (p[0].x - from.x) * 2.0 / 3.0, y: from.y + (p[0].y - from.y) * 2.0 / 3.0 };
                let [a, b, to] = if kind == 2 { [near(now), near(p[1]), p[1]] } else { p };
                let points = [flat(a), flat(b), flat(to)].concat();
                curves(sink, points.as_ptr(), 1);
                now = to;
            }
            _ => {
                if std::mem::take(&mut is_open) { end(sink, CLOSED) }
            }
        }
    }
    if is_open { end(sink, CLOSED) }
    S_OK
}

// --- How text is smoothed ---

struct Params { gamma: f32, contrast: f32, level: f32, geometry: u32, mode: u32 }
impl Class for Params {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x2f0da53a, 0x2add, 0x47cd, 0x82ee_d9ec34688e75);
        gunnlod::interfaces!(Params, "IDWriteRenderingParams"; [ID] { Gamma Contrast Level Geometry Mode })
    }
}
unsafe extern "win64" fn Gamma(this: This<Params>) -> f32 { this.gamma }
unsafe extern "win64" fn Contrast(this: This<Params>) -> f32 { this.contrast }
unsafe extern "win64" fn Level(this: This<Params>) -> f32 { this.level }
unsafe extern "win64" fn Geometry(this: This<Params>) -> u32 { this.geometry }
unsafe extern "win64" fn Mode(this: This<Params>) -> u32 { this.mode }

/// The values of a screen that nobody has tuned.
pub(super) unsafe extern "win64" fn CreateRenderingParams(_: This<Factory>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Params { gamma: 1.8, contrast: 0.5, level: 1.0, geometry: 1, mode: 0 }).give_to(out);
    S_OK
}
pub(super) unsafe extern "win64" fn CreateMonitorRenderingParams(this: This<Factory>, _monitor: usize, out: *mut usize) -> u32 {
    CreateRenderingParams(this, out)
}
pub(super) unsafe extern "win64" fn CreateCustomRenderingParams(
    _: This<Factory>, gamma: f32, contrast: f32, level: f32, geometry: u32, mode: u32, out: *mut usize,
) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if !(gamma > 0.0 && gamma <= 256.0 && contrast >= 0.0 && level >= 0.0) || geometry > 2 || mode > 6 { return E_INVALIDARG }
    Ref::new(Params { gamma, contrast, level, geometry, mode }).give_to(out);
    S_OK
}
pub(super) unsafe extern "win64" fn GetRecommendedRenderingMode(
    _: This<Face>, _size: f32, _scale: f32, _measuring: u32, _params: usize, out: *mut u32,
) -> u32 {
    const NATURAL_SYMMETRIC: u32 = 5;
    if out.is_null() { return E_POINTER }
    *out = NATURAL_SYMMETRIC;
    S_OK
}
