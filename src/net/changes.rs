//! One-shot notifications of changes to the IPv4 addresses of the Mac.
use crate::kernel32::{fail, Bool};
use crate::modules::Handle;
use crate::kernel32::files::Overlapped;
use crate::sync;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

const INTERVAL: Duration = Duration::from_millis(500);
const PENDING: usize = 0x103;
const CANCELLED: usize = 0xc000_0120;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_IO_PENDING: u32 = 997;

#[repr(C)]
pub struct Interface {
    next: *const Interface,
    pub name: *const c_char,
    pub flags: u32,
    pub address: *const u8,
    pub mask: *const u8,
    destination: *const u8,
    data: *const c_void,
}
type Addresses = Vec<(Vec<u8>, [u8; 4])>;

/// Calls a function for each address of each network interface. Returns false if they are not known.
pub fn interfaces(mut f: impl FnMut(&Interface)) -> bool {
    extern "C" {
        fn getifaddrs(first: *mut *const Interface) -> i32;
        fn freeifaddrs(first: *const Interface);
    }
    unsafe {
        let mut first = std::ptr::null();
        if getifaddrs(&mut first) != 0 {
            return false;
        }
        let mut next = first;
        while let Some(item) = next.as_ref() {
            next = item.next;
            f(item);
        }
        freeifaddrs(first);
    }
    true
}
fn addresses() -> Option<Addresses> {
    let mut list = Vec::new();
    let is_known = interfaces(|item| unsafe {
        // A macOS sockaddr starts with its length and family, followed by the port for IPv4.
        let p = item.address;
        if !p.is_null() && *p >= 8 && *p.add(1) == 2 {
            list.push((CStr::from_ptr(item.name).to_bytes().to_vec(), *p.add(4).cast::<[u8; 4]>()));
        }
    });
    list.sort_unstable();
    is_known.then_some(list)
}

// The caller must not close this handle. Use the same one for all requests.
static HANDLE: OnceLock<Handle> = OnceLock::new();
pub fn owns(h: Handle) -> bool {
    HANDLE.get() == Some(&h)
}

struct Watches {
    running: bool,
    pending: Vec<(usize, Addresses)>,
}
static WATCHES: Mutex<Watches> = Mutex::new(Watches { running: false, pending: Vec::new() });
static DONE: Condvar = Condvar::new();

impl Watches {
    // The lock keeps cancellation from returning while we still use the caller's OVERLAPPED.
    fn update(&mut self, current: &Addresses) {
        self.pending.retain(|(at, old)| {
            if old == current {
                return true;
            }
            unsafe {
                let request = *at as *mut Overlapped;
                Overlapped::set_status(request, 0);
                let event = Overlapped::event(request);
                if event != 0 {
                    sync::set_event(event, true);
                }
            }
            DONE.notify_all();
            false
        });
    }
}

fn watch() {
    loop {
        std::thread::sleep(INTERVAL);
        let mut watches = WATCHES.lock().unwrap();
        if watches.pending.is_empty() {
            watches.running = false;
            return;
        }
        if let Some(current) = addresses() {
            watches.update(&current);
        }
    }
}

pub unsafe extern "win64" fn NotifyAddrChange(out: *mut Handle, request: *mut Overlapped) -> u32 {
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    if out.is_null() != request.is_null() {
        return fail(ERROR_INVALID_PARAMETER, ERROR_INVALID_PARAMETER);
    }
    let Some(old) = addresses() else { return fail(ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_ENOUGH_MEMORY) };
    if request.is_null() {
        let _blocking = crate::thread::Blocking::enter();
        loop {
            std::thread::sleep(INTERVAL);
            if addresses().is_some_and(|new| new != old) {
                return 0;
            }
        }
    }
    let mut watches = WATCHES.lock().unwrap();
    if watches.pending.iter().any(|(at, _)| *at == request as usize) {
        return fail(ERROR_INVALID_PARAMETER, ERROR_INVALID_PARAMETER);
    }
    if Overlapped::event(request) != 0 && sync::set_event(Overlapped::event(request), false) == 0 {
        return fail(ERROR_INVALID_PARAMETER, ERROR_INVALID_PARAMETER);
    }
    if !watches.running {
        if std::thread::Builder::new().spawn(watch).is_err() {
            return fail(ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
        }
        watches.running = true;
    }
    *out = *HANDLE.get_or_init(|| sync::create(None, sync::Kind::Other(Arc::new(()))));
    Overlapped::set_status(request, PENDING);
    Overlapped::set_count(request, 0);
    watches.pending.push((request as usize, old));
    fail(ERROR_IO_PENDING, ERROR_IO_PENDING)
}

pub unsafe extern "win64" fn CancelIPChangeNotify(request: *mut Overlapped) -> Bool {
    const ERROR_NOT_FOUND: u32 = 1168;
    let mut watches = WATCHES.lock().unwrap();
    let Some(index) = watches.pending.iter().position(|(at, _)| *at == request as usize) else {
        return fail(ERROR_NOT_FOUND, 0);
    };
    watches.pending.swap_remove(index);
    Overlapped::set_status(request, CANCELLED);
    DONE.notify_all();
    1
}

pub unsafe fn result(request: *const Overlapped, done: *mut u32, ms: u32) -> Bool {
    const ERROR_IO_INCOMPLETE: u32 = 996;
    const ERROR_OPERATION_ABORTED: u32 = 995;
    let _blocking = crate::thread::Blocking::enter();
    let watches = WATCHES.lock().unwrap();
    let pending = |_: &mut Watches| Overlapped::status(request) == PENDING;
    let _guard = if ms == sync::INFINITE {
        DONE.wait_while(watches, pending).unwrap()
    } else {
        DONE.wait_timeout_while(watches, Duration::from_millis(ms.into()), pending).unwrap().0
    };
    match Overlapped::status(request) {
        PENDING => fail(if ms == 0 { ERROR_IO_INCOMPLETE } else { sync::WAIT_TIMEOUT }, 0),
        CANCELLED => fail(ERROR_OPERATION_ABORTED, 0),
        _ => {
            *done = 0;
            1
        }
    }
}

#[test]
fn only_a_change_completes_a_watch_and_only_once() {
    let mut memory = [PENDING, 0, 0, sync::new_event(false)];
    let request = memory.as_mut_ptr().cast::<Overlapped>();
    let status = || unsafe { Overlapped::status(request) };
    let event = sync::objects().get(memory[3]).unwrap();
    let old = vec![(b"en0".to_vec(), [192, 0, 2, 1])];
    let new = vec![(b"en0".to_vec(), [192, 0, 2, 2])];
    let at = request as usize;
    let mut watches = Watches { running: false, pending: vec![(at, old.clone())] };
    watches.update(&old);
    assert_eq!(status(), PENDING);
    assert_eq!(sync::wait(vec![event.clone()], false, 0), sync::WAIT_TIMEOUT);
    watches.update(&new);
    assert_eq!(status(), 0);
    assert_eq!(sync::wait(vec![event.clone()], false, 0), 0);
    sync::set_event(memory[3], false);
    watches.update(&old);
    assert_eq!(sync::wait(vec![event], false, 0), sync::WAIT_TIMEOUT);
    sync::close(memory[3]);
}
