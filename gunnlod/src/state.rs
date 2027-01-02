//! Shaders, input layouts, the fixed states of the pipeline, and queries.
use crate::calls::ten;
use crate::com::*;
use crate::device::{Device, Owner};
use crate::dxbc::{self, Element, Stage};
use crate::dxil;
use crate::format::{format, Format, R10G10B10A2_UINT as PACKED_UINT};
use crate::memory::Memory;
use crate::metal::{self, Id, Obj, Pool};
use crate::msl::Role;
use crate::msl::{self, Binding, Translated};
use crate::quick::Map;
use crate::resource::{get_device, HasOwner, ID3D11_DEVICE_CHILD};
use crate::{once, statistics, work};
use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

const ID3D11_VERTEX_SHADER: Guid = guid(0x3b301d64, 0xd678, 0x4289, 0x8897_22f8928b72f3);
const ID3D11_PIXEL_SHADER: Guid = guid(0xea82e40d, 0x51dc, 0x4f33, 0x93d4_db7c9125ae8c);
const ID3D11_GEOMETRY_SHADER: Guid = guid(0x38325b96, 0xeffb, 0x4022, 0xba02_2e795b70275c);
const ID3D11_HULL_SHADER: Guid = guid(0x8e5c6061, 0x628a, 0x4c8e, 0x8264_bbe45cb3d5dd);
const ID3D11_DOMAIN_SHADER: Guid = guid(0xf582c508, 0x0f36, 0x490c, 0x9977_31eece268cfa);
const ID3D11_COMPUTE_SHADER: Guid = guid(0x4f5b196e, 0xc2bd, 0x495e, 0xbd01_1fded38e4969);
const ID3D11_INPUT_LAYOUT: Guid = guid(0xe4819ddc, 0x4cf0, 0x4025, 0xbd26_5de82a3e07b7);
const ID3D11_BLEND_STATE: Guid = guid(0x75b68faa, 0x347d, 0x4159, 0x8f45_a0640f01cd9a);
const ID3D11_BLEND_STATE1: Guid = guid(0xcc86fabe, 0xda55, 0x401d, 0x85e7_e3c9de2877e9);
const ID3D11_DEPTH_STENCIL_STATE: Guid = guid(0x03823efb, 0x8d8f, 0x4e1c, 0x9aa2_f64bb2cbfdf1);
const ID3D11_RASTERIZER_STATE: Guid = guid(0x9bb4ab81, 0xab1a, 0x4d8f, 0xb506_fc04200b6ee7);
const ID3D11_RASTERIZER_STATE1: Guid = guid(0x1217d7a6, 0x5039, 0x418c, 0xb042_9cbe256afd6e);
const ID3D11_SAMPLER_STATE: Guid = guid(0xda6fea51, 0x564c, 0x4487, 0x9810_f0d0f9b4e3a5);
const ID3D11_ASYNCHRONOUS: Guid = guid(0x4b35d0cd, 0x1e15, 0x4258, 0x9c98_1b1333f6dd3b);
const ID3D11_QUERY: Guid = guid(0xd6c00747, 0x87b7, 0x425e, 0xb84d_44d108560afd);
const ID3D11_PREDICATE: Guid = guid(0x9eb576dd, 0x9f77, 0x4d86, 0x81aa_8bab5fe490e2);

/// A number that no other object gets.
pub fn new_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, SeqCst)
}

macro_rules! owners {
    ($($t:ident),*) => {$(
        impl HasOwner for $t {
            fn owner(&self) -> &Owner {
                &self.owner
            }
        }
    )*};
}
owners!(Shader, InputLayout, Depth, Raster, Sampler, Query);

// --- Shaders ---

pub struct Shader {
    owner: Owner,
    pub id: u64,
    pub stage: Stage,
    pub code: Arc<Code>,
    /// The buffers that get vertices, when this is a null geometry shader with stream output.
    pub streams: Option<Arc<StreamOutput>>,
    /// The patch constant phases of a hull shader.
    pub hull: Option<Arc<Hull>>,
}
pub struct Hull {
    /// Each fork phase and how many threads within a patch it needs.
    pub forks: Vec<(Arc<Code>, u32)>,
    /// Each join phase and how many threads within a patch it needs.
    pub joins: Vec<(Arc<Code>, u32)>,
    pub tess: dxbc::Tess,
}
/// A hull shader before model 6, split into the phases that run apart from each other.
pub struct HullParts {
    pub control: Arc<Code>,
    pub forks: Vec<(Arc<Code>, u32)>,
    pub joins: Vec<(Arc<Code>, u32)>,
    pub tess: dxbc::Tess,
}
#[derive(Clone, Debug)]
pub struct StreamEntry {
    pub name: String,
    pub index: u32,
    pub stream: u32,
    pub start: u32,
    pub count: u32,
    pub buffer: u32,
}
/// What Direct3D 11 writes from a vertex shader, and where.
#[derive(Clone, Debug)]
pub struct StreamOutput {
    pub entries: Vec<StreamEntry>,
    pub strides: [u32; 4],
    /// Whether the vertices go to the rasterizer as well.
    pub draws: bool,
}
pub enum Program {
    /// Up to model 5.1.
    Tokens(dxbc::Shader),
    /// Model 6.
    Bitcode(Box<dxil::Shader>),
}
impl Program {
    pub fn read(container: &[u8]) -> Result<Program, String> {
        if dxbc::part(container, b"DXIL").is_some() {
            return Ok(Program::Bitcode(Box::new(dxil::parse(container)?)));
        }
        dxbc::parse(container).map(Program::Tokens)
    }
    pub fn stage(&self) -> Stage {
        match self {
            Program::Tokens(shader) => shader.stage,
            Program::Bitcode(shader) => shader.stage,
        }
    }
    fn inputs(&self) -> &[Element] {
        match self {
            Program::Tokens(shader) => &shader.inputs,
            Program::Bitcode(shader) => &shader.inputs,
        }
    }
    fn outputs(&self) -> &[Element] {
        match self {
            Program::Tokens(shader) => &shader.outputs,
            Program::Bitcode(_) => &[],
        }
    }
    pub fn patch(&self) -> Option<&dxil::Patch> {
        match self {
            Program::Tokens(_) => None,
            Program::Bitcode(shader) => shader.patch.as_ref(),
        }
    }
    fn is_exact(&self) -> bool {
        match self {
            Program::Tokens(shader) => shader.is_exact(),
            Program::Bitcode(shader) => shader.is_exact(),
        }
    }
    fn translate(&self, role: Role, packed: u32) -> Result<Translated, String> {
        match self {
            Program::Tokens(shader) => msl::translate(shader, role, packed),
            Program::Bitcode(shader) => dxil::translate(shader, role, packed),
        }
    }
}
/// What a program says. In this form it takes about a hundred times the memory of its bytes, and big games bring
/// thousands of shaders. So it is only read for compiling, and again if something still needs it after that.
pub struct Source {
    /// None if Gunnlod has written it itself. Then it stays.
    bytes: Option<Vec<u8>>,
    parsed: Mutex<Option<Arc<Program>>>,
}
impl Source {
    fn program(&self) -> Option<Arc<Program>> {
        let mut parsed = self.parsed.lock().unwrap();
        if parsed.is_none() {
            *parsed = Program::read(self.bytes.as_ref()?).ok().map(Arc::new);
        }
        parsed.clone()
    }
    fn forget(&self) {
        if self.bytes.is_some() {
            *self.parsed.lock().unwrap() = None;
        }
    }
}
/// What drawing asks for again and again, so that it does not need the whole program.
#[derive(Clone, Default)]
struct Facts {
    slots: dxbc::Registers,
    geometry: Option<dxbc::Gs>,
    patch: Option<dxil::Patch>,
    /// How many registers of 16 bytes come in and go out in memory.
    registers: [u32; 2],
}
impl Facts {
    fn of(program: &Program) -> Facts {
        let count = |list: &[Element]| list.iter().map(|e| e.register).filter(|r| *r != u32::MAX).max().map_or(0, |r| r + 1);
        match program {
            Program::Tokens(shader) => Facts {
                slots: shader.registers.clone(), geometry: shader.gs, patch: None,
                registers: [count(&shader.inputs), count(&shader.outputs)],
            },
            Program::Bitcode(shader) => Facts {
                slots: Default::default(), geometry: shader.gs, patch: shader.patch, registers: dxil::registers(shader),
            },
        }
    }
}
/// The samples that the sample mask of a pipeline leaves out, as bits.
pub fn hidden_samples(mask: u32, samples: u32) -> u32 {
    !mask & (u32::MAX >> (32 - samples.clamp(1, 32)))
}
/// The part of a shader that background threads work on.
pub struct Code {
    stage: Stage,
    source: Option<Arc<Source>>,
    facts: Facts,
    /// The registers of a vertex shader whose vertices have `PACKED_UINT`, as bits. For a pixel shader these are the
    /// samples that it must not draw.
    pub packed: u32,
    /// The same shader for other vertices or samples, by those bits.
    others: Mutex<HashMap<u32, Arc<Code>>>,
    /// None if it cannot be used. There is one for each `Role`.
    compiled: [OnceLock<Option<Compiled>>; 6],
    pub inputs: Vec<Element>,
    pub outputs: Vec<Element>,
}
pub struct Compiled {
    pub function: Obj,
    pub bindings: Vec<Binding>,
    pub threads: [u32; 3],
    registers: Option<Vec<(u32, u32)>>,
    /// Of a compute shader or a hull shader.
    pub pipeline: Option<Obj>,
    /// The size of the outputs in memory, in units of 4 bytes.
    pub stride: u32,
}
impl Class for Shader {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! shader {
            ($name:literal, $id:ident $(, $ten:expr)?) => {
                interfaces!(Shader, $name; [$id, ID3D11_DEVICE_CHILD] {
                    (get_device::<Shader>) (get_private::<Shader>) (set_private::<Shader>) (set_private_interface::<Shader>)
                }
                $([$ten, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<Shader>) (get_private::<Shader>) (set_private::<Shader>) (set_private_interface::<Shader>)
                })?)
            };
        }
        match self.stage {
            Stage::Vertex => shader!("ID3D11VertexShader", ID3D11_VERTEX_SHADER, ten::ID3D10_VERTEX_SHADER),
            Stage::Pixel => shader!("ID3D11PixelShader", ID3D11_PIXEL_SHADER, ten::ID3D10_PIXEL_SHADER),
            Stage::Geometry => shader!("ID3D11GeometryShader", ID3D11_GEOMETRY_SHADER, ten::ID3D10_GEOMETRY_SHADER),
            Stage::Hull => shader!("ID3D11HullShader", ID3D11_HULL_SHADER),
            Stage::Domain => shader!("ID3D11DomainShader", ID3D11_DOMAIN_SHADER),
            _ => shader!("ID3D11ComputeShader", ID3D11_COMPUTE_SHADER),
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Code {
    /// Splits a hull shader before model 6 into its control point and patch constant phases.
    pub fn hull_parts(self: &Arc<Code>) -> Option<HullParts> {
        let program = self.program()?;
        let Program::Tokens(shader) = &*program else { return None };
        if shader.stage != Stage::Hull {
            return None;
        }
        let mut control = None;
        let mut forks = Vec::new();
        let mut joins = Vec::new();
        for phase in dxbc::hull_phases(shader).ok()? {
            let kind = phase.hull_phase;
            let code = Arc::new(Code::new(Stage::Hull, Some(Program::Tokens(phase))));
            match kind {
                Some(dxbc::HullPhase::Control) => control = Some(code),
                Some(dxbc::HullPhase::Fork(count)) => forks.push((code, count)),
                Some(dxbc::HullPhase::Join(count)) => joins.push((code, count)),
                _ => {}
            }
        }
        Some(HullParts { control: control?, forks, joins, tess: shader.tess? })
    }
    /// Where one component of a named output is in captured memory.
    pub fn place_component(&self, name: &str, index: u32, component: u32) -> Option<u32> {
        match &*self.program()? {
            Program::Tokens(shader) => {
                let output = shader.outputs.iter().find(|o| o.name.eq_ignore_ascii_case(name) && o.index == index)?;
                if output.register == u32::MAX {
                    return None;
                }
                let c = (0..4).filter(|c| output.mask >> c & 1 != 0).nth(component as usize)?;
                Some(output.register * 4 + c)
            }
            Program::Bitcode(shader) => {
                let (place, columns) = shader.place(name, index)?;
                (component < columns).then_some(place + component)
            }
        }
    }
    /// How a hull shader divides surfaces.
    pub fn patch(&self) -> Option<dxil::Patch> {
        self.facts.patch
    }
    fn program(&self) -> Option<Arc<Program>> {
        self.source.as_ref()?.program()
    }
    /// A shader of the program, whose bytes say the same as `parsed`.
    pub fn from_bytes(stage: Stage, parsed: Program, bytes: &[u8]) -> Code {
        Code::with(stage, Some(parsed), Some(bytes.to_vec()))
    }
    pub fn new(stage: Stage, parsed: Option<Program>) -> Code {
        Code::with(stage, parsed, None)
    }
    fn with(stage: Stage, parsed: Option<Program>, bytes: Option<Vec<u8>>) -> Code {
        Code {
            stage,
            inputs: parsed.as_ref().map_or(Vec::new(), |p| p.inputs().to_vec()),
            outputs: parsed.as_ref().map_or(Vec::new(), |p| p.outputs().to_vec()),
            facts: parsed.as_ref().map_or_else(Facts::default, Facts::of),
            // Thousands of shaders can wait until they are compiled, so those with bytes are read again then.
            source: parsed.map(|p| Arc::new(Source {
                parsed: Mutex::new(bytes.is_none().then(|| Arc::new(p))), bytes,
            })),
            packed: 0,
            others: Mutex::default(),
            compiled: Default::default(),
        }
    }
    /// The shader that can read vertices with this layout. Metal does not have all formats, so the
    /// shader may have to take some apart.
    pub fn for_layout(self: &Arc<Code>, layout: &[Attribute]) -> Arc<Code> {
        let is_packed = |e: &&Element| layout.iter().any(|a| a.is(e) && a.dxgi == PACKED_UINT);
        let packed = self.inputs.iter().filter(is_packed).fold(0, |all, e| all | 1 << e.register);
        self.other(packed)
    }
    /// The pixel shader that leaves these samples as they are. Metal has no mask of samples outside of shaders.
    pub fn without_samples(self: &Arc<Code>, hidden: u32) -> Arc<Code> {
        self.other(hidden)
    }
    fn other(self: &Arc<Code>, packed: u32) -> Arc<Code> {
        if packed == self.packed {
            return self.clone();
        }
        let make = || Arc::new(Code {
            stage: self.stage, source: self.source.clone(), facts: self.facts.clone(), packed, others: Mutex::default(), compiled: Default::default(),
            inputs: self.inputs.clone(),
            outputs: self.outputs.clone(),
        });
        self.others.lock().unwrap().entry(packed).or_insert_with(make).clone()
    }
    /// The register and the space that a slot of the bindings stands for.
    pub fn register(&self, compiled: &Compiled, slot: u32) -> (u32, u32) {
        compiled.registers.as_ref().map_or_else(|| self.facts.slots.of(slot), |registers| registers[slot as usize])
    }
    /// The function of a vertex shader together with the geometry shader after it. It needs the
    /// same resources as the vertex shader alone.
    pub fn joined(&self, geometry: &Code)-> Result<Obj, String> {
        let Translated { source, .. } = match (self.program().as_deref(), geometry.program().as_deref()) {
            (Some(Program::Tokens(own)), Some(Program::Tokens(other))) => {
                msl::translate(&dxbc::join(own, other)?, Role::Usual, self.packed)?
            }
            (Some(Program::Bitcode(own)), Some(Program::Bitcode(other))) => {
                dxil::translate(&dxil::join(own, other)?, Role::Usual, self.packed)?
            }
            (Some(_), Some(_)) => return Err("shaders of models 5 and 6 cannot work together".into()),
            _ => return Err("a shader could not be read".into()),
        };
        if std::env::var_os("GUNNLOD_DUMP").is_some() {
            eprintln!("{source}");
        }
        metal::compile(&source, msl::ENTRY)
    }
    /// The declarations of a geometry shader, if this is one.
    pub fn geometry(&self) -> Option<dxbc::Gs> {
        self.facts.geometry
    }
    /// Whether a geometry shader only copies triangles, so that `joined` can do without it.
    pub fn joins(&self, geometry: &Code) -> bool {
        match (self.program().as_deref(), geometry.program().as_deref()) {
            (Some(Program::Tokens(own)), Some(Program::Tokens(other))) => dxbc::join(own, other).is_ok(),
            (Some(Program::Bitcode(own)), Some(Program::Bitcode(other))) => dxil::join(own, other).is_ok(),
            _ => false,
        }
    }
    /// How many registers of 16 bytes come in and go out in memory.
    pub fn registers(&self) -> [u32; 2] {
        self.facts.registers
    }
    /// For each component of the registers that come in: where another shader puts it in captured memory, or u32::MAX.
    pub fn mapping(&self, before: &Code) -> Vec<u32> {
        let mut mapping = vec![u32::MAX; self.registers()[0] as usize * 4];
        for input in self.inputs.iter().filter(|e| e.register != u32::MAX) {
            for (n, c) in (0..4).filter(|c| input.mask >> c & 1 != 0).enumerate() {
                if let (Some(to), Some(from)) = (
                    mapping.get_mut(input.register as usize * 4 + c), before.place_component(&input.name, input.index, n as u32),
                ) {
                    *to = from;
                }
            }
        }
        mapping
    }
    /// The vertex function that reads a shader's output registers from a captured buffer.
    pub fn output_vertex(&self, vertices_per_instance: Option<u32>) -> Result<String, String> {
        match self.program().as_deref() {
            Some(Program::Tokens(shader)) => msl::output_vertex(shader, vertices_per_instance),
            Some(Program::Bitcode(shader)) => dxil::output_vertex(shader, vertices_per_instance),
            _ => Err("a shader could not be read".into()),
        }
    }
    /// Compiles it, or waits for another thread that does so already.
    pub fn compiled(&self, role: Role) -> Option<&Compiled> {
        let compile = || crate::timed("a shader", || {
            let parsed = self.program()?;
            let result = parsed.translate(role, self.packed).and_then(|Translated { source, bindings, threads, registers, stride }| {
                if std::env::var_os("GUNNLOD_DUMP").is_some() {
                    eprintln!("{source}");
                }
                // Positions must be the same in all shaders that draw the same triangles, so what makes them stays exact.
                let may_reorder = matches!(self.stage, Stage::Pixel | Stage::Compute) && !parsed.is_exact();
                let math = if may_reorder { metal::Math::Reordered } else { metal::Math::Exact };
                let function = metal::compile_with(&source, msl::ENTRY, math)?;
                crate::watch::keep(function.0, &source);
                let mut pipeline = None;
                if matches!(self.stage, Stage::Compute | Stage::Hull | Stage::Geometry)
                    || role == Role::DomainBuffer
                {
                    let mut problem: Id = std::ptr::null_mut();
                    let device = metal::device().ok_or("no graphics card")?;
                    let made = Obj::owned(msg!(device, "newComputePipelineStateWithFunction:error:",
                        function.0 => Id, &mut problem => *mut Id; Id));
                    pipeline = Some(made.ok_or_else(|| metal::error(problem))?);
                }
                Ok(Compiled { function, bindings, threads, registers, pipeline, stride })
            });
            if let Some(source) = &self.source {
                source.forget();
            }
            result.map_err(|e| once(format!("a {:?} shader cannot be used: {e}", self.stage))).ok()
        });
        self.compiled[role as usize].get_or_init(compile).as_ref()
    }
}
/// Reads the bytes of a compiled shader.
pub unsafe fn code(p: *const u8, len: usize) -> Option<&'static [u8]> {
    if p.is_null() || len < 32 {
        return None;
    }
    let size = dxbc::container_size(std::slice::from_raw_parts(p, 32)).ok()?;
    (size <= len).then(|| std::slice::from_raw_parts(p, size))
}
impl Shader {
    /// A shader that Gunnlod has written itself. It starts to compile at once.
    pub fn from_tokens(device: &Ref<Device>, shader: dxbc::Shader) -> Ref<Shader> {
        let stage = shader.stage;
        let code = Arc::new(Code::new(stage, Some(Program::Tokens(shader))));
        let for_later = code.clone();
        work::start(false, move || {
            for_later.compiled(Role::Usual);
        });
        Ref::new(Shader { owner: Owner::new(device), id: new_id(), stage, code, streams: None, hull: None })
    }
    /// A geometry shader that only writes vertices to buffers.
    pub fn with_streams(device: &Ref<Device>, code: Arc<Code>, streams: StreamOutput) -> Ref<Shader> {
        let owner = Owner::new(device);
        Ref::new(Shader { owner, id: new_id(), stage: Stage::Geometry, code, streams: Some(Arc::new(streams)), hull: None })
    }
}
unsafe fn create_shader(this: This<Device>, stage: Stage, p: *const u8, len: usize, out: *mut usize) -> Hresult {
    let Some(code) = code(p, len) else { return E_INVALIDARG };
    let parsed = match dxbc::parse(code) {
        Ok(shader) if shader.stage == stage => Some(shader),
        Ok(_) => return E_INVALIDARG,
        Err(e) => {
            once(format!("a {stage:?} shader cannot be read: {e}"));
            None
        }
    };
    if out.is_null() {
        return S_FALSE;
    }
    let mut code_object = None;
    let mut hull = None;
    if stage == Stage::Hull {
        if let Some(shader) = parsed.as_ref() {
            match dxbc::hull_phases(shader) {
                Ok(phases) => {
                    let tess = shader.tess.unwrap_or_default();
                    let mut control = None;
                    let mut forks = Vec::new();
                    let mut joins = Vec::new();
                    for phase in phases {
                        let kind = phase.hull_phase;
                        let code = Arc::new(Code::new(Stage::Hull, Some(Program::Tokens(phase))));
                        match kind {
                            Some(dxbc::HullPhase::Control) => control = Some(code),
                            Some(dxbc::HullPhase::Fork(instances)) => forks.push((code, instances)),
                            Some(dxbc::HullPhase::Join(instances)) => joins.push((code, instances)),
                            _ => {}
                        }
                    }
                    if let Some(control) = control {
                        code_object = Some(control);
                        hull = Some(Arc::new(Hull { forks, joins, tess }));
                    } else {
                        once("a hull shader has no control point phase".into());
                    }
                }
                Err(e) => once(format!("a hull shader cannot be split into phases: {e}")),
            }
        }
    }
    let code = code_object.unwrap_or_else(|| Arc::new(match parsed {
        Some(shader) => Code::from_bytes(stage, Program::Tokens(shader), code),
        None => Code::new(stage, None),
    }));
    let shader = Ref::new(Shader {
        owner: Owner::new(&this.object()),
        id: new_id(),
        stage,
        code,
        streams: None,
        hull,
    });
    // Compiling is slow, and games make shaders right before they need them. A vertex shader without a position is
    // for a geometry shader, and Metal does not accept it alone.
    let is_alone = stage != Stage::Vertex || shader.code.outputs.iter().any(|e| e.name.eq_ignore_ascii_case("SV_Position"));
    if !is_alone {
        // It is compiled together with the geometry shader, or for writing to memory.
    } else if matches!(stage, Stage::Vertex | Stage::Pixel | Stage::Compute) {
        let code = shader.code.clone();
        work::start(false, move || {
            code.compiled(Role::Usual);
        });
    } else {
        if let (Some(Program::Tokens(p)), true) = (shader.code.program().as_deref(), std::env::var_os("GUNNLOD_DUMP").is_some()) {
            eprintln!("{stage:?} shader {}: {:?} -> {:?}", shader.id, p.inputs, p.outputs);
            for i in &p.code {
                let operands: Vec<String> = i.operands.iter()
                    .map(|o| format!("{:?}{:?} mask {} swizzle {:?}", o.file, o.index.iter().map(|x| x.offset).collect::<Vec<_>>(), o.mask, o.swizzle))
                    .collect();
                eprintln!("  {} ({:#x}) {} {:?}", i.op, i.token, operands.join(", "), i.rest);
            }
        }
        // Simple geometry shaders are joined with a vertex shader later.
        if !matches!(stage, Stage::Geometry | Stage::Hull | Stage::Domain) {
            once(format!("{stage:?} shaders are not supported, what they draw is missing"));
        }
    }
    shader.give_to(out);
    S_OK
}
macro_rules! create_shaders {
    ($($name:ident $stage:ident),*) => {$(
        pub unsafe extern "win64" fn $name(
            this: This<Device>, code: *const u8, len: usize, _linkage: usize, out: *mut usize,
        ) -> Hresult {
            create_shader(this, Stage::$stage, code, len, out)
        }
    )*};
}
// parameters: 5 CreateVertexShader CreatePixelShader CreateGeometryShader CreateHullShader CreateDomainShader
// parameters: 5 CreateComputeShader
create_shaders!(CreateVertexShader Vertex, CreatePixelShader Pixel, CreateGeometryShader Geometry, CreateHullShader Hull,
    CreateDomainShader Domain, CreateComputeShader Compute);

/// D3D11_SO_DECLARATION_ENTRY
#[repr(C)]
pub struct StreamDecl {
    pub stream: u32,
    pub name: *const c_char,
    pub index: u32,
    pub start: u8,
    pub count: u8,
    pub buffer: u8,
}
narrow::shape!(StreamDecl { stream: u32, name: *const c_char, index: u32, start: u8, count: u8, buffer: u8 });
/// A null geometry shader that writes the outputs of the vertex shader to buffers.
pub unsafe extern "win64" fn CreateGeometryShaderWithStreamOutput(
    this: This<Device>, p: *const u8, len: usize, decl: narrow::List<StreamDecl>, count: u32, strides: *const u32,
    stride_count: u32, rasterized: u32, _linkage: usize, out: *mut usize,
) -> Hresult {
    if count > 128 || stride_count > 4 || decl.is_null() && count != 0 || strides.is_null() && stride_count != 0 {
        return E_INVALIDARG;
    }
    let strides = if stride_count == 0 { &[] } else { std::slice::from_raw_parts(strides, stride_count as usize) };
    create_stream_output(&this.object(), p, len, &decl.to_vec(count as usize), strides, rasterized, out)
}
/// The same for both versions of Direct3D that have it. There are at most four strides.
pub unsafe fn create_stream_output(
    device: &Ref<Device>, p: *const u8, len: usize, decl: &[StreamDecl], strides: &[u32], rasterized: u32, out: *mut usize,
) -> Hresult {
    const NO_RASTERIZED_STREAM: u32 = 0xffff_ffff;
    let Some(bytes) = code(p, len) else { return E_INVALIDARG };
    let mut code = Arc::new(Code::new(Stage::Geometry, None));
    if dxbc::part(bytes, b"SHEX").or_else(|| dxbc::part(bytes, b"SHDR")).is_some() {
        match dxbc::parse(bytes) {
            Ok(shader) if shader.stage == Stage::Vertex => {}
            Ok(shader) if shader.stage == Stage::Geometry => {
                code = Arc::new(Code::new(Stage::Geometry, Some(Program::Tokens(shader))));
            }
            Ok(_) => {
                once("stream output from this shader stage is not supported".into());
                return E_NOTIMPL;
            }
            Err(e) => {
                once(format!("a shader cannot be read: {e}"));
                return E_INVALIDARG;
            }
        }
    } else if dxbc::part(bytes, b"OSGN").is_none() {
        return E_INVALIDARG;
    }
    let draws = match rasterized {
        0 => true,
        NO_RASTERIZED_STREAM => false,
        _ => return E_INVALIDARG,
    };
    let mut entries = Vec::new();
    for e in decl {
        let (start, count, buffer) = (e.start as u32, e.count as u32, e.buffer as u32);
        if e.name.is_null() || e.stream >= 4 || buffer >= 4 || buffer as usize >= strides.len()
            || start + count > 4 || count == 0
        {
            return E_INVALIDARG;
        }
        let name = CStr::from_ptr(e.name).to_string_lossy().into_owned();
        entries.push(StreamEntry {
            name, index: e.index, stream: e.stream, start, count, buffer,
        });
    }
    let mut all_strides = [0; 4];
    all_strides[..strides.len()].copy_from_slice(strides);
    if out.is_null() {
        return S_FALSE;
    }
    let shader = Ref::new(Shader {
        owner: Owner::new(device),
        id: new_id(),
        stage: Stage::Geometry,
        code,
        streams: Some(Arc::new(StreamOutput { entries, strides: all_strides, draws })),
        hull: None,
    });
    shader.give_to(out);
    S_OK
}

// --- Input layouts ---

#[derive(Clone, Debug)]
pub struct Attribute {
    name: String,
    index: u32,
    /// DXGI_FORMAT
    dxgi: u32,
    pub format: Format,
    pub slot: u32,
    pub offset: u32,
    pub per_instance: bool,
    pub step: u32,
}
pub struct InputLayout {
    owner: Owner,
    pub id: u64,
    pub attributes: Arc<Vec<Attribute>>,
}
impl Class for InputLayout {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(InputLayout, "ID3D11InputLayout"; [ID3D11_INPUT_LAYOUT, ID3D11_DEVICE_CHILD] {
            (get_device::<InputLayout>) (get_private::<InputLayout>) (set_private::<InputLayout>)
            (set_private_interface::<InputLayout>)
        }
        [ten::ID3D10_INPUT_LAYOUT, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<InputLayout>) (get_private::<InputLayout>) (set_private::<InputLayout>)
            (set_private_interface::<InputLayout>)
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl InputLayout {
    pub fn from_attributes(device: &Ref<Device>, attributes: Vec<Attribute>) -> Ref<InputLayout> {
        Ref::new(InputLayout { owner: Owner::new(device), id: new_id(), attributes: Arc::new(attributes) })
    }
}
impl Attribute {
    /// None if vertices cannot have this format.
    pub fn new(name: &str, index: u32, dxgi: u32, slot: u32, offset: u32, step: Option<u32>) -> Option<Attribute> {
        let format = format(dxgi).filter(|f| f.vertex != 0)?;
        Some(Attribute {
            name: name.into(), index, dxgi, format, slot, offset, per_instance: step.is_some(), step: step.unwrap_or(0),
        })
    }
    pub fn hash_layout(&self, key: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (&self.name, self.index, self.dxgi, self.slot, self.offset, self.per_instance, self.step).hash(key);
    }
    /// Whether this is what a shader calls `e`.
    pub fn is(&self, e: &Element) -> bool {
        self.name == e.name && self.index == e.index
    }
}
/// D3D11_INPUT_ELEMENT_DESC and D3D12_INPUT_ELEMENT_DESC
#[repr(C)]
pub struct InputElement {
    name: *const c_char,
    index: u32,
    format: u32,
    slot: u32,
    offset: u32,
    per_instance: u32,
    step: u32,
}
narrow::shape!(InputElement { name: *const c_char, index: u32, format: u32, slot: u32, offset: u32, per_instance: u32,
    step: u32 });
/// Reads the description of an input layout. None if something in it is wrong.
pub unsafe fn attributes(elements: narrow::List<InputElement>, count: u32) -> Option<Vec<Attribute>> {
    if count > 32 || (count != 0 && elements.is_null()) {
        return None;
    }
    let mut ends = [0; 32];
    let mut attributes = Vec::new();
    for i in 0..count as usize {
        let e = elements.get(i);
        let Some(format) = format(e.format).filter(|f| f.vertex != 0) else {
            once(format!("vertices with the format {} are not supported", e.format));
            return None;
        };
        if e.name.is_null() || e.slot >= 32 {
            return None;
        }
        const APPEND: u32 = u32::MAX;
        let end = &mut ends[e.slot as usize];
        let offset = if e.offset == APPEND { u32::next_multiple_of(*end, format.bytes.min(4)) } else { e.offset };
        *end = offset + format.bytes;
        attributes.push(Attribute {
            name: CStr::from_ptr(e.name).to_string_lossy().to_uppercase(),
            index: e.index,
            dxgi: e.format,
            format,
            slot: e.slot,
            offset,
            per_instance: e.per_instance != 0,
            step: e.step,
        });
    }
    Some(attributes)
}
pub unsafe extern "win64" fn CreateInputLayout(
    this: This<Device>, elements: narrow::List<InputElement>, count: u32, code_: *const u8, len: usize, out: *mut usize,
) -> Hresult {
    let Some(code) = code(code_, len) else { return E_INVALIDARG };
    let Ok(inputs) = dxbc::inputs(code) else { return E_INVALIDARG };
    let Some(attributes) = attributes(elements, count) else { return E_INVALIDARG };
    let layout = InputLayout { owner: Owner::new(&this.object()), id: new_id(), attributes: Arc::new(attributes) };
    let is_complete = inputs.iter().all(|e| e.system != 0 || layout.attributes.iter().any(|a| a.is(e)));
    if !is_complete {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    Ref::new(layout).give_to(out);
    S_OK
}

// --- Blending ---

/// D3D11_RENDER_TARGET_BLEND_DESC1
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TargetBlend {
    pub enabled: i32,
    pub logic: i32,
    /// Source, target and operation, for colors and for alpha.
    pub color: [u32; 3],
    pub alpha: [u32; 3],
    pub logic_op: u32,
    pub mask: u8,
}
impl TargetBlend {
    pub const DEFAULT: TargetBlend =
        TargetBlend { enabled: 0, logic: 0, color: [2, 1, 1], alpha: [2, 1, 1], logic_op: 5, mask: 15 };
}
/// D3D11_RENDER_TARGET_BLEND_DESC
#[repr(C)]
#[derive(Clone, Copy)]
struct TargetBlend0 {
    enabled: i32,
    color: [u32; 3],
    alpha: [u32; 3],
    mask: u8,
}
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlendDesc<T> {
    pub alpha_to_coverage: i32,
    pub independent: i32,
    pub targets: [T; 8],
}
narrow::same!(BlendDesc<TargetBlend0>, BlendDesc<TargetBlend>);
pub struct Blend {
    owner: Option<Owner>,
    pub id: u64,
    pub desc: BlendDesc<TargetBlend>,
    /// The second output of the pixel shader takes part.
    pub dual_source: bool,
}
impl HasOwner for Blend {
    fn owner(&self) -> &Owner {
        self.owner.as_ref().unwrap()
    }
}
impl Class for Blend {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Blend, "ID3D11BlendState"; [ID3D11_BLEND_STATE, ID3D11_BLEND_STATE1, ID3D11_DEVICE_CHILD] {
            (get_device::<Blend>) (get_private::<Blend>) (set_private::<Blend>) (set_private_interface::<Blend>)
            GetBlendDesc GetBlendDesc1
        }
        [ten::ID3D10_BLEND_STATE, ten::ID3D10_BLEND_STATE1, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<Blend>) (get_private::<Blend>) (set_private::<Blend>) (set_private_interface::<Blend>)
            (ten::GetBlendDesc10) GetBlendDesc
        })
    }
    fn used(&self, yes: bool) {
        self.owner().used(yes);
    }
}
impl Blend {
    fn new(owner: Option<Owner>, desc: BlendDesc<TargetBlend>) -> Blend {
        Blend { owner, id: desc.id(), desc, dual_source: desc.is_dual_source() }
    }
    /// What counts if the program has set none.
    pub fn default() -> &'static Blend {
        static DEFAULT: OnceLock<Blend> = OnceLock::new();
        DEFAULT.get_or_init(|| {
            Blend::new(None, BlendDesc { alpha_to_coverage: 0, independent: 0, targets: [TargetBlend::DEFAULT; 8] })
        })
    }
}
impl BlendDesc<TargetBlend> {
    /// Equal states have equal numbers. Some programs (those with OGRE, for example) make the same state
    /// again for nearly every drawing, and each new number would mean a new pipeline to wait for.
    fn id(&self) -> u64 {
        static KNOWN: OnceLock<Mutex<Map<BlendDesc<TargetBlend>, u64>>> = OnceLock::new();
        let mut same = *self;
        same.independent = (self.independent != 0) as i32;
        same.alpha_to_coverage = (self.alpha_to_coverage != 0) as i32;
        // What is not used may be uninitialized.
        same.targets = std::array::from_fn(|i| match *self.target(i) {
            t if t.enabled == 0 => TargetBlend { mask: t.mask, ..TargetBlend::DEFAULT },
            t => TargetBlend { enabled: 1, logic: 0, logic_op: TargetBlend::DEFAULT.logic_op, ..t },
        });
        *KNOWN.get_or_init(Default::default).lock().unwrap().entry(same).or_insert_with(new_id)
    }
    pub fn is_dual_source(&self) -> bool {
        const SECOND_SOURCE: std::ops::RangeInclusive<u32> = 16..=19;
        let first = &self.targets[0];
        let factors = [first.color[0], first.color[1], first.alpha[0], first.alpha[1]];
        first.enabled != 0 && factors.iter().any(|f| SECOND_SOURCE.contains(f))
    }
    pub fn target(&self, i: usize) -> &TargetBlend {
        &self.targets[if self.independent != 0 { i } else { 0 }]
    }
}
unsafe extern "win64" fn GetBlendDesc(this: This<Blend>, out: *mut BlendDesc<TargetBlend0>) {
    let d = &this.desc;
    let targets = d.targets.map(|t| TargetBlend0 { enabled: t.enabled, color: t.color, alpha: t.alpha, mask: t.mask });
    out.write(BlendDesc { alpha_to_coverage: d.alpha_to_coverage, independent: d.independent, targets });
}
unsafe extern "win64" fn GetBlendDesc1(this: This<Blend>, out: *mut BlendDesc<TargetBlend>) {
    out.write(this.desc);
}
pub unsafe extern "win64" fn CreateBlendState1(
    this: This<Device>, desc: *const BlendDesc<TargetBlend>, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let desc = *desc;
    if desc.targets[0].logic != 0 {
        once("logical operations of blending are not supported".into());
        return E_INVALIDARG;
    }
    let bad = |t: &TargetBlend| {
        let factor = |f: u32| (1..=19).contains(&f) && !(12..=13).contains(&f);
        let part = |p: &[u32; 3]| factor(p[0]) && factor(p[1]) && (1..=5).contains(&p[2]);
        t.enabled != 0 && !(part(&t.color) && part(&t.alpha))
    };
    if desc.targets[..if desc.independent != 0 { 8 } else { 1 }].iter().any(bad) {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    Ref::new(Blend::new(Some(Owner::new(&this.object())), desc)).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn CreateBlendState(this: This<Device>, desc: *const u32, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let d = &*(desc as *const BlendDesc<TargetBlend0>);
    // Without independent blending the program may leave the rest uninitialized, which is fine for numbers.
    let targets = d.targets.map(|t| TargetBlend {
        enabled: t.enabled, color: t.color, alpha: t.alpha, mask: t.mask, ..TargetBlend::DEFAULT
    });
    let all = BlendDesc { alpha_to_coverage: d.alpha_to_coverage, independent: d.independent, targets };
    CreateBlendState1(this, &all, out)
}

/// The objects of Metal for states that programs have asked for. There is only one graphics card.
type Known<K> = OnceLock<Mutex<Map<K, Obj>>>;
fn known<K: Eq + Hash>(known: &Known<K>, key: K, make: impl FnOnce() -> Option<Obj>) -> Option<Obj> {
    let mut known = known.get_or_init(Default::default).lock().unwrap();
    if let Some(object) = known.get(&key) {
        return Some(object.clone());
    }
    let object = make()?;
    known.insert(key, object.clone());
    Some(object)
}

// --- Depth and stencil ---

/// D3D11_DEPTH_STENCIL_DESC
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepthDesc {
    pub enabled: i32,
    pub writes: u32,
    pub compare: u32,
    pub stencil: i32,
    pub read_mask: u8,
    pub write_mask: u8,
    /// Operations for fail, depth fail and pass, and the comparison. Front faces come first.
    pub faces: [[u32; 4]; 2],
}
narrow::same!(DepthDesc);
pub struct Depth {
    owner: Owner,
    desc: DepthDesc,
    pub object: Obj,
}
impl Class for Depth {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Depth, "ID3D11DepthStencilState"; [ID3D11_DEPTH_STENCIL_STATE, ID3D11_DEVICE_CHILD] {
            (get_device::<Depth>) (get_private::<Depth>) (set_private::<Depth>) (set_private_interface::<Depth>)
            GetDepthDesc
        }
        [ten::ID3D10_DEPTH_STENCIL_STATE, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<Depth>) (get_private::<Depth>) (set_private::<Depth>) (set_private_interface::<Depth>)
            GetDepthDesc
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Depth {
    /// Whether what is drawn can be behind something, or can hide something itself. Objects of a scene
    /// do. What covers the picture, like an interface or an effect, does not.
    pub fn is_for_objects(&self) -> bool {
        const ALWAYS: u32 = 8;
        self.desc.enabled != 0 && (self.desc.compare != ALWAYS || self.desc.writes != 0)
    }
}
unsafe extern "win64" fn GetDepthDesc(this: This<Depth>, out: *mut DepthDesc) {
    out.write(this.desc);
}
impl DepthDesc {
    pub const DEFAULT: DepthDesc = DepthDesc {
        enabled: 1, writes: 1, compare: 2, stencil: 0, read_mask: 255, write_mask: 255, faces: [[1, 1, 1, 8]; 2],
    };
    /// Neither tests nor writes.
    pub const OFF: DepthDesc = DepthDesc { enabled: 0, ..DepthDesc::DEFAULT };
    /// Whether the depth or the stencil takes part in drawing.
    pub fn uses_depth(&self) -> bool {
        self.enabled != 0 || self.stencil != 0
    }
    /// From D3D12_DEPTH_STENCIL_DESC2, whose faces have masks of their own. We only have one mask.
    pub fn from_second(words: &[u32; 15]) -> DepthDesc {
        let [enabled, writes, compare, stencil, a, b, c, d, masks, e, f, g, h, ..] = *words;
        let [read_mask, write_mask, ..] = masks.to_le_bytes();
        DepthDesc {
            enabled: enabled as i32, writes, compare, stencil: stencil as i32, read_mask, write_mask,
            faces: [[a, b, c, d], [e, f, g, h]],
        }
    }
    pub fn is_valid(&self) -> bool {
        let ok = |n: u32| (1..=8).contains(&n);
        (self.enabled == 0 || ok(self.compare)) && (self.stencil == 0 || self.faces.as_flattened().iter().all(|n| ok(*n)))
    }
    /// Equal states share an object, see `BlendDesc::id`.
    pub fn object(&self, device: Id) -> Option<Obj> {
        static KNOWN: Known<DepthDesc> = OnceLock::new();
        let mut same = *self;
        // What is not used may be uninitialized.
        (same.enabled, same.stencil) = ((self.enabled != 0) as i32, (self.stencil != 0) as i32);
        if same.enabled == 0 {
            (same.writes, same.compare) = (1, 1);
        }
        if same.stencil == 0 {
            (same.read_mask, same.write_mask, same.faces) = (255, 255, DepthDesc::DEFAULT.faces);
        }
        known(&KNOWN, same, || same.new_object(device))
    }
    /// The numbers of Metal are the same, but start from 0.
    fn new_object(&self, device: Id) -> Option<Obj> {
        let _pool = Pool::new();
        let d = metal::new(c"MTLDepthStencilDescriptor");
        if self.enabled != 0 {
            msg!(d.0, "setDepthCompareFunction:", self.compare as usize - 1 => usize; ());
            msg!(d.0, "setDepthWriteEnabled:", self.writes != 0 => bool; ());
        }
        if self.stencil != 0 {
            for (i, face) in self.faces.iter().enumerate() {
                let s = metal::new(c"MTLStencilDescriptor");
                msg!(s.0, "setStencilFailureOperation:", face[0] as usize - 1 => usize; ());
                msg!(s.0, "setDepthFailureOperation:", face[1] as usize - 1 => usize; ());
                msg!(s.0, "setDepthStencilPassOperation:", face[2] as usize - 1 => usize; ());
                msg!(s.0, "setStencilCompareFunction:", face[3] as usize - 1 => usize; ());
                msg!(s.0, "setReadMask:", self.read_mask.into() => u32; ());
                msg!(s.0, "setWriteMask:", self.write_mask.into() => u32; ());
                if i == 0 {
                    msg!(d.0, "setFrontFaceStencil:", s.0 => Id; ());
                } else {
                    msg!(d.0, "setBackFaceStencil:", s.0 => Id; ());
                }
            }
        }
        Obj::owned(msg!(device, "newDepthStencilStateWithDescriptor:", d.0 => Id; Id))
    }
}
pub unsafe extern "win64" fn CreateDepthStencilState(this: This<Device>, desc: *const DepthDesc, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let desc = *desc;
    if !desc.is_valid() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let device = this.object();
    let Some(object) = desc.object(device.gpu.device) else { return E_FAIL };
    Ref::new(Depth { owner: Owner::new(&device), desc, object }).give_to(out);
    S_OK
}

// --- Rasterizer ---

/// D3D11_RASTERIZER_DESC1, which has one more field than the older one.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterDesc {
    pub fill: u32,
    pub cull: u32,
    pub front_counter_clockwise: i32,
    pub bias: i32,
    pub bias_clamp: f32,
    pub slope_bias: f32,
    pub depth_clip: i32,
    pub scissor: i32,
    pub multisample: i32,
    pub smooth_lines: i32,
    pub forced_samples: u32,
}
narrow::same!(RasterDesc);
impl RasterDesc {
    pub const DEFAULT: RasterDesc = RasterDesc {
        fill: 3, cull: 3, front_counter_clockwise: 0, bias: 0, bias_clamp: 0.0, slope_bias: 0.0, depth_clip: 1,
        scissor: 0, multisample: 0, smooth_lines: 0, forced_samples: 0,
    };
}
pub struct Raster {
    owner: Owner,
    pub desc: RasterDesc,
}
impl Class for Raster {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Raster, "ID3D11RasterizerState"; [ID3D11_RASTERIZER_STATE, ID3D11_RASTERIZER_STATE1, ID3D11_DEVICE_CHILD] {
            (get_device::<Raster>) (get_private::<Raster>) (set_private::<Raster>) (set_private_interface::<Raster>)
            GetRasterDesc GetRasterDesc1
        }
        [ten::ID3D10_RASTERIZER_STATE, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<Raster>) (get_private::<Raster>) (set_private::<Raster>) (set_private_interface::<Raster>)
            GetRasterDesc
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
unsafe extern "win64" fn GetRasterDesc(this: This<Raster>, out: *mut u8) {
    std::ptr::copy_nonoverlapping(&this.desc as *const _ as *const u8, out, size_of::<RasterDesc>() - 4);
}
unsafe extern "win64" fn GetRasterDesc1(this: This<Raster>, out: *mut RasterDesc) {
    out.write(this.desc);
}
pub unsafe extern "win64" fn CreateRasterizerState1(this: This<Device>, desc: *const RasterDesc, out: *mut usize) -> Hresult {
    if desc.is_null() || !(2..=3).contains(&(*desc).fill) || !(1..=3).contains(&(*desc).cull) {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    Ref::new(Raster { owner: Owner::new(&this.object()), desc: *desc }).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn CreateRasterizerState(this: This<Device>, desc: *const u8, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let mut all = RasterDesc::DEFAULT;
    std::ptr::copy_nonoverlapping(desc, &mut all as *mut _ as *mut u8, size_of::<RasterDesc>() - 4);
    CreateRasterizerState1(this, &all, out)
}

// --- Samplers ---

/// D3D11_SAMPLER_DESC
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SamplerDesc {
    pub filter: u32,
    pub address: [u32; 3],
    pub bias: f32,
    pub anisotropy: u32,
    pub compare: u32,
    pub border: [f32; 4],
    pub min_lod: f32,
    pub max_lod: f32,
}
narrow::same!(SamplerDesc);
impl SamplerDesc {
    pub fn is_valid(&self) -> bool {
        const COMPARES: u32 = 0x80;
        self.address.iter().all(|a| (1..=5).contains(a)) && (self.filter & COMPARES == 0 || (1..=8).contains(&self.compare))
    }
}
pub struct Sampler {
    owner: Owner,
    desc: SamplerDesc,
    pub object: Obj,
}
impl Class for Sampler {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Sampler, "ID3D11SamplerState"; [ID3D11_SAMPLER_STATE, ID3D11_DEVICE_CHILD] {
            (get_device::<Sampler>) (get_private::<Sampler>) (set_private::<Sampler>) (set_private_interface::<Sampler>)
            GetSamplerDesc
        }
        [ten::ID3D10_SAMPLER_STATE, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<Sampler>) (get_private::<Sampler>) (set_private::<Sampler>) (set_private_interface::<Sampler>)
            GetSamplerDesc
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
unsafe extern "win64" fn GetSamplerDesc(this: This<Sampler>, out: *mut SamplerDesc) {
    out.write(this.desc);
}
impl SamplerDesc {
    pub const DEFAULT: SamplerDesc = SamplerDesc {
        filter: 0x15, address: [3; 3], bias: 0.0, anisotropy: 1, compare: 1, border: [1.0; 4],
        min_lod: -f32::MAX, max_lod: f32::MAX,
    };
    /// Equal states share an object, see `BlendDesc::id`.
    pub fn object(&self, device: Id) -> Option<Obj> {
        static KNOWN: Known<[u32; 13]> = OnceLock::new();
        let [x, y, z] = self.address;
        let [r, g, b, a] = self.border.map(f32::to_bits);
        let (low, high) = (self.min_lod.to_bits(), self.max_lod.to_bits());
        let key = [self.filter, x, y, z, self.bias.to_bits(), self.anisotropy, self.compare, r, g, b, a, low, high];
        known(&KNOWN, key, || self.new_object(device))
    }
    fn new_object(&self, device: Id) -> Option<Obj> {
        let _pool = Pool::new();
        const ANISOTROPIC: u32 = 0x40;
        const COMPARES: u32 = 0x80;
        const LINEAR: usize = 1;
        let has = |bit: u32| (self.filter & bit != 0) as usize * LINEAR;
        let d = metal::new(c"MTLSamplerDescriptor");
        // Shaders of model 6 may take it out of memory.
        msg!(d.0, "setSupportArgumentBuffers:", true => bool; ());
        msg!(d.0, "setMinFilter:", has(0x10) => usize; ());
        msg!(d.0, "setMagFilter:", has(4) => usize; ());
        msg!(d.0, "setMipFilter:", 1 + has(1) => usize; ());
        if self.filter & ANISOTROPIC != 0 {
            msg!(d.0, "setMaxAnisotropy:", self.anisotropy.clamp(1, 16) as usize => usize; ());
        }
        // Wrap, mirror, clamp, border, mirror once.
        let address = self.address.map(|a| [2, 3, 0, 5, 1][a as usize - 1]);
        msg!(d.0, "setSAddressMode:", address[0] => usize; ());
        msg!(d.0, "setTAddressMode:", address[1] => usize; ());
        msg!(d.0, "setRAddressMode:", address[2] => usize; ());
        // Metal only has transparent black, black and white.
        let border = match self.border {
            [r, g, b, _] if r + g + b > 1.5 => 2,
            [.., a] if a > 0.5 => 1,
            _ => 0,
        };
        msg!(d.0, "setBorderColor:", border => usize; ());
        if self.filter & COMPARES != 0 {
            msg!(d.0, "setCompareFunction:", self.compare as usize - 1 => usize; ());
        }
        let lod = |x: f32| x.clamp(0.0, 1000.0);
        msg!(d.0, "setLodMinClamp:", lod(self.min_lod) => f32; ());
        msg!(d.0, "setLodMaxClamp:", lod(self.max_lod).max(lod(self.min_lod)) => f32; ());
        if self.bias != 0.0 {
            // Older versions of macOS cannot do it.
            let selector = unsafe { metal::sel_registerName(c"setLodBias:".as_ptr()) };
            if msg!(d.0, "respondsToSelector:", selector => *const std::ffi::c_void; bool) {
                msg!(d.0, "setLodBias:", self.bias => f32; ());
            }
        }
        Obj::owned(msg!(device, "newSamplerStateWithDescriptor:", d.0 => Id; Id))
    }
}
pub unsafe extern "win64" fn CreateSamplerState(this: This<Device>, desc: *const SamplerDesc, out: *mut usize) -> Hresult {
    if desc.is_null() || !(*desc).is_valid() {
        return E_INVALIDARG;
    }
    let desc = *desc;
    if out.is_null() {
        return S_FALSE;
    }
    let device = this.object();
    let Some(object) = desc.object(device.gpu.device) else { return E_FAIL };
    Ref::new(Sampler { owner: Owner::new(&device), desc, object }).give_to(out);
    S_OK
}

// --- Queries ---

pub mod query_kind {
    pub const EVENT: u32 = 0;
    pub const OCCLUSION: u32 = 1;
    pub const TIMESTAMP: u32 = 2;
    pub const TIMESTAMP_DISJOINT: u32 = 3;
    pub const PIPELINE: u32 = 4;
    pub const OCCLUSION_PREDICATE: u32 = 5;
    pub const SO_STATISTICS: u32 = 6;
    pub const SO_OVERFLOW_PREDICATE: u32 = 7;
    pub const SO_STATISTICS_STREAM0: u32 = 8;
    pub const SO_OVERFLOW_PREDICATE_STREAM0: u32 = 9;
    /// The queries of streams 1 to 3, which this implementation does not have.
    pub fn is_stream(kind: u32) -> bool {
        (SO_STATISTICS..=15).contains(&kind)
    }
    pub fn is_stream_statistics(kind: u32) -> bool {
        matches!(kind, SO_STATISTICS | SO_STATISTICS_STREAM0 | 10 | 12 | 14)
    }
    pub fn is_stream_overflow(kind: u32) -> bool {
        matches!(kind, SO_OVERFLOW_PREDICATE | SO_OVERFLOW_PREDICATE_STREAM0 | 11 | 13 | 15)
    }
}
#[derive(Default)]
pub struct Answer {
    /// The command buffer to wait for, or 0 if the query has not ended.
    pub serial: u64,
    /// Where the graphics card writes the number of samples of each render pass.
    pub counts: Vec<Memory>,
    /// The command buffer, for its time.
    pub commands: Option<Obj>,
    /// Primitives that stream output wrote, and primitives it was asked to write.
    pub so_written: u64,
    pub so_needed: u64,
    pub so_overflow: bool,
    /// The statistics of the pipeline: what is known, and what only the graphics card knows.
    pub numbers: statistics::Numbers,
    pub later: Vec<statistics::Later>,
}
pub struct Query {
    owner: Owner,
    pub kind: u32,
    flags: u32,
    pub answer: Mutex<Answer>,
}
impl Class for Query {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Query, "ID3D11Query"; [ID3D11_QUERY, ID3D11_PREDICATE, ID3D11_ASYNCHRONOUS, ID3D11_DEVICE_CHILD] {
            (get_device::<Query>) (get_private::<Query>) (set_private::<Query>) (set_private_interface::<Query>)
            GetDataSize GetQueryDesc
        }
        [ten::ID3D10_QUERY, ten::ID3D10_PREDICATE, ten::ID3D10_ASYNCHRONOUS, ten::ID3D10_DEVICE_CHILD] {
            (ten::GetDevice10::<Query>) (get_private::<Query>) (set_private::<Query>) (set_private_interface::<Query>)
            (ten::Begin10) (ten::End10) (ten::GetData10) GetDataSize GetQueryDesc
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Query {
    pub fn size(&self) -> u32 {
        use query_kind::*;
        match self.kind {
            EVENT | OCCLUSION_PREDICATE => 4,
            OCCLUSION | TIMESTAMP => 8,
            TIMESTAMP_DISJOINT => 16,
            6 | 8 | 10 | 12 => 16,
            7 | 9 | 11 | 13 | 15 => 4,
            // Direct3D 10 knows no hull, domain and compute shaders.
            _ if self.owner.device().is_ten => 64,
            _ => 88,
        }
    }
    pub fn counts_samples(&self) -> bool {
        matches!(self.kind, query_kind::OCCLUSION | query_kind::OCCLUSION_PREDICATE | query_kind::PIPELINE)
    }
    pub fn tracks_stream(&self) -> bool {
        query_kind::is_stream(self.kind)
    }
}
unsafe extern "win64" fn GetDataSize(this: This<Query>) -> u32 {
    this.size()
}
unsafe extern "win64" fn GetQueryDesc(this: This<Query>, out: *mut [u32; 2]) {
    *out = [this.kind, this.flags];
}
pub unsafe extern "win64" fn CreateQuery(this: This<Device>, desc: *const [u32; 2], out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let [kind, flags] = *desc;
    if kind > 5 && !query_kind::is_stream(kind) {
        once(format!("queries of the kind {kind} are not supported"));
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    Ref::new(Query { owner: Owner::new(&this.object()), kind, flags, answer: Mutex::default() }).give_to(out);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Programs make the same states again in each frame, and a new object of Metal takes long.
    #[test]
    fn equal_states_share_an_object() {
        let Some(device) = metal::device() else { return };
        let sampler = |desc: SamplerDesc| desc.object(device).unwrap().0;
        let linear = SamplerDesc::DEFAULT;
        assert_eq!(sampler(linear), sampler(linear));
        assert_ne!(sampler(linear), sampler(SamplerDesc { address: [1; 3], ..linear }));
        let depth = |desc: DepthDesc| desc.object(device).unwrap().0;
        let unused = DepthDesc { faces: [[77; 4]; 2], read_mask: 3, ..DepthDesc::DEFAULT };
        assert_eq!(depth(DepthDesc::DEFAULT), depth(unused));
        assert_ne!(depth(DepthDesc::DEFAULT), depth(DepthDesc { compare: 4, ..DepthDesc::DEFAULT }));
        let replaces = DepthDesc { stencil: 1, faces: [[1, 1, 3, 8]; 2], ..DepthDesc::DEFAULT };
        assert_ne!(depth(DepthDesc::DEFAULT), depth(replaces));
    }

    /// What a blend state does not use makes no difference, and everything else does.
    #[test]
    fn equal_blend_states_have_equal_numbers() {
        let on = TargetBlend { enabled: 1, color: [5, 6, 1], ..TargetBlend::DEFAULT };
        let desc = BlendDesc { alpha_to_coverage: 0, independent: 0, targets: [on; 8] };
        let mut other = desc;
        other.targets[3] = TargetBlend { color: [77, 0, 9], ..on };
        assert_eq!(desc.id(), other.id());
        other.independent = 1;
        assert_ne!(desc.id(), other.id());
        other = desc;
        other.targets[0].mask = 7;
        assert_ne!(desc.id(), other.id());
    }

    /// Thousands of shaders would otherwise fill the memory. What needs the program later still gets it.
    #[test]
    fn compiled_shaders_keep_only_their_bytes() {
        let text = b"float4 main(float4 p : POSITION) : SV_Position { return p * 2; }";
        let request = crate::hlsl::Request {
            text, name: "test.hlsl", macros: Vec::new(), entry: "main", target: "vs_5_0", flags: 0, effect_flags: 0,
        };
        let bytes = crate::hlsl::compile(&request, &mut |_, _, _| None).unwrap();
        let code = Code::from_bytes(Stage::Vertex, Program::read(&bytes).unwrap(), &bytes);
        let is_parsed = || code.source.as_ref().unwrap().parsed.lock().unwrap().is_some();
        assert!(!is_parsed());
        assert!(code.compiled(Role::Usual).is_some());
        assert!(!is_parsed());
        assert_eq!((code.registers(), code.place_component("sv_position", 0, 2)), ([1, 1], Some(2)));
        assert!(is_parsed());
    }
}
