//! Fonts and text, through CoreText.
//!
//! As in GDI, each character has a width in whole pixels, and there is no kerning.
use super::bitmap::View;
use super::region::{Rect, Region};
use crate::cocoa::{CFRelease, CgPoint, CgRect};
use std::ffi::c_void;

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgSize {
    width: f64,
    height: f64,
}
#[link(name = "CoreText", kind = "framework")]
#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
#[allow(clashing_extern_declarations)] // `dwrite` has a rectangle of its own, with the same fields
extern "C" {
    fn CFStringCreateWithCharacters(allocator: Ref, text: *const u16, len: isize) -> Ref;
    fn CTFontCreateWithName(name: Ref, size: f64, matrix: Ref) -> Ref;
    fn CTFontCreateCopyWithSymbolicTraits(font: Ref, size: f64, matrix: Ref, value: u32, mask: u32) -> Ref;
    fn CTFontCreateForString(font: Ref, text: Ref, range: CfRange) -> Ref;
    fn CTFontGetAscent(font: Ref) -> f64;
    fn CTFontGetBoundingRectsForGlyphs(
        font: Ref, orientation: u32, glyphs: *const u16, boxes: *mut CgRect, count: isize,
    ) -> CgRect;
    fn CTFontManagerRegisterGraphicsFont(font: Ref, error: *mut Ref) -> bool;
    fn CTFontManagerUnregisterGraphicsFont(font: Ref, error: *mut Ref) -> bool;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CGDataProviderCreateWithCFData(data: Ref) -> Ref;
    fn CGFontCreateWithDataProvider(provider: Ref) -> Ref;
    fn CTFontGetDescent(font: Ref) -> f64;
    fn CTFontGetLeading(font: Ref) -> f64;
    fn CTFontGetSymbolicTraits(font: Ref) -> u32;
    fn CTFontGetGlyphsForCharacters(font: Ref, text: *const u16, glyphs: *mut u16, count: isize) -> bool;
    fn CTFontGetAdvancesForGlyphs(
        font: Ref, orientation: u32, glyphs: *const u16, advances: *mut CgSize, count: isize,
    ) -> f64;
    fn CTFontDrawGlyphs(font: Ref, glyphs: *const u16, at: *const CgPoint, count: usize, context: Ref);
    fn CGColorSpaceCreateDeviceGray() -> Ref;
    fn CGBitmapContextCreate(
        data: *mut u8, width: usize, height: usize, bits: usize, stride: usize, space: Ref, info: u32,
    ) -> Ref;
    fn CGContextSetGrayFillColor(context: Ref, gray: f64, alpha: f64);
    fn CGContextSetShouldAntialias(context: Ref, on: bool);
}
#[repr(C)]
struct CfRange {
    start: isize,
    len: isize,
}
const ITALIC: u32 = 1;
const BOLD: u32 = 2;
const MONOSPACE: u32 = 1 << 10;

/// A font that the program has brought along. Only this process can use it, by its name.
pub struct OwnFont(Ref);
// These never change.
unsafe impl Send for OwnFont {}
impl OwnFont {
    /// Copies the contents of a font file. Returns None if macOS cannot read it.
    pub fn new(data: &[u8]) -> Option<OwnFont> {
        unsafe {
            let data = CFDataCreate(std::ptr::null(), data.as_ptr(), data.len() as isize);
            let provider = CGDataProviderCreateWithCFData(data);
            CFRelease(data);
            if provider.is_null() {
                return None;
            }
            let font = CGFontCreateWithDataProvider(provider);
            CFRelease(provider);
            if font.is_null() {
                return None;
            }
            // This fails if a font of the same name is there already, which then serves as well.
            CTFontManagerRegisterGraphicsFont(font, std::ptr::null_mut());
            Some(OwnFont(font))
        }
    }
}
impl Drop for OwnFont {
    fn drop(&mut self) {
        unsafe {
            CTFontManagerUnregisterGraphicsFont(self.0, std::ptr::null_mut());
            CFRelease(self.0);
        }
    }
}

/// A font as the program asked for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    /// Negative: the size of the letters. Positive: of a whole line.
    pub height: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
    pub strike_out: bool,
    pub char_set: u8,
    pub quality: u8,
    pub pitch_and_family: u8,
    pub face: String,
}
impl Description {
    pub fn new(height: i32, face: &str) -> Description {
        Description {
            height, weight: 400, italic: false, underline: false, strike_out: false, char_set: 0, quality: 0,
            pitch_and_family: 0, face: face.into(),
        }
    }
    /// The font of macOS to use.
    fn native_face(&self) -> &str {
        const FIXED_PITCH: u8 = 1;
        const FF_ROMAN: u8 = 0x10;
        const FF_MODERN: u8 = 0x30;
        match self.face.to_ascii_lowercase().as_str() {
            "consolas" | "lucida console" | "cascadia mono" | "cascadia code" => "Menlo",
            "fixedsys" | "terminal" | "courier" => "Courier New",
            "ms shell dlg" | "ms shell dlg 2" | "ms sans serif" | "system" => "Tahoma",
            "segoe ui" => "Helvetica Neue",
            "ms serif" | "times" => "Times New Roman",
            "calibri" => "Helvetica",
            "" if self.pitch_and_family & 3 == FIXED_PITCH || self.pitch_and_family & 0xf0 == FF_MODERN => "Courier New",
            "" if self.pitch_and_family & 0xf0 == FF_ROMAN => "Times New Roman",
            "" => "Arial",
            _ => &self.face,
        }
    }
}

/// The picture of one character. One byte for each pixel tells how much of it is covered.
pub struct Ink {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub advance: i32,
    pub coverage: Vec<u8>,
}

pub struct Font {
    pub description: Description,
    native: Ref,
    pub ascent: i32,
    pub descent: i32,
    pub leading: i32,
    pub monospace: bool,
}
// CoreText fonts never change.
unsafe impl Send for Font {}
unsafe impl Sync for Font {}

struct Glyph {
    /// None stands for the font itself.
    fallback: Option<Ref>,
    glyph: u16,
    advance: i32,
}

unsafe fn string(text: &[u16]) -> Ref {
    CFStringCreateWithCharacters(std::ptr::null(), text.as_ptr(), text.len() as isize)
}

impl Font {
    pub fn new(description: Description) -> Font {
        const FW_SEMIBOLD: i32 = 600;
        const DEFAULT_SIZE: f64 = 12.0;
        let face: Vec<u16> = description.native_face().encode_utf16().collect();
        let traits = if description.weight >= FW_SEMIBOLD { BOLD } else { 0 } | if description.italic { ITALIC } else { 0 };
        let create = |size: f64| unsafe {
            let name = string(&face);
            let plain = CTFontCreateWithName(name, size, std::ptr::null());
            CFRelease(name);
            if traits == 0 {
                return plain;
            }
            let styled = CTFontCreateCopyWithSymbolicTraits(plain, size, std::ptr::null(), traits, traits);
            if styled.is_null() {
                return plain; // the family has no such style
            }
            CFRelease(plain);
            styled
        };
        let size = match description.height {
            0 => DEFAULT_SIZE,
            h if h < 0 => -f64::from(h),
            h => unsafe {
                const PROBE: f64 = 100.0;
                let probe = create(PROBE);
                let line = CTFontGetAscent(probe) + CTFontGetDescent(probe);
                CFRelease(probe);
                f64::from(h) * PROBE / line
            },
        };
        let native = create(size);
        unsafe {
            let ascent = CTFontGetAscent(native).round() as i32;
            Font {
                ascent,
                // Together they are exactly the height that was asked for.
                descent: match description.height {
                    h if h > 0 => h - ascent,
                    _ => CTFontGetDescent(native).round() as i32,
                },
                leading: CTFontGetLeading(native).round() as i32,
                monospace: CTFontGetSymbolicTraits(native) & MONOSPACE != 0,
                description,
                native,
            }
        }
    }
    pub fn height(&self) -> i32 {
        self.ascent + self.descent
    }

    fn glyphs(&self, text: &[u16]) -> Vec<Glyph> {
        let mut glyphs = vec![0u16; text.len()];
        let mut advances = vec![CgSize::default(); text.len()];
        let count = text.len() as isize;
        unsafe {
            CTFontGetGlyphsForCharacters(self.native, text.as_ptr(), glyphs.as_mut_ptr(), count);
            CTFontGetAdvancesForGlyphs(self.native, 0, glyphs.as_ptr(), advances.as_mut_ptr(), count);
        }
        let mut list = Vec::with_capacity(text.len());
        for (i, &unit) in text.iter().enumerate() {
            let second_half = (0xdc00..0xe000).contains(&unit);
            let mut glyph = Glyph { fallback: None, glyph: glyphs[i], advance: advances[i].width.round() as i32 };
            if second_half || unit < 0x20 {
                glyph = Glyph { fallback: None, glyph: 0, advance: 0 };
            } else if glyph.glyph == 0 {
                // Another font may have it.
                let len = if (0xd800..0xdc00).contains(&unit) { 2 } else { 1 };
                let character = &text[i..(i + len).min(text.len())];
                let (mut found, mut advance) = ([0u16; 2], [CgSize::default(); 2]);
                unsafe {
                    let s = string(character);
                    let len = character.len() as isize;
                    let font = CTFontCreateForString(self.native, s, CfRange { start: 0, len });
                    CFRelease(s);
                    CTFontGetGlyphsForCharacters(font, character.as_ptr(), found.as_mut_ptr(), len);
                    CTFontGetAdvancesForGlyphs(font, 0, found.as_ptr(), advance.as_mut_ptr(), 1);
                    glyph = Glyph { fallback: Some(font), glyph: found[0], advance: advance[0].width.round() as i32 };
                }
            }
            list.push(glyph);
        }
        list
    }

    /// Where the ink of a character is, in whole pixels: from the pen to its left, from the line up to its top,
    /// its width and its height, and how far the pen moves. `is_glyph` means that it is the number of a glyph.
    pub fn ink(&self, unit: u16, is_glyph: bool) -> Ink {
        let glyph = if is_glyph { self.glyph_by_number(unit) } else { self.glyphs(&[unit]).remove(0) };
        let mut ink = CgRect::default();
        unsafe {
            if glyph.glyph != 0 {
                CTFontGetBoundingRectsForGlyphs(glyph.fallback.unwrap_or(self.native), 0, &glyph.glyph, &mut ink, 1);
            }
        }
        let CgRect { x, y, width, height } = ink;
        let mut result = Ink { left: 0, top: 0, width: 0, height: 0, advance: glyph.advance, coverage: Vec::new() };
        if width > 0.0 && height > 0.0 {
            let (left, bottom) = (x.floor() as i32, y.floor() as i32);
            result.left = left;
            result.top = (y + height).ceil() as i32;
            result.width = (x + width).ceil() as i32 - left;
            result.height = result.top - bottom;
            result.coverage = vec![0; (result.width * result.height) as usize];
            unsafe {
                let space = CGColorSpaceCreateDeviceGray();
                let (w, h) = (result.width as usize, result.height as usize);
                let context = CGBitmapContextCreate(result.coverage.as_mut_ptr(), w, h, 8, w, space, 0);
                CGContextSetGrayFillColor(context, 1.0, 1.0);
                let at = CgPoint { x: f64::from(-left), y: f64::from(-bottom) };
                CTFontDrawGlyphs(glyph.fallback.unwrap_or(self.native), &glyph.glyph, &at, 1, context);
                CFRelease(context);
                CFRelease(space);
            }
        }
        if let Some(font) = glyph.fallback {
            unsafe { CFRelease(font) };
        }
        result
    }
    fn glyph_by_number(&self, glyph: u16) -> Glyph {
        let mut advance = CgSize::default();
        unsafe { CTFontGetAdvancesForGlyphs(self.native, 0, &glyph, &mut advance, 1) };
        Glyph { fallback: None, glyph, advance: advance.width.round() as i32 }
    }

    /// The width of each character.
    pub fn advances(&self, text: &[u16]) -> Vec<i32> {
        self.glyphs(text).iter().map(|g| g.advance).collect()
    }
    pub fn width(&self, text: &[u16]) -> i32 {
        self.advances(text).iter().sum()
    }

    /// Draws text whose top left corner is at (x, y). `spacing` replaces the widths of the characters.
    pub fn draw(&self, view: &View, clip: &Region, x: i32, y: i32, text: &[u16], color: u32, spacing: Option<&[i32]>) {
        const NONANTIALIASED_QUALITY: u8 = 3;
        let glyphs = self.glyphs(text);
        // Letters may reach a little outside of their cells.
        let margin = self.height() / 2 + 2;
        let mut at = Vec::with_capacity(glyphs.len());
        let mut pen = 0;
        for (i, g) in glyphs.iter().enumerate() {
            at.push(pen);
            pen += spacing.and_then(|s| s.get(i).copied()).unwrap_or(g.advance);
        }
        let area = Rect::new(x - margin, y - margin, x + pen + margin, y + self.height() + margin);
        let visible = clip.bounds().intersect(view.rect()).intersect(area);
        if visible.is_empty() {
            return;
        }
        let (width, height) = (visible.width() as usize, visible.height() as usize);
        let mut coverage = vec![0u8; width * height];
        unsafe {
            let space = CGColorSpaceCreateDeviceGray();
            let context = CGBitmapContextCreate(coverage.as_mut_ptr(), width, height, 8, width, space, 0);
            CGContextSetGrayFillColor(context, 1.0, 1.0);
            CGContextSetShouldAntialias(context, self.description.quality != NONANTIALIASED_QUALITY);
            let baseline = f64::from(visible.bottom - (y + self.ascent));
            for (g, at) in glyphs.iter().zip(&at) {
                if g.glyph != 0 {
                    let at = CgPoint { x: f64::from(x + at - visible.left), y: baseline };
                    CTFontDrawGlyphs(g.fallback.unwrap_or(self.native), &g.glyph, &at, 1, context);
                }
            }
            CFRelease(context);
            CFRelease(space);
        }
        let mut line = |top: i32| {
            let thickness = (self.height() / 16).max(1);
            let r = Rect::new(x, top, x + pen, top + thickness).intersect(visible).offset(-visible.left, -visible.top);
            for row in r.top..r.bottom {
                coverage[row as usize * width + r.left as usize..][..r.width() as usize].fill(255);
            }
        };
        if self.description.underline {
            line(y + self.ascent + 1);
        }
        if self.description.strike_out {
            line(y + self.ascent * 2 / 3);
        }
        for r in clip.intersect_rect(visible).rects() {
            for py in r.top..r.bottom {
                for px in r.left..r.right {
                    let a = coverage[(py - visible.top) as usize * width + (px - visible.left) as usize];
                    match a {
                        0 => {}
                        255 => view.put(px, py, color),
                        _ => view.put(px, py, mix(view.get(px, py), color, a.into())),
                    }
                }
            }
        }
        glyphs.iter().filter_map(|g| g.fallback).for_each(|f| unsafe { CFRelease(f) });
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe { CFRelease(self.native) }
    }
}

/// Mixes two colours. With `alpha` 255 the result is `over`.
pub fn mix(under: u32, over: u32, alpha: u32) -> u32 {
    let part = |shift: u32| {
        let (u, o) = (under >> shift & 0xff, over >> shift & 0xff);
        ((u * (255 - alpha) + o * alpha + 127) / 255) << shift
    };
    part(16) | part(8) | part(0)
}
