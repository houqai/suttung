//! d3dcompiler_47.dll and its older versions, and the functions of d3d10.dll that compile shaders and effects.
//!
//! The compiler itself is a part of Gunnlod. Many programs bring the one of Microsoft along, which then does the work for
//! the functions of d3d10.dll as well, because it knows more.
#![allow(non_snake_case)]
use crate::kernel32::{files, str_a, str_w};
use crate::loader::{self, Symbol};
use crate::modules::{api, Module};
use gunnlod::hlsl::{self, Request};
use narrow::List;
use std::ffi::CString;

type Hresult = u32;
const S_OK: Hresult = 0;
const E_FAIL: Hresult = 0x8000_4005;
const E_INVALIDARG: Hresult = 0x8007_0057;
const FILE_NOT_FOUND: Hresult = 0x8007_0002;

/// A function of the newest compiler that the program has.
fn compiler(function: &str) -> Option<usize> {
    const NUMBERS: [u32; 15] = [47, 46, 43, 42, 41, 40, 39, 38, 37, 36, 35, 34, 33, 45, 44];
    for number in NUMBERS {
        let handle = loader::load_library(&format!("d3dcompiler_{number}.dll"));
        if handle != 0 && Module::by_handle(handle).is_none() {
            let found = loader::function(handle, Symbol::Name(function));
            if found != 0 {
                return Some(found);
            }
        }
    }
    None
}
/// Source, its length, name, macros, includes, entry, target, two sets of flags, and places for the code and the errors.
type Compile = unsafe extern "win64" fn(
    usize, usize, usize, usize, usize, usize, *const u8, u32, u32, usize, usize,
) -> Hresult;

// parameters: 10 D3D10CompileShader
// parameters: 9 D3D10CompileEffectFromMemory
// parameters: 7 D3D10PreprocessShader
// parameters: 5 D3D10DisassembleShader
// parameters: 3 D3D10DisassembleEffect D3D10GetShaderDebugInfo
api! {
    lookup: D3D10CompileShader D3D10CompileEffectFromMemory D3D10PreprocessShader D3D10DisassembleShader D3D10DisassembleEffect
    D3D10GetShaderDebugInfo
}
// parameters: 11 D3DCompile
// parameters: 14 D3DCompile2
// parameters: 9 D3DCompileFromFile
// parameters: 7 D3DPreprocess
// parameters: 5 D3DGetBlobPart
// parameters: 4 D3DStripShader
// parameters: 2 D3DReadFileToBlob
// parameters: 3 D3DWriteBlobToFile
api! {
    lookup_compiler: D3DCompile D3DCompile2 D3DCompileFromFile D3DPreprocess D3DGetBlobPart D3DStripShader D3DReadFileToBlob
    D3DWriteBlobToFile D3DDisassemble
}
unsafe extern "win64" fn D3DDisassemble(_code: usize, _len: usize, _flags: u32, _comments: usize, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    no_text("D3DDisassemble")
}

// --- Parameters ---

unsafe fn text(p: usize) -> String {
    if p == 0 { String::new() } else { str_a(p as *const i8) }
}
/// Pairs of names and values, up to one without a name.
unsafe fn macros(list: usize) -> Vec<(String, String)> {
    let mut all = Vec::new();
    while list != 0 {
        let pair = List(list as *mut usize);
        let name = pair.get(all.len() * 2);
        if name == 0 {
            break;
        }
        all.push((text(name), text(pair.get(all.len() * 2 + 1))));
    }
    all
}
/// Finds the files that a shader includes: with an object of the program, or next to the shader.
struct Includes {
    object: usize,
    directory: String,
    /// What the object has given, and wants to have back.
    open: Vec<usize>,
}
impl Includes {
    fn new(object: usize, name: &str) -> Includes {
        let directory = name.rfind(['\\', '/']).map_or(String::new(), |i| name[..=i].to_owned());
        Includes { object, directory, open: Vec::new() }
    }
    /// An empty name closes the file that was opened last.
    unsafe fn find(&mut self, name: &str, is_local: bool) -> Option<Vec<u8>> {
        /// D3D_COMPILE_STANDARD_FILE_INCLUDE
        const STANDARD: usize = 1;
        match self.object {
            0 => None,
            STANDARD if name.is_empty() => None,
            STANDARD => {
                let path = files::std_path(&format!("{}{name}", self.directory))?;
                std::fs::read(path).or_else(|_| std::fs::read(files::std_path(name).unwrap_or_default())).ok()
            }
            object if name.is_empty() => {
                type Close = unsafe extern "win64" fn(usize, usize) -> u32;
                let data = self.open.pop()?;
                narrow::method::<Close>(object, 1)(object, data);
                None
            }
            object => {
                type Open = unsafe extern "win64" fn(usize, u32, usize, usize, usize, usize) -> i32;
                let c_name = CString::new(name).ok()?;
                let (mut data, mut len) = (0usize, 0u32);
                let parent = self.open.last().copied().unwrap_or(0);
                let places = (&raw mut data as usize, &raw mut len as usize);
                let open = narrow::method::<Open>(object, 0);
                let result = open(object, !is_local as u32, c_name.as_ptr() as usize, parent, places.0, places.1);
                // The program has written through the addresses.
                let (data, len) = (std::ptr::read_volatile(&data), std::ptr::read_volatile(&len));
                if result < 0 || data == 0 && len > 0 {
                    return None;
                }
                let bytes = if len == 0 { Vec::new() } else { std::slice::from_raw_parts(data as *const u8, len as usize).to_vec() };
                self.open.push(data);
                Some(bytes)
            }
        }
    }
}
unsafe fn give(result: Result<Vec<u8>, String>, code: *mut usize, errors: *mut usize) -> Hresult {
    if !code.is_null() {
        *code = 0;
    }
    if !errors.is_null() {
        *errors = 0;
    }
    match result {
        Ok(bytes) => {
            if !code.is_null() {
                hlsl::give_blob(bytes, code);
            }
            S_OK
        }
        Err(message) => {
            if std::env::var_os("SUTTUNG_TRACE").is_some() || errors.is_null() {
                eprintln!("suttung: a shader cannot be compiled: {}", message.trim_end());
            }
            if !errors.is_null() {
                hlsl::give_blob(message.into_bytes().into_iter().chain([0]).collect(), errors);
            }
            E_FAIL
        }
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn run(
    source: &[u8], name: &str, macros_at: usize, include: usize, entry: usize, target: usize, flags: [u32; 2], code: *mut usize,
    errors: *mut usize,
) -> Hresult {
    let [flags, effect_flags] = flags;
    let (entry, target) = (text(entry), text(target));
    let mut includes = Includes::new(include, name);
    let entry = if entry.is_empty() { "main" } else { &entry };
    let request = Request { text: source, name, macros: macros(macros_at), entry, target: &target, flags, effect_flags };
    let result = hlsl::compile(&request, &mut |name, is_local, _| includes.find(name, is_local));
    give(result, code, errors)
}

// --- Functions of d3dcompiler ---

pub unsafe extern "win64" fn D3DCompile(
    source: *const u8, len: usize, name: usize, macros: usize, include: usize, entry: usize, target: usize, flags: u32,
    effect_flags: u32, code: *mut usize, errors: *mut usize,
) -> Hresult {
    if source.is_null() || target == 0 {
        return E_INVALIDARG;
    }
    let source = std::slice::from_raw_parts(source, len);
    run(source, &text(name), macros, include, entry, target, [flags, effect_flags], code, errors)
}
unsafe extern "win64" fn D3DCompile2(
    source: *const u8, len: usize, name: usize, macros: usize, include: usize, entry: usize, target: usize, flags: u32,
    effect_flags: u32, _more_flags: u32, _more: usize, _more_len: usize, code: *mut usize, errors: *mut usize,
) -> Hresult {
    D3DCompile(source, len, name, macros, include, entry, target, flags, effect_flags, code, errors)
}
unsafe extern "win64" fn D3DCompileFromFile(
    name: *const u16, macros: usize, include: usize, entry: usize, target: usize, flags: u32, effect_flags: u32, code: *mut usize,
    errors: *mut usize,
) -> Hresult {
    if name.is_null() || target == 0 {
        return E_INVALIDARG;
    }
    let name = str_w(name);
    let Some(source) = files::std_path(&name).and_then(|p| std::fs::read(p).ok()) else { return FILE_NOT_FOUND };
    run(&source, &name, macros, include, entry, target, [flags, effect_flags], code, errors)
}
unsafe extern "win64" fn D3DPreprocess(
    source: *const u8, len: usize, name: usize, macros_at: usize, include: usize, out: *mut usize, errors: *mut usize,
) -> Hresult {
    if source.is_null() {
        return E_INVALIDARG;
    }
    let name = text(name);
    let mut includes = Includes::new(include, &name);
    let source = std::slice::from_raw_parts(source, len);
    let request = Request { text: source, name: &name, macros: macros(macros_at), entry: "", target: "", flags: 0, effect_flags: 0 };
    let result = hlsl::preprocess(&request, &mut |name, is_local, _| includes.find(name, is_local));
    give(result.map(|t| t.into_bytes().into_iter().chain([0]).collect()), out, errors)
}
unsafe extern "win64" fn D3DGetBlobPart(data: *const u8, len: usize, part: u32, _flags: u32, out: *mut usize) -> Hresult {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    match hlsl::part(std::slice::from_raw_parts(data, len), part) {
        Some(bytes) => {
            hlsl::give_blob(bytes, out);
            S_OK
        }
        None => E_FAIL,
    }
}
unsafe extern "win64" fn D3DStripShader(data: *const u8, len: usize, flags: u32, out: *mut usize) -> Hresult {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    match hlsl::strip(std::slice::from_raw_parts(data, len), flags) {
        Some(bytes) => {
            hlsl::give_blob(bytes, out);
            S_OK
        }
        None => E_FAIL,
    }
}
unsafe extern "win64" fn D3DReadFileToBlob(name: *const u16, out: *mut usize) -> Hresult {
    if name.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    match files::std_path(&str_w(name)).and_then(|p| std::fs::read(p).ok()) {
        Some(bytes) => {
            hlsl::give_blob(bytes, out);
            S_OK
        }
        None => FILE_NOT_FOUND,
    }
}
unsafe extern "win64" fn D3DWriteBlobToFile(blob: usize, name: *const u16, replaces: i32) -> Hresult {
    /// HRESULT_FROM_WIN32(ERROR_FILE_EXISTS)
    const EXISTS: Hresult = 0x8007_0050;
    if blob == 0 || name.is_null() {
        return E_INVALIDARG;
    }
    let Some(path) = files::std_path(&str_w(name)) else { return FILE_NOT_FOUND };
    if replaces == 0 && path.exists() {
        return EXISTS;
    }
    match std::fs::write(path, hlsl::blob_bytes(blob)) {
        Ok(()) => S_OK,
        Err(_) => E_FAIL,
    }
}

// --- Functions of d3d10 ---

unsafe extern "win64" fn D3D10CompileShader(
    source: usize, len: usize, name: usize, macros: usize, include: usize, entry: usize, target: *const u8, flags: u32,
    code: usize, errors: usize,
) -> Hresult {
    match compiler("D3DCompile") {
        Some(f) => narrow::function_at::<Compile>(f)(source, len, name, macros, include, entry, target, flags, 0, code, errors),
        None => compile_here(source, len, name, macros, include, entry, target as usize, [flags, 0], code, errors),
    }
}
/// The same with addresses of the program in place of pointers, which are as wide as its own.
#[allow(clippy::too_many_arguments)]
unsafe fn compile_here(
    source: usize, len: usize, name: usize, macros: usize, include: usize, entry: usize, target: usize, flags: [u32; 2], code: usize,
    errors: usize,
) -> Hresult {
    let (mut own_code, mut own_errors) = (0, 0);
    let result = D3DCompile(
        source as *const u8, len, name, macros, include, entry, target, flags[0], flags[1], &mut own_code, &mut own_errors,
    );
    hand_over(code, own_code);
    hand_over(errors, own_errors);
    result
}
unsafe fn hand_over(place: usize, object: usize) {
    if place != 0 {
        List(place as *mut usize).set(0, object);
    } else if object != 0 {
        hlsl::drop_blob(object);
    }
}
unsafe extern "win64" fn D3D10CompileEffectFromMemory(
    source: usize, len: usize, name: usize, macros: usize, include: usize, flags: u32, effect_flags: u32, code: usize,
    errors: usize,
) -> Hresult {
    // Programs of 32 bits need the text where they can reach it, and everything static lies below 4 GB there.
    let target = c"fx_4_0".as_ptr().cast();
    match compiler("D3DCompile") {
        Some(f) => {
            narrow::function_at::<Compile>(f)(source, len, name, macros, include, 0, target, flags, effect_flags, code, errors)
        }
        None => compile_here(source, len, name, macros, include, 0, target as usize, [flags, effect_flags], code, errors),
    }
}
unsafe extern "win64" fn D3D10PreprocessShader(
    source: usize, len: usize, name: usize, macros: usize, include: usize, text: usize, errors: usize,
) -> Hresult {
    type Preprocess = unsafe extern "win64" fn(usize, usize, usize, usize, usize, usize, usize) -> Hresult;
    if let Some(f) = compiler("D3DPreprocess") {
        return narrow::function_at::<Preprocess>(f)(source, len, name, macros, include, text, errors);
    }
    let (mut own_text, mut own_errors) = (0, 0);
    let result = D3DPreprocess(source as *const u8, len, name, macros, include, &mut own_text, &mut own_errors);
    hand_over(text, own_text);
    hand_over(errors, own_errors);
    result
}
unsafe extern "win64" fn D3D10DisassembleShader(code: usize, len: usize, has_colors: i32, comments: usize, out: usize) -> Hresult {
    let Some(f) = compiler("D3DDisassemble") else { return no_text("D3D10DisassembleShader") };
    type Disassemble = unsafe extern "win64" fn(usize, usize, u32, usize, usize) -> Hresult;
    narrow::function_at::<Disassemble>(f)(code, len, (has_colors != 0) as u32, comments, out)
}
unsafe extern "win64" fn D3D10DisassembleEffect(effect: usize, has_colors: i32, out: usize) -> Hresult {
    let Some(f) = compiler("D3DDisassemble10Effect") else { return no_text("D3D10DisassembleEffect") };
    type Disassemble = unsafe extern "win64" fn(usize, u32, usize) -> Hresult;
    narrow::function_at::<Disassemble>(f)(effect, (has_colors != 0) as u32, out)
}
unsafe extern "win64" fn D3D10GetShaderDebugInfo(code: usize, len: usize, out: usize) -> Hresult {
    let Some(f) = compiler("D3DGetDebugInfo") else { return E_FAIL };
    type Get = unsafe extern "win64" fn(usize, usize, usize) -> Hresult;
    narrow::function_at::<Get>(f)(code, len, out)
}
/// Compiled shaders only become text again with the DLL of Microsoft.
fn no_text(function: &str) -> Hresult {
    gunnlod::once(format!("{function} needs a d3dcompiler_47.dll that the program does not have"));
    E_FAIL
}
