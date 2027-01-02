//! A compiler for HLSL, the language of shaders, for programs that do not bring the one of Microsoft along.
//!
//! - `text.rs` splits the text into words and carries out `#include`, `#define` and `#if`.
//! - `parse.rs` makes the tree of `tree.rs` out of them.
//! - `lower.rs` turns the function that a shader begins with into the simple code of `code.rs`, together with
//!   `intrinsics.rs`, `objects.rs` and `entry.rs`.
//! - `emit.rs` writes that as shader model 4 or 5, and `tables.rs` adds what the shader says about itself.
//! - `old.rs` writes it as shader model 2 or 3 for Direct3D 9.
//! - `effect.rs` compiles whole effects of Direct3D 10.
//!
//! It was written after Microsoft's documentation, and compared with what the original compiler gives.
mod code;
mod effect;
mod emit;
mod entry;
mod intrinsics;
mod layout;
mod lower;
mod objects;
mod old;
mod parse;
mod tables;
mod text;
mod tree;

use crate::com::Ref;
use crate::d3d12::Blob;
use crate::dxbc::{self, Stage};
use lower::{Lower, Target};
use std::collections::HashMap;
use std::rc::Rc;
pub use text::Include;
use text::{error, Error, Preprocessor, Spot, Word};
use tree::*;

type Result<T> = std::result::Result<T, Error>;

/// D3DCOMPILE_PACK_MATRIX_ROW_MAJOR
const ROWS_FIRST: u32 = 1 << 3;
/// D3DCOMPILE_ENABLE_BACKWARDS_COMPATIBILITY
const COMPATIBLE: u32 = 1 << 12;
/// D3DCOMPILE_IEEE_STRICTNESS
const EXACT: u32 = 1 << 13;

/// What a program wants to have compiled.
pub struct Request<'a> {
    pub text: &'a [u8],
    /// For messages.
    pub name: &'a str,
    pub macros: Vec<(String, String)>,
    pub entry: &'a str,
    pub target: &'a str,
    pub flags: u32,
    /// Only for effects, which have no entry.
    pub effect_flags: u32,
}

/// `ps_4_0` and the like.
fn target(name: &str, flags: u32) -> Option<Target> {
    let mut parts = name.split('_');
    let stage = match parts.next()? {
        "ps" => Stage::Pixel,
        "vs" => Stage::Vertex,
        "gs" => Stage::Geometry,
        "hs" => Stage::Hull,
        "ds" => Stage::Domain,
        "cs" => Stage::Compute,
        _ => return None,
    };
    let (major, minor) = (parts.next()?.parse().ok()?, parts.next()?);
    let minor = match minor {
        "a" | "b" => 1,
        "sw" => 255,
        other => other.parse().ok()?,
    };
    // Newer compilers of Microsoft make model 2 out of model 1 as well.
    let (major, minor) = if major == 1 { (2, 0) } else { (major, minor) };
    // What comes behind belongs to feature levels, such as `_level_9_1`.
    Some(Target { stage, major, minor, is_compatible: flags & COMPATIBLE != 0 })
}

/// Messages look like those of the original, since programs show them or look for the word `error`.
fn message(e: &Error, files: &[String]) -> String {
    let name = files.get(e.spot.file as usize).map_or("", String::as_str);
    format!("{name}({},{}): error X3000: {}\n", e.spot.line, e.spot.column, e.text)
}
fn words(r: &Request, include: &mut Include) -> std::result::Result<(Vec<Word>, Vec<String>), String> {
    let files = vec![r.name.to_owned()];
    let mut p = Preprocessor::new(r.name, include);
    for (name, body) in &r.macros {
        p.define(name, body).map_err(|e| message(&e, &files))?;
    }
    p.run(r.text).map_err(|(e, files)| message(&e, &files))
}
/// Only the work of the preprocessor.
pub fn preprocess(r: &Request, include: &mut Include) -> std::result::Result<String, String> {
    words(r, include).map(|(words, files)| text::print(&words, &files))
}
/// The compiled shader, or what is wrong with it.
pub fn compile(r: &Request, include: &mut Include) -> std::result::Result<Vec<u8>, String> {
    /// Nothing else has a part of it any more.
    struct Moved<T>(T);
    unsafe impl<T> Send for Moved<T> {}
    // Files to include come from the program, which expects to be asked on this thread.
    let (words, files) = words(r, include)?;
    let all = Moved((words, files));
    let (entry, target, flags, effect_flags) = (r.entry, r.target, r.flags, r.effect_flags);
    // Functions and loops that are written out lie deep in each other.
    const STACK: usize = 256 << 20;
    std::thread::scope(|s| {
        let work = move || {
            let Moved((words, files)) = { all };
            compile_words(words, entry, target, flags, effect_flags).map_err(|e| message(&e, &files))
        };
        let worker = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, work);
        let Ok(worker) = worker else { return Err("error X3000: there is no memory for the compiler\n".into()) };
        worker.join().unwrap_or_else(|_| Err("error X3000: the compiler has failed\n".into()))
    })
}

// --- Finished shaders ---

/// Hands bytes to the program as an ID3DBlob.
pub unsafe fn give_blob(bytes: Vec<u8>, out: *mut usize) {
    Ref::new(Blob(bytes)).give_to(out);
}
/// What is in one of our blobs.
pub unsafe fn blob_bytes(blob: usize) -> Vec<u8> {
    type Pointer = unsafe extern "win64" fn(usize) -> usize;
    let (data, len) = (narrow::method::<Pointer>(blob, 3)(blob), narrow::method::<Pointer>(blob, 4)(blob));
    std::slice::from_raw_parts(data as *const u8, len).to_vec()
}
pub unsafe fn drop_blob(blob: usize) {
    type Release = unsafe extern "win64" fn(usize) -> u32;
    narrow::method::<Release>(blob, 2)(blob);
}
fn only(file: &[u8], keeps: impl Fn(&[u8; 4]) -> bool) -> Option<Vec<u8>> {
    let all = dxbc::parts(file).ok()?;
    let parts: Vec<(&[u8; 4], &[u8])> = all.iter().filter_map(|(n, body)| Some((<&[u8; 4]>::try_from(*n).ok()?, *body))).collect();
    let parts: Vec<_> = parts.into_iter().filter(|(n, _)| keeps(n)).collect();
    (!parts.is_empty()).then(|| crate::reflect::container(&parts))
}
/// One of D3D_BLOB_PART.
pub fn part(file: &[u8], which: u32) -> Option<Vec<u8>> {
    let names: &[&[u8; 4]] = match which {
        0 => &[b"ISGN", b"ISG1"],
        1 => &[b"OSGN", b"OSG5", b"OSG1"],
        2 => &[b"ISGN", b"ISG1", b"OSGN", b"OSG5", b"OSG1"],
        3 | 4 => &[b"PCSG", b"PSG1"],
        5 => &[b"SDBG", b"SPDB", b"ILDB"],
        14 => &[b"RTS0"],
        _ => {
            crate::once(format!("part {which} of a shader is unknown"));
            return None;
        }
    };
    only(file, |n| names.contains(&n))
}
/// Takes away what is not needed for drawing.
pub fn strip(file: &[u8], flags: u32) -> Option<Vec<u8>> {
    only(file, |n| {
        let flag = match n {
            b"RDEF" | b"STAT" => 1,
            b"SDBG" | b"SPDB" | b"ILDB" | b"ILDN" => 2,
            b"PRIV" => 8,
            b"RTS0" => 16,
            _ => 0,
        };
        flags & flag == 0
    })
}

fn compile_words(words: Vec<Word>, entry: &str, name: &str, flags: u32, effect_flags: u32) -> Result<Vec<u8>> {
    // The original marks single instructions. Here one `precise` makes all of the shader exact, which is never wrong.
    let is_exact = flags & EXACT != 0 || words.iter().any(|w| w.name() == Some("precise"));
    let mut program = parse::parse(words, flags & ROWS_FIRST != 0)?;
    program.is_exact = is_exact;
    match name {
        "fx_4_0" | "fx_4_1" => return effect::write(&program, name == "fx_4_1", flags, effect_flags),
        _ if name.starts_with("fx_") => {
            return error(Spot::default(), format!("effects of the target '{name}' are not supported by this compiler"));
        }
        _ => {}
    }
    let Some(target) = target(name, flags) else { return error(Spot::default(), format!("unrecognized compiler target '{name}'")) };
    shader(program, entry, target, None, flags)
}
/// `given` are the arguments of uniform parameters in effects. Elsewhere such parameters become variables.
fn shader(mut program: Program, entry: &str, target: Target, given: Option<&[Expr]>, flags: u32) -> Result<Vec<u8>> {
    let has_stage = match target.major {
        2..=3 => matches!(target.stage, Stage::Vertex | Stage::Pixel),
        4..=5 => true,
        _ => false,
    };
    if !has_stage {
        return error(Spot::default(), format!("shader model {}.{} is not supported by this compiler", target.major, target.minor));
    }
    if given.is_none() {
        add_parameters(&mut program, entry, target.major < 4);
    }
    let given = given.unwrap_or_default();
    let copied: Rc<std::cell::RefCell<_>> = Rc::default();
    loop {
        let mut l = Lower::new(&program, target, &copied)?;
        let known = copied.borrow().len();
        let values = first_values(&mut l, &program)?;
        match l.compile(entry, given) {
            Ok(compiled) if target.major < 4 => return old::write(compiled, &program, &values),
            Ok(mut compiled) => {
                compiled.settings.is_exact = program.is_exact;
                return Ok(tables::file(&mut compiled, &program, &values, flags));
            }
            Err(_) if copied.borrow().len() > known => {}
            Err(e) => return Err(e),
        }
    }
}
/// Uniform parameters of the first function become variables.
fn add_parameters(program: &mut Program, entry: &str, is_old: bool) {
    let Some(f) = program.functions.iter().rev().find(|f| *f.name == *entry && f.body.is_some()).cloned() else { return };
    let mut variables = Vec::new();
    for p in &f.parameters {
        let is_object = matches!(p.ty.innermost().0, Type::Object(Object::Texture { .. } | Object::Sampler | Object::Comparer));
        if !p.is_uniform && !is_object {
            continue;
        }
        // The original marks the textures and samplers that are written with `uniform`.
        // Before model 4 it marks all of them.
        let name = if (is_object || is_old) && p.is_uniform { format!("${}", p.name).into() } else { p.name.clone() };
        let variable = Variable {
            name, ty: p.ty.clone(), spot: f.spot, value: p.value.clone(), semantic: p.semantic.clone(), register: p.register.clone(),
            pack_offset: None, is_static: false, is_const: false, is_shared_memory: false, is_shared: false, annotations: Vec::new(),
        };
        let number = program.globals.len();
        program.parameters.push(number);
        if !is_object {
            variables.push(number);
        }
        let buffer = (!is_object).then_some(program.buffers.len());
        program.globals.push(Global { variable: Rc::new(variable), buffer });
    }
    if !variables.is_empty() {
        program.buffers.push(Buffer {
            name: "$Params".into(), is_texture: false, register: Register::default(), is_shared: false, variables,
        });
    }
}
/// What variables in buffers begin with, as bytes.
fn first_values(l: &mut Lower, program: &Program) -> Result<HashMap<usize, Vec<u8>>> {
    let mut all = HashMap::new();
    for (i, g) in program.globals.iter().enumerate() {
        let (Some(value), Some(_)) = (&g.variable.value, g.buffer) else { continue };
        let ty = &g.variable.ty;
        let v = l.initial(value, ty)?;
        let (mut places, mut bases) = (Vec::new(), Vec::new());
        layout::bytes(ty, 0, l.is_old(), &mut places);
        ty.bases(&mut bases);
        let mut bytes = vec![0; layout::size(ty, l.is_old()) as usize];
        for ((at, v), base) in places.iter().zip(&v.v).zip(&bases) {
            let Some(bits) = v.bits() else { return error(value.spot, "the value of a variable in a buffer has to be constant") };
            let bits = if *base == Some(Base::Bool) && !l.is_old() { (bits != 0) as u32 } else { bits };
            bytes[*at as usize..][..4].copy_from_slice(&bits.to_le_bytes());
        }
        all.insert(i, bytes);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn try_compile(text: &str, entry: &str, target: &str) -> std::result::Result<Vec<u8>, String> {
        let r = Request { text: text.as_bytes(), name: "test.hlsl", macros: Vec::new(), entry, target, flags: 0, effect_flags: 0 };
        compile(&r, &mut |_, _, _| None)
    }
    /// The code, which the reader must understand.
    fn code(text: &str, target: &str) -> dxbc::Shader {
        let file = try_compile(text, "main", target).unwrap_or_else(|e| panic!("{e}"));
        crate::reflect::Reflection::new(&file, false).unwrap();
        dxbc::parse(&file).unwrap()
    }
    fn count(s: &dxbc::Shader, op: u32) -> usize {
        s.code.iter().filter(|i| i.op == op).count()
    }

    #[test]
    fn vectors_become_one_instruction() {
        use crate::op::*;
        let s = code("float4 a; float4 main(float4 p : P, float2 t : T) : SV_Target { return p * a + t.xyxy; }", "ps_4_0");
        assert_eq!((count(&s, MUL), count(&s, ADD)), (1, 1));
        let s = code("float4x4 m; float4 main(float4 p : P) : SV_Position { return mul(p, m); }", "vs_4_0");
        assert_eq!(count(&s, DP4), 4);
        let s = code("float4x4 m; float4 main(float4 p : P) : SV_Position { return mul(m, p); }", "vs_4_0");
        assert_eq!((count(&s, MUL), count(&s, MAD)), (1, 3));
    }
    #[test]
    fn exact_shaders_say_so() {
        let usual = code("float4 main(float4 p : P) : SV_Target { float4 a = p * 2; return a; }", "ps_5_0");
        let exact = code("float4 main(float4 p : P) : SV_Target { precise float4 a = p * 2; return a; }", "ps_5_0");
        assert_eq!((usual.is_exact(), exact.is_exact()), (false, true));
    }
    #[test]
    fn loops() {
        use crate::op::*;
        let short = "float4 main(float4 p : P) : SV_Target { float4 s = 0; for (int i = 0; i < 4; i++) s += p * i; return s; }";
        assert_eq!(count(&code(short, "ps_4_0"), LOOP), 0);
        let long = "int n; float4 main(float4 p : P) : SV_Target {
            float4 s = 0; for (int i = 0; i < n; i++) { if (i == 3) continue; if (s.x > 5) return 1; s += p * i; } return s; }";
        let s = code(long, "ps_4_0");
        assert_eq!((count(&s, LOOP), count(&s, ENDLOOP)), (1, 1));
        // An index of a texture has to be known, so the loop is written out.
        let textures = "Texture2D t[3]; SamplerState s; float4 main(float2 p : P) : SV_Target {
            float4 c = 0; [loop] for (int i = 0; i < 3; i++) c += t[i].Sample(s, p); return c; }";
        let s = code(textures, "ps_4_0");
        assert_eq!((count(&s, LOOP), count(&s, SAMPLE)), (0, 3));
    }
    #[test]
    fn functions_and_structures() {
        let text = "
            struct Light { float3 color; float range; float at(float d) { return saturate(1 - d / range); } };
            cbuffer Scene : register(b2) { Light lights[3]; float4x4 view; };
            static const float weights[5] = { 0.1, 0.2, 0.4, 0.2, 0.1 };
            float f(float x) { return x * 2; }
            float f(float2 x) { return x.x + x.y; }
            void both(float x, out float a, inout float b) { a = x + 1; b *= a; }
            uint pick;
            float4 main(float4 p : SV_Position, float2 t : TEXCOORD0, bool front : SV_IsFrontFace) : SV_Target {
                float3 sum = 0;
                for (uint i = 0; i < 3; i++) { Light l = lights[i]; sum += l.color * l.at(t.x); }
                float a, b = 2;
                both(t.y, a, b);
                if (front) sum.x += weights[pick % 5] + f(t) + f(t.x);
                switch (pick) { case 0: sum.y = 1; break; case 1: case 2: sum.y = a; break; default: sum.z = b; }
                return float4(sum, lights[pick].range);
            }";
        let file = try_compile(text, "main", "ps_5_0").unwrap();
        let r = crate::reflect::Reflection::new(&file, false).unwrap();
        let needs: Vec<(u32, u32)> = r.needs().iter().map(|n| (n.kind, n.register)).collect();
        assert_eq!(needs, [(0, 0), (0, 2)]);
        dxbc::parse(&file).unwrap();
    }
    #[test]
    fn errors_have_places() {
        let e = try_compile("float4 main() : SV_Target {\n  return x;\n}", "main", "ps_4_0").unwrap_err();
        assert_eq!(e, "test.hlsl(2,10): error X3000: undeclared identifier 'x'\n");
        assert!(try_compile("float4 main( : SV_Target", "main", "ps_4_0").unwrap_err().contains("syntax error"));
        assert!(try_compile("float4 f() : SV_Target { return 0; }", "main", "ps_4_0").unwrap_err().contains("entrypoint not found"));
    }
    /// Compiles the files in GUNNLOD_HLSL, which are separated by colons: `path=entry=target`.
    #[test]
    fn compiles_files() {
        for one in std::env::var("GUNNLOD_HLSL").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            let parts: Vec<&str> = one.split('=').collect();
            let text = std::fs::read(parts[0]).unwrap();
            let (name, entry, target) = (parts[0], parts[1], parts[2]);
            let r = Request { text: &text, name, macros: Vec::new(), entry, target, flags: 0, effect_flags: 0 };
            match compile(&r, &mut |_, _, _| None) {
                Ok(file) => {
                    std::fs::write(format!("{}.{}.dxbc", parts[0], parts[1]), &file).unwrap();
                    dxbc::parse(&file).unwrap().code.iter().for_each(|i| println!("{i:?}"));
                }
                Err(e) => println!("{e}"),
            }
        }
    }
}
