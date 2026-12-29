//! For looking into problems: with `SUTTUNG_TRACE`, each call of a function of ours is printed
//! with its thread, its first four arguments, and the place in the program it comes from.
//! The value is a list of names to leave out, separated by commas, such as `Sleep,TlsGetValue`.
//! With names like `+GetCursorPos`, only those are printed.
use crate::kernel32::{str_a, str_w};
use crate::loader::Symbol;
use crate::{image, loader, sys, thread};
use std::arch::naked_asm;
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

/// Returns the function itself, or code that prints the call first.
pub fn wrap(name: &str, function: usize) -> usize {
    let Some(left_out) = left_out() else { return function };
    // Names after `+` are the only ones to print.
    let mut only = left_out.iter().filter_map(|n| n.strip_prefix('+')).peekable();
    if only.peek().is_some() && !only.any(|n| n == name) {
        return function;
    }
    // These get arguments in unusual registers, or are data.
    if left_out.iter().any(|n| n == name) || name.contains("chkstk") || name.starts_with(['?', '_']) {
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
        "GetModuleHandleA" | "LoadLibraryA" | "LoadLibraryExA" | "CreateFileA" if a != 0 => str_a(a as *const i8),
        "GetModuleHandleW" | "LoadLibraryW" | "LoadLibraryExW" | "CreateFileW" if a != 0 => str_w(a as *const u16),
        _ => String::new(),
    };
    let from = loader::describe(from);
    eprintln!("{} {name}({a:#x}, {b:#x}, {c:#x}, {d:#x}) {text} from {from}", thread::current_id());
}
