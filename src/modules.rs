//! Built-in replacements for Windows DLLs and lookup of their functions.
use crate::{exceptions, gdi32, graphics, kernel32, locks, ole32, shell, sync, thread, ucrt, user32, winmm};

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
    Ole32 = 0x7ff5_0000,
    Oleaut32 = 0x7ff6_0000,
    Shell32 = 0x7ff7_0000,
    Advapi32 = 0x7ff8_0000,
    Version = 0x7ff9_0000,
    Setupapi = 0x7ffa_0000,
    Imm32 = 0x7ffb_0000,
    Comctl32 = 0x7ffc_0000,
    D3d11 = 0x7ffd_0000,
    Dxgi = 0x7ffe_0000,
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
            "ole32" | "combase" => Some(Module::Ole32),
            "oleaut32" => Some(Module::Oleaut32),
            "shell32" => Some(Module::Shell32),
            "advapi32" => Some(Module::Advapi32),
            "version" => Some(Module::Version),
            "setupapi" => Some(Module::Setupapi),
            "imm32" => Some(Module::Imm32),
            "comctl32" => Some(Module::Comctl32),
            "d3d11" => Some(Module::D3d11),
            "dxgi" => Some(Module::Dxgi),
            _ if dll.starts_with("api-ms-win-core-") => Some(Module::Kernel32),
            _ if dll.starts_with("api-ms-win-crt-") => Some(Module::Ucrt),
            _ => None,
        }
    }
    pub fn by_handle(h: Handle) -> Option<Module> {
        use Module::*;
        const ALL: [Module; 15] = [
            Kernel32, Ucrt, User32, Gdi32, Winmm, Ole32, Oleaut32, Shell32, Advapi32, Version, Setupapi, Imm32, Comctl32,
            D3d11, Dxgi,
        ];
        ALL.into_iter().find(|m| *m as Handle == h)
    }
    pub fn file_name(self) -> &'static str {
        match self {
            Module::Kernel32 => "kernel32.dll",
            Module::Ucrt => "ucrtbase.dll",
            Module::User32 => "user32.dll",
            Module::Gdi32 => "gdi32.dll",
            Module::Winmm => "winmm.dll",
            Module::Ole32 => "ole32.dll",
            Module::Oleaut32 => "oleaut32.dll",
            Module::Shell32 => "shell32.dll",
            Module::Advapi32 => "advapi32.dll",
            Module::Version => "version.dll",
            Module::Setupapi => "setupapi.dll",
            Module::Imm32 => "imm32.dll",
            Module::Comctl32 => "comctl32.dll",
            Module::D3d11 => "d3d11.dll",
            Module::Dxgi => "dxgi.dll",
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
            Module::Winmm => winmm::lookup(symbol),
            Module::Ole32 | Module::Oleaut32 => ole32::lookup(symbol),
            Module::D3d11 => graphics::lookup_d3d11(symbol),
            Module::Dxgi => graphics::lookup_dxgi(symbol),
            Module::Shell32
            | Module::Advapi32
            | Module::Version
            | Module::Setupapi
            | Module::Imm32
            | Module::Comctl32 => shell::lookup(symbol),
            Module::Ucrt => ucrt::lookup(symbol).or_else(|| exceptions::lookup(symbol)),
        }
    }
}
