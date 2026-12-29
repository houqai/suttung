//! Draws the icon of a Windows program the way icons look on macOS: on a plate with round corners.
use std::ffi::{c_char, c_int, c_void};

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CFRelease(object: Ref);
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDataCreateMutable(allocator: Ref, capacity: isize) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
    fn CGImageSourceGetCount(source: Ref) -> usize;
    fn CGImageSourceCreateImageAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageDestinationCreateWithData(data: Ref, kind: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, options: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageCreateWithImageInRect(image: Ref, area: Area) -> Ref;
    fn CGColorSpaceCreateDeviceRGB() -> Ref;
    fn CGColorCreate(space: Ref, parts: *const f64) -> Ref;
    fn CGBitmapContextCreate(data: *mut u8, w: usize, h: usize, bits: usize, stride: usize, space: Ref, info: u32) -> Ref;
    fn CGBitmapContextCreateImage(context: Ref) -> Ref;
    fn CGContextSetInterpolationQuality(context: Ref, quality: c_int);
    fn CGContextSaveGState(context: Ref);
    fn CGContextRestoreGState(context: Ref);
    fn CGContextSetShadowWithColor(context: Ref, offset: Point, blur: f64, color: Ref);
    fn CGContextAddLines(context: Ref, points: *const Point, count: usize);
    fn CGContextClosePath(context: Ref);
    fn CGContextFillPath(context: Ref);
    fn CGContextClip(context: Ref);
    fn CGContextDrawImage(context: Ref, area: Area, image: Ref);
    fn CGGradientCreateWithColorComponents(space: Ref, parts: *const f64, places: *const f64, count: usize) -> Ref;
    fn CGContextDrawLinearGradient(context: Ref, gradient: Ref, from: Point, to: Point, options: u32);
}
const NONE: Ref = std::ptr::null();

/// An object that is released in the end.
struct Owned(Ref);
impl Owned {
    fn new(object: Ref) -> Option<Owned> {
        // Not `then_some`: it would make the object, and release it, in any case.
        (!object.is_null()).then(|| Owned(object))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

/// The sizes that macOS gives to the plate and its surroundings.
const CANVAS: f64 = 1024.0;
const PLATE: f64 = 824.0;
const MARGIN: f64 = (CANVAS - PLATE) / 2.0;

/// Makes an .icns file from an .ico file.
pub fn draw(ico: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let space = Owned::new(CGColorSpaceCreateDeviceRGB())?;
        let picture = largest(ico)?;
        let look = Look::of(&picture, &space)?;
        let full = Canvas::new(CANVAS as usize, &space)?;
        paint(&full, &space, &picture, &look)?;
        let full = full.image()?;

        let file = Owned::new(CFDataCreateMutable(NONE, 0))?;
        const UTF_8: u32 = 0x0800_0100;
        let kind = Owned::new(CFStringCreateWithCString(NONE, c"com.apple.icns".as_ptr(), UTF_8))?;
        const SIZES: [usize; 6] = [1024, 512, 256, 128, 32, 16];
        let destination = Owned::new(CGImageDestinationCreateWithData(file.0, kind.0, SIZES.len(), NONE))?;
        for size in SIZES {
            let small = Canvas::new(size, &space)?;
            CGContextDrawImage(small.context.0, square(0.0, size as f64), full.0);
            CGImageDestinationAddImage(destination.0, small.image()?.0, NONE);
        }
        if !CGImageDestinationFinalize(destination.0) {
            return None;
        }
        Some(std::slice::from_raw_parts(CFDataGetBytePtr(file.0), CFDataGetLength(file.0) as usize).to_vec())
    }
}

unsafe fn largest(ico: &[u8]) -> Option<Owned> {
    if ico.is_empty() {
        return None;
    }
    let data = Owned::new(CFDataCreate(NONE, ico.as_ptr(), ico.len() as isize))?;
    let source = Owned::new(CGImageSourceCreateWithData(data.0, NONE))?;
    let all = (0..CGImageSourceGetCount(source.0)).filter_map(|i| Owned::new(CGImageSourceCreateImageAtIndex(source.0, i, NONE)));
    all.max_by_key(|image| CGImageGetWidth(image.0))
}
fn square(at: f64, size: f64) -> Area {
    Area { x: at, y: at, width: size, height: size }
}

struct Canvas {
    size: usize,
    context: Owned,
    /// Red, green, blue and alpha, from the top left. The colors are multiplied by alpha.
    pixels: Vec<u8>,
}
impl Canvas {
    unsafe fn new(size: usize, space: &Owned) -> Option<Canvas> {
        const PREMULTIPLIED_LAST: u32 = 1;
        const HIGH: c_int = 3;
        let mut pixels = vec![0; size * size * 4];
        let context = CGBitmapContextCreate(pixels.as_mut_ptr(), size, size, 8, size * 4, space.0, PREMULTIPLIED_LAST);
        let context = Owned::new(context)?;
        CGContextSetInterpolationQuality(context.0, HIGH);
        Some(Canvas { size, context, pixels })
    }
    unsafe fn image(&self) -> Option<Owned> {
        Owned::new(CGBitmapContextCreateImage(self.context.0))
    }
    fn pixel(&self, x: usize, y: usize) -> [f64; 4] {
        let at = (y * self.size + x) * 4;
        // Drawn by CoreGraphics, behind the back of the compiler.
        std::array::from_fn(|i| f64::from(unsafe { self.pixels.as_ptr().add(at + i).read_volatile() }) / 255.0)
    }
}

/// What has to be known about a picture to place it.
#[derive(Debug, PartialEq)]
struct Look {
    /// It has a background of its own, and covers the plate.
    is_full: bool,
    /// The part that is not transparent, from 0 to 1: left, top, right, bottom.
    part: [f64; 4],
    /// It is cut off at the bottom, like a portrait.
    is_cut: bool,
    /// The colors of the plate, at the top and at the bottom.
    colors: [[f64; 3]; 2],
}
impl Look {
    unsafe fn of(picture: &Owned, space: &Owned) -> Option<Look> {
        const SIZE: usize = 128;
        let canvas = Canvas::new(SIZE, space)?;
        CGContextDrawImage(canvas.context.0, square(0.0, SIZE as f64), picture.0);
        Look::from_pixels(SIZE, |x, y| canvas.pixel(x, y))
    }
    fn from_pixels(size: usize, pixel: impl Fn(usize, usize) -> [f64; 4]) -> Option<Look> {
        const VISIBLE: f64 = 0.5;
        let (mut left, mut top, mut right, mut bottom) = (size, size, 0, 0);
        let (mut count, mut light) = (0.0, 0.0);
        // Vivid colors count more, since they are what one remembers of an icon.
        let (mut sum, mut weights) = ([0.0; 3], 0.0);
        for (x, y) in (0..size * size).map(|i| (i % size, i / size)) {
            let [r, g, b, a] = pixel(x, y);
            if a < VISIBLE {
                continue;
            }
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1));
            let color = [r / a, g / a, b / a];
            let (max, min) = (color.iter().copied().fold(0.0, f64::max), color.iter().copied().fold(1.0, f64::min));
            let weight = (max - min).powi(2);
            count += 1.0;
            light += 0.3 * color[0] + 0.6 * color[1] + 0.1 * color[2];
            weights += weight;
            (0..3).for_each(|i| sum[i] += color[i] * weight);
        }
        if count == 0.0 {
            return None;
        }
        let last = (left..right).filter(|x| pixel(*x, bottom - 1)[3] >= VISIBLE).count();
        let is_colorful = weights / count > 0.005;
        let color = if is_colorful { sum.map(|c| c / weights) } else { [0.42, 0.47, 0.56] };
        let max = color.iter().copied().fold(0.01, f64::max);
        // Light pictures are on a dark plate, and dark ones on a light plate.
        let shade = |value: f64, white: f64| color.map(|c| c / max * value * (1.0 - white) + white);
        let colors = if light / count > 0.35 { [shade(0.55, 0.0), shade(0.16, 0.0)] } else { [shade(1.0, 0.75), shade(0.9, 0.35)] };
        Some(Look {
            is_full: count >= 0.9 * (size * size) as f64,
            part: [left, top, right, bottom].map(|v| v as f64 / size as f64),
            is_cut: last * 2 > right - left,
            colors,
        })
    }
}

/// The outline of the plate. Its corners are rounder than those of a rectangle with arcs.
fn outline() -> Vec<Point> {
    const STEPS: usize = 720;
    const POWER: f64 = 5.0;
    let half = PLATE / 2.0;
    let along = |v: f64| v.signum() * v.abs().powf(2.0 / POWER) * half + CANVAS / 2.0;
    let angle = |i: usize| i as f64 / STEPS as f64 * std::f64::consts::TAU;
    (0..STEPS).map(|i| Point { x: along(angle(i).cos()), y: along(angle(i).sin()) }).collect()
}

unsafe fn paint(canvas: &Canvas, space: &Owned, picture: &Owned, look: &Look) -> Option<()> {
    let to = canvas.context.0;
    let shadow = Owned::new(CGColorCreate(space.0, [0.0, 0.0, 0.0, 0.35].as_ptr()))?;
    let outline = outline();
    let trace = || {
        CGContextAddLines(to, outline.as_ptr(), outline.len());
        CGContextClosePath(to);
    };
    CGContextSaveGState(to);
    CGContextSetShadowWithColor(to, Point { x: 0.0, y: -10.0 }, 24.0, shadow.0);
    trace();
    CGContextFillPath(to);
    CGContextRestoreGState(to);

    trace();
    CGContextClip(to);
    let [[r, g, b], [r2, g2, b2]] = look.colors;
    let gradient = CGGradientCreateWithColorComponents(space.0, [r, g, b, 1.0, r2, g2, b2, 1.0].as_ptr(), [0.0, 1.0].as_ptr(), 2);
    let gradient = Owned::new(gradient)?;
    let middle = CANVAS / 2.0;
    CGContextDrawLinearGradient(to, gradient.0, Point { x: middle, y: CANVAS - MARGIN }, Point { x: middle, y: MARGIN }, 0);
    if look.is_full {
        CGContextDrawImage(to, square(MARGIN, PLATE), picture.0);
        return Some(());
    }

    let (w, h) = (CGImageGetWidth(picture.0) as f64, CGImageGetHeight(picture.0) as f64);
    let [left, top, right, bottom] = look.part;
    let part = Area { x: left * w, y: top * h, width: (right - left) * w, height: (bottom - top) * h };
    let part = Owned::new(CGImageCreateWithImageInRect(picture.0, part))?;
    let (w, h) = (CGImageGetWidth(part.0) as f64, CGImageGetHeight(part.0) as f64);
    // A portrait reaches both sides. What does not fit then is cut off at the bottom.
    let scale = if look.is_cut { (PLATE / w).min(PLATE * 1.25 / h) } else { PLATE * 0.76 / w.max(h) };
    let (w, h) = (w * scale, h * scale);
    let y = if look.is_cut { MARGIN + (PLATE * 0.91 - h).min(0.0) } else { middle - h / 2.0 };
    CGContextSetShadowWithColor(to, Point { x: 0.0, y: -8.0 }, 28.0, shadow.0);
    CGContextDrawImage(to, Area { x: middle - w / 2.0, y, width: w, height: h }, part.0);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An icon with one picture of 32 x 32 pixels, as Windows stores it: blue, green, red, alpha, from the bottom.
    fn ico(pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        const SIZE: u32 = 32;
        let len = 40 + SIZE * SIZE * 4 + SIZE * 4;
        let mut file = vec![0, 0, 1, 0, 1, 0, SIZE as u8, SIZE as u8, 0, 0, 1, 0, 32, 0];
        [len, 22, 40, SIZE, SIZE * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0].iter().for_each(|v| file.extend(v.to_le_bytes()));
        (0..SIZE * SIZE).for_each(|i| file.extend(pixel(i % SIZE, SIZE - 1 - i / SIZE)));
        file.resize(22 + len as usize, 0);
        file
    }

    #[test]
    fn drawing() {
        let file = draw(&ico(|x, y| if x > 8 && x < 24 && y > 8 && y < 24 { [0, 0, 255, 255] } else { [0; 4] })).unwrap();
        assert_eq!(&file[..4], b"icns");
        assert!(draw(&[]).is_none() && draw(b"no icon").is_none() && draw(&ico(|_, _| [0; 4])).is_none());
        // One of two pictures cannot be read.
        let good = ico(|_, _| [0, 0, 255, 255]);
        let mut file = good[..22].to_vec();
        file[4] = 2;
        file[18] += 16;
        file.extend([32, 32, 0, 0, 1, 0, 32, 0, 9, 0, 0, 0]);
        file.extend((good.len() as u32 + 16).to_le_bytes());
        file.extend(&good[22..]);
        file.extend(*b"no image.");
        assert!(draw(&file).is_some());
    }
    #[test]
    fn looks() {
        let of = |f: fn(usize, usize) -> bool, c: [f64; 3]| {
            Look::from_pixels(100, |x, y| if f(x, y) { [c[0], c[1], c[2], 1.0] } else { [0.0; 4] }).unwrap()
        };
        let full = of(|_, _| true, [1.0; 3]);
        assert!(full.is_full && full.part == [0.0, 0.0, 1.0, 1.0]);
        let portrait = of(|x, y| x >= 20 && x < 80 && y >= 10, [0.9, 0.9, 0.9]);
        assert!(portrait.is_cut && !portrait.is_full && portrait.part == [0.2, 0.1, 0.8, 1.0]);
        let ball = of(|x, y| (x as i32 - 50).pow(2) + (y as i32 - 50).pow(2) < 900, [0.0, 0.0, 0.2]);
        assert!(!ball.is_cut && ball.colors[1][2] > 0.8);
    }
}
