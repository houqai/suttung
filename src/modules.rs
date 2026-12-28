//! Built-in replacements for Windows DLLs and lookup of their functions.
use crate::{exceptions, gdi32, kernel32, locks, sync, thread, ucrt, user32};

pub type Handle = usize;

/// Lists the exported functions of a module, and generates `lookup(name)`.
///
/// Programs get a short piece of code that notes the stack pointer and jumps to the function,
/// see `thread::returns`. Functions that use their own return address, such as setjmp, need
/// it unchanged: they are listed after `raw:` and note a 0.
macro_rules! api {
    (raw: $($f:ident)*) => { $crate::modules::api! { @ "and qword ptr [r11 + {entry}], 0"; lookup: $($f)* } };
    ($lookup:ident: $($f:ident)*) => { $crate::modules::api! { @ "mov [r11 + {entry}], rsp"; $lookup: $($f)* } };
    ($($f:ident)*) => { $crate::modules::api! { lookup: $($f)* } };
    (@ $note:literal; $lookup:ident: $($f:ident)*) => {
        pub fn $lookup(name: &str) -> Option<usize> {
            match name {
                $(stringify!($f) => {
                    #[unsafe(naked)]
                    unsafe extern "win64" fn from_program() {
                        std::arch::naked_asm!(
                            "mov r11, gs:[0x30]", // the TEB
                            $note,
                            "jmp {function}",
                            entry = const $crate::thread::returns::ENTRY_OFFSET,
                            function = sym $f,
                        )
                    }
                    Some(from_program as *const () as usize)
                })*
                _ => None,
            }
        }
    };
}
pub(crate) use api;

#[derive(Clone, Copy)]
pub enum Module {
    Kernel32 = 0x7ff0_0000,
    Ucrt = 0x7ff1_0000,
    User32 = 0x7ff2_0000,
    Gdi32 = 0x7ff3_0000,
    Winmm = 0x7ff4_0000,
}

impl Module {
    pub fn by_name(dll: &str) -> Option<Module> {
        let dll = dll.to_ascii_lowercase();
        // A path counts only if it points to the Windows directory.
        let dll = match dll.rsplit_once(['\\', '/']) {
            Some((dir, file)) if dir.starts_with("c:\\windows") => file,
            _ => &dll,
        };
        let dll = dll.strip_suffix(".dll").unwrap_or(dll);
        match dll {
            "kernel32" | "kernelbase" | "ntdll" => Some(Module::Kernel32),
            "ucrtbase" => Some(Module::Ucrt),
            "user32" => Some(Module::User32),
            "gdi32" | "gdi32full" | "msimg32" => Some(Module::Gdi32),
            "winmm" => Some(Module::Winmm),
            _ if dll.starts_with("api-ms-win-core-") => Some(Module::Kernel32),
            _ if dll.starts_with("api-ms-win-crt-") => Some(Module::Ucrt),
            _ => None,
        }
    }
    pub fn by_handle(h: Handle) -> Option<Module> {
        [Module::Kernel32, Module::Ucrt, Module::User32, Module::Gdi32, Module::Winmm].into_iter().find(|m| *m as Handle == h)
    }
    pub fn file_name(self) -> &'static str {
        match self {
            Module::Kernel32 => "kernel32.dll",
            Module::Ucrt => "ucrtbase.dll",
            Module::User32 => "user32.dll",
            Module::Gdi32 => "gdi32.dll",
            Module::Winmm => "winmm.dll",
        }
    }
    pub fn lookup(self, symbol: &str) -> Option<usize> {
        match self {
            Module::Kernel32 => kernel32::lookup(symbol)
                .or_else(|| sync::lookup(symbol))
                .or_else(|| locks::lookup(symbol))
                .or_else(|| thread::lookup(symbol))
                .or_else(|| exceptions::lookup(symbol)),
            Module::User32 => user32::lookup(symbol),
            Module::Gdi32 => gdi32::lookup(symbol),
            Module::Winmm => symbol.starts_with("time").then(|| kernel32::lookup(symbol)).flatten(),
            Module::Ucrt => ucrt::lookup(symbol).or_else(|| exceptions::lookup(symbol)),
        }
    }
}
