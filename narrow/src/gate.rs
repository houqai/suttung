//! The way between code of 32 and of 64 bits.
//!
//! Code of 32 bits needs entries in the local descriptor table: for its code, its data, and for each thread one
//! that FS points to. The stack is the same on both sides, and so is all memory.
//!
//! Rosetta translates a page with code anew after each write to it. So all code here is written once, and what
//! differs between copies is in other pages.
use crate::low;
use std::arch::{asm, naked_asm};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicUsize, Ordering::{Relaxed, SeqCst}};
use std::sync::Mutex;

#[inline(always)]
pub fn is_on() -> bool {
    low::is_on()
}

/// The selector for code of 64 bits is the same in all processes.
const CODE_64: u16 = 0x2b;
/// Those for code and data of 32 bits.
static CODE_32: AtomicU16 = AtomicU16::new(0);
static DATA_32: AtomicU16 = AtomicU16::new(0);
/// Lower ones belong to macOS.
const FIRST_ENTRY: usize = 32;
/// Which entries threads use.
static ENTRIES: Mutex<Vec<bool>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
enum Kind {
    Code,
    Data,
    /// 4 KB from here, for FS.
    Thread(usize),
}
fn set_entry(i: usize, kind: Kind) -> u16 {
    extern "C" {
        fn i386_set_ldt(first: i32, entries: *const u64, count: i32) -> i32;
    }
    const FOR_PROGRAMS: u64 = 0xf0;
    const PAGES_OF_32_BITS: u64 = 0xc;
    const BYTES_OF_32_BITS: u64 = 0x4;
    let (base, limit, access, flags) = match kind {
        Kind::Code => (0, 0xf_ffff, FOR_PROGRAMS | 0xb, PAGES_OF_32_BITS),
        Kind::Data => (0, 0xf_ffff, FOR_PROGRAMS | 3, PAGES_OF_32_BITS),
        Kind::Thread(at) => (at as u64, 0xfff, FOR_PROGRAMS | 3, BYTES_OF_32_BITS),
    };
    let entry = limit & 0xffff | (base & 0xff_ffff) << 16 | access << 40 | (limit >> 16) << 48 | flags << 52 | (base >> 24) << 56;
    let result = unsafe { i386_set_ldt(i as i32, &entry, 1) };
    assert!(result >= 0, "macOS does not allow code of 32 bits");
    (i << 3 | 7) as u16
}

/// Must be called before anything else, and only for a program of 32 bits.
pub fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(prepare);
}
fn prepare() {
    low::start();
    CODE_32.store(set_entry(FIRST_ENTRY, Kind::Code), SeqCst);
    DATA_32.store(set_entry(FIRST_ENTRY + 1, Kind::Data), SeqCst);
    // The far jumps need addresses of 32 bits.
    let code = code_page(|page| {
        let mut code = Vec::new();
        for target in [from_program as *const () as usize, back as *const () as usize] {
            code.extend([0x49, 0xbb]); // mov r11, target
            code.extend(target.to_le_bytes());
            code.extend([0x41, 0xff, 0xe3]); // jmp r11
            code.resize(code.len().next_multiple_of(16), 0xcc);
        }
        // Where functions of the program return to. It leads to the second piece.
        code.extend(far_jump(page as u32 + 16));
        code
    });
    ENTER.store(code, SeqCst);
    RETURN.store(code + 32, SeqCst);
}
/// The address of code that leads to `from_program`, and of code that leads to `back`.
static ENTER: AtomicUsize = AtomicUsize::new(0);
static RETURN: AtomicUsize = AtomicUsize::new(0);

/// Code of 32 bits that goes on with code of 64 bits: push the selector, push the address, and a far return.
///
/// It must not be a far jump. Rosetta throws away all that it has translated when some page with code goes away, and
/// this can happen in any thread. If the target of a far jump is not there then, Rosetta translates it again as if it
/// were code of 32 bits.
fn far_jump(target: u32) -> [u8; 8] {
    let [a, b, c, d] = target.to_le_bytes();
    [0x6a, CODE_64 as u8, 0x68, a, b, c, d, 0xcb]
}

/// Whether the selector for code, from the registers of a signal, is that of 32 bits.
pub fn is_code_of_program(selector: u64) -> bool {
    selector != 0 && selector == u64::from(CODE_32.load(Relaxed))
}
pub fn code_selector() -> u16 {
    CODE_32.load(Relaxed)
}
pub fn data_selector() -> u16 {
    DATA_32.load(Relaxed)
}

pub fn code_page(contents: impl Fn(usize) -> Vec<u8>) -> usize {
    extern "C" {
        fn mprotect(a: *mut c_void, len: usize, prot: i32) -> i32;
    }
    const READ_AND_RUN: i32 = 5;
    let at = low::take(low::Place::Last(0), low::UNIT, 3).expect("no memory for code");
    let code = contents(at);
    assert!(code.len() <= low::UNIT);
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        mprotect(at as *mut c_void, low::UNIT, READ_AND_RUN);
    }
    at
}

/// Prepares the current thread. `block` is what FS shows, see the TEB of 32 bits.
pub struct Thread {
    entry: usize,
    pub selector: u16,
}
impl Thread {
    pub fn new(block: usize) -> Thread {
        let mut entries = ENTRIES.lock().unwrap();
        let i = entries.iter().position(|used| !used).unwrap_or_else(|| {
            entries.push(false);
            entries.len() - 1
        });
        entries[i] = true;
        let entry = FIRST_ENTRY + 2 + i;
        Thread { entry, selector: set_entry(entry, Kind::Thread(block)) }
    }
    /// Must run on the thread itself. Programs expect that numbers with a floating point have 53 bits.
    pub fn enter(&self) {
        let control: u16 = 0x27f;
        unsafe {
            asm!("mov ds, {0:x}", "mov es, {0:x}", "mov ss, {0:x}", "mov fs, {1:x}", "fninit", "fldcw [{2}]",
                in(reg) data_selector(), in(reg) self.selector, in(reg) &control, options(nostack));
        }
    }
}
impl Drop for Thread {
    fn drop(&mut self) {
        unsafe { asm!("mov fs, {0:x}", in(reg) 0, options(nostack, preserves_flags)) };
        ENTRIES.lock().unwrap()[self.entry - FIRST_ENTRY - 2] = false;
    }
}

// --- From the program to us ---

/// Takes the parameters from the stack of the program, calls the target, and returns the bits of the result.
pub type Adapter = unsafe extern "sysv64" fn(target: usize, parameters: *const u32) -> u64;

const STUB_SIZE: usize = 16;
/// How many slots are made at once, and where they are.
const SLOTS: usize = low::UNIT / STUB_SIZE;
static SLOT_BLOCKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A function that programs of 32 bits can call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slot {
    pub adapter: Adapter,
    pub target: usize,
    /// How many bytes of parameters the function removes from the stack.
    pub pop: u32,
    /// The result is a number with a floating point.
    pub is_float: u32,
}
impl Slot {
    /// The caller removes the parameters, as for functions of the C runtime.
    pub fn cdecl(mut self) -> Slot {
        self.pop = 0;
        self
    }
    /// Returns the address for the program. It stays forever.
    pub fn publish(self) -> usize {
        static FREE: Mutex<(usize, usize, usize)> = Mutex::new((0, 0, 0));
        const SIZE: usize = STUB_SIZE;
        const COUNT: usize = SLOTS;
        let mut free = FREE.lock().unwrap();
        if free.2 == 0 {
            let slots = low::take(low::Place::Last(0), COUNT * size_of::<Slot>(), 3).expect("no memory for functions");
            SLOT_BLOCKS.lock().unwrap().push(slots);
            let code = code_page(|_| {
                let enter = ENTER.load(SeqCst) as u32;
                (0..COUNT).flat_map(|i| {
                    let slot = (slots + i * size_of::<Slot>()) as u32;
                    // Programs that change functions look for this at the start: mov edi, edi
                    let mut stub = vec![0x8b, 0xff, 0xb8]; // mov eax, slot
                    stub.extend(slot.to_le_bytes());
                    stub.extend(far_jump(enter));
                    stub.resize(SIZE, 0xcc);
                    stub
                }).collect()
            });
            *free = (code, slots, COUNT);
        }
        let (code, slot, left) = *free;
        unsafe { (slot as *mut Slot).write(self) };
        *free = (code + SIZE, slot + size_of::<Slot>(), left - 1);
        code
    }
}
/// What a function that programs can call leads to.
pub fn slot_of(function: usize) -> Option<&'static Slot> {
    if !matches!(low::in_use(function), Some(true)) {
        return None;
    }
    unsafe {
        let code = function as *const u8;
        let bytes = std::slice::from_raw_parts(code, 15);
        let is_ours = bytes[..3] == [0x8b, 0xff, 0xb8] && bytes[7..] == far_jump(ENTER.load(SeqCst) as u32);
        is_ours.then(|| &*(code.add(3).cast::<u32>().read_unaligned() as usize as *const Slot))
    }
}

/// EBX, EDI, ESI and EBP of the program, for the adapter that got these parameters.
pub unsafe fn saved_registers(parameters: *const u32) -> [u32; 4] {
    // As `from_program` has put them there.
    let frame = (parameters as usize - 4 - 64) & !15;
    [32, 24, 16, 40].map(|at| *((frame + at) as *const u32))
}

/// The registers of the program in the frame that `from_program` has made last on a stack that stands still.
/// They are in the order of `resume`. Our functions may lose the values of EAX, ECX and EDX, which are 0 here.
pub unsafe fn callers_registers(from: usize, top: usize) -> Option<[u32; 10]> {
    let mut frame = from.next_multiple_of(16);
    while frame + 64 + 8 < top {
        let word = |offset: usize| *((frame + offset) as *const u64);
        let (sp, slot) = (word(0) as usize, word(8) as usize);
        // The stack pointer of the program is right above the frame, and the slot is one of ours.
        if sp.wrapping_sub(64) & !15 == frame && sp + 4 < top && is_slot(slot) {
            let [ebx, edi, esi, ebp] = saved_registers((sp + 4) as *const u32);
            let after = sp as u32 + 4 + (*(slot as *const Slot)).pop;
            return Some([0, ebx, 0, 0, edi, esi, ebp, after, *(sp as *const u32), 0x202]);
        }
        frame += 16;
    }
    None
}
fn is_slot(address: usize) -> bool {
    let in_block = |start: &usize| (*start..*start + SLOTS * size_of::<Slot>()).contains(&address);
    SLOT_BLOCKS.lock().unwrap().iter().any(in_block)
}

/// Something wants the current thread to call `on_return` before it goes on with the program.
pub static WANTS_RETURN: AtomicU32 = AtomicU32::new(0);
static ON_RETURN: AtomicUsize = AtomicUsize::new(0);
/// Must be set before `WANTS_RETURN` is used.
pub fn set_on_return(f: extern "sysv64" fn(*const u64)) {
    ON_RETURN.store(f as usize, SeqCst);
}

/// Continues after a far jump out of a stub. EAX has the slot, and the stack is that of the caller.
#[unsafe(naked)]
unsafe extern "sysv64" fn from_program() {
    naked_asm!(
        "mov esp, esp", // the upper half has no meaning yet
        "mov r10d, eax",
        "mov r11, rsp",
        "sub rsp, 64",
        "and rsp, -16",
        "mov [rsp], r11",
        "mov [rsp + 8], r10",
        "mov [rsp + 16], rsi",
        "mov [rsp + 24], rdi",
        "mov [rsp + 32], rbx",
        "mov [rsp + 40], rbp",
        "lea rsi, [r11 + 4]",
        "mov rdi, [r10 + 8]",
        "cld",
        "call [r10]",
        "cmp dword ptr [rip + {wants}], 0",
        "jne 4f",
        "2:",
        "mov r11, [rsp]",
        "mov r10, [rsp + 8]",
        "mov rsi, [rsp + 16]",
        "mov rdi, [rsp + 24]",
        "mov rbx, [rsp + 32]",
        "mov rbp, [rsp + 40]",
        "cmp dword ptr [r10 + 20], 0",
        "je 3f",
        "mov [rsp], rax",
        "fld qword ptr [rsp]",
        "3:",
        "mov rdx, rax",
        "shr rdx, 32",
        // The address and the selector for a far return go right below where the stack will be.
        "mov ecx, [r10 + 16]",
        "mov r8d, [r11]",
        "lea r11, [r11 + rcx - 12]",
        "mov [r11], r8",
        "movzx r8d, word ptr [rip + {code}]",
        "mov [r11 + 8], r8",
        "mov rsp, r11",
        "retfq",
        "4:",
        "mov [rsp + 48], rax",
        "mov rdi, rsp",
        "call [rip + {on_return}]",
        "mov rax, [rsp + 48]",
        "jmp 2b",
        wants = sym WANTS_RETURN,
        on_return = sym ON_RETURN,
        code = sym CODE_32,
    )
}

// --- From us to the program ---

/// Calls a function of the program. The convention does not matter: the stack is put back anyway.
/// The result has EAX in the low and EDX in the high half.
pub unsafe fn call(function: usize, parameters: &[u32]) -> u64 {
    debug_assert!(is_on());
    enter(function, parameters.as_ptr(), parameters.len(), RETURN.load(Relaxed), 0)
}
/// The same for functions that want their object in ECX.
pub unsafe fn call_with_ecx(function: usize, ecx: u32, parameters: &[u32]) -> u64 {
    enter(function, parameters.as_ptr(), parameters.len(), RETURN.load(Relaxed), ecx)
}
#[unsafe(naked)]
unsafe extern "sysv64" fn enter(function: usize, parameters: *const u32, count: usize, back: usize, ecx: u32) -> u64 {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // The program keeps EBP, and the stack is low enough to find it by that.
        "mov rbp, rsp",
        "mov r9, rdx",
        "lea rax, [rdx * 4 + 15]",
        "and rax, -16",
        "sub rsp, rax",
        "and rsp, -16",
        "mov r10, rdi",
        "mov r11, rcx",
        "mov rdi, rsp",
        "mov rcx, r9",
        "cld",
        "rep movsd",
        "mov [rsp - 4], r11d", // the return address
        "mov ecx, r8d",
        "movzx eax, word ptr [rip + {code}]",
        "lea rsp, [rsp - 20]",
        "mov [rsp], r10",
        "mov [rsp + 8], rax",
        "xor eax, eax",
        "xor edx, edx",
        "retfq",
        code = sym CODE_32,
    )
}
/// Where functions of the program arrive when they return.
#[unsafe(naked)]
unsafe extern "sysv64" fn back() {
    naked_asm!(
        "mov ebp, ebp",
        "mov rsp, rbp",
        "mov eax, eax",
        "shl rdx, 32",
        "or rax, rdx",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Leaves our code for good, and continues the program with these registers.
/// They are EAX, EBX, ECX, EDX, EDI, ESI, EBP, ESP, EIP and EFLAGS.
pub unsafe fn resume(registers: &[u32; 10]) -> ! {
    // A far return with interrupts, which also loads the flags and the stack.
    asm!(
        "mov r8, {r}",
        "movzx r9d, word ptr [rip + {data}]",
        "movzx r10d, word ptr [rip + {code}]",
        "mov eax, [r8 + 28]",
        "mov ecx, [r8 + 36]",
        "mov edx, [r8 + 32]",
        "sub rsp, 256",
        "and rsp, -16",
        "push r9",
        "push rax",
        "push rcx",
        "push r10",
        "push rdx",
        "mov eax, [r8]",
        "mov ebx, [r8 + 4]",
        "mov ecx, [r8 + 8]",
        "mov edx, [r8 + 12]",
        "mov edi, [r8 + 16]",
        "mov esi, [r8 + 20]",
        "mov ebp, [r8 + 24]",
        "iretq",
        r = in(reg) registers.as_ptr(),
        data = sym DATA_32,
        code = sym CODE_32,
        options(noreturn),
    )
}
