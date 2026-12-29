//! Memory that both the processor and the graphics card use, and the order of their work.
use crate::metal::{Id, Obj, Pool};
use crate::HOST;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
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
    spare: Mutex<Vec<(u64, Buffer)>>,
    ring: Mutex<Option<(Arc<Chunk>, usize)>>,
}
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

struct Buffer {
    buffer: Obj,
    contents: usize,
    size: usize,
}
struct Chunk {
    buffer: Option<Buffer>,
    gpu: Arc<Gpu>,
}
impl Drop for Chunk {
    fn drop(&mut self) {
        let buffer = self.buffer.take().unwrap();
        // Commands that are not finished yet may still read it.
        let mut spare = self.gpu.spare.lock().unwrap();
        const MOST: usize = 256 << 20;
        if spare.iter().map(|(_, b)| b.size).sum::<usize>() + buffer.size < MOST {
            spare.push((self.gpu.open.load(SeqCst), buffer));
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
        self.chunk.buffer.as_ref().unwrap().buffer.0
    }
    pub fn contents(&self) -> *mut u8 {
        (self.chunk.buffer.as_ref().unwrap().contents + self.offset) as *mut u8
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

const CHUNK: usize = 4 << 20;
/// Offsets of constants have to be a multiple of this.
const ALIGNMENT: usize = 256;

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
            spare: Mutex::new(Vec::new()),
            ring: Mutex::new(None),
        }))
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
        let finished = self.finished();
        let mut spare = self.spare.lock().unwrap();
        let fits = |(serial, b): &(u64, Buffer)| *serial <= finished && b.size >= size && b.size <= size * 2;
        if let Some(i) = spare.iter().position(fits) {
            return Some(spare.swap_remove(i).1);
        }
        drop(spare);
        const SHARED: usize = 0;
        let new = || msg!(self.device, "newBufferWithLength:options:", size => usize, SHARED => usize; Id);
        let buffer = Obj::owned(crate::timed("new memory", new))?;
        let contents = msg!(buffer.0, "contents"; usize);
        Some(Buffer { buffer, contents, size })
    }
    /// Memory for something that stays for long.
    pub fn allocate(self: &Arc<Gpu>, size: usize) -> Option<Memory> {
        let size = size.max(1).next_multiple_of(ALIGNMENT);
        Some(Memory { chunk: Arc::new(Chunk { buffer: Some(self.buffer(size)?), gpu: self.clone() }), offset: 0 })
    }
    /// Memory for something that is replaced soon.
    pub fn allocate_short(self: &Arc<Gpu>, size: usize) -> Option<Memory> {
        let size = size.max(1).next_multiple_of(ALIGNMENT);
        if size > CHUNK / 8 {
            return self.allocate(size);
        }
        let mut ring = self.ring.lock().unwrap();
        if ring.as_ref().is_none_or(|(_, used)| used + size > CHUNK) {
            let chunk = Arc::new(Chunk { buffer: Some(self.buffer(CHUNK)?), gpu: self.clone() });
            *ring = Some((chunk, 0));
        }
        let (chunk, used) = ring.as_mut().unwrap();
        let memory = Memory { chunk: chunk.clone(), offset: *used };
        *used += size;
        Some(memory)
    }
}
