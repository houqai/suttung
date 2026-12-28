//! Files as ntdll offers them, on top of the functions of kernel32.
use super::native::{NativeText, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_INFO_CLASS, STATUS_SUCCESS};
use super::{files, system, windows_path, GetLastError, Handle, ReadFile, WriteFile, INVALID_HANDLE};
use crate::modules::api;

api! {
    NtCreateFile NtOpenFile NtReadFile NtWriteFile NtFlushBuffersFile NtQueryInformationFile NtSetInformationFile
    NtQueryAttributesFile NtQueryFullAttributesFile NtDeleteFile
}

/// OBJECT_ATTRIBUTES
#[repr(C)]
struct Attributes {
    len: u32,
    folder: Handle,
    name: *const NativeText<u16>,
}
#[repr(C)]
struct IoStatus {
    status: usize,
    information: usize,
}

pub fn last_status() -> u32 {
    match unsafe { GetLastError() } {
        2 => 0xc000_0034,       // object name not found
        3 => 0xc000_003a,       // object path not found
        5 => 0xc000_0022,       // access denied
        6 => 0xc000_0008,       // invalid handle
        38 => 0xc000_0011,      // end of file
        80 | 183 => 0xc000_0035, // object name collision
        87 => 0xc000_000d,      // invalid parameter
        112 => 0xc000_007f,     // disk full
        145 => 0xc000_0101,     // directory not empty
        _ => 0xc000_0001,       // unsuccessful
    }
}
unsafe fn finish(io: *mut IoStatus, status: u32, information: usize) -> u32 {
    if !io.is_null() {
        *io = IoStatus { status: status as usize, information };
    }
    status
}
fn status(ok: super::Bool) -> u32 {
    if ok != 0 { STATUS_SUCCESS } else { last_status() }
}

/// The path without "\??\", in the form of kernel32.
unsafe fn path(attributes: *const Attributes) -> String {
    let name = &*(*attributes).name;
    let units: &[u16] = if name.text.is_null() { &[] } else { std::slice::from_raw_parts(name.text, usize::from(name.len) / 2) };
    let name = String::from_utf16_lossy(units);
    if (*attributes).folder != 0 {
        if let Some(folder) = files::path_of((*attributes).folder) {
            return format!("{}\\{name}", windows_path(&folder));
        }
    }
    let prefixes = ["\\??\\", "\\DosDevices\\", "\\\\?\\"];
    let name = prefixes.iter().find_map(|p| name.strip_prefix(p)).unwrap_or(&name);
    name.strip_prefix("\\Device\\HarddiskVolume1").map_or(name.to_owned(), |rest| format!("Z:{rest}"))
}

unsafe extern "win64" fn NtCreateFile(
    out: *mut Handle, access: u32, attributes: *const Attributes, io: *mut IoStatus, _size: usize, _kind: u32,
    _share: u32, disposition: u32, options: u32, _extended: usize, _extended_len: u32,
) -> u32 {
    const DIRECTORY_FILE: u32 = 1;
    const NON_DIRECTORY_FILE: u32 = 0x40;
    const DELETE_ON_CLOSE: u32 = 0x1000;
    const FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
    // In the numbers of CreateFile.
    let disposition = match disposition {
        0 | 5 => 2, // supersede, and overwrite or create
        1 => 3,
        2 => 1,
        3 => 4,
        4 => 5,
        _ => return finish(io, STATUS_INVALID_PARAMETER, 0),
    };
    let path = path(attributes);
    let mut flags = if options & NON_DIRECTORY_FILE != 0 { 0 } else { FLAG_BACKUP_SEMANTICS };
    if options & DELETE_ON_CLOSE != 0 {
        flags |= FLAG_DELETE_ON_CLOSE;
    }
    let existed = super::unix_path(&path).is_some_and(|p| std::path::Path::new(&*p.to_string_lossy()).exists());
    let is_new_folder = options & DIRECTORY_FILE != 0 && !existed && matches!(disposition, 1 | 4);
    if is_new_folder && system::create_directory(&path) == 0 {
        return finish(io, last_status(), 0);
    }
    let disposition = if is_new_folder { 3 } else { disposition };
    let handle = super::create_file(&path, access, disposition, flags);
    if handle == INVALID_HANDLE {
        return finish(io, last_status(), 0);
    }
    *out = handle;
    const OPENED: usize = 1;
    const CREATED: usize = 2;
    const OVERWRITTEN: usize = 3;
    let what = match (existed, disposition) {
        (false, _) => CREATED,
        (true, 2 | 5) => OVERWRITTEN,
        _ => OPENED,
    };
    finish(io, STATUS_SUCCESS, what)
}
unsafe extern "win64" fn NtOpenFile(
    out: *mut Handle, access: u32, attributes: *const Attributes, io: *mut IoStatus, share: u32, options: u32,
) -> u32 {
    const OPEN: u32 = 1;
    NtCreateFile(out, access, attributes, io, 0, 0, share, OPEN, options, 0, 0)
}

/// Goes to the wanted place. Negative ones stand for the current place, or the end.
unsafe fn seek(file: Handle, at: *const i64) -> bool {
    const TO_END: i64 = -1;
    const FROM_START: u32 = 0;
    const FROM_END: u32 = 2;
    match if at.is_null() { -2 } else { at.read_unaligned() } {
        TO_END => system::SetFilePointerEx(file, 0, std::ptr::null_mut(), FROM_END) != 0,
        at if at >= 0 => system::SetFilePointerEx(file, at, std::ptr::null_mut(), FROM_START) != 0,
        _ => true,
    }
}
unsafe extern "win64" fn NtReadFile(
    file: Handle, event: Handle, _apc: usize, _argument: usize, io: *mut IoStatus, out: *mut u8, len: u32,
    at: *const i64, _key: usize,
) -> u32 {
    const STATUS_END_OF_FILE: u32 = 0xc000_0011;
    let mut done = 0;
    let ok = seek(file, at) && ReadFile(file, out as *mut _, len, &mut done, std::ptr::null_mut()) != 0;
    let status = match ok {
        false => last_status(),
        true if done == 0 && len > 0 => STATUS_END_OF_FILE,
        true => STATUS_SUCCESS,
    };
    if event != 0 {
        crate::sync::set_event(event, true);
    }
    finish(io, status, done as usize)
}
unsafe extern "win64" fn NtWriteFile(
    file: Handle, event: Handle, _apc: usize, _argument: usize, io: *mut IoStatus, data: *const u8, len: u32,
    at: *const i64, _key: usize,
) -> u32 {
    let mut done = 0;
    let ok = seek(file, at) && WriteFile(file, data as *const _, len, &mut done, std::ptr::null_mut()) != 0;
    if event != 0 {
        crate::sync::set_event(event, true);
    }
    finish(io, if ok { STATUS_SUCCESS } else { last_status() }, done as usize)
}
unsafe extern "win64" fn NtFlushBuffersFile(file: Handle, io: *mut IoStatus) -> u32 {
    let status = status(system::FlushFileBuffers(file));
    finish(io, status, 0)
}

unsafe extern "win64" fn NtQueryInformationFile(
    file: Handle, io: *mut IoStatus, out: *mut u8, room: u32, class: u32,
) -> u32 {
    const BASIC: u32 = 4;
    const STANDARD: u32 = 5;
    const NAME: u32 = 9;
    const POSITION: u32 = 14;
    const ATTRIBUTE_TAG: u32 = 35;
    // The numbers and lengths of the same answers in kernel32.
    let (same, len) = match class {
        BASIC => (0, 40),
        STANDARD => (1, 24),
        NAME => (2, room),
        ATTRIBUTE_TAG => (9, 8),
        POSITION => {
            if room < 8 {
                return finish(io, STATUS_INFO_LENGTH_MISMATCH, 0);
            }
            const FROM_CURRENT: u32 = 1;
            let status = status(system::SetFilePointerEx(file, 0, out as *mut i64, FROM_CURRENT));
            return finish(io, status, 8);
        }
        _ => {
            gunnlod::once(format!("NtQueryInformationFile: class {class} is missing"));
            return finish(io, STATUS_INVALID_INFO_CLASS, 0);
        }
    };
    if room < len {
        return finish(io, STATUS_INFO_LENGTH_MISMATCH, 0);
    }
    let status = status(files::GetFileInformationByHandleEx(file, same, out, room));
    finish(io, status, len as usize)
}
unsafe extern "win64" fn NtSetInformationFile(
    file: Handle, io: *mut IoStatus, data: *const u8, len: u32, class: u32,
) -> u32 {
    const POSITION: u32 = 14;
    let same = match class {
        4 => 0,   // basic
        10 => 3,  // rename
        13 => 4,  // disposition
        19 => 5,  // allocation
        20 => 6,  // end of file
        POSITION => {
            let ok = seek(file, data as *const i64);
            return finish(io, status(ok as super::Bool), 0);
        }
        _ => {
            gunnlod::once(format!("NtSetInformationFile: class {class} is missing"));
            return finish(io, STATUS_INVALID_INFO_CLASS, 0);
        }
    };
    let status = status(files::SetFileInformationByHandle(file, same, data, len));
    finish(io, status, 0)
}

/// Creation, access, writing and any other change, both sizes if wanted, and the attributes.
unsafe fn query(attributes: *const Attributes, out: *mut u32, with_sizes: bool) -> u32 {
    let mut p = [0u32; 9];
    if files::get_attributes(&path(attributes), &mut p) == 0 {
        return last_status();
    }
    let mut words = vec![p[1], p[2], p[3], p[4], p[5], p[6], p[5], p[6]];
    if with_sizes {
        words.extend([p[8], p[7], p[8], p[7]]);
    }
    words.extend([p[0], 0]);
    std::ptr::copy_nonoverlapping(words.as_ptr(), out, words.len());
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtQueryAttributesFile(attributes: *const Attributes, out: *mut u32) -> u32 {
    query(attributes, out, false)
}
unsafe extern "win64" fn NtQueryFullAttributesFile(attributes: *const Attributes, out: *mut u32) -> u32 {
    query(attributes, out, true)
}
unsafe extern "win64" fn NtDeleteFile(attributes: *const Attributes) -> u32 {
    status(super::delete_file(&path(attributes)))
}
