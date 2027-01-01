//! The process environment block, for programs that read it instead of calling functions: the
//! parameters of the process, and lists of the loaded modules.
use crate::{kernel32, sys, watch};
use std::sync::{LazyLock, Mutex};

const PAGE: usize = 0x1000;

/// Where the fields are. Addresses take 4 or 8 bytes, which moves everything.
struct Layout {
    word: usize,
    // PEB
    image: usize,
    modules: usize,
    parameters: usize,
    heap: usize,
    processors: usize,
    loader_lock: usize,
    version: usize,
    session: usize,
    /// PEB_LDR_DATA: the modules by the order of loading, by the place in memory, and by the order of initializing.
    lists: [usize; 3],
    // LDR_DATA_TABLE_ENTRY
    base: usize,
    path: usize,
    flags: usize,
    // RTL_USER_PROCESS_PARAMETERS
    folder: usize,
    program: usize,
    title: usize,
    environment: usize,
    environment_size: usize,
}
const WIDE: Layout = Layout {
    word: 8, image: 0x10, modules: 0x18, parameters: 0x20, heap: 0x30, processors: 0xb8, loader_lock: 0x110,
    version: 0x118, session: 0x2c0, lists: [0x10, 0x20, 0x30], base: 0x30, path: 0x48, flags: 0x68, folder: 0x38,
    program: 0x60, title: 0xb0, environment: 0x80, environment_size: 0x3f0,
};
const NARROW: Layout = Layout {
    word: 4, image: 0x08, modules: 0x0c, parameters: 0x10, heap: 0x18, processors: 0x64, loader_lock: 0xa0,
    version: 0xa4, session: 0x1d4, lists: [0x0c, 0x14, 0x1c], base: 0x18, path: 0x24, flags: 0x34, folder: 0x24,
    program: 0x38, title: 0x70, environment: 0x48, environment_size: 0x290,
};
fn layout() -> &'static Layout {
    if narrow::is_on() { &NARROW } else { &WIDE }
}

/// A page of zeros that is never freed.
#[derive(Clone, Copy)]
struct Block(usize);
impl Block {
    fn new() -> Block {
        Block(sys::map_anon(0, PAGE, sys::PROT_READ | sys::PROT_WRITE).expect("no memory"))
    }
    /// A field as wide as an address of the program.
    fn set(self, at: usize, value: usize) {
        unsafe { narrow::List((self.0 + at) as *mut usize).write(value) }
    }
    fn get(self, at: usize) -> usize {
        unsafe { narrow::List((self.0 + at) as *mut usize).read() }
    }
    fn set32(self, at: usize, value: u32) {
        unsafe { ((self.0 + at) as *mut u32).write(value) }
    }
    /// UNICODE_STRING, with memory that is never freed.
    fn set_text(self, at: usize, text: &str) {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let bytes = (units.len() * 2).min(0xfffe) as u32;
        self.set32(at, (bytes - 2) | bytes << 16);
        self.set(at + layout().word, units.leak().as_ptr() as usize);
    }
}

struct Peb {
    block: Block,
    /// PEB_LDR_DATA
    modules: Block,
}
static PEB: LazyLock<Mutex<Peb>> = LazyLock::new(|| {
    let (peb, modules, l) = (Block::new(), Block::new(), layout());
    modules.set32(0, 0x58); // the size
    modules.set32(4, 1); // it is initialized
    for list in l.lists {
        modules.set(list, modules.0 + list);
        modules.set(list + l.word, modules.0 + list);
    }
    peb.set(l.modules, modules.0);
    peb.set(l.heap, 1); // the heap of the process, as in GetProcessHeap
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
    peb.set32(l.processors, processors as u32);
    let (major, minor, build) = kernel32::system::VERSION;
    // The loader lock, as programs see it: a RTL_CRITICAL_SECTION that nobody owns.
    modules.set32(LOADER_LOCK + l.word, u32::MAX);
    peb.set(l.loader_lock, modules.0 + LOADER_LOCK);
    for (i, value) in [major, minor, build, 2].into_iter().enumerate() {
        peb.set32(l.version + i * 4, value); // the last one is the platform, Windows NT
    }
    peb.set32(l.session, 1);
    watch::add("PEB", peb.0, PAGE);
    watch::add("PEB_LDR_DATA", modules.0, PAGE);
    Mutex::new(Peb { block: peb, modules })
});
/// Its place in the page of PEB_LDR_DATA.
const LOADER_LOCK: usize = 0x100;
/// Shows which thread has the loader lock, and how often. Some programs only look at that.
pub fn show_loader_lock(owner: u32, count: u32) {
    static AT: LazyLock<usize> = LazyLock::new(|| PEB.lock().unwrap().modules.0 + LOADER_LOCK + layout().word);
    let owner = if count == 0 { 0 } else { owner };
    unsafe {
        (*AT as *mut [u32; 2]).write_volatile([count.wrapping_sub(1), count]);
        ((*AT + 8) as *mut u32).write_volatile(owner);
    }
}

pub fn address() -> usize {
    PEB.lock().unwrap().block.0
}

/// Adds a module to the lists. The first one must be the program itself.
pub fn add_module(base: usize, entry: usize, size: usize, path: &str) {
    let peb = PEB.lock().unwrap();
    let name = path.rsplit('\\').next().unwrap_or(path);
    let (module, l) = (Block::new(), layout());
    module.set(l.base, base);
    module.set(l.base + l.word, entry);
    module.set32(l.base + 2 * l.word, size as u32);
    module.set_text(l.path, path);
    module.set_text(l.path + 2 * l.word, name);
    module.set32(l.flags, 0x4004); // a DLL whose entry point was called
    module.set32(l.flags + 4, 0xffff); // it stays loaded
    for (i, list) in l.lists.into_iter().enumerate() {
        let head = peb.modules.0 + list;
        let links = module.0 + i * 2 * l.word;
        // Programs read without a lock, so the module only appears once it is complete.
        let last = peb.modules.get(list + l.word);
        module.set(i * 2 * l.word, head);
        module.set((i * 2 + 1) * l.word, last);
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        Block(last).set(0, links);
        peb.modules.set(list + l.word, links);
    }
    if peb.block.get(l.image) == 0 {
        peb.block.set(l.image, base);
    }
    watch::add(&format!("module entry of {name}"), module.0, PAGE);
}

/// RTL_USER_PROCESS_PARAMETERS. The C runtime looks at its flags before the program ends.
pub fn set_parameters(program: &str, command_line: &str, folder: &str) {
    let (parameters, l) = (Block::new(), layout());
    const NORMALIZED: u32 = 1;
    for (at, value) in [(0, 0x1000), (4, 0x1000), (8, NORMALIZED)] {
        parameters.set32(at, value);
    }
    let environment: Vec<u16> = kernel32::process::environment().encode_utf16().collect();
    let folder = format!("{}\\", folder.trim_end_matches('\\'));
    let command_line_at = l.program + 2 * l.word;
    for (at, value) in [(l.folder, folder.as_str()), (l.program, program), (command_line_at, command_line), (l.title, program)] {
        parameters.set_text(at, value);
    }
    parameters.set(l.environment_size, environment.len() * 2);
    parameters.set(l.environment, environment.leak().as_ptr() as usize);
    watch::add("process parameters", parameters.0, PAGE);
    PEB.lock().unwrap().block.set(l.parameters, parameters.0);
}
