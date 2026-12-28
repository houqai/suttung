//! Built-in replacements for Windows DLLs and lookup of their functions.
use crate::{exceptions, gdi32, graphics, kernel32, locks, media, net, ole32, registry, shell, small, steam, sync, thread, ucrt, user32, winmm};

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

struct Builtin {
    /// Without ".dll". The first one is the name that programs get to see.
    names: &'static [&'static str],
    lookup: fn(&str) -> Option<usize>,
    /// Functions that programs import by number.
    ordinals: &'static [(u16, &'static str)],
}
const fn dll(names: &'static [&'static str], lookup: fn(&str) -> Option<usize>) -> Builtin {
    Builtin { names, lookup, ordinals: &[] }
}
const KERNEL32: usize = 0;
const UCRT: usize = 1;
static BUILTINS: [Builtin; 35] = [
    dll(&["kernel32", "kernelbase", "ntdll", "psapi"], |name| {
        kernel32::lookup(name)
            .or_else(|| sync::lookup(name))
            .or_else(|| locks::lookup(name))
            .or_else(|| thread::lookup(name))
            .or_else(|| exceptions::lookup(name))
    }),
    dll(&["ucrtbase", "msvcrt"], |name| ucrt::lookup(name).or_else(|| exceptions::lookup(name))),
    dll(&["user32"], user32::lookup),
    dll(&["gdi32", "gdi32full", "msimg32"], gdi32::lookup),
    dll(&["winmm"], winmm::lookup),
    dll(&["ole32", "combase"], ole32::lookup),
    Builtin { names: &["oleaut32"], lookup: ole32::lookup, ordinals: ole32::OLEAUT32_ORDINALS },
    dll(&["shell32"], shell::lookup),
    dll(&["advapi32"], |name| shell::lookup(name).or_else(|| registry::lookup(name))),
    dll(&["version"], shell::lookup),
    dll(&["setupapi", "cfgmgr32"], shell::lookup),
    dll(&["imm32"], shell::lookup),
    dll(&["comctl32"], shell::lookup),
    dll(&["d3d11"], graphics::lookup_d3d11),
    Builtin { names: &["d3d12"], lookup: graphics::lookup_d3d12, ordinals: graphics::D3D12_ORDINALS },
    dll(&["dxgi"], graphics::lookup_dxgi),
    Builtin { names: &["ws2_32", "wsock32"], lookup: net::lookup, ordinals: net::ORDINALS },
    dll(&["winhttp"], net::lookup),
    dll(&["iphlpapi"], net::lookup),
    dll(&["crypt32"], net::lookup),
    dll(&["bcrypt"], net::lookup),
    dll(&["d3d9"], small::lookup),
    dll(&["dwmapi"], small::lookup),
    dll(&["uiautomationcore"], small::lookup),
    dll(&["shlwapi"], small::lookup),
    dll(&["secur32", "sspicli", "security"], small::lookup),
    dll(&["wininet"], small::lookup),
    dll(&["avrt"], small::lookup),
    dll(&["mfplat"], media::lookup),
    dll(&["mf"], media::lookup),
    dll(&["mfplay"], media::lookup),
    dll(&["mfreadwrite"], media::lookup),
    dll(&["steamclient64"], steam::lookup),
    Builtin { names: &["dsound"], lookup: small::lookup, ordinals: small::DSOUND_ORDINALS },
    Builtin {
        names: &["xinput1_4", "xinput1_3", "xinput1_2", "xinput1_1", "xinput9_1_0"],
        lookup: small::lookup,
        ordinals: small::XINPUT_ORDINALS,
    },
];

/// A DLL of Windows that we replace: its place in the list above.
#[derive(Clone, Copy)]
pub struct Module(usize);

const FIRST_HANDLE: Handle = 0x7ff0_0000;
const HANDLE_STEP: usize = 0x1_0000;

impl Module {
    pub fn by_name(dll: &str) -> Option<Module> {
        let dll = dll.to_ascii_lowercase();
        // A path counts only if it points to the Windows directory.
        let dll = match dll.rsplit_once(['\\', '/']) {
            Some((dir, file)) if dir.starts_with("c:\\windows") => file,
            _ => &dll,
        };
        let dll = dll.strip_suffix(".dll").unwrap_or(dll);
        if dll.starts_with("api-ms-win-core-") {
            return Some(Module(KERNEL32));
        }
        if dll.starts_with("api-ms-win-crt-") {
            return Some(Module(UCRT));
        }
        BUILTINS.iter().position(|b| b.names.contains(&dll)).map(Module)
    }
    pub fn handle(self) -> Handle {
        FIRST_HANDLE + self.0 * HANDLE_STEP
    }
    pub fn by_handle(h: Handle) -> Option<Module> {
        (0..BUILTINS.len()).map(Module).find(|m| m.handle() == h)
    }
    pub fn is_c_runtime(self) -> bool {
        self.0 == UCRT
    }
    pub fn file_name(self) -> String {
        format!("{}.dll", BUILTINS[self.0].names[0])
    }
    pub fn lookup(self, symbol: &str) -> Option<usize> {
        (BUILTINS[self.0].lookup)(symbol)
    }
    pub fn lookup_ordinal(self, ordinal: u16) -> Option<usize> {
        let (_, name) = BUILTINS[self.0].ordinals.iter().find(|(n, _)| *n == ordinal)?;
        self.lookup(name)
    }
}
