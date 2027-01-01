//! Tells programs about DLLs that are loaded: LdrRegisterDllNotification. Ours stay in memory until
//! the process ends, so nobody hears of one that leaves.
#![allow(non_snake_case)]
use crate::kernel32::native::{NativeText, STATUS_SUCCESS};
use crate::modules::api;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

api! { LdrRegisterDllNotification LdrUnregisterDllNotification }

const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_DLL_NOT_FOUND: u32 = 0xc000_0135;
const LOADED: u32 = 1;

type Callback = unsafe extern "win64" fn(u32, *const Notice, usize);
/// LDR_DLL_LOADED_NOTIFICATION_DATA
#[repr(C)]
struct Notice {
    flags: u32,
    path: *const NativeText<u16>,
    name: *const NativeText<u16>,
    base: usize,
    size: u32,
}
narrow::unknown!(Notice);

/// The cookie that programs give back, the function, and its argument.
static LISTENERS: Mutex<Vec<(usize, Callback, usize)>> = Mutex::new(Vec::new());
static NEXT: AtomicUsize = AtomicUsize::new(1);

/// Called for each DLL once it can be used, but before its entry point runs.
pub fn loaded(base: usize, size: usize, path: &str) {
    // The functions may load DLLs or stop listening, so the lock is not held during the calls.
    let listeners = LISTENERS.lock().unwrap().clone();
    if listeners.is_empty() {
        return;
    }
    let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let start = path.rfind('\\').map_or(0, |at| path[..=at].encode_utf16().count());
    let text = |units: &[u16]| {
        let bytes = (units.len() * 2).min(0xfffe) as u16;
        NativeText { len: bytes - 2, room: bytes, text: units.as_ptr() }
    };
    let (path, name) = (text(&units), text(&units[start..]));
    let notice = Notice { flags: 0, path: &path, name: &name, base, size: size as u32 };
    for (_, f, argument) in listeners {
        unsafe { f(LOADED, &notice, argument) };
    }
}

unsafe extern "win64" fn LdrRegisterDllNotification(
    flags: u32, f: Option<Callback>, argument: usize, cookie: *mut usize,
) -> u32 {
    let Some(f) = f.filter(|_| flags == 0 && !cookie.is_null()) else { return STATUS_INVALID_PARAMETER };
    *cookie = NEXT.fetch_add(1, Relaxed);
    LISTENERS.lock().unwrap().push((*cookie, f, argument));
    STATUS_SUCCESS
}
unsafe extern "win64" fn LdrUnregisterDllNotification(cookie: usize) -> u32 {
    let mut listeners = LISTENERS.lock().unwrap();
    let before = listeners.len();
    listeners.retain(|(own, ..)| *own != cookie);
    if listeners.len() < before { STATUS_SUCCESS } else { STATUS_DLL_NOT_FOUND }
}
