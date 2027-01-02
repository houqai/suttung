//! The program and its DLLs: finding, loading, initializing, and looking up functions.
//!
//! Windows DLLs that we replace are in `modules`. All others are loaded from files next to
//! the program. Once loaded, a DLL stays in memory until the process ends.
use crate::image::Image;
use crate::kernel32::{fail, unix_path, windows_path};
use crate::modules::{Handle, Module};
use crate::thread::{self, Blocking};
use crate::{notices, pe, pe::Pe, peb, redist, steam, trace};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_PROC_NOT_FOUND: u32 = 127;
const ERROR_BAD_EXE_FORMAT: u32 = 193;
const ERROR_DLL_INIT_FAILED: u32 = 1114;

pub const PROCESS_DETACH: u32 = 0;
pub const PROCESS_ATTACH: u32 = 1;
pub const THREAD_ATTACH: u32 = 2;
pub const THREAD_DETACH: u32 = 3;

/// Thread-local variables of one module: initial data and functions to call.
pub struct Tls {
    pub start: usize,
    pub len: usize,
    pub zero_fill: usize,
    pub callbacks: Vec<usize>,
    /// Where the module wants to find its index.
    pub index_at: usize,
}

/// A program or DLL that was loaded from a file.
pub struct Library {
    /// The file name in lower case.
    pub name: String,
    path: PathBuf,
    pub image: Image,
    /// The address of the entry point, or 0.
    entry: usize,
    exports: (usize, usize),
    resources: (usize, usize),
    /// The table of functions in the .pdata section.
    pub functions: usize,
    pub function_count: usize,
    tls_callbacks: OnceLock<Vec<usize>>,
    is_dll: bool,
    initialized: AtomicBool,
    wants_threads: AtomicBool,
    /// Set if the DLL could not be loaded completely. It is treated as absent.
    failed: AtomicBool,
}

const MAX: usize = 4096;
/// Entries are never removed, so that signal handlers can read them without a lock.
/// The program is the first one.
static LIBRARIES: [AtomicPtr<Library>; MAX] = [const { AtomicPtr::new(std::ptr::null_mut()) }; MAX];
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// The order in which the libraries are initialized: dependencies come first.
static ORDER: Mutex<Vec<&'static Library>> = Mutex::new(Vec::new());
/// Set by the debug switch that ignores preferred addresses.
static RELOCATE: AtomicBool = AtomicBool::new(false);

fn all() -> impl Iterator<Item = &'static Library> {
    LIBRARIES[..COUNT.load(SeqCst)].iter().filter_map(|p| unsafe { p.load(SeqCst).as_ref() })
}
pub fn program() -> &'static Library {
    all().next().expect("no program is loaded")
}
/// Finds the library that an address belongs to. Safe to call from a signal handler.
pub fn containing(at: usize) -> Option<&'static Library> {
    all().find(|l| (l.image.base..l.image.base + l.image.size).contains(&at))
}
/// An address for messages, such as "game.exe+0x1234".
pub fn describe(at: usize) -> String {
    containing(at).map_or(format!("{at:#x}"), |l| format!("{}+{:#x}", l.name, at - l.image.base))
}
fn by_handle(handle: Handle) -> Option<&'static Library> {
    all().find(|l| l.image.base == handle && !l.failed.load(SeqCst))
}

// --- The loader lock ---

/// Held while DLLs are loaded and while their entry points run. A thread may take it again.
struct LoaderLock {
    owner: Mutex<(u32, u32)>, // thread id, count
    free: Condvar,
}
static LOCK: LoaderLock = LoaderLock { owner: Mutex::new((0, 0)), free: Condvar::new() };
struct Locked;
/// The DLLs are being told that the process ends.
static IS_ENDING: AtomicBool = AtomicBool::new(false);
impl LoaderLock {
    fn try_enter(&self) -> Option<Locked> {
        let me = thread::current_id();
        let mut owner = self.owner.lock().unwrap();
        if owner.1 > 0 && owner.0 != me {
            return None;
        }
        *owner = (me, owner.1 + 1);
        peb::show_loader_lock(owner.0, owner.1);
        Some(Locked)
    }
    fn enter(&self) -> Locked {
        self.wait(Duration::MAX, || false).unwrap()
    }
    /// Waits for the lock for some time, or until there is a reason to give up.
    fn wait(&self, longest: Duration, gives_up: impl Fn() -> bool) -> Option<Locked> {
        if let Some(locked) = self.try_enter() {
            return Some(locked);
        }
        let _blocking = Blocking::enter();
        let mut owner = self.owner.lock().unwrap();
        let end = Instant::now().checked_add(longest); // none is for ever
        while owner.1 > 0 {
            let left = end.map(|end| end.saturating_duration_since(Instant::now()));
            if gives_up() || left == Some(Duration::ZERO) {
                return None;
            }
            owner = match left {
                Some(left) => self.free.wait_timeout(owner, left).unwrap().0,
                None => self.free.wait(owner).unwrap(),
            };
        }
        *owner = (thread::current_id(), 1);
        peb::show_loader_lock(owner.0, owner.1);
        Some(Locked)
    }
}
impl Drop for Locked {
    fn drop(&mut self) {
        let mut owner = LOCK.owner.lock().unwrap();
        owner.1 -= 1;
        peb::show_loader_lock(owner.0, owner.1);
        drop(owner);
        // All of them, because a thread that ends does not always take it.
        LOCK.free.notify_all();
    }
}

/// Takes the lock for a program, which gives it back with `unlock`. Returns false if another
/// thread has it and this one shall not wait.
pub fn lock(wait: bool) -> bool {
    let locked = if wait { Some(LOCK.enter()) } else { LOCK.try_enter() };
    locked.map(std::mem::forget).is_some()
}
/// Returns false if the current thread does not have the lock.
pub fn unlock() -> bool {
    let owner = *LOCK.owner.lock().unwrap();
    let is_ours = owner.1 > 0 && owner.0 == thread::current_id();
    if is_ours {
        drop(Locked);
    }
    is_ours
}

// --- Loading ---

/// Loads the program and all DLLs that it needs. Returns the address of its entry point.
pub fn load_program(path: &str, relocate: bool) -> Result<(usize, usize), String> {
    RELOCATE.store(relocate, SeqCst);
    let file = crate::sys::Contents::of(path.as_ref()).map_err(|e| format!("{path}: {e}"))?;
    let pe = pe::parse(&file)?;
    if pe.is_dll {
        return Err("this is a DLL, not an executable".into());
    }
    if pe.entry_rva == 0 {
        return Err("no entry point".into());
    }
    let path = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    let library = load(&file, &pe, path)?;
    Ok((library.entry, pe.stack_size))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn load(file: &[u8], pe: &Pe, path: PathBuf) -> Result<&'static Library, String> {
    if pe.entry_rva >= pe.image_size {
        return Err("bad entry point".into());
    }
    let image = Image::map(file, pe, !RELOCATE.load(SeqCst))?;
    const FUNCTION_ENTRY: usize = 12;
    let (functions, len) = pe.dirs[pe::DIR_EXCEPTION];
    if functions.checked_add(len).is_none_or(|end| end > image.size) {
        return Err("the function table is outside the image".into());
    }
    let library: &'static Library = Box::leak(Box::new(Library {
        name: file_name(&path),
        path,
        entry: if pe.entry_rva == 0 { 0 } else { image.base + pe.entry_rva },
        exports: pe.dirs[pe::DIR_EXPORT],
        resources: pe.dirs[pe::DIR_RESOURCE],
        functions: image.base + functions,
        function_count: len / FUNCTION_ENTRY,
        tls_callbacks: OnceLock::new(),
        is_dll: pe.is_dll,
        initialized: AtomicBool::new(false),
        wants_threads: AtomicBool::new(true),
        failed: AtomicBool::new(false),
        image,
    }));
    // It must be known before its imports are bound, because DLLs may need each other.
    let at = COUNT.load(SeqCst);
    if at == MAX {
        return Err("too many DLLs".into());
    }
    LIBRARIES[at].store(library as *const _ as *mut _, SeqCst);
    COUNT.store(at + 1, SeqCst);
    peb::add_module(library.image.base, library.entry, library.image.size, &windows_path(&library.path));
    if at == 0 {
        Module::load_first();
    }

    // With its companions it works unchanged. Else its functions lead to our bridge.
    let is_client = steam::is_windows_client(&library.path) && !steam::connects_by_itself(&library.path);
    let finish = || {
        // Set up TLS before imports, because compilers can rely on the program having index 0.
        if is_client {
            library.redirect_exports(steam::redirection)?;
        } else if let Some(mut tls) = library.image.tls(pe)? {
            let _ = library.tls_callbacks.set(std::mem::take(&mut tls.callbacks));
            thread::add_tls(tls)?;
        }
        library.image.bind_imports(pe, resolve_import)?;
        library.image.protect(pe)
    };
    finish().inspect_err(|_| library.failed.store(true, SeqCst))?;
    notices::loaded(library.image.base, library.image.size, &windows_path(&library.path));
    // Steam's dependencies need normal initialization, but the bridge never runs the Windows client.
    if !is_client {
        ORDER.lock().unwrap().push(library);
    }
    Ok(library)
}

/// A function to import or to look up.
#[derive(Clone, Copy)]
pub enum Symbol<'a> {
    Name(&'a str),
    Ordinal(u16),
}

/// Our replacement for a DLL of Windows, unless the program has brought its own along.
fn replacement(dll: &str) -> Option<Module> {
    let module = Module::by_name(dll)?;
    if module.file_name() == "steamclient64.dll" && steam::windows_files().is_some() {
        return None;
    }
    // A module can have several names, such as those of all versions of the shader compiler. The one that is asked for counts.
    let file = dll.rsplit(['\\', '/']).next().unwrap_or(dll).to_ascii_lowercase();
    let file = if file.ends_with(".dll") { file } else { file + ".dll" };
    let own = || program().path.with_file_name(&file).exists();
    (!module.is_often_brought_along() || !own()).then_some(module)
}

/// Finds an imported function, and loads its DLL if that has not happened yet.
/// A DLL that is broken gets a message here, since a missing import is not an error yet.
fn resolve_import(dll: &str, symbol: Symbol) -> Option<usize> {
    if let Some(module) = replacement(dll) {
        return builtin(module, symbol);
    }
    match open(dll) {
        Ok(library) => library.export(symbol, 0),
        Err(Failure::Missing) => None,
        Err(Failure::Broken(e)) => {
            eprintln!("suttung: {dll}: {e}");
            None
        }
    }
}
fn builtin(module: Module, symbol: Symbol) -> Option<usize> {
    match symbol {
        Symbol::Name(name) => module.lookup(name).or_else(|| {
            // On Windows, ucrtbase.dll also has the functions of the Visual C++ runtime.
            let runtime = module.is_c_runtime().then(|| open("vcruntime140.dll").ok()).flatten()?;
            runtime.export(symbol, 0)
        }),
        Symbol::Ordinal(n) => module.lookup_ordinal(n),
    }
}

enum Failure {
    Missing,
    Broken(String),
}

/// Loads a DLL without initializing it. `name` is a file name or a path, in Windows form.
fn open(name: &str) -> Result<&'static Library, Failure> {
    let mut name = name.replace('\\', "/");
    let file = name.rsplit('/').next().unwrap_or("").to_owned();
    if !file.contains('.') {
        name.push_str(".dll");
    } else if file.ends_with('.') {
        name.pop();
    }
    let loaded = |matches: &dyn Fn(&Library) -> bool| all().find(|l| !l.failed.load(SeqCst) && matches(l));

    let path = if name.contains('/') {
        let path = unix_path(&name).ok_or(Failure::Missing)?;
        PathBuf::from(path.to_string_lossy().into_owned())
    } else {
        let lower = name.to_lowercase();
        if let Some(library) = loaded(&|l| l.name == lower) {
            return Ok(library);
        }
        let first = BESIDE.lock().unwrap().as_ref().map(|folder| folder.join(&name)).filter(|p| p.exists());
        let beside = first.unwrap_or_else(|| program().path.with_file_name(&name));
        let added = unix_path(&directory()).map(|dir| PathBuf::from(dir.to_string_lossy().into_owned()).join(&name));
        match added {
            _ if beside.exists() => beside,
            Some(added) if added.exists() => added,
            _ if Path::new(&name).exists() => PathBuf::from(&name),
            _ => redist::find(&lower, &program().path).ok_or(Failure::Missing)?,
        }
    };
    let path = std::fs::canonicalize(path).map_err(|_| Failure::Missing)?;
    if let Some(library) = loaded(&|l| l.path == path) {
        return Ok(library);
    }
    let file = crate::sys::Contents::of(&path).map_err(|_| Failure::Missing)?;
    let pe = pe::parse(&file).map_err(Failure::Broken)?;
    load(&file, &pe, path).map_err(Failure::Broken)
}

impl Library {
    /// Looks up an exported function. It may be in yet another DLL.
    fn export(&self, symbol: Symbol, depth: u32) -> Option<usize> {
        let (dir, len) = self.exports;
        if len == 0 || depth > 8 {
            return None;
        }
        let u32_at = |rva: usize| self.image.read::<u32>(rva).ok().map(|v| v as usize);
        let index = match symbol {
            Symbol::Ordinal(n) => (n as usize).checked_sub(u32_at(dir + 16)?)?,
            Symbol::Name(name) => {
                let (names, ordinals) = (u32_at(dir + 32)?, u32_at(dir + 36)?);
                let (mut low, mut high) = (0, u32_at(dir + 24)?);
                // The names are sorted.
                loop {
                    if low >= high {
                        return None;
                    }
                    let middle = (low + high) / 2;
                    let found = self.image.string(u32_at(names + middle * 4)?).ok()?;
                    match found.as_str().cmp(name) {
                        std::cmp::Ordering::Equal => break self.image.read::<u16>(ordinals + middle * 2).ok()? as usize,
                        std::cmp::Ordering::Less => low = middle + 1,
                        std::cmp::Ordering::Greater => high = middle,
                    }
                }
            }
        };
        if index >= u32_at(dir + 20)? {
            return None;
        }
        let rva = u32_at(u32_at(dir + 28)? + index * 4)?;
        if rva == 0 {
            return None;
        }
        if !(dir..dir + len).contains(&rva) {
            return Some(self.image.base + rva);
        }
        // Not code, but text like "OTHER.Function" or "OTHER.#12".
        let target = self.image.string(rva).ok()?;
        let (dll, name) = target.rsplit_once('.')?;
        let symbol = match name.strip_prefix('#') {
            Some(n) => Symbol::Ordinal(n.parse().ok()?),
            None => Symbol::Name(name),
        };
        match replacement(dll) {
            Some(module) => builtin(module, symbol),
            None => open(dll).ok()?.export(symbol, depth + 1),
        }
    }

    /// Replaces the start of all exported functions. The pages must still be writable.
    fn redirect_exports(&self, code: fn(&str) -> Vec<u8>) -> Result<(), String> {
        let (dir, _) = self.exports;
        let u32_at = |rva: usize| self.image.read::<u32>(rva).map(|v| v as usize);
        let (count, functions, names, ordinals) = (u32_at(dir + 24)?, u32_at(dir + 28)?, u32_at(dir + 32)?, u32_at(dir + 36)?);
        for i in 0..count {
            let name = self.image.string(u32_at(names + i * 4)?)?;
            let index = self.image.read::<u16>(ordinals + i * 2)? as usize;
            let function = u32_at(functions + index * 4)?;
            for (n, byte) in code(&name).into_iter().enumerate() {
                self.image.write(function + n, byte)?;
            }
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn entry(&self) -> usize {
        self.entry
    }

    /// Calls the TLS callbacks and the entry point of a DLL.
    fn notify(&self, reason: u32) -> bool {
        if narrow::is_on() {
            let parameters = [self.image.base as u32, reason, 0];
            for f in self.tls_callbacks.get().into_iter().flatten() {
                unsafe { narrow::call(*f, &parameters) };
            }
            return !self.is_dll || self.entry == 0 || unsafe { narrow::call(self.entry, &parameters) } as u32 != 0;
        }
        for f in self.tls_callbacks.get().into_iter().flatten() {
            let f: unsafe extern "win64" fn(usize, u32, usize) = unsafe { std::mem::transmute(*f) };
            unsafe { f(self.image.base, reason, 0) };
        }
        if !self.is_dll || self.entry == 0 {
            return true;
        }
        let f: unsafe extern "win64" fn(usize, u32, usize) -> i32 = unsafe { std::mem::transmute(self.entry) };
        unsafe { f(self.image.base, reason, 0) != 0 }
    }
}

// --- Initializing ---

/// Initializes everything that has been loaded since the last call.
/// Returns false if a DLL refuses.
pub fn initialize() -> bool {
    let _locked = LOCK.enter();
    let mut ok = true;
    for i in 0.. {
        let Some(library) = ORDER.lock().unwrap().get(i).copied() else { break };
        if !library.initialized.swap(true, SeqCst) && !library.notify(PROCESS_ATTACH) {
            library.failed.store(true, SeqCst);
            ok = false;
        }
    }
    ok
}
/// Tells all DLLs that the current thread starts or ends.
pub fn notify_thread(reason: u32) {
    // Windows ends all other threads before it tells the DLLs that the process ends, and some of these wait for
    // their threads then. So a thread that ends now does not wait for them in turn.
    let Some(_locked) = LOCK.wait(Duration::MAX, || reason == THREAD_DETACH && IS_ENDING.load(SeqCst)) else { return };
    let mut list = ORDER.lock().unwrap().clone();
    if reason == THREAD_DETACH {
        list.reverse();
    }
    let ready = |l: &&Library| l.initialized.load(SeqCst) && !l.failed.load(SeqCst) && l.wants_threads.load(SeqCst);
    for library in list.into_iter().filter(ready) {
        library.notify(reason);
    }
}
/// Tells all DLLs that the process ends. Happens only once.
pub fn finish() {
    // Another thread is often just telling the DLLs that it starts or ends, which is done soon. But if it is busy
    // loading, it may never get done.
    const LONGEST: Duration = Duration::from_secs(2);
    let Some(_locked) = LOCK.wait(LONGEST, || false) else { return };
    {
        let _owner = LOCK.owner.lock().unwrap(); // so that no thread misses it before it starts to wait
        IS_ENDING.store(true, SeqCst);
        LOCK.free.notify_all();
    }
    let list = std::mem::take(&mut *ORDER.lock().unwrap());
    for library in list.into_iter().rev().filter(|l| l.initialized.load(SeqCst) && !l.failed.load(SeqCst)) {
        library.notify(PROCESS_DETACH);
    }
}

// --- Resources ---

#[derive(PartialEq)]
pub enum ResourceId {
    Number(u32),
    /// In upper case.
    Name(String),
}
/// Finds a resource in any language. Returns the address of its IMAGE_RESOURCE_DATA_ENTRY.
pub fn resource(module: Handle, kind: &ResourceId, name: &ResourceId) -> Option<usize> {
    let library = if module == 0 { program() } else { by_handle(module)? };
    let (start, len) = library.resources;
    let image = &library.image;
    if len == 0 || start >= image.size {
        return None;
    }
    let at = image.base + start;
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, image.size - start) };
    Some(at + resource_in(bytes, kind, Some(name))?)
}
/// The manifest of the program, which describes it in XML, or an empty text.
pub fn manifest() -> String {
    const MANIFEST: u32 = 24;
    let Some(entry) = resource(0, &ResourceId::Number(MANIFEST), &ResourceId::Number(1)) else { return String::new() };
    let image = &program().image;
    let [at, len] = unsafe { (entry as *const [u32; 2]).read_unaligned() }.map(|v| v as usize);
    if at >= image.size || len > image.size - at {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts((image.base + at) as *const u8, len) };
    String::from_utf8_lossy(bytes).into_owned()
}
/// The same in the bytes that the resources start with. Without a name it is the first one of its
/// kind. Returns the position of the entry.
pub fn resource_in(bytes: &[u8], kind: &ResourceId, name: Option<&ResourceId>) -> Option<usize> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().unwrap()).into());
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().unwrap()) as usize);
    const HIGH_BIT: usize = 1 << 31;
    let text = |at: usize| {
        let len: usize = u16_at(at)?;
        let units = (0..len).map(|i| u16_at(at + 2 + i * 2).map(|u: usize| u as u16)).collect::<Option<Vec<u16>>>()?;
        Some(String::from_utf16_lossy(&units).to_uppercase())
    };
    // Three levels of folders: kind, name and language.
    let mut folder = 0;
    for wanted in [Some(kind), name, None] {
        let count = u16_at(folder + 12)? + u16_at(folder + 14)?;
        let entry = (0..count).map(|i| folder + 16 + i * 8).find(|entry| {
            let id = u32_at(*entry).and_then(|id| match id & HIGH_BIT {
                0 => Some(ResourceId::Number(id as u32)),
                _ => text(id & !HIGH_BIT).map(ResourceId::Name),
            });
            wanted.is_none_or(|wanted| id.as_ref() == Some(wanted))
        })?;
        folder = u32_at(entry + 4)? & !HIGH_BIT;
    }
    Some(folder)
}

// --- For kernel32 ---

/// The folder of the DLL that is being loaded, see `load_library_beside`.
static BESIDE: Mutex<Option<PathBuf>> = Mutex::new(None);
static DIRECTORY: Mutex<String> = Mutex::new(String::new());
/// The folder that `SetDllDirectory` adds to the search for DLLs, or an empty text.
pub fn directory() -> String {
    DIRECTORY.lock().unwrap().clone()
}
pub fn set_directory(path: Option<String>) {
    *DIRECTORY.lock().unwrap() = path.unwrap_or_default();
}
/// The handles of the program and its DLLs.
pub fn handles() -> Vec<Handle> {
    let ours = Module::loaded().map(Module::handle);
    all().filter(|l| !l.failed.load(SeqCst)).map(|l| l.image.base).chain(ours).collect()
}

/// Returns the handle of a loaded module. An empty name stands for the program.
pub fn find(name: Option<&str>) -> Handle {
    let Some(name) = name else { return program().image.base };
    if let Some(module) = replacement(name) {
        return module.handle();
    }
    let mut name = name.replace('\\', "/").to_lowercase();
    name = name.rsplit('/').next().unwrap_or("").to_owned();
    if !name.contains('.') {
        name.push_str(".dll");
    }
    let found = all().find(|l| l.name == name && !l.failed.load(SeqCst));
    found.map_or_else(|| fail(ERROR_MOD_NOT_FOUND, 0), |l| l.image.base)
}
/// Like `load_library` for a whole path. What the DLL needs is looked for in its folder first.
pub fn load_library_beside(name: &str) -> Handle {
    let _locked = LOCK.enter();
    let folder = unix_path(name).and_then(|p| Some(Path::new(&*p.to_string_lossy()).parent()?.to_path_buf()));
    let before = std::mem::replace(&mut *BESIDE.lock().unwrap(), folder);
    let handle = load_library(name);
    *BESIDE.lock().unwrap() = before;
    handle
}
pub fn load_library(name: &str) -> Handle {
    if let Some(module) = replacement(name) {
        return module.handle();
    }
    let _locked = LOCK.enter();
    let library = match open(name) {
        Ok(library) => library,
        Err(Failure::Missing) => return fail(ERROR_MOD_NOT_FOUND, 0),
        Err(Failure::Broken(e)) => {
            eprintln!("suttung: {name}: {e}");
            return fail(ERROR_BAD_EXE_FORMAT, 0);
        }
    };
    if !initialize() || library.failed.load(SeqCst) {
        return fail(ERROR_DLL_INIT_FAILED, 0);
    }
    library.image.base
}
pub fn function(handle: Handle, symbol: Symbol) -> usize {
    let found = match Module::by_handle(handle) {
        Some(module) => builtin(module, symbol),
        None if handle == 0 => program().export(symbol, 0),
        None => {
            let _locked = LOCK.enter();
            let found = by_handle(handle).and_then(|l| l.export(symbol, 0));
            // A forwarded function may have loaded another DLL.
            initialize();
            found
        }
    };
    found.unwrap_or_else(|| {
        let dll = path_of(handle).unwrap_or_default();
        fail(ERROR_PROC_NOT_FOUND, trace::missing(&dll, symbol))
    })
}
pub fn size_of_image(handle: Handle) -> u32 {
    let ours = || Module::by_handle(handle).map(|m| m.size());
    by_handle(handle).map(|l| l.image.size).or_else(ours).unwrap_or(0) as u32
}
/// The path of a module in Windows form.
pub fn path_of(handle: Handle) -> Option<String> {
    if let Some(module) = Module::by_handle(handle) {
        return Some(format!("C:\\Windows\\System32\\{}", module.file_name()));
    }
    let library = if handle == 0 { Some(program()) } else { by_handle(handle) };
    match library {
        Some(library) => Some(windows_path(&library.path)),
        None => fail(ERROR_MOD_NOT_FOUND, None),
    }
}
/// The size of a module in memory and its entry point. Our own modules have none.
pub fn extent_of(handle: Handle) -> Option<(usize, usize)> {
    if let Some(module) = Module::by_handle(handle) {
        return Some((module.size(), 0));
    }
    by_handle(handle).map(|l| (l.image.size, l.entry))
}
/// The size of a program or DLL that starts at an address and still has its first pages there. Its
/// entry stays in the list when they are taken away, as it does on Windows.
pub fn mapped_size(base: usize) -> Option<usize> {
    let library = all().find(|l| l.image.base == base)?;
    crate::sys::region(base).is_some_and(|r| r.start <= base).then_some(library.image.size)
}
/// Fails for a DLL with thread-local variables, as on Windows: its callbacks give them their first values in
/// each thread. The runtime of Visual C++ asks for this anyway.
pub fn disable_thread_calls(handle: Handle) -> bool {
    match by_handle(handle).filter(|l| l.tls_callbacks.get().is_none()) {
        Some(library) => {
            library.wants_threads.store(false, SeqCst);
            true
        }
        None => fail(ERROR_MOD_NOT_FOUND, false),
    }
}
