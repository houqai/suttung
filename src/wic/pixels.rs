//! Pixels in the formats that programs use most, and what can be done with them.
use super::UNSUPPORTED_FORMAT;
use gunnlod::com::{guid, Guid, E_INVALIDARG, E_OUTOFMEMORY};
use std::cell::UnsafeCell;

const fn usual(last: u8) -> Guid {
    guid(0x6fddc324, 0x4e03, 0x4bfe, 0xb185_3d77768dc900 | last as u64)
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Order {
    Gray,
    Bgr24,
    Rgb24,
    /// The fourth byte has no meaning.
    Bgr32,
    Bgra,
    /// The colours are multiplied with the opacity already.
    PremultipliedBgra,
    Rgba,
    PremultipliedRgba,
}
use Order::*;
const FORMATS: [(Guid, Order, usize); 8] = [
    (usual(0x08), Gray, 1),
    (usual(0x0c), Bgr24, 3),
    (usual(0x0d), Rgb24, 3),
    (usual(0x0e), Bgr32, 4),
    (usual(0x0f), Bgra, 4),
    (usual(0x10), PremultipliedBgra, 4),
    (guid(0xf5c7ad2d, 0x6a8d, 0x43dd, 0xa7a8_a29935261ae9), Rgba, 4),
    (guid(0x3cc4a650, 0xa527, 0x4d37, 0xa916_3142c7ebedba), PremultipliedRgba, 4),
];
pub fn is_known(format: &Guid) -> bool {
    FORMATS.iter().any(|f| f.0 == *format)
}

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub dpi: [f64; 2],
    order: Order,
    /// Programs write to it through a lock.
    data: UnsafeCell<Box<[u8]>>,
}
unsafe impl Send for Pixels {}
unsafe impl Sync for Pixels {}

/// Blue, green, red and opacity, not multiplied.
type Color = [u8; 4];
fn multiplied([b, g, r, a]: Color) -> Color {
    let part = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
    [part(b), part(g), part(r), a]
}
fn divided([b, g, r, a]: Color) -> Color {
    if a == 0 {
        return [0; 4];
    }
    let whole = |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
    [whole(b), whole(g), whole(r), a]
}

impl Pixels {
    pub fn new(width: u32, height: u32, format: &Guid) -> Result<Pixels, u32> {
        let (_, order, _) = FORMATS.iter().find(|f| f.0 == *format).ok_or(UNSUPPORTED_FORMAT)?;
        Pixels::in_order(width, height, *order)
    }
    pub fn in_order(width: u32, height: u32, order: Order) -> Result<Pixels, u32> {
        if width == 0 || height == 0 {
            return Err(E_INVALIDARG);
        }
        let mut pixels = Pixels { width, height, dpi: [96.0; 2], order, data: UnsafeCell::new(Box::new([])) };
        let size = pixels.stride().checked_mul(height as usize).filter(|s| *s <= i32::MAX as usize).ok_or(E_OUTOFMEMORY)?;
        pixels.data = UnsafeCell::new(vec![0; size].into());
        Ok(pixels)
    }
    /// Copies the picture of any object with the interface IWICBitmapSource.
    pub unsafe fn from_source(source: usize) -> Result<Pixels, u32> {
        if source == 0 {
            return Err(E_INVALIDARG);
        }
        let methods = *(source as *const *const usize);
        let size: unsafe extern "win64" fn(usize, *mut u32, *mut u32) -> u32 = std::mem::transmute(*methods.add(3));
        let format: unsafe extern "win64" fn(usize, *mut Guid) -> u32 = std::mem::transmute(*methods.add(4));
        let dpi: unsafe extern "win64" fn(usize, *mut f64, *mut f64) -> u32 = std::mem::transmute(*methods.add(5));
        let copy: unsafe extern "win64" fn(usize, *const i32, u32, u32, *mut u8) -> u32 = std::mem::transmute(*methods.add(7));
        let check = |code: u32| if (code as i32) < 0 { Err(code) } else { Ok(()) };
        let (mut width, mut height, mut id) = (0, 0, Guid::default());
        check(size(source, &mut width, &mut height))?;
        check(format(source, &mut id))?;
        let mut pixels = Pixels::new(width, height, &id)?;
        let [mut x, mut y] = pixels.dpi;
        if dpi(source, &mut x, &mut y) == 0 {
            pixels.dpi = [x, y];
        }
        let stride = pixels.stride();
        check(copy(source, std::ptr::null(), stride as u32, (stride * height as usize) as u32, pixels.data()))?;
        Ok(pixels)
    }
    fn entry(&self) -> &'static (Guid, Order, usize) {
        FORMATS.iter().find(|f| f.1 == self.order).unwrap()
    }
    pub fn format(&self) -> Guid {
        self.entry().0
    }
    pub fn pixel_size(&self) -> usize {
        self.entry().2
    }
    pub fn stride(&self) -> usize {
        (self.width as usize * self.pixel_size()).next_multiple_of(4)
    }
    pub fn data(&self) -> *mut u8 {
        unsafe { (*self.data.get()).as_mut_ptr() }
    }
    fn bytes(&self, x: u32, y: u32) -> *mut u8 {
        unsafe { self.data().add(y as usize * self.stride() + x as usize * self.pixel_size()) }
    }
    fn get(&self, x: u32, y: u32) -> Color {
        let p = self.bytes(x, y);
        let at = |i: usize| unsafe { *p.add(i) };
        match self.order {
            Gray => [at(0), at(0), at(0), 255],
            Bgr24 | Bgr32 => [at(0), at(1), at(2), 255],
            Rgb24 => [at(2), at(1), at(0), 255],
            Bgra => [at(0), at(1), at(2), at(3)],
            Rgba => [at(2), at(1), at(0), at(3)],
            PremultipliedBgra => divided([at(0), at(1), at(2), at(3)]),
            PremultipliedRgba => divided([at(2), at(1), at(0), at(3)]),
        }
    }
    fn set(&self, x: u32, y: u32, color: Color) {
        let [b, g, r, a] = color;
        let bytes = match self.order {
            // The weights of the eye for the three colours.
            Gray => [((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8, 0, 0, 0],
            Bgr24 | Bgra => color,
            Bgr32 => [b, g, r, 255],
            Rgb24 | Rgba => [r, g, b, a],
            PremultipliedBgra => multiplied(color),
            PremultipliedRgba => {
                let [b, g, r, a] = multiplied(color);
                [r, g, b, a]
            }
        };
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.bytes(x, y), self.pixel_size()) }
    }
    /// Another picture whose pixels come from this one.
    fn map(&self, width: u32, height: u32, order: Order, color: impl Fn(u32, u32) -> Color) -> Result<Pixels, u32> {
        let mut new = Pixels::in_order(width, height, order)?;
        new.dpi = self.dpi;
        for y in 0..height {
            for x in 0..width {
                new.set(x, y, color(x, y));
            }
        }
        Ok(new)
    }
    pub fn converted(self, format: &Guid) -> Result<Pixels, u32> {
        let (_, order, _) = FORMATS.iter().find(|f| f.0 == *format).ok_or(UNSUPPORTED_FORMAT)?;
        self.in_other_order(*order)
    }
    pub fn in_other_order(self, order: Order) -> Result<Pixels, u32> {
        if order == self.order {
            return Ok(self);
        }
        self.map(self.width, self.height, order, |x, y| self.get(x, y))
    }
    pub fn part(self, [left, top, width, height]: [u32; 4]) -> Result<Pixels, u32> {
        let fits = |at: u32, len: u32, all: u32| at.checked_add(len).is_some_and(|end| end <= all);
        if !fits(left, width, self.width) || !fits(top, height, self.height) {
            return Err(E_INVALIDARG);
        }
        self.map(width, height, self.order, |x, y| self.get(left + x, top + y))
    }
    /// Each new pixel is the mean of those that it covers. Without `smooth` it is the one in the middle.
    pub fn scaled(self, width: u32, height: u32, smooth: bool) -> Result<Pixels, u32> {
        if width == 0 || height == 0 {
            return Err(E_INVALIDARG);
        }
        let range = |at: u32, new: u32, old: u32| {
            let place = |at: u32| (u64::from(at) * u64::from(old) / u64::from(new)) as u32;
            let (start, end) = (place(at), place(at + 1));
            let middle = (start + end) / 2;
            if smooth { start..end.max(start + 1) } else { middle.min(old - 1)..middle.min(old - 1) + 1 }
        };
        self.map(width, height, self.order, |x, y| {
            let (columns, rows) = (range(x, width, self.width), range(y, height, self.height));
            let count = columns.len() as u64 * rows.len() as u64;
            let mut sum = [0u64; 4];
            for (x, y) in rows.flat_map(|y| columns.clone().map(move |x| (x, y))) {
                // Colours count as much as they can be seen.
                multiplied(self.get(x, y)).iter().zip(&mut sum).for_each(|(c, sum)| *sum += u64::from(*c));
            }
            divided(sum.map(|s| ((s + count / 2) / count) as u8))
        })
    }
    /// WICBitmapTransformOptions: quarter turns clockwise, then mirrored in one or both directions.
    pub fn turned(self, how: u32) -> Result<Pixels, u32> {
        let (turns, across, down) = (how & 3, how & 8 != 0, how & 16 != 0);
        let (width, height) = if turns % 2 == 0 { (self.width, self.height) } else { (self.height, self.width) };
        self.map(width, height, self.order, |x, y| {
            let x = if across { width - 1 - x } else { x };
            let y = if down { height - 1 - y } else { y };
            match turns {
                0 => self.get(x, y),
                1 => self.get(y, self.height - 1 - x),
                2 => self.get(self.width - 1 - x, self.height - 1 - y),
                _ => self.get(self.width - 1 - y, x),
            }
        })
    }
}
