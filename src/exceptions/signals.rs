//! Turns processor faults, which macOS reports as signals, into Windows exceptions.
use super::context::{Context, Registers, RCX, RSP};
use super::{dispatch, Record};
use crate::kernel32::is_program_code;
use crate::thread::breakpoints::{self, Trap};
use crate::{loader, sys, syscalls, thread, watch};
use std::cell::RefCell;
use std::ffi::{c_int, c_void};

const SIGILL: c_int = 4;
const SIGTRAP: c_int = 5;
const SIGFPE: c_int = 8;
const SIGBUS: c_int = 10;
const SIGSEGV: c_int = 11;
const SIGSYS: c_int = 12;
/// Sent to a thread by SuspendThread.
pub const SIGUSR1: c_int = 30;

/// The start of the macOS `struct __darwin_mcontext64`.
#[repr(C)]
pub struct MachineContext {
    trap: u16,
    cpu: u16,
    error: u32,
    pub fault_address: u64,
    /// rax, rbx, rcx, rdx, rdi, rsi, rbp, rsp, r8 to r15
    regs: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    segments: [u64; 3],
    reserved: [u32; 2],
    fx: [u8; 512],
}
#[repr(C)]
pub struct UserContext {
    on_stack: c_int,
    mask: u32,
    stack: [usize; 3],
    link: usize,
    size: usize,
    pub machine: *mut MachineContext,
}
/// Position in `MachineContext::regs` for each processor register number.
const ORDER: [usize; 16] = [0, 2, 3, 1, 7, 6, 5, 4, 8, 9, 10, 11, 12, 13, 14, 15];

impl MachineContext {
    pub fn sp(&self) -> u64 {
        self.regs[ORDER[RSP]]
    }
    /// The number of the fault. Breakpoints of the processor leave the one from before.
    pub fn trap(&self) -> u16 {
        self.trap
    }
    pub fn here(&self) -> thread::Here {
        let regs = ORDER.map(|from| self.regs[from]);
        thread::Here { ip: self.rip, flags: self.rflags, regs, is_narrow: self.is_narrow() }
    }
    /// Changes what `thread::pass` can change.
    pub fn go(&mut self, to: &thread::Here) {
        self.rip = to.ip;
        for (value, place) in to.regs.iter().zip(ORDER) {
            self.regs[place] = *value;
        }
    }
    /// An instruction with a breakpoint may run in a copy. The program must see the original place.
    fn leave_copy(&mut self) {
        if let Some(original) = thread::original(self.rip) {
            self.rip = original;
            breakpoints::let_pass(original);
        }
    }
    /// Whether the thread was in code of 32 bits.
    fn is_narrow(&self) -> bool {
        narrow::gate::is_code_of_program(self.segments[0])
    }
    fn to_windows(&self) -> Context {
        let mut context = Context::new();
        for (register, from) in ORDER.into_iter().enumerate() {
            context.regs[register] = self.regs[from];
        }
        context.rip = self.rip;
        context.eflags = self.rflags as u32;
        context.fx = self.fx;
        context.mxcsr = u32::from_le_bytes(self.fx[24..28].try_into().unwrap());
        context
    }
}

thread_local! {
    /// Handlers run on their own stack, since the fault may come from a bad stack pointer.
    static STACK: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}
const STACK_SIZE: usize = 64 * 1024;

/// Must be called on every thread that runs Windows code.
pub fn install_stack() {
    STACK.with_borrow_mut(|stack| {
        stack.resize(STACK_SIZE, 0);
        let new = sys::SignalStack { base: stack.as_mut_ptr() as *mut c_void, size: STACK_SIZE, flags: 0 };
        unsafe { sys::sigaltstack(&new, std::ptr::null_mut()) };
    });
}
/// Must be called before the thread ends, because its stack is freed then.
pub fn remove_stack() {
    const SS_DISABLE: c_int = 4;
    let none = sys::SignalStack { base: std::ptr::null_mut(), size: STACK_SIZE, flags: SS_DISABLE };
    unsafe { sys::sigaltstack(&none, std::ptr::null_mut()) };
}
pub fn install_handlers() {
    for signal in [SIGILL, SIGTRAP, SIGFPE, SIGBUS, SIGSEGV] {
        sys::set_signal_handler(signal, on_fault as *const () as usize);
    }
    // Both may come at once, if a thread is suspended right at its system call. Without the mask, the handler of the
    // system call then finds the start of the other handler in its context, and not the program.
    sys::set_signal_handler_alone(SIGUSR1, on_suspend as *const () as usize, 1 << (SIGSYS - 1));
    sys::set_signal_handler(SIGSYS, on_system_call as *const () as usize);
}

/// macOS has done nothing but moved the thread behind the instruction. The call is carried out
/// outside of the signal handler, on the stack of the thread.
unsafe extern "C" fn on_system_call(_signal: c_int, _info: *const c_void, user: *mut UserContext) {
    let machine = &mut *(*user).machine;
    watch::close(machine);
    let context = ((machine.sp() - size_of::<Context>() as u64) & !63) as *mut Context;
    context.write(machine.to_windows());
    machine.regs[ORDER[RCX]] = context as u64;
    machine.regs[ORDER[RSP]] = context as u64 - 0x28; // shadow space and a return address
    machine.rip = carry_out_there as *const () as u64;
}
unsafe extern "win64" fn carry_out_there(context: *mut Context) -> ! {
    syscalls::carry_out(&mut *context)
}

fn to_record(signal: c_int, machine: &MachineContext, context: &mut Context) -> Record {
    let at = |code, info: &[u64]| Record::new(code, machine.rip, info);
    match signal {
        SIGSEGV | SIGBUS => {
            const WRITE: u32 = 0x02;
            let kind = match machine {
                m if m.fault_address == m.rip => 8, // executing
                m if m.error & WRITE != 0 => 1,
                _ => 0,
            };
            at(0xc000_0005, &[kind, machine.fault_address])
        }
        SIGFPE => {
            const DIVIDE_ERROR: u16 = 0;
            if machine.trap == DIVIDE_ERROR { at(0xc000_0094, &[]) } else { at(0xc000_0090, &[]) }
        }
        SIGTRAP => {
            const BREAKPOINT: u16 = 3;
            if machine.trap != BREAKPOINT {
                return at(0x8000_0004, &[]); // single step
            }
            // Windows reports the position of the instruction, macOS the one after it.
            context.rip -= 1;
            Record::new(0x8000_0003, context.rip, &[0])
        }
        _ => at(0xc000_001d, &[]),
    }
}

/// What the interrupted thread gets on its stack.
#[repr(C, align(16))]
struct Payload {
    context: Context,
    record: Record,
}

/// Carries out `rdgsbase` and `rdfsbase`, which Rosetta does not know. In Windows, GS begins at
/// the TEB, and FS is not in use.
unsafe fn read_base(machine: &mut MachineContext) -> bool {
    let code = std::slice::from_raw_parts(machine.rip as *const u8, 5);
    let (rex, rest) = if code[1] & 0xf0 == 0x40 { (code[1], &code[2..]) } else { (0, &code[1..4]) };
    if code[0] != 0xf3 || rest[..2] != [0x0f, 0xae] || rest[2] & 0xf0 != 0xc0 {
        return false;
    }
    let base = if rest[2] & 8 != 0 { thread::teb_of(thread::current_id()).unwrap_or(0) as u64 } else { 0 };
    let register = (rest[2] & 7 | (rex & 1) << 3) as usize;
    let is_wide = rex & 8 != 0;
    machine.regs[ORDER[register]] = if is_wide { base } else { base & 0xffff_ffff };
    machine.rip += if rex != 0 { 5 } else { 4 };
    true
}

unsafe extern "C" fn on_fault(signal: c_int, _info: *const c_void, user: *mut UserContext) {
    let machine = &mut *(*user).machine;
    if if signal == SIGTRAP { watch::close(machine) } else { watch::allow(machine) } {
        return;
    }
    machine.leave_copy();
    let mut is_breakpoint = false;
    if signal == SIGTRAP {
        match breakpoints::on_trap(machine) {
            Trap::Done => return,
            Trap::Step => (is_breakpoint, machine.trap) = (true, 1),
            Trap::Other => {}
        }
    }
    if machine.is_narrow() {
        return on_narrow_fault(signal, machine);
    }
    if signal == SIGILL && is_program_code(machine.rip as usize) && read_base(machine) {
        return;
    }
    let sp = machine.sp();
    let (low, high) = thread::stack_bounds();

    // A call through a bad pointer leaves rip outside of all code, but the caller on the stack.
    // A jump after resetting RSP to the Windows stack base leaves no caller at all.
    let at = sp as usize;
    let bad_transfer = matches!(signal, SIGSEGV | SIGBUS) && machine.fault_address == machine.rip
        && low < high && (low..=high).contains(&at)
        && (at == high || (high - at >= 8 && is_program_code((at as *const usize).read_unaligned())));
    // Breakpoints may also be at the start of one of our functions.
    if !is_program_code(machine.rip as usize) && !bad_transfer && !is_breakpoint {
        // A bug of ours, or a bad argument to one of our functions. Let macOS report it.
        eprintln!("suttung: signal {signal} in our own code at {:#x}, address {:#x}", machine.rip, machine.fault_address);
        print_own_callers(machine);
        if narrow::is_on() {
            crate::x86::exceptions::print_callers(sp as usize);
        } else {
            print_callers(sp as usize, low, high);
        }
        sys::set_signal_handler(signal, 0);
        return;
    }
    // Handling the exception needs some room itself, so it cannot be delivered here.
    const ROOM: usize = 0x1_0000;
    let guard = low.saturating_sub(ROOM)..low + ROOM;
    if guard.contains(&(sp as usize)) || guard.contains(&(machine.fault_address as usize)) {
        eprintln!(
            "suttung: stack overflow of thread {} at {}, address {:#x}, stack {low:#x}-{high:#x}",
            thread::current_id(), loader::describe(machine.rip as usize), machine.fault_address
        );
        print_callers(sp as usize, low, high);
        sys::_exit(0xfd); // the low byte of STATUS_STACK_OVERFLOW
    }

    // Continue in `on_thread`, on the stack of the thread and outside of the signal handler.
    let payload = ((sp - size_of::<Payload>() as u64) & !63) as *mut Payload;
    let mut context = machine.to_windows();
    let record = to_record(signal, machine, &mut context);
    const WITH_DEBUG_REGISTERS: u32 = 0x10;
    context.flags |= WITH_DEBUG_REGISTERS;
    context.debug = breakpoints::here();
    payload.write(Payload { context, record });
    machine.regs[ORDER[1]] = payload as u64; // rcx, the first argument
    machine.regs[ORDER[RSP]] = payload as u64 - 0x28; // shadow space and a return address
    machine.rip = on_thread as *const () as u64;
}
/// The same for programs of 32 bits.
unsafe fn on_narrow_fault(signal: c_int, machine: &mut MachineContext) {
    use crate::x86::exceptions::{Context, Record};
    #[repr(C, align(16))]
    struct Payload {
        context: Context,
        record: Record,
    }
    unsafe extern "win64" fn on_thread(payload: *mut Payload) -> ! {
        crate::x86::exceptions::dispatch(&mut (*payload).record, &mut (*payload).context)
    }
    let mut wide = machine.to_windows();
    let record = to_record(signal, machine, &mut wide);
    let info: Vec<u32> = record.info[..record.count as usize].iter().map(|v| *v as u32).collect();
    let record = Record::new(record.code, record.address as u32, &info);
    let r = |i: usize| machine.regs[i] as u32; // here they are in the order that is needed
    let registers = [r(0), r(1), r(2), r(3), r(4), r(5), r(6), r(7), wide.rip as u32, machine.rflags as u32];
    let (sp, (low, high)) = (machine.sp() as usize, thread::stack_bounds());
    const ROOM: usize = 0x1_0000;
    if !(low + ROOM..=high).contains(&sp) {
        let at = loader::describe(machine.rip as usize);
        eprintln!("suttung: no room on the stack of thread {} at {at}, esp {sp:#x}, stack {low:#x}-{high:#x}", thread::current_id());
        sys::_exit(0xfd);
    }
    let payload = ((sp - size_of::<Payload>()) & !63) as *mut Payload;
    payload.write(Payload { context: Context::new(&registers, machine.fx), record });
    machine.regs[ORDER[RCX]] = payload as u64;
    machine.regs[ORDER[RSP]] = payload as u64 - 0x28;
    machine.rip = on_thread as *const () as u64;
    const CODE_64: u64 = 0x2b;
    machine.segments[0] = CODE_64;
}
/// Where the program may have come from: everything on the stack that looks like a return address.
/// Our functions and those of macOS keep the address of the frame of their caller in rbp.
unsafe fn print_own_callers(machine: &MachineContext) {
    extern "C" {
        fn backtrace_from_fp(frame: *const c_void, out: *mut *const c_void, count: c_int) -> c_int;
        fn backtrace_symbols_fd(list: *const *const c_void, count: c_int, fd: c_int);
    }
    const RBP: usize = 5;
    const MOST: usize = 24;
    let mut list = [std::ptr::null(); MOST];
    list[0] = machine.rip as *const c_void;
    let found = backtrace_from_fp(machine.regs[ORDER[RBP]] as *const c_void, list[1..].as_mut_ptr(), MOST as c_int - 1);
    backtrace_symbols_fd(list.as_ptr(), found + 1, 2);
}
unsafe fn print_callers(sp: usize, low: usize, high: usize) {
    if (low..high).contains(&sp) {
        let words = ((high - sp) / 8).min(256);
        let values = (0..words).map(|i| *(sp as *const usize).add(i));
        for at in values.filter(|at| is_program_code(*at)).take(12) {
            eprintln!("  perhaps {}", loader::describe(at));
        }
    }
}
/// Gives other registers to a thread that waits in `on_suspend`, with the address from `Registers::machine`.
pub unsafe fn change(machine: usize, new: &Registers, floats: Option<&[u8; 512]>) {
    let machine = &mut *(machine as *mut MachineContext);
    for (value, to) in new.regs.iter().zip(ORDER) {
        machine.regs[to] = *value;
    }
    (machine.rip, machine.rflags) = (new.rip, new.eflags.into());
    machine.fx = floats.copied().unwrap_or(machine.fx);
}
/// The floating-point registers of such a thread, as `fxsave` stores them.
pub unsafe fn floats(machine: usize) -> [u8; 512] {
    (*(machine as *const MachineContext)).fx
}
/// Stops the thread here if it was in the program's code, else when it returns there.
unsafe extern "C" fn on_suspend(_signal: c_int, _info: *const c_void, user: *mut UserContext) {
    let machine = &mut *(*user).machine;
    machine.leave_copy();
    let registers = Registers {
        regs: ORDER.map(|from| machine.regs[from]),
        rip: machine.rip,
        eflags: machine.rflags as u32,
        is_program: machine.is_narrow() || !narrow::is_on() && is_program_code(machine.rip as usize),
        machine: (*user).machine as usize,
    };
    if registers.is_program {
        thread::stop_here(registers);
    } else {
        thread::stop_on_return(registers);
    }
}
unsafe extern "win64" fn on_thread(payload: *mut Payload) -> ! {
    dispatch(&mut (*payload).record, &mut (*payload).context)
}
