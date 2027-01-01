//! Types and variables of effects. Arrays and structures make objects for their parts when a program asks for them.
use super::*;
use crate::calls::ten::{ID3D10_BUFFER, ID3D10_DEVICE_CHILD};
use crate::context::{GEOMETRY, PIXEL, VERTEX};
use narrow::List;
use std::collections::HashMap;

// --- Types ---

/// D3D10_SHADER_VARIABLE_CLASS
pub mod class {
    pub const SCALAR: u32 = 0;
    pub const VECTOR: u32 = 1;
    pub const MATRIX_ROWS: u32 = 2;
    pub const MATRIX_COLUMNS: u32 = 3;
    pub const OBJECT: u32 = 4;
    pub const STRUCTURE: u32 = 5;
}
/// How the compiler numbers single values.
pub mod scalar {
    pub const FLOAT: u32 = 1;
    pub const INT: u32 = 2;
    pub const UINT: u32 = 3;
    pub const BOOL: u32 = 4;
}
pub struct Member {
    pub name: *const c_char,
    pub semantic: *const c_char,
    pub offset: u32,
    pub kind: *const Type,
}
#[repr(C)]
pub struct Type {
    pub methods: *const usize,
    pub name: *const c_char,
    pub class: u32,
    /// D3D10_SHADER_VARIABLE_TYPE
    pub kind: u32,
    pub scalar: u32,
    /// How the compiler numbers kinds of objects, or 0.
    pub object: u32,
    /// 0 if it is not an array.
    pub elements: u32,
    pub rows: u32,
    pub columns: u32,
    pub packed: u32,
    pub unpacked: u32,
    pub stride: u32,
    pub members: Vec<Member>,
    /// What an array consists of.
    pub element: *const Type,
}
narrow::same!(Type);
impl Type {
    pub const EMPTY: Type = Type {
        methods: std::ptr::null(), name: std::ptr::null(), class: 0, kind: 0, scalar: 0, object: 0, elements: 0, rows: 0,
        columns: 0, packed: 0, unpacked: 0, stride: 0, members: Vec::new(), element: std::ptr::null(),
    };
    pub fn finished(self) -> Box<Type> {
        Box::new(Type { methods: type_methods(), ..self })
    }
    fn face(&self) -> Face {
        match (self.class, self.object) {
            (class::SCALAR, _) => Face::Scalar,
            (class::VECTOR, _) => Face::Vector,
            (class::MATRIX_ROWS | class::MATRIX_COLUMNS, _) => Face::Matrix,
            (class::OBJECT, 1) => Face::Text,
            (class::OBJECT, 2) => Face::Blend,
            (class::OBJECT, 3) => Face::Depth,
            (class::OBJECT, 4) => Face::Raster,
            (class::OBJECT, 5..=8) => Face::Shader,
            (class::OBJECT, 9..=17 | 22 | 23) => Face::Resource,
            (class::OBJECT, 19) => Face::Target,
            (class::OBJECT, 20) => Face::DepthTarget,
            (class::OBJECT, 21) => Face::Sampler,
            _ => Face::Plain,
        }
    }
}
type T = *const Type;
fn type_methods() -> *const usize {
    crate::methods!("ID3D10EffectType"; IsTypeValid GetTypeDesc GetMemberTypeByIndex GetMemberTypeByName GetMemberTypeBySemantic
        GetMemberName GetMemberSemantic)
}
fn no_type() -> *const Type {
    struct Shared(Box<Type>);
    unsafe impl Send for Shared {}
    unsafe impl Sync for Shared {}
    static NONE: OnceLock<Shared> = OnceLock::new();
    &*NONE.get_or_init(|| Shared(Type::EMPTY.finished())).0
}
/// Types without a name are those that are not there.
unsafe extern "win64" fn IsTypeValid(this: T) -> i32 {
    !(*this).name.is_null() as i32
}
/// D3D10_EFFECT_TYPE_DESC
#[repr(C)]
struct TypeDesc {
    name: *const c_char,
    class: u32,
    kind: u32,
    elements: u32,
    members: u32,
    rows: u32,
    columns: u32,
    packed: u32,
    unpacked: u32,
    stride: u32,
}
narrow::shape!(TypeDesc { name: *const c_char, class: u32, kind: u32, elements: u32, members: u32, rows: u32, columns: u32,
    packed: u32, unpacked: u32, stride: u32 });
unsafe extern "win64" fn GetTypeDesc(this: T, out: *mut TypeDesc) -> Hresult {
    let t = &*this;
    if t.name.is_null() {
        return E_FAIL;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write(TypeDesc {
        name: t.name, class: t.class, kind: t.kind, elements: t.elements, members: t.members.len() as u32, rows: t.rows,
        columns: t.columns, packed: t.packed, unpacked: t.unpacked, stride: t.stride,
    });
    S_OK
}
unsafe extern "win64" fn GetMemberTypeByIndex(this: T, i: u32) -> T {
    let this = &*this;
    this.members.get(i as usize).map_or(no_type(), |m| m.kind)
}
unsafe extern "win64" fn GetMemberTypeByName(this: T, name: *const c_char) -> T {
    let this = &*this;
    this.members.iter().find(|m| is(m.name, name)).map_or(no_type(), |m| m.kind)
}
unsafe extern "win64" fn GetMemberTypeBySemantic(this: T, semantic: *const c_char) -> T {
    let this = &*this;
    this.members.iter().find(|m| is_same_semantic(m.semantic, semantic)).map_or(no_type(), |m| m.kind)
}
unsafe extern "win64" fn GetMemberName(this: T, i: u32) -> *const c_char {
    let this = &*this;
    this.members.get(i as usize).map_or(std::ptr::null(), |m| m.name)
}
unsafe extern "win64" fn GetMemberSemantic(this: T, i: u32) -> *const c_char {
    let this = &*this;
    this.members.get(i as usize).map_or(std::ptr::null(), |m| m.semantic)
}
/// Semantics do not tell capitals from small letters.
pub unsafe fn is_same_semantic(a: *const c_char, b: *const c_char) -> bool {
    !a.is_null() && !b.is_null() && CStr::from_ptr(a).to_bytes().eq_ignore_ascii_case(CStr::from_ptr(b).to_bytes())
}

// --- Variables ---

/// The interfaces that a variable can have.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Plain, Scalar, Vector, Matrix, Text, Resource, Target, DepthTarget, Constants, Shader, Blend, Depth, Raster, Sampler,
}
pub(super) enum Store {
    Nothing,
    /// The values, and where they begin.
    Numbers(Arc<Numbers>, usize),
    /// The same for objects, counted in slots.
    Objects(Slots, usize),
    Constants(Box<Constants>),
}
#[repr(C)]
pub struct Variable {
    methods: *const usize,
    pub name: *const c_char,
    pub semantic: *const c_char,
    pub kind: *const Type,
    pub flags: u32,
    pub offset: u32,
    pub register: u32,
    /// The constant buffer that it lies in, or null.
    pub buffer: *const Variable,
    pub(super) store: Store,
    pub annotations: Vec<Box<Variable>>,
    /// Elements and members that the program has asked for.
    parts: Mutex<HashMap<(bool, u32), Box<Variable>>>,
}
narrow::same!(Variable);
type V = *const Variable;

impl Variable {
    pub(super) fn new(name: *const c_char, semantic: *const c_char, kind: *const Type, store: Store) -> Box<Variable> {
        let face = match &store {
            Store::Constants(_) => Face::Constants,
            _ => unsafe { &*kind }.face(),
        };
        Box::new(Variable {
            methods: methods_of(face), name, semantic, kind, flags: 0, offset: 0, register: 0, buffer: std::ptr::null(), store,
            annotations: Vec::new(), parts: Mutex::default(),
        })
    }
    pub(super) fn kind(&self) -> &Type {
        unsafe { &*self.kind }
    }
    /// A part of it, which lives as long as the variable.
    fn part(&self, is_member: bool, i: u32) -> Option<V> {
        let kind = self.kind();
        let (name, semantic, part, bytes, slots) = if is_member {
            let m = kind.members.get(i as usize)?;
            (m.name, m.semantic, m.kind, m.offset, 0)
        } else {
            (i < kind.elements).then_some((self.name, self.semantic, kind.element, i * kind.stride, i as usize))?
        };
        let mut parts = self.parts.lock().unwrap();
        let made = parts.entry((is_member, i)).or_insert_with(|| {
            let store = match &self.store {
                Store::Numbers(numbers, at) => Store::Numbers(numbers.clone(), at + bytes as usize),
                Store::Objects(all, first) => Store::Objects(all.clone(), first + slots),
                _ => Store::Nothing,
            };
            let mut made = Variable::new(name, semantic, part, store);
            (made.flags, made.offset, made.register, made.buffer) = (self.flags, self.offset + bytes, self.register, self.buffer);
            made
        });
        Some(&**made)
    }
    pub(super) fn slots(&self) -> Option<(&Slots, usize)> {
        match &self.store {
            Store::Objects(slots, first) => Some((slots, *first)),
            _ => None,
        }
    }
    /// One of the objects, if the variable has so many.
    pub(super) fn slot(&self, i: usize) -> Option<Slot> {
        let (slots, first) = self.slots()?;
        if i >= self.kind().elements.max(1) as usize {
            return None;
        }
        slots.get(first + i).map(|s| s.lock().unwrap().clone())
    }
    pub(super) fn constants(&self) -> Option<&Constants> {
        match &self.store {
            Store::Constants(c) => Some(c),
            _ => None,
        }
    }
    /// The bytes as they lie in the buffer.
    pub(super) fn bytes(&self, start: usize, len: usize) -> Vec<u8> {
        let Store::Numbers(numbers, at) = &self.store else { return Vec::new() };
        let bytes = numbers.bytes.lock().unwrap();
        let end = (at + self.kind().unpacked as usize).min(bytes.len());
        let start = (at + start).min(end);
        bytes[start..(start + len).min(end)].to_vec()
    }
    /// The first numbers, as the wanted kind.
    pub(super) fn values(&self, wanted: u32) -> Vec<u32> {
        let kind = self.kind();
        let bytes = self.bytes(0, kind.columns.max(1) as usize * 4);
        bytes.chunks_exact(4).map(|b| converted(u32::from_le_bytes(b.try_into().unwrap()), kind.scalar, wanted)).collect()
    }
}
pub fn converted(bits: u32, from: u32, to: u32) -> u32 {
    use scalar::*;
    match (from, to) {
        (FLOAT, INT) => f32::from_bits(bits) as i32 as u32,
        (FLOAT, UINT) => f32::from_bits(bits) as u32,
        (FLOAT, BOOL) => (f32::from_bits(bits) != 0.0) as u32,
        (INT, FLOAT) => (bits as i32 as f32).to_bits(),
        (UINT, FLOAT) => (bits as f32).to_bits(),
        (BOOL, FLOAT) => ((bits != 0) as u32 as f32).to_bits(),
        (_, BOOL) | (BOOL, _) => (bits != 0) as u32,
        _ => bits,
    }
}

/// What programs get for variables that are not there, or are not of the kind they want. Its methods fail.
struct Nothing(HashMap<Face, Box<Variable>>);
unsafe impl Send for Nothing {}
unsafe impl Sync for Nothing {}
fn nothing_of(face: Face) -> V {
    static ALL: OnceLock<Nothing> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        use Face::*;
        let faces = [
            Plain, Scalar, Vector, Matrix, Text, Resource, Target, DepthTarget, Constants, Shader, Blend, Depth, Raster, Sampler,
        ];
        Nothing(faces.into_iter().map(|face| {
            let mut v = Variable::new(std::ptr::null(), std::ptr::null(), no_type(), Store::Nothing);
            v.methods = methods_of(face);
            (face, v)
        }).collect())
    });
    &*all.0[&face]
}
pub fn nothing() -> V {
    nothing_of(Face::Plain)
}
pub fn no_constants() -> V {
    nothing_of(Face::Constants)
}
pub fn no_shader() -> V {
    nothing_of(Face::Shader)
}

/// One element of an array, or the variable itself if it is none.
pub unsafe fn element(v: V, i: u32) -> V {
    if (*v).kind().elements == 0 { v } else { (*v).part(false, i).unwrap_or(nothing()) }
}

macro_rules! variable {
    ($name:literal; $($more:tt)*) => {
        crate::methods!($name; IsValid GetType GetVariableDesc GetAnnotationByIndex GetAnnotationByName GetMemberByIndex
            GetMemberByName GetMemberBySemantic GetElement GetParentConstantBuffer (As::<SCALAR>) (As::<VECTOR>) (As::<MATRIX>)
            (As::<TEXT>) (As::<RESOURCE>) (As::<TARGET>) (As::<DEPTH_TARGET>) (As::<CONSTANTS>) (As::<SHADER>) (As::<BLEND>)
            (As::<DEPTH>) (As::<RASTER>) (As::<SAMPLER>) SetRawValue GetRawValue $($more)*)
    };
}
// The same as the faces, as numbers for generic functions.
const SCALAR: u8 = Face::Scalar as u8;
const VECTOR: u8 = Face::Vector as u8;
const MATRIX: u8 = Face::Matrix as u8;
const TEXT: u8 = Face::Text as u8;
const RESOURCE: u8 = Face::Resource as u8;
const TARGET: u8 = Face::Target as u8;
const DEPTH_TARGET: u8 = Face::DepthTarget as u8;
const CONSTANTS: u8 = Face::Constants as u8;
const SHADER: u8 = Face::Shader as u8;
const BLEND: u8 = Face::Blend as u8;
const DEPTH: u8 = Face::Depth as u8;
const RASTER: u8 = Face::Raster as u8;
const SAMPLER: u8 = Face::Sampler as u8;
const FLOAT: u32 = scalar::FLOAT;
const INT: u32 = scalar::INT;
const BOOL: u32 = scalar::BOOL;

fn methods_of(face: Face) -> *const usize {
    match face {
        Face::Plain => variable!("ID3D10EffectVariable";),
        Face::Scalar => variable!("ID3D10EffectScalarVariable";
            SetFloat (GetOne::<FLOAT>) (SetMany::<FLOAT>) (GetMany::<FLOAT>) (SetOne::<INT>) (GetOne::<INT>) (SetMany::<INT>)
            (GetMany::<INT>) (SetOne::<BOOL>) (GetOne::<BOOL>) (SetMany::<BOOL>) (GetMany::<BOOL>)),
        Face::Vector => variable!("ID3D10EffectVectorVariable";
            (SetVector::<BOOL>) (SetVector::<INT>) (SetVector::<FLOAT>) (GetOne::<BOOL>) (GetOne::<INT>) (GetOne::<FLOAT>)
            (SetMany::<BOOL>) (SetMany::<INT>) (SetMany::<FLOAT>) (GetMany::<BOOL>) (GetMany::<INT>) (GetMany::<FLOAT>)),
        Face::Matrix => variable!("ID3D10EffectMatrixVariable";
            (SetMatrix::<false>) (GetMatrix::<false>) (SetMatrices::<false>) (GetMatrices::<false>) (SetMatrix::<true>)
            (GetMatrix::<true>) (SetMatrices::<true>) (GetMatrices::<true>)),
        Face::Text => variable!("ID3D10EffectStringVariable"; GetString GetStringArray),
        Face::Resource => variable!("ID3D10EffectShaderResourceVariable"; SetView GetView SetViews GetViews),
        Face::Target => variable!("ID3D10EffectRenderTargetViewVariable"; SetView GetView SetViews GetViews),
        Face::DepthTarget => variable!("ID3D10EffectDepthStencilViewVariable"; SetView GetView SetViews GetViews),
        Face::Constants => variable!("ID3D10EffectConstantBuffer"; SetConstantBuffer GetConstantBuffer SetTextureBuffer
            GetTextureBuffer),
        Face::Shader => variable!("ID3D10EffectShaderVariable"; GetShaderDesc (GetShader::<VERTEX>) (GetShader::<GEOMETRY>)
            (GetShader::<PIXEL>) (GetSignatureElement::<0>) (GetSignatureElement::<1>)),
        Face::Blend => variable!("ID3D10EffectBlendVariable"; GetBlendState GetBlendStore),
        Face::Depth => variable!("ID3D10EffectDepthStencilVariable"; GetDepthState GetDepthStore),
        Face::Raster => variable!("ID3D10EffectRasterizerVariable"; GetRasterState GetRasterStore),
        Face::Sampler => variable!("ID3D10EffectSamplerVariable"; GetSampler GetSamplerStore),
    }
}

unsafe extern "win64" fn IsValid(this: V) -> i32 {
    IsTypeValid((*this).kind)
}
unsafe extern "win64" fn GetType(this: V) -> T {
    (*this).kind
}
/// D3D10_EFFECT_VARIABLE_DESC
#[repr(C)]
struct VariableDesc {
    name: *const c_char,
    semantic: *const c_char,
    flags: u32,
    annotations: u32,
    offset: u32,
    register: u32,
}
narrow::shape!(VariableDesc { name: *const c_char, semantic: *const c_char, flags: u32, annotations: u32, offset: u32,
    register: u32 });
unsafe extern "win64" fn GetVariableDesc(this: V, out: *mut VariableDesc) -> Hresult {
    if IsValid(this) == 0 {
        return E_FAIL;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    const HAS_REGISTER: u32 = 4;
    let v = &*this;
    out.write(VariableDesc {
        name: v.name, semantic: v.semantic, flags: v.flags, annotations: v.annotations.len() as u32, offset: v.offset,
        register: if v.flags & HAS_REGISTER != 0 { v.register } else { 0 },
    });
    S_OK
}
pub unsafe fn annotation(all: &[Box<Variable>], i: u32) -> V {
    all.get(i as usize).map_or(nothing(), |a| &**a)
}
pub unsafe fn annotation_by_name(all: &[Box<Variable>], name: *const c_char) -> V {
    all.iter().find(|a| is(a.name, name)).map_or(nothing(), |a| &**a)
}
unsafe extern "win64" fn GetAnnotationByIndex(this: V, i: u32) -> V {
    annotation(&(*this).annotations, i)
}
unsafe extern "win64" fn GetAnnotationByName(this: V, name: *const c_char) -> V {
    annotation_by_name(&(*this).annotations, name)
}
unsafe extern "win64" fn GetMemberByIndex(this: V, i: u32) -> V {
    let this = &*this;
    match this.constants() {
        Some(c) => c.members.get(i as usize).copied(),
        None => this.part(true, i),
    }.unwrap_or(nothing())
}
unsafe fn member(this: V, is_wanted: impl Fn(*const c_char, *const c_char) -> bool) -> V {
    let v = &*this;
    let found = match v.constants() {
        Some(c) => c.members.iter().position(|m| is_wanted((**m).name, (**m).semantic)),
        None => v.kind().members.iter().position(|m| is_wanted(m.name, m.semantic)),
    };
    found.map_or(nothing(), |i| GetMemberByIndex(this, i as u32))
}
unsafe extern "win64" fn GetMemberByName(this: V, name: *const c_char) -> V {
    member(this, |own, _| is(own, name))
}
unsafe extern "win64" fn GetMemberBySemantic(this: V, semantic: *const c_char) -> V {
    member(this, |_, own| is_same_semantic(own, semantic))
}
unsafe extern "win64" fn GetElement(this: V, i: u32) -> V {
    (*this).part(false, i).unwrap_or(nothing())
}
unsafe extern "win64" fn GetParentConstantBuffer(this: V) -> V {
    if (*this).buffer.is_null() { no_constants() } else { (*this).buffer }
}
/// The same object, if it has the methods of the wanted interface.
unsafe extern "win64" fn As<const FACE: u8>(this: V) -> V {
    use Face::*;
    let faces = [Scalar, Vector, Matrix, Text, Resource, Target, DepthTarget, Constants, Shader, Blend, Depth, Raster, Sampler];
    let wanted = faces.into_iter().find(|f| *f as u8 == FACE).unwrap_or(Plain);
    if (*this).methods == methods_of(wanted) { this } else { nothing_of(wanted) }
}

// --- Values ---

unsafe extern "win64" fn SetRawValue(this: V, data: *const u8, offset: u32, count: u32) -> Hresult {
    let v = &*this;
    let (numbers, at, size) = match &v.store {
        Store::Numbers(numbers, at) => (numbers, *at, v.kind().unpacked as usize),
        Store::Constants(c) => (&c.numbers, 0, c.numbers.bytes.lock().unwrap().len()),
        _ => return E_FAIL,
    };
    if data.is_null() {
        return E_INVALIDARG;
    }
    let (offset, count) = (offset as usize, count as usize);
    let mut bytes = numbers.bytes.lock().unwrap();
    if offset + count > size || at + offset + count > bytes.len() {
        return E_INVALIDARG;
    }
    std::ptr::copy_nonoverlapping(data, bytes[at + offset..].as_mut_ptr(), count);
    numbers.is_new.store(true, SeqCst);
    S_OK
}
unsafe extern "win64" fn GetRawValue(this: V, out: *mut u8, offset: u32, count: u32) -> Hresult {
    let v = &*this;
    let (offset, count) = (offset as usize, count as usize);
    let bytes = match &v.store {
        Store::Numbers(..) => v.bytes(offset, count),
        Store::Constants(c) => c.numbers.bytes.lock().unwrap().get(offset..offset + count).unwrap_or(&[]).to_vec(),
        _ => return E_FAIL,
    };
    if out.is_null() || bytes.len() != count {
        return E_INVALIDARG;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, count);
    S_OK
}
/// Calls a function for each number of some elements: with its place among those of the program, and its bytes.
unsafe fn each(this: V, first: u32, count: u32, mut f: impl FnMut(usize, &mut [u8; 4], u32)) -> Hresult {
    let v = &*this;
    let Store::Numbers(numbers, at) = &v.store else { return E_FAIL };
    let kind = v.kind();
    let (columns, all) = (kind.columns.max(1) as usize, kind.elements.max(1));
    let mut bytes = numbers.bytes.lock().unwrap();
    for i in 0..count.min(all.saturating_sub(first)) {
        for c in 0..columns {
            let at = at + ((first + i) * kind.stride) as usize + c * 4;
            let Some(own) = bytes.get_mut(at..at + 4) else { return E_FAIL };
            f(i as usize * columns + c, own.try_into().unwrap(), kind.scalar);
        }
    }
    numbers.is_new.store(true, SeqCst);
    S_OK
}
unsafe extern "win64" fn SetMany<const KIND: u32>(this: V, values: *const u32, first: u32, count: u32) -> Hresult {
    if values.is_null() {
        return E_INVALIDARG;
    }
    each(this, first, count, |i, own, kind| *own = converted(values.add(i).read_unaligned(), KIND, kind).to_le_bytes())
}
unsafe extern "win64" fn GetMany<const KIND: u32>(this: V, out: *mut u32, first: u32, count: u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    each(this, first, count, |i, own, kind| out.add(i).write_unaligned(converted(u32::from_le_bytes(*own), kind, KIND)))
}
unsafe extern "win64" fn SetFloat(this: V, value: f32) -> Hresult {
    SetMany::<FLOAT>(this, &value.to_bits(), 0, 1)
}
unsafe extern "win64" fn SetOne<const KIND: u32>(this: V, value: u32) -> Hresult {
    SetMany::<KIND>(this, &value, 0, 1)
}
unsafe extern "win64" fn GetOne<const KIND: u32>(this: V, out: *mut u32) -> Hresult {
    GetMany::<KIND>(this, out, 0, 1)
}
unsafe extern "win64" fn SetVector<const KIND: u32>(this: V, values: *const u32) -> Hresult {
    SetMany::<KIND>(this, values, 0, 1)
}
/// Matrices of programs always have 4 x 4 numbers, row after row. Those of shaders may be smaller, and may have their
/// columns one after the other. `TURNED` swaps rows and columns of the program.
unsafe fn each_of_matrix(
    this: V, first: u32, count: u32, is_turned: bool, mut f: impl FnMut(usize, &mut [u8; 4], u32),
) -> Hresult {
    let v = &*this;
    let Store::Numbers(numbers, at) = &v.store else { return E_FAIL };
    let kind = v.kind();
    let all = kind.elements.max(1);
    let mut bytes = numbers.bytes.lock().unwrap();
    for i in 0..count.min(all.saturating_sub(first)) {
        for row in 0..kind.rows as usize {
            for column in 0..kind.columns as usize {
                let (register, part) = if kind.class == class::MATRIX_COLUMNS { (column, row) } else { (row, column) };
                let at = at + ((first + i) * kind.stride) as usize + register * 16 + part * 4;
                let Some(own) = bytes.get_mut(at..at + 4) else { return E_FAIL };
                let place = if is_turned { column * 4 + row } else { row * 4 + column };
                f(i as usize * 16 + place, own.try_into().unwrap(), kind.scalar);
            }
        }
    }
    numbers.is_new.store(true, SeqCst);
    S_OK
}
unsafe extern "win64" fn SetMatrices<const TURNED: bool>(this: V, values: *const u32, first: u32, count: u32) -> Hresult {
    if values.is_null() {
        return E_INVALIDARG;
    }
    each_of_matrix(this, first, count, TURNED, |i, own, kind| {
        *own = converted(values.add(i).read_unaligned(), FLOAT, kind).to_le_bytes();
    })
}
unsafe extern "win64" fn GetMatrices<const TURNED: bool>(this: V, out: *mut u32, first: u32, count: u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    each_of_matrix(this, first, count, TURNED, |i, own, kind| {
        out.add(i).write_unaligned(converted(u32::from_le_bytes(*own), kind, FLOAT));
    })
}
unsafe extern "win64" fn SetMatrix<const TURNED: bool>(this: V, values: *const u32) -> Hresult {
    SetMatrices::<TURNED>(this, values, 0, 1)
}
unsafe extern "win64" fn GetMatrix<const TURNED: bool>(this: V, out: *mut u32) -> Hresult {
    GetMatrices::<TURNED>(this, out, 0, 1)
}

// --- Objects ---

unsafe extern "win64" fn GetString(this: V, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    GetStringArray(this, List::from(out), 0, 1)
}
unsafe extern "win64" fn GetStringArray(this: V, out: List<usize>, first: u32, count: u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let Some(Slot::Text(text)) = (*this).slot(first as usize + i) else { return E_FAIL };
        out.set(i, text as usize);
    }
    S_OK
}
/// Changes one of the objects. The old one is let go without the lock.
unsafe fn set_slot(this: V, i: usize, new: Slot) -> Hresult {
    let v = &*this;
    let Some((slots, first)) = v.slots() else { return E_FAIL };
    if i >= v.kind().elements.max(1) as usize {
        return E_INVALIDARG;
    }
    let old = std::mem::replace(&mut *slots[first + i].lock().unwrap(), new);
    drop(old);
    S_OK
}
unsafe extern "win64" fn SetView(this: V, view: This<View>) -> Hresult {
    set_slot(this, 0, view.get().map_or(Slot::Empty, Slot::View))
}
unsafe extern "win64" fn SetViews(this: V, views: List<This<View>>, first: u32, count: u32) -> Hresult {
    for (i, view) in list(views, count).into_iter().enumerate() {
        let result = set_slot(this, first as usize + i, view.map_or(Slot::Empty, Slot::View));
        if result != S_OK {
            return result;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetView(this: V, out: *mut usize) -> Hresult {
    let Some(slot) = (*this).slot(0) else { return E_FAIL };
    give_child(if let Slot::View(view) = &slot { Some(view) } else { None }, out)
}
unsafe extern "win64" fn GetViews(this: V, out: List<usize>, first: u32, count: u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let Some(slot) = (*this).slot(first as usize + i) else { return E_INVALIDARG };
        let mut address = 0;
        give_child(if let Slot::View(view) = &slot { Some(view) } else { None }, &mut address);
        out.set(i, address);
    }
    S_OK
}
/// Gives an interface of Direct3D 10, or null.
unsafe fn give_child<C: Class>(object: Option<&Ref<C>>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    if let Some(object) = object {
        object.give_as(&ID3D10_DEVICE_CHILD, out);
    }
    S_OK
}
unsafe extern "win64" fn SetConstantBuffer(this: V, buffer: This<Resource>) -> Hresult {
    let Some(c) = (*this).constants().filter(|c| !c.is_texture) else { return E_FAIL };
    let old = std::mem::replace(&mut c.other.lock().unwrap().0, buffer.get());
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetConstantBuffer(this: V, out: *mut usize) -> Hresult {
    let Some(c) = (*this).constants().filter(|c| !c.is_texture) else { return E_FAIL };
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    let other = c.other.lock().unwrap().0.clone();
    if let Some(buffer) = other.as_ref().or(c.resource.as_ref()) {
        buffer.give_as(&ID3D10_BUFFER, out);
    }
    S_OK
}
unsafe extern "win64" fn SetTextureBuffer(this: V, view: This<View>) -> Hresult {
    let Some(c) = (*this).constants().filter(|c| c.is_texture) else { return E_FAIL };
    let old = std::mem::replace(&mut c.other.lock().unwrap().1, view.get());
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetTextureBuffer(this: V, out: *mut usize) -> Hresult {
    let Some(c) = (*this).constants().filter(|c| c.is_texture) else { return E_FAIL };
    let other = c.other.lock().unwrap().1.clone();
    give_child(other.as_ref().or(c.view.as_ref()), out)
}

/// D3D10_EFFECT_SHADER_DESC
#[repr(C)]
struct ShaderDesc {
    signature: *const u8,
    is_inline: i32,
    code: *const u8,
    len: u32,
    streams: *const c_char,
    inputs: u32,
    outputs: u32,
}
narrow::shape!(ShaderDesc { signature: *const u8, is_inline: i32, code: *const u8, len: u32, streams: *const c_char,
    inputs: u32, outputs: u32 });
unsafe fn shader(this: V, i: u32) -> Result<Option<Arc<EffectShader>>, Hresult> {
    match (*this).slot(i as usize) {
        Some(Slot::Shader(shader)) => Ok(Some(shader)),
        Some(_) => Ok(None),
        None => Err(E_FAIL),
    }
}
unsafe extern "win64" fn GetShaderDesc(this: V, i: u32, out: *mut ShaderDesc) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let shader = match shader(this, i) {
        Ok(shader) => shader,
        Err(e) => return e,
    };
    out.write(match shader {
        Some(s) => ShaderDesc {
            signature: s.inputs.as_ptr(), is_inline: s.is_inline as i32, code: s.code.0, len: s.code.1 as u32, streams: s.streams,
            inputs: s.signatures[0].len() as u32, outputs: s.signatures[1].len() as u32,
        },
        None => std::mem::zeroed(),
    });
    S_OK
}
unsafe extern "win64" fn GetShader<const STAGE: usize>(this: V, i: u32, out: *mut usize) -> Hresult {
    match shader(this, i) {
        Ok(Some(s)) if s.stage != STAGE => E_FAIL,
        Ok(s) => give_child(s.as_ref().and_then(|s| s.object.as_ref()), out),
        Err(e) => e,
    }
}
unsafe extern "win64" fn GetSignatureElement<const LIST: usize>(this: V, i: u32, element: u32, out: *mut Parameter10) -> Hresult {
    let Ok(Some(shader)) = shader(this, i) else { return E_FAIL };
    match shader.signatures[LIST].get(element as usize) {
        Some(p) if !out.is_null() => {
            out.write(p.clone());
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

// States: the object, and its description.
unsafe extern "win64" fn GetBlendState(this: V, i: u32, out: *mut usize) -> Hresult {
    if let Some(Slot::Blend(object, _)) = (*this).slot(i as usize) { give_child(Some(&object), out) } else { E_FAIL }
}
unsafe extern "win64" fn GetDepthState(this: V, i: u32, out: *mut usize) -> Hresult {
    if let Some(Slot::Depth(object, _)) = (*this).slot(i as usize) { give_child(Some(&object), out) } else { E_FAIL }
}
unsafe extern "win64" fn GetRasterState(this: V, i: u32, out: *mut usize) -> Hresult {
    if let Some(Slot::Raster(object, _)) = (*this).slot(i as usize) { give_child(Some(&object), out) } else { E_FAIL }
}
unsafe extern "win64" fn GetSampler(this: V, i: u32, out: *mut usize) -> Hresult {
    if let Some(Slot::Sampler(object, _)) = (*this).slot(i as usize) { give_child(Some(&object), out) } else { E_FAIL }
}
unsafe fn give_desc<D>(desc: D, out: *mut D) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write(desc);
    S_OK
}
unsafe extern "win64" fn GetBlendStore(this: V, i: u32, out: *mut BlendDesc10) -> Hresult {
    if let Some(Slot::Blend(_, desc)) = (*this).slot(i as usize) { give_desc(desc, out) } else { E_FAIL }
}
unsafe extern "win64" fn GetDepthStore(this: V, i: u32, out: *mut DepthDesc) -> Hresult {
    if let Some(Slot::Depth(_, desc)) = (*this).slot(i as usize) { give_desc(desc, out) } else { E_FAIL }
}
unsafe extern "win64" fn GetSamplerStore(this: V, i: u32, out: *mut SamplerDesc) -> Hresult {
    if let Some(Slot::Sampler(_, desc)) = (*this).slot(i as usize) { give_desc(desc, out) } else { E_FAIL }
}
/// The last number of our description is of Direct3D 11, and programs have no room for it.
unsafe extern "win64" fn GetRasterStore(this: V, i: u32, out: *mut [u32; 10]) -> Hresult {
    let Some(Slot::Raster(_, desc)) = (*this).slot(i as usize) else { return E_FAIL };
    give_desc((&desc as *const RasterDesc as *const [u32; 10]).read(), out)
}
