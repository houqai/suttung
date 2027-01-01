//! Pixels in the memory of the program: their formats, and copying them with colour keys, in another size and mirrored.
//!
//! Formats have the numbers of Direct3D 8 and 9, D3DFORMAT. DirectDraw describes them with masks, DDPIXELFORMAT.
use super::packed;
use crate::d3d9::formats::{self, *};

pub const A4R4G4B4: u32 = 26;
pub const X4R4G4B4: u32 = 30;
pub const X8B8G8R8: u32 = 33;
pub const L8: u32 = 50;
pub const A8L8: u32 = 51;
pub const V8U8: u32 = 60;
pub const D32: u32 = 71;
pub const D24S8: u32 = 75;
pub const D24X8: u32 = 77;
pub const D16: u32 = 80;

mod flag {
    pub const ALPHA: u32 = 1;
    pub const FOURCC: u32 = 4;
    pub const INDEX8: u32 = 0x20;
    pub const RGB: u32 = 0x40;
    pub const DEPTH: u32 = 0x400;
    pub const STENCIL: u32 = 0x4000;
    pub const LUMINANCE: u32 = 0x2_0000;
    pub const BUMP: u32 = 0x8_0000;
}
/// The number, the flags, the bits of a pixel, and the masks of red, green, blue and alpha. Formats with depth have
/// the bits of the stencil and the masks of both instead.
const KNOWN: [(u32, u32, u32, [u32; 4]); 20] = [
    (X8R8G8B8, flag::RGB, 32, [0xff_0000, 0xff00, 0xff, 0]),
    (A8R8G8B8, flag::RGB | flag::ALPHA, 32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]),
    (X8B8G8R8, flag::RGB, 32, [0xff, 0xff00, 0xff_0000, 0]),
    (R8G8B8, flag::RGB, 24, [0xff_0000, 0xff00, 0xff, 0]),
    (R5G6B5, flag::RGB, 16, [0xf800, 0x7e0, 0x1f, 0]),
    (X1R5G5B5, flag::RGB, 16, [0x7c00, 0x3e0, 0x1f, 0]),
    (A1R5G5B5, flag::RGB | flag::ALPHA, 16, [0x7c00, 0x3e0, 0x1f, 0x8000]),
    (A4R4G4B4, flag::RGB | flag::ALPHA, 16, [0xf00, 0xf0, 0xf, 0xf000]),
    (X4R4G4B4, flag::RGB, 16, [0xf00, 0xf0, 0xf, 0]),
    (P8, flag::RGB | flag::INDEX8, 8, [0; 4]),
    (L8, flag::LUMINANCE, 8, [0xff, 0, 0, 0]),
    (A8L8, flag::LUMINANCE | flag::ALPHA, 16, [0xff, 0, 0, 0xff00]),
    (V8U8, flag::BUMP, 16, [0xff, 0xff00, 0, 0]),
    (D16, flag::DEPTH, 16, [0, 0xffff, 0, 0]),
    (D24X8, flag::DEPTH, 32, [0, 0xff_ffff, 0, 0]),
    (D24S8, flag::DEPTH | flag::STENCIL, 32, [8, 0xff_ffff, 0xff00_0000, 0]),
    (D32, flag::DEPTH, 32, [0, 0xffff_ffff, 0, 0]),
    // The same, as others describe them.
    (X8R8G8B8, flag::RGB, 32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]),
    (D24X8, flag::DEPTH, 32, [0, 0xffff_ff00, 0, 0]),
    (D24X8, flag::DEPTH, 24, [0, 0xff_ffff, 0, 0]),
];
const CODES: [&[u8; 4]; 7] = [b"DXT1", b"DXT2", b"DXT3", b"DXT4", b"DXT5", b"YUY2", b"UYVY"];
/// The codes of four letters that surfaces can have.
pub fn codes() -> Vec<u32> {
    CODES.iter().map(|c| code(c)).collect()
}
/// The format for the numbers of a DDPIXELFORMAT.
pub fn from_description(d: [u32; 8]) -> Option<u32> {
    let [_, flags, four, bits, masks @ ..] = d;
    if flags & flag::FOURCC != 0 {
        return codes().into_iter().find(|c| *c == four);
    }
    const KINDS: u32 = flag::RGB | flag::DEPTH | flag::LUMINANCE | flag::BUMP | flag::INDEX8;
    let wanted = flags & KINDS;
    if wanted & flag::INDEX8 != 0 {
        return Some(P8);
    }
    let depth = wanted == flag::DEPTH;
    KNOWN.iter().find(|(_, known, b, m)| {
        known & KINDS == wanted && *b == bits && if depth {
            // Some programs leave the mask out.
            (masks[1] == 0 || masks[1] == m[1]) && (flags ^ known) & flag::STENCIL == 0
        } else {
            m[..3] == masks[..3] && (flags ^ known) & flag::ALPHA == 0 && (flags & flag::ALPHA == 0 || m[3] == masks[3])
        }
    }).map(|k| k.0)
}
/// The numbers of a DDPIXELFORMAT.
pub fn description(format: u32) -> [u32; 8] {
    const SIZE: u32 = 32;
    match KNOWN.iter().find(|k| k.0 == format) {
        Some((_, flags, bits, [r, g, b, a])) => [SIZE, *flags, 0, *bits, *r, *g, *b, *a],
        None => [SIZE, flag::FOURCC, format, 0, 0, 0, 0, 0],
    }
}
/// Formats of films, with brightness and colour apart.
pub fn is_video(format: u32) -> bool {
    format == code(b"YUY2") || format == code(b"UYVY")
}
pub fn is_depth(format: u32) -> bool {
    matches!(format, D16 | D24X8 | D24S8 | D32)
}
/// The format for depth with a number of bits.
pub fn depth_format(bits: u32) -> Option<u32> {
    Some(match bits {
        16 => D16,
        24 => D24X8,
        32 => D32,
        _ => return None,
    })
}
pub fn screen_format(bits: u32) -> u32 {
    match bits {
        8 => P8,
        16 => R5G6B5,
        24 => R8G8B8,
        _ => X8R8G8B8,
    }
}
pub fn has_alpha(format: u32) -> bool {
    KNOWN.iter().find(|k| k.0 == format).map_or(!matches!(CODES.iter().position(|c| code(c) == format), Some(5 | 6)), |k| {
        k.1 & flag::ALPHA != 0
    })
}
pub fn bytes(format: u32) -> usize {
    formats::of(format).map_or(4, |f| f.bytes as usize)
}
/// The size of a row, which drivers align to 8 bytes.
pub fn row(format: u32, width: u32) -> usize {
    formats::of(format).map_or(width as usize * 4, |f| f.row(width)).next_multiple_of(8)
}
pub fn rows(format: u32, height: u32) -> usize {
    formats::of(format).map_or(height as usize, |f| f.rows(height))
}

pub type Palette = [[u8; 4]; 256];

/// Turns pixels into numbers with alpha, red, green and blue, and back.
#[derive(Clone, Copy)]
struct Parts {
    shifts: [u32; 4],
    most: [u32; 4],
    has_alpha: bool,
}
impl Parts {
    fn of(format: u32) -> Option<Parts> {
        let (_, flags, _, mut masks) = *KNOWN.iter().find(|k| k.0 == format && k.1 & (flag::RGB | flag::LUMINANCE) != 0)?;
        if flags & flag::LUMINANCE != 0 {
            (masks[1], masks[2]) = (masks[0], masks[0]);
        }
        let shifts = masks.map(|m| if m == 0 { 0 } else { m.trailing_zeros() });
        Some(Parts { shifts, most: std::array::from_fn(|i| masks[i] >> shifts[i]), has_alpha: masks[3] != 0 })
    }
    #[inline(always)]
    fn read(&self, pixel: u32) -> u32 {
        let part = |i: usize| {
            let (value, most) = (pixel >> self.shifts[i] & self.most[i], self.most[i].max(1));
            if most == 255 { value } else { (value * 255 + most / 2) / most }
        };
        let alpha = if self.has_alpha { part(3) } else { 255 };
        alpha << 24 | part(0) << 16 | part(1) << 8 | part(2)
    }
    #[inline(always)]
    fn write(&self, color: u32) -> u32 {
        let part = |i: usize, from: u32| ((color >> from & 255) * self.most[i] + 127) / 255 << self.shifts[i];
        part(0, 16) | part(1, 8) | part(2, 0) | if self.has_alpha { part(3, 24) } else { 0 }
    }
}
fn entry(palette: &Palette, i: u8) -> u32 {
    let [r, g, b, _] = palette[i as usize];
    0xff00_0000 | u32::from_be_bytes([0, r, g, b])
}
/// The entry with the most similar colour.
fn nearest(palette: &Palette, color: u32) -> u8 {
    let [_, r, g, b] = color.to_be_bytes().map(i32::from);
    let distance = |e: &[u8; 4]| {
        let square = |a: i32, b: u8| (a - i32::from(b)).pow(2);
        square(r, e[0]) + square(g, e[1]) + square(b, e[2])
    };
    (0..256).min_by_key(|i| distance(&palette[*i])).unwrap_or(0) as u8
}

/// Finds the entries for many colours. It looks once for each of 32768 groups of similar ones.
pub struct Nearest<'a> {
    palette: &'a Palette,
    known: Vec<std::cell::Cell<u16>>,
}
impl Nearest<'_> {
    const UNKNOWN: u16 = 256;
    pub fn new(palette: &Palette) -> Nearest<'_> {
        Nearest { palette, known: vec![std::cell::Cell::new(Self::UNKNOWN); 1 << 15] }
    }
    pub fn of(&self, color: u32) -> u8 {
        let [_, r, g, b] = color.to_be_bytes().map(|n| usize::from(n >> 3));
        let place = &self.known[r << 10 | g << 5 | b];
        if place.get() == Self::UNKNOWN {
            place.set(nearest(self.palette, color).into());
        }
        place.get() as u8
    }
}

/// A picture in memory.
#[derive(Clone, Copy)]
pub struct Picture {
    pub at: usize,
    pub row: usize,
    pub width: u32,
    pub height: u32,
    pub format: u32,
}
impl Picture {
    /// The memory must stay where it is while the rows are in use.
    unsafe fn line(&self, y: usize) -> *mut u8 {
        (self.at + y * self.row) as *mut u8
    }
    #[inline(always)]
    unsafe fn pixel(&self, x: usize, y: usize, size: usize) -> u32 {
        let p = self.line(y).add(x * size);
        match size {
            1 => u32::from(*p),
            2 => u32::from((p as *const u16).read_unaligned()),
            3 => u32::from((p as *const u16).read_unaligned()) | u32::from(*p.add(2)) << 16,
            _ => (p as *const u32).read_unaligned(),
        }
    }
    #[inline(always)]
    unsafe fn set_pixel(&self, x: usize, y: usize, size: usize, value: u32) {
        let p = self.line(y).add(x * size);
        match size {
            1 => *p = value as u8,
            2 => (p as *mut u16).write_unaligned(value as u16),
            3 => {
                (p as *mut u16).write_unaligned(value as u16);
                *p.add(2) = (value >> 16) as u8;
            }
            _ => (p as *mut u32).write_unaligned(value),
        }
    }
    /// A part of a row as numbers with alpha, red, green and blue.
    pub unsafe fn colors(&self, left: usize, y: usize, palette: &Palette, out: &mut [u32]) {
        match self.format {
            P8 => {
                let line = self.line(y).add(left);
                out.iter_mut().enumerate().for_each(|(x, to)| *to = entry(palette, *line.add(x)));
            }
            X8R8G8B8 => {
                let line = (self.line(y) as *const u32).add(left);
                out.iter_mut().enumerate().for_each(|(x, to)| *to = line.add(x).read_unaligned() | 0xff00_0000);
            }
            format if is_video(format) => {
                // Two pixels share their colour. The brightness comes first in one format and second in the other.
                let bright = usize::from(format == code(b"UYVY"));
                let line = self.line(y);
                for (i, to) in out.iter_mut().enumerate() {
                    let (x, pair) = (left + i, (left + i) / 2 * 4);
                    let n = |at: usize| f32::from(*line.add(at));
                    let y = 1.164 * (n(x * 2 + bright) - 16.0);
                    let (u, v) = (n(pair + 1 - bright) - 128.0, n(pair + 3 - bright) - 128.0);
                    let rgb = [y + 1.596 * v, y - 0.391 * u - 0.813 * v, y + 2.018 * u].map(|n| n.round().clamp(0.0, 255.0) as u8);
                    *to = u32::from_be_bytes([255, rgb[0], rgb[1], rgb[2]]);
                }
            }
            format => {
                let Some(parts) = Parts::of(format) else { return out.fill(0xff00_0000) };
                let size = bytes(format);
                if size == 2 {
                    let line = (self.line(y) as *const u16).add(left);
                    out.iter_mut().enumerate().for_each(|(x, to)| *to = parts.read(u32::from(line.add(x).read_unaligned())));
                } else {
                    out.iter_mut().enumerate().for_each(|(x, to)| *to = parts.read(self.pixel(left + x, y, size)));
                }
            }
        }
    }
    /// The same the other way round. Pixels that still have the colour of their entry keep it.
    pub unsafe fn set_colors(&self, y: usize, palette: &Palette, from: &[u32]) {
        let size = bytes(self.format);
        if self.format == P8 {
            let mut last = None;
            for (x, color) in from.iter().enumerate() {
                let color = color | 0xff00_0000;
                if entry(palette, self.pixel(x, y, 1) as u8) == color {
                    continue;
                }
                let index = match last {
                    Some((known, index)) if known == color => index,
                    _ => nearest(palette, color),
                };
                last = Some((color, index));
                self.set_pixel(x, y, 1, index.into());
            }
            return;
        }
        let Some(parts) = Parts::of(self.format) else { return };
        for (x, color) in from.iter().enumerate() {
            self.set_pixel(x, y, size, parts.write(*color));
        }
    }
    /// Fills a part with a number that has the format of the picture.
    pub unsafe fn fill(&self, part: [i32; 4], value: u32) {
        let [left, top, right, bottom] = cut(part, self.whole());
        let size = bytes(self.format);
        for y in top..bottom {
            let y = y as usize;
            match size {
                1 => std::slice::from_raw_parts_mut(self.line(y).add(left as usize), (right - left) as usize).fill(value as u8),
                _ => (left..right).for_each(|x| self.set_pixel(x as usize, y, size, value)),
            }
        }
    }
    pub fn whole(&self) -> [i32; 4] {
        [0, 0, self.width as i32, self.height as i32]
    }
    /// A copy with an alpha of 0 where the pixels have the colour of the key. Filters mix in the colours of neighbours,
    /// so these pixels get the colour of one of them.
    pub unsafe fn keyed(&self, key: u32, palette: &Palette) -> Vec<u32> {
        let (width, height, size) = (self.width as usize, self.height as usize, bytes(self.format));
        let mut all = vec![0; width * height];
        for y in 0..height {
            self.colors(0, y, palette, &mut all[y * width..][..width]);
        }
        let mask = color_bits(self.format);
        let is_key = |x: usize, y: usize| (self.pixel(x, y, size) ^ key) & mask == 0;
        for y in 0..height {
            for x in 0..width {
                if !is_key(x, y) {
                    continue;
                }
                let around = [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)];
                let other = around.into_iter().find(|(x, y)| *x < width && *y < height && !is_key(*x, *y));
                all[y * width + x] = other.map_or(0, |(x, y)| all[y * width + x] & 0xff_ffff);
            }
        }
        all
    }
}
/// The bits that count when a pixel is compared with a key.
fn color_bits(format: u32) -> u32 {
    match KNOWN.iter().find(|k| k.0 == format) {
        Some((_, flags, _, [r, g, b, _])) if flags & flag::RGB != 0 && flags & flag::INDEX8 == 0 => r | g | b,
        _ => u32::MAX >> (32 - (bytes(format) * 8).min(32)),
    }
}
/// A colour of the program's format for the graphics card.
pub fn color_of(format: u32, value: u32, palette: &Palette) -> u32 {
    if format == P8 {
        return entry(palette, value as u8);
    }
    Parts::of(format).map_or(value, |p| p.read(value))
}

pub fn cut(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    let (left, top) = (a[0].max(b[0]), a[1].max(b[1]));
    [left, top, a[2].min(b[2]).max(left), a[3].min(b[3]).max(top)]
}
pub fn is_empty(r: [i32; 4]) -> bool {
    r[0] >= r[2] || r[1] >= r[3]
}
fn size_of_rect(r: [i32; 4]) -> [i32; 2] {
    [r[2] - r[0], r[3] - r[1]]
}
/// Which of `count` pixels belongs to a place in a picture with `new` ones.
fn place(n: i32, count: i32, new: i32, is_mirrored: bool) -> i32 {
    let n = if is_mirrored { new - 1 - n } else { n };
    (i64::from(n) * i64::from(count) / i64::from(new)) as i32
}

/// How pixels are copied.
#[derive(Clone, Copy)]
pub struct Copy<'a> {
    pub source: [i32; 4],
    pub target: [i32; 4],
    /// Only this part of the target changes.
    pub clip: [i32; 4],
    /// Pixels of the source with this colour are left out.
    pub source_key: Option<u32>,
    /// Only pixels of the target with this colour change.
    pub target_key: Option<u32>,
    /// From left to right, and upside down.
    pub mirrored: [bool; 2],
    /// Of the source, and of the target.
    pub palettes: [&'a Palette; 2],
}
/// How a picture lies over another one that does not change.
#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub source: [i32; 4],
    pub target: [i32; 4],
    /// The first and the last colour of the source that is left out.
    pub source_key: Option<[u32; 2]>,
    /// It only shows where the picture below has one of these colours.
    pub target_key: Option<[u32; 2]>,
    pub mirrored: [bool; 2],
}
/// Draws the part of a layer that lies in `area` of the picture below. `to` has the size of `area` and the format X8R8G8B8.
pub unsafe fn draw_over(from: &Picture, palette: &Palette, layer: &Layer, below: &Picture, area: [i32; 4], to: &Picture) {
    let part = cut(cut(layer.target, area), below.whole());
    let source = cut(layer.source, from.whole());
    if is_empty(part) || is_empty(source) {
        return;
    }
    let ([from_w, from_h], [to_w, to_h]) = (size_of_rect(source), size_of_rect(layer.target));
    let (size, size_below) = (bytes(from.format), bytes(below.format));
    let (bits, bits_below) = (color_bits(from.format), color_bits(below.format));
    let is_in = |key: Option<[u32; 2]>, pixel: u32| key.map(|[first, last]| (first..=last.max(first)).contains(&pixel));
    // Pairs of pixels in films have no colour that could be compared with a key.
    let source_key = layer.source_key.filter(|_| !is_video(from.format));
    let mut row = vec![0u32; from_w as usize];
    for y in part[1]..part[3] {
        let from_y = (source[1] + place(y - layer.target[1], from_h, to_h, layer.mirrored[1])) as usize;
        from.colors(source[0] as usize, from_y, palette, &mut row);
        for x in part[0]..part[2] {
            let i = place(x - layer.target[0], from_w, to_w, layer.mirrored[0]);
            let is_seen = is_in(layer.target_key, below.pixel(x as usize, y as usize, size_below) & bits_below) != Some(false)
                && (source_key.is_none() || is_in(source_key, from.pixel((source[0] + i) as usize, from_y, size) & bits) != Some(true));
            if is_seen {
                to.set_pixel((x - area[0]) as usize, (y - area[1]) as usize, 4, row[i as usize]);
            }
        }
    }
}
/// A part of a picture, turned by 90 degrees. The memory belongs to the result.
pub unsafe fn turned(from: &Picture, part: [i32; 4], is_clockwise: bool, palette: &Palette) -> (Vec<u32>, Picture) {
    let part = cut(part, from.whole());
    if let Some(done) = packed::turned(from, part, is_clockwise) {
        return done;
    }
    if let Some((_memory, from)) = packed::unpacked(from) {
        return turned(&from, part, is_clockwise, palette);
    }
    let [width, height] = size_of_rect(part);
    // Pairs of pixels in films cannot be taken apart. So these become usual colours.
    let format = if is_video(from.format) { X8R8G8B8 } else { from.format };
    let (size, row) = (bytes(format), row(format, height as u32));
    let mut memory = vec![0u32; (row * width as usize).div_ceil(4)];
    let to = Picture { at: memory.as_mut_ptr() as usize, row, width: height as u32, height: width as u32, format };
    let mut colors = vec![0u32; width as usize];
    for y in 0..height {
        let from_y = (part[1] + y) as usize;
        if format != from.format {
            from.colors(part[0] as usize, from_y, palette, &mut colors);
        }
        for x in 0..width {
            let pixel = if format != from.format { colors[x as usize] } else { from.pixel((part[0] + x) as usize, from_y, size) };
            let (to_x, to_y) = if is_clockwise { (height - 1 - y, x) } else { (y, width - 1 - x) };
            to.set_pixel(to_x as usize, to_y as usize, size, pixel);
        }
    }
    (memory, to)
}
/// The source must be inside of its picture.
pub unsafe fn copy(from: &Picture, to: &Picture, c: &Copy) {
    let part = cut(cut(c.clip, c.target), to.whole());
    if is_empty(part) || is_empty(c.source) {
        return;
    }
    let is_same_size = size_of_rect(c.source) == size_of_rect(c.target);
    let is_plain = is_same_size && c.source_key.is_none() && c.target_key.is_none() && c.mirrored == [false; 2];
    let block = formats::of(from.format).map_or(1, |f| f.block as i32);
    let size = bytes(from.format);
    // Blocks are copied as they are if possible. The last ones of a picture may reach over its edge.
    let is_whole = |n: i32, end: u32| n % block == 0 || n == end as i32;
    let has_whole_blocks = c.source[..2].iter().chain(&c.target[..2]).chain(&part[..2]).all(|n| n % block == 0)
        && is_whole(part[2], to.width) && is_whole(part[3], to.height);
    if (packed::is_packed(from.format) || packed::is_packed(to.format))
        && !(from.format == to.format && is_plain && has_whole_blocks)
    {
        let source = packed::unpacked(from);
        let from = source.as_ref().map_or(*from, |(_, p)| *p);
        return match packed::unpacked(to) {
            Some((memory, other)) => {
                copy(&from, &other, c);
                packed::pack(&memory, to, part);
            }
            None => copy(&from, to, c),
        };
    }
    if from.format == to.format && is_plain {
        let (dx, dy) = (c.source[0] - c.target[0], c.source[1] - c.target[1]);
        let count = (part[3] - part[1] + block - 1) / block;
        let len = ((part[2] - part[0] + block - 1) / block) as usize * size;
        for i in 0..count {
            // Both may be parts of the same picture.
            let i = if dy < 0 { count - 1 - i } else { i };
            let at = |p: &Picture, x: i32, y: i32| p.line((y / block + i) as usize).add((x / block) as usize * size);
            std::ptr::copy(at(from, part[0] + dx, part[1] + dy), at(to, part[0], part[1]), len);
        }
        return;
    }
    if is_video(from.format) && from.format != to.format {
        let width = from.width as usize;
        let mut all = vec![0u32; width * from.height as usize];
        for y in c.source[1]..c.source[3] {
            from.colors(0, y as usize, c.palettes[0], &mut all[y as usize * width..][..width]);
        }
        let other = Picture { at: all.as_ptr() as usize, row: width * 4, format: X8R8G8B8, ..*from };
        return copy_pixels(&other, to, c, part);
    }
    if from.at == to.at {
        // The source would change while it is read.
        let end = from.row * rows(from.format, from.height);
        let memory = std::slice::from_raw_parts(from.at as *const u8, end).to_vec();
        let other = Picture { at: memory.as_ptr() as usize, ..*from };
        return copy_pixels(&other, to, c, part);
    }
    copy_pixels(from, to, c, part);
}
unsafe fn copy_pixels(from: &Picture, to: &Picture, c: &Copy, part: [i32; 4]) {
    let ([from_w, from_h], [to_w, to_h]) = (size_of_rect(c.source), size_of_rect(c.target));
    let columns: Vec<usize> =
        (part[0]..part[2]).map(|x| (c.source[0] + place(x - c.target[0], from_w, to_w, c.mirrored[0])) as usize).collect();
    let (size, to_size) = (bytes(from.format), bytes(to.format));
    let (mask, to_mask) = (color_bits(from.format), color_bits(to.format));
    let (key, to_key) = (c.source_key.map(|k| k & mask), c.target_key.map(|k| k & to_mask));
    let is_same = from.format == to.format;
    let parts = (Parts::of(from.format), Parts::of(to.format));
    let is_depth = is_depth(from.format) && is_depth(to.format);
    let most = [from.format, to.format].map(|f| u64::from(description(f)[5]));
    if !is_same && !is_depth && (from.format != P8 && parts.0.is_none() || to.format != P8 && parts.1.is_none()) {
        return crate::once(format!("copies from the format {} to {} are not supported", from.format, to.format));
    }
    let mut last = None;
    let mut convert = |pixel: u32| {
        if is_depth {
            // Without a stencil in one of them, it becomes 0.
            return (((u64::from(pixel) & most[0]) * most[1] + most[0] / 2) / most[0]) as u32;
        }
        if let Some((known, result)) = last {
            if known == pixel {
                return result;
            }
        }
        let color = if from.format == P8 { entry(c.palettes[0], pixel as u8) } else { parts.0.unwrap().read(pixel) };
        let result = if to.format == P8 { nearest(c.palettes[1], color).into() } else { parts.1.unwrap().write(color) };
        last = Some((pixel, result));
        result
    };
    // The compiler makes a fast loop for each size.
    macro_rules! rows {
        ($size:expr) => {
            for y in part[1]..part[3] {
                let from_y = (c.source[1] + place(y - c.target[1], from_h, to_h, c.mirrored[1])) as usize;
                for (i, x) in columns.iter().enumerate() {
                    let pixel = from.pixel(*x, from_y, $size);
                    let to_x = part[0] as usize + i;
                    if key == Some(pixel & mask) || to_key.is_some_and(|k| to.pixel(to_x, y as usize, $size) & to_mask != k) {
                        continue;
                    }
                    to.set_pixel(to_x, y as usize, $size, pixel);
                }
            }
        };
    }
    match size {
        1 if is_same => rows!(1),
        2 if is_same => rows!(2),
        3 if is_same => rows!(3),
        4 if is_same => rows!(4),
        _ => {
            for y in part[1]..part[3] {
                let from_y = (c.source[1] + place(y - c.target[1], from_h, to_h, c.mirrored[1])) as usize;
                for (i, x) in columns.iter().enumerate() {
                    let pixel = from.pixel(*x, from_y, size);
                    let to_x = part[0] as usize + i;
                    if key == Some(pixel & mask) || to_key.is_some_and(|k| to.pixel(to_x, y as usize, to_size) & to_mask != k) {
                        continue;
                    }
                    to.set_pixel(to_x, y as usize, to_size, convert(pixel));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAY: Palette = [[0; 4]; 256];
    fn picture(memory: &mut [u8], format: u32, width: u32, height: u32) -> Picture {
        let row = width as usize * bytes(format);
        assert!(memory.len() >= row * height as usize);
        Picture { at: memory.as_mut_ptr() as usize, row, width, height, format }
    }
    fn whole(from: &Picture, to: &Picture) -> Copy<'static> {
        Copy {
            source: from.whole(), target: to.whole(), clip: to.whole(), source_key: None, target_key: None,
            mirrored: [false; 2], palettes: [&GRAY; 2],
        }
    }
    #[test]
    fn descriptions_lead_back_to_their_formats() {
        for format in KNOWN.iter().map(|k| k.0).chain(codes()) {
            assert_eq!(from_description(description(format)), Some(format));
        }
    }
    #[test]
    fn overlapping_rows_move() {
        let mut memory: Vec<u8> = (0..16).collect();
        let p = picture(&mut memory, P8, 4, 4);
        unsafe { copy(&p, &p, &Copy { source: [0, 0, 3, 3], target: [1, 1, 4, 4], ..whole(&p, &p) }) };
        assert_eq!(memory, [0, 1, 2, 3, 4, 0, 1, 2, 8, 4, 5, 6, 12, 8, 9, 10]);
    }
    #[test]
    fn keys_sizes_and_mirrors() {
        let (mut a, mut b) = (vec![1u8, 2, 3, 4], vec![9u8; 16]);
        let (from, to) = (picture(&mut a, P8, 2, 2), picture(&mut b, P8, 4, 4));
        unsafe { copy(&from, &to, &Copy { source_key: Some(2), mirrored: [true, false], ..whole(&from, &to) }) };
        assert_eq!(b, [9, 9, 1, 1, 9, 9, 1, 1, 4, 4, 3, 3, 4, 4, 3, 3]);
    }
    #[test]
    fn layers_lie_over_pictures() {
        // A picture of 4 by 2 pixels whose right half has the key, and a layer of 2 pixels that is stretched over it.
        let (mut below, mut above, mut out) = (vec![1u8, 1, 7, 7, 1, 1, 7, 7], vec![0u8; 4], vec![0u8; 3 * 4]);
        above[..2].copy_from_slice(&0xf800u16.to_le_bytes());
        above[2..].copy_from_slice(&0x001fu16.to_le_bytes());
        let (below, above) = (picture(&mut below, P8, 4, 2), picture(&mut above, R5G6B5, 2, 1));
        let to = picture(&mut out, X8R8G8B8, 3, 1);
        let layer = Layer { source: above.whole(), target: [1, 0, 5, 2], source_key: None, target_key: Some([7, 8]), mirrored: [false; 2] };
        // Only the last three pixels of the second row are wanted.
        let draw = |layer: &Layer| unsafe { draw_over(&above, &GRAY, layer, &below, [1, 1, 4, 2], &to) };
        draw(&layer);
        let pixels = || [0, 1, 2].map(|x| unsafe { to.pixel(x, 0, 4) } & 0xff_ffff);
        assert_eq!(pixels(), [0, 0xff0000, 0x0000ff]);
        draw(&Layer { target_key: None, source_key: Some([0x1f, 0x1f]), mirrored: [true, false], ..layer });
        assert_eq!(pixels(), [0, 0xff0000, 0xff0000]);
    }
    #[test]
    fn films_have_colors() {
        // White and black, and then red.
        let (mut a, mut b) = (vec![235u8, 128, 16, 128, 81, 90, 81, 240], vec![0u8; 16]);
        let (from, to) = (picture(&mut a, code(b"YUY2"), 4, 1), picture(&mut b, X8R8G8B8, 4, 1));
        unsafe { copy(&from, &to, &whole(&from, &to)) };
        assert_eq!((&b[..3], &b[4..7]), (&[255, 255, 255][..], &[0, 0, 0][..]));
        assert!(b[8] < 4 && b[9] < 4 && b[10] > 250, "{b:?}");
    }
    #[test]
    fn colors_change_their_format() {
        let (mut a, mut b) = (vec![0u8; 4], vec![0u8; 8]);
        a[..2].copy_from_slice(&0xf800u16.to_le_bytes());
        a[2..].copy_from_slice(&0x07e0u16.to_le_bytes());
        let (from, to) = (picture(&mut a, R5G6B5, 2, 1), picture(&mut b, A8R8G8B8, 2, 1));
        unsafe { copy(&from, &to, &whole(&from, &to)) };
        assert_eq!(b, [0, 0, 255, 255, 0, 255, 0, 255]);
        assert_eq!(unsafe { from.keyed(0x7e0, &GRAY) }, [0xffff_0000, 0x00ff_0000]);
    }
}
