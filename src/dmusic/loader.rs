//! Finds files for DirectMusic.
use super::segment::Segment;
use super::*;
use crate::kernel32::files::std_path;
use crate::kernel32::str_w;
use std::sync::Mutex;

const ILOADER: Guid = guid(0x2ffaaca2, 0x5dca, 0x11d2, 0xafa6_00aa0024d8b6);
const ILOADER8: Guid = guid(0x19e7c08c, 0x0a44, 0x4e6a, 0xa116_595a7cd5de8c);

/// The folder for files without one.
#[derive(Default)]
pub struct Loader(Mutex<String>);
impl Class for Loader {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Loader, "IDirectMusicLoader"; [ILOADER, ILOADER8] {
            GetObject SetObject SetSearchDirectory "ScanDirectory@16" CacheObject ReleaseObject ClearCache EnableCache
            EnumObject CollectGarbage ReleaseObjectByUnknown LoadObjectFromFile })
    }
}
/// DMUS_OBJECTDESC
#[repr(C)]
pub struct Description {
    size: u32,
    valid: u32,
    object: Guid,
    class: Guid,
    date: [u32; 2],
    version: [u32; 2],
    name: [u16; 64],
    category: [u16; 64],
    file: [u16; 260],
    memory_len: u64,
    memory: *const u8,
    stream: usize,
}
narrow::shape!(Description { size: u32, valid: u32, object: Guid, class: Guid, date: [u32; 2], version: [u32; 2],
    name: [u16; 64], category: [u16; 64], file: [u16; 260], memory_len: u64, memory: *const u8, stream: usize });

impl Loader {
    unsafe fn load(&self, path: &str, interface: *const Guid, out: *mut usize) -> Hresult {
        let folder = self.0.lock().unwrap().clone();
        let is_whole = path.starts_with(['\\', '/']) || path.contains(':');
        let in_folder = (!is_whole && !folder.is_empty()).then(|| format!("{folder}\\{path}"));
        for path in in_folder.iter().map(|p| p.as_str()).chain([path]) {
            if let Some(data) = std_path(path).and_then(|p| std::fs::read(p).ok()) {
                return give(&data, interface, out);
            }
        }
        DMUS_E_NOT_FOUND
    }
}
unsafe fn give(data: &[u8], interface: *const Guid, out: *mut usize) -> Hresult {
    let Some(segment) = Segment::from_file(data) else { return DMUS_E_UNSUPPORTED_STREAM };
    let segment = Ref::new(segment);
    com::query(com::from_address::<Segment>(segment.address()), interface, out)
}
unsafe extern "win64" fn GetObject(
    this: This<Loader>, description: *const Description, interface: *const Guid, out: *mut usize,
) -> Hresult {
    const FILE: u32 = 0x10;
    const MEMORY: u32 = 0x400;
    if description.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    let d = &*description;
    if d.valid & MEMORY != 0 && !d.memory.is_null() {
        return give(std::slice::from_raw_parts(d.memory, d.memory_len as usize), interface, out);
    }
    if d.valid & FILE != 0 {
        return this.load(&str_w(d.file.as_ptr()), interface, out);
    }
    eprintln!("suttung: DirectMusic was asked for an object with the flags {:#x}", d.valid);
    DMUS_E_NOT_FOUND
}
unsafe extern "win64" fn LoadObjectFromFile(
    this: This<Loader>, _class: *const Guid, interface: *const Guid, path: *const u16, out: *mut usize,
) -> Hresult {
    if path.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    this.load(&str_w(path), interface, out)
}
unsafe extern "win64" fn SetObject(_this: This<Loader>, _description: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetSearchDirectory(this: This<Loader>, _class: *const Guid, path: *const u16, _clear: i32) -> Hresult {
    if path.is_null() {
        return E_POINTER;
    }
    *this.0.lock().unwrap() = str_w(path).trim_end_matches('\\').to_string();
    S_OK
}
// Nothing is kept, so there is nothing to forget.
unsafe extern "win64" fn CacheObject(_this: This<Loader>, _object: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn ReleaseObject(_this: This<Loader>, _object: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn ReleaseObjectByUnknown(_this: This<Loader>, _object: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn ClearCache(_this: This<Loader>, _class: *const Guid) -> Hresult {
    S_OK
}
unsafe extern "win64" fn EnableCache(_this: This<Loader>, _class: *const Guid, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn CollectGarbage(_this: This<Loader>) {}
unsafe extern "win64" fn EnumObject(_this: This<Loader>, _class: *const Guid, _index: u32, _description: usize) -> Hresult {
    com::S_FALSE
}
