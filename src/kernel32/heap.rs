//! Heaps with pages of their own. All others are the one of macOS.
//!
//! Some have blocks that may contain code, from `HeapCreate` with HEAP_CREATE_ENABLE_EXECUTE. Mono puts methods there
//! that a program makes while it runs. The memory of macOS never contains code.
//!
//! Others are for XAudio2. It keeps addresses in 43 bits, as all of them were below 8 TB in Windows before 8.1. Blocks of
//! macOS are far above that, while `VirtualAlloc` starts at low addresses.
use super::{Handle, VirtualAlloc, VirtualFree};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

thread_local! {
    static WANTS_LOW: Cell<bool> = const { Cell::new(false) };
}
/// The heaps that this thread creates in `f` only have low addresses.
pub fn with_low_heaps<T>(f: impl FnOnce() -> T) -> T {
    let before = WANTS_LOW.replace(true);
    let result = f();
    WANTS_LOW.set(before);
    result
}
pub fn wants_low() -> bool {
    WANTS_LOW.get()
}

/// Handles of these heaps start here, so that others are told apart without a lock.
const FIRST: Handle = 0x4ea9_0000_0000;
const CHUNK: usize = 1 << 20;

static HEAPS: Mutex<BTreeMap<Handle, Heap>> = Mutex::new(BTreeMap::new());

pub fn has_own_pages(heap: Handle) -> bool {
    heap >= FIRST
}
pub fn create(is_executable: bool) -> Handle {
    let mut heaps = heaps();
    let handle = heaps.last_key_value().map_or(FIRST, |(last, _)| last + 8);
    heaps.insert(handle, Heap { is_executable, ..Heap::default() });
    handle
}
pub fn destroy(heap: Handle) -> bool {
    const MEM_RELEASE: u32 = 0x8000;
    let gone = heaps().remove(&heap);
    gone.iter().flat_map(|h| &h.chunks).for_each(|chunk| unsafe {
        VirtualFree(*chunk, 0, MEM_RELEASE);
    });
    gone.is_some()
}
/// The memory is zero if it was never used before. Returns 0 if there is none left.
pub fn allocate(heap: Handle, size: usize) -> usize {
    let mut heaps = heaps();
    let Some(heap) = heaps.get_mut(&heap) else { return 0 };
    if let Some(at) = heap.take(size) {
        return at;
    }
    const MEM_RESERVE_AND_COMMIT: u32 = 0x3000;
    const PAGE_READWRITE: u32 = 4;
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;
    let protection = if heap.is_executable { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE };
    let Some(len) = size.checked_add(CHUNK).map(|n| n & !(CHUNK - 1)) else { return 0 };
    let chunk = unsafe { VirtualAlloc(0, len, MEM_RESERVE_AND_COMMIT, protection) };
    if chunk == 0 {
        return 0;
    }
    heap.chunks.push(chunk);
    heap.give(chunk, len);
    heap.take(size).unwrap_or(0)
}
pub fn free(heap: Handle, at: usize) -> bool {
    heaps().get_mut(&heap).is_some_and(|h| h.release(at))
}
pub fn size(heap: Handle, at: usize) -> Option<usize> {
    heaps().get(&heap)?.used.get(&at).copied()
}
fn heaps() -> MutexGuard<'static, BTreeMap<Handle, Heap>> {
    HEAPS.lock().unwrap()
}

/// Addresses and sizes.
#[derive(Default)]
struct Heap {
    is_executable: bool,
    chunks: Vec<usize>,
    free: BTreeMap<usize, usize>,
    /// With the sizes that were asked for.
    used: BTreeMap<usize, usize>,
}
impl Heap {
    fn rounded(size: usize) -> usize {
        size.max(1).next_multiple_of(16)
    }
    fn take(&mut self, size: usize) -> Option<usize> {
        let len = Heap::rounded(size);
        let (at, room) = self.free.iter().map(|(at, room)| (*at, *room)).find(|(_, room)| *room >= len)?;
        self.free.remove(&at);
        if room > len {
            self.free.insert(at + len, room - len);
        }
        self.used.insert(at, size);
        Some(at)
    }
    fn release(&mut self, at: usize) -> bool {
        let Some(size) = self.used.remove(&at) else { return false };
        self.give(at, Heap::rounded(size));
        true
    }
    /// Joins the free places on both sides. Chunks that touch each other become one place.
    fn give(&mut self, mut at: usize, mut len: usize) {
        if let Some(next) = self.free.remove(&(at + len)) {
            len += next;
        }
        if let Some((before, room)) = self.free.range(..at).next_back().map(|(a, n)| (*a, *n)) {
            if before + room == at {
                self.free.remove(&before);
                (at, len) = (before, room + len);
            }
        }
        self.free.insert(at, len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        let mut heap = Heap::default();
        heap.give(0x1000, 0x100);
        let blocks: Vec<usize> = (0..3).map(|_| heap.take(0x21).unwrap()).collect();
        assert_eq!(blocks, [0x1000, 0x1030, 0x1060]);
        assert_eq!(heap.take(0x80), None);
        assert!(heap.release(0x1000) && heap.release(0x1060) && !heap.release(0x1060));
        assert_eq!(heap.free, BTreeMap::from([(0x1000, 0x30), (0x1060, 0xa0)]));
        assert!(heap.release(0x1030));
        assert_eq!(heap.free, BTreeMap::from([(0x1000, 0x100)]));
    }
}
