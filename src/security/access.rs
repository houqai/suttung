//! What the user may do with a file. macOS decides that, so the descriptor of a file says what macOS allows right now.
//! Games ask this way whether they can write into a folder. The descriptor is not stored anywhere.
use super::{allocated, parts, sid_len, well_known, write_sid, Acl, Descriptor, IsValidSecurityDescriptor};
use super::{DACL_PRESENT, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_SECURITY_DESCR, REVISION, SELF_RELATIVE};
use crate::kernel32::files::std_path;
use crate::kernel32::{fail, str_a, str_w, Bool, ERROR_INVALID_PARAMETER};
use crate::modules::Handle;
use std::cell::Cell;
use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;

// Rights for files, as Windows groups them.
const READ: u32 = 0x12_0089;
const WRITE: u32 = 0x12_0116;
const EXECUTE: u32 = 0x12_00a0;
const DELETE: u32 = 0x1_0000 | 0x40; // the file itself, and what is in a folder

/// What macOS lets the user do with a file or a folder. None if there is none.
fn rights(path: &Path) -> Option<u32> {
    extern "C" {
        fn access(path: *const c_char, how: c_int) -> c_int;
    }
    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    let may = |how: c_int| unsafe { access(name.as_ptr(), how) } == 0;
    const EXISTS: c_int = 0;
    may(EXISTS).then(|| if may(4) { READ | EXECUTE } else { 0 } | if may(2) { WRITE | DELETE } else { 0 })
}
/// A descriptor with offsets: users own the file, and everyone has the rights.
fn describe(rights: u32) -> Vec<u8> {
    const HEADER: usize = 20;
    const USERS: u32 = 27;
    const EVERYONE: u32 = 1;
    let sid = |kind: u32| {
        let (authority, numbers) = well_known(kind).unwrap();
        let mut bytes = vec![0u8; sid_len(numbers.len() as u8)];
        unsafe { write_sid(bytes.as_mut_ptr(), [0, 0, 0, 0, 0, authority], numbers) };
        bytes
    };
    let (owner, everyone) = (sid(USERS), sid(EVERYONE));
    let (list, entry) = (HEADER + owner.len(), 8 + everyone.len());
    let mut all = vec![REVISION, 0];
    all.extend((SELF_RELATIVE | DACL_PRESENT).to_le_bytes());
    for offset in [HEADER, HEADER, 0, list] {
        all.extend((offset as u32).to_le_bytes());
    }
    all.extend(&owner);
    // The list with its only entry, which allows something.
    for n in [2, (size_of::<Acl>() + entry) as u16, 1, 0, 0, entry as u16] {
        all.extend(n.to_le_bytes());
    }
    all.extend(rights.to_le_bytes());
    all.extend(&everyone);
    all
}
fn of_file(name: Option<String>) -> Result<Vec<u8>, u32> {
    let path = std_path(&name.ok_or(ERROR_INVALID_PARAMETER)?).ok_or(ERROR_FILE_NOT_FOUND)?;
    rights(&path).map(describe).ok_or(ERROR_FILE_NOT_FOUND)
}

type Out<T> = *mut *const T;
unsafe fn named(
    name: Option<String>, kind: u32, owner: Out<u8>, group: Out<u8>, dacl: Out<Acl>, sacl: Out<Acl>, out: *mut *mut u8,
) -> u32 {
    const FILE: u32 = 1;
    if kind != FILE {
        gunnlod::once(format!("GetNamedSecurityInfo only knows files, not objects of the kind {kind}"));
        return ERROR_NOT_SUPPORTED;
    }
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = match of_file(name) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    *out = allocated(&bytes);
    let (sids, lists) = parts(*out as *const Descriptor);
    for (to, part) in [(owner, sids[0]), (group, sids[1])] {
        if !to.is_null() {
            *to = part;
        }
    }
    for (to, part) in [(sacl, lists[0]), (dacl, lists[1])] {
        if !to.is_null() {
            *to = part;
        }
    }
    0
}
pub unsafe extern "win64" fn GetNamedSecurityInfoA(
    name: *const i8, kind: u32, _what: u32, owner: *mut *const u8, group: *mut *const u8, dacl: *mut *const Acl,
    sacl: *mut *const Acl, out: *mut *mut u8,
) -> u32 {
    named((!name.is_null()).then(|| str_a(name)), kind, owner, group, dacl, sacl, out)
}
pub unsafe extern "win64" fn GetNamedSecurityInfoW(
    name: *const u16, kind: u32, _what: u32, owner: *mut *const u8, group: *mut *const u8, dacl: *mut *const Acl,
    sacl: *mut *const Acl, out: *mut *mut u8,
) -> u32 {
    named((!name.is_null()).then(|| str_w(name)), kind, owner, group, dacl, sacl, out)
}
unsafe fn file_security(name: Option<String>, out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    let bytes = match of_file(name) {
        Ok(bytes) => bytes,
        Err(code) => return fail(code, 0),
    };
    if !needed.is_null() {
        *needed = bytes.len() as u32;
    }
    if out.is_null() || (room as usize) < bytes.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    1
}
pub unsafe extern "win64" fn GetFileSecurityA(name: *const i8, _what: u32, out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    file_security((!name.is_null()).then(|| str_a(name)), out, room, needed)
}
pub unsafe extern "win64" fn GetFileSecurityW(name: *const u16, _what: u32, out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    file_security((!name.is_null()).then(|| str_w(name)), out, room, needed)
}

// --- Threads that act for the user ---

thread_local! {
    static IS_ACTING: Cell<bool> = const { Cell::new(false) };
}
/// Whether the thread has a token of its own, which `OpenThreadToken` can open.
pub fn is_acting() -> bool {
    IS_ACTING.get()
}
/// The thread gets a copy of the token of the process. There is only one user, so nothing else changes.
pub unsafe extern "win64" fn ImpersonateSelf(_level: u32) -> Bool {
    IS_ACTING.set(true);
    1
}
pub unsafe extern "win64" fn RevertToSelf() -> Bool {
    IS_ACTING.set(false);
    1
}

/// GENERIC_MAPPING: what reading, writing, executing and everything mean for a kind of object.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mapping([u32; 4]);
narrow::same!(Mapping);
impl Mapping {
    fn apply(&self, rights: u32) -> u32 {
        const GENERIC: [u32; 4] = [1 << 31, 1 << 30, 1 << 29, 1 << 28];
        let given = GENERIC.iter().zip(self.0).filter(|(bit, _)| rights & **bit != 0);
        given.fold(rights & 0x0fff_ffff, |all, (_, real)| all | real)
    }
}
pub unsafe extern "win64" fn MapGenericMask(rights: *mut u32, mapping: *const Mapping) {
    *rights = (*mapping).apply(*rights);
}

/// The groups that the user is in, as in `CheckTokenMembership`: everyone, who sits here, who has signed in, and users.
unsafe fn is_user(sid: *const u8) -> bool {
    [1, 11, 17, 27].into_iter().any(|kind| {
        let (authority, numbers) = well_known(kind).unwrap();
        let mut own = [0u8; sid_len(2)];
        write_sid(own.as_mut_ptr(), [0, 0, 0, 0, 0, authority], numbers);
        super::EqualSid(own.as_ptr(), sid) != 0
    })
}
/// What a list allows the user. The first entry about a right decides.
unsafe fn allowed(list: *const Acl, mapping: &Mapping) -> u32 {
    const ALLOW: u8 = 0;
    const DENY: u8 = 1;
    const INHERIT_ONLY: u8 = 8;
    let (mut granted, mut denied) = (0, 0);
    let mut at = list as *const u8;
    let end = at.add((*list).size.into());
    at = at.add(size_of::<Acl>());
    for _ in 0..(*list).count {
        if at.add(16) > end {
            break;
        }
        let rights = mapping.apply((at.add(4) as *const u32).read_unaligned());
        if matches!(*at, ALLOW | DENY) && *at.add(1) & INHERIT_ONLY == 0 && is_user(at.add(8)) {
            if *at == ALLOW { granted |= rights & !denied } else { denied |= rights & !granted }
        }
        at = at.add(usize::from((at.add(2) as *const u16).read_unaligned()).max(4));
    }
    granted
}
pub unsafe extern "win64" fn AccessCheck(
    descriptor: *const Descriptor, token: Handle, wanted: u32, mapping: *const Mapping, privileges: *mut u32,
    privileges_len: *mut u32, granted: *mut u32, is_allowed: *mut Bool,
) -> Bool {
    const MAXIMUM_ALLOWED: u32 = 0x200_0000;
    if token == 0 {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    if mapping.is_null() || granted.is_null() || is_allowed.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if IsValidSecurityDescriptor(descriptor) == 0 {
        return fail(ERROR_INVALID_SECURITY_DESCR, 0);
    }
    // No privileges were needed for the answer.
    if !privileges.is_null() && !privileges_len.is_null() && *privileges_len >= 8 {
        *privileges = 0;
    }
    let (_, [_, list]) = parts(descriptor);
    // Without a list, everyone may do everything.
    let all = if list.is_null() { (*mapping).0[3] | wanted & !MAXIMUM_ALLOWED } else { allowed(list, &*mapping) };
    let asked = (*mapping).apply(wanted & !MAXIMUM_ALLOWED);
    let given = if wanted & MAXIMUM_ALLOWED != 0 { all } else { asked };
    let is_enough = asked & !all == 0 && given != 0;
    (*granted, *is_allowed) = if is_enough { (given, 1) } else { (0, 0) };
    if !is_enough {
        fail(ERROR_ACCESS_DENIED, ());
    }
    1
}
