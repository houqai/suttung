//! Files as ntdll offers them, on top of the functions of kernel32.
use super::native::{NativeText, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_INFO_CLASS, STATUS_SUCCESS};
use super::{files, system, windows_path, GetLastError, Handle, ReadFile, WriteFile, INVALID_HANDLE};
use crate::modules::api;
use std::collections::BTreeMap;
use std::sync::Mutex;

api! {
    NtCreateFile NtOpenFile NtReadFile NtWriteFile NtFlushBuffersFile NtQueryInformationFile NtSetInformationFile
    NtQueryAttributesFile NtQueryFullAttributesFile NtDeleteFile NtQueryDirectoryFile NtQueryDirectoryFileEx
    NtQueryVolumeInformationFile NtDeviceIoControlFile
}

/// OBJECT_ATTRIBUTES
#[repr(C)]
struct Attributes {
    len: u32,
    folder: Handle,
    name: *const NativeText<u16>,
}
narrow::shape!(Attributes { len: u32, folder: Handle, name: *const NativeText<u16> });
#[repr(C)]
struct IoStatus {
    status: usize,
    information: usize,
}
narrow::shape!(IoStatus { status: usize, information: usize });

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
    let devices = [("\\Device\\HarddiskVolume1\\", "Z:"), ("\\Device\\HarddiskVolume2\\", "C:")];
    let found = devices.iter().find_map(|(device, drive)| Some(format!("{drive}\\{}", name.strip_prefix(device)?)));
    found.unwrap_or(name.to_owned())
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

/// The start of BY_HANDLE_FILE_INFORMATION in numbers of 32 bits.
unsafe fn identity(file: Handle) -> Option<[u32; 13]> {
    let mut about = [0u32; 13];
    (files::GetFileInformationByHandle(file, about.as_mut_ptr().cast()) != 0).then_some(about)
}
/// FILE_ALL_INFORMATION: everything in one structure, with the name at its end.
unsafe fn all_about(file: Handle, io: *mut IoStatus, out: *mut u8, room: u32) -> u32 {
    const BEFORE_NAME: usize = 100;
    const INDEX: usize = 64;
    const ACCESS: usize = 76;
    const PLACE: usize = 80;
    const ALL_RIGHTS: u32 = 0x1f_01ff;
    const FROM_CURRENT: u32 = 1;
    if (room as usize) < BEFORE_NAME + 4 {
        return finish(io, STATUS_INFO_LENGTH_MISMATCH, 0);
    }
    let Some(about) = identity(file) else { return finish(io, last_status(), 0) };
    let mut data = [0u8; BEFORE_NAME];
    let basic = files::GetFileInformationByHandleEx(file, 0, data.as_mut_ptr(), 40) != 0;
    if !basic || files::GetFileInformationByHandleEx(file, 1, data.as_mut_ptr().add(40), 24) == 0 {
        return finish(io, last_status(), 0);
    }
    // The high half of the number comes first.
    for (at, value) in [(INDEX, about[12]), (INDEX + 4, about[11]), (ACCESS, ALL_RIGHTS)] {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut place = 0i64;
    system::SetFilePointerEx(file, 0, &mut place, FROM_CURRENT);
    data[PLACE..PLACE + 8].copy_from_slice(&place.to_le_bytes());
    // Without the drive, as NtQueryInformationFile always tells it.
    let name = files::path_of(file).map(|p| windows_path(&p)).unwrap_or_default();
    let name: Vec<u8> = name.get(2..).unwrap_or("").encode_utf16().flat_map(u16::to_le_bytes).collect();
    data[BEFORE_NAME - 4..].copy_from_slice(&(name.len() as u32).to_le_bytes());
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    let fits = name.len().min(room as usize - BEFORE_NAME);
    std::ptr::copy_nonoverlapping(name.as_ptr(), out.add(BEFORE_NAME), fits);
    let status = if fits < name.len() { STATUS_BUFFER_OVERFLOW } else { STATUS_SUCCESS };
    finish(io, status, BEFORE_NAME + fits)
}
unsafe extern "win64" fn NtQueryVolumeInformationFile(
    file: Handle, io: *mut IoStatus, out: *mut u8, room: u32, class: u32,
) -> u32 {
    const VOLUME: u32 = 1;
    const DEVICE: u32 = 4;
    let data: Vec<u8> = match class {
        VOLUME => {
            let Some(about) = identity(file) else { return finish(io, last_status(), 0) };
            // When it was made, its number, and a label of no letters.
            [0, 0, about[7], 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect()
        }
        DEVICE => {
            const DISK: u32 = 7;
            const NAMED_PIPE: u32 = 0x11;
            const CONSOLE: u32 = 0x50;
            let kind = match system::GetFileType(file) {
                0 => return finish(io, last_status(), 0),
                2 => CONSOLE,
                3 => NAMED_PIPE,
                _ => DISK,
            };
            [kind, 0].into_iter().flat_map(u32::to_le_bytes).collect()
        }
        _ => {
            gunnlod::once(format!("NtQueryVolumeInformationFile: class {class} is missing"));
            return finish(io, STATUS_INVALID_INFO_CLASS, 0);
        }
    };
    if (room as usize) < data.len() {
        return finish(io, STATUS_INFO_LENGTH_MISMATCH, 0);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    finish(io, STATUS_SUCCESS, data.len())
}
/// There are no devices, as for DeviceIoControl.
unsafe extern "win64" fn NtDeviceIoControlFile(
    _file: Handle, _event: Handle, _apc: usize, _argument: usize, io: *mut IoStatus, code: u32, _in: usize, _in_len: u32,
    _out: usize, _out_len: u32,
) -> u32 {
    const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
    gunnlod::once(format!("NtDeviceIoControlFile: code {code:#x} is missing"));
    finish(io, STATUS_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn NtQueryInformationFile(
    file: Handle, io: *mut IoStatus, out: *mut u8, room: u32, class: u32,
) -> u32 {
    const BASIC: u32 = 4;
    const STANDARD: u32 = 5;
    const NAME: u32 = 9;
    const POSITION: u32 = 14;
    const ALL: u32 = 18;
    const ATTRIBUTE_TAG: u32 = 35;
    // The numbers and lengths of the same answers in kernel32.
    let (same, len) = match class {
        BASIC => (0, 40),
        STANDARD => (1, 24),
        NAME => (2, room),
        ATTRIBUTE_TAG => (9, 8),
        ALL => return all_about(file, io, out, room),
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

// --- Listing a folder ---

/// The searches of open folders. The pattern of the first call counts for all later ones.
static LISTINGS: Mutex<BTreeMap<Handle, (String, files::Search)>> = Mutex::new(BTreeMap::new());

pub fn folder_closed(folder: Handle) {
    LISTINGS.lock().unwrap().remove(&folder);
}

const RESTART: u32 = 1;
const SINGLE_ENTRY: u32 = 2;
const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;
const STATUS_NO_MORE_FILES: u32 = 0x8000_0006;

/// Writes as many entries as fit. Returns the status and the number of bytes.
unsafe fn list(folder: Handle, out: *mut u8, room: u32, class: u32, pattern: Option<String>, flags: u32) -> (u32, usize) {
    const STATUS_NO_SUCH_FILE: u32 = 0xc000_000f;
    const STATUS_NOT_A_DIRECTORY: u32 = 0xc000_0103;
    // Where the name and the number of the file are.
    let (name_at, id_at) = match class {
        1 => (64, None),      // FileDirectoryInformation
        2 => (68, None),      // FileFullDirectoryInformation
        3 => (94, None),      // FileBothDirectoryInformation
        12 => (12, None),     // FileNamesInformation
        37 => (104, Some(96)), // FileIdBothDirectoryInformation
        38 => (80, Some(72)), // FileIdFullDirectoryInformation
        _ => {
            gunnlod::once(format!("NtQueryDirectoryFile: class {class} is missing"));
            return (STATUS_INVALID_INFO_CLASS, 0);
        }
    };
    let room = room as usize;
    if room < name_at {
        return (STATUS_INFO_LENGTH_MISMATCH, 0);
    }
    let mut listings = LISTINGS.lock().unwrap();
    if flags & RESTART != 0 || !listings.contains_key(&folder) {
        let Some(path) = files::path_of(folder) else { return (last_status(), 0) };
        if !path.is_dir() {
            return (STATUS_NOT_A_DIRECTORY, 0);
        }
        // These three stand for the wildcards of DOS.
        let given = pattern.filter(|p| !p.is_empty()).map(|p| p.replace('<', "*").replace('>', "?").replace('"', "."));
        let pattern = given.or_else(|| listings.get(&folder).map(|l| l.0.clone())).unwrap_or("*".to_owned());
        let found = files::search(&format!("{}\\{pattern}", windows_path(&path))).unwrap_or_default();
        let is_empty = found.is_empty();
        listings.insert(folder, (pattern, found));
        if is_empty {
            return (STATUS_NO_SUCH_FILE, 0);
        }
    }
    let left = &mut listings.get_mut(&folder).unwrap().1;
    if left.is_empty() {
        return (STATUS_NO_MORE_FILES, 0);
    }
    let (mut at, mut end) = (0usize, 0);
    let mut last = None;
    while let Some(found) = left.last() {
        let name: Vec<u8> = found.name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        if at + name_at + name.len() > room {
            break;
        }
        let entry = out.add(at);
        std::ptr::write_bytes(entry, 0, name_at);
        let length_at = if class == 12 { 8 } else { 60 };
        (entry.add(length_at) as *mut u32).write_unaligned(name.len() as u32);
        if class != 12 {
            let p = &found.properties;
            // Creation, access, writing and any other change, the size twice, and the attributes.
            let words = [p[1], p[2], p[3], p[4], p[5], p[6], p[5], p[6], p[8], p[7], p[8], p[7], p[0]];
            (entry.add(8) as *mut [u32; 13]).write_unaligned(words);
        }
        if let Some(id_at) = id_at {
            (entry.add(id_at) as *mut u64).write_unaligned(found.id);
        }
        std::ptr::copy_nonoverlapping(name.as_ptr(), entry.add(name_at), name.len());
        // The entry before learns where this one is.
        if let Some(last) = last.replace(at) {
            (out.add(last) as *mut u32).write_unaligned((at - last) as u32);
        }
        end = at + name_at + name.len();
        at = end.next_multiple_of(8);
        left.pop();
        if flags & SINGLE_ENTRY != 0 {
            break;
        }
    }
    if end == 0 { (STATUS_BUFFER_OVERFLOW, 0) } else { (STATUS_SUCCESS, end) }
}
unsafe extern "win64" fn NtQueryDirectoryFileEx(
    folder: Handle, event: Handle, _apc: usize, _argument: usize, io: *mut IoStatus, out: *mut u8, room: u32,
    class: u32, flags: u32, pattern: *const NativeText<u16>,
) -> u32 {
    let pattern = pattern.as_ref().filter(|p| !p.text.is_null()).map(|p| {
        String::from_utf16_lossy(std::slice::from_raw_parts(p.text, usize::from(p.len) / 2))
    });
    let (status, len) = list(folder, out, room, class, pattern, flags);
    if event != 0 {
        crate::sync::set_event(event, true);
    }
    finish(io, status, len)
}
unsafe extern "win64" fn NtQueryDirectoryFile(
    folder: Handle, event: Handle, apc: usize, argument: usize, io: *mut IoStatus, out: *mut u8, room: u32,
    class: u32, single: u8, pattern: *const NativeText<u16>, restart: u8,
) -> u32 {
    let flags = if single != 0 { SINGLE_ENTRY } else { 0 } | if restart != 0 { RESTART } else { 0 };
    NtQueryDirectoryFileEx(folder, event, apc, argument, io, out, room, class, flags, pattern)
}
/// The classes of GetFileInformationByHandleEx that list a folder. None for all others.
pub unsafe fn list_by_handle(folder: Handle, class: u32, out: *mut u8, room: u32) -> Option<super::Bool> {
    let (class, flags) = match class {
        10 => (37, 0),
        11 => (37, RESTART),
        14 => (2, 0),
        15 => (2, RESTART),
        _ => return None,
    };
    Some(match list(folder, out, room, class, None, flags).0 {
        STATUS_SUCCESS => 1,
        status => super::fail(super::native::RtlNtStatusToDosError(status), 0),
    })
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
