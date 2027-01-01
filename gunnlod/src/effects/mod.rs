//! Effects of Direct3D 10: files with shaders, states and variables, and techniques that say what belongs together.
//!
//! - `file` reads what the compiler has written. Ours is in `hlsl/effect.rs`.
//! - `expression` calculates, for passes whose settings depend on variables.
//! - `variables` has the methods of variables and types, and `passes` those of techniques and passes.
//!
//! Only the effect and the pool have reference counts. All other objects live as long as their effect, and programs
//! get their addresses. The first field of each one is the table of methods.
#![allow(non_snake_case)]
mod expression;
mod file;
mod passes;
mod variables;

use crate::calls::ten::{BlendDesc10, ID3D10_DEVICE};
use crate::com::*;
use crate::device::Device;
use crate::once;
use crate::reflect::{Parameter10, Reflection};
use crate::resource::{Resource, View};
use crate::state::{Blend, Depth, DepthDesc, Raster, RasterDesc, Sampler, SamplerDesc, Shader};
use passes::Technique;
use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
pub(crate) use variables::{Type, Variable};

const EFFECT: Guid = guid(0x51b0ca8b, 0xec0b, 0x4519, 0x870d_8ee1cb5017c7);
const EFFECT_POOL: Guid = guid(0x9537ab04, 0x3250, 0x412e, 0x8213_fcd2f8677933);

/// The values of a constant buffer.
pub struct Numbers {
    bytes: Mutex<Vec<u8>>,
    /// The graphics card does not have them yet.
    is_new: AtomicBool,
}
impl Numbers {
    fn new(bytes: Vec<u8>) -> Arc<Numbers> {
        Arc::new(Numbers { bytes: Mutex::new(bytes), is_new: AtomicBool::new(true) })
    }
}
/// What a variable that is not made of numbers stands for. Arrays have several.
#[derive(Clone)]
enum Slot {
    Empty,
    Text(*const c_char),
    View(Ref<View>),
    Shader(Arc<EffectShader>),
    Blend(Ref<Blend>, BlendDesc10),
    Depth(Ref<Depth>, DepthDesc),
    Raster(Ref<Raster>, RasterDesc),
    Sampler(Ref<Sampler>, SamplerDesc),
}
type Slots = Arc<[Mutex<Slot>]>;
/// The buffer behind a `cbuffer` or a `tbuffer`.
struct Constants {
    numbers: Arc<Numbers>,
    resource: Option<Ref<Resource>>,
    /// For a `tbuffer`, which shaders read like a texture.
    view: Option<Ref<View>>,
    is_texture: bool,
    /// What the program has set instead.
    other: Mutex<(Option<Ref<Resource>>, Option<Ref<View>>)>,
    members: Vec<*const Variable>,
}
impl Constants {
    /// Gives new values to the graphics card, and returns the buffer.
    fn current(&self, device: &Ref<Device>) -> (Option<Ref<Resource>>, Option<Ref<View>>) {
        let other = self.other.lock().unwrap().clone();
        if other.0.is_some() || other.1.is_some() {
            return other;
        }
        if let (Some(resource), true) = (&self.resource, self.numbers.is_new.swap(false, SeqCst)) {
            let bytes = self.numbers.bytes.lock().unwrap();
            unsafe { device.context().update(resource, 0, None, bytes.as_ptr(), 0, 0) };
        }
        (self.resource.clone(), self.view.clone())
    }
}
pub struct EffectShader {
    /// Of the context.
    stage: usize,
    object: Option<Ref<Shader>>,
    /// The place in the file, which the effect keeps.
    code: (*const u8, usize),
    /// A container with only the inputs, for `CreateInputLayout`.
    inputs: Vec<u8>,
    /// The outputs that go to buffers, as the program has written them.
    streams: *const c_char,
    is_inline: bool,
    signatures: [Vec<Parameter10>; 2],
    about: Option<Reflection>,
    links: OnceLock<Vec<Link>>,
}
/// What a shader needs, and where it comes from.
struct Link {
    register: usize,
    from: Source,
}
enum Source {
    Constants(*const Variable),
    View(Slots, usize),
    Sampler(Slots, usize),
}

/// Everything in one file. Objects point to each other, so it never moves.
struct Core {
    device: Ref<Device>,
    /// What lies behind the tables: names, types, shaders and first values.
    _data: Box<[u8]>,
    buffers: Vec<*const Variable>,
    variables: Vec<*const Variable>,
    techniques: Vec<Box<Technique>>,
    /// How many buffers and variables belong to the pool. They are the last ones.
    shared: [usize; 2],
    own: Vec<Box<Variable>>,
    types: Vec<Box<Type>>,
    shaders: Vec<Arc<EffectShader>>,
    /// Elements of samplers that name a texture, for functions such as `tex2D`, with the name and the element of it.
    textures: Vec<(*const Variable, usize, *const c_char, u32)>,
    pool: Option<Ref<Effect>>,
}
impl Core {
    /// The texture that belongs to an element of a sampler.
    fn texture_of(&self, sampler: *const Variable, i: usize) -> Option<(*const Variable, u32)> {
        match self.textures.iter().find(|(v, n, ..)| (*v, *n) == (sampler, i)) {
            Some((.., name, element)) => Some((self.find(unsafe { CStr::from_ptr(*name) })?, *element)),
            None => self.pool.as_ref()?.core.texture_of(sampler, i),
        }
    }
    fn find(&self, name: &CStr) -> Option<*const Variable> {
        self.variables.iter().copied().find(|v| unsafe { is((**v).name, name.as_ptr()) })
    }
    fn find_buffer(&self, name: &CStr) -> Option<*const Variable> {
        self.buffers.iter().copied().find(|v| unsafe { is((**v).name, name.as_ptr()) })
    }
}
unsafe fn is(name: *const c_char, wanted: *const c_char) -> bool {
    !name.is_null() && !wanted.is_null() && CStr::from_ptr(name) == CStr::from_ptr(wanted)
}

pub struct Effect {
    core: Box<Core>,
    is_pool: bool,
    is_optimized: AtomicBool,
}
// The locks are around everything that changes.
unsafe impl Send for Effect {}
unsafe impl Sync for Effect {}
impl Class for Effect {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Effect, "ID3D10Effect"; [EFFECT] {
            IsValid IsPool GetDevice GetDesc GetConstantBufferByIndex GetConstantBufferByName GetVariableByIndex
            GetVariableByName GetVariableBySemantic GetTechniqueByIndex GetTechniqueByName Optimize IsOptimized
        })
    }
}
pub struct Pool(Ref<Effect>);
impl Class for Pool {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Pool, "ID3D10EffectPool"; [EFFECT_POOL] { AsEffect })
    }
}

unsafe fn load(data: *const u8, len: usize, device: This<Device>, pool: Option<Ref<Effect>>, is_pool: bool) -> Result<Ref<Effect>, Hresult> {
    let (false, Some(device)) = (data.is_null(), device.get()) else { return Err(E_INVALIDARG) };
    match file::read(std::slice::from_raw_parts(data, len), &device, pool) {
        Ok(core) => Ok(Ref::new(Effect { core, is_pool, is_optimized: AtomicBool::new(false) })),
        Err(e) => {
            once(format!("an effect cannot be read: {e}"));
            Err(E_FAIL)
        }
    }
}
pub unsafe extern "win64" fn D3D10CreateEffectFromMemory(
    data: *const u8, len: usize, _flags: u32, device: This<Device>, pool: This<Pool>, out: *mut usize,
) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    match load(data, len, device, pool.get().map(|p| p.0.clone()), false) {
        Ok(effect) => {
            effect.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn D3D10CreateEffectPoolFromMemory(
    data: *const u8, len: usize, _flags: u32, device: This<Device>, out: *mut usize,
) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    match load(data, len, device, None, true) {
        Ok(effect) => {
            Ref::new(Pool(effect)).give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}

// --- Methods ---

type E = This<Effect>;
/// The pool keeps it, so there is no new reference.
unsafe extern "win64" fn AsEffect(this: This<Pool>) -> usize {
    this.0.address()
}
unsafe extern "win64" fn IsValid(_this: E) -> i32 {
    1
}
unsafe extern "win64" fn IsPool(this: E) -> i32 {
    this.is_pool as i32
}
unsafe extern "win64" fn GetDevice(this: E, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    this.core.device.give_as(&ID3D10_DEVICE, out);
    S_OK
}
/// D3D10_EFFECT_DESC
unsafe extern "win64" fn GetDesc(this: E, out: *mut [u32; 6]) -> Hresult {
    let Some(out) = out.as_mut() else { return E_INVALIDARG };
    let c = &this.core;
    let [buffers, variables] = c.shared;
    let (own_buffers, own_variables) = (c.buffers.len() - buffers, c.variables.len() - variables);
    *out = [c.pool.is_some() as u32, own_buffers as u32, buffers as u32, own_variables as u32, variables as u32,
        c.techniques.len() as u32];
    S_OK
}
unsafe extern "win64" fn GetConstantBufferByIndex(this: E, i: u32) -> *const Variable {
    this.core.buffers.get(i as usize).copied().unwrap_or(variables::no_constants())
}
unsafe extern "win64" fn GetConstantBufferByName(this: E, name: *const c_char) -> *const Variable {
    let found = (!name.is_null()).then(|| this.core.find_buffer(CStr::from_ptr(name))).flatten();
    found.unwrap_or(variables::no_constants())
}
unsafe extern "win64" fn GetVariableByIndex(this: E, i: u32) -> *const Variable {
    this.core.variables.get(i as usize).copied().unwrap_or(variables::nothing())
}
unsafe extern "win64" fn GetVariableByName(this: E, name: *const c_char) -> *const Variable {
    let found = (!name.is_null()).then(|| this.core.find(CStr::from_ptr(name))).flatten();
    found.unwrap_or(variables::nothing())
}
unsafe extern "win64" fn GetVariableBySemantic(this: E, semantic: *const c_char) -> *const Variable {
    let found = this.core.variables.iter().copied().find(|v| variables::is_same_semantic((**v).semantic, semantic));
    found.unwrap_or(variables::nothing())
}
unsafe extern "win64" fn GetTechniqueByIndex(this: E, i: u32) -> *const Technique {
    this.core.techniques.get(i as usize).map_or(passes::no_technique(), |t| &**t)
}
unsafe extern "win64" fn GetTechniqueByName(this: E, name: *const c_char) -> *const Technique {
    this.core.techniques.iter().find(|t| is(t.name, name)).map_or(passes::no_technique(), |t| &**t)
}
/// On Windows this throws descriptions away, to save memory.
unsafe extern "win64" fn Optimize(this: E) -> Hresult {
    this.is_optimized.store(true, SeqCst);
    S_OK
}
unsafe extern "win64" fn IsOptimized(this: E) -> i32 {
    this.is_optimized.load(SeqCst) as i32
}
