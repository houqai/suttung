//! The formats of Direct3D 8 and 9, D3DFORMAT, and what they are for the graphics card.
use crate::format::{self, old};

pub const R8G8B8: u32 = 20;
pub const A8R8G8B8: u32 = 21;
pub const X8R8G8B8: u32 = 22;
pub const R5G6B5: u32 = 23;
pub const X1R5G5B5: u32 = 24;
pub const A1R5G5B5: u32 = 25;
pub const P8: u32 = 41;
pub const INDEX16: u32 = 101;
pub const INDEX32: u32 = 102;
pub const VERTEX_DATA: u32 = 100;
/// Codes of four letters.
pub const fn code(letters: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*letters)
}
/// A colour buffer that nothing is drawn to.
pub const NULL: u32 = code(b"NULL");
/// Depth that shaders read as a number.
pub const INTZ: u32 = code(b"INTZ");

/// How the texels of a program become those of a texture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    R8G8B8,
    Palette,
    AlphaPalette,
    A4L4,
    R3G3B2,
    A8R3G3B2,
    /// Two pixels share their colour. The brightness comes first, or second.
    Yuy2,
    Uyvy,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OldFormat {
    /// The number of DXGI, or one from `format::old`.
    pub dxgi: u32,
    /// The same for colours that are stored as sRGB, or the same number.
    pub srgb: u32,
    /// The size of a texel or of a block, in the memory of the program.
    pub bytes: u32,
    pub block: u32,
    pub change: Option<Change>,
    /// The number for views that read a depth buffer.
    pub depth_view: u32,
}
pub fn of(d3d: u32) -> Option<OldFormat> {
    let plain = |dxgi, bytes| Some(OldFormat { dxgi, srgb: dxgi, bytes, block: 1, change: None, depth_view: 0 });
    let srgb = |dxgi, srgb, bytes| Some(OldFormat { dxgi, srgb, bytes, block: 1, change: None, depth_view: 0 });
    let packed = |dxgi, srgb, bytes| Some(OldFormat { dxgi, srgb, bytes, block: 4, change: None, depth_view: 0 });
    let depth = |dxgi, depth_view, bytes| Some(OldFormat { dxgi, srgb: dxgi, bytes, block: 1, change: None, depth_view });
    let changed = |dxgi, srgb, bytes, change| {
        Some(OldFormat { dxgi, srgb, bytes, block: 1, change: Some(change), depth_view: 0 })
    };
    match d3d {
        R8G8B8 => changed(88, 93, 3, Change::R8G8B8),
        A8R8G8B8 => srgb(87, 91, 4),
        X8R8G8B8 => srgb(88, 93, 4),
        R5G6B5 => plain(85, 2),
        X1R5G5B5 => plain(old::X1R5G5B5, 2),
        A1R5G5B5 => plain(86, 2),
        26 => plain(115, 2),                              // A4R4G4B4
        27 => changed(88, 93, 1, Change::R3G3B2),
        28 => plain(65, 1),                               // A8
        29 => changed(87, 91, 2, Change::A8R3G3B2),
        30 => plain(old::X4R4G4B4, 2),
        31 => plain(24, 4),                               // A2B10G10R10
        32 => srgb(28, 29, 4),                            // A8B8G8R8
        33 => srgb(old::X8B8G8R8, old::X8B8G8R8_SRGB, 4),
        34 => plain(old::G16R16, 4),
        35 => plain(old::A2R10G10B10, 4),
        36 => plain(11, 8),                               // A16B16G16R16
        40 => changed(87, 91, 2, Change::AlphaPalette),
        P8 => changed(87, 91, 1, Change::Palette),
        50 => srgb(old::L8, old::L8_SRGB, 1),
        51 => plain(old::A8L8, 2),
        52 => changed(old::A8L8, old::A8L8, 1, Change::A4L4),
        60 => plain(old::V8U8, 2),
        63 => plain(31, 4),                               // Q8W8V8U8
        64 => plain(old::V16U16, 4),
        81 => plain(old::L16, 2),
        110 => plain(13, 8),                              // Q16W16V16U16
        111 => plain(old::R16F, 2),
        112 => plain(old::G16R16F, 4),
        113 => plain(10, 8),                              // A16B16G16R16F
        114 => plain(old::R32F, 4),
        115 => plain(old::G32R32F, 8),
        116 => plain(2, 16),                              // A32B32G32R32F
        70 | 80 => depth(55, 55, 2),                      // D16
        71 | 82 => depth(40, 40, 4),                      // D32
        73 | 75 | 77 | 79 | 83 => depth(45, 45, 4),       // those with 24 bits, and a stencil
        INTZ => depth(44, 46, 4),
        NULL => plain(88, 4),
        d if d == code(b"DXT1") => packed(71, 72, 8),
        d if d == code(b"DXT2") || d == code(b"DXT3") => packed(74, 75, 16),
        d if d == code(b"DXT4") || d == code(b"DXT5") => packed(77, 78, 16),
        d if d == code(b"ATI1") => packed(80, 80, 8),
        d if d == code(b"ATI2") => packed(83, 83, 16),
        d if d == code(b"YUY2") => changed(88, 88, 2, Change::Yuy2),
        d if d == code(b"UYVY") => changed(88, 88, 2, Change::Uyvy),
        _ => None,
    }
}
impl OldFormat {
    pub fn is_depth(&self) -> bool {
        self.depth_view != 0
    }
    /// The size of a row in the memory of the program, which counts in units of four bytes.
    pub fn row(&self, width: u32) -> usize {
        ((width.div_ceil(self.block) * self.bytes) as usize).next_multiple_of(4)
    }
    pub fn rows(&self, height: u32) -> usize {
        height.div_ceil(self.block) as usize
    }
    /// Whether the graphics card can draw to such a texture.
    pub fn is_target(&self) -> bool {
        let pixel = format::format(self.dxgi).map_or(0, |f| f.pixel);
        const A4B4G4R4: u32 = 42;
        self.block == 1 && self.change.is_none() && !self.is_depth() && pixel != 0
            // Metal has the components of this one elsewhere, and luminance has three of them.
            && !matches!(pixel, A4B4G4R4) && !matches!(self.dxgi, old::L8 | old::A8L8 | old::L16 | old::V8U8 | old::V16U16)
    }
}

impl Change {
    /// Converts a row with this many pixels to four bytes each, or to two for A4L4.
    pub fn row(self, from: &[u8], to: &mut [u8], width: usize, palette: &[[u8; 4]; 256]) {
        // Palettes have red first, textures have blue first.
        let entry = |i: u8| {
            let [r, g, b, a] = palette[i as usize];
            [b, g, r, a]
        };
        let small = |c: u8| {
            let (r, g, b) = (c >> 5, c >> 2 & 7, c & 3);
            [b * 85, (g as u32 * 255 / 7) as u8, (r as u32 * 255 / 7) as u8]
        };
        match self {
            Change::A4L4 => {
                for (to, c) in to.chunks_exact_mut(2).zip(from).take(width) {
                    to.copy_from_slice(&[(c & 15) * 17, (c >> 4) * 17]);
                }
            }
            Change::Yuy2 | Change::Uyvy => {
                for (x, to) in to.chunks_exact_mut(4).take(width).enumerate() {
                    let Some(pair) = from.get(x / 2 * 4..x / 2 * 4 + 4) else { break };
                    let (y, u, v) = match self {
                        Change::Yuy2 => (pair[x % 2 * 2], pair[1], pair[3]),
                        _ => (pair[x % 2 * 2 + 1], pair[0], pair[2]),
                    };
                    let (y, u, v) = ((y as i32 - 16) * 298, u as i32 - 128, v as i32 - 128);
                    let byte = |n: i32| (n + 128 >> 8).clamp(0, 255) as u8;
                    to.copy_from_slice(&[byte(y + 516 * u), byte(y - 100 * u - 208 * v), byte(y + 409 * v), 255]);
                }
            }
            _ => {
                let size = match self {
                    Change::R8G8B8 => 3,
                    Change::AlphaPalette | Change::A8R3G3B2 => 2,
                    _ => 1,
                };
                for (to, c) in to.chunks_exact_mut(4).zip(from.chunks_exact(size)).take(width) {
                    let texel = match self {
                        Change::R8G8B8 => [c[0], c[1], c[2], 255],
                        Change::Palette => entry(c[0]),
                        Change::AlphaPalette => {
                            let [b, g, r, _] = entry(c[0]);
                            [b, g, r, c[1]]
                        }
                        _ => {
                            let [b, g, r] = small(c[0]);
                            [b, g, r, if size == 2 { c[1] } else { 255 }]
                        }
                    };
                    to.copy_from_slice(&texel);
                }
            }
        }
    }
}

/// D3DCOLOR has blue in the lowest byte.
pub fn color(c: u32) -> [f32; 4] {
    let [b, g, r, a] = c.to_le_bytes().map(|n| n as f32 / 255.0);
    [r, g, b, a]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        let mut palette = [[0; 4]; 256];
        palette[7] = [1, 2, 3, 4];
        let mut to = [0; 8];
        Change::Palette.row(&[7, 0], &mut to, 2, &palette);
        assert_eq!(to, [3, 2, 1, 4, 0, 0, 0, 0]);
        Change::R8G8B8.row(&[1, 2, 3, 4, 5, 6], &mut to, 2, &palette);
        assert_eq!(to, [1, 2, 3, 255, 4, 5, 6, 255]);
        Change::A4L4.row(&[0xf1], &mut to, 1, &palette);
        assert_eq!(to[..2], [17, 255]);
        // White and black in video.
        Change::Yuy2.row(&[235, 128, 16, 128], &mut to, 2, &palette);
        assert_eq!(to, [255, 255, 255, 255, 0, 0, 0, 255]);
    }
    #[test]
    fn all_formats_exist() {
        for d3d in (0..200).chain([b"DXT1", b"DXT2", b"DXT3", b"DXT4", b"DXT5", b"ATI1", b"ATI2"].map(code)) {
            let Some(f) = of(d3d) else { continue };
            for dxgi in [f.dxgi, f.srgb] {
                let real = format::format(dxgi).unwrap_or_else(|| panic!("{d3d} is {dxgi}"));
                assert!(real.pixel != 0 && real.block == f.block && (real.bytes == f.bytes || f.change.is_some()), "{d3d}");
            }
        }
    }
}
