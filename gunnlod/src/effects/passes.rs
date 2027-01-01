//! Techniques and passes of effects. A pass is a list of settings, and applying it gives them to the device.
use super::expression::Expression;
use super::variables::{annotation, annotation_by_name, converted, no_shader, scalar, Variable};
use super::*;
use crate::calls::blocks::{
    D3D10StateBlockMaskDisableAll, D3D10StateBlockMaskEnableCapture, D3D10StateBlockMaskUnion, Mask,
};
use crate::context::{Constants as Bound, GEOMETRY, PIXEL, VERTEX};

/// How the compiler numbers what a pass sets.
mod setting {
    pub const RASTER: u32 = 0;
    pub const DEPTH: u32 = 1;
    pub const BLEND: u32 = 2;
    pub const TARGET: u32 = 3;
    pub const DEPTH_TARGET: u32 = 4;
    pub const VERTEX_SHADER: u32 = 6;
    pub const PIXEL_SHADER: u32 = 7;
    pub const GEOMETRY_SHADER: u32 = 8;
    pub const REFERENCE: u32 = 9;
    pub const FACTOR: u32 = 10;
    pub const MASK: u32 = 11;
}
/// Where a setting of a pass comes from.
pub enum Value {
    /// The kind of each number, and its bits. Nothing but a zero stands for no object.
    Numbers(Vec<(u32, u32)>),
    /// One element of a variable.
    Variable(*const Variable, u32),
    Indexed(*const Variable, Expression<*const Variable>),
    Calculated(Expression<*const Variable>),
}
pub struct Assignment {
    pub setting: u32,
    /// Which of the render targets.
    pub index: u32,
    pub value: Value,
}
/// Runs an expression with the values that the variables have now.
fn run(expression: &Expression<*const Variable>) -> [u32; 4] {
    const REGISTER: usize = 16;
    let size = expression.constants.iter().map(|c| c.register + c.count).max().unwrap_or(0);
    let mut registers = vec![0; size * 4];
    for c in &expression.constants {
        let bytes = unsafe { &*c.variable }.bytes(0, c.count * REGISTER);
        for (to, from) in registers[c.register * 4..].iter_mut().zip(bytes.chunks_exact(4)) {
            *to = u32::from_le_bytes(from.try_into().unwrap());
        }
    }
    expression.run(&registers)
}
impl Value {
    /// The variable and the element that it stands for.
    fn place(&self) -> Option<(*const Variable, u32)> {
        match self {
            Value::Variable(v, i) => Some((*v, *i)),
            Value::Indexed(v, index) => Some((*v, run(index)[0])),
            _ => None,
        }
    }
    fn object(&self) -> Slot {
        let Some((v, i)) = self.place() else { return Slot::Empty };
        unsafe { &*v }.slot(i as usize).unwrap_or_else(|| {
            once(format!("a pass of an effect wants the element {i}, which its array does not have"));
            Slot::Empty
        })
    }
    fn numbers(&self, kind: u32) -> [u32; 4] {
        let values: Vec<u32> = match self {
            Value::Numbers(all) => all.iter().map(|(own, bits)| converted(*bits, *own, kind)).collect(),
            Value::Variable(v, i) => {
                let v = unsafe { &*super::variables::element(*v, *i) };
                v.values(kind)
            }
            Value::Calculated(e) => run(e).to_vec(),
            Value::Indexed(v, e) => unsafe { &*super::variables::element(*v, run(e)[0]) }.values(kind),
        };
        std::array::from_fn(|i| values.get(i).copied().unwrap_or(0))
    }
}

#[repr(C)]
pub struct Pass {
    methods: *const usize,
    /// Null for one that is not there.
    core: *const Core,
    pub name: *const c_char,
    pub annotations: Vec<Box<Variable>>,
    pub assignments: Vec<Assignment>,
}
narrow::same!(Pass);
#[repr(C)]
pub struct Technique {
    methods: *const usize,
    is_valid: bool,
    pub name: *const c_char,
    pub annotations: Vec<Box<Variable>>,
    pub passes: Vec<Box<Pass>>,
}
narrow::same!(Technique);
type P = *const Pass;
type H = *const Technique;

impl Pass {
    pub(super) fn new(core: *const Core, name: *const c_char) -> Box<Pass> {
        let methods = crate::methods!("ID3D10EffectPass"; IsPassValid GetPassDesc (GetPassShader::<VERTEX>)
            (GetPassShader::<GEOMETRY>) (GetPassShader::<PIXEL>) GetPassAnnotationByIndex GetPassAnnotationByName Apply
            ComputePassMask);
        Box::new(Pass { methods, core, name, annotations: Vec::new(), assignments: Vec::new() })
    }
    fn find(&self, setting: u32) -> Option<&Value> {
        self.assignments.iter().rev().find(|a| a.setting == setting).map(|a| &a.value)
    }
    /// None if the pass leaves the shader as it is.
    fn shader(&self, stage: usize) -> Option<Slot> {
        self.find(setting_of(stage)).map(Value::object)
    }
}
fn setting_of(stage: usize) -> u32 {
    match stage {
        VERTEX => setting::VERTEX_SHADER,
        GEOMETRY => setting::GEOMETRY_SHADER,
        _ => setting::PIXEL_SHADER,
    }
}
impl Technique {
    pub fn new(name: *const c_char, is_valid: bool) -> Box<Technique> {
        let methods = crate::methods!("ID3D10EffectTechnique"; IsTechniqueValid GetTechniqueDesc GetTechniqueAnnotationByIndex
            GetTechniqueAnnotationByName GetPassByIndex GetPassByName ComputeTechniqueMask);
        Box::new(Technique { methods, is_valid, name, annotations: Vec::new(), passes: Vec::new() })
    }
}
struct Nothing(Box<Technique>, Box<Pass>);
unsafe impl Send for Nothing {}
unsafe impl Sync for Nothing {}
fn nothing() -> &'static Nothing {
    static NONE: OnceLock<Nothing> = OnceLock::new();
    NONE.get_or_init(|| Nothing(Technique::new(std::ptr::null(), false), Pass::new(std::ptr::null(), std::ptr::null())))
}
pub fn no_technique() -> *const Technique {
    &*nothing().0
}

// --- Techniques ---

unsafe extern "win64" fn IsTechniqueValid(this: H) -> i32 {
    (*this).is_valid as i32
}
/// D3D10_TECHNIQUE_DESC
#[repr(C)]
struct TechniqueDesc {
    name: *const c_char,
    passes: u32,
    annotations: u32,
}
narrow::shape!(TechniqueDesc { name: *const c_char, passes: u32, annotations: u32 });
unsafe extern "win64" fn GetTechniqueDesc(this: H, out: *mut TechniqueDesc) -> Hresult {
    let t = &*this;
    if !t.is_valid {
        return E_FAIL;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write(TechniqueDesc { name: t.name, passes: t.passes.len() as u32, annotations: t.annotations.len() as u32 });
    S_OK
}
unsafe extern "win64" fn GetTechniqueAnnotationByIndex(this: H, i: u32) -> *const Variable {
    annotation(&(*this).annotations, i)
}
unsafe extern "win64" fn GetTechniqueAnnotationByName(this: H, name: *const c_char) -> *const Variable {
    annotation_by_name(&(*this).annotations, name)
}
unsafe extern "win64" fn GetPassByIndex(this: H, i: u32) -> P {
    let this = &*this;
    this.passes.get(i as usize).map_or(&*nothing().1, |p| &**p)
}
unsafe extern "win64" fn GetPassByName(this: H, name: *const c_char) -> P {
    let this = &*this;
    this.passes.iter().find(|p| is(p.name, name)).map_or(&*nothing().1, |p| &**p)
}
/// Everything that any of the passes changes.
unsafe extern "win64" fn ComputeTechniqueMask(this: H, out: *mut Mask) -> Hresult {
    let t = &*this;
    if !t.is_valid {
        return E_FAIL;
    }
    let result = D3D10StateBlockMaskDisableAll(out);
    if result != S_OK {
        return result;
    }
    let mut mask = [0; size_of::<Mask>()];
    for pass in &t.passes {
        ComputePassMask(&**pass, &mut mask);
        D3D10StateBlockMaskUnion(out, &mask, out);
    }
    S_OK
}

// --- Passes ---

unsafe extern "win64" fn IsPassValid(this: P) -> i32 {
    !(*this).core.is_null() as i32
}
/// D3D10_PASS_DESC
#[repr(C)]
struct PassDesc {
    name: *const c_char,
    annotations: u32,
    signature: *const u8,
    signature_len: usize,
    reference: u32,
    mask: u32,
    factor: [f32; 4],
}
narrow::shape!(PassDesc { name: *const c_char, annotations: u32, signature: *const u8, signature_len: usize, reference: u32,
    mask: u32, factor: [f32; 4] });
unsafe extern "win64" fn GetPassDesc(this: P, out: *mut PassDesc) -> Hresult {
    let p = &*this;
    if p.core.is_null() {
        return E_FAIL;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    let number = |setting: u32| p.find(setting).map(|v| v.numbers(scalar::UINT)[0]);
    let (signature, signature_len) = match p.shader(VERTEX) {
        Some(Slot::Shader(s)) => (s.inputs.as_ptr(), s.inputs.len()),
        _ => (std::ptr::null(), 0),
    };
    out.write(PassDesc {
        name: p.name,
        annotations: p.annotations.len() as u32,
        signature,
        signature_len,
        reference: number(setting::REFERENCE).unwrap_or(0),
        mask: number(setting::MASK).unwrap_or(0),
        factor: p.find(setting::FACTOR).map_or([0.0; 4], |v| v.numbers(scalar::FLOAT).map(f32::from_bits)),
    });
    S_OK
}
/// D3D10_PASS_SHADER_DESC
#[repr(C)]
struct PassShader {
    variable: usize,
    index: u32,
}
narrow::shape!(PassShader { variable: usize, index: u32 });
unsafe extern "win64" fn GetPassShader<const STAGE: usize>(this: P, out: *mut PassShader) -> Hresult {
    let p = &*this;
    if p.core.is_null() {
        return E_FAIL;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    let (variable, index) = p.find(setting_of(STAGE)).and_then(Value::place).unwrap_or((no_shader(), 0));
    out.write(PassShader { variable: variable as usize, index });
    S_OK
}
unsafe extern "win64" fn GetPassAnnotationByIndex(this: P, i: u32) -> *const Variable {
    annotation(&(*this).annotations, i)
}
unsafe extern "win64" fn GetPassAnnotationByName(this: P, name: *const c_char) -> *const Variable {
    annotation_by_name(&(*this).annotations, name)
}
unsafe extern "win64" fn ComputePassMask(this: P, out: *mut Mask) -> Hresult {
    let p = &*this;
    if p.core.is_null() {
        return E_FAIL;
    }
    let result = D3D10StateBlockMaskDisableAll(out);
    if result != S_OK {
        return result;
    }
    for a in &p.assignments {
        // D3D10_DEVICE_STATE_TYPES
        let kind = match a.setting {
            setting::TARGET | setting::DEPTH_TARGET => 2,
            setting::DEPTH | setting::REFERENCE => 3,
            setting::BLEND | setting::FACTOR | setting::MASK => 4,
            setting::VERTEX_SHADER => 5,
            setting::GEOMETRY_SHADER => 9,
            setting::PIXEL_SHADER => 13,
            setting::RASTER => 23,
            _ => continue,
        };
        D3D10StateBlockMaskEnableCapture(out, kind, 0, 1);
        if let (5 | 9 | 13, Slot::Shader(shader)) = (kind, a.value.object()) {
            for link in shader.links.get().into_iter().flatten() {
                let after = match &link.from {
                    Source::Sampler(..) => 1,
                    Source::View(..) => 2,
                    Source::Constants(v) => if (**v).constants().is_some_and(|c| c.is_texture) { 2 } else { 3 },
                };
                D3D10StateBlockMaskEnableCapture(out, kind + after, link.register as u32, 1);
            }
        }
    }
    S_OK
}

/// Puts something new in the place of something old, which goes to a list. Objects must not go away under the lock.
fn swap<T>(place: &mut Option<T>, new: Option<T>, old: &mut Vec<Option<T>>) {
    old.push(std::mem::replace(place, new));
}
unsafe extern "win64" fn Apply(this: P, _flags: u32) -> Hresult {
    let p = &*this;
    let Some(core) = p.core.as_ref() else { return E_FAIL };
    let context = core.device.context();
    let shaders = [VERTEX, GEOMETRY, PIXEL].map(|stage| (stage, p.shader(stage)));

    // What the shaders need, with new values. Updating takes the lock itself.
    let (mut constants, mut views, mut samplers) = (Vec::new(), Vec::new(), Vec::new());
    for (stage, shader) in &shaders {
        let Some(Slot::Shader(shader)) = shader else { continue };
        for Link { register, from } in shader.links.get().into_iter().flatten() {
            let object = |slots: &Slots, i: usize| slots[i].lock().unwrap().clone();
            match from {
                Source::Constants(v) => {
                    let Some(c) = (**v).constants() else { continue };
                    let (buffer, view) = c.current(&core.device);
                    if c.is_texture { views.push((*stage, *register, view)) } else { constants.push((*stage, *register, buffer)) }
                }
                Source::View(slots, i) => {
                    let view = if let Slot::View(view) = object(slots, *i) { Some(view) } else { None };
                    views.push((*stage, *register, view));
                }
                Source::Sampler(slots, i) => {
                    let sampler = if let Slot::Sampler(sampler, _) = object(slots, *i) { Some(sampler) } else { None };
                    samplers.push((*stage, *register, sampler));
                }
            }
        }
    }
    let object = |setting: u32| p.find(setting).map(Value::object);
    let (blend, depth, raster) = (object(setting::BLEND), object(setting::DEPTH), object(setting::RASTER));
    let factor = p.find(setting::FACTOR).map(|v| v.numbers(scalar::FLOAT).map(f32::from_bits));
    let number = |setting: u32| p.find(setting).map(|v| v.numbers(scalar::UINT)[0]);
    let (mask, reference) = (number(setting::MASK), number(setting::REFERENCE));
    let mut targets: Vec<Option<Ref<View>>> = Vec::new();
    let view = |v: &Value| if let Slot::View(view) = v.object() { Some(view) } else { None };
    for a in p.assignments.iter().filter(|a| a.setting == setting::TARGET) {
        let i = a.index.min(7) as usize;
        targets.resize(targets.len().max(i + 1), None);
        targets[i] = view(&a.value);
    }
    let depth_target = p.find(setting::DEPTH_TARGET);

    let mut state = context.change();
    let (mut old_shaders, mut old_constants, mut old_views, mut old_samplers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut old_blends, mut old_depths, mut old_rasters) = (Vec::new(), Vec::new(), Vec::new());
    for (stage, shader) in shaders {
        let Some(shader) = shader else { continue };
        let new = if let Slot::Shader(shader) = shader { shader.object.clone() } else { None };
        swap(&mut state.bound.stages[stage].shader, new, &mut old_shaders);
    }
    const ALL: u32 = 4096;
    for (stage, register, buffer) in constants {
        let new = buffer.map(|buffer| Bound { buffer, first: 0, count: ALL });
        if let Some(place) = state.bound.stages[stage].constants.get_mut(register) {
            swap(place, new, &mut old_constants);
        }
    }
    for (stage, register, view) in views {
        if let Some(place) = state.bound.stages[stage].views.get_mut(register) {
            swap(place, view, &mut old_views);
        }
    }
    for (stage, register, sampler) in samplers {
        if let Some(place) = state.bound.stages[stage].samplers.get_mut(register) {
            swap(place, sampler, &mut old_samplers);
        }
    }
    if let Some(blend) = blend {
        swap(&mut state.bound.blend, if let Slot::Blend(b, _) = blend { Some(b) } else { None }, &mut old_blends);
    }
    if let Some(depth) = depth {
        swap(&mut state.bound.depth, if let Slot::Depth(d, _) = depth { Some(d) } else { None }, &mut old_depths);
    }
    if let Some(raster) = raster {
        swap(&mut state.bound.raster, if let Slot::Raster(r, _) = raster { Some(r) } else { None }, &mut old_rasters);
    }
    state.bound.blend_factor = factor.unwrap_or(state.bound.blend_factor);
    state.bound.sample_mask = mask.unwrap_or(state.bound.sample_mask);
    state.bound.stencil_reference = reference.map_or(state.bound.stencil_reference, |r| r & 255);
    let old_targets = (!targets.is_empty() || depth_target.is_some())
        .then(|| state.set_targets(targets, depth_target.and_then(view)));
    drop(state);
    drop((old_shaders, old_constants, old_views, old_samplers, old_blends, old_depths, old_rasters, old_targets));
    S_OK
}
