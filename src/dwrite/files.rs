//! Fonts that a program brings along in its memory. Its own loader gives out their bytes, by a key.
use super::fonts::{self, Family};
use super::*;
use std::sync::Arc;

pub(super) struct FontFile { key: Vec<u8>, loader: com::Unknown }
impl Class for FontFile {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x739d886a, 0xcef5, 0x47dc, 0x8769_1a8b41bebbb0);
        gunnlod::interfaces!(FontFile, "IDWriteFontFile"; [ID] { ReferenceKey Loader Analyze })
    }
}
unsafe extern "win64" fn ReferenceKey(this: This<FontFile>, key: *mut usize, len: *mut u32) -> u32 {
    if key.is_null() || len.is_null() { return E_POINTER }
    *key = this.key.as_ptr() as usize;
    *len = this.key.len() as u32;
    S_OK
}
unsafe extern "win64" fn Loader(this: This<FontFile>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    let loader = std::mem::ManuallyDrop::new(this.loader.clone());
    *out = loader.0;
    S_OK
}
unsafe extern "win64" fn Analyze(
    this: This<FontFile>, is_font: *mut i32, file: *mut u32, face: *mut u32, faces: *mut u32,
) -> u32 {
    if is_font.is_null() || file.is_null() || faces.is_null() { return E_POINTER }
    let Some(data) = this.read() else { return E_FAIL };
    let count: usize = fonts::from_file(&this.object(), &data).iter().map(|f| f.members.len()).sum();
    // The kinds of a file: CFF, TrueType, and a collection of the latter. Those of a face begin with CFF too.
    let (of_file, of_face) = match data.get(..4) {
        Some(b"OTTO") => (1, 0),
        Some(b"ttcf") => (3, 2),
        _ => (2, 1),
    };
    (*is_font, *faces) = ((count > 0) as i32, count as u32);
    *file = if count > 0 { of_file } else { 0 };
    if !face.is_null() { *face = if count > 0 { of_face } else { 5 } }
    S_OK
}
impl FontFile {
    pub(super) unsafe fn read(&self) -> Option<Vec<u8>> {
        type Create = unsafe extern "win64" fn(usize, *const u8, u32, *mut usize) -> u32;
        type Read = unsafe extern "win64" fn(usize, *mut usize, u64, u64, *mut usize) -> u32;
        type Release = unsafe extern "win64" fn(usize, usize) -> u32;
        type Size = unsafe extern "win64" fn(usize, *mut u64) -> u32;
        const LARGEST: u64 = 256 << 20;
        let mut stream = 0;
        let create: Create = narrow::method(self.loader.0, 3);
        if create(self.loader.0, self.key.as_ptr(), self.key.len() as u32, &mut stream) != S_OK || stream == 0 {
            return None;
        }
        let stream = com::Unknown(stream); // ours already
        let size: Size = narrow::method(stream.0, 5);
        let (mut len, mut start, mut context) = (0, 0, 0);
        if size(stream.0, &mut len) != S_OK || len == 0 || len > LARGEST { return None }
        let read: Read = narrow::method(stream.0, 3);
        if read(stream.0, &mut start, 0, len, &mut context) != S_OK || start == 0 { return None }
        let data = std::slice::from_raw_parts(start as *const u8, len as usize).to_vec();
        let release: Release = narrow::method(stream.0, 4);
        release(stream.0, context);
        Some(data)
    }
}

pub(super) unsafe extern "win64" fn CreateCustomFontFileReference(
    _: This<Factory>, key: *const u8, len: u32, loader: usize, out: *mut usize,
) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if key.is_null() { return E_INVALIDARG }
    let Some(loader) = com::Unknown::new(loader) else { return E_INVALIDARG };
    let key = std::slice::from_raw_parts(key, len as usize).to_vec();
    Ref::new(FontFile { key, loader }).give_to(out);
    S_OK
}
/// The loader of the program lists the files of the collection.
pub(super) unsafe extern "win64" fn CreateCustomFontCollection(
    this: This<Factory>, loader: usize, key: *const u8, len: u32, out: *mut usize,
) -> u32 {
    type List = unsafe extern "win64" fn(usize, usize, *const u8, u32, *mut usize) -> u32;
    type Next = unsafe extern "win64" fn(usize, *mut i32) -> u32;
    type Current = unsafe extern "win64" fn(usize, *mut usize) -> u32;
    if out.is_null() { return E_POINTER }
    *out = 0;
    if loader == 0 { return E_INVALIDARG }
    let (factory, mut files) = (this.object(), 0);
    let list: List = narrow::method(loader, 3);
    let result = list(loader, factory.address(), key, len, &mut files);
    if result != S_OK || files == 0 { return if result == S_OK { E_FAIL } else { result } }
    let files = com::Unknown(files);
    let next: Next = narrow::method(files.0, 3);
    let current: Current = narrow::method(files.0, 4);
    let mut families: Vec<Family> = Vec::new();
    loop {
        let (mut is_there, mut address) = (0, 0);
        let result = next(files.0, &mut is_there);
        if result != S_OK { return result }
        if is_there == 0 { break }
        let result = current(files.0, &mut address);
        if result != S_OK { return result }
        let Some(file) = com::from_address::<FontFile>(address).get() else { return E_FAIL };
        drop(com::Unknown(address));
        // A file that is no font is left out, and so may leave the collection empty.
        let Some(data) = file.read() else { continue };
        fonts::merge(&mut families, fonts::from_file(&file, &data));
    }
    fonts::give_collection(Arc::new(families), out);
    S_OK
}
pub(super) unsafe extern "win64" fn CreateFontFace(
    _: This<Factory>, _kind: u32, count: u32, files: narrow::List<This<FontFile>>, index: u32, _simulations: u32,
    out: *mut usize,
) -> u32 {
    const FILE_FORMAT: u32 = 0x8898_5000;
    if out.is_null() { return E_POINTER }
    *out = 0;
    if count == 0 || files.is_null() { return E_INVALIDARG }
    let Some(file) = files.get(0).get() else { return E_INVALIDARG };
    let Some(data) = file.read() else { return E_FAIL };
    let families = Arc::new(fonts::from_file(&file, &data));
    if fonts::give_face(families, index, out) { S_OK } else { FILE_FORMAT }
}
