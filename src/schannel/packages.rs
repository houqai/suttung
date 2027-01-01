//! SSPI returns package metadata and strings in a single FreeContextBuffer allocation.
use super::*;

const UNISP: &str = "Microsoft Unified Security Protocol Provider";
const NAME: &str = "Schannel";
const DESCRIPTION: &str = "TLS client";
const NOT_FOUND: u32 = 0x8009_0305;

#[repr(C)]
pub(super) struct Info {
    capabilities: u32,
    version: u16,
    rpc: u16,
    max_token: u32,
    name: *mut u8,
    comment: *mut u8,
}
narrow::unknown!(Info);

pub(super) fn supported(name: &str) -> bool {
    name.eq_ignore_ascii_case(NAME) || name.eq_ignore_ascii_case(UNISP)
}

pub(super) unsafe fn package(name: &str, wide: bool, out: *mut *mut Info) -> u32 {
    if out.is_null() { return TOKEN_ERROR }
    *out = null_mut();
    if !supported(name) { return NOT_FOUND }
    let label = if name.eq_ignore_ascii_case(UNISP) { UNISP } else { NAME };
    let width = if wide { 2 } else { 1 };
    let size = size_of::<Info>() + width * (label.len() + DESCRIPTION.len() + 2);
    let info = sys::calloc(1, size).cast::<Info>();
    if info.is_null() { return 0x8009_0300 }
    let name = info.add(1).cast::<u8>();
    let comment = name.add(width * (label.len() + 1));
    for (dst, text) in [(name, label), (comment, DESCRIPTION)] {
        for (i, byte) in text.bytes().enumerate() { *dst.add(i * width) = byte }
    }
    // Integrity, privacy, connections and streams. No delegation or impersonation.
    info.write(Info { capabilities: 0x413, version: 1, rpc: 14, max_token: 65536, name, comment });
    *out = info;
    0
}

unsafe fn enumerate(wide: bool, count: *mut u32, out: *mut *mut Info) -> u32 {
    if count.is_null() { return TOKEN_ERROR }
    let result = package(NAME, wide, out);
    *count = (result == 0) as u32;
    result
}
pub(super) unsafe extern "win64" fn EnumerateSecurityPackagesA(count: *mut u32, out: *mut *mut Info) -> u32 {
    enumerate(false, count, out)
}
pub(super) unsafe extern "win64" fn EnumerateSecurityPackagesW(count: *mut u32, out: *mut *mut Info) -> u32 {
    enumerate(true, count, out)
}
pub(super) unsafe extern "win64" fn QuerySecurityPackageInfoA(name: *const i8, out: *mut *mut Info) -> u32 {
    if name.is_null() { return NOT_FOUND }
    package(&str_a(name), false, out)
}
pub(super) unsafe extern "win64" fn QuerySecurityPackageInfoW(name: *const u16, out: *mut *mut Info) -> u32 {
    if name.is_null() { return NOT_FOUND }
    package(&str_w(name), true, out)
}

pub(super) unsafe extern "win64" fn QueryCredentialsAttributesW(h: *const Handle, attr: u32, out: *mut u32) -> u32 {
    let Some(h) = h.as_ref() else { return INVALID };
    let Some(policy) = credentials(h) else { return INVALID };
    if out.is_null() { return TOKEN_ERROR }
    match attr {
        0x56 => {
            // AES-128, AES-256, SHA-256, SHA-384 and ECDHE.
            let algorithms = [0x660eu32, 0x6611, 0x800c, 0x800d, 0xaa06];
            let data = sys::malloc(size_of_val(&algorithms)).cast::<u32>();
            if data.is_null() { return 0x8009_0300 }
            copy_nonoverlapping(algorithms.as_ptr(), data, algorithms.len());
            *out = algorithms.len() as u32;
            out.add(2).cast::<*mut u32>().write(data);
        }
        0x57 => out.cast::<[u32; 2]>().write([128, 256]),
        0x58 => *out = policy.protocols,
        _ => return UNSUPPORTED,
    }
    0
}
pub(super) unsafe extern "win64" fn QueryCredentialsAttributesA(h: *const Handle, attr: u32, out: *mut u32) -> u32 {
    QueryCredentialsAttributesW(h, attr, out)
}
