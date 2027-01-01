//! The part of advapi32 about who may use an object: identifiers of accounts (SID), lists of rights (ACL)
//! and descriptors that hold them. Programs fill them in to share objects with other processes. They are
//! only memory here: Suttung keeps no rights, and macOS protects the files.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, Bool, ERROR_INVALID_PARAMETER};
use crate::modules::api;

pub mod access;
mod build;
mod strings;
use access::{AccessCheck, GetFileSecurityA, GetFileSecurityW, GetNamedSecurityInfoA, GetNamedSecurityInfoW};
use access::{ImpersonateSelf, MapGenericMask, RevertToSelf};
use build::{BuildExplicitAccessWithNameW, BuildSecurityDescriptorW};

api! {
    InitializeSid IsValidSid GetLengthSid GetSidLengthRequired CopySid EqualSid GetSidSubAuthority GetSidSubAuthorityCount
    AllocateAndInitializeSid FreeSid CreateWellKnownSid
    InitializeAcl IsValidAcl AddAccessAllowedAce AddAccessAllowedAceEx
    InitializeSecurityDescriptor IsValidSecurityDescriptor GetSecurityDescriptorLength
    SetSecurityDescriptorDacl GetSecurityDescriptorDacl SetSecurityDescriptorSacl GetSecurityDescriptorSacl
    SetSecurityDescriptorOwner SetSecurityDescriptorGroup
    ConvertStringSecurityDescriptorToSecurityDescriptorA ConvertStringSecurityDescriptorToSecurityDescriptorW
    BuildExplicitAccessWithNameW BuildSecurityDescriptorW
    ConvertSidToStringSidA ConvertSidToStringSidW ConvertStringSidToSidA ConvertStringSidToSidW LookupAccountNameW
    GetNamedSecurityInfoA GetNamedSecurityInfoW GetFileSecurityA GetFileSecurityW
    ImpersonateSelf RevertToSelf MapGenericMask AccessCheck
}
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;
const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;
const ERROR_UNKNOWN_REVISION: u32 = 1305;

// --- SID: revision, count, an authority of 6 bytes, and as many numbers of 32 bits ---

const SID_REVISION: u8 = 1;
const MOST_NUMBERS: u8 = 15;
const fn sid_len(count: u8) -> usize {
    8 + count as usize * 4
}
unsafe fn is_sid(sid: *const u8) -> bool {
    !sid.is_null() && *sid == SID_REVISION && *sid.add(1) <= MOST_NUMBERS
}
unsafe fn write_sid(out: *mut u8, authority: [u8; 6], numbers: &[u32]) {
    *out = SID_REVISION;
    *out.add(1) = numbers.len() as u8;
    (out.add(2) as *mut [u8; 6]).write(authority);
    for (i, n) in numbers.iter().enumerate() {
        (out.add(sid_len(i as u8)) as *mut u32).write_unaligned(*n);
    }
}
unsafe extern "win64" fn InitializeSid(sid: *mut u8, authority: *const [u8; 6], count: u8) -> Bool {
    if count > MOST_NUMBERS {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    write_sid(sid, *authority, &[0; MOST_NUMBERS as usize][..count.into()]);
    1
}
unsafe extern "win64" fn IsValidSid(sid: *const u8) -> Bool {
    is_sid(sid) as Bool
}
unsafe extern "win64" fn GetLengthSid(sid: *const u8) -> u32 {
    sid_len(*sid.add(1)) as u32
}
unsafe extern "win64" fn GetSidLengthRequired(count: u8) -> u32 {
    sid_len(count) as u32
}
unsafe extern "win64" fn CopySid(size: u32, out: *mut u8, sid: *const u8) -> Bool {
    if !is_sid(sid) {
        return fail(ERROR_INVALID_SID, 0);
    }
    let len = sid_len(*sid.add(1));
    if len > size as usize {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy(sid, out, len);
    1
}
unsafe extern "win64" fn EqualSid(a: *const u8, b: *const u8) -> Bool {
    let bytes = |sid: *const u8| std::slice::from_raw_parts(sid, sid_len(*sid.add(1)));
    (bytes(a) == bytes(b)) as Bool
}
unsafe extern "win64" fn GetSidSubAuthority(sid: *const u8, index: u32) -> *const u8 {
    sid.add(8 + index as usize * 4)
}
unsafe extern "win64" fn GetSidSubAuthorityCount(sid: *const u8) -> *const u8 {
    sid.add(1)
}
unsafe extern "win64" fn AllocateAndInitializeSid(
    authority: *const [u8; 6], count: u8, n0: u32, n1: u32, n2: u32, n3: u32, n4: u32, n5: u32, n6: u32, n7: u32,
    out: *mut *mut u8,
) -> Bool {
    let numbers = [n0, n1, n2, n3, n4, n5, n6, n7];
    let Some(numbers) = numbers.get(..count.into()) else { return fail(ERROR_INVALID_SID, 0) };
    // All have the same size, so FreeSid does not have to trust what is in them.
    let sid = Box::into_raw(Box::new([0u32; sid_len(8) / 4])) as *mut u8;
    write_sid(sid, *authority, numbers);
    *out = sid;
    1
}
unsafe extern "win64" fn FreeSid(sid: *mut u8) -> usize {
    if !sid.is_null() {
        drop(Box::from_raw(sid as *mut [u32; sid_len(8) / 4]));
    }
    0
}
/// The authority and the numbers of a WELL_KNOWN_SID_TYPE. Those of a domain are not here.
fn well_known(kind: u32) -> Option<(u8, &'static [u32])> {
    const NT: u8 = 5;
    Some(match kind {
        0 => (0, &[0]), // nobody
        1 => (1, &[0]), // everyone
        2 => (2, &[0]),
        3 => (3, &[0]),
        4 => (3, &[1]),
        11 => (NT, &[4]), // who sits at the computer
        12 => (NT, &[6]),
        13 => (NT, &[7]),
        17 => (NT, &[11]), // who has signed in
        22 => (NT, &[18]), // the system
        23 => (NT, &[19]),
        24 => (NT, &[20]),
        26 => (NT, &[32, 544]), // administrators
        27 => (NT, &[32, 545]), // users
        28 => (NT, &[32, 546]),
        _ => return None,
    })
}
unsafe extern "win64" fn CreateWellKnownSid(kind: u32, _domain: *const u8, out: *mut u8, size: *mut u32) -> Bool {
    let Some((authority, numbers)) = well_known(kind) else {
        gunnlod::once(format!("CreateWellKnownSid: kind {kind} is missing"));
        return fail(ERROR_INVALID_PARAMETER, 0);
    };
    let len = sid_len(numbers.len() as u8) as u32;
    let given = std::mem::replace(&mut *size, len);
    if out.is_null() || given < len {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    write_sid(out, [0, 0, 0, 0, 0, authority], numbers);
    1
}

// --- ACL: a header, and entries one after another ---

#[repr(C)]
pub struct Acl {
    revision: u8,
    zero: u8,
    size: u16,
    count: u16,
    zero_too: u16,
}
narrow::same!(Acl);
const ACL_REVISIONS: std::ops::RangeInclusive<u32> = 2..=4;

unsafe extern "win64" fn InitializeAcl(acl: *mut Acl, size: u32, revision: u32) -> Bool {
    if (size as usize) < size_of::<Acl>() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let Ok(size) = u16::try_from(size) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if !ACL_REVISIONS.contains(&revision) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    acl.write(Acl { revision: revision as u8, zero: 0, size: size & !3, count: 0, zero_too: 0 });
    1
}
/// Where the next entry goes. None if the entries do not fit into the list.
unsafe fn end_of(acl: *const Acl) -> Option<usize> {
    let mut at = size_of::<Acl>();
    for _ in 0..(*acl).count {
        if at + 4 > usize::from((*acl).size) {
            return None;
        }
        at += usize::from(((acl as *const u8).add(at + 2) as *const u16).read_unaligned()).max(4);
    }
    (at <= (*acl).size.into()).then_some(at)
}
unsafe extern "win64" fn IsValidAcl(acl: *const Acl) -> Bool {
    (!acl.is_null() && ACL_REVISIONS.contains(&(*acl).revision.into()) && end_of(acl).is_some()) as Bool
}
unsafe extern "win64" fn AddAccessAllowedAce(acl: *mut Acl, revision: u32, rights: u32, sid: *const u8) -> Bool {
    AddAccessAllowedAceEx(acl, revision, 0, rights, sid)
}
unsafe extern "win64" fn AddAccessAllowedAceEx(acl: *mut Acl, revision: u32, flags: u32, rights: u32, sid: *const u8) -> Bool {
    const ALLOWED: u8 = 0;
    const HEADER: usize = 8;
    if !is_sid(sid) {
        return fail(ERROR_INVALID_SID, 0);
    }
    if !ACL_REVISIONS.contains(&revision) {
        return fail(ERROR_UNKNOWN_REVISION, 0);
    }
    if IsValidAcl(acl) == 0 {
        return fail(ERROR_INVALID_ACL, 0);
    }
    let at = end_of(acl).expect("checked before");
    let len = sid_len(*sid.add(1));
    if at + HEADER + len > (*acl).size.into() {
        return fail(ERROR_ALLOTTED_SPACE_EXCEEDED, 0);
    }
    let entry = (acl as *mut u8).add(at);
    *entry = ALLOWED;
    *entry.add(1) = flags as u8;
    (entry.add(2) as *mut u16).write_unaligned((HEADER + len) as u16);
    (entry.add(4) as *mut u32).write_unaligned(rights);
    std::ptr::copy_nonoverlapping(sid, entry.add(HEADER), len);
    (*acl).count += 1;
    (*acl).revision = (*acl).revision.max(revision as u8);
    1
}

// --- Descriptors ---

#[repr(C)]
pub struct Descriptor {
    revision: u8,
    zero: u8,
    control: u16,
    owner: *const u8,
    group: *const u8,
    /// Who is watched.
    sacl: *const Acl,
    /// Who may do what. Without a list, everyone may do everything.
    dacl: *const Acl,
}
narrow::shape!(Descriptor { revision: u8, zero: u8, control: u16, owner: *const u8, group: *const u8, sacl: *const Acl, dacl: *const Acl });
const REVISION: u8 = 1;
const OWNER_DEFAULTED: u16 = 1;
const GROUP_DEFAULTED: u16 = 2;
const DACL_PRESENT: u16 = 4;
const DACL_DEFAULTED: u16 = 8;
const SACL_PRESENT: u16 = 16;
const SACL_DEFAULTED: u16 = 32;
/// Offsets follow instead of pointers.
const SELF_RELATIVE: u16 = 0x8000;

impl Descriptor {
    fn set(&mut self, flag: u16, on: bool) {
        self.control = if on { self.control | flag } else { self.control & !flag };
    }
}
/// The descriptor, if it is one that may be changed.
unsafe fn to_change<'a>(descriptor: *mut Descriptor) -> Option<&'a mut Descriptor> {
    let found = descriptor.as_mut().filter(|d| d.revision == REVISION && d.control & SELF_RELATIVE == 0);
    if found.is_some() { found } else { fail(ERROR_INVALID_SECURITY_DESCR, None) }
}
unsafe extern "win64" fn InitializeSecurityDescriptor(out: *mut Descriptor, revision: u32) -> Bool {
    if revision != REVISION.into() {
        return fail(ERROR_UNKNOWN_REVISION, 0);
    }
    std::ptr::write_bytes(out, 0, 1);
    (*out).revision = REVISION;
    1
}
unsafe extern "win64" fn IsValidSecurityDescriptor(descriptor: *const Descriptor) -> Bool {
    (!descriptor.is_null() && (*descriptor).revision == REVISION) as Bool
}
/// The owner and the group, then the two lists: who is watched, and who may do what.
unsafe fn parts(descriptor: *const Descriptor) -> ([*const u8; 2], [*const Acl; 2]) {
    let start = descriptor as *const u8;
    if (*descriptor).control & SELF_RELATIVE == 0 {
        let d = &*descriptor;
        return ([d.owner, d.group], [d.sacl, d.dacl]);
    }
    let part = |i: usize| match (start.add(4 + i * 4) as *const u32).read_unaligned() {
        0 => std::ptr::null(),
        offset => start.add(offset as usize),
    };
    ([part(0), part(1)], [part(2) as *const Acl, part(3) as *const Acl])
}
/// The size it would have with offsets instead of pointers.
unsafe extern "win64" fn GetSecurityDescriptorLength(descriptor: *const Descriptor) -> u32 {
    const HEADER: usize = 20;
    let (sids, lists) = parts(descriptor);
    let sids: usize = sids.iter().filter(|s| !s.is_null()).map(|s| sid_len(*s.add(1))).sum();
    let lists: usize = lists.iter().filter(|l| !l.is_null()).map(|l| usize::from((**l).size)).sum();
    (HEADER + sids + lists) as u32
}
unsafe extern "win64" fn SetSecurityDescriptorDacl(d: *mut Descriptor, present: Bool, list: *const Acl, defaulted: Bool) -> Bool {
    let Some(d) = to_change(d) else { return 0 };
    d.dacl = if present != 0 { list } else { std::ptr::null() };
    d.set(DACL_PRESENT, present != 0);
    d.set(DACL_DEFAULTED, present != 0 && defaulted != 0);
    1
}
unsafe extern "win64" fn GetSecurityDescriptorDacl(
    d: *mut Descriptor, present: *mut Bool, list: *mut *const Acl, defaulted: *mut Bool,
) -> Bool {
    get_list(d, [DACL_PRESENT, DACL_DEFAULTED], 1, present, list, defaulted)
}
unsafe extern "win64" fn GetSecurityDescriptorSacl(
    d: *mut Descriptor, present: *mut Bool, list: *mut *const Acl, defaulted: *mut Bool,
) -> Bool {
    get_list(d, [SACL_PRESENT, SACL_DEFAULTED], 0, present, list, defaulted)
}
unsafe fn get_list(
    d: *const Descriptor, flags: [u16; 2], which: usize, present: *mut Bool, list: *mut *const Acl, defaulted: *mut Bool,
) -> Bool {
    if IsValidSecurityDescriptor(d) == 0 {
        return fail(ERROR_INVALID_SECURITY_DESCR, 0);
    }
    let [is_present, is_default] = flags.map(|f| ((*d).control & f != 0) as Bool);
    *present = is_present;
    if is_present != 0 {
        *list = parts(d).1[which];
        *defaulted = is_default;
    }
    1
}
unsafe extern "win64" fn SetSecurityDescriptorSacl(d: *mut Descriptor, present: Bool, list: *const Acl, defaulted: Bool) -> Bool {
    let Some(d) = to_change(d) else { return 0 };
    d.sacl = if present != 0 { list } else { std::ptr::null() };
    d.set(SACL_PRESENT, present != 0);
    d.set(SACL_DEFAULTED, present != 0 && defaulted != 0);
    1
}
unsafe extern "win64" fn SetSecurityDescriptorOwner(d: *mut Descriptor, owner: *const u8, defaulted: Bool) -> Bool {
    let Some(d) = to_change(d) else { return 0 };
    d.owner = owner;
    d.set(OWNER_DEFAULTED, defaulted != 0);
    1
}
unsafe extern "win64" fn SetSecurityDescriptorGroup(d: *mut Descriptor, group: *const u8, defaulted: Bool) -> Bool {
    let Some(d) = to_change(d) else { return 0 };
    d.group = group;
    d.set(GROUP_DEFAULTED, defaulted != 0);
    1
}
/// Memory that is freed with LocalFree.
unsafe fn allocated(bytes: &[u8]) -> *mut u8 {
    let memory = crate::sys::malloc(bytes.len()) as *mut u8;
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory, bytes.len());
    memory
}
unsafe fn from_string(text: Option<String>, revision: u32, out: *mut *mut u8, size: *mut u32) -> Bool {
    let Some(text) = text.filter(|_| !out.is_null()) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if revision != REVISION.into() {
        return fail(ERROR_UNKNOWN_REVISION, 0);
    }
    let found = strings::parse(&text);
    *out = found.as_ref().map_or(std::ptr::null_mut(), |d| allocated(d));
    if !size.is_null() {
        *size = found.as_ref().map_or(0, |d| d.len() as u32);
    }
    if found.is_some() { 1 } else { fail(ERROR_INVALID_PARAMETER, 0) }
}
/// As in `S-1-5-32-545`.
unsafe fn sid_text(sid: *const u8) -> Option<String> {
    if sid.is_null() || IsValidSid(sid) == 0 {
        return fail(ERROR_INVALID_SID, None);
    }
    let bytes = std::slice::from_raw_parts(sid, sid_len(*sid.add(1)));
    let authority = bytes[2..8].iter().fold(0u64, |all, b| all << 8 | u64::from(*b));
    let numbers = bytes[8..].chunks(4).map(|n| format!("-{}", u32::from_le_bytes(n.try_into().unwrap())));
    Some(format!("S-1-{authority}{}", numbers.collect::<String>()))
}
unsafe extern "win64" fn ConvertSidToStringSidA(sid: *const u8, out: *mut *mut u8) -> Bool {
    let Some(text) = sid_text(sid) else { return 0 };
    *out = allocated(&[text.as_bytes(), &[0]].concat());
    1
}
unsafe extern "win64" fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u8) -> Bool {
    let Some(text) = sid_text(sid) else { return 0 };
    *out = allocated(&text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
    1
}
/// Knows the account that everything runs under, and the computer, whose identifier is the same without the last number.
unsafe extern "win64" fn LookupAccountNameW(
    _system: *const u16, name: *const u16, sid: *mut u8, sid_size: *mut u32, domain: *mut u16, room: *mut u32, kind: *mut u32,
) -> Bool {
    const ERROR_NONE_MAPPED: u32 = 1332;
    const USER_KIND: u32 = 1;
    const DOMAIN_KIND: u32 = 3;
    if name.is_null() || sid_size.is_null() || room.is_null() || kind.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let value = |name| crate::kernel32::system::variable(name).map(|(_, v)| v).unwrap_or_default();
    let (computer, user) = (value("COMPUTERNAME"), value("USERNAME"));
    let name = str_w(name);
    let name = name.rsplit('\\').next().unwrap_or("");
    let own = crate::kernel32::native::USER;
    let (text, found) = if !user.is_empty() && name.eq_ignore_ascii_case(&user) {
        (own, USER_KIND)
    } else if !computer.is_empty() && name.eq_ignore_ascii_case(&computer) {
        (own.rsplit_once('-').map_or(own, |(start, _)| start), DOMAIN_KIND)
    } else {
        return fail(ERROR_NONE_MAPPED, 0);
    };
    let Some(bytes) = strings::sid(text) else { return fail(ERROR_NONE_MAPPED, 0) };
    let units: Vec<u16> = computer.encode_utf16().chain([0]).collect();
    let had = (std::mem::replace(&mut *sid_size, bytes.len() as u32), std::mem::replace(&mut *room, units.len() as u32));
    if sid.is_null() || domain.is_null() || (had.0 as usize) < bytes.len() || (had.1 as usize) < units.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), sid, bytes.len());
    std::ptr::copy_nonoverlapping(units.as_ptr(), domain, units.len());
    (*room, *kind) = (units.len() as u32 - 1, found);
    1
}
unsafe fn sid_from(text: &str, out: *mut *mut u8) -> Bool {
    let Some(sid) = strings::sid(text) else { return fail(ERROR_INVALID_SID, 0) };
    *out = allocated(&sid);
    1
}
unsafe extern "win64" fn ConvertStringSidToSidA(text: *const i8, out: *mut *mut u8) -> Bool {
    if text.is_null() || out.is_null() { fail(ERROR_INVALID_PARAMETER, 0) } else { sid_from(&str_a(text), out) }
}
unsafe extern "win64" fn ConvertStringSidToSidW(text: *const u16, out: *mut *mut u8) -> Bool {
    if text.is_null() || out.is_null() { fail(ERROR_INVALID_PARAMETER, 0) } else { sid_from(&str_w(text), out) }
}
unsafe extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorA(
    text: *const i8, revision: u32, out: *mut *mut u8, size: *mut u32,
) -> Bool {
    from_string((!text.is_null()).then(|| str_a(text)), revision, out, size)
}
unsafe extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
    text: *const u16, revision: u32, out: *mut *mut u8, size: *mut u32,
) -> Bool {
    from_string((!text.is_null()).then(|| str_w(text)), revision, out, size)
}
