//! Pipeline states.
use super::memory::has_mesh_shaders;
use super::root::{self, new_root_signature, Register, RootSignature, Source};
use super::*;
use crate::context::{describe_vertices, new_pipeline, PipelineKey, Recipe, TARGETS, VERTEX_BUFFERS};
use crate::dxbc::{Gs, Stage};
use crate::dxil::Class as Chosen;
use crate::format::{self, format};
use crate::metal::{self, Id, Obj};
use crate::dxil::Patch;
use crate::msl::{Kind, Memory, Role};
use crate::once;
use crate::state::*;
use crate::work::{self, Later};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

const ID3D12_PIPELINE_STATE: Guid = guid(0x765a30f3, 0xf624, 0x4c6f, 0xa828_ace948622445);
const ID3D12_PIPELINE_LIBRARY: Guid = guid(0xc64226a8, 0x9201, 0x46af, 0xb4cc_53fb9ff7414f);
const ID3D12_PIPELINE_LIBRARY1: Guid = guid(0x80eabf42, 0x2568, 0x4e5e, 0xbd82_c37f86961dc3);

/// A shader, and where it finds each of its bindings.
pub struct Part {
    pub code: Arc<Code>,
    role: Role,
    visibility: u32,
    sources: OnceLock<Vec<Option<Source>>>,
}
impl Part {
    /// The compiler starts in the background.
    fn new(code: Arc<Code>, role: Role, visibility: u32) -> Part {
        let ahead = code.clone();
        work::start(false, move || {
            ahead.compiled(role);
        });
        Part { code, role, visibility, sources: OnceLock::new() }
    }
    /// Waits until the shader is compiled.
    pub fn compiled(&self) -> Option<&Compiled> {
        self.code.compiled(self.role)
    }
    /// The D3D12_SHADER_VISIBILITY of the stage.
    pub fn visibility(&self) -> u32 {
        self.visibility
    }
    /// Whether the shader chooses descriptors itself or follows rays, so that Metal does not know
    /// what it uses.
    pub fn chooses(&self) -> bool {
        let is_choice = |b: &crate::msl::Binding| matches!(b.kind, Kind::Table(_) | Kind::Heap(_) | Kind::Scene);
        self.compiled().is_some_and(|c| c.bindings.iter().any(is_choice))
    }
    /// One for each binding of the compiled shader.
    pub fn sources(&self, compiled: &Compiled, root: &RootSignature) -> &[Option<Source>] {
        self.sources.get_or_init(|| {
            let device = root.device().get();
            compiled.bindings.iter().map(|b| {
                let kind = match b.kind {
                    Kind::Constants => Register::Constants,
                    Kind::Texture | Kind::Buffer | Kind::Scene => Register::Resource,
                    Kind::Sampler => Register::Sampler,
                    Kind::UavTexture | Kind::UavBuffer | Kind::Counter => Register::Access,
                    Kind::Table(class) => match class {
                        Chosen::Resource => Register::Resource,
                        Chosen::Access => Register::Access,
                        Chosen::Constants => Register::Constants,
                        Chosen::Sampler => Register::Sampler,
                    },
                    Kind::Sizes | Kind::Heap(_) | Kind::Memory(_) => return None,
                };
                let (register, space) = self.code.register(compiled, b.slot);
                let source = root.layout.source(&device, self.visibility, kind, register, space);
                if source.is_none() {
                    once(format!("a root signature has no {kind:?} {register} in space {space}, but a shader uses it"));
                }
                source
            }).collect()
        })
    }
}
/// The stages before the domain shader, which run as compute shaders.
pub struct Tessellation {
    pub capture: Capture,
    /// Runs once for each point of a patch.
    pub hull: Part,
    /// Runs the domain shader for each point of a patch, for vertices written to memory.
    pub domain: Option<Part>,
    /// Runs once for each patch, in model 6.
    pub constants: Option<Part>,
    /// Patch constant phases of a hull shader before model 6, with their instance counts.
    pub phases: Vec<(Part, u32)>,
    pub patch: Patch,
}
/// Buffers that get the vertices.
pub struct Streams {
    /// The vertex shader whose outputs are written, when it is not a domain shader.
    pub capture: Option<Capture>,
    /// For each buffer: the place in a captured vertex of each number, or `GAP`.
    pub words: [Vec<u32>; 4],
    /// Whether the vertices are drawn too.
    pub draws: bool,
}
impl Streams {
    pub const GAP: u32 = u32::MAX;
    unsafe fn read(d: &StreamDesc, vertex: Arc<Code>, capture: bool) -> Result<Streams, String> {
        const NOT_DRAWN: u32 = u32::MAX;
        let mut words: [Vec<u32>; 4] = Default::default();
        for i in 0..d.count as usize {
            let e = &*d.entries.add(i);
            let (first, count) = (u32::from(e.first), u32::from(e.count));
            let buffer = words.get_mut(e.buffer as usize).filter(|_| e.stream == 0 && first + count <= 4);
            let buffer = buffer.ok_or("the program describes its output badly")?;
            if e.name.is_null() {
                buffer.extend((0..count).map(|_| Streams::GAP));
                continue;
            }
            let name = std::ffi::CStr::from_ptr(e.name).to_string_lossy();
            for component in first..first + count {
                let place = vertex.place_component(&name, e.index, component)
                    .ok_or_else(|| format!("{name}{} component {component} is not an output of the last shader before", e.index))?;
                buffer.push(place);
            }
        }
        let strides = if d.strides.is_null() { &[] } else { std::slice::from_raw_parts(d.strides, d.stride_count.min(4) as usize) };
        for (buffer, stride) in words.iter_mut().zip(strides).filter(|(b, _)| !b.is_empty()) {
            buffer.resize(buffer.len().max(*stride as usize / 4), Streams::GAP);
        }
        Ok(Streams { capture: capture.then(|| Capture::new(vertex)), words, draws: d.stream != NOT_DRAWN })
    }
}
/// A geometry shader that runs as a compute shader between the vertex or domain shader and drawing.
pub struct Expansion {
    /// The vertex shader, unless a domain shader hands on the vertices.
    pub capture: Option<Capture>,
    pub part: Part,
    pub gs: Gs,
    /// Where the inputs are in the captured vertices.
    pub mapping: Vec<u32>,
    /// The register of the position, and the vertex shader that reads what it has written. None if it only writes to
    /// buffers.
    pub drawing: Option<(u32, String)>,
}
impl Expansion {
    /// `before` is the vertex shader or the domain shader.
    fn new(before: &Arc<Code>, geometry: Arc<Code>, after_domain: bool, draws: bool) -> Result<Expansion, String> {
        let gs = geometry.geometry().ok_or("a geometry shader does not describe itself")?;
        if gs.input_vertices().is_none() || gs.index_region().is_none_or(|n| n == 0) || !(1..=32).contains(&gs.instances) {
            return Err("this geometry shader takes or makes something unknown".into());
        }
        let drawing = if draws {
            let position = geometry.place_component("SV_Position", 0, 0).ok_or("it draws without a position")?;
            Some((position / 4, geometry.output_vertex(None)?))
        } else {
            None
        };
        Ok(Expansion {
            capture: (!after_domain).then(|| Capture::new(before.clone())),
            gs,
            mapping: geometry.mapping(before),
            drawing,
            part: Part::new(geometry, Role::Usual, root::GEOMETRY),
        })
    }
}
/// A vertex shader that writes to memory.
pub struct Capture {
    pub part: Part,
    /// One pipeline for each way to read vertices.
    states: Mutex<HashMap<([u32; VERTEX_BUFFERS], Option<usize>), Option<Obj>>>,
}
impl Capture {
    fn new(vertex: Arc<Code>) -> Capture {
        Capture { part: Part::new(vertex, Role::Capture, root::VERTEX), states: Mutex::default() }
    }
    /// `indices` is a MTLIndexType.
    pub fn state(
        &self, compiled: &Compiled, attributes: &[Attribute], strides: [u32; VERTEX_BUFFERS], indices: Option<usize>,
    ) -> Option<Obj> {
        let make = || {
            // The numbers of Metal: the same for all, for each column of threads, and for each row.
            const FOR_ALL: usize = 0;
            const COLUMN: usize = 5;
            const ROW: usize = 6;
            const COLUMN_INDEXED: usize = 7;
            let device = metal::device().ok_or("no graphics card")?;
            let input = metal::new(c"MTLStageInputOutputDescriptor");
            let column = if indices.is_some() { COLUMN_INDEXED } else { COLUMN };
            describe_vertices(input.0, &self.part.code, attributes, &strides, [FOR_ALL, column, ROW])?;
            if let Some(kind) = indices {
                let binding = compiled.bindings.iter().find(|b| b.kind == Kind::Memory(Memory::Indices));
                let index = binding.ok_or("the shader has no indices")?.index;
                msg!(input.0, "setIndexType:", kind => usize; ());
                msg!(input.0, "setIndexBufferIndex:", index as usize => usize; ());
            }
            let d = metal::new(c"MTLComputePipelineDescriptor");
            msg!(d.0, "setComputeFunction:", compiled.function.0 => Id; ());
            msg!(d.0, "setStageInputDescriptor:", input.0 => Id; ());
            let mut problem: Id = std::ptr::null_mut();
            let null: Id = std::ptr::null_mut();
            Obj::owned(msg!(device, "newComputePipelineStateWithDescriptor:options:reflection:error:",
                d.0 => Id, 0 => usize, null => Id, &mut problem => *mut Id; Id))
                .ok_or_else(|| format!("Metal cannot make a pipeline for vertices: {}", metal::error(problem)))
        };
        let mut states = self.states.lock().unwrap();
        states.entry((strides, indices)).or_insert_with(|| make().map_err(once).ok()).clone()
    }
}
pub struct Graphics {
    /// The domain shader, if there is tessellation, or a mesh shader.
    pub vertex: Part,
    pub tessellation: Option<Tessellation>,
    pub is_mesh: bool,
    /// The one before a mesh shader.
    pub amplification: Option<Part>,
    pub streams: Option<Streams>,
    pub pixel: Option<Part>,
    /// One that only copies triangles becomes a part of the vertex shader.
    geometry: Option<Arc<Code>>,
    /// Any other geometry shader.
    pub expansion: Option<Expansion>,
    pub attributes: Arc<Vec<Attribute>>,
    blend: BlendDesc<TargetBlend>,
    dual_source: bool,
    pub sample_mask: u32,
    /// Samples that are not drawn, as bits.
    pub hidden: u32,
    /// How many render targets the pipeline state names.
    pub target_count: usize,
    /// The formats of the render targets that the pipeline state names.
    pub target_formats: [u32; 8],
    pub depth_format: u32,
    pub sample_count: u32,
    /// D3D12_PRIMITIVE_TOPOLOGY_TYPE of the pipeline state.
    pub topology_type: u32,
    /// Whether drawing uses the depth or the stencil.
    pub has_depth: bool,
    pub raster: RasterDesc,
    pub depth: Obj,
    /// Whether the depth bounds of the command list count.
    pub has_bounds: bool,
    /// MTLPrimitiveTopologyClass
    pub topology: usize,
    /// One for each combination of targets and vertex sizes. There is hardly ever more than one.
    made: Mutex<crate::quick::Map<PipelineKey, Arc<Later<Option<Obj>>>>>,
}
pub enum Work {
    Graphics(Box<Graphics>),
    Compute(Part),
}
pub struct Pipeline {
    device: Back<Device>,
    key: u64,
    id: u64,
    pub root: Ref<RootSignature>,
    pub work: Work,
}
impl Child for Pipeline {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Pipeline {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Pipeline, "ID3D12PipelineState";
            [ID3D12_PIPELINE_STATE, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Pipeline>) (set_private::<Pipeline>) (set_private_interface::<Pipeline>)
                (SetName::<Pipeline>) (GetDevice::<Pipeline>) GetCachedBlob
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x23c, "Pipeline state");
    }
}
/// There is nothing worth keeping, since macOS has its own cache. But programs want some bytes.
unsafe extern "win64" fn GetCachedBlob(this: This<Pipeline>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut bytes = b"gunnlod ".to_vec();
    bytes.extend(this.id.to_le_bytes());
    Ref::new(Blob(bytes)).give_to(out);
    S_OK
}

/// The portable part of the cache is a name and a fingerprint of the description.
/// Metal objects stay in memory and are rebuilt on the first load after reopening a library.
#[derive(Clone)]
struct Entry {
    key: u64,
    pipeline: Option<Ref<Pipeline>>,
}
type Entries = BTreeMap<Vec<u16>, Entry>;
pub struct Library {
    device: Back<Device>,
    entries: Mutex<Entries>,
}
impl Child for Library {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Library {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Library, "ID3D12PipelineLibrary";
            [ID3D12_PIPELINE_LIBRARY, ID3D12_PIPELINE_LIBRARY1, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Library>) (set_private::<Library>) (set_private_interface::<Library>)
                (SetName::<Library>) (GetDevice::<Library>) StorePipeline LoadGraphicsPipeline LoadComputePipeline
                GetSerializedSize Serialize LoadPipeline
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x3c7, "Pipeline library");
    }
}
unsafe fn library_name<'a>(name: *const u16) -> &'a [u16] {
    let len = (0..).take_while(|i| *name.add(*i) != 0).count();
    std::slice::from_raw_parts(name, len)
}
unsafe extern "win64" fn StorePipeline(this: This<Library>, name: *const u16, pipeline: This<Pipeline>) -> Hresult {
    let Some(pipeline) = pipeline.get() else { return E_INVALIDARG };
    if name.is_null() || pipeline.device.get() != this.device.get() {
        return E_INVALIDARG;
    }
    let mut entries = this.entries.lock().unwrap();
    let name = library_name(name);
    if entries.contains_key(name) { return E_INVALIDARG }
    entries.insert(name.to_vec(), Entry { key: pipeline.key, pipeline: Some(pipeline) });
    S_OK
}
impl Library {
    unsafe fn load(&self, name: *const u16, id: *const Guid, out: *mut usize,
        build: impl FnOnce(&Ref<Device>, &Entry) -> Result<Ref<Pipeline>, Hresult>) -> Hresult {
        let name = library_name(name);
        let entry = self.entries.lock().unwrap().get(name).cloned();
        let Some(entry) = entry else { return E_INVALIDARG };
        let Ok(pipeline) = build(&self.device.get(), &entry) else { return E_INVALIDARG };
        if entry.pipeline.is_none() {
            let mut entries = self.entries.lock().unwrap();
            let cached = entries.get_mut(name).unwrap().pipeline.get_or_insert(pipeline).clone();
            drop(entries);
            return give(cached, id, out);
        }
        give(pipeline, id, out)
    }
}
unsafe extern "win64" fn LoadGraphicsPipeline(
    this: This<Library>, name: *const u16, desc: *const GraphicsDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if name.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    this.load(name, id, out, |device, entry| graphics(device, &*desc, [Bytes::NONE; 2], false, Some(entry)))
}
unsafe extern "win64" fn LoadComputePipeline(
    this: This<Library>, name: *const u16, desc: *const ComputeDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if name.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    this.load(name, id, out, |device, entry| compute(device, &*desc, Some(entry)))
}
unsafe extern "win64" fn LoadPipeline(
    this: This<Library>, name: *const u16, desc: *const Stream, id: *const Guid, out: *mut usize,
) -> Hresult {
    if name.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if (*desc).data.is_null() { return E_INVALIDARG }
    this.load(name, id, out, |device, entry| from_stream(device, &*desc, Some(entry)))
}
const MAGIC: &[u8; 16] = b"gunnlodlibrary\0\x01";
fn library_size(entries: &Entries) -> usize {
    MAGIC.len() + 8 + entries.keys().map(|name| 12 + 2 * name.len()).sum::<usize>()
}
fn checksum(bytes: &[u8]) -> [u8; 8] {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish().to_le_bytes()
}
unsafe extern "win64" fn GetSerializedSize(this: This<Library>) -> usize {
    library_size(&this.entries.lock().unwrap())
}
unsafe extern "win64" fn Serialize(this: This<Library>, data: *mut u8, size: usize) -> Hresult {
    let entries = this.entries.lock().unwrap();
    let need = library_size(&entries);
    if data.is_null() || size < need {
        return E_INVALIDARG;
    }
    let mut bytes = Vec::with_capacity(need);
    bytes.extend(MAGIC);
    for (name, entry) in entries.iter() {
        bytes.extend((name.len() as u32).to_le_bytes());
        bytes.extend(entry.key.to_le_bytes());
        bytes.extend(name.iter().flat_map(|c| c.to_le_bytes()));
    }
    bytes.extend(checksum(&bytes));
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, need);
    S_OK
}
fn read_library(data: &[u8]) -> Option<Entries> {
    let (bytes, sum) = data.split_last_chunk::<8>()?;
    if checksum(bytes) != *sum { return None }
    let mut data = bytes.strip_prefix(MAGIC)?;
    let mut entries = Entries::new();
    while !data.is_empty() {
        let len = u32::from_le_bytes(data.split_off(..4)?.try_into().ok()?) as usize;
        let key = u64::from_le_bytes(data.split_off(..8)?.try_into().ok()?);
        let bytes = data.split_off(..2 * len)?;
        let name = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        if name.contains(&0) || entries.insert(name, Entry { key, pipeline: None }).is_some() { return None }
    }
    Some(entries)
}
pub unsafe extern "win64" fn CreatePipelineLibrary(
    this: This<Device>, data: *const u8, len: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if out.is_null() || (len != 0 && data.is_null()) {
        return E_INVALIDARG;
    }
    let entries = if len == 0 {
        Entries::new()
    } else {
        if len > isize::MAX as usize { return E_INVALIDARG }
        let Some(entries) = read_library(std::slice::from_raw_parts(data, len)) else { return E_INVALIDARG };
        entries
    };
    give(Ref::new(Library { device: Back::new(&this.object()), entries: Mutex::new(entries) }), id, out)
}

impl Graphics {
    /// The pipeline for these targets and vertices. Another thread makes it.
    pub fn made(&self, key: PipelineKey) -> Arc<Later<Option<Obj>>> {
        let mut made = self.made.lock().unwrap();
        if let Some(pipeline) = made.get(&key) {
            return pipeline.clone();
        }
        let recipe = Recipe {
            key: key.clone(),
            vertex: self.vertex.code.clone(),
            pixel: self.pixel.as_ref().map(|p| p.code.clone()),
            geometry: self.geometry.clone(),
            attributes: Some(self.attributes.clone()),
            blend: self.blend,
            dual_source: self.dual_source,
            patch: self.tessellation.as_ref().map(|t| t.patch),
            mesh: self.is_mesh.then(|| self.amplification.as_ref().map(|a| a.code.clone())),
            generated: None,
        };
        let make = move || crate::timed("a pipeline", || new_pipeline(&recipe).map_err(once).ok());
        let pipeline = Arc::new(Later::new(false, make));
        made.insert(key, pipeline.clone());
        pipeline
    }
    /// A pipeline whose vertex function reads captured 32-bit outputs from memory.
    pub fn made_generated(&self, key: PipelineKey, source: String) -> Arc<Later<Option<Obj>>> {
        let mut made = self.made.lock().unwrap();
        if let Some(pipeline) = made.get(&key) {
            return pipeline.clone();
        }
        let recipe = Recipe {
            key: key.clone(),
            vertex: self.vertex.code.clone(),
            pixel: self.pixel.as_ref().map(|p| p.code.clone()),
            geometry: None,
            attributes: None,
            blend: self.blend,
            dual_source: self.dual_source,
            patch: None,
            mesh: None,
            generated: Some(source),
        };
        let make = move || crate::timed("a pipeline", || new_pipeline(&recipe).map_err(once).ok());
        let pipeline = Arc::new(Later::new(false, make));
        made.insert(key, pipeline.clone());
        pipeline
    }
}
impl Pipeline {
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// D3D12_SHADER_BYTECODE
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    data: *const u8,
    len: usize,
}
/// D3D12_RASTERIZER_DESC
#[repr(C)]
struct RasterDesc12 {
    fill: u32,
    cull: u32,
    front_counter_clockwise: i32,
    bias: i32,
    bias_clamp: f32,
    slope_bias: f32,
    depth_clip: i32,
    multisample: i32,
    smooth_lines: i32,
    forced_samples: u32,
    conservative: u32,
}
/// D3D12_INPUT_LAYOUT_DESC
#[repr(C)]
struct Elements {
    first: *const InputElement,
    count: u32,
}
/// D3D12_SO_DECLARATION_ENTRY
#[repr(C)]
struct StreamEntry {
    stream: u32,
    name: *const std::ffi::c_char,
    index: u32,
    first: u8,
    count: u8,
    buffer: u8,
}
/// D3D12_STREAM_OUTPUT_DESC
#[repr(C)]
#[derive(Clone, Copy)]
struct StreamDesc {
    entries: *const StreamEntry,
    count: u32,
    strides: *const u32,
    stride_count: u32,
    /// The one that is drawn.
    stream: u32,
}
/// D3D12_GRAPHICS_PIPELINE_STATE_DESC
#[repr(C)]
pub struct GraphicsDesc {
    root: This<RootSignature>,
    /// Vertex, pixel, domain, hull and geometry shader.
    shaders: [Bytes; 5],
    streams: StreamDesc,
    blend: BlendDesc<TargetBlend>,
    sample_mask: u32,
    raster: RasterDesc12,
    depth: DepthDesc,
    elements: Elements,
    strip_cut: u32,
    topology: u32,
    target_count: u32,
    targets: [u32; 8],
    depth_format: u32,
    samples: [u32; 2],
    nodes: u32,
    cached: Bytes,
    flags: u32,
}
narrow::unknown!(GraphicsDesc);
/// D3D12_COMPUTE_PIPELINE_STATE_DESC
#[repr(C)]
pub struct ComputeDesc {
    root: This<RootSignature>,
    shader: Bytes,
    nodes: u32,
    cached: Bytes,
    flags: u32,
}
narrow::unknown!(ComputeDesc);

impl Bytes {
    const NONE: Bytes = Bytes { data: std::ptr::null(), len: 0 };
    unsafe fn get(&self) -> Option<&'static [u8]> {
        code(self.data, self.len)
    }
    /// The compiled shader. Its translation starts in the background.
    unsafe fn code(&self, device: &Device, stage: Stage) -> Result<Arc<Code>, Hresult> {
        let bytes = self.get().ok_or(E_INVALIDARG)?;
        device.code(bytes, || match Program::read(bytes) {
            Ok(shader) if shader.stage() == stage => Ok(Code::from_bytes(stage, shader, bytes)),
            Ok(_) => Err(E_INVALIDARG),
            Err(e) => {
                once(format!("a {stage:?} shader cannot be read: {e}"));
                Ok(Code::new(stage, None))
            }
        })
    }
}
/// The root signature that the program names, or the one in the shader.
unsafe fn root_of(device: &Ref<Device>, named: This<RootSignature>, shaders: &[Bytes]) -> Result<Ref<RootSignature>, Hresult> {
    let in_shader = || shaders.iter().filter_map(|s| s.get()).find_map(|s| new_root_signature(device, s));
    named.get().or_else(in_shader).ok_or(E_INVALIDARG)
}

/// An amplification and a mesh shader can take the place of the vertex shader and those after it.
fn cached(entry: Option<&Entry>, key: u64) -> Result<Option<Ref<Pipeline>>, Hresult> {
    match entry {
        Some(e) if e.key != key => Err(E_INVALIDARG),
        Some(e) => Ok(e.pipeline.clone()),
        None => Ok(None),
    }
}
unsafe fn graphics(device: &Ref<Device>, d: &GraphicsDesc, [amplification, mesh]: [Bytes; 2],
    has_bounds: bool, entry: Option<&Entry>) -> Result<Ref<Pipeline>, Hresult> {
    let [vertex, pixel, domain, hull, geometry] = d.shaders;
    let root = root_of(device, d.root, &[vertex, pixel, domain, hull, geometry, mesh, amplification])?;
    let attributes = attributes(d.elements.first.into(), d.elements.count).ok_or(E_INVALIDARG)?;
    // Hash the contents, never application pointers, padding or the optional driver cache.
    let mut hash = DefaultHasher::new();
    (0u8, root.layout.write(2), d.nodes, d.flags, d.topology, d.strip_cut).hash(&mut hash);
    for shader in d.shaders.into_iter().chain([amplification, mesh]) {
        shader.get().hash(&mut hash);
    }
    let r = &d.raster;
    (r.fill, r.cull, r.front_counter_clockwise, r.bias, r.bias_clamp.to_bits(), r.slope_bias.to_bits(),
        r.depth_clip, r.multisample, r.smooth_lines, r.forced_samples, r.conservative).hash(&mut hash);
    let targets = d.targets.get(..d.target_count as usize).ok_or(E_INVALIDARG)?;
    (targets, d.depth_format, d.samples, d.sample_mask, d.blend, d.depth, has_bounds).hash(&mut hash);
    attributes.len().hash(&mut hash);
    for a in &attributes { a.hash_layout(&mut hash) }
    let s = &d.streams;
    if (s.count != 0 && s.entries.is_null()) || (s.stride_count != 0 && s.strides.is_null()) || s.stride_count > 4 {
        return Err(E_INVALIDARG);
    }
    (s.count, s.stream, s.stride_count).hash(&mut hash);
    for i in 0..s.count as usize {
        let e = &*s.entries.add(i);
        let name = (!e.name.is_null()).then(|| std::ffi::CStr::from_ptr(e.name).to_bytes());
        (e.stream, name, e.index, e.first, e.count, e.buffer).hash(&mut hash);
    }
    for i in 0..s.stride_count as usize { (*s.strides.add(i)).hash(&mut hash) }
    let key = hash.finish();
    if let Some(pipeline) = cached(entry, key)? { return Ok(pipeline) }
    let is_mesh = mesh.len != 0;
    if is_mesh && !has_mesh_shaders() {
        return Err(E_INVALIDARG);
    }
    let vertex = if is_mesh { mesh.code(device, Stage::Mesh)? } else { vertex.code(device, Stage::Vertex)? };
    let amplification = if amplification.len == 0 || !is_mesh { None } else { Some(amplification.code(device, Stage::Amplification)?) };
    let pixel = if pixel.len == 0 { None } else { Some(pixel.code(device, Stage::Pixel)?) };
    let geometry = if geometry.len == 0 { None } else { Some(geometry.code(device, Stage::Geometry)?) };
    let r = &d.raster;
    let raster = RasterDesc {
        fill: r.fill, cull: r.cull, front_counter_clockwise: r.front_counter_clockwise, bias: r.bias, bias_clamp: r.bias_clamp,
        slope_bias: r.slope_bias, depth_clip: r.depth_clip, scissor: 1, multisample: r.multisample,
        smooth_lines: r.smooth_lines, forced_samples: r.forced_samples,
    };
    let is_wrong = !(1..=3).contains(&raster.cull) || !d.depth.is_valid() || d.target_count > 8 || !(1..=4).contains(&d.topology);
    if is_wrong {
        return Err(E_INVALIDARG);
    }
    let vertex = vertex.for_layout(&attributes);
    let dual_source = d.blend.is_dual_source();
    let hidden = hidden_samples(d.sample_mask, d.samples[0]);
    let mut depth = d.depth;
    if d.depth_format == 0 {
        depth = DepthDesc::OFF;
    }
    let gpu = metal::device().ok_or(E_FAIL)?;
    let (mut vertex, mut tessellation) = (Some(vertex), None);
    if hull.len != 0 {
        let (hull, domain) = (hull.code(device, Stage::Hull)?, domain.code(device, Stage::Domain)?);
        let Some(original) = vertex.replace(domain) else { return Err(E_INVALIDARG) };
        if let Some(parts) = hull.hull_parts() {
            let patch = Patch::new(
                parts.tess.input_count, parts.tess.output_count, parts.tess.domain,
                parts.tess.partition, parts.tess.primitive, parts.tess.most,
            );
            let domain = if d.streams.count != 0 || geometry.is_some() || !matches!(parts.tess.primitive, 3 | 4) {
                let code = vertex.clone().ok_or(E_INVALIDARG)?;
                Some(Part::new(code, Role::DomainBuffer, root::DOMAIN))
            } else {
                None
            };
            tessellation = Some(Tessellation {
                capture: Capture::new(original),
                hull: Part::new(parts.control, Role::Usual, root::HULL),
                domain,
                constants: None,
                phases: parts.forks.into_iter().chain(parts.joins)
                    .map(|(code, count)| (Part::new(code, Role::Patch, root::HULL), count))
                    .collect(),
                patch,
            });
        } else {
            let Some(patch) = hull.patch() else {
                once("a hull shader before model 6 has no tessellation description".into());
                return Err(E_NOTIMPL);
            };
            let domain = if d.streams.count != 0 || geometry.is_some() || !matches!(patch.primitive, 3 | 4) {
                let code = vertex.clone().ok_or(E_INVALIDARG)?;
                Some(Part::new(code, Role::DomainBuffer, root::DOMAIN))
            } else {
                None
            };
            tessellation = Some(Tessellation {
                capture: Capture::new(original),
                hull: Part::new(hull.clone(), Role::Usual, root::HULL),
                domain,
                constants: Some(Part::new(hull, Role::Patch, root::HULL)),
                phases: Vec::new(),
                patch,
            });
        }
    }
    let mut streams = None;
    if d.streams.count != 0 {
        let is_vertex = geometry.is_none() && tessellation.is_none();
        let writer = geometry.clone().or_else(|| vertex.clone()).ok_or(String::new());
        streams = writer.and_then(|w| Streams::read(&d.streams, w, is_vertex))
            .map_err(|e| once(format!("vertices are not written: {e}"))).ok();
    }
    let mut geometry = geometry;
    let mut expansion = None;
    if let (Some(v), Some(g), false) = (&vertex, &geometry, is_mesh) {
        // Metal divides patches of triangles by itself, and can do with a shader for both then.
        let is_simple = streams.is_none() && tessellation.as_ref().is_none_or(|t| matches!(t.patch.primitive, 3 | 4));
        if !is_simple || !v.joins(g) {
            let draws = streams.as_ref().is_none_or(|s| s.draws);
            let made = geometry.take().ok_or(String::new()).and_then(|g| Expansion::new(v, g, tessellation.is_some(), draws));
            expansion = Some(made.map_err(|e| once(format!("a geometry shader does not work: {e}"))).map_err(|()| E_NOTIMPL)?);
        }
    }
    let visibility = match tessellation {
        Some(_) => root::DOMAIN,
        None if is_mesh => root::MESH,
        None => root::VERTEX,
    };
    let vertex_role = if tessellation.as_ref().is_some_and(|t| expansion.is_some() || !matches!(t.patch.primitive, 3 | 4)) {
        Role::DomainBuffer
    } else if expansion.is_some() {
        Role::Capture
    } else {
        Role::Usual
    };
    let colors = if dual_source { Role::DualSource } else { Role::Usual };
    let work = Graphics {
        vertex: Part::new(vertex.ok_or(E_INVALIDARG)?, vertex_role, visibility),
        tessellation,
        is_mesh,
        amplification: amplification.map(|a| Part::new(a, Role::Usual, root::AMPLIFICATION)),
        streams,
        pixel: pixel.map(|p| Part::new(p.without_samples(hidden), colors, root::PIXEL)),
        hidden,
        geometry,
        expansion,
        attributes: Arc::new(attributes),
        blend: d.blend,
        dual_source,
        sample_mask: d.sample_mask & u32::MAX >> (32 - d.samples[0].clamp(1, 32)),
        target_count: d.target_count as usize,
        target_formats: d.targets,
        depth_format: d.depth_format,
        sample_count: d.samples[0].max(1),
        topology_type: d.topology,
        has_depth: depth.uses_depth(),
        raster,
        depth: depth.object(gpu).ok_or(E_FAIL)?,
        has_bounds,
        // Patches become triangles.
        topology: d.topology.min(3) as usize,
        made: Mutex::default(),
    };

    // What the program will most likely draw with it, so that the pipeline is ready by then.
    if d.topology < 4 && work.expansion.is_none() {
        let mut strides = [0; VERTEX_BUFFERS];
        for a in work.attributes.iter() {
            let stride: &mut u32 = &mut strides[a.slot as usize];
            *stride = (*stride).max((a.offset + a.format.bytes).next_multiple_of(4));
        }
        let mut colors = [0; TARGETS];
        for (color, dxgi) in colors.iter_mut().zip(d.targets).take(d.target_count as usize) {
            *color = format(dxgi).map_or(0, |f| f.pixel);
        }
        work.made(PipelineKey {
            shaders: [0; 3], layout: 0, blend: 0, strides, colors, depth: format::depth(d.depth_format).unwrap_or(0),
            samples: d.samples[0].max(1), hidden, topology: work.topology, generated: 0,
        });
    }
    Ok(Ref::new(Pipeline { device: Back::new(device), id: new_id(), key, root, work: Work::Graphics(Box::new(work)) }))
}
unsafe fn give_pipeline(pipeline: Result<Ref<Pipeline>, Hresult>, id: *const Guid, out: *mut usize) -> Hresult {
    if let Err(e) = &pipeline {
        once(format!("a pipeline is refused with the error {e:#x}"));
    }
    match pipeline {
        Ok(pipeline) => give(pipeline, id, out),
        Err(e) => {
            if !out.is_null() {
                *out = 0;
            }
            e
        }
    }
}
pub unsafe extern "win64" fn CreateGraphicsPipelineState(
    this: This<Device>, desc: *const GraphicsDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    give_pipeline(graphics(&this.object(), &*desc, [Bytes::NONE; 2], false, None), id, out)
}
unsafe fn compute(device: &Ref<Device>, d: &ComputeDesc, entry: Option<&Entry>) -> Result<Ref<Pipeline>, Hresult> {
    let root = root_of(device, d.root, &[d.shader])?;
    let mut hash = DefaultHasher::new();
    (1u8, root.layout.write(2), d.nodes, d.flags, d.shader.get()).hash(&mut hash);
    let key = hash.finish();
    if let Some(pipeline) = cached(entry, key)? { return Ok(pipeline) }
    let code = d.shader.code(device, Stage::Compute)?;
    let work = Work::Compute(Part::new(code, Role::Usual, root::ALL));
    Ok(Ref::new(Pipeline { device: Back::new(device), id: new_id(), key, root, work }))
}
pub unsafe extern "win64" fn CreateComputePipelineState(
    this: This<Device>, desc: *const ComputeDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    give_pipeline(compute(&this.object(), &*desc, None), id, out)
}

// --- Descriptions in parts ---

/// D3D12_PIPELINE_STATE_STREAM_DESC
#[repr(C)]
pub struct Stream {
    len: usize,
    data: *const u8,
}
narrow::unknown!(Stream);
impl GraphicsDesc {
    /// What the parts mean that a program leaves out.
    fn new() -> GraphicsDesc {
        // Zeros are right for everything but these.
        let mut d: GraphicsDesc = unsafe { std::mem::zeroed() };
        d.blend.targets = [TargetBlend::DEFAULT; 8];
        d.sample_mask = u32::MAX;
        (d.raster.fill, d.raster.cull, d.raster.depth_clip) = (3, 3, 1);
        d.depth = DepthDesc::DEFAULT;
        d.topology = 3;
        d.samples = [1, 0];
        d
    }
}
/// Each part starts at a multiple of 8, with its kind and then its contents.
unsafe fn from_stream(device: &Ref<Device>, stream: &Stream, entry: Option<&Entry>) -> Result<Ref<Pipeline>, Hresult> {
    let mut d = GraphicsDesc::new();
    let mut has_bounds = false;
    let mut compute_shader = Bytes::NONE;
    let mut meshes = [Bytes::NONE; 2];
    let mut at = 0;
    while at + 8 <= stream.len {
        let start = stream.data.add(at);
        let kind = *(start as *const u32);
        // Contents with pointers start at 8, all others at 4.
        let (offset, len) = match kind {
            0 => (8, 8),
            1..=6 | 0x13 | 0x18 | 0x19 => (8, 16),
            7 => (8, 32),
            8 => (4, size_of::<BlendDesc<TargetBlend>>()),
            0xa | 0x1b => (4, size_of::<RasterDesc12>()),
            0xb => (4, size_of::<DepthDesc>()),
            0xc => (8, size_of::<Elements>()),
            9 | 0xd | 0xe | 0x10 | 0x12 | 0x14 => (4, 4),
            0xf => (4, 36),
            0x11 => (4, 8),
            0x15 => (4, size_of::<DepthDesc>() + 4),
            0x16 => (8, 24),
            0x1a => (4, 60),
            0x1c => (4, 40),
            _ => {
                once(format!("the description of a pipeline has a part of the unknown kind {kind}"));
                return Err(E_INVALIDARG);
            }
        };
        if at + offset + len > stream.len {
            return Err(E_INVALIDARG);
        }
        let p = start.add(offset);
        let number = *(p as *const u32);
        match kind {
            0 => d.root = *(p as *const This<RootSignature>),
            1..=5 => d.shaders[kind as usize - 1] = *(p as *const Bytes),
            6 => compute_shader = *(p as *const Bytes),
            7 => d.streams = *(p as *const StreamDesc),
            8 => d.blend = *(p as *const BlendDesc<TargetBlend>),
            9 => d.sample_mask = number,
            0xa | 0x1b => {
                d.raster = (p as *const RasterDesc12).read();
                if kind == 0x1b {
                    // Here the bias is a number with a fraction.
                    d.raster.bias = f32::from_bits(d.raster.bias as u32) as i32;
                }
            }
            0x1c => {
                let [fill, cull, front, bias, clamp, slope, clip, lines, forced, conservative] = *(p as *const [u32; 10]);
                d.raster = RasterDesc12 {
                    fill, cull, front_counter_clockwise: front as i32, bias: f32::from_bits(bias) as i32,
                    bias_clamp: f32::from_bits(clamp), slope_bias: f32::from_bits(slope), depth_clip: clip as i32,
                    multisample: (lines == 1 || lines == 3) as i32, smooth_lines: (lines == 2) as i32, forced_samples: forced,
                    conservative,
                };
            }
            0xb | 0x15 => {
                d.depth = *(p as *const DepthDesc);
                has_bounds = kind == 0x15 && *(p.add(size_of::<DepthDesc>()) as *const i32) != 0;
            }
            0x1a => {
                let words = &*(p as *const [u32; 15]);
                d.depth = DepthDesc::from_second(words);
                has_bounds = words[14] != 0;
            }
            0xc => d.elements = (p as *const Elements).read(),
            0xd => d.strip_cut = number,
            0xe => d.topology = number,
            0xf => {
                d.targets = *(p as *const [u32; 8]);
                d.target_count = *(p as *const u32).add(8);
            }
            0x10 => d.depth_format = number,
            0x11 => d.samples = *(p as *const [u32; 2]),
            0x12 => d.nodes = number,
            0x14 => d.flags = number,
            0x18 | 0x19 => meshes[kind as usize - 0x18] = *(p as *const Bytes),
            _ => {}
        }
        at = (at + offset + len).next_multiple_of(8);
    }
    if compute_shader.len != 0 {
        let desc = ComputeDesc { root: d.root, shader: compute_shader, nodes: d.nodes, cached: Bytes::NONE, flags: d.flags };
        compute(device, &desc, entry)
    } else {
        graphics(device, &d, meshes, has_bounds, entry)
    }
}
pub unsafe extern "win64" fn CreatePipelineState(
    this: This<Device>, stream: *const Stream, id: *const Guid, out: *mut usize,
) -> Hresult {
    if stream.is_null() || (*stream).data.is_null() {
        return E_INVALIDARG;
    }
    give_pipeline(from_stream(&this.object(), &*stream, None), id, out)
}
