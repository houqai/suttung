//! Files with chunks (the mmio functions of winmm.dll), with which older games read and write sounds.
//!
//! A file is in memory as a whole while it is open. So the buffer that programs may look into is the file itself.
#![allow(non_snake_case)]
use crate::kernel32::{files::std_path, str_a, str_w};
use crate::modules::api;
use gunnlod::once;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

api! { lookup:
    mmioOpenA mmioOpenW mmioClose mmioRead mmioWrite mmioSeek mmioGetInfo mmioSetInfo mmioSetBuffer mmioFlush mmioAdvance
    mmioDescend mmioAscend mmioCreateChunk mmioStringToFOURCCA mmioStringToFOURCCW mmioInstallIOProcA mmioInstallIOProcW
}

const OK: u32 = 0;
const INVALID_HANDLE: u32 = 5;
const NO_FILE: u32 = 257;
const CANNOT_OPEN: u32 = 259;
const CANNOT_WRITE: u32 = 262;
const CANNOT_SEEK: u32 = 263;
const NO_CHUNK: u32 = 265;
const WRITE: u32 = 1;
const READ_AND_WRITE: u32 = 2;
/// The program has written to the buffer, or a chunk needs its size at the end.
const DIRTY: u32 = 0x1000_0000;
const RIFF: u32 = u32::from_le_bytes(*b"RIFF");
const LIST: u32 = u32::from_le_bytes(*b"LIST");

struct File {
    /// Longer than the file while the program may write behind its end.
    data: Vec<u8>,
    len: usize,
    at: usize,
    flags: u32,
    /// Where the file goes when it closes, if it has changed.
    path: Option<PathBuf>,
    is_changed: bool,
}
static FILES: Mutex<BTreeMap<usize, File>> = Mutex::new(BTreeMap::new());
fn with<R>(handle: usize, otherwise: R, f: impl FnOnce(&mut File) -> R) -> R {
    FILES.lock().unwrap().get_mut(&handle).map_or(otherwise, f)
}
impl File {
    fn can_write(&self) -> bool {
        self.flags & (WRITE | READ_AND_WRITE) != 0
    }
    fn number(&self, at: usize) -> Option<u32> {
        let bytes = self.data[..self.len].get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()))
    }
    fn write(&mut self, bytes: &[u8]) {
        let end = self.at + bytes.len();
        if self.data.len() < end {
            self.data.resize(end, 0);
        }
        self.data[self.at..end].copy_from_slice(bytes);
        (self.at, self.len, self.is_changed) = (end, self.len.max(end), true);
    }
    fn save(&mut self) -> u32 {
        if !std::mem::take(&mut self.is_changed) {
            return OK;
        }
        match &self.path {
            Some(path) if std::fs::write(path, &self.data[..self.len]).is_err() => CANNOT_WRITE,
            _ => OK,
        }
    }
}

unsafe fn get(at: usize, offset: usize) -> u32 {
    ((at + offset) as *const u32).read_unaligned()
}
unsafe fn put(at: usize, offset: usize, value: u32) {
    ((at + offset) as *mut u32).write_unaligned(value)
}
unsafe fn get_address(at: usize, offset: usize) -> usize {
    if narrow::is_on() { get(at, offset) as usize } else { ((at + offset) as *const usize).read_unaligned() }
}
unsafe fn put_address(at: usize, offset: usize, value: usize) {
    if narrow::is_on() { put(at, offset, value as u32) } else { ((at + offset) as *mut usize).write_unaligned(value) }
}
/// Offsets in MMIOINFO, whose fields have no gaps between them.
struct Layout {
    procedure: usize,
    error: usize,
    size: usize,
    buffer: usize,
    next: usize,
    end_read: usize,
    end_write: usize,
    buffer_offset: usize,
    disk_offset: usize,
    handle: usize,
}
fn layout() -> Layout {
    let p = if narrow::is_on() { 4 } else { 8 };
    let size = 12 + 2 * p;
    let buffer = size + 4;
    let offset = buffer + 4 * p;
    Layout {
        procedure: 8, error: 8 + p, size, buffer, next: buffer + p, end_read: buffer + 2 * p, end_write: buffer + 3 * p,
        buffer_offset: offset, disk_offset: offset + 4, handle: offset + 28,
    }
}

unsafe fn open(name: Option<String>, info: usize, flags: u32) -> usize {
    const CREATE: u32 = 0x1000;
    const DELETE: u32 = 0x200;
    const PARSE: u32 = 0x100;
    const EXISTS: u32 = 0x4000;
    let l = layout();
    let result = (|| {
        if flags & (PARSE | EXISTS) != 0 || info != 0 && get_address(info, l.procedure) != 0 {
            once("mmioOpen does not support names without opening, and procedures of the program".into());
            return Err(CANNOT_OPEN);
        }
        let Some(name) = name else {
            // Without a name it is in the memory of the program.
            let (at, size) = if info == 0 { (0, 0) } else { (get_address(info, l.buffer), get(info, l.size) as usize) };
            if at == 0 || flags & (WRITE | READ_AND_WRITE | CREATE) != 0 {
                once("mmioOpen without a name only reads from memory".into());
                return Err(CANNOT_OPEN);
            }
            return Ok((std::slice::from_raw_parts(at as *const u8, size).to_vec(), None));
        };
        let path = std_path(&name).ok_or(NO_FILE)?;
        if flags & DELETE != 0 {
            return std::fs::remove_file(path).map(|_| (Vec::new(), None)).map_err(|_| NO_FILE);
        }
        if flags & CREATE != 0 {
            return std::fs::write(&path, []).map(|_| (Vec::new(), Some(path))).map_err(|_| CANNOT_OPEN);
        }
        Ok((std::fs::read(&path).map_err(|_| NO_FILE)?, Some(path)))
    })();
    if info != 0 {
        put(info, l.error, result.as_ref().err().copied().unwrap_or(OK));
    }
    let Ok((data, path)) = result else { return 0 };
    if flags & DELETE != 0 {
        return 1;
    }
    let flags = if flags & CREATE != 0 && flags & 3 == 0 { flags | READ_AND_WRITE } else { flags };
    let mut files = FILES.lock().unwrap();
    let handle = files.last_key_value().map_or(0x100, |(last, _)| last + 4);
    files.insert(handle, File { len: data.len(), data, at: 0, flags, path, is_changed: false });
    handle
}
unsafe extern "win64" fn mmioOpenA(name: *const i8, info: usize, flags: u32) -> usize {
    open((!name.is_null()).then(|| str_a(name)), info, flags)
}
unsafe extern "win64" fn mmioOpenW(name: *const u16, info: usize, flags: u32) -> usize {
    open((!name.is_null()).then(|| str_w(name)), info, flags)
}
unsafe extern "win64" fn mmioClose(handle: usize, _flags: u32) -> u32 {
    let file = FILES.lock().unwrap().remove(&handle);
    file.map_or(INVALID_HANDLE, |mut f| f.save())
}
unsafe extern "win64" fn mmioFlush(handle: usize, _flags: u32) -> u32 {
    with(handle, INVALID_HANDLE, File::save)
}
unsafe extern "win64" fn mmioRead(handle: usize, out: usize, len: i32) -> i32 {
    with(handle, -1, |f| {
        let count = f.len.saturating_sub(f.at).min(len.max(0) as usize);
        if count > 0 {
            std::ptr::copy_nonoverlapping(f.data[f.at..].as_ptr(), out as *mut u8, count);
            f.at += count;
        }
        count as i32
    })
}
unsafe extern "win64" fn mmioWrite(handle: usize, from: usize, len: i32) -> i32 {
    with(handle, -1, |f| {
        if !f.can_write() || len < 0 {
            return -1;
        }
        if len > 0 {
            f.write(std::slice::from_raw_parts(from as *const u8, len as usize));
        }
        len
    })
}
unsafe extern "win64" fn mmioSeek(handle: usize, distance: i32, from: i32) -> i32 {
    with(handle, -1, |f| {
        let start = match from {
            0 => 0,
            1 => f.at as i64,
            _ => f.len as i64,
        };
        let new = start + i64::from(distance);
        // Files end at 2 GB here.
        let Ok(new) = i32::try_from(new) else { return -1 };
        if new < 0 {
            return -1;
        }
        f.at = new as usize;
        new
    })
}
/// Shows the program the whole file as the buffer.
unsafe fn describe(f: &mut File, info: usize) {
    let l = layout();
    let start = f.data.as_ptr() as usize;
    put(info, l.size, f.data.len() as u32);
    put_address(info, l.buffer, start);
    put_address(info, l.next, start + f.at);
    put_address(info, l.end_read, start + if f.flags & WRITE != 0 { f.at } else { f.len.max(f.at) });
    put_address(info, l.end_write, start + if f.can_write() { f.data.len().max(f.at) } else { f.at });
    put(info, l.buffer_offset, 0);
    put(info, l.disk_offset, f.at as u32);
}
/// Takes over what the program has done in the buffer.
unsafe fn accept(f: &mut File, info: usize) -> bool {
    let next = get_address(info, layout().next).wrapping_sub(f.data.as_ptr() as usize);
    if next > f.data.len() && next != f.at {
        return false;
    }
    f.at = next;
    if get(info, 0) & DIRTY != 0 && f.can_write() {
        (f.len, f.is_changed) = (f.len.max(next), true);
        put(info, 0, get(info, 0) & !DIRTY);
    }
    true
}
unsafe extern "win64" fn mmioGetInfo(handle: usize, info: usize, _flags: u32) -> u32 {
    with(handle, INVALID_HANDLE, |f| {
        put(info, 0, f.flags);
        put(info, 4, 0);
        put_address(info, layout().procedure, 0);
        put(info, layout().error, OK);
        put_address(info, layout().handle, handle);
        describe(f, info);
        OK
    })
}
unsafe extern "win64" fn mmioSetInfo(handle: usize, info: usize, _flags: u32) -> u32 {
    with(handle, INVALID_HANDLE, |f| if accept(f, info) { OK } else { CANNOT_SEEK })
}
/// The program wants more to read, or more room to write.
unsafe extern "win64" fn mmioAdvance(handle: usize, info: usize, flags: u32) -> u32 {
    const ROOM: usize = 0x1_0000;
    with(handle, INVALID_HANDLE, |f| {
        if info != 0 && !accept(f, info) {
            return CANNOT_SEEK;
        }
        if flags & WRITE != 0 && f.can_write() {
            f.data.resize(f.at.max(f.len) + ROOM, 0);
        }
        if info != 0 {
            describe(f, info);
        }
        OK
    })
}
unsafe extern "win64" fn mmioSetBuffer(handle: usize, _buffer: usize, _size: i32, _flags: u32) -> u32 {
    with(handle, INVALID_HANDLE, |_| OK)
}

/// MMCKINFO: the name, the size without the first two fields, the type of RIFF and LIST, where the data is, and flags.
type Chunk = [u32; 5];
unsafe extern "win64" fn mmioDescend(handle: usize, out: *mut Chunk, parent: *const Chunk, flags: u32) -> u32 {
    const FIND_CHUNK: u32 = 0x10;
    const FIND_RIFF: u32 = 0x20;
    const FIND_LIST: u32 = 0x40;
    let wanted = *out;
    let (name, kind) = match flags {
        f if f & FIND_RIFF != 0 => (Some(RIFF), Some(wanted[2])),
        f if f & FIND_LIST != 0 => (Some(LIST), Some(wanted[2])),
        f if f & FIND_CHUNK != 0 => (Some(wanted[0]), None),
        _ => (None, None),
    };
    let end = parent.as_ref().map_or(usize::MAX, |p| p[3] as usize + p[1] as usize);
    with(handle, INVALID_HANDLE, |f| {
        loop {
            let at = f.at;
            let (true, Some(found), Some(size)) = (at < end, f.number(at), f.number(at + 4)) else { return NO_CHUNK };
            let has_kind = found == RIFF || found == LIST;
            let found_kind = if has_kind { f.number(at + 8).unwrap_or(0) } else { 0 };
            if name.is_none_or(|n| n == found) && kind.is_none_or(|k| k == found_kind) {
                *out = [found, size, found_kind, at as u32 + 8, 0];
                f.at = at + if has_kind { 12 } else { 8 };
                return OK;
            }
            f.at = at + 8 + (size as usize).next_multiple_of(2);
        }
    })
}
/// Goes to the end of a chunk. One that was made with `mmioCreateChunk` gets its size now.
unsafe extern "win64" fn mmioAscend(handle: usize, chunk: *mut Chunk, _flags: u32) -> u32 {
    with(handle, INVALID_HANDLE, |f| {
        let c = &mut *chunk;
        let start = c[3] as usize;
        if c[4] & DIRTY != 0 {
            let size = f.at.saturating_sub(start);
            if size % 2 == 1 {
                f.write(&[0]);
            }
            if c[1] as usize != size {
                let end = f.at;
                (c[1], f.at) = (size as u32, start - 4);
                f.write(&(size as u32).to_le_bytes());
                f.at = end;
            }
            c[4] &= !DIRTY;
        }
        f.at = start + (c[1] as usize).next_multiple_of(2);
        OK
    })
}
unsafe extern "win64" fn mmioCreateChunk(handle: usize, chunk: *mut Chunk, flags: u32) -> u32 {
    const MAKE_RIFF: u32 = 0x20;
    const MAKE_LIST: u32 = 0x40;
    with(handle, INVALID_HANDLE, |f| {
        if !f.can_write() {
            return CANNOT_WRITE;
        }
        let c = &mut *chunk;
        if flags & MAKE_RIFF != 0 {
            c[0] = RIFF;
        } else if flags & MAKE_LIST != 0 {
            c[0] = LIST;
        }
        f.write(&c[0].to_le_bytes());
        f.write(&c[1].to_le_bytes());
        (c[3], c[4]) = (f.at as u32, DIRTY);
        if c[0] == RIFF || c[0] == LIST {
            f.write(&c[2].to_le_bytes());
        }
        OK
    })
}
/// Four characters as a number, with spaces at the end.
fn four(text: &str, flags: u32) -> u32 {
    const UPPER: u32 = 0x10;
    let text = if flags & UPPER != 0 { text.to_uppercase() } else { text.into() };
    let mut all = text.bytes().chain(std::iter::repeat(b' '));
    u32::from_le_bytes(std::array::from_fn(|_| all.next().unwrap()))
}
unsafe extern "win64" fn mmioStringToFOURCCA(text: *const i8, flags: u32) -> u32 {
    four(&str_a(text), flags)
}
unsafe extern "win64" fn mmioStringToFOURCCW(text: *const u16, flags: u32) -> u32 {
    four(&str_w(text), flags)
}
unsafe extern "win64" fn mmioInstallIOProcA(_kind: u32, _procedure: usize, _flags: u32) -> usize {
    once("mmio does not support procedures of the program".into());
    0
}
unsafe extern "win64" fn mmioInstallIOProcW(kind: u32, procedure: usize, flags: u32) -> usize {
    mmioInstallIOProcA(kind, procedure, flags)
}
