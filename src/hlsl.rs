//! Functions of d3d10.dll that compile shaders and effects.
//!
//! There is no compiler for HLSL here. Many programs bring the one of Microsoft along, as d3dcompiler_47.dll or with an
//! older number, or the installer of DirectX has put it into the system. These functions hand the work to it.
#![allow(non_snake_case)]
use crate::loader::{self, Symbol};
use crate::modules::{api, Module};
use std::sync::Once;

type Hresult = u32;
const E_FAIL: Hresult = 0x8000_4005;

/// A function of the newest compiler that can be found.
fn compiler(function: &str) -> Option<usize> {
    const NUMBERS: [u32; 15] = [47, 46, 43, 42, 41, 40, 39, 38, 37, 36, 35, 34, 33, 45, 44];
    for number in NUMBERS {
        let handle = loader::load_library(&format!("d3dcompiler_{number}.dll"));
        // Our own one only describes shaders.
        if handle != 0 && Module::by_handle(handle).is_none() {
            let found = loader::function(handle, Symbol::Name(function));
            if found != 0 {
                return Some(found);
            }
        }
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| eprintln!("suttung: {function} needs a d3dcompiler_47.dll that the program does not have"));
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
unsafe extern "win64" fn D3D10CompileShader(
    source: usize, len: usize, name: usize, macros: usize, include: usize, entry: usize, target: *const u8, flags: u32,
    code: usize, errors: usize,
) -> Hresult {
    let Some(f) = compiler("D3DCompile") else { return E_FAIL };
    narrow::function_at::<Compile>(f)(source, len, name, macros, include, entry, target, flags, 0, code, errors)
}
unsafe extern "win64" fn D3D10CompileEffectFromMemory(
    source: usize, len: usize, name: usize, macros: usize, include: usize, flags: u32, effect_flags: u32, code: usize,
    errors: usize,
) -> Hresult {
    let Some(f) = compiler("D3DCompile") else { return E_FAIL };
    // Programs of 32 bits need the text where they can reach it, and everything static lies below 4 GB there.
    let target = c"fx_4_0".as_ptr().cast();
    narrow::function_at::<Compile>(f)(source, len, name, macros, include, 0, target, flags, effect_flags, code, errors)
}
unsafe extern "win64" fn D3D10PreprocessShader(
    source: usize, len: usize, name: usize, macros: usize, include: usize, text: usize, errors: usize,
) -> Hresult {
    let Some(f) = compiler("D3DPreprocess") else { return E_FAIL };
    type Preprocess = unsafe extern "win64" fn(usize, usize, usize, usize, usize, usize, usize) -> Hresult;
    narrow::function_at::<Preprocess>(f)(source, len, name, macros, include, text, errors)
}
unsafe extern "win64" fn D3D10DisassembleShader(code: usize, len: usize, has_colors: i32, comments: usize, out: usize) -> Hresult {
    let Some(f) = compiler("D3DDisassemble") else { return E_FAIL };
    type Disassemble = unsafe extern "win64" fn(usize, usize, u32, usize, usize) -> Hresult;
    narrow::function_at::<Disassemble>(f)(code, len, (has_colors != 0) as u32, comments, out)
}
unsafe extern "win64" fn D3D10DisassembleEffect(effect: usize, has_colors: i32, out: usize) -> Hresult {
    let Some(f) = compiler("D3DDisassemble10Effect") else { return E_FAIL };
    type Disassemble = unsafe extern "win64" fn(usize, u32, usize) -> Hresult;
    narrow::function_at::<Disassemble>(f)(effect, (has_colors != 0) as u32, out)
}
unsafe extern "win64" fn D3D10GetShaderDebugInfo(code: usize, len: usize, out: usize) -> Hresult {
    let Some(f) = compiler("D3DGetDebugInfo") else { return E_FAIL };
    type Get = unsafe extern "win64" fn(usize, usize, usize) -> Hresult;
    narrow::function_at::<Get>(f)(code, len, out)
}
