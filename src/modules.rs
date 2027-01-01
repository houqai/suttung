//! Built-in replacements for Windows DLLs and lookup of their functions.
use crate::browser::rest;
use crate::facade::Facade;
use crate::{browser, exceptions, gdi32, graphics, kernel32, locks, media, mscoree, net, old, ole32, registry, security, shell, small, steam, sync, thread, ucrt, user32, winmm};
use crate::{gamepad, hashes, notices, peb, rare, trace};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::OnceLock;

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
                $(stringify!($f) if narrow::is_on() => {
                    $crate::x86::publish(stringify!($f), narrow::slot!($f), file!())
                })*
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
                "*" => {
                    $crate::modules::list(&[$(stringify!($f)),*]);
                    None
                }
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
/// These DLLs come along with some programs, whose own ones are more complete. The first one stands for all its versions.
const OFTEN_BROUGHT_ALONG: [&str; 3] = ["d3dcompiler_47", "dbghelp", "dinput8"];
/// For both kernel32 and ntdll: nobody minds functions that belong to the other one.
fn lookup_system(name: &str) -> Option<usize> {
    kernel32::lookup(name)
        .or_else(|| sync::lookup(name))
        .or_else(|| locks::lookup(name))
        .or_else(|| thread::lookup(name))
        .or_else(|| thread::fls::lookup(name))
        .or_else(|| thread::fibers::lookup(name))
        .or_else(|| exceptions::lookup(name))
        .or_else(|| notices::lookup(name))
        .or_else(|| rare::lookup_kernel(name))
        .or_else(|| browser::lookup_kernel(name))
        .or_else(|| rest::lookup_kernel(name))
        .or_else(|| crate::x86::lookup(name))
}
const NTDLL: usize = 2;
static BUILTINS: [Builtin; 70] = [
    // Few know that kernel32 has the functions for the registry too.
    dll(&["kernel32", "kernelbase", "psapi"], |name| lookup_system(name).or_else(|| registry::lookup(name))),
    dll(&["ucrtbase", "msvcrt"], |name| crate::x86::runtime::lookup(name).or_else(|| ucrt::lookup(name)).or_else(|| exceptions::lookup(name))),
    dll(&["ntdll"], lookup_system),
    dll(&["user32"], |name| user32::lookup(name).or_else(|| rare::lookup_user(name)).or_else(|| old::lookup_user(name)).or_else(|| browser::lookup_user(name)).or_else(|| rest::lookup_user(name))),
    dll(&["gdi32", "gdi32full", "msimg32"], |name| gdi32::lookup(name).or_else(|| old::lookup_gdi(name))),
    dll(&["winmm"], |name| winmm::lookup(name).or_else(|| old::lookup_media(name)).or_else(|| crate::mmio::lookup(name))),
    dll(&["ole32", "combase"], |name| ole32::lookup(name).or_else(|| old::lookup_ole(name)).or_else(|| rest::lookup_com(name))),
    Builtin { names: &["oleaut32"], lookup: |name| ole32::lookup(name).or_else(|| old::lookup_ole(name)), ordinals: ole32::OLEAUT32_ORDINALS },
    Builtin {
        names: &["shell32"],
        lookup: |name| {
            let found = shell::lookup(name).or_else(|| old::lookup_shell(name)).or_else(|| rare::lookup_shell(name));
            found.or_else(|| crate::properties::lookup(name)).or_else(|| browser::lookup_shell(name))
                .or_else(|| rest::lookup_shell(name))
        },
        ordinals: browser::SHELL32_ORDINALS,
    },
    dll(&["advapi32"], |name| shell::lookup(name).or_else(|| rare::lookup_passwords(name)).or_else(|| registry::lookup(name)).or_else(|| hashes::lookup_old(name)).or_else(|| rare::lookup_keys(name)).or_else(|| security::lookup(name)).or_else(|| browser::lookup_registry(name)).or_else(|| rest::lookup_security(name))),
    dll(&["mpr"], old::lookup_network_drives),
    dll(&["winspool.drv", "winspool"], |name| old::lookup_printers(name).or_else(|| rest::lookup_printers(name))),
    dll(&["dhcpcsvc"], rest::lookup_dhcp),
    dll(&["comdlg32", "oledlg"], old::lookup_dialogs),
    dll(&["version"], shell::lookup),
    dll(&["setupapi", "cfgmgr32"], |name| shell::lookup(name).or_else(|| crate::devices::lookup(name)).or_else(|| rare::lookup_devices(name))),
    dll(&["imm32"], |name| shell::lookup(name).or_else(|| rare::lookup_input_methods(name))),
    Builtin { names: &["comctl32"], lookup: |name| if name == "_TrackMouseEvent" { user32::lookup(name) } else { shell::lookup(name) }, ordinals: shell::COMCTL32_ORDINALS },
    dll(&["riched20", "msftedit"], small::lookup),
    dll(&["ddraw"], graphics::lookup_ddraw),
    dll(&["d3d8"], graphics::lookup_d3d8),
    dll(&["d3d9"], graphics::lookup_d3d9),
    dll(&["d3d10", "d3d10core", "d3d10_1", "d3d10_1core"], |name| graphics::lookup_d3d10(name).or_else(|| crate::hlsl::lookup(name))),
    dll(&["d3d11"], graphics::lookup_d3d11),
    Builtin { names: &["d3d12"], lookup: graphics::lookup_d3d12, ordinals: graphics::D3D12_ORDINALS },
    dll(&["dxgi"], graphics::lookup_dxgi),
    dll(
        &[
            "d3dcompiler_47", "d3dcompiler_46", "d3dcompiler_43", "d3dcompiler_42", "d3dcompiler_41", "d3dcompiler_40", "d3dcompiler_39",
            "d3dcompiler_38", "d3dcompiler_37", "d3dcompiler_36", "d3dcompiler_35", "d3dcompiler_34", "d3dcompiler_33",
        ],
        |name| graphics::lookup_compiler(name).or_else(|| crate::hlsl::lookup_compiler(name)),
    ),
    Builtin { names: &["ws2_32", "wsock32"], lookup: |name| net::lookup(name).or_else(|| browser::lookup_services(name)), ordinals: net::ORDINALS },
    dll(&["mswsock"], net::lookup),
    dll(&["mscoree"], mscoree::lookup),
    dll(&["winhttp"], net::http::lookup),
    dll(&["iphlpapi"], |name| net::lookup_adapters(name).or_else(|| rare::lookup_routes(name)).or_else(|| browser::lookup_network(name)).or_else(|| rest::lookup_network(name))),
    dll(&["crypt32"], |name| crate::crypt32::lookup(name).or_else(|| rare::lookup_certificates(name))),
    dll(&["bcrypt"], |name| hashes::lookup(name).or_else(|| crate::ciphers::lookup(name))),
    dll(&["pdh"], rare::lookup_counters),
    dll(&["faultrep"], rare::lookup_reports),
    dll(&["opengl32"], crate::opengl::lookup),
    dll(&["userenv"], browser::lookup_userenv),
    dll(&["oleacc"], browser::lookup_reading),
    dll(&["dwmapi"], small::lookup),
    dll(&["uxtheme"], small::lookup),
    dll(&["uiautomationcore"], small::lookup),
    Builtin { names: &["shlwapi"], lookup: |name| small::lookup(name).or_else(|| registry::lookup(name)).or_else(|| rare::lookup_paths(name)).or_else(|| browser::lookup_paths(name)), ordinals: small::SHLWAPI_ORDINALS },
    dll(&["dinput8"], user32::direct_input::lookup),
    dll(&["hid"], small::lookup),
    dll(&["propsys"], small::lookup),
    dll(&["dbghelp"], |name| small::lookup(name).or_else(|| rare::lookup_symbols(name))),
    dll(&["secur32", "sspicli", "security"], |name| crate::schannel::lookup(name).or_else(|| browser::lookup_names(name)).or_else(|| rest::lookup_logon(name))),
    dll(&["wininet"], small::lookup),
    dll(&["avrt"], small::lookup),
    dll(&["mfplat"], media::lookup),
    dll(&["mf"], media::lookup),
    dll(&["mfplay"], media::lookup),
    dll(&["mfreadwrite"], media::lookup),
    dll(&["steamclient64"], steam::lookup),
    dll(&["windowscodecs"], crate::wic::lookup),
    dll(&["wtsapi32"], small::lookup),
    dll(&["rpcrt4"], rare::lookup_rpc),
    dll(&["sensapi"], rare::lookup_system),
    dll(&["sfc", "sfc_os"], rare::lookup_system),
    dll(&["tbs"], rare::lookup_system),
    dll(&["netapi32"], |name| rare::lookup_network(name).or_else(|| browser::lookup_accounts(name))),
    dll(&["powrprof"], |name| rare::lookup_power(name).or_else(|| rest::lookup_power(name))),
    dll(&["wevtapi"], rare::lookup_system),
    dll(&["wintrust"], |name| crate::wintrust::lookup(name).or_else(|| rest::lookup_catalogs(name))),
    dll(&["msacm32"], old::lookup_codecs),
    dll(&["shcore"], user32::lookup_shcore),
    dll(&["dwrite"], crate::dwrite::lookup),
    Builtin { names: &["dsound"], lookup: crate::dsound::lookup, ordinals: crate::dsound::ORDINALS },
    Builtin {
        names: &["xinput1_4", "xinput1_3", "xinput1_2", "xinput1_1", "xinput9_1_0"],
        lookup: gamepad::lookup,
        ordinals: gamepad::XINPUT_ORDINALS,
    },
];

/// A DLL of Windows that we replace: its place in the list above.
#[derive(Clone, Copy)]
pub struct Module(usize);

/// What the DLLs look like in memory, for those that were needed already.
static FACADES: [OnceLock<Facade>; BUILTINS.len()] = [const { OnceLock::new() }; BUILTINS.len()];

thread_local! {
    static LISTED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}
/// Called by all lookups that are asked for the name "*".
pub fn list(names: &[&'static str]) {
    LISTED.with_borrow_mut(|all| all.extend(names));
}

fn files_folder() -> PathBuf {
    std::env::temp_dir().join(format!("suttung-dlls-{}", std::process::id()))
}

impl Module {
    fn facade(self) -> &'static Facade {
        let mut is_new = false;
        let facade = FACADES[self.0].get_or_init(|| {
            is_new = true;
            let lookup = BUILTINS[self.0].lookup;
            lookup("*");
            let mut names = LISTED.take();
            if self.0 == NTDLL {
                let second = |name: &&'static str| Some(&*format!("Zw{}", name.strip_prefix("Nt")?).leak());
                names.extend(names.iter().filter_map(second).collect::<Vec<&'static str>>());
            }
            let functions = names.into_iter().filter_map(|name| Some((name, trace::wrap(name, lookup(name)?)))).collect();
            let others = match self.0 {
                KERNEL32 => include_str!("names/kernel32.txt"),
                NTDLL => include_str!("names/ntdll.txt"),
                _ => "",
            };
            Facade::new(&self.file_name(), functions, others).expect("cannot allocate the image of a DLL")
        });
        if is_new {
            let path = format!("C:\\Windows\\System32\\{}", self.file_name());
            peb::add_module(facade.base, 0, facade.size, &path);
            notices::loaded(facade.base, facade.size, &path);
        }
        facade
    }
    /// All that were needed already.
    pub fn loaded() -> impl Iterator<Item = Module> {
        (0..BUILTINS.len()).filter(|i| FACADES[*i].get().is_some()).map(Module)
    }
    /// The function for a system call, whose code in ntdll only makes that call.
    pub fn system_call(name: &str) -> Option<usize> {
        lookup_system(name)
    }
    /// Writable Wow64PrepareForException pointer in ntdll.dll, if loaded.
    pub fn prepare_for_exception() -> Option<usize> {
        FACADES[NTDLL].get().and_then(|f| f.prepare_for_exception)
    }
    /// The start of the image that contains an address.
    pub fn containing(at: usize) -> Option<usize> {
        let mut images = FACADES.iter().filter_map(OnceLock::get);
        images.find(|f| (f.base..f.base + f.size).contains(&at)).map(|f| f.base)
    }
    pub fn size(self) -> usize {
        self.facade().size
    }
    /// Those that every process has.
    pub fn load_first() {
        Module(NTDLL).facade();
        Module(KERNEL32).facade();
    }
    pub fn by_name(dll: &str) -> Option<Module> {
        let dll = dll.to_ascii_lowercase();
        // A path counts only if it points to the Windows directory.
        let dll = match dll.rsplit_once(['\\', '/']) {
            Some((dir, file)) if dir.starts_with("c:\\windows") => file,
            _ => &dll,
        };
        let dll = dll.strip_suffix(".dll").unwrap_or(dll);
        // Sets of functions that are not in kernel32.
        const OTHER_SETS: [(&str, &str); 8] = [
            ("api-ms-win-mm-time-", "winmm"),
            ("api-ms-win-core-com-", "ole32"),
            ("api-ms-win-core-winrt-", "ole32"),
            ("api-ms-win-core-registry-", "advapi32"),
            ("api-ms-win-core-version-", "version"),
            ("api-ms-win-eventing-", "advapi32"),
            ("api-ms-win-security-", "advapi32"),
            ("api-ms-win-devices-config-", "cfgmgr32"),
        ];
        let dll = OTHER_SETS.iter().find(|(set, _)| dll.starts_with(set)).map_or(dll, |(_, name)| name);
        if dll.starts_with("api-ms-win-core-") {
            return Some(Module(KERNEL32));
        }
        if dll.starts_with("api-ms-win-crt-") {
            return Some(Module(UCRT));
        }
        BUILTINS.iter().position(|b| b.names.contains(&dll)).map(Module)
    }
    /// Some programs also read the file of a DLL. It is made when it is needed, and belongs to
    /// this process, since the functions are at other addresses in each one.
    pub fn file(self) -> Option<PathBuf> {
        let folder = files_folder();
        let path = folder.join(self.file_name());
        if !path.exists() {
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::write(&path, &self.facade().file).ok()?;
        }
        Some(path)
    }
    /// Must be called before the process ends.
    pub fn remove_files() {
        let _ = std::fs::remove_dir_all(files_folder());
    }
    pub fn is_often_brought_along(self) -> bool {
        OFTEN_BROUGHT_ALONG.contains(&BUILTINS[self.0].names[0])
    }
    pub fn handle(self) -> Handle {
        self.facade().base
    }
    pub fn by_handle(h: Handle) -> Option<Module> {
        Module::loaded().find(|m| m.handle() == h)
    }
    pub fn is_c_runtime(self) -> bool {
        self.0 == UCRT
    }
    pub fn file_name(self) -> String {
        let name = BUILTINS[self.0].names[0];
        if name.contains('.') { name.into() } else { format!("{name}.dll") }
    }
    pub fn lookup(self, symbol: &str) -> Option<usize> {
        if symbol == "*" {
            return None;
        }
        self.facade().function(symbol).or_else(|| (BUILTINS[self.0].lookup)(symbol))
    }
    pub fn lookup_ordinal(self, ordinal: u16) -> Option<usize> {
        let (_, name) = BUILTINS[self.0].ordinals.iter().find(|(n, _)| *n == ordinal)?;
        self.lookup(name)
    }
}
