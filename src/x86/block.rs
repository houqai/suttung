//! The thread environment block that programs of 32 bits find through FS. That for 64 bits, see `thread`, is there
//! too, for our own functions.
use crate::exceptions::context::{RAX, RDX};
use crate::thread;
use narrow::gate;
use std::cell::{Cell, RefCell};

const WORDS: usize = 0x1000 / 4;
#[repr(align(0x1000))]
struct Memory([u32; WORDS], [u32; WORDS]);

/// The list of handlers for exceptions.
const HANDLERS: usize = 0x00;
const STACK_TOP: usize = 0x04;
const STACK_END: usize = 0x08;
const SELF: usize = 0x18;
const PROCESS_ID: usize = 0x20;
const THREAD_ID: usize = 0x24;
const TLS: usize = 0x2c;
const PEB: usize = 0x30;
/// Values of `TlsAlloc`: the first 64, and the address of the others.
const SLOTS: usize = 0xe10;
const MORE_SLOTS: usize = 0xf94;

/// The end of the list of handlers.
pub const NO_HANDLER: u32 = u32::MAX;

struct Block {
    /// Goes first, because FS must not lead to memory that is gone.
    _thread: gate::Thread,
    _memory: Box<Memory>,
}
thread_local! {
    static BLOCK: RefCell<Option<Block>> = const { RefCell::new(None) };
    static AT: Cell<usize> = const { Cell::new(0) };
}

/// Prepares the current thread for code of 32 bits. Returns the address of the block.
pub fn attach(id: u32, stack: (usize, usize), tls: usize, peb: usize) -> usize {
    let mut memory = Box::new(Memory([0; WORDS], [0; WORDS]));
    let at = memory.0.as_ptr() as usize;
    for (field, value) in [
        (HANDLERS, NO_HANDLER as usize), (STACK_TOP, stack.1), (STACK_END, stack.0), (SELF, at),
        (PROCESS_ID, std::process::id() as usize), (THREAD_ID, id as usize), (TLS, tls), (PEB, peb),
        (MORE_SLOTS, memory.1.as_ptr() as usize),
    ] {
        memory.0[field / 4] = value as u32;
    }
    let thread = gate::Thread::new(at);
    thread.enter();
    BLOCK.set(Some(Block { _thread: thread, _memory: memory }));
    AT.set(at);
    at
}
pub fn detach() {
    AT.set(0);
    drop(BLOCK.take());
}

/// The place of a value of `TlsAlloc`, from the address of a block.
pub fn slot(block: usize, index: usize) -> *const std::sync::atomic::AtomicU32 {
    let offset = if index < 64 { SLOTS + index * 4 } else { 0x1000 + (index - 64) * 4 };
    (block + offset) as *const _
}
pub fn current() -> usize {
    AT.get()
}
pub fn handlers() -> u32 {
    unsafe { *((current() + HANDLERS) as *const u32) }
}
pub fn set_handlers(first: u32) {
    unsafe { *((current() + HANDLERS) as *mut u32) = first };
}

/// Runs before one of our functions returns to the program, if some thread has to stop there.
/// `frame` is that of `from_program` in the gate, and has the result of the function.
pub extern "sysv64" fn on_return(frame: *const u64) {
    const RESULT: usize = 6;
    if let Some(mut new) = thread::stop_if_suspended() {
        // Nobody knew the result before. If the program has not chosen another one, its code still wants to see it.
        let result = unsafe { *frame.add(RESULT) };
        for (register, value) in [(RAX, result as u32), (RDX, (result >> 32) as u32)] {
            if new.regs[register] == 0 {
                new.regs[register] = value.into();
            }
        }
        unsafe { thread::continue_with(&new) };
    }
}
