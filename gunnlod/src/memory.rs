//! Memory that both the processor and the graphics card use, and the order of their work.
use crate::metal::{Id, Obj, Pool};
use crate::HOST;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

/// Every command buffer of the context has a serial number, starting from 1.
pub struct Gpu {
    pub device: Id,
    pub queue: Obj,
    /// An MTLSharedEvent that has the number of the last finished command buffer.
    pub event: Obj,
    /// The number that the event had when somebody looked last.
    seen: AtomicU64,
    /// The number of the command buffer that is being filled.
    pub open: AtomicU64,
    sender: OnceLock<Mutex<Sender<Obj>>>,
    spare: Mutex<Spare>,
    ring: Mutex<Ring>,
    slots: Mutex<Slots>,
    /// Devices that share resources with this one, and which of their command buffers this one has waited for.
    pub partners: Mutex<Vec<(Arc<Gpu>, u64)>>,
    pub has_partners: AtomicBool,
}
/// A chunk and how much of it is used.
type Ring = Option<(Arc<Chunk>, usize)>;
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

struct Buffer {
    buffer: Obj,
    contents: usize,
    size: usize,
    /// What Metal actually allocated for this buffer.
    allocated: usize,
}
#[derive(Default)]
struct Spare {
    /// Finished and in-flight buffers grouped by bucket size, oldest serial first.
    by_size: HashMap<usize, VecDeque<(u64, Buffer)>>,
    bytes: usize,
}
impl Spare {
    const MOST: usize = 64 << 20;

    fn has_bucket(&self, size: usize) -> bool {
        self.by_size.contains_key(&size)
    }
    fn take(&mut self, size: usize, finished: u64) -> Option<Buffer> {
        let list = self.by_size.get_mut(&size)?;
        if list.front().is_some_and(|(serial, _)| *serial <= finished) {
            let (_, buffer) = list.pop_front().unwrap();
            self.bytes -= buffer.allocated;
            if list.is_empty() {
                self.by_size.remove(&size);
            }
            return Some(buffer);
        }
        None
    }
    /// Stores a buffer for reuse and returns any evicted ones to drop outside the lock.
    fn put(&mut self, serial: u64, buffer: Buffer) -> Vec<Buffer> {
        let mut evicted = Vec::new();
        if buffer.allocated > Self::MOST / 2 {
            evicted.push(buffer);
            return evicted;
        }
        self.bytes += buffer.allocated;
        self.by_size.entry(buffer.size).or_default().push_back((serial, buffer));
        while self.bytes > Self::MOST {
            let Some(size) = self.by_size.iter()
                .filter_map(|(&size, list)| list.front().map(|(s, _)| (*s, size)))
                .min_by_key(|(s, _)| *s)
                .map(|(_, size)| size)
            else {
                break;
            };
            let list = self.by_size.get_mut(&size).unwrap();
            if let Some((_, old)) = list.pop_front() {
                self.bytes -= old.allocated;
                evicted.push(old);
            }
            if list.is_empty() {
                self.by_size.remove(&size);
            }
        }
        evicted
    }
}
/// A Metal buffer that many small buffers of the same size share. Metal gives at least 16 KB to a buffer of 4 KB
/// and more, and programs have thousands of those.
struct Slab {
    buffer: Buffer,
    /// How many of its slots are in use.
    used: AtomicUsize,
}
impl Slab {
    const SIZE: usize = 256 << 10;
}
/// A place in a slab.
struct Slot {
    slab: Arc<Slab>,
    offset: usize,
}
/// The free slots of each size, and the command buffers that may still read them, oldest first.
#[derive(Default)]
struct Slots(HashMap<usize, VecDeque<(u64, Slot)>>);
impl Slots {
    fn take(&mut self, size: usize, finished: u64) -> Option<Slot> {
        let list = self.0.get_mut(&size)?;
        if list.front()?.0 > finished {
            return None;
        }
        let (_, slot) = list.pop_front()?;
        slot.slab.used.fetch_add(1, SeqCst);
        Some(slot)
    }
    fn add(&mut self, size: usize, slab: &Arc<Slab>) {
        let list = self.0.entry(size).or_default();
        for i in (0..Slab::SIZE / size).rev() {
            list.push_front((0, Slot { slab: slab.clone(), offset: i * size }));
        }
    }
    /// Returns the slots of a slab that nobody needs any more, to drop outside the lock. Some free ones stay, since
    /// programs that replace a buffer in each frame would otherwise make new slabs all the time.
    fn put(&mut self, serial: u64, size: usize, slot: Slot) -> Vec<(u64, Slot)> {
        let slab = slot.slab.clone();
        let is_empty = slab.used.fetch_sub(1, SeqCst) == 1;
        let list = self.0.entry(size).or_default();
        list.push_back((serial, slot));
        if !is_empty || list.len() < 2 * (Slab::SIZE / size) {
            return Vec::new();
        }
        let (old, rest) = list.drain(..).partition(|(_, slot)| Arc::ptr_eq(&slot.slab, &slab));
        *list = rest;
        Vec::from(old)
    }
}
/// What a chunk is a part of.
enum Source {
    Whole(Buffer),
    /// The size of the slot too.
    Slot(Slot, usize),
}
struct Chunk {
    /// None only while it is dropped.
    source: Option<Source>,
    gpu: Arc<Gpu>,
    /// Others use the memory too, so it must not serve for something else later.
    is_global: bool,
}
impl Chunk {
    fn buffer(&self) -> &Buffer {
        match self.source.as_ref().unwrap() {
            Source::Whole(buffer) => buffer,
            Source::Slot(slot, _) => &slot.slab.buffer,
        }
    }
}
impl Drop for Chunk {
    fn drop(&mut self) {
        if self.is_global {
            return;
        }
        // Commands that are not finished yet may still read it.
        let serial = self.gpu.open.load(SeqCst);
        match self.source.take().unwrap() {
            Source::Whole(buffer) => {
                let evicted = self.gpu.spare.lock().unwrap().put(serial, buffer);
                drop(evicted);
            }
            Source::Slot(slot, size) => {
                let old = self.gpu.slots.lock().unwrap().put(serial, size, slot);
                // The next slab, maybe for another size, can use the same buffer. Making one takes long.
                if let Some(slab) = old.into_iter().filter_map(|(_, slot)| Arc::into_inner(slot.slab)).last() {
                    let evicted = self.gpu.spare.lock().unwrap().put(serial, slab.buffer);
                    drop(evicted);
                }
            }
        }
    }
}

/// A part of a Metal buffer.
#[derive(Clone)]
pub struct Memory {
    chunk: Arc<Chunk>,
    pub offset: usize,
}
impl Memory {
    pub fn buffer(&self) -> Id {
        self.chunk.buffer().buffer.0
    }
    pub fn contents(&self) -> *mut u8 {
        (self.chunk.buffer().contents + self.offset) as *mut u8
    }
    /// The part that starts some bytes later.
    pub fn at(&self, offset: usize) -> Memory {
        Memory { chunk: self.chunk.clone(), offset: self.offset + offset }
    }
    /// Different memory has different numbers, as long as both exist.
    pub fn id(&self) -> usize {
        self.contents() as usize
    }
}

/// A buffer whose contents have an address that fits into 32 bits, for programs that cannot use others.
fn new_low_buffer(device: Id, size: usize) -> Id {
    use narrow::low::{give_back, take, Place};
    const SHARED: usize = 0;
    const PAGE: usize = 0x4000; // of the processor, not of Rosetta
    const READ_AND_WRITE: i32 = 3;
    /// What a block of Objective-C looks like that needs nothing but its parameters.
    #[repr(C)]
    struct Block {
        class: *const c_void,
        flags: i32,
        reserved: i32,
        function: unsafe extern "C" fn(*const Block, usize, usize),
        about: *const [usize; 2],
    }
    extern "C" {
        static _NSConcreteGlobalBlock: c_void;
    }
    unsafe extern "C" fn free(_block: *const Block, at: usize, len: usize) {
        give_back(at, len);
    }
    static ABOUT: [usize; 2] = [0, size_of::<Block>()];
    const IS_GLOBAL: i32 = 1 << 28;
    static BLOCK: OnceLock<usize> = OnceLock::new();
    let block = *BLOCK.get_or_init(|| {
        let class = std::ptr::addr_of!(_NSConcreteGlobalBlock);
        let block = Block { class, flags: IS_GLOBAL, reserved: 0, function: free, about: &ABOUT };
        Box::leak(Box::new(block)) as *const Block as usize
    });

    let len = size.next_multiple_of(PAGE);
    let Some(at) = take(Place::Last(PAGE), len, READ_AND_WRITE) else {
        crate::once("there is no room below 2 GB for memory of the graphics card".into());
        return std::ptr::null_mut();
    };
    let buffer = msg!(device, "newBufferWithBytesNoCopy:length:options:deallocator:",
        at => usize, len => usize, SHARED => usize, block => usize; Id);
    if buffer.is_null() {
        give_back(at, len);
    }
    buffer
}

const CHUNK: usize = 1 << 20;
/// Offsets of constants have to be a multiple of this.
const ALIGNMENT: usize = 256;

/// Rounds a buffer size up to a small set of reusable sizes, keeping waste low.
fn bucket(size: usize) -> usize {
    let size = size.max(ALIGNMENT);
    if size <= 32 << 10 {
        size.next_power_of_two()
    } else if size <= 64 << 10 {
        size.next_multiple_of(16 << 10) // Metal has no finer steps
    } else {
        let step = (size.next_power_of_two() >> 4).max(4096);
        size.next_multiple_of(step)
    }
}
/// The size of the slot for a small buffer, or None if it does not belong into a slab.
fn slot_size(size: usize, is_narrow: bool) -> Option<usize> {
    const MOST: usize = 16 << 10;
    // Metal itself puts the smallest buffers together, but not those with memory of ours below 2 GB.
    let least = if is_narrow { 0 } else { 2048 };
    let size = size.max(1);
    let step = (size.next_power_of_two() / 8).max(ALIGNMENT);
    (size > least && size <= MOST).then(|| size.next_multiple_of(step))
}

impl Gpu {
    pub fn new(device: Id) -> Option<Arc<Gpu>> {
        let _pool = Pool::new();
        Some(Arc::new(Gpu {
            device,
            queue: Obj::owned(msg!(device, "newCommandQueue"; Id))?,
            event: Obj::owned(msg!(device, "newSharedEvent"; Id))?,
            seen: AtomicU64::new(0),
            open: AtomicU64::new(1),
            sender: OnceLock::new(),
            spare: Mutex::new(Spare::default()),
            ring: Mutex::new(None),
            slots: Mutex::default(),
            partners: Mutex::new(Vec::new()),
            has_partners: AtomicBool::new(false),
        }))
    }
    /// From now on, both devices wait for what the other one has sent off.
    pub fn share(one: &Arc<Gpu>, other: &Arc<Gpu>) {
        for (gpu, partner) in [(one, other), (other, one)] {
            let mut partners = gpu.partners.lock().unwrap();
            if !partners.iter().any(|(p, _)| Arc::ptr_eq(p, partner)) {
                partners.push((partner.clone(), 0));
            }
            gpu.has_partners.store(true, SeqCst);
        }
    }
    /// Sends off a command buffer. macOS needs a millisecond and more for that if the program uses
    /// a lot of memory, so it happens on a thread of its own, in the order of the calls.
    pub fn send(&self, commands: Option<Obj>) {
        let sender = self.sender.get_or_init(|| {
            let (sender, receiver) = channel::<Obj>();
            std::thread::spawn(move || {
                crate::work::be_fast();
                for commands in receiver {
                    let _pool = Pool::new();
                    msg!(commands.0, "commit"; ());
                }
            });
            Mutex::new(sender)
        });
        if let Some(commands) = commands {
            let _ = sender.lock().unwrap().send(commands);
        }
    }
    pub fn finished(&self) -> u64 {
        let now = msg!(self.event.0, "signaledValue"; u64);
        self.seen.fetch_max(now, SeqCst);
        now
    }
    /// Asks Metal only if the answer is not known yet.
    pub fn is_finished(&self, serial: u64) -> bool {
        serial <= self.seen.load(SeqCst) || (serial < self.open.load(SeqCst) && serial <= self.finished())
    }
    /// Waits for a command buffer, which must have been sent off.
    pub fn wait(&self, serial: u64) {
        if self.is_finished(serial) {
            return;
        }
        let start = std::time::Instant::now();
        crate::timed("waiting for the graphics card", || (HOST.get().unwrap().blocking)(&mut || {
            while !msg!(self.event.0, "waitUntilSignaledValue:timeoutMS:", serial => u64, 1000 => u64; bool) {}
        }));
        crate::hud::count_wait(start.elapsed());
    }

    fn buffer(&self, size: usize) -> Option<Buffer> {
        let seen = self.seen.load(SeqCst);
        {
            let mut spare = self.spare.lock().unwrap();
            if let Some(buffer) = spare.take(size, seen) {
                return Some(buffer);
            }
            if spare.has_bucket(size) {
                drop(spare);
                let finished = self.finished();
                if let Some(buffer) = self.spare.lock().unwrap().take(size, finished) {
                    return Some(buffer);
                }
            }
        }
        const SHARED: usize = 0;
        let new = || {
            if narrow::is_on() {
                return new_low_buffer(self.device, size);
            }
            msg!(self.device, "newBufferWithLength:options:", size => usize, SHARED => usize; Id)
        };
        let buffer = Obj::owned(crate::timed("new memory", new))?;
        let contents = msg!(buffer.0, "contents"; usize);
        let allocated = msg!(buffer.0, "allocatedSize"; usize).max(size);
        crate::usage::note(buffer.0, size, || format!("buffers up to {} KB", size.next_power_of_two() >> 10));
        Some(Buffer { buffer, contents, size, allocated })
    }
    /// Memory for a buffer that stays alive beyond the current command.
    pub fn allocate(self: &Arc<Gpu>, size: usize) -> Option<Memory> {
        let Some(size) = slot_size(size, narrow::is_on()) else { return self.allocate_alone(size) };
        let slot = self.slot(size)?;
        let offset = slot.offset;
        Some(self.memory(Source::Slot(slot, size), false, offset))
    }
    /// The same with a Metal buffer of its own. Buffers that shaders write to need it: Metal makes passes wait for each
    /// other by whole buffers, so passes that have nothing in common would otherwise run one after the other.
    pub fn allocate_alone(self: &Arc<Gpu>, size: usize) -> Option<Memory> {
        Some(self.memory(Source::Whole(self.buffer(bucket(size))?), false, 0))
    }
    fn memory(self: &Arc<Gpu>, source: Source, is_global: bool, offset: usize) -> Memory {
        Memory { chunk: Arc::new(Chunk { source: Some(source), gpu: self.clone(), is_global }), offset }
    }
    fn slot(&self, size: usize) -> Option<Slot> {
        let mut slots = self.slots.lock().unwrap();
        if let Some(slot) = slots.take(size, self.seen.load(SeqCst)).or_else(|| slots.take(size, self.finished())) {
            return Some(slot);
        }
        let slab = Arc::new(Slab { buffer: self.buffer(Slab::SIZE)?, used: AtomicUsize::new(0) });
        slots.add(size, &slab);
        slots.take(size, 0)
    }
    /// The memory of a buffer that other processes use too.
    pub fn around(self: &Arc<Gpu>, buffer: Obj, contents: usize, size: usize) -> Memory {
        self.memory(Source::Whole(Buffer { buffer, contents, size, allocated: size }), true, 0)
    }
    /// Memory for a temporary staging copy that is dropped as soon as the command is recorded.
    /// Keeping a slice across frames would pin the whole chunk in memory.
    pub fn allocate_short(self: &Arc<Gpu>, size: usize) -> Option<Memory> {
        if size > CHUNK / 4 {
            return self.allocate(size);
        }
        // The next part of a chunk, which lives as long as any of its parts.
        let size = size.max(1).next_multiple_of(ALIGNMENT);
        let mut ring = self.ring.lock().unwrap();
        if ring.as_ref().is_none_or(|(_, used)| used + size > CHUNK) {
            let chunk = Chunk { source: Some(Source::Whole(self.buffer(CHUNK)?)), gpu: self.clone(), is_global: false };
            *ring = Some((Arc::new(chunk), 0));
        }
        let (chunk, used) = ring.as_mut().unwrap();
        let memory = Memory { chunk: chunk.clone(), offset: *used };
        *used += size;
        Some(memory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_sizes() {
        assert_eq!(bucket(0), 256);
        assert_eq!(bucket(4), 256);
        assert_eq!(bucket(256), 256);
        assert_eq!(bucket(257), 512);
        assert_eq!(bucket(65536), 65536);
        assert_eq!(bucket(65537), 65536 + 8192);
        assert_eq!(bucket(CHUNK), CHUNK);
        assert_eq!(bucket(40 << 10), 48 << 10);
        assert_eq!([2048, 2049, 4096, 4097, 16384, 16385].map(|n| slot_size(n, false)),
            [None, Some(2560), Some(4096), Some(5120), Some(16384), None]);
        assert_eq!(slot_size(0, true), Some(256));
    }

    #[test]
    fn small_buffers_share_slabs() {
        let _pool = Pool::new();
        let Some(device) = crate::metal::device() else { return };
        let gpu = Gpu::new(device).unwrap();
        const SIZE: usize = 5000;
        let in_slab = Slab::SIZE / slot_size(SIZE, false).unwrap();

        let mut all: Vec<Memory> = (0..in_slab * 4).map(|_| gpu.allocate(SIZE).unwrap()).collect();
        let buffers: std::collections::HashSet<_> = all.iter().map(|m| m.buffer() as usize).collect();
        assert_eq!(buffers.len(), 4);
        for (i, memory) in all.iter().enumerate() {
            unsafe { memory.contents().write_bytes(i as u8, SIZE) };
        }
        let is_whole = |(i, m): (usize, &Memory)| unsafe { std::slice::from_raw_parts(m.contents(), SIZE) }.iter().all(|b| *b == i as u8);
        assert!(all.iter().enumerate().all(is_whole));
        assert!(gpu.allocate_alone(SIZE).unwrap().offset == 0);

        // A slot serves again only after the commands that may read it.
        let id = all.pop().unwrap().id();
        let other = gpu.allocate(SIZE).unwrap();
        assert!(other.id() != id);
        gpu.open.store(2, SeqCst);
        msg!(gpu.event.0, "setSignaledValue:", 1u64 => u64; ());
        let mut more: Vec<Memory> = (0..in_slab).map(|_| gpu.allocate(SIZE).unwrap()).collect();
        assert!(more.iter().any(|m| m.id() == id));

        // Slabs that are empty go, except for a few.
        all.clear();
        more.clear();
        drop(other);
        let free = gpu.slots.lock().unwrap().0.values().map(VecDeque::len).sum::<usize>();
        assert!((1..=in_slab * 2).contains(&free), "{free}");
    }

    #[test]
    fn allocate_recycles_and_caps_spare() {
        let _pool = Pool::new();
        let Some(device) = crate::metal::device() else { return };
        let gpu = Gpu::new(device).unwrap();

        // A dropped buffer is reused once its serial finishes.
        let first = gpu.allocate(1024).unwrap();
        let first_id = first.buffer();
        drop(first);
        assert!(gpu.allocate(1024).unwrap().buffer() != first_id);
        gpu.open.store(2, SeqCst);
        msg!(gpu.event.0, "setSignaledValue:", 1u64 => u64; ());
        let reused = gpu.allocate(1024).unwrap();
        assert_eq!(reused.buffer(), first_id);
        drop(reused);

        // Spare memory stays within its cap even when many large buffers are released.
        for i in 0..80 {
            let size = (1 << 20) + (i % 7) * (128 << 10);
            let memory = gpu.allocate(size).unwrap();
            drop(memory);
            gpu.open.fetch_add(1, SeqCst);
        }
        assert!(gpu.spare.lock().unwrap().bytes <= Spare::MOST);
    }
}
