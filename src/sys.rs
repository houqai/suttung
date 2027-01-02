//! The few libSystem functions we need, declared by hand to avoid dependencies.
use narrow::low;
use std::ffi::{c_char, c_int, c_void};

/// Blocks that programs may see, so those of 32 bits need them at low addresses.
pub use low::c::{calloc, free, malloc, malloc_size, posix_memalign, realloc};

pub const PROT_NONE: c_int = 0;
pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const PROT_EXEC: c_int = 4;
pub const MAP_PRIVATE: c_int = 0x0002;
pub const MAP_ANON: c_int = 0x1000;

pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_APPEND: c_int = 0x0008;
pub const O_CREAT: c_int = 0x0200;
pub const O_TRUNC: c_int = 0x0400;
pub const O_EXCL: c_int = 0x0800;
pub const O_CLOEXEC: c_int = 0x0100_0000;

extern "C" {
    pub fn mmap(a: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
    pub fn mprotect(a: *mut c_void, len: usize, prot: c_int) -> c_int;
    pub fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize;
    pub fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    pub fn pthread_self() -> *mut c_void;
    pub fn pthread_attr_init(attributes: *mut c_void) -> c_int;
    pub fn pthread_attr_destroy(attributes: *mut c_void) -> c_int;
    pub fn pthread_attr_setdetachstate(attributes: *mut c_void, state: c_int) -> c_int;
    pub fn pthread_attr_setstack(attributes: *mut c_void, start: *mut c_void, size: usize) -> c_int;
    pub fn pthread_join(thread: *mut c_void, result: *mut *mut c_void) -> c_int;
    pub fn pthread_attr_setstacksize(attributes: *mut c_void, size: usize) -> c_int;
    pub fn pthread_create(
        thread: *mut *mut c_void, attributes: *const c_void, start: extern "C" fn(*mut c_void) -> *mut c_void,
        argument: *mut c_void,
    ) -> c_int;
    pub fn pthread_kill(t: *mut c_void, signal: c_int) -> c_int;
    pub fn pthread_set_qos_class_self_np(class: u32, relative: c_int) -> c_int;
    pub fn pthread_setschedparam(t: *mut c_void, policy: c_int, param: *const SchedParam) -> c_int;
    pub fn sigaltstack(new: *const SignalStack, old: *mut SignalStack) -> c_int;
    pub fn _exit(code: c_int) -> !;
    pub fn pthread_exit(result: *mut c_void) -> !;
    pub fn pthread_get_stackaddr_np(t: *mut c_void) -> *mut c_void;
    pub fn pthread_get_stacksize_np(t: *mut c_void) -> usize;
}

#[repr(C)]
pub struct SchedParam {
    pub priority: c_int,
    pub opaque: [u8; 4],
}
#[repr(C)]
pub struct SignalStack {
    pub base: *mut c_void,
    pub size: usize,
    pub flags: c_int,
}

/// Handlers get (signal, siginfo_t, ucontext_t) and run on the alternate stack. 0 is the default action.
pub fn set_signal_handler(signal: c_int, handler: usize) {
    set_signal_handler_alone(signal, handler, 0)
}
/// The same with a mask of signals that wait until this handler has ended.
pub fn set_signal_handler_alone(signal: c_int, handler: usize, mask: u32) {
    #[repr(C)]
    struct Action {
        handler: usize,
        mask: u32,
        flags: c_int,
    }
    extern "C" {
        fn sigaction(signal: c_int, new: *const Action, old: *mut Action) -> c_int;
    }
    const SA_ONSTACK: c_int = 0x01;
    const SA_RESTART: c_int = 0x02;
    const SA_SIGINFO: c_int = 0x40;
    let action = Action { handler, mask, flags: SA_ONSTACK | SA_RESTART | SA_SIGINFO };
    unsafe { sigaction(signal, &action, std::ptr::null_mut()) };
}

/// Gives back pages from `map_anon`, or other mappings.
pub unsafe fn munmap(at: *mut c_void, len: usize) -> c_int {
    extern "C" {
        #[link_name = "munmap"]
        fn unmap(a: *mut c_void, len: usize) -> c_int;
    }
    let at = at as usize;
    if low::in_use(at).is_none() {
        return unmap(at as *mut c_void, len);
    }
    // Nobody else uses the rest of the last unit. The first one may still have other pages in front.
    let end = (at + len).next_multiple_of(low::UNIT);
    let whole = at.next_multiple_of(low::UNIT);
    let is_done = (at == whole || replace_with_empty(at, whole.min(end) - at)) && (whole >= end || low::give_back(whole, end - whole));
    if is_done { 0 } else { -1 }
}
/// Anonymous private mapping. `hint` is a wish, not a demand. For programs of 32 bits it starts at a multiple
/// of 64 KB.
pub fn map_anon(hint: usize, len: usize, prot: c_int) -> Option<usize> {
    let wanted = (hint != 0 && hint < low::END).then(|| low::take(low::Place::At(hint), len, prot)).flatten();
    if wanted.is_some() {
        return wanted;
    }
    // The page that Windows shares with programs comes right behind.
    if narrow::is_on() && hint < low::END {
        return low::take(low::Place::First, len, prot);
    }
    // macOS would take the lowest free place. Windows keeps the first gigabytes free, and
    // programs are usually at 0x1_4000_0000.
    const LOWEST: usize = 0x2_0000_0000;
    let hint = if hint == 0 { LOWEST } else { hint };
    let p = unsafe { mmap(hint as *mut c_void, len, prot, MAP_PRIVATE | MAP_ANON, -1, 0) };
    (p as isize != -1).then_some(p as usize)
}

/// The contents of a file. Unlike those from `std::fs::read`, they need no memory of their own, and macOS can drop them
/// whenever it wants to. Programs can be 100 MB large, and malloc would not give that back.
pub struct Contents {
    at: usize,
    len: usize,
}
impl Contents {
    pub fn of(path: &std::path::Path) -> std::io::Result<Contents> {
        use std::os::fd::AsRawFd;
        const MAP_FAILED: usize = usize::MAX;
        let file = std::fs::File::open(path)?;
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let len = about.len() as usize;
        if len == 0 {
            return Ok(Contents { at: 0, len });
        }
        let at = unsafe { mmap(std::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, file.as_raw_fd(), 0) } as usize;
        if at == MAP_FAILED { Err(std::io::Error::last_os_error()) } else { Ok(Contents { at, len }) }
    }
}
impl std::ops::Deref for Contents {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        if self.len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len) } }
    }
}
impl Drop for Contents {
    fn drop(&mut self) {
        if self.len != 0 {
            unsafe { munmap(self.at as *mut c_void, self.len) };
        }
    }
}

/// Puts finished pages into a file without a name, and the file in their place. They look the same, can be read, and can
/// get another protection. But macOS can drop them when memory is short, and does not have to compress them.
/// The file of a DLL itself does not work for that: its sections do not start at whole pages.
pub fn move_to_file(at: usize, len: usize) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static COUNT: AtomicU32 = AtomicU32::new(0);
    const MAP_FIXED: c_int = 0x0010;
    // The pages of the processor, which are larger than those that programs for Intel see.
    const REAL_PAGE: usize = 0x4000;
    let write = || -> std::io::Result<std::fs::File> {
        let name = format!("suttung-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed));
        let path = std::env::temp_dir().join(name);
        let file = std::fs::File::options().read(true).write(true).create_new(true).open(&path)?;
        std::fs::remove_file(&path)?;
        file.write_all_at(unsafe { std::slice::from_raw_parts(at as *const u8, len) }, (at % REAL_PAGE) as u64)?;
        Ok(file)
    };
    // Without room on the disk, everything stays as it is.
    let Ok(file) = write() else { return false };
    let offset = (at % REAL_PAGE) as i64;
    unsafe { mmap(at as *mut c_void, len, PROT_READ, MAP_PRIVATE | MAP_FIXED, file.as_raw_fd(), offset) as usize == at }
}

/// Replaces pages by new ones that cannot be used yet.
pub fn replace_with_empty(at: usize, len: usize) -> bool {
    replace_with_new(at, len, PROT_NONE)
}
pub fn replace_with_new(at: usize, len: usize, prot: c_int) -> bool {
    const MAP_FIXED: c_int = 0x0010;
    let flags = MAP_PRIVATE | MAP_ANON | MAP_FIXED;
    unsafe { mmap(at as *mut c_void, len, prot, flags, -1, 0) as usize == at }
}

pub struct Region {
    pub start: usize,
    pub size: usize,
    pub prot: c_int,
}

/// Another view of anonymous pages in this process. A fixed address must be free.
pub unsafe fn view(source: usize, size: usize, mut base: usize, copy: bool, prot: c_int) -> Option<usize> {
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_remap(
            task: u32, target: *mut usize, size: usize, mask: usize, flags: c_int, source_task: u32,
            source: usize, copy: c_int, current: *mut c_int, maximum: *mut c_int, inheritance: c_int,
        ) -> c_int;
    }
    const VM_INHERIT_NONE: c_int = 2;
    const ANYWHERE: c_int = 1;
    const OVERWRITE: c_int = 0x4000;
    let is_low = narrow::is_on() || base != 0 && base < low::END;
    let mut flags = if base == 0 { ANYWHERE } else { 0 };
    if is_low {
        let place = if base == 0 { low::Place::First } else { low::Place::At(base) };
        base = low::take(place, size, PROT_NONE)?;
        flags = OVERWRITE;
    }
    let (mut current, mut maximum) = (0, 0);
    let result = mach_vm_remap(mach_task_self_, &mut base, size, if is_low { 0 } else { 0xffff }, flags, mach_task_self_,
        source, copy as c_int, &mut current, &mut maximum, VM_INHERIT_NONE);
    if result != 0 {
        return None;
    }
    if mprotect(base as *mut c_void, size, prot) != 0 {
        munmap(base as *mut c_void, size);
        return None;
    }
    Some(base)
}

/// Copies memory of this process, or fails if it is not there.
pub fn read_memory(at: usize, out: &mut [u8]) -> bool {
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_read_overwrite(task: u32, at: usize, size: usize, out: *mut u8, done: *mut usize) -> c_int;
    }
    let mut done = 0;
    let result = unsafe { mach_vm_read_overwrite(mach_task_self_, at, out.len(), out.as_mut_ptr(), &mut done) };
    result == 0 && done == out.len()
}

/// The mapped region that contains `addr`, or the next one after it.
pub fn region(addr: usize) -> Option<Region> {
    let Some(region) = mapped_region(addr) else { return None };
    if region.start >= low::END {
        return (!narrow::is_on()).then_some(region);
    }
    // Free units are mapped too, so that nobody else gets them.
    let mut at = region.start.max(addr);
    while low::in_use(at) == Some(false) {
        at = low::end_of_kind(at);
    }
    if at > region.start.max(addr) {
        return if at >= low::END && narrow::is_on() { None } else { self::region(at) };
    }
    let end = (region.start + region.size).min(if low::in_use(at).is_some() { low::end_of_kind(at) } else { usize::MAX });
    Some(Region { size: end - region.start, ..region })
}
fn mapped_region(addr: usize) -> Option<Region> {
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_region(
            task: u32, addr: *mut u64, size: *mut u64, flavor: c_int, info: *mut c_int, count: *mut u32, object: *mut u32,
        ) -> c_int;
    }
    const VM_REGION_BASIC_INFO_64: c_int = 9;
    let (mut start, mut size, mut object) = (addr as u64, 0u64, 0u32);
    let mut info = [0 as c_int; 9]; // the first field is the protection
    let mut count = info.len() as u32;
    let status = unsafe {
        mach_vm_region(
            mach_task_self_, &mut start, &mut size, VM_REGION_BASIC_INFO_64, info.as_mut_ptr(), &mut count, &mut object,
        )
    };
    (status == 0).then_some(Region { start: start as usize, size: size as usize, prot: info[0] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_in_a_file_stay_the_same() {
        const LEN: usize = 0x9000;
        // The start is no multiple of the real pages.
        let at = map_anon(0, LEN + 0x1000, PROT_READ | PROT_WRITE).unwrap() + 0x1000;
        let pages = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, LEN) };
        pages.iter_mut().enumerate().for_each(|(i, b)| *b = (i % 251) as u8);
        assert!(move_to_file(at, LEN));
        let is_right = |pages: &[u8]| pages.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8);
        assert!(is_right(pages));
        // Programs may still change their code.
        assert_eq!(unsafe { mprotect(at as *mut c_void, LEN, PROT_READ | PROT_WRITE) }, 0);
        pages[0x5000] = 255;
        assert!(pages[0x5000] == 255 && is_right(&pages[..0x5000]));
    }
}
