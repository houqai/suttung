//! What msvcrt.dll only has in programs of 32 bits: exceptions of Visual C++, which keep a list of handlers on the
//! stack, `setjmp`, and functions with parameters in registers.
//!
//! A function with handlers has a record on its stack, which ends with the number of the current block. Filters,
//! cleaning up and catch blocks are small functions of the compiler that find the variables through EBP.
use super::block;
use super::exceptions::{self, Context, Record, EXIT_UNWIND, UNWINDING};
use narrow::gate;
use narrow::Slot;
use std::cell::RefCell;
use std::sync::OnceLock;

const CONTINUE_EXECUTION: u64 = 0;
const CONTINUE_SEARCH: u64 = 1;

/// The address for the program, if it has 32 bits.
pub fn lookup(name: &str) -> Option<usize> {
    if !narrow::is_on() {
        return None;
    }
    if let Some((_, at)) = code().iter().find(|(known, _)| *known == name) {
        return Some(*at);
    }
    let (adapter, pop): (gate::Adapter, u32) = match name {
        "_except_handler3" | "_except_handler2" => return Some(structured()),
        "_global_unwind2" => (global_unwind, 0),
        "_local_unwind2" => (local_unwind, 0),
        "_setjmp" | "_setjmp3" => (set_jump, 0),
        "longjmp" => (long_jump, 0),
        "_CxxThrowException" => (throw, 8),
        _ => return None,
    };
    Some(Slot { adapter, target: 0, pop, is_float: 0 }.publish())
}

/// The handler for `__try`, which `longjmp` has to recognize.
fn structured() -> usize {
    static HANDLER: OnceLock<usize> = OnceLock::new();
    *HANDLER.get_or_init(|| Slot { adapter: structured_handler, target: 0, pop: 0, is_float: 0 }.publish())
}

/// Functions in machine code of 32 bits.
fn code() -> &'static [(&'static str, usize)] {
    static LIST: OnceLock<Vec<(&str, usize)>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut all: Vec<(&str, Vec<u8>)> = vec![
            // Rounds ST0 towards zero, into EDX:EAX.
            ("_ftol", vec![
                0x83, 0xec, 0x0c, 0xd9, 0x7c, 0x24, 0x08, 0x0f, 0xb7, 0x44, 0x24, 0x08, 0x80, 0xcc, 0x0c, 0x66, 0x89, 0x44, 0x24,
                0x0a, 0xd9, 0x6c, 0x24, 0x0a, 0xdf, 0x3c, 0x24, 0xd9, 0x6c, 0x24, 0x08, 0x8b, 0x04, 0x24, 0x8b, 0x54, 0x24, 0x04,
                0x83, 0xc4, 0x0c, 0xc3,
            ]),
            // Makes the record of a handler, whose address is in EAX, and sets EBP.
            ("_EH_prolog", vec![
                0x6a, 0xff, 0x50, 0x64, 0xa1, 0, 0, 0, 0, 0x50, 0x8b, 0x44, 0x24, 0x0c, 0x64, 0x89, 0x25, 0, 0, 0, 0, 0x89, 0x6c,
                0x24, 0x0c, 0x8d, 0x6c, 0x24, 0x0c, 0x50, 0xc3,
            ]),
            // Debug builds ask whether ESP is right.
            ("_chkesp", vec![0xc3]),
            // Ours: calls the first parameter with the second one in EBP, and keeps all registers.
            ("call with EBP", vec![
                0x55, 0x53, 0x56, 0x57, 0x8b, 0x6c, 0x24, 0x18, 0x8b, 0x44, 0x24, 0x14, 0xff, 0xd0, 0x5f, 0x5e, 0x5b, 0x5d, 0xc3,
            ]),
        ];
        // The compiler passes the description of a function in EAX. It becomes the first parameter.
        let handler = Slot { adapter: cxx_handler, target: 0, pop: 0, is_float: 0 }.publish() as u32;
        let mut with_eax = vec![0x50, 0xb8]; // push eax; mov eax, handler
        with_eax.extend(handler.to_le_bytes());
        with_eax.extend([0xff, 0xd0, 0x83, 0xc4, 0x04, 0xc3]); // call eax; add esp, 4; ret
        all.push(("__CxxFrameHandler", with_eax));
        // Functions with parameters on the stack of the floating-point unit.
        let names = [
            ("_CIacos", "acos", 1), ("_CIasin", "asin", 1), ("_CIatan", "atan", 1), ("_CIatan2", "atan2", 2), ("_CIcos", "cos", 1),
            ("_CIcosh", "cosh", 1), ("_CIexp", "exp", 1), ("_CIfmod", "fmod", 2), ("_CIlog", "log", 1), ("_CIlog10", "log10", 1),
            ("_CIpow", "pow", 2), ("_CIsin", "sin", 1), ("_CIsinh", "sinh", 1), ("_CIsqrt", "sqrt", 1), ("_CItan", "tan", 1),
            ("_CItanh", "tanh", 1),
        ];
        for (name, function, count) in names {
            let Some(target) = crate::ucrt::lookup(function) else { continue };
            let size = count * 8;
            let mut code = vec![0x83, 0xec, size]; // sub esp, size
            if count == 2 {
                code.extend([0xdd, 0x5c, 0x24, 0x08]); // fstp qword ptr [esp + 8]
            }
            code.extend([0xdd, 0x1c, 0x24, 0xb8]); // fstp qword ptr [esp]; mov eax, target
            code.extend((target as u32).to_le_bytes());
            code.extend([0xff, 0xd0, 0x83, 0xc4, size, 0xc3]); // call eax; add esp, size; ret
            all.push((name, code));
        }
        const SIZE: usize = 64;
        let page = gate::code_page(|_| {
            all.iter().flat_map(|(_, code)| {
                let mut code = code.clone();
                code.resize(SIZE, 0xcc);
                code
            }).collect()
        });
        let mut list: Vec<_> = all.iter().enumerate().map(|(i, (name, _))| (*name, page + i * SIZE)).collect();
        for (more, same) in [
            ("_ftol2", "_ftol"), ("_ftol2_sse", "_ftol"), ("_ftol2_sse_excpt", "_ftol"),
            ("__CxxFrameHandler2", "__CxxFrameHandler"), ("__CxxFrameHandler3", "__CxxFrameHandler"),
        ] {
            let at = list.iter().find(|(name, _)| *name == same).unwrap().1;
            list.push((more, at));
        }
        list
    })
}
fn code_of(name: &str) -> usize {
    code().iter().find(|(known, _)| *known == name).unwrap().1
}
/// Calls a filter, a catch block or the like of a function whose variables EBP leads to.
unsafe fn call_within(function: u32, ebp: u32) -> u32 {
    static CALL: OnceLock<usize> = OnceLock::new();
    narrow::call(*CALL.get_or_init(|| code_of("call with EBP")), &[function, ebp]) as u32
}
/// Continues in a function of the program, whose handlers are in place again.
unsafe fn go_on(at: u32, ebp: u32, esp: u32) -> ! {
    forget_below(esp);
    let mut context = Context::new(&[0, 0, 0, 0, 0, 0, ebp, esp, at, 0x202], [0; 512]);
    context.flags &= !exceptions::EXTENDED;
    exceptions::resume(&context)
}

// --- __try, __except and __finally ---

/// A `__try`: the one around it, its filter, and the code after that. Without a filter it is `__finally`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Scope {
    around: i32,
    filter: u32,
    code: u32,
}
/// The record of a function with `__try`. EBP points behind it.
#[repr(C)]
struct Frame {
    next: u32,
    handler: u32,
    scopes: u32,
    level: i32,
}
impl Frame {
    unsafe fn scope(&self) -> Scope {
        *(self.scopes as usize as *const Scope).add(self.level as usize)
    }
}
/// Runs the `__finally` blocks inside of a level.
unsafe fn leave(frame: *mut Frame, until: i32) {
    while (*frame).level != -1 && (*frame).level != until {
        let scope = (*frame).scope();
        (*frame).level = scope.around;
        if scope.filter == 0 {
            call_within(scope.code, frame as u32 + 16);
        }
    }
}
unsafe extern "sysv64" fn structured_handler(_: usize, parameters: *const u32) -> u64 {
    let [record, frame, context, _] = *(parameters as *const [u32; 4]);
    let frame = frame as usize as *mut Frame;
    if (*(record as usize as *const Record)).flags & (UNWINDING | EXIT_UNWIND) != 0 {
        leave(frame, -1);
        return CONTINUE_SEARCH;
    }
    let ebp = frame as u32 + 16;
    let pointers = [record, context];
    // `GetExceptionInformation` in a filter reads this.
    *((ebp - 20) as usize as *mut u32) = pointers.as_ptr() as u32;
    let mut level = (*frame).level;
    while level != -1 {
        let scope = *((*frame).scopes as usize as *const Scope).add(level as usize);
        if scope.filter != 0 {
            let answer = call_within(scope.filter, ebp) as i32;
            if answer < 0 {
                return CONTINUE_EXECUTION;
            }
            if answer > 0 {
                exceptions::unwind_to(frame as u32, record);
                leave(frame, level);
                (*frame).level = scope.around;
                // The code loads ESP from there by itself.
                go_on(scope.code, ebp, *((ebp - 24) as usize as *const u32));
            }
        }
        level = scope.around;
    }
    CONTINUE_SEARCH
}
unsafe extern "sysv64" fn global_unwind(_: usize, parameters: *const u32) -> u64 {
    exceptions::unwind_to(*parameters, 0);
    0
}
unsafe extern "sysv64" fn local_unwind(_: usize, parameters: *const u32) -> u64 {
    leave(*parameters as usize as *mut Frame, *parameters.add(1) as i32);
    0
}

// --- setjmp ---

/// `_JUMP_BUFFER`
#[repr(C)]
struct Jump {
    /// EBP, EBX, EDI, ESI, ESP and EIP.
    registers: [u32; 6],
    handlers: u32,
    level: i32,
    cookie: u32,
    /// How to clean up in a function of C++.
    unwind: u32,
    data: [u32; 6],
}
const COOKIE: u32 = 0x5643_3230; // VC20
const NO_HANDLER: u32 = u32::MAX;
unsafe extern "sysv64" fn set_jump(_: usize, parameters: *const u32) -> u64 {
    let jump = &mut *(*parameters as usize as *mut Jump);
    let [ebx, edi, esi, ebp] = gate::saved_registers(parameters);
    jump.registers = [ebp, ebx, edi, esi, parameters as u32, *parameters.sub(1)];
    (jump.handlers, jump.level, jump.cookie, jump.unwind) = (block::handlers(), -1, COOKIE, 0);
    // Only `_setjmp3` has more parameters, and only in functions with handlers. For the older one this is harmless.
    if jump.handlers != NO_HANDLER {
        let count = *parameters.add(1);
        if (2..=8).contains(&count) {
            (jump.unwind, jump.level) = (*parameters.add(2), *parameters.add(3) as i32);
            for i in 0..count as usize - 2 {
                jump.data[i.min(5)] = *parameters.add(4 + i);
            }
        } else {
            jump.level = (*(jump.handlers as usize as *const Frame)).level;
        }
    }
    0
}
unsafe extern "sysv64" fn long_jump(_: usize, parameters: *const u32) -> u64 {
    let [buffer, value] = *(parameters as *const [u32; 2]);
    let jump = &*(buffer as usize as *const Jump);
    if jump.handlers != block::handlers() {
        exceptions::unwind_to(jump.handlers, 0);
    }
    if jump.handlers != NO_HANDLER {
        if jump.cookie == COOKIE && jump.unwind != 0 {
            narrow::call(jump.unwind as usize, &[buffer]);
        } else if (*(jump.handlers as usize as *const Frame)).handler == structured() as u32 {
            leave(jump.handlers as usize as *mut Frame, jump.level);
        }
    }
    let [ebp, ebx, edi, esi, esp, eip] = jump.registers;
    forget_below(esp);
    let mut context = Context::new(&[value.max(1), ebx, 0, 0, edi, esi, ebp, esp, eip, 0x202], [0; 512]);
    context.flags &= !exceptions::EXTENDED;
    exceptions::resume(&context)
}
// --- C++ ---

const CXX_EXCEPTION: u32 = 0xe06d_7363;
const MAGIC: std::ops::RangeInclusive<u32> = 0x1993_0520..=0x1993_0522;

/// What a function has to clean up, and which exceptions it catches.
#[repr(C)]
struct Function {
    magic: u32,
    states: i32,
    /// For each state the next one, and a function that cleans up.
    cleaning: u32,
    try_count: u32,
    tries: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Try {
    first: i32,
    last: i32,
    last_of_catches: i32,
    count: u32,
    catches: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Catch {
    flags: u32,
    kind: u32,
    /// Where the variable is, from EBP.
    variable: i32,
    code: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Thrown {
    flags: u32,
    destructor: u32,
    forward: u32,
    kinds: u32,
}
/// A type that an exception can be caught as.
#[repr(C)]
#[derive(Clone, Copy)]
struct Kind {
    flags: u32,
    kind: u32,
    /// How to get from the object to this base class: an offset, and two for virtual ones.
    member: i32,
    table: i32,
    in_table: i32,
    size: u32,
    copy: u32,
}
/// The record of a function with C++. EBP points behind it.
#[repr(C)]
struct CxxFrame {
    next: u32,
    handler: u32,
    state: i32,
}
unsafe fn at<T: Copy>(address: u32, i: usize) -> T {
    (address as usize as *const T).add(i).read_unaligned()
}

thread_local! {
    static CAUGHT: RefCell<Vec<Caught>> = const { RefCell::new(Vec::new()) };
}
/// An exception whose catch block is running.
#[derive(Clone, Copy)]
struct Caught {
    object: u32,
    /// 0 for exceptions that do not come from C++.
    description: u32,
    /// Where the stack was when the block started.
    place: u32,
    frame: u32,
    /// The ESP of the function. The block notes its own one in the record.
    esp: u32,
}
/// Ends all catch blocks below a place on the stack, which the program goes back to, and destroys their objects.
unsafe fn forget_below(esp: u32) {
    let ended: Vec<_> = CAUGHT.with_borrow_mut(|list| list.extract_if(.., |c| c.place < esp).collect());
    for (i, Caught { object, description, .. }) in ended.iter().enumerate() {
        // `throw;` passes on the same object, which then is here several times.
        let is_used = ended[i + 1..].iter().any(|c| c.object == *object)
            || CAUGHT.with_borrow(|list| list.iter().any(|c| c.object == *object));
        if *description == 0 || is_used {
            continue;
        }
        let thrown: Thrown = at(*description, 0);
        if thrown.destructor != 0 {
            gate::call_with_ecx(thrown.destructor as usize, *object, &[]);
        }
    }
}

unsafe extern "sysv64" fn throw(_: usize, parameters: *const u32) -> u64 {
    let [mut object, mut thrown] = *(parameters as *const [u32; 2]);
    if thrown == 0 {
        // `throw;` passes on what was caught last.
        match CAUGHT.with_borrow(|list| list.last().copied()) {
            Some(last) => [object, thrown] = [last.object, last.description],
            None => {
                eprintln!("suttung: throw without an exception");
                std::process::exit(3);
            }
        }
    }
    let info = [*MAGIC.start(), object, thrown];
    exceptions::raise_from(parameters, 8, CXX_EXCEPTION, &info)
}

unsafe fn clean_up(frame: *mut CxxFrame, function: &Function, until: i32) {
    while (*frame).state != until && (0..function.states).contains(&(*frame).state) {
        let [next, code]: [u32; 2] = at(function.cleaning, (*frame).state as usize);
        (*frame).state = next as i32;
        if code != 0 {
            call_within(code, frame as u32 + 12);
        }
    }
}
/// The name of a type, which follows two pointers.
unsafe fn name_of(kind: u32) -> &'static [u8] {
    std::ffi::CStr::from_ptr((kind as usize + 8) as *const _).to_bytes()
}
/// How an exception can be caught by this block. The outer None means not at all, the inner one by `...`.
unsafe fn matching(catch: &Catch, thrown: &Thrown) -> Option<Option<Kind>> {
    const CONST: u32 = 1;
    const VOLATILE: u32 = 2;
    const REFERENCE: u32 = 8;
    const BY_REFERENCE_ONLY: u32 = 2;
    if catch.kind == 0 || at::<u8>(catch.kind, 8) == 0 {
        return Some(None);
    }
    let count: u32 = at(thrown.kinds, 0);
    (0..count as usize).map(|i| at::<Kind>(at(thrown.kinds, i + 1), 0)).find(|kind| {
        (kind.kind == catch.kind || name_of(kind.kind) == name_of(catch.kind))
            && (kind.flags & BY_REFERENCE_ONLY == 0 || catch.flags & REFERENCE != 0)
            && (thrown.flags & CONST == 0 || catch.flags & CONST != 0)
            && (thrown.flags & VOLATILE == 0 || catch.flags & VOLATILE != 0)
    }).map(Some)
}
unsafe fn give_object(catch: &Catch, kind: &Kind, object: u32, ebp: u32) {
    const REFERENCE: u32 = 8;
    const IS_SIMPLE: u32 = 1;
    const HAS_VIRTUAL_BASE: u32 = 4;
    if catch.variable == 0 || at::<u8>(catch.kind, 8) == 0 {
        return;
    }
    let to = ebp.wrapping_add_signed(catch.variable);
    let adjusted = |object: u32| {
        let mut address = object.wrapping_add_signed(kind.member);
        if kind.table >= 0 {
            address = address.wrapping_add_signed(kind.table);
            let table: u32 = at(object.wrapping_add_signed(kind.table), 0);
            address = address.wrapping_add_signed(at::<i32>(table.wrapping_add_signed(kind.in_table), 0));
        }
        address
    };
    let out = to as usize as *mut u32;
    if catch.flags & REFERENCE != 0 {
        *out = adjusted(object);
    } else if kind.flags & IS_SIMPLE != 0 {
        std::ptr::copy(object as usize as *const u8, out as *mut u8, kind.size as usize);
        // A pointer to a class becomes one to its base.
        if kind.size == 4 && *out != 0 && (kind.member != 0 || kind.table >= 0) {
            *out = adjusted(*out);
        }
    } else if kind.copy == 0 {
        std::ptr::copy(adjusted(object) as usize as *const u8, out as *mut u8, kind.size as usize);
    } else if kind.flags & HAS_VIRTUAL_BASE != 0 {
        gate::call_with_ecx(kind.copy as usize, to, &[adjusted(object), 1]);
    } else {
        gate::call_with_ecx(kind.copy as usize, to, &[adjusted(object)]);
    }
}
unsafe extern "sysv64" fn cxx_handler(_: usize, parameters: *const u32) -> u64 {
    // The description of the function came first, and then the address that the handler returns to.
    let [function, _, record, frame, _, _] = *(parameters as *const [u32; 6]);
    let function = &*(function as usize as *const Function);
    let given = &*(record as usize as *const Record);
    let frame = frame as usize as *mut CxxFrame;
    if given.flags & (UNWINDING | EXIT_UNWIND) != 0 {
        clean_up(frame, function, -1);
        return CONTINUE_SEARCH;
    }
    let (state, ebp) = ((*frame).state, frame as u32 + 12);
    let is_cxx = given.code == CXX_EXCEPTION && given.info[2] != 0 && MAGIC.contains(&given.info[0]);
    let (object, description) = (given.info[1], given.info[2]);
    let thrown: Option<Thrown> = is_cxx.then(|| at(description, 0));
    for i in 0..function.try_count as usize {
        let block: Try = at(function.tries, i);
        if !(block.first..=block.last).contains(&state) {
            continue;
        }
        for j in 0..block.count as usize {
            let catch: Catch = at(block.catches, j);
            // Without an object only `...` catches, and since Visual C++ 2005 not even that by default.
            const ONLY_CXX: u32 = 1;
            let has_options = function.magic >= 0x1993_0522;
            let found = match &thrown {
                Some(thrown) => matching(&catch, thrown),
                None if has_options && at::<u32>(function as *const _ as u32, 8) & ONLY_CXX != 0 => None,
                None => (catch.kind == 0).then_some(None),
            };
            let Some(kind) = found else { continue };
            if let Some(kind) = kind {
                give_object(&catch, &kind, object, ebp);
            }
            exceptions::unwind_to(frame as u32, record);
            clean_up(frame, function, block.first);
            (*frame).state = block.last + 1;
            let saved = (ebp - 16) as usize as *mut u32;
            // Another block of the same function may have thrown this.
            let around = CAUGHT.with_borrow(|list| list.iter().find(|c| c.frame == frame as u32).map(|c| c.esp));
            let caught = Caught {
                object,
                description: if is_cxx { description } else { 0 },
                place: &raw const saved as u32,
                frame: frame as u32,
                esp: around.unwrap_or(*saved),
            };
            CAUGHT.with_borrow_mut(|list| list.push(caught));
            let next = call_within(catch.code, ebp);
            *saved = caught.esp;
            go_on(next, ebp, caught.esp);
        }
    }
    CONTINUE_SEARCH
}
