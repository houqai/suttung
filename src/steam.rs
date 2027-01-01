//! A bridge to the Steam that runs on this Mac: steamclient64.dll.
//!
//! Games bring steam_api64.dll along. That one asks the registry where Steam is, loads
//! steamclient64.dll from there and gets objects with tables of methods. The Steam for macOS has
//! a library with the same objects, so all calls go on to it. Three things differ: how functions
//! get their arguments, the order of methods with the same name, and the layout of some
//! structures.
//!
//! `methods.txt` has a line for each version of an interface: its name, the number of methods,
//! and those that need more than passing on whole numbers, with their place in the table of
//! Windows. `Code` tells what the letters mean. `messages.txt` has structures that are larger in
//! Windows: the number of the message, both sizes, and where how many bytes are inserted. Both
//! are facts about the interfaces of Valve, collected from the descriptions in Proton.
#![allow(non_snake_case)]
pub mod arguments;
mod library;
pub mod setup;
mod wire;

use crate::kernel32::{str_a, windows_path};
use crate::modules::api;
use crate::registry::{Key, Value, CURRENT_USER, LOCAL_MACHINE};
use crate::thread::{returns::ENTRY_OFFSET, Blocking, WithoutPeb};
use crate::{image, trace};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Whether Steam has started the program.
pub fn is_there() -> bool {
    std::env::var_os("SteamAppId").is_some()
}
/// Some games have a folder for each kind of processor, and Steam may choose the wrong one.
/// Takes the program for x64 if there is one with the same name beside it.
pub fn prefer_x64(program: &mut String) {
    const X86: u16 = 0x14c;
    const X64: u16 = 0x8664;
    let old = PathBuf::from(&*program);
    let (Some(name), Some(folder)) = (old.file_name(), old.parent()) else { return };
    let is_x86 = folder.file_name().is_some_and(|f| f.eq_ignore_ascii_case("x86")) && machine(&old) == Some(X86);
    let folder_x64 = folder.with_file_name("x64");
    let new = folder_x64.join(name);
    if !is_x86 || machine(&new) != Some(X64) {
        return;
    }
    let Some(text) = new.to_str() else { return };
    eprintln!("suttung: starts {text}, since {program} is a program of 32 bits");
    // The game may look for its files from there.
    if let (Ok(now), Ok(folder)) = (std::env::current_dir(), folder.canonicalize()) {
        if now == folder && std::env::set_current_dir(&folder_x64).is_err() {
            return;
        }
    }
    *program = text.to_string();
}
/// The kind of processor that a program is for.
fn machine(program: &Path) -> Option<u16> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(program).ok()?;
    let mut start = [0; 64];
    file.read_exact(&mut start).ok()?;
    let at = u32::from_le_bytes(start[60..].try_into().unwrap());
    file.seek(SeekFrom::Start(at.into())).ok()?;
    let mut head = [0; 6];
    file.read_exact(&mut head).ok()?;
    (head[..4] == *b"PE\0\0").then(|| u16::from_le_bytes([head[4], head[5]]))
}
/// The folder with the library of Steam.
fn folder() -> Option<PathBuf> {
    // Tests have a home folder of their own.
    let own = std::env::var_os("STEAM_COMPAT_CLIENT_INSTALL_PATH").map(PathBuf::from);
    let usual = || Some(Path::new(&std::env::var_os("HOME")?).join("Library/Application Support/Steam"));
    let folders = own.into_iter().chain(usual());
    let all = folders.flat_map(|f| [f.join("Steam.AppBundle/Steam/Contents/MacOS"), f]);
    { all }.find(|f| f.join("steamclient.dylib").exists())
}
/// The place of Steam in Windows, in lower case and with slashes.
pub const WINDOWS_FOLDER: &str = "c:/program files (x86)/steam/";
const WINDOWS_CLIENT: &str = "steamclient64.dll";

/// The folder with files of Steam for Windows, if there is one. Some programs look into them.
pub fn windows_files() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let folder = std::fs::canonicalize(home.join("Library/Application Support/Suttung/steam")).ok()?;
        (is_there() && folder.join(WINDOWS_CLIENT).exists()).then_some(folder)
    };
    FOLDER.get_or_init(find).as_deref()
}
/// Whether this is the library of Steam for Windows. It looks for the Steam of Windows. So it either gets
/// a connection that looks like that, see `wire`, or its functions lead to the ones here, as in Proton.
pub fn is_windows_client(path: &Path) -> bool {
    windows_files().is_some_and(|folder| path == folder.join(WINDOWS_CLIENT))
}
/// Lets that library work on its own if everything it needs is there. Returns whether it can.
pub fn connects_by_itself(path: &Path) -> bool {
    let has = |name: &str| path.with_file_name(name).exists();
    is_windows_client(path) && wire::COMPANIONS.into_iter().all(has) && wire::start()
}
/// Machine code for the start of one of its functions, which continues in the function here.
pub fn redirection(name: &str) -> Vec<u8> {
    let Some(function) = lookup(name) else { return image::missing_stub(name) };
    let mut code = vec![0x49, 0xbb]; // mov r11, function
    code.extend(trace::wrap(name, function).to_le_bytes());
    code.extend([0x41, 0xff, 0xe3]); // jmp r11
    code
}

pub fn registry_keys() -> Vec<Key> {
    if !is_there() {
        return Vec::new();
    }
    let text = |t: &str| Value::Text(t.into());
    // steam_api64.dll wants to know whether this process runs. Programs only see their own.
    let id = Value::Number(std::process::id());
    let folder = if windows_files().is_some() { "C:\\Program Files (x86)\\Steam" } else { "C:\\windows\\system32" };
    let file = |name: &str| text(&format!("{folder}\\{name}"));
    vec![
        Key {
            root: CURRENT_USER,
            path: "Software\\Valve\\Steam\\ActiveProcess",
            values: vec![
                ("pid", id),
                ("SteamClientDll64", file(WINDOWS_CLIENT)),
                ("SteamClientDll", file("steamclient.dll")),
                ("Universe", text("Public")),
            ],
        },
        Key {
            root: CURRENT_USER,
            path: "Software\\Valve\\Steam",
            values: vec![("SteamPath", text(folder)), ("SteamExe", file("steam.exe"))],
        },
        Key { root: LOCAL_MACHINE, path: "Software\\Valve\\Steam", values: vec![("InstallPath", text(folder))] },
    ]
}

// --- The library ---

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}
static LIBRARY: OnceLock<Option<usize>> = OnceLock::new();
pub fn is_loaded() -> bool {
    matches!(LIBRARY.get(), Some(Some(_)))
}
fn library() -> Option<usize> {
    *LIBRARY.get_or_init(|| {
        const NOW: c_int = 2;
        let Some(folder) = folder() else {
            eprintln!("suttung: Steam is not installed");
            return None;
        };
        let path = CString::new(folder.join("steamclient.dylib").to_str()?).ok()?;
        let _without_peb = WithoutPeb::enter();
        let library = unsafe { dlopen(path.as_ptr(), NOW) };
        if library.is_null() {
            eprintln!("suttung: the library of Steam does not load: {}", unsafe { str_a(dlerror()) });
            return None;
        }
        Some(library as usize)
    })
}
fn find(name: &CStr) -> Option<usize> {
    let found = unsafe { dlsym(library()? as *mut c_void, name.as_ptr()) } as usize;
    (found != 0).then_some(found)
}

// --- Structures ---

struct Layout {
    /// The number of a message, or the name of a structure.
    name: &'static str,
    /// The sizes in macOS and in Windows.
    sizes: [usize; 2],
    /// Where bytes are inserted, counted as in macOS, and how many.
    gaps: Vec<(usize, usize)>,
}
fn layouts() -> &'static [Layout] {
    static LAYOUTS: OnceLock<Vec<Layout>> = OnceLock::new();
    LAYOUTS.get_or_init(|| include_str!("steam/messages.txt").lines().filter_map(layout).collect())
}
fn layout(line: &'static str) -> Option<Layout> {
    let mut words = line.split(' ');
    let name = words.next()?;
    let sizes = [words.next()?.parse().ok()?, words.next()?.parse().ok()?];
    let gaps = words.map(|w| w.split_once('+').and_then(|(at, n)| Some((at.parse().ok()?, n.parse().ok()?))));
    Some(Layout { name, sizes, gaps: gaps.collect::<Option<_>>()? })
}
impl Layout {
    /// From the form of macOS to that of Windows.
    fn convert(&self, from: &[u8]) -> Vec<u8> {
        let mut to = Vec::with_capacity(self.sizes[1]);
        let mut done = 0;
        for (at, count) in &self.gaps {
            to.extend(&from[done..*at]);
            to.resize(to.len() + count, 0);
            done = *at;
        }
        to.extend(&from[done..]);
        to.resize(self.sizes[1], 0);
        to
    }
}
/// `side` is 0 if `size` is that of macOS, and 1 for Windows.
fn message(number: i32, side: usize, size: usize) -> Option<&'static Layout> {
    layouts().iter().find(|l| l.sizes[side] == size && l.name.parse() == Ok(number))
}

// --- Methods ---

/// What a method needs. Arguments are counted from 1, without the object.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Code {
    /// `b`, `w` and `s`: an argument of 8 or 16 bits, the last one with a sign. Callers in
    /// Windows leave anything in the upper bits, but functions of macOS want them clean.
    Byte(usize),
    Word(usize),
    Short(usize),
    /// `d`: a floating point number, which macOS counts on its own.
    Float(usize),
    /// `f`: the result is a float.
    ReturnsFloat,
    /// `r`: the result is a structure of this size, which macOS returns in registers.
    Returns(usize),
    /// `m`: a larger one. Both take a pointer to it, but not in the same place.
    ReturnsMemory,
    /// `i`: the result is another interface, whose version is in this argument.
    Interface(usize),
    /// `a`: the result of a call that took some time.
    CallResult,
    /// `p`: gives a path. The second number is the argument with the room for it.
    Path(usize, usize),
    /// `c`: fills in a structure, which is a line in the other table.
    Fills(usize, &'static str),
    /// `h`: takes a function that would be called with the arguments of macOS. Those only report
    /// problems, so nobody misses them.
    Ignored,
    /// `x`: takes or returns objects that would have to be translated, too.
    Missing,
}
fn code(text: &'static str) -> Option<Code> {
    let (letter, rest) = text.split_at_checked(1)?;
    let number = || rest.parse().ok();
    Some(match letter {
        "b" => Code::Byte(number()?),
        "w" => Code::Word(number()?),
        "s" => Code::Short(number()?),
        "d" => Code::Float(number()?),
        "f" => Code::ReturnsFloat,
        "r" => Code::Returns(number()?),
        "m" => Code::ReturnsMemory,
        "i" => Code::Interface(number()?),
        "a" => Code::CallResult,
        "p" => {
            let (at, room) = rest.split_once(',')?;
            Code::Path(at.parse().ok()?, room.parse().ok()?)
        }
        "c" => {
            let (at, name) = rest.split_once(',')?;
            Code::Fills(at.parse().ok()?, name)
        }
        "h" => Code::Ignored,
        "x" => Code::Missing,
        _ => return None,
    })
}
#[derive(Clone, Default)]
struct Method {
    /// The place in the table of macOS.
    place: usize,
    codes: Vec<Code>,
}
struct Version {
    name: &'static str,
    methods: Vec<Method>,
}
fn version(line: &'static str) -> Option<Version> {
    let mut words = line.split(' ');
    let (name, count) = (words.next()?, words.next()?.parse().ok()?);
    let mut methods: Vec<Method> = (0..count).map(|place| Method { place, codes: Vec::new() }).collect();
    for word in words {
        let (places, codes) = word.split_once(':').unwrap_or((word, ""));
        let (at, place) = places.split_once('=').unwrap_or((places, places));
        let codes = codes.split('.').filter(|c| !c.is_empty()).map(code).collect::<Option<_>>()?;
        *methods.get_mut(at.parse::<usize>().ok()?)? = Method { place: place.parse().ok()?, codes };
    }
    Some(Version { name, methods })
}
fn versions() -> &'static [Version] {
    static VERSIONS: OnceLock<Vec<Version>> = OnceLock::new();
    VERSIONS.get_or_init(|| include_str!("steam/methods.txt").lines().filter_map(version).collect())
}

/// What programs get for an object of Steam.
#[repr(C)]
struct Object {
    table: *const usize,
    real: *const *const usize,
    version: &'static Version,
}
/// Objects are never freed, as programs use them until the end.
fn object(name: &str, real: usize) -> usize {
    static OBJECTS: Mutex<Option<HashMap<(String, usize), usize>>> = Mutex::new(None);
    if real == 0 {
        return 0;
    }
    let mut objects = OBJECTS.lock().unwrap();
    let objects = objects.get_or_insert_default();
    if let Some(object) = objects.get(&(name.to_string(), real)) {
        return *object;
    }
    let Some(version) = versions().iter().find(|v| v.name == name) else {
        eprintln!("suttung: the interface {name} of Steam is not known");
        return 0;
    };
    let object = Object { table: METHODS.as_ptr() as *const usize, real: real as _, version };
    let object = Box::leak(Box::new(object)) as *const Object as usize;
    objects.insert((name.to_string(), real), object);
    object
}

/// The table is the same for all objects: method `N` only knows its number.
#[unsafe(naked)]
unsafe extern "win64" fn method<const N: usize>() {
    std::arch::naked_asm!("mov eax, {n}", "jmp {enter}", n = const N, enter = sym enter)
}
/// Puts the arguments in a row and calls `call`.
#[unsafe(naked)]
unsafe extern "win64" fn enter() {
    std::arch::naked_asm!(
        "mov r11, gs:[0x30]", // the TEB, see `api!`
        "mov [r11 + {entry}], rsp",
        // The caller has left room for the first four, right before the others.
        "mov [rsp + 0x08], rcx",
        "mov [rsp + 0x10], rdx",
        "mov [rsp + 0x18], r8",
        "mov [rsp + 0x20], r9",
        "sub rsp, 0x48",
        "movsd [rsp + 0x28], xmm1",
        "movsd [rsp + 0x30], xmm2",
        "movsd [rsp + 0x38], xmm3",
        "mov ecx, eax",
        "lea rdx, [rsp + 0x50]",
        "lea r8, [rsp + 0x20]",
        "call {call}",
        "add rsp, 0x48",
        "movq xmm0, rax", // for methods that return a float
        "ret",
        entry = const ENTRY_OFFSET,
        call = sym call,
    )
}
type Entry = unsafe extern "win64" fn();
macro_rules! table {
    ($($tens:literal)*) => { [$(
        method::<{ $tens * 10 }>, method::<{ $tens * 10 + 1 }>, method::<{ $tens * 10 + 2 }>, method::<{ $tens * 10 + 3 }>,
        method::<{ $tens * 10 + 4 }>, method::<{ $tens * 10 + 5 }>, method::<{ $tens * 10 + 6 }>, method::<{ $tens * 10 + 7 }>,
        method::<{ $tens * 10 + 8 }>, method::<{ $tens * 10 + 9 }>,
    )*] };
}
static METHODS: [Entry; 120] = table!(0 1 2 3 4 5 6 7 8 9 10 11);

/// Calls a function of macOS. More arguments than it takes do no harm.
unsafe fn pass_on(function: usize, numbers: &[u64; WORDS], floats: &[f64; 8]) -> u128 {
    type Function = unsafe extern "C" fn(
        u64, u64, u64, u64, u64, u64, f64, f64, f64, f64, f64, f64, f64, f64, u64, u64, u64, u64, u64, u64, u64, u64,
    ) -> u128;
    let function: Function = std::mem::transmute(function);
    let [a, b, c, d, e, f, rest @ ..] = *numbers;
    let [x0, x1, x2, x3, x4, x5, x6, x7] = *floats;
    let [s0, s1, s2, s3, s4, s5, s6, s7] = rest;
    function(a, b, c, d, e, f, x0, x1, x2, x3, x4, x5, x6, x7, s0, s1, s2, s3, s4, s5, s6, s7)
}
/// The object and up to 13 arguments.
const WORDS: usize = 14;

/// Prints the call when tracing. Large numbers can be the account of the user, so they stay out.
unsafe extern "win64" fn call(index: u32, slots: *const u64, floats: *const f64) -> u64 {
    let result = run(index, slots, floats);
    trace::event(|| {
        let object = &*(*slots as *const Object);
        let short = |n: u64| if n < 0x1000_0000 { format!("{n:#x}") } else { "...".to_owned() };
        let argument = short(*slots.add(1));
        format!("Steam: {} method {index}({argument}) gives {}", object.version.name, short(result))
    });
    result
}
/// `slots` are the object and the arguments, and `floats` what is in the first four registers
/// for floating point numbers.
unsafe fn run(index: u32, slots: *const u64, floats: *const f64) -> u64 {
    let _blocking = Blocking::enter();
    let _without_peb = WithoutPeb::enter();
    let object = &*(*slots as *const Object);
    let Some(method) = object.version.methods.get(index as usize) else { return 0 };
    let has = |c: Code| method.codes.contains(&c);
    let returned = method.codes.iter().any(|c| matches!(c, Code::Returns(_) | Code::ReturnsMemory));
    // The place for the result comes right after the object.
    let argument = |n: usize| *slots.add(n + returned as usize);

    if has(Code::Ignored) {
        return 0;
    }
    if has(Code::Missing) {
        gunnlod::once(format!("method {index} of {} of Steam is not supported", object.version.name));
        return 0;
    }
    let function = *(*object.real).add(method.place);
    if has(Code::CallResult) {
        let out = argument(2) as *mut u8;
        return call_result(argument(4) as i32, out, argument(3) as usize, |out, room| {
            let mut numbers = [0; WORDS];
            numbers[..6].copy_from_slice(&[object.real as u64, argument(1), out as u64, room as u64, argument(4), argument(5)]);
            pass_on(function, &numbers, &[0.0; 8]) as u8 != 0
        }) as u64;
    }

    let (mut numbers, mut count) = ([0; WORDS], 0);
    let (mut fractions, mut fraction_count) = ([0.0; 8], 0);
    let mut add = |n: u64| {
        numbers[count] = n;
        count += 1;
    };
    if has(Code::ReturnsMemory) {
        add(*slots.add(1));
    }
    add(object.real as u64);
    for n in 1..WORDS - 1 {
        let mut value = argument(n);
        let mut is_float = false;
        for c in &method.codes {
            match *c {
                Code::Byte(at) if at == n => value = value as u8 as u64,
                Code::Word(at) if at == n => value = value as u16 as u64,
                Code::Short(at) if at == n => value = value as i16 as u64,
                Code::Float(at) if at == n => is_float = true,
                _ => {}
            }
        }
        if is_float {
            let slot = n + returned as usize;
            fractions[fraction_count] = if slot < 4 { *floats.add(slot) } else { f64::from_bits(value) };
            fraction_count += 1;
        } else {
            add(value);
        }
    }

    if has(Code::ReturnsFloat) {
        let function: unsafe extern "C" fn(u64, u64, u64) -> f32 = std::mem::transmute(function);
        return function(numbers[0], numbers[1], numbers[2]).to_bits().into();
    }
    // Structures that Steam fills in need another place first.
    let mut filled = None;
    for c in &method.codes {
        if let Code::Fills(at, name) = *c {
            let layout = layouts().iter().find(|l| l.name == name).expect("a missing structure");
            let buffer = vec![0u8; layout.sizes[0]];
            filled = (argument(at) != 0).then(|| (layout, buffer, argument(at) as *mut u8));
            if let Some((_, buffer, _)) = &mut filled {
                numbers[at] = buffer.as_mut_ptr() as u64;
            }
        }
    }
    let result = pass_on(function, &numbers, &fractions);
    if let Some((layout, buffer, out)) = filled {
        let converted = layout.convert(&buffer);
        std::ptr::copy_nonoverlapping(converted.as_ptr(), out, converted.len());
    }
    for c in &method.codes {
        match *c {
            Code::Returns(size) => {
                let out = *slots.add(1);
                std::ptr::copy_nonoverlapping(result.to_le_bytes().as_ptr(), out as *mut u8, size);
                return out;
            }
            Code::ReturnsMemory => return *slots.add(1),
            Code::Interface(at) => return self::object(&str_a(argument(at) as *const i8), result as usize) as u64,
            Code::Path(at, room) => return give_path(result as u64, argument(at) as *mut u8, argument(room) as u32 as usize),
            _ => {}
        }
    }
    result as u64
}
/// Turns a path of macOS into one of Windows. `result` is a length, or 1 for success.
unsafe fn give_path(result: u64, out: *mut u8, room: usize) -> u64 {
    if out.is_null() || room == 0 {
        return result;
    }
    let path = str_a(out as *const i8);
    if !path.starts_with('/') {
        return result;
    }
    let path = windows_path(Path::new(&path));
    let len = path.len().min(room - 1);
    std::ptr::copy_nonoverlapping(path.as_ptr(), out, len);
    *out.add(len) = 0;
    if result as u32 > 1 { path.len() as u64 + 1 } else { result }
}

/// Gets the result of a call that took some time. `get` fills in a buffer of some size.
unsafe fn call_result(number: i32, out: *mut u8, room: usize, get: impl FnOnce(*mut u8, usize) -> bool) -> bool {
    let Some(layout) = message(number, 1, room) else { return get(out, room) };
    let mut buffer = vec![0u8; layout.sizes[0]];
    let is_done = get(buffer.as_mut_ptr(), buffer.len());
    if is_done {
        let converted = layout.convert(&buffer);
        std::ptr::copy_nonoverlapping(converted.as_ptr(), out, converted.len());
    }
    is_done
}

// --- Functions of steamclient64.dll ---

api! {
    CreateInterface Steam_BGetCallback Steam_FreeLastCallback Steam_GetAPICallResult Steam_ReleaseThreadLocalMemory
    Steam_IsKnownInterface Steam_NotifyMissingInterface
    Steam_CreateSteamPipe Steam_BReleaseSteamPipe Steam_ConnectToGlobalUser Steam_CreateGlobalUser Steam_CreateLocalUser
    Steam_ReleaseUser Steam_LogOff Steam_BLoggedOn Steam_BConnected
    Breakpad_SteamMiniDumpInit Breakpad_SteamSetAppID Breakpad_SteamSetSteamID Breakpad_SteamWriteMiniDumpSetComment
    Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId
}

unsafe extern "win64" fn CreateInterface(name: *const i8, problem: *mut i32) -> usize {
    let _blocking = Blocking::enter();
    if name.is_null() {
        return 0;
    }
    let Some(create) = find(c"CreateInterface") else {
        if !problem.is_null() {
            *problem = 1;
        }
        return 0;
    };
    let create: unsafe extern "C" fn(*const i8, *mut i32) -> usize = std::mem::transmute(create);
    let _without_peb = WithoutPeb::enter();
    object(&str_a(name), create(name, problem))
}
unsafe extern "win64" fn Steam_IsKnownInterface(name: *const i8) -> bool {
    !name.is_null() && versions().iter().any(|v| v.name == str_a(name))
}
unsafe extern "win64" fn Steam_NotifyMissingInterface(_pipe: i32, name: *const i8) {
    gunnlod::once(format!("Steam does not offer the interface {}", str_a(name)));
}

/// CallbackMsg_t: something that has happened.
#[repr(C, packed(4))]
struct Message {
    user: i32,
    number: i32,
    data: *mut u8,
    size: i32,
}
narrow::shape!(Message { user: i32, number: i32, data: *mut u8, size: i32 });
/// The data of the last message, which belongs to the program until it asks for the next one.
static LAST: Mutex<Option<Vec<u8>>> = Mutex::new(None);

unsafe extern "win64" fn Steam_BGetCallback(pipe: i32, out: *mut Message, unused: *mut i32) -> bool {
    let _blocking = Blocking::enter();
    let Some(get) = find(c"Steam_BGetCallback") else { return false };
    let get: unsafe extern "C" fn(i32, *mut Message, *mut i32) -> bool = std::mem::transmute(get);
    let _without_peb = WithoutPeb::enter();
    if !get(pipe, out, unused) {
        return false;
    }
    let m = &mut *out;
    const CALL_COMPLETED: i32 = 703;
    if let Some(layout) = message(m.number, 0, m.size as usize) {
        let mut data = layout.convert(std::slice::from_raw_parts(m.data, m.size as usize));
        m.data = data.as_mut_ptr();
        m.size = data.len() as i32;
        *LAST.lock().unwrap() = Some(data);
    } else if m.number == CALL_COMPLETED && m.size == 16 {
        // SteamAPICallCompleted_t has the size of another message, whose number comes before it.
        let mut data = std::slice::from_raw_parts(m.data, 16).to_vec();
        let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        if let Some(layout) = message(word(8) as i32, 0, word(12) as usize) {
            data[12..].copy_from_slice(&(layout.sizes[1] as u32).to_le_bytes());
            m.data = data.as_mut_ptr();
            *LAST.lock().unwrap() = Some(data);
        }
    }
    true
}
unsafe extern "win64" fn Steam_FreeLastCallback(pipe: i32) -> bool {
    *LAST.lock().unwrap() = None;
    let Some(free) = find(c"Steam_FreeLastCallback") else { return false };
    let free: unsafe extern "C" fn(i32) -> bool = std::mem::transmute(free);
    let _without_peb = WithoutPeb::enter();
    free(pipe)
}
unsafe extern "win64" fn Steam_GetAPICallResult(
    pipe: i32, id: u64, out: *mut u8, room: i32, number: i32, has_failed: *mut bool,
) -> bool {
    let _blocking = Blocking::enter();
    let Some(get) = find(c"Steam_GetAPICallResult") else { return false };
    let get: unsafe extern "C" fn(i32, u64, *mut u8, i32, i32, *mut bool) -> bool = std::mem::transmute(get);
    let _without_peb = WithoutPeb::enter();
    call_result(number, out, room as usize, |out, room| get(pipe, id, out, room as i32, number, has_failed))
}

/// Functions that take whole numbers and pointers only.
macro_rules! same {
    ($($name:ident $symbol:literal)*) => {
        $(unsafe extern "win64" fn $name(a: u64, b: u64, c: u64, d: u64) -> u64 {
            let _blocking = Blocking::enter();
            let Some(function) = find($symbol) else { return 0 };
            let function: unsafe extern "C" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(function);
            let _without_peb = WithoutPeb::enter();
            function(a, b, c, d)
        })*
    };
}
// parameters: none Steam_ReleaseThreadLocalMemory Steam_CreateSteamPipe Steam_BReleaseSteamPipe Steam_ConnectToGlobalUser
// parameters: none Steam_CreateGlobalUser Steam_CreateLocalUser Steam_ReleaseUser Steam_LogOff
// parameters: none Steam_BLoggedOn Steam_BConnected
same! {
    Steam_ReleaseThreadLocalMemory c"Steam_ReleaseThreadLocalMemory"
    Steam_CreateSteamPipe c"Steam_CreateSteamPipe"
    Steam_BReleaseSteamPipe c"Steam_BReleaseSteamPipe"
    Steam_ConnectToGlobalUser c"Steam_ConnectToGlobalUser"
    Steam_CreateGlobalUser c"Steam_CreateGlobalUser"
    Steam_CreateLocalUser c"Steam_CreateLocalUser"
    Steam_ReleaseUser c"Steam_ReleaseUser"
    Steam_LogOff c"Steam_LogOff"
    Steam_BLoggedOn c"Steam_BLoggedOn"
    Steam_BConnected c"Steam_BConnected"
}
/// Reports about crashes, which nobody at Valve could use.
macro_rules! no_reports {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> u32 {
            1
        })*
    };
}
// parameters: none Breakpad_SteamMiniDumpInit Breakpad_SteamSetAppID Breakpad_SteamSetSteamID
// parameters: none Breakpad_SteamWriteMiniDumpSetComment Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId
no_reports! {
    Breakpad_SteamMiniDumpInit Breakpad_SteamSetAppID Breakpad_SteamSetSteamID Breakpad_SteamWriteMiniDumpSetComment
    Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        let (methods, messages) = (include_str!("steam/methods.txt"), include_str!("steam/messages.txt"));
        assert_eq!(versions().len(), methods.lines().count());
        assert_eq!(layouts().len(), messages.lines().count());
        for v in versions() {
            assert!(v.methods.len() <= METHODS.len(), "{}", v.name);
            let mut places: Vec<usize> = v.methods.iter().map(|m| m.place).collect();
            places.sort();
            assert!(places.iter().enumerate().all(|(i, p)| i == *p), "{}", v.name);
            for m in &v.methods {
                for c in &m.codes {
                    if let Code::Fills(_, name) = c {
                        assert!(layouts().iter().any(|l| l.name == *name), "{name}");
                    }
                }
            }
        }
        for l in layouts() {
            assert!(l.gaps.iter().map(|g| g.1).sum::<usize>() + l.sizes[0] <= l.sizes[1], "{}", l.name);
        }
    }
    #[test]
    fn gaps() {
        // HTTPRequestCompleted_t: the number of the request, a number of 8 bytes, and three more.
        let from: Vec<u8> = (1..=24).collect();
        let to = message(2101, 0, 24).unwrap().convert(&from);
        assert_eq!(to[..4], [1, 2, 3, 4]);
        assert_eq!(to[4..8], [0; 4]);
        assert_eq!(to[8..28], from[4..]);
        assert_eq!(to[28..], [0; 4]);
    }

    /// An object of macOS like that of Steam, with one method of each kind.
    #[test]
    fn calls() {
        unsafe extern "C" fn sum(this: u64, a: u64, b: f32, c: u8, d: f64, e: u64, f: u64, g: u64, h: u16) -> u64 {
            assert_eq!(this & 7, 0);
            assert_eq!((a, b, c, d), (1, 2.5, 3, 4.5));
            e * 1000 + f * 100 + g * 10 + h as u64
        }
        unsafe extern "C" fn id(_this: u64, a: u64) -> u64 {
            a + 1
        }
        unsafe extern "C" fn half(_this: u64, a: u64) -> f32 {
            a as f32 / 2.0
        }
        let table = [id as *const () as usize, sum as *const () as usize, half as *const () as usize];
        let real = &table.as_ptr();
        let version = Box::leak(Box::new(version("Test 3 0=1:d2.b3.d4.w8 1=0:r8 2:f").unwrap()));
        let object = Object { table: METHODS.as_ptr() as *const usize, real, version };
        unsafe {
            let floats = [0.0, 0.0, f64::from_bits(2.5f32.to_bits().into()), 0.0];
            let mut slots = [0u64; 16];
            slots[0] = &object as *const Object as u64;
            slots[1..9].copy_from_slice(&[1, 0, 0xff03, 4.5f64.to_bits(), 5, 6, 7, 0xffff_0008]);
            assert_eq!(call(0, slots.as_ptr(), floats.as_ptr()), 5678);

            let mut out = 0u64;
            slots[1..3].copy_from_slice(&[&mut out as *mut u64 as u64, 41]);
            assert_eq!(call(1, slots.as_ptr(), floats.as_ptr()), slots[1]);
            assert_eq!(out, 42);

            slots[1] = 3;
            assert_eq!(f32::from_bits(call(2, slots.as_ptr(), floats.as_ptr()) as u32), 1.5);
        }
    }
    #[test]
    fn programs_for_x64() {
        let folder = std::env::temp_dir().join(format!("suttung-x64-{}", std::process::id()));
        let make = |kind: &str, machine: u16| {
            let mut bytes = vec![0u8; 70];
            bytes[60] = 64;
            bytes[64..66].copy_from_slice(b"PE");
            bytes[68..].copy_from_slice(&machine.to_le_bytes());
            std::fs::create_dir_all(folder.join(kind)).unwrap();
            std::fs::write(folder.join(kind).join("a.exe"), bytes).unwrap();
        };
        let old = folder.join("x86/a.exe").to_str().unwrap().to_string();
        let mut program = old.clone();
        make("x86", 0x14c);
        prefer_x64(&mut program);
        assert_eq!(program, old);
        make("x64", 0x8664);
        prefer_x64(&mut program);
        assert_eq!(program, folder.join("x64/a.exe").to_str().unwrap());
        std::fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn paths() {
        let mut buffer = [0u8; 32];
        buffer[..9].copy_from_slice(b"/Games/A\0");
        assert_eq!(unsafe { give_path(9, buffer.as_mut_ptr(), 32) }, 11);
        assert_eq!(&buffer[..11], b"Z:\\Games\\A\0");
        // Too little room.
        buffer[..9].copy_from_slice(b"/Games/A\0");
        assert_eq!(unsafe { give_path(1, buffer.as_mut_ptr(), 6) }, 1);
        assert_eq!(&buffer[..6], b"Z:\\Ga\0");
    }
}
