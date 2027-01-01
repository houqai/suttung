//! Descriptors from lists of accounts, which are given by name or by SID.
use super::*;

#[repr(C)]
pub struct Trustee {
    several: usize,
    operation: u32,
    form: u32,
    kind: u32,
    /// A name or a SID, depending on `form`.
    who: *const u16,
}
narrow::unknown!(Trustee);
/// EXPLICIT_ACCESS
#[repr(C)]
pub struct Access {
    rights: u32,
    mode: u32,
    flags: u32,
    trustee: Trustee,
}
narrow::unknown!(Access);
const BY_SID: u32 = 0;
const BY_NAME: u32 = 1;

pub unsafe extern "win64" fn BuildExplicitAccessWithNameW(
    out: *mut Access, name: *const u16, rights: u32, mode: u32, flags: u32,
) {
    let trustee = Trustee { several: 0, operation: 0, form: BY_NAME, kind: 0, who: name };
    out.write(Access { rights, mode, flags, trustee });
}
unsafe fn sid_of(t: &Trustee) -> Option<Vec<u8>> {
    if t.who.is_null() {
        return None;
    }
    match t.form {
        BY_SID => {
            let sid = t.who as *const u8;
            is_sid(sid).then(|| std::slice::from_raw_parts(sid, sid_len(*sid.add(1))).to_vec())
        }
        BY_NAME => {
            let name = str_w(t.who).to_uppercase();
            strings::sid(match name.rsplit('\\').next()? {
                "CURRENT_USER" => crate::kernel32::native::USER,
                "EVERYONE" => "WD",
                "SYSTEM" => "SY",
                "ADMINISTRATORS" => "BA",
                "USERS" => "BU",
                _ => return None,
            })
        }
        _ => None,
    }
}
/// The entries for a list. An error is better than a list that lacks one of them.
unsafe fn entries(all: *const Access, count: u32) -> Result<Vec<u8>, u32> {
    const ERROR_NONE_MAPPED: u32 = 1332;
    const GRANT: u32 = 1;
    const SET: u32 = 2;
    const DENY: u32 = 3;
    let mut out = Vec::new();
    for i in 0..count as usize {
        let access = &*all.add(i);
        let kind = match access.mode {
            GRANT | SET => 0,
            DENY => 1,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        let sid = sid_of(&access.trustee).ok_or(ERROR_NONE_MAPPED)?;
        out.push(strings::ace(kind, access.flags as u8, access.rights, &sid));
    }
    // Who is refused comes first.
    out.sort_by_key(|entry| entry[0] == 0);
    Ok(out.concat())
}
/// Changing an old descriptor and lists of who is watched are not supported.
pub unsafe extern "win64" fn BuildSecurityDescriptorW(
    owner: *const Trustee, group: *const Trustee, count: u32, all: *const Access, watched: u32, _watched: usize,
    old: *const Descriptor, size: *mut u32, out: *mut *mut u8,
) -> u32 {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    if size.is_null() || out.is_null() || (count > 0 && all.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if watched > 0 || !old.is_null() {
        gunnlod::once("suttung: BuildSecurityDescriptorW only makes simple descriptors".into());
        return ERROR_NOT_SUPPORTED;
    }
    let mut parts: [Option<Vec<u8>>; 4] = Default::default();
    for (part, who) in parts.iter_mut().zip([owner, group]) {
        let Some(who) = who.as_ref() else { continue };
        let Some(sid) = sid_of(who) else { return ERROR_INVALID_SID };
        *part = Some(sid);
    }
    let mut control = SELF_RELATIVE;
    if count > 0 {
        let entries = match entries(all, count) { Ok(e) => e, Err(code) => return code };
        let Some(list) = strings::acl(count as u16, entries) else { return ERROR_INVALID_PARAMETER };
        parts[3] = Some(list);
        control |= DACL_PRESENT;
    }
    let made = strings::descriptor(control, &parts);
    *size = made.len() as u32;
    *out = allocated(&made);
    0
}
