//! What a compiled shader says about itself: the buffers, textures and values that it needs. This is
//! the part of d3dcompiler_47.dll that programs use for shaders that are compiled already. There is
//! no compiler for HLSL.
//!
//! The part RDEF of the container has tables of numbers, with places of names and of other tables.
//! The objects for buffers, variables and types have no reference counts. They live as long as the
//! reflection they come from.
#![allow(non_snake_case)]
use crate::com::*;
use crate::d3d12::Blob;
use crate::{dxbc, once, op};
use std::ffi::{c_char, CStr};
use std::sync::OnceLock;

const REFLECTION: Guid = guid(0x8d53_6ca1, 0x0cca, 0x4956, 0xa837_7869_6375_5584);
/// Those of older versions of the DLL have fewer methods at the end.
const REFLECTION_43: Guid = guid(0x0a23_3719, 0x3960, 0x4578, 0x9d7c_203b_8b1d_9cc1);
/// Of Direct3D 10 and 10.1, which tell less.
const REFLECTION_10: Guid = guid(0xd40e_20b6, 0xf8f7, 0x42ad, 0xab20_4baf_8f15_dfaa);
const REFLECTION_101: Guid = guid(0xc345_7783, 0xa846, 0x47ce, 0x9520_cea6_f66e_7447);
const INVALID_DATA: Hresult = 0x887a_0001; // DXGI_ERROR_INVALID_CALL

type Result<T> = std::result::Result<T, String>;

// --- Containers ---

/// A container with some of the parts. Nothing here looks at the checksum, which stays empty.
pub fn container(parts: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    const HEADER: usize = 32;
    let size = HEADER + parts.iter().map(|(_, body)| 4 + 8 + body.len()).sum::<usize>();
    let mut out = b"DXBC".to_vec();
    out.extend([0; 16]);
    out.extend([1, size as u32, parts.len() as u32].iter().flat_map(|n| n.to_le_bytes()));
    let mut at = HEADER + parts.len() * 4;
    for (_, body) in parts {
        out.extend((at as u32).to_le_bytes());
        at += 8 + body.len();
    }
    for (name, body) in parts {
        out.extend(*name);
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(*body);
    }
    out
}
const INPUTS: [&[u8; 4]; 2] = [b"ISGN", b"ISG1"];
const OUTPUTS: [&[u8; 4]; 3] = [b"OSGN", b"OSG5", b"OSG1"];
unsafe fn signature(data: *const u8, len: usize, names: &[&[u8; 4]], out: *mut usize) -> Hresult {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let data = std::slice::from_raw_parts(data, len);
    let parts: Vec<_> = names.iter().filter_map(|n| Some((*n, dxbc::part(data, n)?))).collect();
    if parts.is_empty() {
        return E_FAIL;
    }
    Ref::new(Blob(container(&parts))).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn D3DGetInputSignatureBlob(data: *const u8, len: usize, out: *mut usize) -> Hresult {
    signature(data, len, &INPUTS, out)
}
pub unsafe extern "win64" fn D3DGetOutputSignatureBlob(data: *const u8, len: usize, out: *mut usize) -> Hresult {
    signature(data, len, &OUTPUTS, out)
}
pub unsafe extern "win64" fn D3DGetInputAndOutputSignatureBlob(data: *const u8, len: usize, out: *mut usize) -> Hresult {
    signature(data, len, &[&INPUTS[..], &OUTPUTS].concat(), out)
}
pub unsafe extern "win64" fn D3DCreateBlob(len: usize, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    Ref::new(Blob(vec![0; len])).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn D3DReflect(data: *const u8, len: usize, id: *const Guid, out: *mut usize) -> Hresult {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    let is_ten = id.as_ref().is_some_and(|id| [REFLECTION_10, REFLECTION_101].contains(id));
    match Reflection::new(std::slice::from_raw_parts(data, len), is_ten) {
        Ok(reflection) => {
            let object = Ref::new(reflection);
            query(from_address::<Reflection>(object.address()), id, out)
        }
        Err(e) => {
            once(format!("a shader cannot be described: {e}"));
            INVALID_DATA
        }
    }
}
pub unsafe extern "win64" fn D3D10ReflectShader(data: *const u8, len: usize, out: *mut usize) -> Hresult {
    D3DReflect(data, len, &REFLECTION_10, out)
}

// --- Reading the tables ---

/// The bytes of a part. Names in them end with a NUL, so programs can get their addresses.
#[derive(Clone, Copy)]
struct Table<'a>(&'a [u8]);
impl Table<'_> {
    fn word(&self, at: usize) -> Result<u32> {
        let bytes = self.0.get(at..at.wrapping_add(4)).ok_or("a table is cut off")?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }
    fn half(&self, at: usize) -> Result<u32> {
        Ok(self.word(at & !3)? >> (at % 4 * 8) & 0xffff)
    }
    fn name(&self, at: usize) -> Result<*const c_char> {
        let text = self.0.get(at..).ok_or("a name is outside of its table")?;
        CStr::from_bytes_until_nul(text).map(|t| t.as_ptr()).map_err(|_| "a name has no end".into())
    }
    /// The number at a place, which must not be larger than anything that makes sense.
    fn count(&self, at: usize) -> Result<usize> {
        const MOST: u32 = 0x1_0000;
        self.word(at).and_then(|n| if n < MOST { Ok(n as usize) } else { Err("a table is too long".into()) })
    }
}

/// D3D11_SHADER_DESC. Counts of kinds of instructions, which are only for people, are left out.
#[repr(C)]
#[derive(Clone)]
struct ShaderDesc {
    version: u32,
    creator: *const c_char,
    flags: u32,
    buffers: u32,
    bindings: u32,
    inputs: u32,
    outputs: u32,
    instructions: u32,
    temporaries: u32,
    others: [u32; 20],
    patch_constants: u32,
    more: [u32; 8],
}
narrow::shape!(ShaderDesc { version: u32, creator: *const c_char, flags: u32, buffers: u32, bindings: u32,
    inputs: u32, outputs: u32, instructions: u32, temporaries: u32, others: [u32; 20], patch_constants: u32,
    more: [u32; 8] });
const _: () = assert!(size_of::<ShaderDesc>() == 160);
/// D3D11_SHADER_INPUT_BIND_DESC
#[repr(C)]
#[derive(Clone)]
struct Binding {
    name: *const c_char,
    kind: u32,
    register: u32,
    count: u32,
    flags: u32,
    returns: u32,
    dimension: u32,
    samples: u32,
}
narrow::shape!(Binding { name: *const c_char, kind: u32, register: u32, count: u32, flags: u32, returns: u32,
    dimension: u32, samples: u32 });
/// D3D11_SIGNATURE_PARAMETER_DESC
#[repr(C)]
#[derive(Clone)]
struct Parameter {
    name: *const c_char,
    index: u32,
    register: u32,
    system: u32,
    component: u32,
    mask: u8,
    used: u8,
    stream: u32,
    precision: u32,
}
narrow::shape!(Parameter { name: *const c_char, index: u32, register: u32, system: u32, component: u32, mask: u8,
    used: u8, stream: u32, precision: u32 });
/// D3D11_SHADER_BUFFER_DESC
#[repr(C)]
#[derive(Clone)]
struct BufferDesc {
    name: *const c_char,
    kind: u32,
    variables: u32,
    size: u32,
    flags: u32,
}
narrow::shape!(BufferDesc { name: *const c_char, kind: u32, variables: u32, size: u32, flags: u32 });
/// D3D11_SHADER_VARIABLE_DESC
#[repr(C)]
#[derive(Clone)]
struct VariableDesc {
    name: *const c_char,
    start: u32,
    size: u32,
    flags: u32,
    value: *const u8,
    textures: [u32; 4],
}
narrow::shape!(VariableDesc { name: *const c_char, start: u32, size: u32, flags: u32, value: *const u8,
    textures: [u32; 4] });
/// D3D11_SHADER_TYPE_DESC
#[repr(C)]
#[derive(Clone)]
struct TypeDesc {
    class: u32,
    kind: u32,
    rows: u32,
    columns: u32,
    elements: u32,
    members: u32,
    offset: u32,
    name: *const c_char,
}
narrow::shape!(TypeDesc { class: u32, kind: u32, rows: u32, columns: u32, elements: u32, members: u32,
    offset: u32, name: *const c_char });

// The same of Direct3D 10. They end earlier, and programs have no room for the rest.
/// D3D10_SHADER_DESC
#[repr(C)]
#[derive(Clone)]
struct ShaderDesc10 {
    version: u32,
    creator: *const c_char,
    /// The flags, and the counts of everything up to the temporaries.
    counts: [u32; 7],
    others: [u32; 19],
}
narrow::shape!(ShaderDesc10 { version: u32, creator: *const c_char, counts: [u32; 7], others: [u32; 19] });
/// D3D10_SIGNATURE_PARAMETER_DESC
#[repr(C)]
#[derive(Clone)]
pub struct Parameter10 {
    name: *const c_char,
    index: u32,
    register: u32,
    system: u32,
    component: u32,
    mask: u8,
    used: u8,
}
narrow::shape!(Parameter10 { name: *const c_char, index: u32, register: u32, system: u32, component: u32, mask: u8, used: u8 });
impl Parameter10 {
    fn new(p: &Parameter) -> Parameter10 {
        let Parameter { name, index, register, system, component, mask, used, .. } = *p;
        Parameter10 { name, index, register, system, component, mask, used }
    }
}
/// D3D10_SHADER_VARIABLE_DESC
#[repr(C)]
#[derive(Clone)]
struct VariableDesc10 {
    name: *const c_char,
    start: u32,
    size: u32,
    flags: u32,
    value: *const u8,
}
narrow::shape!(VariableDesc10 { name: *const c_char, start: u32, size: u32, flags: u32, value: *const u8 });

// The first field of the next three is what programs expect at the address of an object.
#[repr(C)]
struct Buffer {
    methods: *const usize,
    desc: Option<BufferDesc>,
    variables: Vec<Box<Variable>>,
}
narrow::same!(Buffer);
#[repr(C)]
struct Variable {
    methods: *const usize,
    desc: Option<VariableDesc>,
    kind: *const Type,
    buffer: *const Buffer,
}
narrow::same!(Variable);
#[repr(C)]
struct Type {
    methods: *const usize,
    desc: Option<TypeDesc>,
    members: Vec<(*const c_char, *const Type)>,
}
narrow::same!(Type);

pub struct Reflection {
    desc: ShaderDesc,
    buffers: Vec<Box<Buffer>>,
    /// Those of the variables, and of their members.
    _types: Vec<Box<Type>>,
    bindings: Vec<Binding>,
    inputs: Vec<Parameter>,
    outputs: Vec<Parameter>,
    patch_constants: Vec<Parameter>,
    group: [u32; 3],
    /// What the names and the first values point into.
    _data: Box<[u8]>,
}
// Nothing changes after it is made.
unsafe impl Send for Reflection {}
unsafe impl Sync for Reflection {}

/// A buffer, a texture or a sampler that a shader needs, for effects.
pub struct Need {
    pub name: *const c_char,
    /// D3D_SHADER_INPUT_TYPE
    pub kind: u32,
    pub register: u32,
    pub count: u32,
}
impl Reflection {
    pub fn needs(&self) -> Vec<Need> {
        self.bindings.iter().map(|b| Need { name: b.name, kind: b.kind, register: b.register, count: b.count }).collect()
    }
    /// The inputs and the outputs.
    pub fn signatures(&self) -> [Vec<Parameter10>; 2] {
        [&self.inputs, &self.outputs].map(|list| list.iter().map(Parameter10::new).collect())
    }
    /// `is_ten` makes the objects for variables and types those of Direct3D 10.
    pub fn new(data: &[u8], is_ten: bool) -> Result<Reflection> {
        dxbc::container_size(data)?;
        let own: Box<[u8]> = data.into();
        // It moves into the object, but the bytes stay where they are.
        let data: &[u8] = unsafe { std::slice::from_raw_parts(own.as_ptr(), own.len()) };
        let table = Table(dxbc::part(data, b"RDEF").ok_or("it has no part RDEF")?);
        let target = table.word(16)?;
        let is_new = target & 0xffff >= 0x500;

        let (mut buffers, mut types) = (Vec::new(), Vec::new());
        let first = table.word(4)? as usize;
        for i in 0..table.count(0)? {
            buffers.push(buffer(table, first + i * 24, is_new, &mut types)?);
        }
        if is_ten {
            types.iter_mut().for_each(|t| t.methods = type_methods_10());
            buffers.iter_mut().flat_map(|b| &mut b.variables).for_each(|v| v.methods = variable_methods_10());
        }
        // Model 5.1 adds two numbers.
        let size = if target & 0xffff >= 0x501 { 40 } else { 32 };
        let first = table.word(12)? as usize;
        let bindings = (0..table.count(8)?).map(|i| binding(table, first + i * size)).collect::<Result<Vec<_>>>()?;

        const PIXEL: u32 = 0xffff;
        let is_pixel = target >> 16 == PIXEL;
        let list = |names: &[&[u8; 4]], renames: bool| match names.iter().find_map(|n| Some((*n, dxbc::part(data, n)?))) {
            Some((name, part)) => parameters(Table(part), name, renames),
            None => Ok(Vec::new()),
        };
        let inputs = list(&INPUTS, false)?;
        let outputs = list(&OUTPUTS, is_pixel)?;
        let patch_constants = list(&[b"PCSG", b"PSG1"], false)?;

        let statistics = dxbc::part(data, b"STAT").map(Table);
        let statistic = |i: usize| statistics.and_then(|s| s.word(i * 4).ok()).unwrap_or(0);
        let code = dxbc::part(data, b"SHEX").or_else(|| dxbc::part(data, b"SHDR"));
        let version = code.and_then(|c| Table(c).word(0).ok()).unwrap_or(0);
        let shader = dxbc::parse(data).ok();
        let group = shader.and_then(|s| {
            let found = s.code.into_iter().find(|i| i.op == op::DCL_THREAD_GROUP)?;
            found.rest.get(..3)?.try_into().ok()
        });
        let desc = ShaderDesc {
            version,
            creator: table.name(table.word(24)? as usize)?,
            flags: table.word(20)?,
            buffers: buffers.len() as u32,
            bindings: bindings.len() as u32,
            inputs: inputs.len() as u32,
            outputs: outputs.len() as u32,
            instructions: statistic(0),
            temporaries: statistic(1),
            others: [0; 20],
            patch_constants: patch_constants.len() as u32,
            more: [0; 8],
        };
        let group = group.unwrap_or_default();
        Ok(Reflection { desc, buffers, _types: types, bindings, inputs, outputs, patch_constants, group, _data: own })
    }
}
fn buffer(table: Table, at: usize, is_new: bool, types: &mut Vec<Box<Type>>) -> Result<Box<Buffer>> {
    let word = |i: usize| table.word(at + i * 4);
    let count = table.count(at + 4)?;
    let desc = BufferDesc { name: table.name(word(0)? as usize)?, kind: word(5)?, variables: count as u32, size: word(3)?, flags: word(4)? };
    let mut buffer = Box::new(Buffer { methods: buffer_methods(), desc: Some(desc), variables: Vec::new() });
    let (first, size) = (word(2)? as usize, if is_new { 40 } else { 24 });
    for i in 0..count {
        let at = first + i * size;
        let word = |i: usize| table.word(at + i * 4);
        let len = word(2)?;
        let value = match word(5)? as usize {
            0 => std::ptr::null(),
            at => table.0.get(at..at.saturating_add(len as usize)).ok_or("a value is outside of its table")?.as_ptr(),
        };
        let textures = if is_new { [word(6)?, word(7)?, word(8)?, word(9)?] } else { [0; 4] };
        let desc = VariableDesc { name: table.name(word(0)? as usize)?, start: word(1)?, size: len, flags: word(3)?, value, textures };
        let kind = kind(table, word(4)? as usize, 0, is_new, types, 0)?;
        buffer.variables.push(Box::new(Variable { methods: variable_methods(), desc: Some(desc), kind, buffer: &*buffer }));
    }
    Ok(buffer)
}
/// `offset` is the place in the structure that the type is a member of.
fn kind(table: Table, at: usize, offset: u32, is_new: bool, types: &mut Vec<Box<Type>>, depth: u32) -> Result<*const Type> {
    const DEEPEST: u32 = 16;
    const MOST: usize = 0x1_0000;
    if depth > DEEPEST || types.len() > MOST {
        return Err("a type has too many parts".into());
    }
    let count = table.half(at + 10)? as usize;
    let first = table.word(at + 12)? as usize;
    let mut members = Vec::new();
    for i in 0..count {
        let member = |n: usize| table.word(first + i * 12 + n * 4);
        members.push((table.name(member(0)? as usize)?, kind(table, member(1)? as usize, member(2)?, is_new, types, depth + 1)?));
    }
    let desc = TypeDesc {
        class: table.half(at)?,
        kind: table.half(at + 2)?,
        rows: table.half(at + 4)?,
        columns: table.half(at + 6)?,
        elements: table.half(at + 8)?,
        members: count as u32,
        offset,
        name: if is_new { table.name(table.word(at + 32)? as usize)? } else { std::ptr::null() },
    };
    types.push(Box::new(Type { methods: type_methods(), desc: Some(desc), members }));
    Ok(&**types.last().unwrap())
}
fn binding(table: Table, at: usize) -> Result<Binding> {
    let word = |i: usize| table.word(at + i * 4);
    Ok(Binding {
        name: table.name(word(0)? as usize)?,
        kind: word(1)?,
        returns: word(2)?,
        dimension: word(3)?,
        samples: word(4)?,
        register: word(5)?,
        count: word(6)?,
        flags: word(7)?,
    })
}
/// `renames` is for the outputs of pixel shaders, whose meaning is only in their names.
fn parameters(table: Table, part: &[u8; 4], renames: bool) -> Result<Vec<Parameter>> {
    // Newer forms start with the stream, and the newest end with the precision.
    let (size, first) = match part {
        [.., b'1'] => (32, 4),
        [.., b'5'] => (28, 4),
        _ => (24, 0),
    };
    const NAMES: [(&str, u32); 6] = [
        ("SV_TARGET", 64), ("SV_DEPTH", 65), ("SV_COVERAGE", 66), ("SV_DEPTHGREATEREQUAL", 67), ("SV_DEPTHLESSEQUAL", 68),
        ("SV_STENCILREF", 69),
    ];
    (0..table.count(0)?).map(|i| {
        let at = 8 + i * size;
        let word = |n: usize| table.word(at + first + n * 4);
        let name = table.name(word(0)? as usize)?;
        let text = unsafe { CStr::from_ptr(name) }.to_string_lossy().to_uppercase();
        let renamed = NAMES.iter().find(|(n, _)| renames && *n == text).map(|(_, value)| *value);
        let masks = word(5)?;
        Ok(Parameter {
            name,
            index: word(1)?,
            system: renamed.map_or_else(|| word(2), Ok)?,
            component: word(3)?,
            register: word(4)?,
            mask: masks as u8,
            used: (masks >> 8) as u8,
            stream: if first > 0 { table.word(at)? } else { 0 },
            precision: if size == 32 { table.word(at + 28)? } else { 0 },
        })
    }).collect()
}

// --- What programs call ---

unsafe fn give<T: Clone>(value: Option<&T>, out: *mut T) -> Hresult {
    match value {
        Some(value) if !out.is_null() => {
            out.write(value.clone());
            S_OK
        }
        Some(_) => E_INVALIDARG,
        None => E_FAIL,
    }
}
unsafe fn is(name: *const c_char, wanted: *const c_char) -> bool {
    !name.is_null() && !wanted.is_null() && CStr::from_ptr(name) == CStr::from_ptr(wanted)
}

/// What programs get for things that are not there. Its methods fail, but can be called.
struct Nothing(Buffer, Variable, Type);
unsafe impl Send for Nothing {}
unsafe impl Sync for Nothing {}
fn nothing() -> &'static Nothing {
    static NOTHING: OnceLock<Box<Nothing>> = OnceLock::new();
    NOTHING.get_or_init(|| {
        let mut all = Box::new(Nothing(
            Buffer { methods: buffer_methods(), desc: None, variables: Vec::new() },
            Variable { methods: variable_methods(), desc: None, kind: std::ptr::null(), buffer: std::ptr::null() },
            Type { methods: type_methods(), desc: None, members: Vec::new() },
        ));
        (all.1.kind, all.1.buffer) = (&all.2, &all.0);
        all
    })
}

impl Class for Reflection {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Reflection, "ID3D11ShaderReflection"; [REFLECTION, REFLECTION_43] {
            GetDesc GetConstantBufferByIndex GetConstantBufferByName GetResourceBindingDesc GetInputParameterDesc
            GetOutputParameterDesc GetPatchConstantParameterDesc GetVariableByName GetResourceBindingDescByName
            "GetMovInstructionCount" "GetMovcInstructionCount" "GetConversionInstructionCount" "GetBitwiseInstructionCount"
            "GetGSInputPrimitive" "IsSampleFrequencyShader" GetNumInterfaceSlots "GetMinFeatureLevel" GetThreadGroupSize
            "GetRequiresFlags"
        }
        [REFLECTION_10, REFLECTION_101] {
            GetDesc10 GetConstantBufferByIndex GetConstantBufferByName GetResourceBindingDesc GetInputParameterDesc10
            GetOutputParameterDesc10 GetVariableByName GetResourceBindingDescByName "GetMovInstructionCount"
            "GetMovcInstructionCount" "GetConversionInstructionCount" "GetBitwiseInstructionCount" "GetGSInputPrimitive"
            "IsLevel9Shader" "IsSampleFrequencyShader"
        })
    }
}
unsafe extern "win64" fn GetDesc10(this: This<Reflection>, out: *mut ShaderDesc10) -> Hresult {
    let d = &this.desc;
    let counts = [d.flags, d.buffers, d.bindings, d.inputs, d.outputs, d.instructions, d.temporaries];
    give(Some(&ShaderDesc10 { version: d.version, creator: d.creator, counts, others: [0; 19] }), out)
}
unsafe extern "win64" fn GetInputParameterDesc10(this: This<Reflection>, i: u32, out: *mut Parameter10) -> Hresult {
    give(this.inputs.get(i as usize).map(Parameter10::new).as_ref(), out)
}
unsafe extern "win64" fn GetOutputParameterDesc10(this: This<Reflection>, i: u32, out: *mut Parameter10) -> Hresult {
    give(this.outputs.get(i as usize).map(Parameter10::new).as_ref(), out)
}
unsafe extern "win64" fn GetDesc(this: This<Reflection>, out: *mut ShaderDesc) -> Hresult {
    give(Some(&this.desc), out)
}
unsafe extern "win64" fn GetConstantBufferByIndex(this: This<Reflection>, i: u32) -> *const Buffer {
    this.buffers.get(i as usize).map_or(&nothing().0, |b| &**b)
}
unsafe extern "win64" fn GetConstantBufferByName(this: This<Reflection>, name: *const c_char) -> *const Buffer {
    let found = this.buffers.iter().find(|b| b.desc.as_ref().is_some_and(|d| is(d.name, name)));
    found.map_or(&nothing().0, |b| &**b)
}
unsafe extern "win64" fn GetResourceBindingDesc(this: This<Reflection>, i: u32, out: *mut Binding) -> Hresult {
    give(this.bindings.get(i as usize), out)
}
unsafe extern "win64" fn GetResourceBindingDescByName(this: This<Reflection>, name: *const c_char, out: *mut Binding) -> Hresult {
    give(this.bindings.iter().find(|b| is(b.name, name)), out)
}
unsafe extern "win64" fn GetInputParameterDesc(this: This<Reflection>, i: u32, out: *mut Parameter) -> Hresult {
    give(this.inputs.get(i as usize), out)
}
unsafe extern "win64" fn GetOutputParameterDesc(this: This<Reflection>, i: u32, out: *mut Parameter) -> Hresult {
    give(this.outputs.get(i as usize), out)
}
unsafe extern "win64" fn GetPatchConstantParameterDesc(this: This<Reflection>, i: u32, out: *mut Parameter) -> Hresult {
    give(this.patch_constants.get(i as usize), out)
}
unsafe extern "win64" fn GetVariableByName(this: This<Reflection>, name: *const c_char) -> *const Variable {
    this.buffers.iter().find_map(|b| variable(b, name)).unwrap_or(&nothing().1)
}
/// Classes that are chosen when a shader is bound do not exist here.
unsafe extern "win64" fn GetNumInterfaceSlots(_this: This<Reflection>) -> u32 {
    0
}
unsafe extern "win64" fn GetThreadGroupSize(this: This<Reflection>, x: *mut u32, y: *mut u32, z: *mut u32) -> u32 {
    for (out, size) in [x, y, z].into_iter().zip(this.group) {
        if !out.is_null() {
            *out = size;
        }
    }
    this.group.iter().product()
}

/// A table of methods for objects without reference counts.
#[macro_export]
macro_rules! methods {
    ($name:literal; $($method:tt)*) => {{
        static LIST: OnceLock<Vec<usize>> = OnceLock::new();
        LIST.get_or_init(|| crate::com::table(vec![$(crate::method!($name, $method)),*])).as_ptr()
    }};
}
fn buffer_methods() -> *const usize {
    methods!("ID3D11ShaderReflectionConstantBuffer"; BufferGetDesc GetVariableByIndex BufferGetVariableByName)
}
fn variable_methods() -> *const usize {
    methods!("ID3D11ShaderReflectionVariable"; VariableGetDesc GetType GetBuffer GetInterfaceSlot)
}
fn type_methods() -> *const usize {
    methods!("ID3D11ShaderReflectionType"; TypeGetDesc GetMemberTypeByIndex GetMemberTypeByName GetMemberTypeName IsEqual
        NoType NoType NoCount NoTypeAt "IsOfType" "ImplementsInterface")
}
fn variable_methods_10() -> *const usize {
    methods!("ID3D10ShaderReflectionVariable"; VariableGetDesc10 GetType)
}
fn type_methods_10() -> *const usize {
    methods!("ID3D10ShaderReflectionType"; TypeGetDesc10 GetMemberTypeByIndex GetMemberTypeByName GetMemberTypeName)
}
unsafe extern "win64" fn VariableGetDesc10(this: *const Variable, out: *mut VariableDesc10) -> Hresult {
    let desc = (*this).desc.as_ref();
    let desc = desc.map(|d| VariableDesc10 { name: d.name, start: d.start, size: d.size, flags: d.flags, value: d.value });
    give(desc.as_ref(), out)
}
/// Like for Direct3D 11, but without a name.
unsafe extern "win64" fn TypeGetDesc10(this: *const Type, out: *mut [u32; 7]) -> Hresult {
    let desc = (*this).desc.as_ref();
    give(desc.map(|d| [d.class, d.kind, d.rows, d.columns, d.elements, d.members, d.offset]).as_ref(), out)
}
fn variable(buffer: &Buffer, name: *const c_char) -> Option<*const Variable> {
    let found = buffer.variables.iter().find(|v| v.desc.as_ref().is_some_and(|d| unsafe { is(d.name, name) }));
    found.map(|v| &**v as *const Variable)
}
unsafe extern "win64" fn BufferGetDesc(this: *const Buffer, out: *mut BufferDesc) -> Hresult {
    give((*this).desc.as_ref(), out)
}
unsafe extern "win64" fn GetVariableByIndex(this: *const Buffer, i: u32) -> *const Variable {
    let this = &*this;
    this.variables.get(i as usize).map_or(&nothing().1, |v| &**v)
}
unsafe extern "win64" fn BufferGetVariableByName(this: *const Buffer, name: *const c_char) -> *const Variable {
    variable(&*this, name).unwrap_or(&nothing().1)
}
unsafe extern "win64" fn VariableGetDesc(this: *const Variable, out: *mut VariableDesc) -> Hresult {
    give((*this).desc.as_ref(), out)
}
unsafe extern "win64" fn GetType(this: *const Variable) -> *const Type {
    (*this).kind
}
unsafe extern "win64" fn GetBuffer(this: *const Variable) -> *const Buffer {
    (*this).buffer
}
unsafe extern "win64" fn GetInterfaceSlot(_this: *const Variable, _i: u32) -> u32 {
    u32::MAX
}
unsafe extern "win64" fn TypeGetDesc(this: *const Type, out: *mut TypeDesc) -> Hresult {
    give((*this).desc.as_ref(), out)
}
unsafe extern "win64" fn GetMemberTypeByIndex(this: *const Type, i: u32) -> *const Type {
    let this = &*this;
    this.members.get(i as usize).map_or(&nothing().2, |(_, t)| *t)
}
unsafe extern "win64" fn GetMemberTypeByName(this: *const Type, name: *const c_char) -> *const Type {
    let this = &*this;
    this.members.iter().find(|(n, _)| is(*n, name)).map_or(&nothing().2, |(_, t)| *t)
}
unsafe extern "win64" fn GetMemberTypeName(this: *const Type, i: u32) -> *const c_char {
    let this = &*this;
    this.members.get(i as usize).map_or(std::ptr::null(), |(n, _)| *n)
}
unsafe extern "win64" fn IsEqual(this: *const Type, other: *const Type) -> Hresult {
    if this == other { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn NoType(_this: *const Type) -> *const Type {
    std::ptr::null()
}
unsafe extern "win64" fn NoTypeAt(_this: *const Type, _i: u32) -> *const Type {
    std::ptr::null()
}
unsafe extern "win64" fn NoCount(_this: *const Type) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tables for one buffer with a structure in it, and one texture.
    fn tables() -> Vec<u8> {
        const NAMES: usize = 256;
        let names = b"maker\0Globals\0light\0color\0float4\0Light\0Texture\0";
        let name = |n: &str| (NAMES + String::from_utf8_lossy(names).find(&format!("{n}\0")).unwrap()) as u32;
        let mut words = vec![0u32; NAMES / 4];
        let mut put = |at: usize, values: &[u32]| words[at / 4..at / 4 + values.len()].copy_from_slice(values);
        put(0, &[1, 60, 1, 84, 0xffff_0500, 0x100, name("maker")]);
        put(60, &[name("Globals"), 1, 116, 32, 0, 0]);
        put(84, &[name("Texture"), 2, 5, 4, u32::MAX, 3, 1, 12]);
        put(116, &[name("light"), 16, 16, 2, 156, 0, u32::MAX, 0, u32::MAX, 0]);
        put(156, &[5, 1 | 4 << 16, 1 << 16, 192, 0, 0, 0, 0, name("Light")]);
        put(192, &[name("color"), 204, 4]);
        put(204, &[1 | 3 << 16, 1 | 4 << 16, 0, 0, 0, 0, 0, 0, name("float4")]);
        words.iter().flat_map(|w| w.to_le_bytes()).chain(*names).collect()
    }
    #[test]
    fn describes_a_shader() {
        let mut outputs: Vec<u8> = [1u32, 8, 32, 0, 0, 3, 0, 0xf].iter().flat_map(|w| w.to_le_bytes()).collect();
        outputs.extend(b"SV_Target\0");
        let file = container(&[(b"RDEF", &tables()), (b"OSGN", &outputs)]);
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_str().unwrap();
        unsafe {
            let mut object = 0;
            assert_eq!(D3DReflect(file.as_ptr(), file.len(), &REFLECTION, &mut object), S_OK);
            let this = from_address::<Reflection>(object);
            let mut desc = std::mem::zeroed::<ShaderDesc>();
            assert_eq!(GetDesc(this, &mut desc), S_OK);
            assert_eq!((text(desc.creator), desc.buffers, desc.bindings, desc.inputs, desc.outputs), ("maker", 1, 1, 0, 1));
            let buffer = GetConstantBufferByName(this, c"Globals".as_ptr());
            assert_eq!(buffer, GetConstantBufferByIndex(this, 0));
            let mut of_buffer = std::mem::zeroed::<BufferDesc>();
            assert_eq!(BufferGetDesc(buffer, &mut of_buffer), S_OK);
            assert_eq!((of_buffer.size, of_buffer.variables), (32, 1));
            let light = GetVariableByName(this, c"light".as_ptr());
            let mut of_light = std::mem::zeroed::<VariableDesc>();
            assert_eq!(VariableGetDesc(light, &mut of_light), S_OK);
            assert_eq!((of_light.start, of_light.size, GetBuffer(light)), (16, 16, buffer));
            let color = GetMemberTypeByName(GetType(light), c"color".as_ptr());
            let mut of_color = std::mem::zeroed::<TypeDesc>();
            assert_eq!(TypeGetDesc(color, &mut of_color), S_OK);
            assert_eq!((of_color.class, of_color.kind, of_color.rows, of_color.columns, of_color.offset), (1, 3, 1, 4, 4));
            assert_eq!((text(of_color.name), text(GetMemberTypeName(GetType(light), 0))), ("float4", "color"));
            let mut texture = std::mem::zeroed::<Binding>();
            assert_eq!(GetResourceBindingDescByName(this, c"Texture".as_ptr(), &mut texture), S_OK);
            assert_eq!((texture.kind, texture.register, texture.count, texture.dimension), (2, 3, 1, 4));
            let mut target = std::mem::zeroed::<Parameter>();
            assert_eq!(GetOutputParameterDesc(this, 0, &mut target), S_OK);
            assert_eq!((text(target.name), target.system, target.mask), ("SV_Target", 64, 0xf));
            // Things that are not there
            let none = GetConstantBufferByName(this, c"Other".as_ptr());
            assert_eq!(BufferGetDesc(none, &mut of_buffer), E_FAIL);
            assert_eq!(TypeGetDesc(GetType(GetVariableByIndex(none, 0)), &mut of_color), E_FAIL);
            assert_eq!(release(this), 0);

            let mut blob = 0;
            assert_eq!(D3DGetInputSignatureBlob(file.as_ptr(), file.len(), &mut blob), E_FAIL);
            assert_eq!(D3DGetOutputSignatureBlob(file.as_ptr(), file.len(), &mut blob), S_OK);
            let blob = from_address::<Blob>(blob);
            assert_eq!(dxbc::part(&blob.0, b"OSGN"), Some(&outputs[..]));
            assert_eq!(release(blob), 0);
        }
        // Damaged files must not do harm.
        for len in (0..file.len()).step_by(3) {
            let mut cut = file[..len].to_vec();
            let _ = Reflection::new(&cut, false);
            cut.resize(file.len(), 0xff);
            let _ = Reflection::new(&cut, false);
        }
    }
    /// Describes the compiled shaders that GUNNLOD_SHADERS lists, separated by colons.
    #[test]
    fn describes_files() {
        for path in std::env::var("GUNNLOD_SHADERS").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            let file = std::fs::read(path).unwrap();
            let start = file.windows(4).position(|w| w == b"DXBC").unwrap();
            let r = Reflection::new(&file[start..], false).unwrap();
            let shader = dxbc::parse(&file[start..]).unwrap();
            let count = shader.code.iter().filter(|i| i.op < op::DCL_RESOURCE).count();
            let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            println!("--- {path}\n{} instructions, about {count}; {} temporaries", r.desc.instructions, r.desc.temporaries);
            r.bindings.iter().for_each(|b| println!("{} {} {} {}", text(b.name), b.kind, b.register, b.count));
            r.inputs.iter().for_each(|p| println!("in {} {} {} {}", text(p.name), p.index, p.register, p.mask));
            for b in &r.buffers {
                for v in &b.variables {
                    let v = v.desc.as_ref().unwrap();
                    println!("{} {} {} {}", text(b.desc.as_ref().unwrap().name), text(v.name), v.start, v.size);
                }
            }
        }
    }
}
