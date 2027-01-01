//! Formats of DXGI and what they are in Metal.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Float,
    Uint,
    Sint,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    /// MTLPixelFormat, or 0 if there can be no textures of this format.
    pub pixel: u32,
    /// MTLVertexFormat, or 0.
    pub vertex: u32,
    /// The size of a texel, or of a compressed block.
    pub bytes: u32,
    /// The width and height of a block.
    pub block: u32,
    pub kind: Kind,
    /// Where red, green, blue and alpha come from, as MTLTextureSwizzle.
    pub swizzle: Option<[u8; 4]>,
}

/// In the number that tells shaders where a view of a buffer starts: each texel is three numbers of the texture.
pub const TRIPLE: u32 = 1 << 31;
impl Format {
    /// The format of the texture for a buffer, and TRIPLE or 0. Metal has none with three numbers of 32 bits, so
    /// shaders read those one by one. None if there is no such texture.
    pub fn in_buffer(self) -> Option<(Format, u32)> {
        if self.pixel != 0 {
            return Some((self, 0));
        }
        let single = match self.kind {
            Kind::Float => R32_FLOAT,
            Kind::Uint => R32_UINT,
            Kind::Sint => R32_SINT,
        };
        if self.bytes == 12 { Some((format(single)?, TRIPLE)) } else { None }
    }
}

pub const R32_FLOAT: u32 = 41;
pub const R32_SINT: u32 = 43;
pub const R16G16B16A16_FLOAT: u32 = 10;
pub const R10G10B10A2_UNORM: u32 = 24;
pub const R10G10B10A2_UINT: u32 = 25;
pub const R8G8B8A8_UNORM: u32 = 28;
pub const B8G8R8A8_UNORM: u32 = 87;
pub const B8G8R8X8_UNORM: u32 = 88;
pub const B8G8R8A8_UNORM_SRGB: u32 = 91;
pub const R32_UINT: u32 = 42;
pub const R8G8_UNORM: u32 = 49;
pub const R16_UINT: u32 = 57;
pub const NV12: u32 = 103;
/// Formats that only older versions of Direct3D have. DXGI has no numbers for them.
pub mod old {
    pub const L8: u32 = 200;
    pub const L8_SRGB: u32 = 201;
    pub const A8L8: u32 = 202;
    pub const L16: u32 = 203;
    pub const X8B8G8R8: u32 = 204;
    pub const X8B8G8R8_SRGB: u32 = 205;
    pub const X1R5G5B5: u32 = 206;
    pub const X4R4G4B4: u32 = 207;
    pub const A2R10G10B10: u32 = 208;
    pub const R16F: u32 = 209;
    pub const G16R16: u32 = 210;
    pub const G16R16F: u32 = 211;
    pub const R32F: u32 = 212;
    pub const G32R32F: u32 = 213;
    pub const V8U8: u32 = 214;
    pub const V16U16: u32 = 215;
    /// For vertices.
    pub const DEC3N: u32 = 216;
}

pub const DEPTH16: u32 = 250;
pub const DEPTH32: u32 = 252;
pub const DEPTH32_STENCIL8: u32 = 260;
const X32_STENCIL8: u32 = 261;

const ZERO: u8 = 0;
const ONE: u8 = 1;
const RED: u8 = 2;
const GREEN: u8 = 3;
const BLUE: u8 = 4;
const ALPHA: u8 = 5;

/// None for formats that are not supported at all. A typeless format counts as the most
/// common one of its group.
pub fn format(dxgi: u32) -> Option<Format> {
    use Kind::*;
    let plain = |pixel, vertex, bytes, kind| Some(Format { pixel, vertex, bytes, block: 1, kind, swizzle: None });
    let packed = |pixel, bytes| Some(Format { pixel, vertex: 0, bytes, block: 4, kind: Float, swizzle: None });
    let swizzled = |pixel, vertex, bytes, kind, swizzle| {
        Some(Format { pixel, vertex, bytes, block: 1, kind, swizzle: Some(swizzle) })
    };
    match dxgi {
        1 | 2 => plain(125, 31, 16, Float),
        3 => plain(123, 39, 16, Uint),
        4 => plain(124, 35, 16, Sint),
        5 | 6 => plain(0, 30, 12, Float),
        7 => plain(0, 38, 12, Uint),
        8 => plain(0, 34, 12, Sint),
        9 | 10 => plain(115, 27, 8, Float),
        11 => plain(110, 21, 8, Float),
        12 => plain(113, 15, 8, Uint),
        13 => plain(112, 24, 8, Float),
        14 => plain(114, 18, 8, Sint),
        15 | 16 => plain(105, 29, 8, Float),
        17 => plain(103, 37, 8, Uint),
        18 => plain(104, 33, 8, Sint),
        19..=21 => plain(DEPTH32_STENCIL8, 0, 8, Float),
        22 | 47 => swizzled(X32_STENCIL8, 0, if dxgi == 22 { 8 } else { 4 }, Uint, [ZERO, RED, ZERO, ONE]),
        23 | 24 => plain(90, 41, 4, Float),
        // Metal only reads such vertices as fractions, so shaders get one number and take it apart.
        R10G10B10A2_UINT => plain(91, 36, 4, Uint),
        26 => plain(92, 54, 4, Float),
        27 | 28 => plain(70, 9, 4, Float),
        29 => plain(71, 0, 4, Float),
        30 => plain(73, 3, 4, Uint),
        31 => plain(72, 12, 4, Float),
        32 => plain(74, 6, 4, Sint),
        33 | 34 => plain(65, 25, 4, Float),
        35 => plain(60, 19, 4, Float),
        36 => plain(63, 13, 4, Uint),
        37 => plain(62, 22, 4, Float),
        38 => plain(64, 16, 4, Sint),
        40 => plain(DEPTH32, 0, 4, Float),
        39 | 41 => plain(55, 28, 4, Float),
        42 => plain(53, 36, 4, Uint),
        43 => plain(54, 32, 4, Sint),
        44..=46 => plain(DEPTH32_STENCIL8, 0, 4, Float),
        48 | 49 => plain(30, 7, 2, Float),
        50 => plain(33, 1, 2, Uint),
        51 => plain(32, 10, 2, Float),
        52 => plain(34, 4, 2, Sint),
        55 => plain(DEPTH16, 0, 2, Float),
        53 | 54 => plain(25, 53, 2, Float),
        56 => plain(20, 51, 2, Float),
        57 => plain(23, 49, 2, Uint),
        58 => plain(22, 52, 2, Float),
        59 => plain(24, 50, 2, Sint),
        60 | 61 => plain(10, 47, 1, Float),
        62 => plain(13, 45, 1, Uint),
        63 => plain(12, 48, 1, Float),
        64 => plain(14, 46, 1, Sint),
        65 => plain(1, 0, 1, Float),
        67 => plain(93, 55, 4, Float),
        70 | 71 => packed(130, 8),
        72 => packed(131, 8),
        73 | 74 => packed(132, 16),
        75 => packed(133, 16),
        76 | 77 => packed(134, 16),
        78 => packed(135, 16),
        79 | 80 => packed(140, 8),
        81 => packed(141, 8),
        82 | 83 => packed(142, 16),
        84 => packed(143, 16),
        85 => plain(40, 0, 2, Float),
        86 => plain(43, 0, 2, Float),
        87 | 90 => plain(80, 42, 4, Float),
        91 => plain(81, 0, 4, Float),
        88 | 92 => swizzled(80, 42, 4, Float, [RED, GREEN, BLUE, ONE]),
        93 => swizzled(81, 0, 4, Float, [RED, GREEN, BLUE, ONE]),
        94 | 95 => packed(151, 16),
        96 => packed(150, 16),
        97 | 98 => packed(152, 16),
        99 => packed(153, 16),
        // The first of two planes.
        NV12 => plain(10, 0, 1, Float),
        // Components that are missing in formats of Direct3D 9 count as one.
        old::L8 => swizzled(10, 0, 1, Float, [RED, RED, RED, ONE]),
        old::L8_SRGB => swizzled(11, 0, 1, Float, [RED, RED, RED, ONE]),
        old::A8L8 => swizzled(30, 0, 2, Float, [RED, RED, RED, GREEN]),
        old::L16 => swizzled(20, 0, 2, Float, [RED, RED, RED, ONE]),
        old::X8B8G8R8 => swizzled(70, 0, 4, Float, [RED, GREEN, BLUE, ONE]),
        old::X8B8G8R8_SRGB => swizzled(71, 0, 4, Float, [RED, GREEN, BLUE, ONE]),
        old::X1R5G5B5 => swizzled(43, 0, 2, Float, [RED, GREEN, BLUE, ONE]),
        old::X4R4G4B4 => swizzled(42, 0, 2, Float, [GREEN, BLUE, ALPHA, ONE]),
        old::A2R10G10B10 => plain(94, 0, 4, Float),
        old::R16F => swizzled(25, 0, 2, Float, [RED, ONE, ONE, ONE]),
        old::G16R16 => swizzled(60, 0, 4, Float, [RED, GREEN, ONE, ONE]),
        old::G16R16F => swizzled(65, 0, 4, Float, [RED, GREEN, ONE, ONE]),
        old::R32F => swizzled(55, 0, 4, Float, [RED, ONE, ONE, ONE]),
        old::G32R32F => swizzled(105, 0, 8, Float, [RED, GREEN, ONE, ONE]),
        old::V8U8 => swizzled(32, 0, 2, Float, [RED, GREEN, ONE, ONE]),
        old::V16U16 => swizzled(62, 0, 4, Float, [RED, GREEN, ONE, ONE]),
        old::DEC3N => plain(0, 40, 4, Float),
        // Metal has the components of this one in the opposite order.
        115 => swizzled(42, 0, 2, Float, [GREEN, BLUE, ALPHA, RED]),
        _ => None,
    }
}

pub fn is_typeless(dxgi: u32) -> bool {
    matches!(dxgi, 1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 44 | 48 | 53 | 60 | 70 | 73 | 76 | 79 | 82 | 90 | 92 | 94 | 97)
}
/// What a texture must be if it is ever used as a depth buffer.
pub fn depth(dxgi: u32) -> Option<u32> {
    match dxgi {
        53 | 55 => Some(DEPTH16),
        39 | 40 => Some(DEPTH32),
        19 | 20 | 44 | 45 => Some(DEPTH32_STENCIL8),
        _ => None,
    }
}
pub fn is_depth(pixel: u32) -> bool {
    pixel >= DEPTH16 && pixel < 300
}
pub fn has_stencil(pixel: u32) -> bool {
    pixel == DEPTH32_STENCIL8
}
/// The bytes of one texel of a depth-stencil format, as Direct3D lays it out in memory.
pub fn depth_stencil_bytes(dxgi: u32) -> Option<u32> {
    match dxgi {
        19..=21 => Some(8),
        44..=46 => Some(4),
        _ => None,
    }
}
pub fn is_srgb(pixel: u32) -> bool {
    matches!(pixel, 71 | 81 | 131 | 133 | 135 | 153)
}
