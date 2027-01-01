//! Structured exception handling for programs of 32 bits.
//!
//! Here there are no tables. The functions that want exceptions put a record with their handler on the stack, and
//! FS:0 leads to the newest one. A handler that takes an exception calls `RtlUnwind`, which tells all newer ones,
//! and then it goes on by itself: our functions that have called it never get to their end.
#![allow(non_snake_case)]
use super::block::{self, NO_HANDLER};
use crate::{loader, thread, trace};
use narrow::gate::{self, Slot};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

/// EXCEPTION_RECORD
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Record {
    pub code: u32,
    pub flags: u32,
    nested: u32,
    address: u32,
    count: u32,
    pub info: [u32; 15],
}
impl Record {
    pub fn new(code: u32, address: u32, info: &[u32]) -> Record {
        let mut record = Record { code, flags: 0, nested: 0, address, count: info.len() as u32, info: [0; 15] };
        record.info[..info.len()].copy_from_slice(info);
        record
    }
}
const NONCONTINUABLE: u32 = 0x01;
pub const UNWINDING: u32 = 0x02;
pub const EXIT_UNWIND: u32 = 0x04;
const NESTED: u32 = 0x10;
const STATUS_UNWIND: u32 = 0xc000_0027;
const STATUS_NONCONTINUABLE: u32 = 0xc000_0025;

/// CONTEXT
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Context {
    pub flags: u32,
    debug: [u32; 6],
    /// As FSAVE stores it, without the registers.
    float: [u8; 112],
    segments: [u32; 4],
    pub edi: u32,
    pub esi: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub ebp: u32,
    pub eip: u32,
    cs: u32,
    pub eflags: u32,
    pub esp: u32,
    ss: u32,
    /// As FXSAVE stores it.
    pub extended: [u8; 512],
}
const _: () = assert!(size_of::<Context>() == 0x2cc);
/// All parts, and the floating-point numbers in both forms.
const ALL: u32 = 0x1_003f;
const CONTROL: u32 = 0x1_0001;
const INTEGER: u32 = 0x1_0002;
pub const EXTENDED: u32 = 0x1_0020;

#[repr(align(16))]
struct Extended([u8; 512]);

impl Context {
    /// In the order of `gate::resume`.
    pub fn new(registers: &[u32; 10], extended: [u8; 512]) -> Context {
        let [eax, ebx, ecx, edx, edi, esi, ebp, esp, eip, eflags] = *registers;
        let mut float = [0; 112];
        float[..2].copy_from_slice(&extended[..2]); // the control word
        float[4..8].copy_from_slice(&0xffff_u32.to_le_bytes()); // all registers are empty
        let (data, code) = (gate::data_selector().into(), gate::code_selector().into());
        Context {
            flags: ALL, debug: thread::breakpoints::here().map(|r| r as u32), float, segments: [0, 0, data, data], edi, esi, ebx, edx, ecx, eax, ebp, eip, cs: code,
            eflags, esp, ss: data, extended,
        }
    }
    fn registers(&self) -> [u32; 10] {
        [self.eax, self.ebx, self.ecx, self.edx, self.edi, self.esi, self.ebp, self.esp, self.eip, self.eflags]
    }
    /// The caller of one of our functions, as if that had just returned after removing `size` bytes of parameters.
    unsafe fn of_caller(parameters: *const u32, size: u32) -> Context {
        let mut extended = Extended([0; 512]);
        std::arch::asm!("fxsave [{}]", in(reg) &mut extended, options(nostack));
        let [ebx, edi, esi, ebp] = gate::saved_registers(parameters);
        let esp = parameters as u32 + size;
        Context::new(&[0, ebx, 0, 0, edi, esi, ebp, esp, *parameters.sub(1), 0x202], extended.0)
    }
}
/// Leaves our code for good, and continues the program.
pub unsafe fn resume(context: &Context) -> ! {
    thread::breakpoints::continue_with(context.flags, context.debug.map(u64::from), context.eip.into(), context.eflags);
    if let Some(new) = thread::stop_if_suspended() {
        thread::continue_with(&new);
    }
    if context.flags & EXTENDED == EXTENDED {
        let extended = Extended(context.extended);
        std::arch::asm!("fxrstor [{}]", in(reg) &extended, options(nostack));
    }
    gate::resume(&context.registers())
}

// --- Handlers ---

/// Functions that need to see or to change the registers of their caller, or whose structures differ.
pub fn slot(name: &str) -> Option<Slot> {
    let (adapter, count): (gate::Adapter, u32) = match name {
        "RaiseException" => (raise, 4),
        "RtlUnwind" => (unwind, 4),
        "RtlCaptureContext" => (capture, 1),
        "GetThreadContext" => (of_thread, 2),
        "SetThreadContext" => (set_of_thread, 2),
        "SetUnhandledExceptionFilter" => (set_filter, 1),
        "UnhandledExceptionFilter" => (unhandled, 1),
        "AddVectoredExceptionHandler" | "RtlAddVectoredExceptionHandler" => (add_vectored, 2),
        "RemoveVectoredExceptionHandler" | "RtlRemoveVectoredExceptionHandler" => (remove_vectored, 1),
        _ => return None,
    };
    Some(Slot { adapter, target: 0, pop: count * 4, is_float: 0 })
}

static FILTER: AtomicUsize = AtomicUsize::new(0);
/// The functions that see all exceptions first, with the numbers that programs remove them by.
static VECTORED: Mutex<(u32, Vec<(u32, u32)>)> = Mutex::new((0, Vec::new()));

unsafe extern "sysv64" fn set_filter(_: usize, parameters: *const u32) -> u64 {
    FILTER.swap(*parameters as usize, SeqCst) as u64
}
unsafe extern "sysv64" fn add_vectored(_: usize, parameters: *const u32) -> u64 {
    let (is_first, handler) = (*parameters != 0, *parameters.add(1));
    let mut state = VECTORED.lock().unwrap();
    state.0 += 1;
    let id = state.0;
    let at = if is_first { 0 } else { state.1.len() };
    state.1.insert(at, (id, handler));
    id.into()
}
unsafe extern "sysv64" fn remove_vectored(_: usize, parameters: *const u32) -> u64 {
    let list = &mut VECTORED.lock().unwrap().1;
    let at = list.iter().position(|(id, _)| *id == *parameters);
    at.map(|at| list.remove(at)).is_some() as u64
}
unsafe extern "sysv64" fn capture(_: usize, parameters: *const u32) -> u64 {
    // Windows describes the function that the caller returns to.
    let mut context = Context::of_caller(parameters, 4);
    let (low, high) = thread::stack_bounds();
    if (low..high - 8).contains(&(context.ebp as usize)) {
        let frame = context.ebp as *const u32;
        (context.ebp, context.eip, context.esp) = (*frame, *frame.add(1), context.ebp + 8);
    }
    (*parameters as *mut Context).write_unaligned(context);
    0
}
const PARTS: u32 = 0xffff;
const SEGMENTS: u32 = 4;
const FLOATING_POINT: u32 = 8;
const DEBUG: u32 = 0x10;
const ERROR_NOT_SUPPORTED: u32 = 50;
/// `SetThreadContext`. Another thread must be suspended.
unsafe extern "sysv64" fn set_of_thread(_: usize, parameters: *const u32) -> u64 {
    let handle = *parameters as i32 as isize as usize;
    let id = thread::GetThreadId(handle);
    if id == 0 {
        return 0;
    }
    let from = *parameters.add(1) as *const Context;
    let wanted = std::ptr::addr_of!((*from).flags).read_unaligned() & PARTS;
    let has = |part: u32| wanted & part & PARTS != 0;
    macro_rules! get {
        ($field:ident) => { std::ptr::addr_of!((*from).$field).read_unaligned() };
    }
    if has(DEBUG) && !thread::set_debug_registers(handle, get!(debug).map(u64::from)) {
        return 0;
    }
    if !has(CONTROL | INTEGER | FLOATING_POINT | EXTENDED) {
        return 1;
    }
    let is_self = id == thread::current_id();
    let mut new = if is_self {
        Context { eax: 1, ..Context::of_caller(parameters, 8) }
    } else if let Some(old) = thread::narrow_registers(handle) {
        Context::new(&old, [0; 512])
    } else {
        gunnlod::once("SetThreadContext: the thread is not suspended".into());
        return crate::kernel32::fail(ERROR_NOT_SUPPORTED, 0);
    };
    let old = new.registers();
    macro_rules! take {
        ($($field:ident)*) => { $( new.$field = get!($field); )* };
    }
    if has(CONTROL) {
        take!(ebp eip eflags esp);
    }
    if has(INTEGER) {
        take!(edi esi ebx edx ecx eax);
    }
    let extended = has(EXTENDED).then(|| get!(extended));
    if has(FLOATING_POINT) && extended.is_none() {
        gunnlod::once("SetThreadContext: only the longer form of floating-point registers is supported".into());
    }
    if is_self {
        new.flags = if extended.is_some() { EXTENDED } else { CONTROL };
        new.extended = extended.unwrap_or(new.extended);
        resume(&new);
    }
    if new.registers() == old && extended.is_none() {
        return 1;
    }
    thread::set_registers(handle, &thread::widened(&new.registers()), extended.as_ref()) as u64
}
/// `GetThreadContext`. Another thread must be suspended, and its floating-point registers are only known if it was in
/// the program's code.
unsafe extern "sysv64" fn of_thread(_: usize, parameters: *const u32) -> u64 {
    // Handles of 32 bits have a sign, like that for the current thread.
    let handle = *parameters as i32 as isize as usize;
    let id = thread::GetThreadId(handle);
    if id == 0 {
        return 0;
    }
    let out = *parameters.add(1) as *mut Context;
    let wanted = std::ptr::addr_of!((*out).flags).read_unaligned() & PARTS;
    let has = |part: u32| wanted & part & PARTS != 0;
    if has(DEBUG) {
        let Some(debug) = thread::debug_registers(handle) else { return 0 };
        std::ptr::addr_of_mut!((*out).debug).write_unaligned(debug.map(|r| r as u32));
        if wanted == DEBUG {
            return 1; // the thread does not have to stand still for that
        }
    }
    let now = if id == thread::current_id() {
        Context::of_caller(parameters, 8)
    } else {
        let Some(registers) = thread::narrow_registers(handle) else {
            gunnlod::once("GetThreadContext: the thread is not suspended, or has not started".into());
            return crate::kernel32::fail(ERROR_NOT_SUPPORTED, 0);
        };
        // Empty registers, and the usual ways to round.
        let mut extended = [0; 512];
        extended[..2].copy_from_slice(&0x27f_u16.to_le_bytes());
        extended[24..28].copy_from_slice(&0x1f80_u32.to_le_bytes());
        Context::new(&registers, thread::floats(handle).unwrap_or(extended))
    };
    // The structure is shorter for programs that do not ask for the last part.
    macro_rules! give {
        ($($field:ident)*) => { $( std::ptr::addr_of_mut!((*out).$field).write_unaligned(now.$field); )* };
    }
    if has(CONTROL) {
        give!(ebp eip cs eflags esp ss);
    }
    if has(INTEGER) {
        give!(edi esi ebx edx ecx eax);
    }
    if has(SEGMENTS) {
        give!(segments);
    }
    if has(FLOATING_POINT) {
        give!(float);
    }
    if has(EXTENDED) {
        give!(extended);
    }
    1
}
/// Raises an exception that the program cannot continue after, in the caller of one of our functions.
pub unsafe fn raise_from(parameters: *const u32, size: u32, code: u32, info: &[u32]) -> ! {
    let mut context = Context::of_caller(parameters, size);
    let mut record = Record::new(code, context.eip, info);
    record.flags = NONCONTINUABLE;
    dispatch(&mut record, &mut context)
}
unsafe extern "sysv64" fn raise(_: usize, parameters: *const u32) -> u64 {
    let [code, flags, count, info] = *(parameters as *const [u32; 4]);
    let count = if info == 0 { 0 } else { count.min(15) as usize };
    let info: Vec<u32> = (0..count).map(|i| (info as *const u32).add(i).read_unaligned()).collect();
    let mut context = Context::of_caller(parameters, 16);
    let mut record = Record::new(code & !(1 << 28), context.eip, &info);
    drop(info); // nothing may need cleaning up when a handler goes on by itself
    record.flags = flags & NONCONTINUABLE;
    dispatch(&mut record, &mut context)
}

/// A record on the stack for a handler.
#[repr(C)]
struct Registration {
    next: u32,
    handler: u32,
    /// Only for those of our own: the one whose handler is running.
    frame: u32,
}
/// Calls the handler of a record. Its own exceptions find a record of ours first, as in Windows.
unsafe fn call(record: &mut Record, frame: u32, context: &mut Context, dispatcher: &mut u32) -> i32 {
    static GUARD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let guard = *GUARD.get_or_init(|| Slot { adapter: guard, target: 0, pop: 0, is_float: 0 }.publish());
    let before = block::handlers();
    let own = Registration { next: before, handler: guard as u32, frame };
    block::set_handlers(&raw const own as u32);
    let handler = (*(frame as *const Registration)).handler;
    let parameters = [record as *mut _ as u32, frame, context as *mut _ as u32, dispatcher as *mut _ as u32];
    let answer = narrow::call(handler as usize, &parameters) as i32;
    block::set_handlers(before);
    answer
}
const CONTINUE_EXECUTION: i32 = 0;
const CONTINUE_SEARCH: i32 = 1;
const NESTED_EXCEPTION: i32 = 2;
const COLLIDED_UNWIND: i32 = 3;
/// Called when another exception comes while a handler is running.
unsafe extern "sysv64" fn guard(_: usize, parameters: *const u32) -> u64 {
    let [record, own, _, dispatcher] = *(parameters as *const [u32; 4]);
    if (*(record as *const Record)).flags & (UNWINDING | EXIT_UNWIND) != 0 {
        return CONTINUE_SEARCH as u64;
    }
    *(dispatcher as *mut u32) = (*(own as *const Registration)).frame;
    NESTED_EXCEPTION as u64
}
/// Records must be on the stack. A list that leads to other places has been overwritten.
fn is_valid(frame: u32) -> bool {
    let (low, high) = thread::stack_bounds();
    frame % 4 == 0 && (low..high - 7).contains(&(frame as usize))
}

/// Offers an exception to all handlers. Continues at one of them, or ends the process.
pub unsafe fn dispatch(record: &mut Record, context: &mut Context) -> ! {
    trace::event(|| {
        let from = loader::describe(record.address as usize);
        // Programs often have a handler for these that hides the place.
        if matches!(record.code, 0xc000_0005 | 0xc000_001d | 0xc000_0094) {
            print_registers(context);
        }
        format!("exception {:#x} at {from}, {:#x} {:#x}", record.code, record.info[0], record.info[1])
    });
    let pointers = [record as *mut _ as u32, context as *mut _ as u32];
    let answer = |f: u32| narrow::call(f as usize, &[pointers.as_ptr() as u32]) as i32;
    let mut n = 0;
    loop {
        // The list can change while a function runs.
        let Some(handler) = VECTORED.lock().unwrap().1.get(n).map(|(_, handler)| *handler) else { break };
        if answer(handler) == -1 {
            resume(context);
        }
        n += 1;
    }

    let mut frame = block::handlers();
    let mut nested = 0;
    while frame != NO_HANDLER && is_valid(frame) {
        let mut dispatcher = 0;
        let answer = call(record, frame, context, &mut dispatcher);
        if nested == frame {
            (nested, record.flags) = (0, record.flags & !NESTED);
        }
        match answer {
            CONTINUE_EXECUTION if record.flags & NONCONTINUABLE == 0 => resume(context),
            CONTINUE_EXECUTION => {
                let mut next = Record::new(STATUS_NONCONTINUABLE, context.eip, &[]);
                (next.flags, next.nested) = (NONCONTINUABLE, record as *mut _ as u32);
                *record = next;
                break;
            }
            NESTED_EXCEPTION => {
                record.flags |= NESTED;
                nested = nested.max(dispatcher);
            }
            _ => {}
        }
        frame = (*(frame as *const Registration)).next;
    }

    let filter = FILTER.load(SeqCst) as u32;
    let filtered = if filter != 0 { answer(filter) } else { 0 };
    if filtered == -1 && record.flags & NONCONTINUABLE == 0 {
        resume(context);
    }
    if filtered != 1 {
        report(record, context);
    }
    std::process::exit(record.code as i32)
}

unsafe extern "sysv64" fn unwind(_: usize, parameters: *const u32) -> u64 {
    let [target, _, given, value] = *(parameters as *const [u32; 4]);
    let mut context = Context::of_caller(parameters, 16);
    context.eax = value;
    unwind_with(target, given, context);
    value.into()
}
/// Lets all handlers before this record clean up. `given` is the address of the exception, or 0.
pub unsafe fn unwind_to(target: u32, given: u32) {
    unwind_with(target, given, Context::new(&[0; 10], [0; 512]))
}
unsafe fn unwind_with(target: u32, given: u32, mut context: Context) {
    context.flags = CONTROL | INTEGER;
    let mut own = Record::new(STATUS_UNWIND, context.eip, &[]);
    let record = if given == 0 { &mut own } else { &mut *(given as *mut Record) };
    record.flags |= if target == 0 { UNWINDING | EXIT_UNWIND } else { UNWINDING };
    let mut frame = block::handlers();
    while frame != NO_HANDLER && frame != target && is_valid(frame) {
        let mut dispatcher = 0;
        if call(record, frame, &mut context, &mut dispatcher) == COLLIDED_UNWIND {
            frame = dispatcher;
        }
        frame = (*(frame as *const Registration)).next;
        block::set_handlers(frame);
    }
}

unsafe extern "sysv64" fn unhandled(_: usize, parameters: *const u32) -> u64 {
    let [record, context] = *(*parameters as *const [u32; 2]);
    let filter = FILTER.load(SeqCst);
    let answer = if filter != 0 { narrow::call(filter, &[*parameters]) as i32 } else { 0 };
    if answer != 0 {
        return answer as u32 as u64;
    }
    report(&*(record as *const Record), &*(context as *const Context));
    1 // EXCEPTION_EXECUTE_HANDLER
}

/// Prints what happened, and the functions that led there.
unsafe fn report(record: &Record, context: &Context) {
    let detail = match (record.code, record.info[0]) {
        (0xc000_0005, 0) => format!(" (access violation), reading {:#x}", record.info[1]),
        (0xc000_0005, 1) => format!(" (access violation), writing {:#x}", record.info[1]),
        (0xc000_0005, 8) => format!(" (access violation), executing {:#x}", record.info[1]),
        (0xe06d_7363, _) => " (C++ exception)".into(),
        (0x0eed_fade, _) => " (Delphi exception)".into(),
        _ => String::new(),
    };
    eprintln!("suttung: unhandled exception {:#x} at {}{detail}", record.code, loader::describe(record.address as usize));
    print_registers(context);
    if record.code == 0xc000_001d {
        let bytes = std::slice::from_raw_parts(record.address as usize as *const u8, 15);
        eprintln!("  the instruction begins with {bytes:02x?}");
    }
}
/// Prints the registers and the functions that led there.
unsafe fn print_registers(context: &Context) {
    eprintln!(
        "  eax {:#x}, ebx {:#x}, ecx {:#x}, edx {:#x}, esi {:#x}, edi {:#x}, ebp {:#x}, esp {:#x}, eip {:#x}",
        context.eax, context.ebx, context.ecx, context.edx, context.esi, context.edi, context.ebp, context.esp, context.eip
    );
    print_callers(context.esp as usize);
    if std::env::var_os("SUTTUNG_STACK").is_some() {
        let words: Vec<u32> = (0..96).map(|i| ((context.esp as usize & !3) as *const u32).add(i).read()).collect();
        words.chunks(8).for_each(|line| eprintln!("  {line:08x?}"));
    }
}
/// Everything on the stack that looks like the address behind a call.
pub unsafe fn print_callers(sp: usize) {
    let (low, high) = thread::stack_bounds();
    if !(low..high).contains(&sp) {
        return;
    }
    let values = (0..((high - sp) / 4).min(1024)).map(|i| *(sp as *const u32).add(i) as usize);
    let is_behind_a_call = |at: usize| {
        let Some(library) = loader::containing(at) else { return false };
        let Some(start) = at.checked_sub(7).filter(|start| *start >= library.image.base) else { return false };
        let mut code = [0; 7];
        // E8 with four bytes, or FF with the middle bits 010 and up to five more.
        crate::sys::read_memory(start, &mut code)
            && (code[2] == 0xe8 || (0..6).any(|i| code[i] == 0xff && code[i + 1] & 0x38 == 0x10))
    };
    for at in values.filter(|at| is_behind_a_call(*at)).take(24) {
        eprintln!("  perhaps {}", loader::describe(at));
    }
}
