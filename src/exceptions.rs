//! Structured exception handling.
//!
//! An exception is handled in two passes over the stack. The first asks the handler of
//! each function whether it wants the exception. The one that does then starts the second
//! pass, which runs the cleanup code of all functions in between.
//!
//! Handlers are called by our own code, which has no Windows unwind tables. So whenever
//! one is called, the context it was called for is noted in `BRIDGES`. A pass that
//! reaches our code continues from there.
//!
//! Known gap: exceptions cannot pass through other functions of ours that call back into
//! the program, such as qsort.
#![allow(non_snake_case)]
pub mod context;
pub mod signals;
mod unwind;
use unwind::RtlInstallFunctionTableCallback;

use crate::kernel32::is_program_code;
use crate::{loader, trace, watch};
use crate::modules::api;
use crate::thread::{self, returns};
use context::{restore, with_caller_context, Context, RtlCaptureContext, RAX, RSP};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use unwind::{RtlAddFunctionTable, RtlAddGrowableFunctionTable, RtlDeleteFunctionTable, RtlDeleteGrowableFunctionTable, RtlGrowFunctionTable};
pub use unwind::find_function;
use unwind::{image_base, unwind_frame, Pointers, RuntimeFunction, HAS_EXCEPTION_HANDLER, HAS_UNWIND_HANDLER};

api! { raw:
    RaiseException RtlCaptureContext RtlLookupFunctionEntry RtlVirtualUnwind RtlUnwindEx RtlUnwind
    RtlRestoreContext RtlPcToFileHeader SetUnhandledExceptionFilter UnhandledExceptionFilter
    AddVectoredExceptionHandler RemoveVectoredExceptionHandler __C_specific_handler
    RtlAddVectoredExceptionHandler RtlRemoveVectoredExceptionHandler
    AddVectoredContinueHandler RemoveVectoredContinueHandler
    RtlAddVectoredContinueHandler RtlRemoveVectoredContinueHandler
    RtlAddFunctionTable RtlDeleteFunctionTable RtlInstallFunctionTableCallback
    RtlAddGrowableFunctionTable RtlGrowFunctionTable RtlDeleteGrowableFunctionTable
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Record {
    pub code: u32,
    pub flags: u32,
    pub nested: *const Record,
    pub address: u64,
    pub count: u32,
    pub info: [u64; 15],
}
narrow::unknown!(Record);
impl Record {
    pub fn new(code: u32, address: u64, info: &[u64]) -> Record {
        let mut record =
            Record { code, flags: 0, nested: std::ptr::null(), address, count: info.len() as u32, info: [0; 15] };
        record.info[..info.len()].copy_from_slice(info);
        record
    }
}

const NONCONTINUABLE: u32 = 0x01;
const UNWINDING: u32 = 0x02;
const EXIT_UNWIND: u32 = 0x04;
const TARGET_UNWIND: u32 = 0x20;

const STATUS_UNWIND: u32 = 0xc000_0027;
const STATUS_NONCONTINUABLE: u32 = 0xc000_0025;

#[repr(C)]
pub struct ExceptionPointers {
    record: *mut Record,
    context: *mut Context,
}
narrow::unknown!(ExceptionPointers);

#[repr(C)]
struct Dispatcher {
    pc: u64,
    image_base: usize,
    function: *const RuntimeFunction,
    establisher: u64,
    target_ip: u64,
    context: *mut Context,
    handler: usize,
    handler_data: usize,
    history: usize,
    scope_index: u32,
}
narrow::unknown!(Dispatcher);

const CONTINUE_EXECUTION: i32 = 0;
const CONTINUE_SEARCH: i32 = 1;
type Handler = unsafe extern "win64" fn(*mut Record, u64, *mut Context, *mut Dispatcher) -> i32;

// --- Walking the stack ---

thread_local! {
    static BRIDGES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// An active pass over the stack. The innermost is last in `BRIDGES`.
#[derive(Clone, Copy)]
struct Entry {
    /// Where the context lives. Everything below belongs to the pass or to handlers it calls.
    at: u64,
    context: *const Context,
    /// How many scopes of the current function are done, for `__C_specific_handler`.
    scope_index: *const u32,
}

/// Marks a pass as active for as long as it lives.
struct Bridge;
impl Bridge {
    /// `context` must live on the stack of the pass. It may change while the pass goes on.
    fn new(context: *const Context, scope_index: *const u32) -> Bridge {
        BRIDGES.with_borrow_mut(|b| b.push(Entry { at: context as u64, context, scope_index }));
        Bridge
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        BRIDGES.with_borrow_mut(|b| b.pop());
    }
}

/// Moves a context that points into our code to where the program was. Returns the number of
/// scopes that are already done there, or None at the end of the stack.
unsafe fn cross_bridge(context: &mut Context) -> Option<u32> {
    let mut scope_index = 0;
    while !is_program_code(context.rip as usize) {
        let sp = context.regs[RSP];
        if let Some(original) = returns::original(context.rip as usize, sp as usize - 8) {
            context.rip = original as u64;
            continue;
        }
        let next = BRIDGES.with_borrow(|b| b.iter().rev().find(|e| e.at >= sp).copied())?;
        if (*next.context).regs[RSP] <= sp {
            return None;
        }
        *context = *next.context;
        scope_index = *next.scope_index;
    }
    Some(scope_index)
}

/// Forgets the passes that end when the program continues with this stack pointer.
pub extern "win64" fn forget_passes_below(sp: u64) {
    BRIDGES.with_borrow_mut(|b| b.retain(|e| e.at >= sp));
}

/// Leaves our code for good and continues the program.
pub unsafe fn resume(context: &Context) -> ! {
    forget_passes_below(context.regs[RSP]);
    thread::breakpoints::continue_with(context.flags, context.debug, context.rip, context.eflags);
    if let Some(new) = thread::stop_if_suspended() {
        returns::remember(context);
        thread::continue_with(&new);
    }
    restore(context)
}

// --- First pass ---

// parameters: none RaiseException RtlUnwindEx RtlUnwind
with_caller_context!(RaiseException => raise);

unsafe extern "win64" fn raise(context: &mut Context, code: u32, flags: u32, count: u32, info: *const u64) -> ! {
    context.set_defaults();
    let count = if info.is_null() { 0 } else { count.min(15) as usize };
    let info = if count == 0 { &[] } else { std::slice::from_raw_parts(info, count) };
    let mut record = Record::new(code & !(1 << 28), context.rip, info);
    record.flags = flags & NONCONTINUABLE;
    dispatch(&mut record, context)
}

/// Offers an exception to all handlers. Continues at one of them, or ends the process.
pub unsafe fn dispatch(record: &mut Record, context: &mut Context) -> ! {
    trace::event(|| {
        let from = loader::describe(record.address as usize);
        // Programs often have a handler for this that hides the place.
        const NAMING_A_THREAD: u32 = 0x406d_1388;
        const CPP: u32 = 0xe06d_7363;
        if !matches!(record.code, NAMING_A_THREAD | CPP) {
            print_calls(context);
        }
        format!("exception {:#x} at {from}, {:#x} {:#x}", record.code, record.info[0], record.info[1])
    });
    let mut pointers = ExceptionPointers { record, context };
    let bridge = Bridge::new(context, &0);
    if let Some(slot) = crate::modules::Module::prepare_for_exception() {
        let prepare = *(slot as *const usize);
        if prepare != 0 {
            let prepare: unsafe extern "win64" fn(*mut Record, *mut Context) = std::mem::transmute(prepare);
            prepare(record, context);
        }
    }
    if ask(&VECTORED, &mut pointers) {
        ask(&BEFORE_CONTINUING, &mut pointers);
        resume(context);
    }

    let mut walk = *context;
    // Only the very first frame may be outside the code: after a call to a bad address.
    let mut next = Some(0);
    let mut first = true;
    // A thread can discard its entire stack before a fault. Only global handlers remain then.
    let top = thread::stack_bounds().1 as u64;
    let empty_stack = walk.regs[RSP] == top;
    while walk.regs[RSP] != top {
        if !std::mem::take(&mut first) {
            next = cross_bridge(&mut walk);
        }
        let Some(scope_index) = next else { break };
        let pc = walk.rip;
        let function = find_function(pc as usize);
        let base = image_base(pc as usize);
        let frame =unwind_frame(HAS_EXCEPTION_HANDLER, base, pc as usize, function, &mut walk, None);
        if frame.handler == 0 {
            continue;
        }
        let mut dispatcher = Dispatcher {
            pc,
            image_base: base,
            function: function.map_or(std::ptr::null(), |f| f),
            establisher: frame.establisher,
            target_ip: 0,
            context: &mut walk,
            handler: frame.handler,
            handler_data: frame.handler_data,
            history: 0,
            scope_index,
        };
        let handler: Handler = std::mem::transmute(frame.handler);
        if handler(record, frame.establisher, context, &mut dispatcher) == CONTINUE_EXECUTION {
            if record.flags & NONCONTINUABLE != 0 {
                record.code = STATUS_NONCONTINUABLE;
                break;
            }
            ask(&BEFORE_CONTINUING, &mut pointers);
            resume(context);
        }
    }

    let filter = UNHANDLED.load(SeqCst);
    let mut answer = 0;
    if filter != 0 {
        trace::event(|| format!("unhandled filter for {:#x} at {}",
            record.code, loader::describe(record.address as usize)));
        let filter: Filter = std::mem::transmute(filter);
        answer = filter(&mut pointers);
    }
    if answer == -1 && record.flags & NONCONTINUABLE == 0 {
        ask(&BEFORE_CONTINUING, &mut pointers);
        resume(context);
    }
    drop(bridge);
    if answer == 1 {
        // A process exit code keeps only the low byte. Identify the fatal exception even when
        // the program shows its own report and thousands of earlier exceptions were handled.
        eprintln!("suttung: fatal exception {:#x} at {}, filter {answer}",
            record.code, loader::describe(record.address as usize));
    } else {
        report(record, context);
    }
    if empty_stack {
        // The program discarded the host frames too. Native exit handlers can crash on this stack.
        crate::sys::_exit(record.code as i32);
    }
    std::process::exit(record.code as i32)
}

/// Prints what happened, and the functions that led there.
unsafe fn report(record: &Record, context: &Context) {
    let name = match record.code {
        0xc000_0005 => " (access violation)",
        0xc000_001d => " (illegal instruction)",
        0xc000_0094 => " (integer division by zero)",
        0x8000_0003 => " (breakpoint)",
        0x2047_4343 | 0xe06d_7363 => " (C++ exception)",
        _ => "",
    };
    let detail = match (record.code, record.info[0]) {
        (0xc000_0005, 0) => format!(", reading {:#x}", record.info[1]),
        (0xc000_0005, 1) => format!(", writing {:#x}", record.info[1]),
        (0xc000_0005, 8) => format!(", executing {:#x}", record.info[1]),
        _ => String::new(),
    };
    eprintln!("suttung: unhandled exception {:#x}{name} at {}{detail}", record.code, loader::describe(record.address as usize));
    if watch::counts_fields() {
        let image = &loader::program().image;
        watch::count_fields("the program", image.base, image.base + image.size);
    }
    // Rosetta does not know all instructions, such as those of AVX-512.
    if record.code == 0xc000_001d {
        let bytes = std::slice::from_raw_parts(record.address as *const u8, 15);
        eprintln!("  the instruction begins with {bytes:02x?}");
    }
    print_calls(context);
}
/// Prints the registers and the functions that led there.
unsafe fn print_calls(context: &Context) {
    const NAMES: [&str; 16] =
        ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    for line in [0..8, 8..16] {
        let texts: Vec<String> = line.map(|i| format!("{} {:#x}", NAMES[i], context.regs[i])).collect();
        eprintln!("  {}", texts.join(", "));
    }
    for (name, at) in NAMES.iter().zip(context.regs) {
        if let Some(class) = trace::class_at(at as usize) {
            eprintln!("  {name} is an object of the class {class}");
        }
    }
    const MOST: usize = 24;
    let mut walk = *context;
    let top = thread::stack_bounds().1 as u64;
    for i in 0..MOST {
        if walk.regs[RSP] == top {
            break;
        }
        // As in `dispatch`, the first frame may be a bad address.
        if i > 0 && cross_bridge(&mut walk).is_none() {
            break;
        }
        let pc = walk.rip as usize;
        eprintln!("  {}", loader::describe(pc));
        unwind_frame(0, image_base(pc), pc, find_function(pc), &mut walk, None);
    }
}

type Filter = unsafe extern "win64" fn(*mut ExceptionPointers) -> i32;
static UNHANDLED: AtomicUsize = AtomicUsize::new(0);
static VECTORED: Mutex<Vec<(usize, Filter)>> = Mutex::new(Vec::new());

unsafe extern "win64" fn SetUnhandledExceptionFilter(filter: usize) -> usize {
    UNHANDLED.swap(filter, SeqCst)
}
/// Used by programs that end themselves on purpose.
unsafe extern "win64" fn UnhandledExceptionFilter(pointers: *const ExceptionPointers) -> i32 {
    report(&*(*pointers).record, &*(*pointers).context);
    1 // EXCEPTION_EXECUTE_HANDLER
}
type Handlers = Mutex<Vec<(usize, Filter)>>;
/// Called after some handler decided that the program goes on.
static BEFORE_CONTINUING: Handlers = Mutex::new(Vec::new());

fn add_handler(list: &Handlers, first: u32, f: Filter) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, SeqCst);
    let mut list = list.lock().unwrap();
    let at = if first != 0 { 0 } else { list.len() };
    list.insert(at, (id, f));
    id
}
fn remove_handler(list: &Handlers, id: usize) -> u32 {
    let mut list = list.lock().unwrap();
    let before = list.len();
    list.retain(|(other, _)| *other != id);
    (list.len() < before) as u32
}
/// Asks one after the other until one wants the program to go on. Returns whether one does.
unsafe fn ask(list: &Handlers, pointers: &mut ExceptionPointers) -> bool {
    for i in 0.. {
        // They may add and remove handlers.
        let Some(f) = list.lock().unwrap().get(i).map(|(_, f)| *f) else { break };
        let before = (*pointers.context).rip;
        let answer = f(pointers);
        trace::event(|| {
            let after = (*pointers.context).rip;
            let moved = if after == before { String::new() } else { format!(", now at {}", loader::describe(after as usize)) };
            format!("handler {} for {:#x} answers {answer}{moved}", loader::describe(f as usize), (*pointers.record).code)
        });
        if answer == -1 {
            return true;
        }
    }
    false
}
unsafe extern "win64" fn AddVectoredExceptionHandler(first: u32, f: Filter) -> usize {
    add_handler(&VECTORED, first, f)
}
unsafe extern "win64" fn RemoveVectoredExceptionHandler(id: usize) -> u32 {
    remove_handler(&VECTORED, id)
}
unsafe extern "win64" fn AddVectoredContinueHandler(first: u32, f: Filter) -> usize {
    add_handler(&BEFORE_CONTINUING, first, f)
}
unsafe extern "win64" fn RemoveVectoredContinueHandler(id: usize) -> u32 {
    remove_handler(&BEFORE_CONTINUING, id)
}
unsafe extern "win64" fn RtlAddVectoredExceptionHandler(first: u32, f: Filter) -> usize {
    add_handler(&VECTORED, first, f)
}
unsafe extern "win64" fn RtlRemoveVectoredExceptionHandler(id: usize) -> u32 {
    remove_handler(&VECTORED, id)
}
unsafe extern "win64" fn RtlAddVectoredContinueHandler(first: u32, f: Filter) -> usize {
    add_handler(&BEFORE_CONTINUING, first, f)
}
unsafe extern "win64" fn RtlRemoveVectoredContinueHandler(id: usize) -> u32 {
    remove_handler(&BEFORE_CONTINUING, id)
}

// --- Second pass ---

with_caller_context!(RtlUnwindEx => unwind_to);
with_caller_context!(RtlUnwind => unwind_to);

/// Runs the cleanup code of every frame up to `target`, then continues there at `target_ip`.
unsafe extern "win64" fn unwind_to(
    start: &mut Context, target: u64, target_ip: u64, record: *mut Record, result: u64,
) -> ! {
    let mut own_record = Record::new(STATUS_UNWIND, start.rip, &[]);
    let record = if record.is_null() { &mut own_record } else { &mut *record };
    record.flags |= UNWINDING | if target == 0 { EXIT_UNWIND } else { 0 };

    let mut current = *start;
    let Some(done) = cross_bridge(&mut current) else { broken(target) };
    // Lives outside of the loop, since a nested pass looks at the scope index.
    let mut dispatcher: Dispatcher = std::mem::zeroed();
    dispatcher.scope_index = done;
    let _bridge = Bridge::new(&current, &raw const dispatcher.scope_index);
    loop {
        let pc = current.rip;
        let function = find_function(pc as usize);
        let base = image_base(pc as usize);
        let mut caller = current;
        let frame = unwind_frame(HAS_UNWIND_HANDLER, base, pc as usize, function, &mut caller, None);
        let last = frame.establisher == target;
        if target != 0 && frame.establisher > target {
            broken(target);
        }
        if last {
            record.flags |= TARGET_UNWIND;
            current.regs[RAX] = result;
        }
        if frame.handler != 0 {
            dispatcher = Dispatcher {
                pc,
                image_base: base,
                function: function.map_or(std::ptr::null(), |f| f),
                establisher: frame.establisher,
                target_ip,
                context: &mut current,
                handler: frame.handler,
                handler_data: frame.handler_data,
                history: 0,
                scope_index: dispatcher.scope_index,
            };
            let handler: Handler = std::mem::transmute(frame.handler);
            handler(record, frame.establisher, &mut current, &mut dispatcher);
        }
        if last {
            record.flags &= !TARGET_UNWIND;
            current.rip = target_ip;
            if let Some(next) = consolidate(record) {
                current.rip = next;
            }
            resume(&current);
        }
        current = caller;
        let Some(done) = cross_bridge(&mut current) else { broken(target) };
        dispatcher.scope_index = done;
    }
}
/// Visual C++ runs a `catch` block this way: as a function that is called from the frame with the
/// block, before that frame continues. Its result says where. A bridge must lead to that frame,
/// since the block can throw as well.
unsafe fn consolidate(record: &Record) -> Option<u64> {
    const STATUS_UNWIND_CONSOLIDATE: u32 = 0x8000_0029;
    if record.code != STATUS_UNWIND_CONSOLIDATE || record.count == 0 {
        return None;
    }
    let block: unsafe extern "win64" fn(*const Record) -> u64 = std::mem::transmute(record.info[0]);
    Some(block(record))
}
fn broken(target: u64) -> ! {
    eprintln!("suttung: cannot unwind the stack to {target:#x}");
    std::process::exit(crate::EXIT_LOADER_ERROR)
}

pub unsafe extern "win64" fn RtlRestoreContext(context: *const Context, record: *const Record) {
    let mut context = *context;
    if let Some(record) = record.as_ref() {
        let _bridge = Bridge::new(&context, &0);
        if let Some(next) = consolidate(record) {
            context.rip = next;
        }
    }
    resume(&context)
}

// --- Tables ---

unsafe extern "win64" fn RtlLookupFunctionEntry(pc: usize, base: *mut usize, _history: usize) -> *const RuntimeFunction {
    *base = image_base(pc);
    find_function(pc).map_or(std::ptr::null(), |f| f)
}
unsafe extern "win64" fn RtlPcToFileHeader(pc: usize, base: *mut usize) -> usize {
    *base = image_base(pc);
    *base
}
unsafe extern "win64" fn RtlVirtualUnwind(
    wanted: u32, base: usize, pc: usize, function: *const RuntimeFunction, context: *mut Context,
    handler_data: *mut usize, establisher: *mut u64, pointers: *mut Pointers,
) -> usize {
    let frame = unwind_frame(wanted, base, pc, function.as_ref(), &mut *context, pointers.as_mut());
    *handler_data = frame.handler_data;
    *establisher = frame.establisher;
    frame.handler
}

// --- __try, __except and __finally ---

#[repr(C)]
struct Scope {
    begin: u32,
    end: u32,
    /// The filter or the __finally block. 1 stands for a filter that is always true.
    handler: u32,
    /// The __except block, or 0 for __finally.
    target: u32,
}

/// The handler of functions that use these keywords. Its data is a table of scopes.
unsafe extern "win64" fn __C_specific_handler(
    record: *mut Record, establisher: u64, context: *mut Context, dispatcher: *mut Dispatcher,
) -> i32 {
    let d = &mut *dispatcher;
    let base = d.image_base;
    let pc = (d.pc - base as u64) as u32;
    let count = *(d.handler_data as *const u32) as usize;
    let scopes = std::slice::from_raw_parts((d.handler_data + 4) as *const Scope, count);
    let flags = (*record).flags;
    let within = |s: &Scope, pc: u32| s.begin <= pc && pc < s.end;

    if flags & (UNWINDING | EXIT_UNWIND) == 0 {
        for scope in scopes.iter().skip(d.scope_index as usize).filter(|s| within(s, pc) && s.target != 0) {
            let mut answer = 1;
            if scope.handler != 1 {
                let filter: unsafe extern "win64" fn(*mut ExceptionPointers, u64) -> i32 =
                    std::mem::transmute(base + scope.handler as usize);
                answer = filter(&mut ExceptionPointers { record, context }, establisher);
            }
            if answer < 0 {
                return CONTINUE_EXECUTION;
            }
            if answer > 0 {
                let unwind: unsafe extern "win64" fn(u64, u64, *mut Record, u64) =
                    std::mem::transmute(RtlUnwindEx as *const ());
                let target = base as u64 + scope.target as u64;
                unwind(establisher, target, record, (*record).code as u64);
            }
        }
        return CONTINUE_SEARCH;
    }

    let target = (flags & TARGET_UNWIND != 0).then(|| (d.target_ip - base as u64) as u32);
    for (i, scope) in scopes.iter().enumerate().skip(d.scope_index as usize) {
        if !within(scope, pc) {
            continue;
        }
        // Stop at the scope where the program will continue.
        if target.is_some_and(|t| t == scope.target || (scope.target == 0 && within(scope, t))) {
            break;
        }
        if scope.target == 0 {
            d.scope_index = i as u32 + 1;
            let finally: unsafe extern "win64" fn(u8, u64) = std::mem::transmute(base + scope.handler as usize);
            finally(1, establisher);
        }
    }
    CONTINUE_SEARCH
}
