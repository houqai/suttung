//! Threads and their per-thread data: TEB, TLS and the thread id.
//!
//! Windows code finds the TEB through the GS register. macOS keeps its own
//! per-thread data there, but leaves gs:0x30 (TEB self pointer) and gs:0x58
//! (TLS array) free for Windows compatibility. We also take gs:0x60 (PEB).
//! Fibers share gs:0x20 with macOS and restore it for calls into system frameworks.
#![allow(non_snake_case)]
pub mod breakpoints;
pub mod fibers;
pub mod fls;
mod next;
pub use next::{original, Here};
pub mod returns;
mod stack;

use crate::exceptions::context::{restore, Context, Registers, RAX, RBX, RCX, RDX, RSP};
use crate::exceptions::signals::{self, SIGUSR1};
use crate::kernel32::{command_line, fail, str_w, system::current_directory, Bool};
use crate::loader::{self, Tls};
use crate::modules::{api, Handle, Module};
use crate::sync::{self, objects, Kind, Object};
use crate::{peb, sys, watch, x86};
use narrow::types::Callback;
use std::arch::asm;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_SIGNAL_REFUSED: u32 = 156;
const STILL_ACTIVE: u32 = 259;

api! {
    CreateThread ExitThread FreeLibraryAndExitThread GetExitCodeThread GetCurrentThreadId GetThreadId ResumeThread SuspendThread
    SetThreadPriority GetThreadPriority SwitchToThread
    TlsAlloc TlsFree TlsGetValue TlsSetValue
}

/// What every new thread needs to know about the program.
struct Program {
    stack_size: usize,
    peb: usize,
}
static PROGRAM: OnceLock<Program> = OnceLock::new();
fn program() -> &'static Program {
    PROGRAM.get().expect("thread::start_main was not called")
}

/// Threads that have not ended. The process ends with the last one.
static ALIVE: AtomicU32 = AtomicU32::new(0);
/// Thread ids are multiples of 4, as on Windows.
static NEXT_ID: AtomicU32 = AtomicU32::new(MAIN_THREAD);
const MAIN_THREAD: u32 = 4;

/// Memory that Windows code reaches through GS.
#[repr(align(0x1000))]
struct TebBlock([usize; TEB_SIZE / 8]);
/// Values of `TlsAlloc`: the first 64, a pointer to the others, and our place for those.
const TEB_SLOTS: usize = 0x1480;
const TEB_MORE_SLOTS_POINTER: usize = 0x1780;
const TEB_MORE_SLOTS: usize = 0x2000;
const TEB_SIZE: usize = TEB_MORE_SLOTS + 1024 * 8;
type Teb = Box<TebBlock>;

/// The thread-local variables of all modules for all threads. A DLL may be loaded while
/// threads are running, and then each of them needs memory for its variables.
struct TlsState {
    modules: Vec<Tls>,
    threads: Vec<ThreadTls>,
}
struct ThreadTls {
    id: u32,
    /// Pointers to `data`, by the index of the module. The program reads them without a lock.
    /// They are as wide as an address of the program.
    slots: Box<[AtomicUsize; TLS_MODULES]>,
    data: Vec<Vec<u128>>, // for the alignment
}
/// Some games consist of hundreds of DLLs, and each may have variables of threads.
const TLS_MODULES: usize = 4096;
static TLS: Mutex<TlsState> = Mutex::new(TlsState { modules: Vec::new(), threads: Vec::new() });

impl ThreadTls {
    fn add(&mut self, tls: &Tls) {
        let mut data = vec![0u128; (tls.len + tls.zero_fill).div_ceil(16).max(1)];
        let start = data.as_mut_ptr() as *mut u8;
        unsafe { std::ptr::copy_nonoverlapping(tls.start as *const u8, start, tls.len) };
        if narrow::is_on() {
            let slots = self.slots.as_ptr().cast::<AtomicU32>();
            unsafe { (*slots.add(self.data.len())).store(start as u32, SeqCst) };
        } else {
            self.slots[self.data.len()].store(start as usize, SeqCst);
        }
        self.data.push(data);
    }
}
/// Gives a new module its index, and all threads the memory for its variables.
pub fn add_tls(tls: Tls) -> Result<(), String> {
    let mut state = TLS.lock().unwrap();
    if state.modules.len() == TLS_MODULES {
        return Err("too many DLLs with thread-local variables".into());
    }
    unsafe { (tls.index_at as *mut u32).write_unaligned(state.modules.len() as u32) };
    state.threads.iter_mut().for_each(|t| t.add(&tls));
    state.modules.push(tls);
    Ok(())
}
/// Returns the address of the slots for the current thread.
fn attach_tls(id: u32) -> usize {
    let mut state = TLS.lock().unwrap();
    let mut thread = ThreadTls { id, slots: Box::new([const { AtomicUsize::new(0) }; TLS_MODULES]), data: Vec::new() };
    state.modules.iter().for_each(|tls| thread.add(tls));
    let slots = thread.slots.as_ptr() as usize;
    state.threads.push(thread);
    slots
}

thread_local! {
    static ID: Cell<u32> = const { Cell::new(0) };
    static OBJECT: RefCell<Option<Arc<Object>>> = const { RefCell::new(None) };
    static CONTROL: RefCell<Option<Arc<Control>>> = const { RefCell::new(None) };
    static STACK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static TEB: RefCell<Option<Teb>> = const { RefCell::new(None) };
}

pub fn current_id() -> u32 {
    ID.get()
}
pub fn current_object() -> Option<Arc<Object>> {
    OBJECT.with_borrow(Clone::clone)
}

/// All threads that were started. Those that nothing refers to any more are gone.
static THREADS: Mutex<Vec<(u32, Weak<Object>)>> = Mutex::new(Vec::new());
pub fn all_ids() -> Vec<u32> {
    THREADS.lock().unwrap().iter().filter(|(_, object)| object.strong_count() > 0).map(|(id, _)| *id).collect()
}
/// By thread id: the address of the TEB, whether the thread asked to be hidden from debuggers, and where it started.
static BLOCKS: Mutex<BTreeMap<u32, (usize, bool, usize)>> = Mutex::new(BTreeMap::new());
pub fn teb_of(id: u32) -> Option<usize> {
    BLOCKS.lock().unwrap().get(&id).map(|b| b.0)
}
pub fn hide(id: u32) {
    if let Some((_, hidden, _)) = BLOCKS.lock().unwrap().get_mut(&id) {
        *hidden = true;
    }
}
pub fn is_hidden(id: u32) -> bool {
    BLOCKS.lock().unwrap().get(&id).is_some_and(|(_, hidden, _)| *hidden)
}
/// The function that a thread was started with. For the first one it is the entry point of the program.
pub fn start_of(id: u32) -> Option<usize> {
    if id == MAIN_THREAD {
        return Some(loader::program().entry());
    }
    BLOCKS.lock().unwrap().get(&id).map(|b| b.2)
}
/// The address of the process environment block.
pub fn peb() -> usize {
    program().peb
}
pub fn by_id(id: u32) -> Option<Arc<Object>> {
    THREADS.lock().unwrap().iter().find(|(other, _)| *other == id)?.1.upgrade()
}

/// The lowest and the highest address of the current thread's stack.
pub fn stack_bounds() -> (usize, usize) {
    STACK.get()
}

fn new_object(suspended: bool) -> (u32, Arc<Object>, Arc<Control>) {
    let id = NEXT_ID.fetch_add(4, SeqCst);
    let control = Control::new(suspended);
    let object = Object::new(Kind::Thread { id, exit_code: None, control: control.clone() });
    let mut threads = THREADS.lock().unwrap();
    threads.retain(|(_, object)| object.strong_count() > 0);
    threads.push((id, Arc::downgrade(&object)));
    (id, object, control)
}

/// Prepares the current macOS thread to run Windows code.
/// Waits until nothing suspends it.
fn attach(id: u32, object: Arc<Object>, control: Arc<Control>, start: usize, registers: Registers) {
    ID.set(id);
    OBJECT.set(Some(object));
    CONTROL.set(Some(control.clone()));
    signals::install_stack();

    let (stack_top, stack_size) = unsafe {
        let t = sys::pthread_self();
        (sys::pthread_get_stackaddr_np(t) as usize, sys::pthread_get_stacksize_np(t))
    };
    STACK.set((stack_top - stack_size, stack_top));
    let mut teb_block: Teb = Box::new(TebBlock([0; TEB_SIZE / 8]));
    let block = &mut teb_block.0;
    let teb = block.as_ptr() as usize;
    let tls = attach_tls(id);
    block[0x08 / 8] = stack_top;
    block[0x10 / 8] = stack_top - stack_size;
    block[0x30 / 8] = teb;
    block[0x40 / 8] = std::process::id() as usize;
    block[0x48 / 8] = id as usize;
    block[0x58 / 8] = tls;
    block[0x60 / 8] = program().peb;
    block[TEB_MORE_SLOTS_POINTER / 8] = teb + TEB_MORE_SLOTS;
    TEB.set(Some(teb_block));
    // The second page is written at every call, see `returns`.
    watch::add("TEB", teb, 0x1000);
    BLOCKS.lock().unwrap().insert(id, (teb, false, start));
    unsafe {
        asm!("mov gs:[0x30], {}", in(reg) teb, options(nostack, preserves_flags));
        asm!("mov gs:[0x58], {}", in(reg) tls, options(nostack, preserves_flags));
        // macOS uses this place only for the result of `localtime`, see `WithoutPeb`.
        asm!("mov gs:[0x60], {}", in(reg) program().peb, options(nostack, preserves_flags));
    }
    if narrow::is_on() {
        let at = x86::block::attach(id, STACK.get(), tls, program().peb);
        BLOCKS.lock().unwrap().insert(id, (at, false, start));
    }
    control.start(registers);
}

/// `localtime` of macOS writes to the address in the place where Windows code looks for the PEB.
/// So this must live during calls to libraries that may call it, such as that of Steam.
/// Native libraries can also submit work to libdispatch, which reads QoS from the fiber slot.
pub struct WithoutPeb {
    peb: usize,
    _qos: fibers::HostQos,
}
thread_local! {
    static LOCALTIME: Cell<usize> = const { Cell::new(0) };
}
fn swap_peb(mut value: usize) -> usize {
    unsafe { asm!("xchg gs:[0x60], {}", inout(reg) value, options(nostack, preserves_flags)) };
    value
}
impl WithoutPeb {
    pub fn enter() -> WithoutPeb {
        WithoutPeb { _qos: fibers::host_qos(), peb: swap_peb(LOCALTIME.get()) }
    }
}
impl Drop for WithoutPeb {
    fn drop(&mut self) {
        LOCALTIME.set(swap_peb(self.peb));
    }
}

/// Starts the main thread of the program.
pub fn start_main(entry: usize, stack_size: usize) -> Result<(), String> {
    let path = loader::path_of(0).unwrap_or_default();
    let command_line = unsafe { str_w(command_line().1) };
    peb::set_parameters(&path, &command_line, &current_directory());
    let _ = PROGRAM.set(Program { stack_size, peb: peb::address() });
    let (handle, _) = spawn(0, run_program, entry, 0).ok_or("cannot create the main thread")?;
    sync::close(handle);
    Ok(())
}
unsafe extern "win64" fn run_program(entry: usize) -> u32 {
    const STATUS_DLL_INIT_FAILED: u32 = 0xc000_0142;
    if !loader::initialize() {
        eprintln!("suttung: a DLL could not be initialized");
        std::process::exit(STATUS_DLL_INIT_FAILED as i32);
    }
    // Calls that DLLs left for this thread while they were loaded run before the program does.
    sync::make_calls();
    if narrow::is_on() {
        return narrow::call(entry, &[program().peb as u32]) as u32;
    }
    let entry: extern "win64" fn(usize) -> u32 = std::mem::transmute(entry);
    entry(program().peb)
}

/// Ends the process in the ordinary way.
pub fn exit_process(code: u32) -> ! {
    loader::finish();
    unsafe { fibers::restore_gs() };
    Module::remove_files();
    crate::registry::save();
    // Steam's native thread-local destructors can fault after Windows DLLs have detached.
    if crate::steam::is_loaded() {
        unsafe { sys::_exit(code as i32) }
    }
    std::process::exit(code as i32)
}

pub type Start =unsafe extern "win64" fn(usize) -> u32;
struct NewThread {
    id: u32,
    object: Arc<Object>,
    control: Arc<Control>,
    start: Start,
    argument: usize,
}

pub const CREATE_SUSPENDED: u32 = 4;
/// Creates a thread and returns its handle and id. The flags are those of `CreateThread`.
pub fn spawn(stack_size: usize, start: Start, argument: usize, flags: u32) -> Option<(Handle, u32)> {
    const STACK_SIZE_IS_A_RESERVATION: u32 = 0x1_0000;
    const MEGABYTE: usize = 1 << 20;
    // Our own functions need room too, more than the smallest Windows stacks have.
    const MIN_STACK: usize = 512 * 1024;
    let (id, object, control) = new_object(flags & CREATE_SUSPENDED != 0);
    let ready = control.clone();
    let handle = objects().add(object.clone());
    let new = Box::into_raw(Box::new(NewThread { id, object, control, start, argument }));

    // Without the flag, the size only tells how much is there at the start. The stack can grow to the size
    // that the program has in its header, or more.
    let size = match stack_size {
        0 => program().stack_size,
        n if flags & STACK_SIZE_IS_A_RESERVATION != 0 => n,
        n if n < program().stack_size => program().stack_size,
        n => n.next_multiple_of(MEGABYTE),
    };
    let size = (size.max(MIN_STACK) + 0xffff) & !0xffff;
    ALIVE.fetch_add(1, SeqCst);
    let created = unsafe {
        let mut attributes = [0u64; 8]; // pthread_attr_t is 64 bytes
        let attributes = attributes.as_mut_ptr() as *mut c_void;
        let mut thread = std::ptr::null_mut();
        const PTHREAD_CREATE_DETACHED: i32 = 2;
        sys::pthread_attr_init(attributes);
        if !narrow::is_on() {
            sys::pthread_attr_setdetachstate(attributes, PTHREAD_CREATE_DETACHED);
        }
        let ok = stack::choose(attributes, size).is_some_and(|stack| {
            let ok = sys::pthread_create(&mut thread, attributes, run, new as *mut c_void) == 0;
            if !ok {
                stack::give_back(stack);
            }
            ok
        });
        sys::pthread_attr_destroy(attributes);
        ok
    };
    if !created {
        ALIVE.fetch_sub(1, SeqCst);
        drop(unsafe { Box::from_raw(new) });
        sync::close(handle);
        return None;
    }
    // Wait until the thread has built its TEB so queries right after creation never see 0.
    ready.wait_ready();
    Some((handle, id))
}

extern "C" fn run(new: *mut c_void) -> *mut c_void {
    let NewThread { id, object, control, mut start, mut argument } = *unsafe { Box::from_raw(new as *mut NewThread) };
    let registers = first_registers(start, argument);
    attach(id, object, control.clone(), start as usize, registers);
    if let Some(new) = control.take_change() {
        if new.rip != registers.rip {
            unsafe { continue_with(&new) };
        }
        let [function, value] = first_places().map(|r| new.regs[r] as usize);
        (start, argument) = (unsafe { narrow::function_at(function) }, value);
    }
    drop(control);
    if id != MAIN_THREAD {
        loader::notify_thread(loader::THREAD_ATTACH);
        crate::sync::make_calls();
    }
    exit(unsafe { start(argument) })
}

/// Where a new thread has its function and the parameter of that.
fn first_places() -> [usize; 2] {
    if narrow::is_on() { [RAX, RBX] } else { [RCX, RDX] }
}
/// The registers of a thread that has not run any code of the program yet.
fn first_registers(start: Start, argument: usize) -> Registers {
    // Programs may push something there. Our own functions need less until the thread starts.
    const ROOM: u64 = 0x4000;
    let sp = ((Registers::here().regs[RSP] - ROOM) & !15) - 8;
    let (function, first) = if narrow::is_on() {
        let function = Some(start).address();
        (function, function)
    } else {
        (start as usize as u64, begin as *const () as u64)
    };
    let mut registers = Registers { rip: first, eflags: 0x202, is_program: true, ..Registers::default() };
    registers.regs[RSP] = sp;
    for (register, value) in first_places().into_iter().zip([function, argument as u64]) {
        registers.regs[register] = value;
    }
    registers
}
/// Windows begins all threads in a function like this. Ours only get here if a program sends them.
unsafe extern "win64" fn begin(start: Start, argument: usize) {
    exit(start(argument))
}

/// Ends the current thread, and the process if it was the last one.
pub fn exit(code: u32) -> ! {
    if ALIVE.fetch_sub(1, SeqCst) == 1 {
        exit_process(code);
    }
    {
        let _qos = fibers::host_qos();
        crate::user32::thread_ended();
    }
    fls::finish();
    loader::notify_thread(loader::THREAD_DETACH);
    unsafe { fibers::restore_gs() };
    // From here on the thread cannot be suspended.
    if let Some(control) = CONTROL.take() {
        control.end();
    }
    {
        let mut objects = objects();
        objects.abandon_mutexes(current_id());
        objects.forget_calls(current_id());
        if let Some(object) = OBJECT.take() {
            if let Kind::Thread { exit_code, .. } = &mut *object.kind() {
                *exit_code = Some(code);
            }
            objects.wake(&object);
        }
    }
    TLS.lock().unwrap().threads.retain(|t| t.id != current_id());
    BLOCKS.lock().unwrap().remove(&current_id());
    if narrow::is_on() {
        x86::block::detach();
    }
    drop(TEB.take());
    signals::remove_stack();
    stack::finished();
    unsafe {
        asm!("mov qword ptr gs:[0x60], 0", options(nostack, preserves_flags));
        sys::pthread_exit(std::ptr::null_mut())
    }
}

pub unsafe extern "win64" fn CreateThread(
    _security: usize, stack_size: usize, start: Option<Start>, argument: usize, flags: u32, id_out: *mut u32,
) -> Handle {
    let Some(start) = start else { return fail(ERROR_INVALID_PARAMETER, 0) };
    match spawn(stack_size, start, argument, flags) {
        Some((handle, id)) => {
            if !id_out.is_null() {
                *id_out = id;
            }
            handle
        }
        None => fail(ERROR_NOT_ENOUGH_MEMORY, 0),
    }
}
unsafe extern "win64" fn ExitThread(code: u32) {
    exit(code)
}
/// DLLs stay loaded, so only the thread ends.
unsafe extern "win64" fn FreeLibraryAndExitThread(_module: Handle, code: u32) {
    exit(code)
}
unsafe extern "win64" fn GetCurrentThreadId() -> u32 {
    current_id()
}

/// Reads the id and the exit code of a thread.
fn info(handle: Handle) -> Option<(u32, Option<u32>)> {
    let object = objects().get(handle);
    let found = match object.as_ref().map(|o| o.kind()).as_deref() {
        Some(Kind::Thread { id, exit_code, .. }) => Some((*id, *exit_code)),
        _ => None,
    };
    found.or_else(|| fail(ERROR_INVALID_HANDLE, None))
}
pub unsafe extern "win64" fn GetExitCodeThread(handle: Handle, out: *mut u32) -> Bool {
    let Some((_, code)) = info(handle) else { return 0 };
    *out = code.unwrap_or(STILL_ACTIVE);
    1
}
pub unsafe extern "win64" fn GetThreadId(handle: Handle) -> u32 {
    info(handle).map_or(0, |(id, _)| id)
}

// --- Suspending and priorities ---

/// Stops and continues one thread.
///
/// A thread stops at once if it is in the program's code, by means of a signal. It must not
/// stop in our code, where it may hold locks that others need. There it goes on until it
/// returns to the program, or counts as stopped while it is `Blocking`.
pub struct Control {
    /// Set once the thread will stop on its return to the program.
    armed: AtomicBool,
    state: Mutex<ControlState>,
    changed: Condvar,
    breakpoints: breakpoints::Breakpoints,
}
struct ControlState {
    suspend_count: u32,
    priority: i32,
    /// The thread is still in the class that it started with, and not below normal.
    in_class: bool,
    place: Place,
    /// The pthread_t while the thread runs.
    pthread: usize,
    /// From the last time when it stopped, or was about to.
    registers: Option<Registers>,
    /// What the thread continues with when it comes back from our code, see `SetThreadContext`.
    change: Option<Registers>,
    /// The stack pointer that was reported before the last change of a thread in our code.
    left_from: Option<u64>,
}
#[derive(PartialEq)]
enum Place {
    Running,
    /// Will not enter the program's code while the suspend count is above 0.
    Held,
    Ended,
}

impl Control {
    fn new(suspended: bool) -> Arc<Control> {
        let suspend_count = suspended as u32;
        let state = ControlState {
            suspend_count, priority: 0, in_class: true, place: Place::Held, pthread: 0, registers: None, change: None,
            left_from: None,
        };
        let breakpoints = breakpoints::Breakpoints::default();
        Arc::new(Control { armed: AtomicBool::new(false), state: Mutex::new(state), changed: Condvar::new(), breakpoints })
    }
    /// Called by the thread itself. Returns once nothing suspends it, and whether it has to continue elsewhere.
    fn leave_hold(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        while state.suspend_count > 0 {
            state = self.changed.wait(state).unwrap();
        }
        state.place = Place::Running;
        state.change.is_some()
    }
    fn take_change(&self) -> Option<Registers> {
        self.state.lock().unwrap().change.take()
    }
    fn hold(&self, registers: Registers) {
        let mut state = self.state.lock().unwrap();
        (state.place, state.registers) = (Place::Held, Some(registers));
        drop(state);
        self.changed.notify_all();
    }
    fn start(&self, registers: Registers) {
        let mut state = self.state.lock().unwrap();
        state.registers = Some(registers);
        state.pthread = unsafe { sys::pthread_self() } as usize;
        // A picture waits for nearly all threads of a game, so they belong on the fast cores.
        const USER_INTERACTIVE: u32 = 0x21;
        unsafe { sys::pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
        state.apply_priority();
        drop(state);
        self.changed.notify_all();
        self.leave_hold();
        if self.breakpoints.read() != [0; 6] {
            self.breakpoints.apply(unsafe { sys::pthread_self() } as usize);
        }
    }
    fn wait_ready(&self) {
        let mut state = self.state.lock().unwrap();
        while state.pthread == 0 && state.place != Place::Ended {
            state = self.changed.wait(state).unwrap();
        }
    }
    fn end(&self) {
        self.state.lock().unwrap().place = Place::Ended;
        self.changed.notify_all();
    }

    /// Returns the previous suspend count once the thread has stopped.
    fn suspend(&self) -> Result<u32, u32> {
        /// How long to wait for a thread that will stop on its return. It may be reading from a terminal.
        const PATIENCE: Duration = Duration::from_millis(50);
        const LONG_PATIENCE: Duration = Duration::from_secs(2);
        const MAXIMUM_SUSPEND_COUNT: u32 = 127;
        let start = Instant::now();
        let mut state = self.state.lock().unwrap();
        let previous = state.suspend_count;
        if previous >= MAXIMUM_SUSPEND_COUNT {
            return Err(ERROR_SIGNAL_REFUSED);
        }
        state.suspend_count += 1;
        while state.place == Place::Running {
            if start.elapsed() > PATIENCE && self.armed.load(SeqCst) {
                return Ok(previous);
            }
            if start.elapsed() > LONG_PATIENCE {
                state.suspend_count -= 1;
                self.changed.notify_all();
                return Err(ERROR_ACCESS_DENIED);
            }
            unsafe { sys::pthread_kill(state.pthread as *mut c_void, SIGUSR1) };
            state = self.changed.wait_timeout(state, Duration::from_millis(1)).unwrap().0;
        }
        match state.place {
            Place::Ended => Err(ERROR_ACCESS_DENIED),
            _ => Ok(previous),
        }
    }
    fn resume(&self) -> u32 {
        let mut state = self.state.lock().unwrap();
        let previous = state.suspend_count;
        state.suspend_count = previous.saturating_sub(1);
        self.changed.notify_all();
        previous
    }
}
impl ControlState {
    /// Windows priorities are relative to the process, macOS ones go from 15 to 47.
    fn apply_priority(&mut self) {
        const SCHED_OTHER: i32 = 1;
        // The class is already as high as it gets, and a number takes the thread out of it.
        if self.in_class && self.priority >= 0 {
            return;
        }
        let priority = match self.priority {
            -15 => 15, // THREAD_PRIORITY_IDLE
            15 => 47,  // THREAD_PRIORITY_TIME_CRITICAL
            relative => 31 + relative * 5,
        };
        if self.pthread != 0 && self.place != Place::Ended {
            self.in_class = false;
            let param = sys::SchedParam { priority, opaque: [0; 4] };
            unsafe { sys::pthread_setschedparam(self.pthread as *mut c_void, SCHED_OTHER, &param) };
        }
    }
}

/// Marks the current thread as waiting in our code, without any lock that others need.
/// Dropping it waits until the thread is no longer suspended.
pub struct Blocking(Option<Arc<Control>>);
impl Blocking {
    /// A part of the function that waits, see `Registers::here`.
    #[inline(always)]
    pub fn enter() -> Blocking {
        let control = CONTROL.with_borrow(Clone::clone);
        let registers = Registers::here();
        if let Some(control) = &control {
            control.hold(registers);
        }
        Blocking(control)
    }
}
impl Drop for Blocking {
    fn drop(&mut self) {
        if let Some(control) = &self.0 {
            if control.leave_hold() {
                change_on_return(control);
            }
        }
    }
}
/// Call it right before the program continues. If there is a result, it has to continue with that.
#[must_use]
pub fn stop_if_suspended() -> Option<Registers> {
    let control = CONTROL.with_borrow(Clone::clone)?;
    if control.armed.swap(false, SeqCst) && narrow::is_on() {
        narrow::gate::WANTS_RETURN.fetch_sub(1, SeqCst);
    }
    control.hold(Registers::here());
    if control.leave_hold() { control.take_change() } else { None }
}
/// The stack pointer that was reported when the current thread was sent somewhere else.
fn left_from() -> Option<u64> {
    CONTROL.with_borrow(Clone::clone)?.state.lock().unwrap().left_from.take()
}
/// The debug registers of a thread.
pub fn debug_registers(handle: Handle) -> Option<[u64; 6]> {
    Some(control(handle)?.breakpoints.read())
}
pub fn set_debug_registers(handle: Handle, new: [u64; 6]) -> bool {
    let Some(control) = control(handle) else { return false };
    if control.breakpoints.read() == new {
        return true;
    }
    if !control.breakpoints.write(new) {
        const ERROR_NOT_SUPPORTED: u32 = 50;
        return fail(ERROR_NOT_SUPPORTED, false);
    }
    let state = control.state.lock().unwrap();
    // A thread that has not started gets them then.
    if state.place != Place::Ended {
        control.breakpoints.apply(state.pthread);
    }
    true
}
/// The thread is still in one of our functions, which has to end first.
fn change_on_return(control: &Control) {
    if narrow::is_on() {
        if !control.armed.swap(true, SeqCst) {
            narrow::gate::WANTS_RETURN.fetch_add(1, SeqCst);
        }
    } else if returns::arm(Registers::here().regs[RSP] as usize) {
        control.armed.store(true, SeqCst);
    } else {
        gunnlod::once("SetThreadContext: the thread is in a function that it cannot leave".into());
        control.take_change();
    }
}
/// Leaves our code for good, and continues the program with other registers.
pub unsafe fn continue_with(new: &Registers) -> ! {
    if narrow::is_on() {
        narrow::gate::resume(&narrowed(new));
    }
    thread_local! {
        // Not on the stack, since the program may continue right here.
        static NEXT: Cell<*mut Context> = const { Cell::new(std::ptr::null_mut()) };
    }
    if NEXT.get().is_null() {
        NEXT.set(Box::into_raw(Box::new(Context::new())));
    }
    let context = NEXT.get();
    ((*context).regs, (*context).rip, (*context).eflags) = (new.regs, new.rip, new.eflags);
    asm!("fxsave [{}]", in(reg) &raw mut (*context).fx, options(nostack));
    restore(context)
}
/// For the signal handler, after it has interrupted the program.
pub fn stop_here(registers: Registers) {
    CONTROL.with_borrow(|c| {
        if let Some(control) = c {
            if control.armed.swap(false, SeqCst) && narrow::is_on() {
                narrow::gate::WANTS_RETURN.fetch_sub(1, SeqCst);
            }
            control.hold(registers);
            control.leave_hold();
        }
    });
}
/// For the signal handler, after it has interrupted our code. The program's registers are
/// still in those, or in the stack above, and stay there until the return.
pub fn stop_on_return(registers: Registers) {
    CONTROL.with(|c| {
        // Fails if the thread is just starting or ending.
        let Ok(Some(control)) = c.try_borrow().as_deref().map(|c| c.clone()) else { return };
        if narrow::is_on() {
            // All of our functions look at this at their end.
            if let Ok(mut state) = control.state.try_lock() {
                state.registers = Some(registers);
                if !control.armed.swap(true, SeqCst) {
                    narrow::gate::WANTS_RETURN.fetch_add(1, SeqCst);
                }
            }
        } else if returns::arm(registers.regs[RSP] as usize) {
            // The interrupted code may hold the lock. Then the next signal has better luck.
            if let Ok(mut state) = control.state.try_lock() {
                state.registers = Some(registers);
                control.armed.store(true, SeqCst);
            }
        }
    });
}
/// The registers of a thread that is suspended.
pub fn registers(handle: Handle) -> Option<Registers> {
    let control = control(handle)?;
    let mut state = control.state.lock().unwrap();
    for _ in 0..1000 {
        if state.place == Place::Held || control.armed.load(SeqCst) {
            let mut found = state.registers?;
            if !found.is_program && !narrow::is_on() {
                found.rip = returns::way_back as *const () as u64;
            }
            return Some(found);
        }
        if state.place == Place::Ended || state.suspend_count == 0 {
            break;
        }
        // It has just come to the end of our code, and stops any moment.
        state = control.changed.wait_timeout(state, Duration::from_millis(1)).unwrap().0;
    }
    None
}

/// Its floating-point registers, if it was in the program's code.
pub fn floats(handle: Handle) -> Option<[u8; 512]> {
    let control = control(handle)?;
    let state = control.state.lock().unwrap();
    let machine = state.registers.filter(|_| state.place == Place::Held)?.machine;
    (machine != 0).then(|| unsafe { signals::floats(machine) })
}
/// Gives other registers to a thread that is suspended. In our code it has no floating-point registers of its own.
pub fn set_registers(handle: Handle, new: &Registers, floats: Option<&[u8; 512]>) -> bool {
    /// The flags that programs may change, and those that are always set.
    const FLAGS: u32 = 0xfd5;
    const ALWAYS: u32 = 0x202;
    let Some(control) = control(handle) else { return false };
    let mut state = control.state.lock().unwrap();
    let Some(old) = state.registers else { return fail(ERROR_ACCESS_DENIED, false) };
    let is_held = state.place == Place::Held;
    if state.suspend_count == 0 || !is_held && !control.armed.load(SeqCst) {
        return fail(ERROR_ACCESS_DENIED, false);
    }
    let machine = if is_held && old.is_program { old.machine } else { 0 };
    control.breakpoints.note_flags(new.rip, new.eflags);
    let new = Registers { eflags: new.eflags & FLAGS | ALWAYS, is_program: true, machine, ..*new };
    if !old.is_program {
        state.left_from = Some(old.regs[RSP]);
    } else if state.change.is_some() && new.rip == returns::way_back as *const () as u64 {
        // It has not left our function yet, and may stay there.
        state.change = None;
        state.registers = Some(Registers { is_program: false, ..new });
        return true;
    }
    if machine != 0 {
        unsafe { signals::change(machine, &new, floats) };
    } else {
        state.change = Some(new);
    }
    state.registers = Some(new);
    true
}

/// In the order of `gate::resume`.
fn narrowed(from: &Registers) -> [u32; 10] {
    let r = from.regs.map(|r| r as u32); // RAX, RCX, RDX, RBX, RSP, RBP, RSI, RDI
    [r[0], r[3], r[1], r[2], r[7], r[6], r[5], r[4], from.rip as u32, from.eflags]
}
/// The other way round.
pub fn widened(r: &[u32; 10]) -> Registers {
    let mut regs = [0; 16];
    for (to, from) in regs.iter_mut().zip([r[0], r[2], r[3], r[1], r[7], r[6], r[5], r[4]]) {
        *to = from.into();
    }
    Registers { regs, rip: r[8].into(), eflags: r[9], is_program: true, machine: 0 }
}
/// The same for programs of 32 bits, in the order of `gate::resume`. For a thread in one of our functions, these are
/// the registers that it continues with.
pub fn narrow_registers(handle: Handle) -> Option<[u32; 10]> {
    let found = registers(handle)?;
    if found.is_program {
        return Some(narrowed(&found));
    }
    let pthread = control(handle)?.state.lock().unwrap().pthread as *mut c_void;
    let top = unsafe { sys::pthread_get_stackaddr_np(pthread) } as usize;
    let size = unsafe { sys::pthread_get_stacksize_np(pthread) };
    let sp = found.regs[RSP] as usize;
    if sp > top || top - sp > size {
        return None;
    }
    unsafe { narrow::gate::callers_registers(sp, top) }
}

fn control(handle: Handle) -> Option<Arc<Control>> {
    let object = objects().get(handle);
    let found = match object.as_ref().map(|o| o.kind()).as_deref() {
        Some(Kind::Thread { control, .. }) => Some(control.clone()),
        _ => None,
    };
    found.or_else(|| fail(ERROR_INVALID_HANDLE, None))
}

/// Returns the previous suspend count, or -1.
pub unsafe extern "win64" fn ResumeThread(handle: Handle) -> u32 {
    if crate::kernel32::child::by_handle(handle).is_some() {
        return 1; // it runs already, see `CreateProcessW`
    }
    control(handle).map_or(u32::MAX, |c| c.resume())
}
pub unsafe extern "win64" fn SuspendThread(handle: Handle) -> u32 {
    let Some(target) = control(handle) else { return u32::MAX };
    let own = CONTROL.with_borrow(|own| own.as_ref().is_some_and(|own| Arc::ptr_eq(own, &target)));
    // A thread that suspends itself stops when `_blocking` is dropped.
    let _blocking = if own { Some(Blocking::enter()) } else { None };
    target.suspend().unwrap_or_else(|code| fail(code, u32::MAX))
}

unsafe extern "win64" fn SetThreadPriority(handle: Handle, priority: i32) -> Bool {
    let Some(control) = control(handle) else { return 0 };
    if !matches!(priority, -15 | -2..=2 | 15) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let mut state = control.state.lock().unwrap();
    state.priority = priority;
    state.apply_priority();
    1
}
unsafe extern "win64" fn GetThreadPriority(handle: Handle) -> i32 {
    const THREAD_PRIORITY_ERROR_RETURN: i32 = i32::MAX;
    control(handle).map_or(THREAD_PRIORITY_ERROR_RETURN, |c| c.state.lock().unwrap().priority)
}
unsafe extern "win64" fn SwitchToThread() -> Bool {
    std::thread::yield_now();
    1
}

// --- TlsAlloc slots ---

// The values are in the TEB, at the same places as on Windows: Mono reads them from there.

const FIRST_SLOTS: usize = 64;
const SLOTS: usize = FIRST_SLOTS + 1024;
/// Whether a slot is in use.
static USED: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

/// The place of a value in a TEB.
fn tls_value(teb: usize, index: usize) -> *const AtomicUsize {
    let offset = if index < FIRST_SLOTS { TEB_SLOTS + index * 8 } else { TEB_MORE_SLOTS + (index - FIRST_SLOTS) * 8 };
    (teb + offset) as *const AtomicUsize
}
/// The TEB of this thread, or 0 if it does not run Windows code.
fn teb() -> usize {
    let teb: usize;
    unsafe { asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, preserves_flags, readonly)) };
    teb
}

pub unsafe extern "win64" fn TlsAlloc() -> u32 {
    let free = USED.iter().position(|slot| !slot.swap(true, SeqCst));
    free.map_or_else(|| fail(ERROR_NOT_ENOUGH_MEMORY, u32::MAX), |i| i as u32)
}
pub unsafe extern "win64" fn TlsFree(index: u32) -> Bool {
    let index = index as usize;
    if !USED.get(index).is_some_and(|slot| slot.load(SeqCst)) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    // The next owner of the slot must not see old values.
    for (teb, ..) in BLOCKS.lock().unwrap().values() {
        if narrow::is_on() {
            (*x86::block::slot(*teb, index)).store(0, SeqCst);
        } else {
            (*tls_value(*teb, index)).store(0, SeqCst);
        }
    }
    USED[index].store(false, SeqCst);
    1
}
pub unsafe extern "win64" fn TlsGetValue(index: u32) -> usize {
    let index = index as usize;
    if index >= SLOTS {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if narrow::is_on() {
        let block = x86::block::current();
        let value = if block == 0 { 0 } else { (*x86::block::slot(block, index)).load(Relaxed) };
        return fail(0, narrow::types::widen(value));
    }
    let teb = teb();
    let value = if teb == 0 { 0 } else { (*tls_value(teb, index)).load(Relaxed) };
    // Zero is a valid value, so success clears the last error.
    fail(0, value)
}
pub unsafe extern "win64" fn TlsSetValue(index: u32, value: usize) -> Bool {
    let index = index as usize;
    let teb = teb();
    if index >= SLOTS || teb == 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if narrow::is_on() {
        (*x86::block::slot(x86::block::current(), index)).store(value as u32, Relaxed);
        return 1;
    }
    (*tls_value(teb, index)).store(value, Relaxed);
    1
}
