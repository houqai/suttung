//! Memory with addresses that fit into 32 bits.
//!
//! macOS gives out the lowest free addresses to anyone, so at the start all of them are taken at once, and given
//! out from here. Programs of 64 bits need that too: they expect nothing there but what they asked for. The unit is 64 KB, as for `VirtualAlloc` in Windows. On top of this is an allocator that takes
//! the place of `malloc`, both for the program and for our own data, which programs often get pointers to.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::{Relaxed, SeqCst}};

extern "C" {
    fn mmap(a: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn os_unfair_lock_lock(lock: *mut u32);
    fn os_unfair_lock_unlock(lock: *mut u32);
}
const PRIVATE: i32 = 0x0002;
const FIXED: i32 = 0x0010;
const ANON: i32 = 0x1000;
const READ_AND_WRITE: i32 = 3;

pub const UNIT: usize = 0x1_0000;
/// Programs do not expect addresses above 2 GB. The last units have the page that Windows shares with them.
pub const END: usize = 0x7ffe_0000;
const UNITS: usize = END / UNIT;

const FOREIGN: u8 = 0;
const FREE: u8 = 1;
const USED: u8 = 2;
static STATE: [AtomicU8; UNITS] = [const { AtomicU8::new(FOREIGN) }; UNITS];
static IS_ON: AtomicBool = AtomicBool::new(false);
static LOCK: Lock<()> = Lock::new(());

/// A lock that needs no memory of its own.
struct Lock<T> {
    raw: UnsafeCell<u32>,
    value: UnsafeCell<T>,
}
unsafe impl<T> Sync for Lock<T> {}
impl<T> Lock<T> {
    const fn new(value: T) -> Lock<T> {
        Lock { raw: UnsafeCell::new(0), value: UnsafeCell::new(value) }
    }
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        unsafe {
            os_unfair_lock_lock(self.raw.get());
            let result = f(&mut *self.value.get());
            os_unfair_lock_unlock(self.raw.get());
            result
        }
    }
}

/// Critical sections ask this many times, and games enter them thousands of times in a frame.
#[inline(always)]
pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}
/// From now on, our own data lives there too.
pub fn start() {
    reserve();
    IS_ON.store(true, SeqCst);
}
/// Takes all free units. Must be called before there are other threads.
pub fn reserve() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut at = UNIT;
        while at < END {
            // What macOS has put there already stays.
            let (start, end) = next_region(at).unwrap_or((END, END));
            let free = at / UNIT..start.min(END) / UNIT;
            if !free.is_empty() {
                let (from, len) = (free.start * UNIT, free.len() * UNIT);
                let got = unsafe { mmap(from as *mut c_void, len, 0, PRIVATE | ANON | FIXED, -1, 0) } as usize;
                if got == from {
                    free.for_each(|i| STATE[i].store(FREE, Relaxed));
                }
            }
            at = end.max(at).next_multiple_of(UNIT);
        }
    });
}
/// The mapped memory at an address or behind it.
fn next_region(at: usize) -> Option<(usize, usize)> {
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_region(
            task: u32, at: *mut usize, size: *mut usize, flavor: i32, info: *mut i32, count: *mut u32, object: *mut u32,
        ) -> i32;
    }
    const BASIC_INFO: i32 = 9;
    let (mut start, mut size, mut info, mut count, mut object) = (at, 0, [0; 9], 9, 0);
    let result = unsafe {
        mach_vm_region(mach_task_self_, &mut start, &mut size, BASIC_INFO, info.as_mut_ptr(), &mut count, &mut object)
    };
    (result == 0).then_some((start, start + size))
}
fn state(unit: usize) -> u8 {
    STATE.get(unit).map_or(FOREIGN, |s| s.load(Relaxed))
}
/// Whether an address belongs to a part that `take` gives out, and whether that is in use.
pub fn in_use(at: usize) -> Option<bool> {
    match state(at / UNIT) {
        FOREIGN => None,
        s => Some(s == USED),
    }
}
/// The end of the units around an address that are all in use, or all free.
pub fn end_of_kind(at: usize) -> usize {
    let first = at / UNIT;
    let kind = state(first);
    ((first..UNITS).find(|i| state(*i) != kind).unwrap_or(UNITS)) * UNIT
}

#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    /// Exactly there.
    At(usize),
    /// The lowest one. For the program itself.
    First,
    /// The highest one, with this alignment. For our own data, which then does not break up the free memory.
    Last(usize),
}
/// New pages of zeros with an address that fits into 32 bits.
pub fn take(place: Place, len: usize, prot: i32) -> Option<usize> {
    let count = len.div_ceil(UNIT);
    if count == 0 || count >= UNITS {
        return None;
    }
    let first = LOCK.with(|()| {
        let is_free = |first: usize| first + count <= UNITS && (first..first + count).all(|i| state(i) == FREE);
        let found = match place {
            Place::At(at) => Some(at / UNIT).filter(|first| at % UNIT == 0 && is_free(*first)),
            Place::First => {
                // The lowest megabytes stay free as long as possible, for programs that must be there.
                const START: usize = 0x100_0000 / UNIT;
                search(START, UNITS, count).or_else(|| search(1, START, count))
            }
            Place::Last(align) => {
                let step = align.div_ceil(UNIT).max(1);
                let mut first = (UNITS - count) / step * step;
                loop {
                    if first == 0 {
                        break None;
                    }
                    // The last unit that is taken shows how far to go back.
                    match (first..first + count).rev().find(|i| state(*i) != FREE) {
                        None => break Some(first),
                        Some(taken) if taken < count => break None,
                        Some(taken) => first = (taken - count) / step * step,
                    }
                }
            }
        }?;
        (found..found + count).for_each(|i| STATE[i].store(USED, Relaxed));
        Some(found)
    })?;
    let at = first * UNIT;
    let got = unsafe { mmap(at as *mut c_void, count * UNIT, prot, PRIVATE | ANON | FIXED, -1, 0) } as usize;
    if got == at {
        return Some(at);
    }
    LOCK.with(|()| (first..first + count).for_each(|i| STATE[i].store(FREE, Relaxed)));
    None
}
fn search(from: usize, to: usize, count: usize) -> Option<usize> {
    let mut run = 0;
    for i in from..to {
        run = if state(i) == FREE { run + 1 } else { 0 };
        if run == count {
            return Some(i + 1 - count);
        }
    }
    None
}
/// Gives back whole units. Returns false if they are not from here.
pub fn give_back(at: usize, len: usize) -> bool {
    let units = at / UNIT..(at + len).div_ceil(UNIT);
    if at % UNIT != 0 || units.is_empty() || units.clone().any(|i| state(i) == FOREIGN) {
        return false;
    }
    let len = units.len() * UNIT;
    unsafe { mmap(at as *mut c_void, len, 0, PRIVATE | ANON | FIXED, -1, 0) };
    LOCK.with(|()| units.for_each(|i| STATE[i].store(FREE, Relaxed)));
    true
}

// --- The allocator ---

/// Four sizes between two powers of two, up to this one. Larger blocks are whole units.
const LARGEST: usize = 0x2_0000;
const CLASSES: usize = 4 + 11 * 4 + 1;
/// Up to this size, a unit is cut into blocks of one size. For larger ones it is a megabyte.
const SMALL: usize = 0x1000;
const LARGE_SEGMENT: usize = 0x10_0000;

/// The class of the blocks in a unit plus one, or 0.
static CLASS: [AtomicU8; UNITS] = [const { AtomicU8::new(0) }; UNITS];
/// For blocks without a class: the size, at the first unit.
static SIZE: [AtomicU32; UNITS] = [const { AtomicU32::new(0) }; UNITS];
struct Free {
    /// The first free block, which begins with the address of the next one.
    list: usize,
    /// The part of the newest segment that was never used.
    rest: (usize, usize),
}
static LISTS: [Lock<Free>; CLASSES] = [const { Lock::new(Free { list: 0, rest: (0, 0) }) }; CLASSES];

fn class_of(size: usize) -> usize {
    if size <= 64 {
        return size.max(1).div_ceil(16) - 1;
    }
    let power = (usize::BITS - (size - 1).leading_zeros() - 1) as usize; // 64 << (power - 6) < size
    4 + (power - 6) * 4 + (((size - 1) >> (power - 2)) & 3)
}
fn size_of_class(class: usize) -> usize {
    if class < 4 {
        return (class + 1) * 16;
    }
    let (power, quarter) = ((class - 4) / 4 + 6, (class - 4) % 4 + 1);
    (1 << power) + (quarter << (power - 2))
}

/// Memory with any contents, at a multiple of `align`, or 0.
pub fn allocate(size: usize, align: usize) -> usize {
    let size = if align > 16 { size.max(align).next_power_of_two() } else { size };
    if size > LARGEST {
        let Some(at) = take(Place::Last(align), size, READ_AND_WRITE) else { return 0 };
        SIZE[at / UNIT].store(size as u32, Relaxed);
        return at;
    }
    let class = class_of(size);
    let size = size_of_class(class);
    LISTS[class].with(|free| unsafe {
        if free.list != 0 {
            let at = free.list;
            free.list = *(at as *const usize);
            return at;
        }
        if free.rest.0 + size > free.rest.1 {
            let len = if size <= SMALL { UNIT } else { LARGE_SEGMENT };
            let Some(at) = take(Place::Last(len), len, READ_AND_WRITE) else { return 0 };
            (at / UNIT..(at + len) / UNIT).for_each(|i| CLASS[i].store(class as u8 + 1, Relaxed));
            free.rest = (at, at + len);
        }
        let at = free.rest.0;
        free.rest.0 += size;
        at
    })
}
/// The room in a block, or None if it is not from here.
pub fn size(at: usize) -> Option<usize> {
    let unit = at / UNIT;
    match CLASS.get(unit)?.load(Relaxed) {
        0 => Some(SIZE[unit].load(Relaxed) as usize).filter(|n| *n > 0 && at % UNIT == 0),
        class => Some(size_of_class(class as usize - 1)),
    }
}
/// Returns false if the block is not from here.
pub fn free(at: usize) -> bool {
    let unit = at / UNIT;
    let Some(class) = CLASS.get(unit) else { return false };
    match class.load(Relaxed) {
        0 => match SIZE[unit].swap(0, Relaxed) {
            0 => false,
            size => give_back(at, size as usize),
        },
        class => LISTS[class as usize - 1].with(|free| unsafe {
            *(at as *mut usize) = free.list;
            free.list = at;
            true
        }),
    }
}

/// The functions of the C library, for blocks from both sides.
pub mod c {
    use super::*;
    mod system {
        use super::c_void;
        extern "C" {
            pub fn malloc(n: usize) -> *mut c_void;
            pub fn calloc(n: usize, size: usize) -> *mut c_void;
            pub fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
            pub fn free(p: *mut c_void);
            pub fn malloc_size(p: *const c_void) -> usize;
            pub fn posix_memalign(out: *mut *mut c_void, align: usize, n: usize) -> i32;
        }
    }
    pub unsafe fn malloc(n: usize) -> *mut c_void {
        if is_on() { allocate(n, 16) as *mut c_void } else { system::malloc(n) }
    }
    pub unsafe fn calloc(n: usize, size: usize) -> *mut c_void {
        if !is_on() {
            return system::calloc(n, size);
        }
        let Some(len) = n.checked_mul(size) else { return std::ptr::null_mut() };
        let p = malloc(len);
        // Large blocks are new pages, which are empty.
        if !p.is_null() && len <= LARGEST {
            p.write_bytes(0, len);
        }
        p
    }
    pub unsafe fn free(p: *mut c_void) {
        if !is_on() || !super::free(p as usize) {
            system::free(p);
        }
    }
    pub unsafe fn malloc_size(p: *const c_void) -> usize {
        is_on().then(|| size(p as usize)).flatten().unwrap_or_else(|| system::malloc_size(p))
    }
    pub unsafe fn realloc(p: *mut c_void, n: usize) -> *mut c_void {
        if !is_on() {
            return system::realloc(p, n);
        }
        if p.is_null() {
            return malloc(n);
        }
        let room = malloc_size(p);
        if n <= room && n >= room / 2 {
            return p;
        }
        let new = malloc(n);
        if !new.is_null() {
            new.copy_from_nonoverlapping(p, room.min(n));
            free(p);
        }
        new
    }
    pub unsafe fn posix_memalign(out: *mut *mut c_void, align: usize, n: usize) -> i32 {
        if !is_on() {
            return system::posix_memalign(out, align, n);
        }
        const ENOMEM: i32 = 12;
        *out = allocate(n, align) as *mut c_void;
        if (*out).is_null() { ENOMEM } else { 0 }
    }
}

/// For all data of our own. Blocks from before the start go back to where they came from.
pub struct Allocator;
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_on() { allocate(layout.size(), layout.align()) as *mut u8 } else { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if !is_on() || !free(p as usize) {
            System.dealloc(p, layout);
        }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_on() {
            return System.alloc_zeroed(layout);
        }
        let p = self.alloc(layout);
        // Whole units are new pages.
        if !p.is_null() && layout.size() <= LARGEST {
            p.write_bytes(0, layout.size());
        }
        p
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !is_on() {
            return System.realloc(p, layout, new_size);
        }
        if size(p as usize).is_some_and(|room| layout.align() <= 16 && new_size <= room && new_size >= room / 2) {
            return p;
        }
        let new = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
        if !new.is_null() {
            new.copy_from_nonoverlapping(p, layout.size().min(new_size));
            self.dealloc(p, layout);
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        for size in 1..=LARGEST {
            let class = class_of(size);
            assert!(class < CLASSES && size_of_class(class) >= size, "{size}");
            assert!(class == 0 || size_of_class(class - 1) < size, "{size}");
        }
    }
    #[test]
    fn blocks() {
        crate::gate::start();
        let blocks: Vec<usize> = (0..4000).map(|i| allocate(i * 41 % 9000 + 1, 16)).collect();
        for (i, at) in blocks.iter().enumerate() {
            assert!(*at != 0 && *at < END && at % 16 == 0);
            unsafe { (*at as *mut u8).write_bytes(i as u8, i * 41 % 9000 + 1) };
        }
        for (i, at) in blocks.iter().enumerate() {
            let len = i * 41 % 9000 + 1;
            assert!(unsafe { std::slice::from_raw_parts(*at as *const u8, len) }.iter().all(|b| *b == i as u8));
            assert!(size(*at).unwrap() >= len && free(*at));
        }
        for align in [32, 256, 4096, 0x1_0000] {
            assert_eq!(allocate(100, align) % align, 0);
        }
        let large = allocate(3 << 20, 16);
        assert_eq!((size(large), in_use(large)), (Some(3 << 20), Some(true)));
        assert!(free(large) && in_use(large) == Some(false) && !free(large));
        let there = take(Place::First, 5 * UNIT, 3).unwrap();
        assert!(there >= 0x100_0000 && take(Place::At(there), UNIT, 3).is_none());
        assert!(give_back(there + UNIT, 4 * UNIT) && take(Place::At(there + UNIT), UNIT, 3).is_some());
    }
}
