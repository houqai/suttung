//! Palettes, and clippers, which say what part of the screen a program may draw to.
use super::object::DirectDraw;
use super::pixels::Palette;
use super::{get, get_rect, put, INVALID_PARAMETERS, NOT_FOUND};
use crate::com::*;
use crate::HOST;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;

const PALETTE: Guid = guid(0x6c14db84, 0xa733, 0x11ce, 0xa521_0020af0be560);
const CLIPPER: Guid = guid(0x6c14db85, 0xa733, 0x11ce, 0xa521_0020af0be560);

// --- Palettes ---

pub struct Colors {
    caps: u32,
    entries: Mutex<Box<Palette>>,
    /// Grows with each change, so that others see when they have to convert their pixels again.
    version: AtomicU32,
}
impl Class for Colors {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Colors, "IDirectDrawPalette"; [PALETTE] { GetPaletteCaps GetEntries InitializePalette SetEntries })
    }
}
/// The colours of surfaces without a palette.
pub fn usual() -> Palette {
    std::array::from_fn(|i| [i as u8, i as u8, i as u8, 0])
}
mod kind {
    pub const BITS_4: u32 = 1;
    pub const BYTES: u32 = 2;
    pub const BITS_8: u32 = 4;
    pub const ALL_256: u32 = 0x40;
    pub const BITS_1: u32 = 0x100;
    pub const BITS_2: u32 = 0x200;
}
impl Colors {
    pub unsafe fn new(caps: u32, from: usize) -> Result<Ref<Colors>, Hresult> {
        let count = match caps & (kind::BITS_1 | kind::BITS_2 | kind::BITS_4 | kind::BITS_8) {
            kind::BITS_1 => 2,
            kind::BITS_2 => 4,
            kind::BITS_4 => 16,
            kind::BITS_8 => 256,
            _ => return Err(INVALID_PARAMETERS),
        };
        if from == 0 || caps & kind::BYTES != 0 {
            return Err(INVALID_PARAMETERS);
        }
        let mut entries = Box::new([[0; 4]; 256]);
        std::ptr::copy_nonoverlapping(from as *const [u8; 4], entries.as_mut_ptr(), count);
        if count == 256 && caps & kind::ALL_256 == 0 {
            // The first and the last one belong to Windows.
            (entries[0], entries[255]) = ([0; 4], [255, 255, 255, 0]);
        }
        static NEXT: AtomicU32 = AtomicU32::new(1);
        // Palettes that take turns must not look the same.
        let version = AtomicU32::new(NEXT.fetch_add(1 << 16, SeqCst));
        Ok(Ref::new(Colors { caps, entries: Mutex::new(entries), version }))
    }
    pub fn entries(&self) -> Palette {
        **self.entries.lock().unwrap()
    }
    pub fn take(&self, entries: &Palette) {
        **self.entries.lock().unwrap() = *entries;
        self.version.fetch_add(1, SeqCst);
    }
    pub fn version(&self) -> u32 {
        self.version.load(SeqCst)
    }
}
unsafe extern "win64" fn GetPaletteCaps(this: This<Colors>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.caps;
    S_OK
}
unsafe extern "win64" fn InitializePalette(_this: This<Colors>, _object: usize, _flags: u32, _entries: usize) -> Hresult {
    super::error(5) // it is already
}
unsafe extern "win64" fn GetEntries(this: This<Colors>, _flags: u32, first: u32, count: u32, out: usize) -> Hresult {
    if out == 0 || first as usize + count as usize > 256 {
        return INVALID_PARAMETERS;
    }
    let entries = this.entries();
    std::ptr::copy_nonoverlapping(entries[first as usize..].as_ptr(), out as *mut [u8; 4], count as usize);
    S_OK
}
unsafe extern "win64" fn SetEntries(this: This<Colors>, _flags: u32, first: u32, count: u32, from: usize) -> Hresult {
    if from == 0 || first as usize + count as usize > 256 {
        return INVALID_PARAMETERS;
    }
    let mut entries = this.entries.lock().unwrap();
    for i in 0..count as usize {
        let to = first as usize + i;
        if !matches!(to, 0 | 255) || this.caps & kind::ALL_256 != 0 {
            entries[to] = ((from + i * 4) as *const [u8; 4]).read();
        }
    }
    this.version.fetch_add(1, SeqCst);
    S_OK
}

// --- Clippers ---

pub struct Clipper {
    /// The part of a window, or a list of rectangles.
    region: Mutex<(usize, Option<Vec<[i32; 4]>>)>,
}
impl Class for Clipper {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Clipper, "IDirectDrawClipper"; [CLIPPER] {
            GetClipList GetHWnd InitializeClipper IsClipListChanged SetClipList SetHWnd
        })
    }
}
impl Clipper {
    pub fn new() -> Ref<Clipper> {
        Ref::new(Clipper { region: Mutex::new((0, None)) })
    }
    pub fn window(&self) -> usize {
        self.region.lock().unwrap().0
    }
    /// The rectangles that may be drawn to. None stands for everything.
    pub fn parts(&self) -> Option<Vec<[i32; 4]>> {
        let region = self.region.lock().unwrap().clone();
        match region {
            (0, list) => list,
            (window, _) => Some(vec![client_area(window)]),
        }
    }
}
/// The client area of a window on the screen.
pub fn client_area(window: usize) -> [i32; 4] {
    let host = HOST.get().unwrap();
    let ((x, y), (width, height)) = ((host.client_origin)(window), (host.client_size)(window));
    [x, y, x + width as i32, y + height as i32]
}
/// RGNDATA has the length of its head, its kind, how many rectangles follow, their size, and the smallest one around all.
const HEAD: usize = 32;
unsafe extern "win64" fn GetClipList(this: This<Clipper>, within: usize, out: usize, size: *mut u32) -> Hresult {
    const TOO_SMALL: Hresult = super::error(566);
    const NO_LIST: Hresult = super::error(205);
    if size.is_null() {
        return INVALID_PARAMETERS;
    }
    let Some(mut list) = this.parts() else { return NO_LIST };
    if let Some(within) = get_rect(within) {
        list.iter_mut().for_each(|r| *r = super::pixels::cut(*r, within));
        list.retain(|r| !super::pixels::is_empty(*r));
    }
    let wanted = (HEAD + list.len() * 16) as u32;
    let room = std::mem::replace(&mut *size, wanted);
    if out == 0 {
        return S_OK;
    }
    if room < wanted {
        return TOO_SMALL;
    }
    let edge = |i: usize, f: fn(i32, i32) -> i32| list.iter().map(|r| r[i]).reduce(f).unwrap_or(0) as u32;
    let around = [edge(0, i32::min), edge(1, i32::min), edge(2, i32::max), edge(3, i32::max)];
    for (i, n) in [HEAD as u32, 1, list.len() as u32, list.len() as u32 * 16].into_iter().chain(around).enumerate() {
        put(out, i * 4, n);
    }
    for (i, n) in list.as_flattened().iter().enumerate() {
        put(out, HEAD + i * 4, *n as u32);
    }
    S_OK
}
unsafe extern "win64" fn GetHWnd(this: This<Clipper>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.window();
    S_OK
}
unsafe extern "win64" fn InitializeClipper(_this: This<Clipper>, _object: This<DirectDraw>, _flags: u32) -> Hresult {
    super::error(5) // it is already
}
unsafe extern "win64" fn IsClipListChanged(_this: This<Clipper>, out: *mut i32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetClipList(this: This<Clipper>, data: usize, _flags: u32) -> Hresult {
    const USES_WINDOW: Hresult = super::error(567);
    let mut region = this.region.lock().unwrap();
    if region.0 != 0 {
        return USES_WINDOW;
    }
    if data == 0 {
        region.1 = None;
        return S_OK;
    }
    let (head, count) = (get(data, 0) as usize, get(data, 8) as usize);
    region.1 = Some((0..count).filter_map(|i| get_rect(data + head + i * 16)).collect());
    S_OK
}
unsafe extern "win64" fn SetHWnd(this: This<Clipper>, _flags: u32, window: usize) -> Hresult {
    if window == 0 {
        return NOT_FOUND;
    }
    *this.region.lock().unwrap() = (window, None);
    S_OK
}
