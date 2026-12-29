//! Fibers: stacks that a program switches between by itself, inside one thread.
//!
//! A fiber that does not run is the stack pointer of a call to `switch`, which has put the
//! registers that functions must keep on that stack. Our own functions may be on it too, so none
//! of them holds a lock while it switches.
use super::{exit, fls, program, stack_bounds, teb, Start, STACK};
use crate::kernel32::{fail, Bool, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY};
use crate::modules::api;
use crate::sys;
use std::arch::naked_asm;
use std::ffi::c_void;

api! {
    ConvertThreadToFiber ConvertThreadToFiberEx ConvertFiberToThread CreateFiber CreateFiberEx SwitchToFiber DeleteFiber
    IsThreadAFiber
}

const ERROR_ALREADY_FIBER: u32 = 1280;
const ERROR_ALREADY_THREAD: u32 = 1281;
/// Where the address of the fiber is in the TEB. GetCurrentFiber and GetFiberData are no functions,
/// they read gs:0x20 directly. That does not work here: macOS has the priority of the thread there.
const TEB_FIBER: usize = 0x20;
const TEB_STACK_TOP: usize = 0x08;
const TEB_STACK_END: usize = 0x10;

/// Programs only know the first field.
#[repr(C)]
struct Fiber {
    argument: usize,
    /// The stack pointer while it does not run.
    at: usize,
    bounds: (usize, usize),
    /// The memory for the stack, unless it is that of a thread.
    memory: Option<(usize, usize)>,
    locals: Vec<(u32, usize)>,
}

unsafe fn slot(offset: usize) -> *mut usize {
    (teb() + offset) as *mut usize
}
unsafe fn current() -> *mut Fiber {
    if teb() == 0 { std::ptr::null_mut() } else { *slot(TEB_FIBER) as *mut Fiber }
}

unsafe extern "win64" fn ConvertThreadToFiberEx(argument: usize, _flags: u32) -> *mut Fiber {
    if !current().is_null() {
        return fail(ERROR_ALREADY_FIBER, std::ptr::null_mut());
    }
    let fiber = Fiber { argument, at: 0, bounds: stack_bounds(), memory: None, locals: Vec::new() };
    let fiber = Box::into_raw(Box::new(fiber));
    *slot(TEB_FIBER) = fiber as usize;
    fiber
}
unsafe extern "win64" fn ConvertThreadToFiber(argument: usize) -> *mut Fiber {
    ConvertThreadToFiberEx(argument, 0)
}
/// The thread goes on where it is. The memory of a stack that it still uses stays.
unsafe extern "win64" fn ConvertFiberToThread() -> Bool {
    let fiber = current();
    if fiber.is_null() {
        return fail(ERROR_ALREADY_THREAD, 0);
    }
    *slot(TEB_FIBER) = 0;
    drop(Box::from_raw(fiber));
    1
}
unsafe extern "win64" fn IsThreadAFiber() -> Bool {
    !current().is_null() as Bool
}

unsafe extern "win64" fn CreateFiberEx(
    _commit: usize, reserve: usize, _flags: u32, start: Option<Start>, argument: usize,
) -> *mut Fiber {
    // Our own functions need room too, as in `spawn`.
    const MIN_STACK: usize = 512 * 1024;
    const PAGE: usize = 0x1000;
    let Some(start) = start else { return fail(ERROR_INVALID_PARAMETER, std::ptr::null_mut()) };
    let size = if reserve == 0 { program().stack_size } else { reserve };
    let size = (size.max(MIN_STACK) + 0xffff) & !0xffff;
    let Some(low) = sys::map_anon(0, size, sys::PROT_READ | sys::PROT_WRITE) else {
        return fail(ERROR_NOT_ENOUGH_MEMORY, std::ptr::null_mut());
    };
    // Too deep calls end with an exception, and not in memory of others.
    sys::mprotect(low as *mut c_void, PAGE, sys::PROT_NONE);
    let top = low + size;

    // What `switch` takes from the stack, with the arguments of `begin` in two of the registers.
    let at = top - 0x40 - SAVED;
    let words = at as *mut usize;
    *words = 0x1f80 | 0x027f << 32; // the usual state of floating-point numbers
    *words.add((XMM_ROOM + 8 * 7) / 8) = start as usize; // rbx
    *words.add((XMM_ROOM + 8 * 6) / 8) = 0; // rbp
    *words.add((SAVED - 8) / 8) = begin as *const () as usize;
    let fiber = Fiber { argument, at, bounds: (low, top), memory: Some((low, size)), locals: Vec::new() };
    let fiber = Box::into_raw(Box::new(fiber));
    *words.add((XMM_ROOM + 8 * 5) / 8) = fiber as usize; // rdi
    fiber
}
unsafe extern "win64" fn CreateFiber(size: usize, start: Option<Start>, argument: usize) -> *mut Fiber {
    CreateFiberEx(0, size, 0, start, argument)
}

unsafe extern "win64" fn SwitchToFiber(to: *mut Fiber) {
    let from = current();
    // Without a fiber of its own, the thread could never go on here.
    if from.is_null() || to.is_null() || from == to {
        return;
    }
    (*from).locals = fls::swap(std::mem::take(&mut (*to).locals));
    STACK.set((*to).bounds);
    let (low, top) = (*to).bounds;
    *slot(TEB_STACK_TOP) = top;
    *slot(TEB_STACK_END) = low;
    *slot(TEB_FIBER) = to as usize;
    switch(&mut (*from).at, (*to).at);
}
unsafe extern "win64" fn DeleteFiber(fiber: *mut Fiber) {
    if fiber.is_null() {
        return;
    }
    if fiber == current() {
        exit(1);
    }
    let fiber = Box::from_raw(fiber);
    // The callbacks see the values as if the fiber were running.
    let own = fls::swap(fiber.locals.clone());
    fls::finish();
    fls::swap(own);
    if let Some((low, size)) = fiber.memory {
        sys::munmap(low as *mut c_void, size);
    }
}

const XMM_ROOM: usize = 0xb8;
/// All that `switch` puts on the stack: this room, eight registers, and the return address.
const SAVED: usize = XMM_ROOM + 8 * 8 + 8;

/// Stores the stack pointer in `from`, and goes on with the other one.
#[unsafe(naked)]
unsafe extern "win64" fn switch(_from: *mut usize, _to: usize) {
    naked_asm!(
        "push rbx", "push rbp", "push rdi", "push rsi", "push r12", "push r13", "push r14", "push r15",
        "sub rsp, 0xb8",
        "stmxcsr [rsp]", "fnstcw [rsp + 4]",
        "movups [rsp + 0x10], xmm6", "movups [rsp + 0x20], xmm7", "movups [rsp + 0x30], xmm8",
        "movups [rsp + 0x40], xmm9", "movups [rsp + 0x50], xmm10", "movups [rsp + 0x60], xmm11",
        "movups [rsp + 0x70], xmm12", "movups [rsp + 0x80], xmm13", "movups [rsp + 0x90], xmm14",
        "movups [rsp + 0xa0], xmm15",
        "mov [rcx], rsp",
        "mov rsp, rdx",
        "ldmxcsr [rsp]", "fldcw [rsp + 4]",
        "movups xmm6, [rsp + 0x10]", "movups xmm7, [rsp + 0x20]", "movups xmm8, [rsp + 0x30]",
        "movups xmm9, [rsp + 0x40]", "movups xmm10, [rsp + 0x50]", "movups xmm11, [rsp + 0x60]",
        "movups xmm12, [rsp + 0x70]", "movups xmm13, [rsp + 0x80]", "movups xmm14, [rsp + 0x90]",
        "movups xmm15, [rsp + 0xa0]",
        "add rsp, 0xb8",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rsi", "pop rdi", "pop rbp", "pop rbx",
        "ret",
    )
}
/// The first function on a new stack. `switch` returns to it, so it has no return address.
#[unsafe(naked)]
unsafe extern "win64" fn begin() {
    naked_asm!("and rsp, -16", "sub rsp, 32", "mov rcx, rbx", "mov rdx, rdi", "call {run}", "ud2", run = sym run)
}
/// When the function of a fiber returns, its thread ends.
unsafe extern "win64" fn run(start: Start, fiber: *const Fiber) -> ! {
    start((*fiber).argument);
    exit(0)
}
