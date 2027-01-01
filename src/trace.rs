//! For looking into problems: with `SUTTUNG_TRACE`, each call of a function of ours is printed
//! with its thread, its first four arguments, and the place in the program it comes from.
//! The value is a list of names to leave out, separated by commas, such as `Sleep,TlsGetValue`.
//! With names like `+GetCursorPos`, only those are printed. The methods of COM objects have names like
//! `Device::CreateHeap`, and `+Device::*` stands for all of one class. If such a method fails, its result is
//! printed too, also if it is not in the list.
use crate::kernel32::{str_a, str_w};
use crate::loader::Symbol;
use crate::{image, loader, sys, thread};
use std::arch::naked_asm;
use std::cell::RefCell;
use std::sync::OnceLock;

fn left_out() -> Option<&'static Vec<String>> {
    static LIST: OnceLock<Option<Vec<String>>> = OnceLock::new();
    LIST.get_or_init(|| Some(std::env::var("SUTTUNG_TRACE").ok()?.split(',').map(str::to_owned).collect())).as_ref()
}

/// With `SUTTUNG_MISSING`, functions that do not exist here are printed when they are needed.
/// With the value `stubs`, looking one up also returns code that reports when it is called.
/// Some programs then take another way than usual, since they think that it exists.
pub fn missing(dll: &str, symbol: Symbol) -> usize {
    let Some(value) = std::env::var_os("SUTTUNG_MISSING") else { return 0 };
    let name = match symbol {
        Symbol::Name(name) => format!("{dll}!{name}"),
        Symbol::Ordinal(n) => format!("{dll}!#{n}"),
    };
    eprintln!("suttung: missing {name} (looked up)");
    if value == "stubs" && narrow::is_on() {
        return image::missing_slot(&name);
    }
    if value == "stubs" { executable(&image::missing_stub(&name)).unwrap_or(0) } else { 0 }
}
fn executable(code: &[u8]) -> Option<usize> {
    const PAGE: usize = 0x1000;
    let at = sys::map_anon(0, PAGE, sys::PROT_READ | sys::PROT_WRITE)?;
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        sys::mprotect(at as *mut _, PAGE, sys::PROT_READ | sys::PROT_EXEC);
    }
    Some(at)
}

/// Something else that happens in a thread, such as a system call.
pub fn event(text: impl FnOnce() -> String) {
    if left_out().is_some() {
        eprintln!("{} {}", thread::current_id(), text());
    }
}

/// The same for programs of 32 bits, whose functions have a list of their parameters already.
fn wrap_slot(name: &str, function: usize) -> usize {
    let Some(left_out) = left_out() else { return function };
    let fits = |n: &str| n.strip_suffix('*').map_or(n == name, |start| name.starts_with(start));
    let mut only = left_out.iter().filter_map(|n| n.strip_prefix('+')).peekable();
    if only.peek().is_some() && !only.any(fits) || left_out.iter().any(|n| fits(n)) {
        return function;
    }
    let Some(inner) = narrow::gate::slot_of(function) else { return function };
    unsafe extern "sysv64" fn traced(target: usize, parameters: *const u32) -> u64 {
        let (name, inner) = &*(target as *const (String, narrow::Slot));
        let list = std::slice::from_raw_parts(parameters, (inner.pop / 4).clamp(1, 12) as usize);
        let from = crate::loader::describe(*parameters.sub(1) as usize);
        eprintln!("{} {name} {list:x?} from {from}", thread::current_id());
        let result = (inner.adapter)(inner.target, parameters);
        eprintln!("{} {name} = {result:#x}", thread::current_id());
        result
    }
    let target = Box::leak(Box::new((name.to_owned(), *inner))) as *const _ as usize;
    narrow::Slot { adapter: traced, target, ..*inner }.publish()
}
/// Returns the function itself, or code that prints the call first.
pub fn wrap(name: &str, function: usize) -> usize {
    if narrow::is_on() {
        return wrap_slot(name, function);
    }
    let Some(left_out) = left_out() else { return function };
    // Names after `+` are the only ones to print.
    let mut only = left_out.iter().filter_map(|n| n.strip_prefix('+')).peekable();
    if name.contains("::") {
        return wrap_method(name, function);
    }
    let fits = |n: &str| n.strip_suffix('*').map_or(n == name, |start| name.starts_with(start));
    if only.peek().is_some() && !only.any(fits) {
        return function;
    }
    // These get arguments in unusual registers, or are data.
    if left_out.iter().any(|n| fits(n)) || name.contains("chkstk") || name.starts_with(['?', '_']) {
        return function;
    }
    let name = Box::leak(Box::new(name.to_owned())) as *const String as usize;
    let mut code = Vec::new();
    code.extend([0x49, 0xbb]); // mov r11, name
    code.extend(name.to_le_bytes());
    code.extend([0x49, 0xba]); // mov r10, function
    code.extend(function.to_le_bytes());
    code.extend([0x48, 0xb8]); // mov rax, traced
    code.extend((traced as *const () as usize).to_le_bytes());
    code.extend([0xff, 0xe0]); // jmp rax
    executable(&code).unwrap_or(function)
}

/// Whether the calls of something are printed.
fn is_wanted(name: &str) -> bool {
    let Some(list) = left_out() else { return false };
    let fits = |n: &str| n.strip_suffix('*').map_or(n == name, |start| name.starts_with(start));
    let mut only = list.iter().filter_map(|n| n.strip_prefix('+')).peekable();
    if only.peek().is_some() { only.any(fits) } else { !list.iter().any(|n| fits(n)) }
}

// --- Methods of COM objects ---

struct Method {
    name: String,
    is_wanted: bool,
}
thread_local! {
    /// The methods that run now, and where they return to.
    static RUNNING: RefCell<Vec<(&'static Method, usize)>> = const { RefCell::new(Vec::new()) };
}
fn wrap_method(name: &str, function: usize) -> usize {
    let method = Box::leak(Box::new(Method { name: name.to_owned(), is_wanted: is_wanted(name) })) as *const Method;
    let mut code = Vec::new();
    code.extend([0x49, 0xbb]); // mov r11, method
    code.extend((method as usize).to_le_bytes());
    code.extend([0x49, 0xba]); // mov r10, function
    code.extend(function.to_le_bytes());
    code.extend([0x48, 0xb8]); // mov rax, traced_method
    code.extend((traced_method as *const () as usize).to_le_bytes());
    code.extend([0xff, 0xe0]); // jmp rax
    executable(&code).unwrap_or(function)
}
/// The class of the COM object of ours at an address, if its methods are traced.
pub fn class_at(at: usize) -> Option<&'static str> {
    left_out()?;
    let read = |at: usize| -> Option<usize> {
        let mut word = [0; 8];
        sys::read_memory(at, &mut word).then(|| usize::from_le_bytes(word))
    };
    // The object starts with the address of the list of methods, and each is code made by `wrap_method`.
    let code = read(read(at)?)?;
    let mut start = [0; 2];
    if !sys::read_memory(code, &mut start) || start != [0x49, 0xbb] {
        return None;
    }
    let method = unsafe { &*(read(code + 2)? as *const Method) };
    method.name.split("::").next()
}
/// Like `traced`, but the method returns to `method_returns`.
#[unsafe(naked)]
unsafe extern "win64" fn traced_method() {
    naked_asm!(
        "push r10",
        "push r9",
        "push r8",
        "push rdx",
        "push rcx",
        "sub rsp, 0x60",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "mov rcx, r11",
        "lea rdx, [rsp + 0x60]",
        "call {enter}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "add rsp, 0x60",
        "pop rcx",
        "pop rdx",
        "pop r8",
        "pop r9",
        "pop r10",
        "jmp r10",
        enter = sym enter_method,
    )
}
#[unsafe(naked)]
unsafe extern "win64" fn method_returns() {
    naked_asm!(
        "push rax", // where the real place to return to goes
        "push rax",
        "sub rsp, 0x40",
        "movups [rsp + 0x20], xmm0",
        "mov rcx, rax",
        "call {leave}",
        "mov [rsp + 0x48], rax",
        "movups xmm0, [rsp + 0x20]",
        "add rsp, 0x40",
        "pop rax",
        "ret",
        leave = sym leave_method,
    )
}
unsafe extern "win64" fn enter_method(method: &'static Method, saved: *mut [usize; 6]) {
    let from = (*saved)[5];
    if method.is_wanted {
        print(&method.name, saved);
    }
    RUNNING.with_borrow_mut(|r| r.push((method, from)));
    (*saved)[5] = method_returns as *const () as usize;
}
unsafe extern "win64" fn leave_method(result: u32) -> usize {
    let (method, from) = RUNNING.with_borrow_mut(|r| r.pop()).unwrap();
    // Others return addresses and sizes, which can look like that too.
    const FACILITIES: [u32; 5] = [0x8000, 0x8007, 0x887a, 0x887c, 0x887e];
    if FACILITIES.contains(&(result >> 16)) {
        eprintln!("{} {} fails with {result:#x} from {}", thread::current_id(), method.name, loader::describe(from));
    }
    from
}

#[unsafe(naked)]
unsafe extern "win64" fn traced() {
    naked_asm!(
        "push r10",
        "push r9",
        "push r8",
        "push rdx",
        "push rcx",
        "sub rsp, 0x60",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "mov rcx, r11",
        "lea rdx, [rsp + 0x60]",
        "call {print}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "add rsp, 0x60",
        "pop rcx",
        "pop rdx",
        "pop r8",
        "pop r9",
        "pop r10",
        "jmp r10",
        print = sym print,
    )
}
unsafe extern "win64" fn print(name: &String, saved: *const [usize; 6]) {
    let [a, b, c, d, _, from] = *saved;
    // The texts that tell the most.
    let text = match name.as_str() {
        "GetProcAddress" if b >= 0x1_0000 => str_a(b as *const i8),
        "GetModuleHandleA" | "LoadLibraryA" | "LoadLibraryExA" | "CreateFileA" | "OutputDebugStringA" if a != 0 => str_a(a as *const i8),
        "GetModuleHandleW" | "LoadLibraryW" | "LoadLibraryExW" | "CreateFileW"
        | "CreateDirectoryW" | "DeleteFileW" | "GetFileAttributesW" | "GetFileAttributesExW" | "FindFirstFileW" | "FindFirstFileExW"
        | "MoveFileW" | "MoveFileExW" | "OutputDebugStringW" if a != 0 => str_w(a as *const u16),
        _ if name.ends_with("::QueryInterface") && b != 0 => {
            // The way in which headers and registries write it.
            let id = *(b as *const [u8; 16]);
            let start = u32::from_le_bytes([id[0], id[1], id[2], id[3]]);
            format!("{start:08x}-{:02x}{:02x}", id[5], id[4])
        }
        _ => String::new(),
    };
    let from = loader::describe(from);
    eprintln!("{} {name}({a:#x}, {b:#x}, {c:#x}, {d:#x}) {text} from {from}", thread::current_id());
}
