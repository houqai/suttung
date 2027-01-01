//! Packed textures, DXT1 to DXT5, for copies that need their pixels: turned, in another size or in another format.
//!
//! A block has 16 pixels: two colours and the two mixtures of them, with 2 bits for each pixel. Alpha comes before that,
//! with 4 bits for each pixel, or in the same way as the colours.
use super::pixels::{cut, Picture};
use crate::d3d9::formats::{code, A8R8G8B8};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// At most one bit of alpha.
    Plain,
    /// Four bits of alpha.
    Direct,
    /// Two values of alpha, and mixtures.
    Mixed,
}
fn kind(format: u32) -> Option<Kind> {
    Some(match format {
        f if f == code(b"DXT1") => Kind::Plain,
        f if f == code(b"DXT2") || f == code(b"DXT3") => Kind::Direct,
        f if f == code(b"DXT4") || f == code(b"DXT5") => Kind::Mixed,
        _ => return None,
    })
}
pub fn is_packed(format: u32) -> bool {
    kind(format).is_some()
}
impl Kind {
    fn bytes(self) -> usize {
        if self == Kind::Plain { 8 } else { 16 }
    }
    /// The bits of alpha and of the colour for each pixel. What is not for a single pixel stays apart.
    fn split(self, block: &[u8]) -> (u64, u64) {
        let word = |at: usize| u64::from_le_bytes(block[at..at + 8].try_into().unwrap());
        if self == Kind::Plain { (0, word(0)) } else { (word(0), word(8)) }
    }
}

fn widened(c: u16) -> [u32; 3] {
    let (r, g, b) = (u32::from(c >> 11), u32::from(c >> 5 & 63), u32::from(c & 31));
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}
/// The four colours of a block, with alpha.
fn colors_of(kind: Kind, bits: u64) -> [u32; 4] {
    let (a, b) = (bits as u16, (bits >> 16) as u16);
    let (x, y) = (widened(a), widened(b));
    let mix = |p: u32, q: u32| -> [u32; 3] { std::array::from_fn(|i| (x[i] * p + y[i] * q) / (p + q)) };
    let full = |c: [u32; 3]| 0xff00_0000 | c[0] << 16 | c[1] << 8 | c[2];
    if kind == Kind::Plain && a <= b { [full(x), full(y), full(mix(1, 1)), 0] } else { [full(x), full(y), full(mix(2, 1)), full(mix(1, 2))] }
}
fn alphas_of(bits: u64) -> [u32; 8] {
    let (a, b) = (bits as u32 & 255, bits as u32 >> 8 & 255);
    std::array::from_fn(|i| match i as u32 {
        0 => a,
        1 => b,
        i if a > b => (a * (8 - i) + b * (i - 1)) / 7,
        6 => 0,
        7 => 255,
        i => (a * (6 - i) + b * (i - 1)) / 5,
    })
}
fn unpack_block(kind: Kind, block: &[u8]) -> [u32; 16] {
    let (alpha, color) = kind.split(block);
    let (colors, alphas) = (colors_of(kind, color), alphas_of(alpha));
    std::array::from_fn(|i| {
        let pixel = colors[(color >> (32 + i * 2) & 3) as usize];
        match kind {
            Kind::Plain => pixel,
            Kind::Direct => pixel & 0xff_ffff | (alpha >> (i * 4) & 15) as u32 * 17 << 24,
            Kind::Mixed => pixel & 0xff_ffff | alphas[(alpha >> (16 + i * 3) & 7) as usize] << 24,
        }
    })
}
/// The two colours are the ends of the box around all colours, along its longest side.
fn pack_block(kind: Kind, pixels: &[u32; 16]) -> Vec<u8> {
    let part = |p: u32, i: usize| (p >> (16 - i * 8) & 255) as i32;
    let is_clear = |p: u32| kind == Kind::Plain && p >> 24 < 128;
    let seen: Vec<u32> = pixels.iter().copied().filter(|p| !is_clear(*p)).collect();
    let (mut low, mut high) = ([0i32; 3], [0i32; 3]);
    for i in 0..3 {
        low[i] = seen.iter().map(|p| part(*p, i)).min().unwrap_or(0);
        high[i] = seen.iter().map(|p| part(*p, i)).max().unwrap_or(0);
    }
    // Where one part gets smaller while the longest one gets larger, the ends change places.
    let longest = (0..3).max_by_key(|i| high[*i] - low[*i]).unwrap();
    let middle: [i32; 3] = std::array::from_fn(|i| (low[i] + high[i]) / 2);
    for i in 0..3 {
        let together: i32 = seen.iter().map(|p| (part(*p, i) - middle[i]) * (part(*p, longest) - middle[longest])).sum();
        if together < 0 {
            std::mem::swap(&mut low[i], &mut high[i]);
        }
    }
    let narrow = |c: [i32; 3]| {
        let to = |n: i32, most: i32| ((n * most + 127) / 255) as u16;
        to(c[0], 31) << 11 | to(c[1], 63) << 5 | to(c[2], 31)
    };
    let (mut a, mut b) = (narrow(high), narrow(low));
    // The order of both says whether there is a clear colour.
    let wants_clear = seen.len() < 16;
    if (a < b) != wants_clear && a != b {
        std::mem::swap(&mut a, &mut b);
    }
    let mut bits = u64::from(a) | u64::from(b) << 16;
    let colors = colors_of(kind, bits);
    let has_clear = kind == Kind::Plain && a <= b;
    for (i, p) in pixels.iter().enumerate() {
        let distance = |c: u32| (0..3).map(|i| (part(c, i) - part(*p, i)).pow(2)).sum::<i32>();
        let best = if is_clear(*p) { 3 } else { (0..if has_clear { 3 } else { 4 }).min_by_key(|n| distance(colors[*n])).unwrap() };
        bits |= (best as u64) << (32 + i * 2);
    }
    let mut out = Vec::with_capacity(16);
    let alpha = |p: u32| p >> 24;
    match kind {
        Kind::Plain => {}
        Kind::Direct => {
            let all = pixels.iter().enumerate().fold(0u64, |all, (i, p)| all | u64::from((alpha(*p) + 8) / 17) << (i * 4));
            out.extend(all.to_le_bytes());
        }
        Kind::Mixed => {
            let (least, most) = (pixels.iter().map(|p| alpha(*p)).min().unwrap(), pixels.iter().map(|p| alpha(*p)).max().unwrap());
            let mut all = u64::from(most) | u64::from(least) << 8;
            let alphas = alphas_of(all);
            for (i, p) in pixels.iter().enumerate() {
                let best = (0..8).min_by_key(|n| alphas[*n].abs_diff(alpha(*p))).unwrap();
                all |= (best as u64) << (16 + i * 3);
            }
            out.extend(all.to_le_bytes());
        }
    }
    out.extend(bits.to_le_bytes());
    out
}
/// The same block with its pixels in other places. `from` tells for each pixel which one it was.
fn moved(kind: Kind, block: &[u8], from: impl Fn(usize) -> usize) -> Vec<u8> {
    let (alpha, color) = kind.split(block);
    let shuffled = |bits: u64, first: usize, size: usize| {
        let mask = (1u64 << size) - 1;
        let fixed = bits & ((1u64 << first) - 1);
        (0..16).fold(fixed, |all, i| all | (bits >> (first + from(i) * size) & mask) << (first + i * size))
    };
    let mut out = Vec::with_capacity(16);
    match kind {
        Kind::Plain => {}
        Kind::Direct => out.extend(shuffled(alpha, 0, 4).to_le_bytes()),
        Kind::Mixed => out.extend(shuffled(alpha, 16, 3).to_le_bytes()),
    }
    out.extend(shuffled(color, 32, 2).to_le_bytes());
    out
}

unsafe fn block_at(p: &Picture, kind: Kind, x: usize, y: usize) -> *mut u8 {
    (p.at + y * p.row + x * kind.bytes()) as *mut u8
}
/// All pixels as A8R8G8B8. The memory belongs to the result.
pub unsafe fn unpacked(from: &Picture) -> Option<(Vec<u32>, Picture)> {
    let kind = kind(from.format)?;
    let (width, height) = (from.width as usize, from.height as usize);
    let mut memory = vec![0u32; width * height];
    for y in (0..height).step_by(4) {
        for x in (0..width).step_by(4) {
            let block = std::slice::from_raw_parts(block_at(from, kind, x / 4, y / 4), kind.bytes());
            for (i, pixel) in unpack_block(kind, block).into_iter().enumerate() {
                let (x, y) = (x + i % 4, y + i / 4);
                if x < width && y < height {
                    memory[y * width + x] = pixel;
                }
            }
        }
    }
    let picture = Picture { at: memory.as_mut_ptr() as usize, row: width * 4, format: A8R8G8B8, ..*from };
    Some((memory, picture))
}
/// Packs all blocks that have a pixel in `part`.
pub unsafe fn pack(from: &[u32], to: &Picture, part: [i32; 4]) {
    let Some(kind) = kind(to.format) else { return };
    let [left, top, right, bottom] = cut(part, to.whole()).map(|n| n as usize);
    let (width, height) = (to.width as usize, to.height as usize);
    for y in (top / 4 * 4..bottom).step_by(4) {
        for x in (left / 4 * 4..right).step_by(4) {
            // At the edges, the last pixels repeat.
            let pixels = std::array::from_fn(|i| from[(y + i / 4).min(height - 1) * width + (x + i % 4).min(width - 1)]);
            let block = pack_block(kind, &pixels);
            std::ptr::copy_nonoverlapping(block.as_ptr(), block_at(to, kind, x / 4, y / 4), block.len());
        }
    }
}
/// Turns whole blocks by 90 degrees without a loss. None if the part does not consist of whole ones.
pub unsafe fn turned(from: &Picture, part: [i32; 4], is_clockwise: bool) -> Option<(Vec<u32>, Picture)> {
    let kind = kind(from.format)?;
    if part.iter().any(|n| n % 4 != 0) {
        return None;
    }
    let [left, top, right, bottom] = part.map(|n| n as usize / 4);
    let (columns, rows) = (right - left, bottom - top);
    let size = kind.bytes();
    let mut memory = vec![0u32; rows * columns * size / 4];
    let to = Picture {
        at: memory.as_mut_ptr() as usize, row: rows * size, width: rows as u32 * 4, height: columns as u32 * 4, format: from.format,
    };
    // Where a pixel of the new picture was in the old one
    let old = |x: usize, y: usize, width: usize, height: usize| if is_clockwise { (y, height - 1 - x) } else { (width - 1 - y, x) };
    for y in 0..columns {
        for x in 0..rows {
            let (from_x, from_y) = old(x, y, columns, rows);
            let block = std::slice::from_raw_parts(block_at(from, kind, left + from_x, top + from_y), size);
            let new = moved(kind, block, |i| {
                let (x, y) = old(i % 4, i / 4, 4, 4);
                y * 4 + x
            });
            std::ptr::copy_nonoverlapping(new.as_ptr(), block_at(&to, kind, x, y), size);
        }
    }
    Some((memory, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_survive_packing() {
        // Two colours, one of them partly clear
        let pixels: [u32; 16] = std::array::from_fn(|i| if i % 3 == 0 { 0xffff_0000 } else { 0x0000_00ff });
        for (name, kind) in [(b"DXT3", Kind::Direct), (b"DXT5", Kind::Mixed)] {
            assert_eq!(unpack_block(super::kind(code(name)).unwrap(), &pack_block(kind, &pixels)), pixels);
        }
        let solid = pixels.map(|p| p | 0xff00_0000);
        assert_eq!(unpack_block(Kind::Plain, &pack_block(Kind::Plain, &solid)), solid);
        let clear = unpack_block(Kind::Plain, &pack_block(Kind::Plain, &pixels));
        assert!(clear.iter().enumerate().all(|(i, p)| *p == if i % 3 == 0 { 0xffff_0000 } else { 0 }), "{clear:x?}");
    }
    #[test]
    fn blocks_turn_without_a_loss() {
        let pixels: [u32; 16] = std::array::from_fn(|i| 0xff00_0000 | if i == 1 { 0xff } else { 0xff00 });
        for format in [b"DXT1", b"DXT3", b"DXT5"] {
            let kind = kind(code(format)).unwrap();
            let mut memory = pack_block(kind, &pixels);
            let from = Picture { at: memory.as_mut_ptr() as usize, row: kind.bytes(), width: 4, height: 4, format: code(format) };
            let (_memory, new) = unsafe { turned(&from, from.whole(), true) }.unwrap();
            let (out, _) = unsafe { unpacked(&new) }.unwrap();
            // The second pixel of the first row comes to the second row of the last column.
            assert!(out.iter().enumerate().all(|(i, p)| *p == if i == 7 { 0xff00_00ff } else { 0xff00_ff00 }), "{out:x?}");
        }
    }
}
