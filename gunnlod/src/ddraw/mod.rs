//! DirectDraw, and Direct3D up to version 7, which belongs to it.
//!
//! A surface has its pixels in memory, where the program reads and writes them, and where `pixels` copies them. If
//! Direct3D uses a surface, it also has a texture, and it notes which one of both is newer.
//! - `object` is where programs begin: the sizes of the screen and how the program shares it with others.
//! - `surface` has the surfaces, `small` palettes and clippers, and `stage` brings the primary surface to the window.
//! - `scene` is Direct3D. It draws with the device of Direct3D 8. `older` has the objects that came to an end with
//!   version 7: lights, materials, viewports and buffers with commands.
//!
//! Structures have addresses in the middle, so most are read and written number by number: see `Desc`.
#![allow(non_snake_case)]
mod object;
mod older;
mod packed;
mod pixels;
mod scene;
mod small;
mod stage;
mod surface;

use crate::com::*;

pub use object::{
    DirectDrawCreate, DirectDrawCreateClipper, DirectDrawCreateEx, DirectDrawEnumerateA, DirectDrawEnumerateExA,
    DirectDrawEnumerateExW, DirectDrawEnumerateW, CLASSES,
};
pub use object::create_instance;

/// The errors of DirectDraw and Direct3D, which count in the same row.
pub const fn error(n: u32) -> Hresult {
    0x8876_0000 | n
}
pub const INVALID_PARAMETERS: Hresult = E_INVALIDARG;
pub const NOT_FOUND: Hresult = error(255);
pub const UNSUPPORTED: Hresult = E_NOTIMPL;
pub const INVALID_RECT: Hresult = error(150);

/// Reads a number in a structure of the program.
pub unsafe fn get(at: usize, offset: usize) -> u32 {
    ((at + offset) as *const u32).read_unaligned()
}
pub unsafe fn put(at: usize, offset: usize, value: u32) {
    ((at + offset) as *mut u32).write_unaligned(value)
}
pub unsafe fn get_float(at: usize, offset: usize) -> f32 {
    f32::from_bits(get(at, offset))
}
/// An address, which has the size of the program's ones.
pub unsafe fn get_address(at: usize, offset: usize) -> usize {
    if narrow::is_on() { get(at, offset) as usize } else { ((at + offset) as *const usize).read_unaligned() }
}
pub unsafe fn put_address(at: usize, offset: usize, value: usize) {
    if narrow::is_on() { put(at, offset, value as u32) } else { ((at + offset) as *mut usize).write_unaligned(value) }
}
pub unsafe fn get_rect(at: usize) -> Option<[i32; 4]> {
    (at != 0).then(|| (at as *const [i32; 4]).read_unaligned())
}

/// What a surface can be, DDSCAPS.
pub mod caps {
    pub const BACK_BUFFER: u32 = 4;
    pub const COMPLEX: u32 = 8;
    pub const FLIP: u32 = 0x10;
    pub const FRONT_BUFFER: u32 = 0x20;
    pub const PLAIN: u32 = 0x40;
    pub const OVERLAY: u32 = 0x80;
    pub const PRIMARY: u32 = 0x200;
    pub const SYSTEM_MEMORY: u32 = 0x800;
    pub const TEXTURE: u32 = 0x1000;
    pub const TARGET: u32 = 0x2000;
    pub const VIDEO_MEMORY: u32 = 0x4000;
    pub const VISIBLE: u32 = 0x8000;
    pub const DEPTH: u32 = 0x2_0000;
    pub const MIPS: u32 = 0x40_0000;
    pub const LOCAL_MEMORY: u32 = 0x1000_0000;
    /// Of the second number.
    pub const CUBE: u32 = 0x200;
    pub const ALL_FACES: u32 = 0xfc00;
    pub const LOWER_LEVEL: u32 = 0x1_0000;
    pub const MANAGED: u32 = 0x10 | 0x2_0000;
}
/// Which fields of a description count, DDSD.
pub mod has {
    pub const CAPS: u32 = 1;
    pub const HEIGHT: u32 = 2;
    pub const WIDTH: u32 = 4;
    pub const PITCH: u32 = 8;
    pub const BACK_BUFFERS: u32 = 0x20;
    pub const DEPTH_BITS: u32 = 0x40;
    pub const MEMORY: u32 = 0x800;
    pub const FORMAT: u32 = 0x1000;
    /// Four of them, in the order of the keys.
    pub const KEYS: u32 = 0x2000;
    pub const MIPS: u32 = 0x2_0000;
    pub const REFRESH_RATE: u32 = 0x4_0000;
    pub const LINEAR_SIZE: u32 = 0x8_0000;
    pub const STAGE: u32 = 0x10_0000;
}
/// Numbers of the keys: for overlays and copies, both for the target and for the source.
pub const OVERLAY_TARGET_KEY: usize = 0;
pub const TARGET_KEY: usize = 1;
pub const OVERLAY_SOURCE_KEY: usize = 2;
pub const SOURCE_KEY: usize = 3;

/// DDSURFACEDESC, or the longer DDSURFACEDESC2 of version 4 and later.
#[derive(Clone, Copy, Default, Debug)]
pub struct Desc {
    pub has: u32,
    pub height: u32,
    pub width: u32,
    pub pitch: u32,
    pub back_buffers: u32,
    /// The number of levels, the refresh rate or the bits of a depth buffer.
    pub number: u32,
    pub memory: usize,
    pub keys: [[u32; 2]; 4],
    pub format: [u32; 8],
    pub caps: [u32; 4],
    pub stage: u32,
}
impl Desc {
    pub fn size(is_new: bool) -> usize {
        match (is_new, narrow::is_on()) {
            (false, true) => 108,
            (false, false) => 120,
            (true, true) => 124,
            (true, false) => 136,
        }
    }
    /// Where the address is, and how far everything after it is moved.
    fn places() -> (usize, usize) {
        if narrow::is_on() { (36, 0) } else { (40, 8) }
    }
    pub unsafe fn read(at: usize, is_new: bool) -> Desc {
        let (memory, moved) = Desc::places();
        let n = |offset| get(at, offset);
        let after = |offset| get(at, offset + moved);
        Desc {
            has: n(4), height: n(8), width: n(12), pitch: n(16), back_buffers: n(20), number: n(24),
            memory: get_address(at, memory),
            keys: std::array::from_fn(|i| [after(40 + i * 8), after(44 + i * 8)]),
            format: std::array::from_fn(|i| after(72 + i * 4)),
            caps: std::array::from_fn(|i| if i == 0 || is_new { after(104 + i * 4) } else { 0 }),
            stage: if is_new { after(120) } else { 0 },
        }
    }
    pub unsafe fn write(&self, at: usize, is_new: bool) {
        let size = Desc::size(is_new);
        std::ptr::write_bytes(at as *mut u8, 0, size);
        let (memory, moved) = Desc::places();
        for (i, n) in [size as u32, self.has, self.height, self.width, self.pitch, self.back_buffers, self.number].into_iter().enumerate() {
            put(at, i * 4, n);
        }
        put_address(at, memory, self.memory);
        for (i, n) in self.keys.as_flattened().iter().chain(&self.format).enumerate() {
            put(at, 40 + moved + i * 4, *n);
        }
        for (i, n) in self.caps.iter().enumerate().take(if is_new { 4 } else { 1 }) {
            put(at, 104 + moved + i * 4, *n);
        }
        if is_new {
            put(at, 120 + moved, self.stage);
        }
    }
    /// Gives the description to a function of the program, which needs an address that it can read.
    pub unsafe fn lend<R>(&self, is_new: bool, f: impl FnOnce(usize) -> R) -> R {
        let memory = vec![0u64; Desc::size(is_new).div_ceil(8)];
        self.write(memory.as_ptr() as usize, is_new);
        f(memory.as_ptr() as usize)
    }
}
