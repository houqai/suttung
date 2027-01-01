//! Pixels in memory, in the formats of Windows bitmaps, and copying between them.
//!
//! Everywhere else a colour is a `u32` of the form 0xAARRGGBB.
use super::region::{Rect, Region};
use crate::sys;
use std::sync::{Arc, Mutex};

/// A way to look at pixels. The first row is the top one.
#[derive(Clone)]
pub struct View {
    first_row: *mut u8,
    /// Negative if the rows are stored from bottom to top.
    stride: isize,
    pub width: i32,
    pub height: i32,
    pub bpp: u16,
    /// Red, green and blue for 16 and 32 bits per pixel.
    masks: [u32; 3],
    pub palette: Arc<Vec<u32>>,
}

pub const MASKS_888: [u32; 3] = [0xff0000, 0xff00, 0xff];
pub const MASKS_555: [u32; 3] = [0x7c00, 0x3e0, 0x1f];

/// Rows are padded to 4 bytes.
pub fn stride_of(width: i32, bpp: u16) -> usize {
    (width as usize * bpp as usize).div_ceil(32) * 4
}

/// Extends the bits under a mask to 8 bits.
fn component(value: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let max = mask >> mask.trailing_zeros();
    // To the nearest number, like Windows does.
    (((value & mask) >> mask.trailing_zeros()) * 255 + max / 2) / max
}
fn to_component(value: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let max = u64::from(mask >> mask.trailing_zeros());
    (((u64::from(value & 0xff) * max + 127) / 255) as u32) << mask.trailing_zeros()
}

impl View {
    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn row(&self, y: i32) -> *mut u8 {
        unsafe { self.first_row.offset(self.stride * y as isize) }
    }
    fn is_plain(&self) -> bool {
        self.bpp == 32 && self.masks == MASKS_888
    }
    /// The coordinates must be inside.
    pub fn get(&self, x: i32, y: i32) -> u32 {
        let (row, x) = (self.row(y), x as usize);
        let color = |i: u8| self.palette.get(i as usize).copied().unwrap_or(0);
        unsafe {
            match self.bpp {
                32 => {
                    let v = (row.add(x * 4) as *const u32).read_unaligned();
                    if self.masks == MASKS_888 { v } else { self.unpack(v) }
                }
                24 => {
                    let p = row.add(x * 3);
                    u32::from_le_bytes([*p, *p.add(1), *p.add(2), 0])
                }
                16 => self.unpack((row.add(x * 2) as *const u16).read_unaligned().into()),
                8 => color(*row.add(x)),
                4 => color(*row.add(x / 2) >> (4 * (1 - x % 2)) & 15),
                _ => color(*row.add(x / 8) >> (7 - x % 8) & 1),
            }
        }
    }
    fn unpack(&self, v: u32) -> u32 {
        let [r, g, b] = self.masks.map(|m| component(v, m));
        r << 16 | g << 8 | b
    }
    /// The coordinates must be inside.
    pub fn put(&self, x: i32, y: i32, color: u32) {
        let (row, x) = (self.row(y), x as usize);
        let packed = || {
            let [r, g, b] = self.masks;
            to_component(color >> 16, r) | to_component(color >> 8, g) | to_component(color, b)
        };
        unsafe {
            match self.bpp {
                32 => {
                    let v = if self.masks == MASKS_888 { color } else { packed() };
                    (row.add(x * 4) as *mut u32).write_unaligned(v)
                }
                24 => std::ptr::copy_nonoverlapping(color.to_le_bytes().as_ptr(), row.add(x * 3), 3),
                16 => (row.add(x * 2) as *mut u16).write_unaligned(packed() as u16),
                8 => *row.add(x) = self.nearest(color),
                4 => {
                    let shift = 4 * (1 - x % 2);
                    let p = row.add(x / 2);
                    *p = *p & !(15 << shift) | self.nearest(color) << shift;
                }
                _ => {
                    let shift = 7 - x % 8;
                    let p = row.add(x / 8);
                    *p = *p & !(1 << shift) | self.nearest(color) << shift;
                }
            }
        }
    }
    /// The index of the most similar colour in the palette.
    fn nearest(&self, color: u32) -> u8 {
        let distance = |other: u32| {
            [16, 8, 0].map(|s| (color >> s & 0xff).abs_diff(other >> s & 0xff).pow(2)).iter().sum::<u32>()
        };
        let count = 1usize << self.bpp;
        self.palette.iter().take(count).enumerate().min_by_key(|(_, c)| distance(**c)).map_or(0, |(i, _)| i as u8)
    }
    /// Sets all pixels of a rectangle, which must be inside.
    pub fn fill(&self, r: Rect, color: u32) {
        for y in r.top..r.bottom {
            if self.is_plain() {
                let start = unsafe { self.row(y).add(r.left as usize * 4) } as *mut u32;
                for i in 0..r.width() as usize {
                    unsafe { start.add(i).write_unaligned(color) };
                }
            } else {
                (r.left..r.right).for_each(|x| self.put(x, y, color));
            }
        }
    }
    /// Reads a description of pixels as programs give it: a BITMAPINFO.
    ///
    /// # Safety
    /// `info` must point to a BITMAPINFO with its colours, `bits` to enough pixels.
    pub unsafe fn from_info(info: *const u8, bits: *mut u8) -> Option<(View, bool)> {
        const BI_RGB: u32 = 0;
        const BI_BITFIELDS: u32 = 3;
        let u32_at = |at: usize| (info.add(at) as *const u32).read_unaligned();
        let u16_at = |at: usize| (info.add(at) as *const u16).read_unaligned();
        let header = u32_at(0) as usize;
        let (width, height, bpp, compression, used, entry) = match header {
            12 => (u16_at(4).into(), u16_at(6).into(), u16_at(10), BI_RGB, 0, 3),
            40.. => (u32_at(4) as i32, u32_at(8) as i32, u16_at(14), u32_at(16), u32_at(32) as usize, 4),
            _ => return None,
        };
        if width <= 0 || height == 0 || height == i32::MIN || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
            return None;
        }
        let mut masks = if bpp == 16 { MASKS_555 } else { MASKS_888 };
        match compression {
            BI_RGB => {}
            // Behind the header, or in the same place inside a longer one.
            BI_BITFIELDS if bpp == 16 || bpp == 32 => masks = [40, 44, 48].map(u32_at),
            _ => return None,
        }
        let mut palette = Vec::new();
        if bpp <= 8 {
            let count = if used == 0 { 1 << bpp } else { used.min(1 << bpp) };
            for i in 0..count {
                let p = info.add(header + i * entry);
                palette.push(u32::from_le_bytes([*p, *p.add(1), *p.add(2), 0]));
            }
        }
        let bottom_up = height > 0;
        let view = View::new(bits, width, height.abs(), bpp, bottom_up, masks, Arc::new(palette));
        Some((view, bottom_up))
    }
    pub fn new(
        bits: *mut u8, width: i32, height: i32, bpp: u16, bottom_up: bool, masks: [u32; 3], palette: Arc<Vec<u32>>,
    ) -> View {
        let stride = stride_of(width, bpp);
        let first_row = if bottom_up { bits.wrapping_add(stride * (height as usize - 1)) } else { bits };
        let stride = if bottom_up { -(stride as isize) } else { stride as isize };
        View { first_row, stride, width, height, bpp, masks, palette }
    }
    /// Makes a later row the first one.
    pub fn move_rows(&mut self, by: i32) {
        self.first_row = self.first_row.wrapping_offset(self.stride * by as isize);
    }
    /// A copy of an area, for when source and destination overlap.
    fn copy(&self, r: Rect) -> (Vec<u32>, View) {
        let mut pixels: Vec<u32> = (r.top..r.bottom).flat_map(|y| (r.left..r.right).map(move |x| (x, y)))
            .map(|(x, y)| self.get(x, y))
            .collect();
        let bits = pixels.as_mut_ptr() as *mut u8;
        (pixels, View::new(bits, r.width(), r.height(), 32, false, MASKS_888, Default::default()))
    }
}

/// A bitmap of the program or of a window.
pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    pub bpp: u16,
    pub bits: *mut u8,
    pub bottom_up: bool,
    /// Made by CreateBitmap with two colours, which then depend on the device context.
    pub monochrome: bool,
    pub is_section: bool,
    pub masks: [u32; 3],
    pub palette: Mutex<Arc<Vec<u32>>>,
}
// Programs may write to the pixels at any time from any thread. That is up to them.
unsafe impl Send for Bitmap {}
unsafe impl Sync for Bitmap {}

impl Bitmap {
    /// An empty bitmap with 1 or 32 bits per pixel.
    pub fn new(width: i32, height: i32, bpp: u16) -> Option<Bitmap> {
        let monochrome = bpp == 1;
        let palette = if monochrome { vec![0, 0xffffff] } else { Vec::new() };
        Bitmap::with(width, height, if monochrome { 1 } else { 32 }, false, MASKS_888, Arc::new(palette), false)
    }
    /// A bitmap whose pixels the program accesses directly.
    pub fn section(like: &View, bottom_up: bool) -> Option<Bitmap> {
        Bitmap::with(like.width, like.height, like.bpp, bottom_up, like.masks, like.palette.clone(), true)
    }
    fn with(
        width: i32, height: i32, bpp: u16, bottom_up: bool, masks: [u32; 3], palette: Arc<Vec<u32>>, is_section: bool,
    ) -> Option<Bitmap> {
        let bytes = stride_of(width, bpp).checked_mul(usize::try_from(height).ok()?)?;
        let bits = unsafe { sys::calloc(bytes.max(16), 1) } as *mut u8;
        let monochrome = bpp == 1 && !is_section;
        let palette = Mutex::new(palette);
        (!bits.is_null()).then_some(Bitmap { width, height, bpp, bits, bottom_up, monochrome, is_section, masks, palette })
    }
    pub fn view(&self) -> View {
        let palette = self.palette.lock().unwrap().clone();
        View::new(self.bits, self.width, self.height, self.bpp, self.bottom_up, self.masks, palette)
    }
    pub fn stride(&self) -> usize {
        stride_of(self.width, self.bpp)
    }
    /// The memory. Only for bitmaps of our own with the top row first.
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.stride() * self.height as usize) }
    }
}
impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe { sys::free(self.bits as *mut _) }
    }
}

/// A raster operation: combines the pattern, the source and the destination bit by bit.
pub fn combine(rop: u8, pattern: u32, source: u32, destination: u32) -> u32 {
    match rop {
        0xcc => return source,
        0xf0 => return pattern,
        _ => {}
    }
    let pick = |value: u32, yes: bool| if yes { value } else { !value };
    (0..8).filter(|i| rop >> i & 1 != 0).fold(0, |all, i| {
        all | pick(pattern, i & 4 != 0) & pick(source, i & 2 != 0) & pick(destination, i & 1 != 0)
    })
}

/// Where a copy comes from and goes to. Negative sizes mirror the picture.
pub struct Copy<'a> {
    pub to: &'a View,
    pub to_rect: Rect,
    pub from: &'a View,
    pub from_rect: Rect,
    pub clip: &'a Region,
}
impl Copy<'_> {
    /// Copies pixels, stretched if the sizes differ. `f(x, y, source, destination)` gives the result.
    /// Without it, the source is copied as it is.
    pub fn run(&self, f: Option<&dyn Fn(i32, i32, u32, u32) -> u32>) {
        let (to, from) = (self.to_rect.normalized(), self.from_rect.normalized());
        if to.is_empty() || from.is_empty() {
            return;
        }
        let flip_x = (self.to_rect.width() < 0) != (self.from_rect.width() < 0);
        let flip_y = (self.to_rect.height() < 0) != (self.from_rect.height() < 0);
        let same_size = to.width() == from.width() && to.height() == from.height() && !flip_x && !flip_y;

        // The same pixels may be read after they were written.
        let overlap = std::ptr::eq(self.to.first_row, self.from.first_row) && !to.intersect(from).is_empty();
        let copy;
        let (source, from) = if overlap {
            let inside = from.intersect(self.from.rect());
            copy = self.from.copy(inside);
            (&copy.1, from.offset(-inside.left, -inside.top))
        } else {
            (self.from, from)
        };

        let map = |at: i32, start: i32, size: i32, from_start: i32, from_size: i32, flip: bool| {
            let i = i64::from(at - start);
            let i = if flip { i64::from(size) - 1 - i } else { i };
            from_start + ((2 * i + 1) * i64::from(from_size) / (2 * i64::from(size))) as i32
        };
        for r in self.clip.intersect_rect(to).intersect_rect(self.to.rect()).rects() {
            let columns: Vec<i32> =
                (r.left..r.right).map(|x| map(x, to.left, to.width(), from.left, from.width(), flip_x)).collect();
            for y in r.top..r.bottom {
                let sy = map(y, to.top, to.height(), from.top, from.height(), flip_y);
                if sy < 0 || sy >= source.height {
                    continue;
                }
                let inside = columns[0] >= 0 && columns[columns.len() - 1] < source.width;
                if f.is_none() && same_size && inside && self.to.is_plain() && source.is_plain() {
                    unsafe {
                        let from = source.row(sy).add(columns[0] as usize * 4);
                        std::ptr::copy(from, self.to.row(y).add(r.left as usize * 4), columns.len() * 4);
                    }
                    continue;
                }
                for (x, &sx) in (r.left..).zip(&columns) {
                    if sx < 0 || sx >= source.width {
                        continue;
                    }
                    let s = source.get(sx, sy);
                    self.to.put(x, y, f.map_or(s, |f| f(x, y, s, self.to.get(x, y))));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        for (bpp, masks) in [(32, MASKS_888), (24, MASKS_888), (16, MASKS_555), (16, [0xf800, 0x7e0, 0x1f])] {
            let b = Bitmap::with(3, 2, bpp, true, masks, Default::default(), true).unwrap();
            let v = b.view();
            for (i, color) in [0xff0000, 0xff00, 0xff, 0xffffff, 0].into_iter().enumerate() {
                let (x, y) = (i as i32 % 3, i as i32 / 3);
                v.put(x, y, color);
                assert_eq!(v.get(x, y), color, "{bpp}");
            }
        }
        let b = Bitmap::new(9, 1, 1).unwrap();
        b.view().put(8, 0, 0xffffff);
        assert_eq!((b.bytes()[1], b.view().get(8, 0), b.view().get(7, 0)), (0x80, 0xffffff, 0));
    }

    #[test]
    fn raster_operations() {
        assert_eq!(combine(0x66, 0, 0b1100, 0b1010), 0b0110); // SRCINVERT
        assert_eq!(combine(0x88, 0, 0b1100, 0b1010), 0b1000); // SRCAND
        assert_eq!(combine(0x5a, 0b1100, 0, 0b1010), 0b0110); // PATINVERT
        assert_eq!(combine(0x55, 0, 0, 0), !0); // DSTINVERT
    }

    #[test]
    fn mirrors_and_overlaps() {
        let b = Bitmap::new(4, 1, 32).unwrap();
        let v = b.view();
        let row = || [0, 1, 2, 3].map(|x| v.get(x, 0));
        let set = || (0..4).for_each(|x| v.put(x, 0, x as u32 + 1));
        let run = |to_rect, from_rect| {
            Copy { to: &v, to_rect, from: &v, from_rect, clip: &v.rect().into() }.run(None);
        };
        set();
        run(Rect::new(1, 0, 4, 1), Rect::new(0, 0, 3, 1));
        assert_eq!(row(), [1, 1, 2, 3]);
        set();
        run(Rect::new(0, 0, 4, 1), Rect::new(4, 0, 0, 1));
        assert_eq!(row(), [4, 3, 2, 1]);
        set();
        run(Rect::new(0, 0, 4, 1), Rect::new(0, 0, 2, 1));
        assert_eq!(row(), [1, 1, 2, 2]);
    }
}
