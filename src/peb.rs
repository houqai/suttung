//! The process environment block, for programs that read it instead of calling functions: the
//! parameters of the process, and lists of the loaded modules.
use crate::{kernel32, sys, watch};
use std::sync::{LazyLock, Mutex};

const PAGE: usize = 0x1000;
type Block = &'static mut [usize; PAGE / 8];

/// A page of zeros that is never freed.
fn block() -> Block {
    let at = sys::map_anon(0, PAGE, sys::PROT_READ | sys::PROT_WRITE).expect("no memory");
    unsafe { &mut *(at as *mut [usize; PAGE / 8]) }
}

struct Peb {
    address: usize,
    /// PEB_LDR_DATA
    modules: usize,
}
static PEB: LazyLock<Mutex<Peb>> = LazyLock::new(|| {
    let (peb, modules): (Block, Block) = (block(), block());
    modules[0] = 0x58 | 1 << 32; // the size, and "initialized"
    for list in LISTS {
        let head = &raw const modules[list / 8] as usize;
        modules[list / 8] = head;
        modules[list / 8 + 1] = head;
    }
    peb[0x18 / 8] = modules.as_ptr() as usize;
    peb[0x30 / 8] = 1; // the heap of the process, as in GetProcessHeap
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
    peb[0xb8 / 8] = processors;
    let (major, minor, build) = kernel32::system::VERSION;
    // The loader lock, as programs see it: a RTL_CRITICAL_SECTION that nobody owns.
    let lock = modules.as_ptr() as usize + LOADER_LOCK;
    modules[(LOADER_LOCK + 8) / 8] = u32::MAX as usize;
    peb[0x110 / 8] = lock;
    peb[0x118 / 8] = major as usize | (minor as usize) << 32;
    peb[0x120 / 8] = build as usize | 2 << 32; // the platform is Windows NT
    peb[0x2c0 / 8] = 1; // the session
    watch::add("PEB", peb.as_ptr() as usize, PAGE);
    watch::add("PEB_LDR_DATA", modules.as_ptr() as usize, PAGE);
    Mutex::new(Peb { address: peb.as_ptr() as usize, modules: modules.as_ptr() as usize })
});
/// Its place in the page of PEB_LDR_DATA.
const LOADER_LOCK: usize = 0x100;
/// Shows which thread has the loader lock, and how often. Some programs only look at that.
pub fn show_loader_lock(owner: u32, count: u32) {
    static AT: LazyLock<usize> = LazyLock::new(|| PEB.lock().unwrap().modules + LOADER_LOCK);
    let owner = if count == 0 { 0 } else { owner };
    unsafe {
        ((*AT + 8) as *mut [u32; 2]).write_volatile([count.wrapping_sub(1), count]);
        ((*AT + 0x10) as *mut usize).write_volatile(owner as usize);
    }
}
/// By the order of loading, by the place in memory, and by the order of initializing.
const LISTS: [usize; 3] = [0x10, 0x20, 0x30];

pub fn address() -> usize {
    PEB.lock().unwrap().address
}

/// UNICODE_STRING, with memory that is never freed.
fn text(text: &str) -> [usize; 2] {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let bytes = (units.len() * 2).min(0xfffe);
    [(bytes - 2) | bytes << 16, units.leak().as_ptr() as usize]
}

/// Adds a module to the lists. The first one must be the program itself.
pub fn add_module(base: usize, entry: usize, size: usize, path: &str) {
    let peb = PEB.lock().unwrap();
    let name = path.rsplit('\\').next().unwrap_or(path);
    let module = block();
    let start = module.as_ptr() as usize;
    module[0x30 / 8] = base;
    module[0x38 / 8] = entry;
    module[0x40 / 8] = size;
    module[0x48 / 8..0x58 / 8].copy_from_slice(&text(path));
    module[0x58 / 8..0x68 / 8].copy_from_slice(&text(name));
    module[0x68 / 8] = 0x4004 | 0xffff << 32; // a DLL whose entry point was called, and that stays loaded
    for (i, list) in LISTS.into_iter().enumerate() {
        let head = peb.modules + list;
        let links = start + i * 0x10;
        // Programs read without a lock, so the module only appears once it is complete.
        unsafe {
            let last = *((head + 8) as *const usize);
            module[i * 2] = head;
            module[i * 2 + 1] = last;
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            *(last as *mut usize) = links;
            *((head + 8) as *mut usize) = links;
        }
    }
    unsafe {
        let program = (peb.address + 0x10) as *mut usize;
        if *program == 0 {
            *program = base;
        }
    }
    watch::add(&format!("module entry of {name}"), start, PAGE);
}

/// RTL_USER_PROCESS_PARAMETERS. The C runtime looks at its flags before the program ends.
pub fn set_parameters(program: &str, command_line: &str, folder: &str) {
    let parameters = block();
    const NORMALIZED: usize = 1;
    parameters[0] = 0x1000 << 32 | 0x1000; // sizes
    parameters[1] = NORMALIZED;
    let environment: Vec<u16> = kernel32::process::environment().encode_utf16().collect();
    let folder = format!("{}\\", folder.trim_end_matches('\\'));
    for (at, value) in [(0x38, folder.as_str()), (0x60, program), (0x70, command_line), (0xb0, program)] {
        parameters[at / 8..at / 8 + 2].copy_from_slice(&text(value));
    }
    parameters[0x3f0 / 8] = environment.len() * 2;
    parameters[0x80 / 8] = environment.leak().as_ptr() as usize;
    watch::add("process parameters", parameters.as_ptr() as usize, PAGE);
    unsafe { *((address() + 0x20) as *mut usize) = parameters.as_ptr() as usize };
}
