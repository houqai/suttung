//! The immediate context: turns the calls of Direct3D into commands of Metal.
//!
//! Metal wants commands grouped by kind, and drawing also by target. So an encoder stays open
//! until something else is needed, and clearing waits for the next drawing to the same target.
use crate::commands::Command;
use crate::com::*;
use crate::device::{Device, Owner};
use crate::dxbc::{Gs, Stage};
use crate::format::{self, Kind as Numbers};
use crate::memory::{Gpu, Memory};
use crate::metal::{self, ClearColor, Id, Obj, Origin, Pool, Range, Size};
use crate::msl::{Kind, Memory as Shared, Role};
use crate::once;
use crate::quick::Map;
use crate::resource::*;
use crate::screen::Screen;
use crate::state::{query_kind, *};
use crate::statistics::{self, Later};
use crate::work;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const DXGI_ERROR_WAS_STILL_DRAWING: Hresult = 0x887a_000a;

pub const STAGES: usize = 6;
pub const VERTEX: usize = 0;
pub const PIXEL: usize = 1;
pub const GEOMETRY: usize = 2;
pub const HULL: usize = 3;
pub const DOMAIN: usize = 4;
/// These two exist only in Direct3D 12. Metal calls amplification shaders object shaders.
pub const MESH: usize = 2;
pub const OBJECT: usize = 3;
pub const COMPUTE: usize = 5;
pub const TARGETS: usize = 8;
pub const VERTEX_BUFFERS: usize = 32;

pub struct Context {
    pub owner: Owner,
    pub gpu: Arc<Gpu>,
    /// The same as in the state, but without the lock.
    pub is_deferred: bool,
    state: Mutex<State>,
}

/// A part of a buffer with constants, in units of 16 bytes.
#[derive(Clone)]
pub struct Constants {
    pub buffer: Ref<Resource>,
    pub first: u32,
    pub count: u32,
}
/// What the program has set for one kind of shader.
#[derive(Clone)]
pub struct StageState {
    pub shader: Option<Ref<Shader>>,
    pub constants: [Option<Constants>; 14],
    pub views: [Option<Ref<View>>; 128],
    pub samplers: [Option<Ref<Sampler>>; 16],
}
#[derive(Clone)]
pub struct VertexBuffer {
    pub buffer: Ref<Resource>,
    pub stride: u32,
    pub offset: u32,
}
/// A buffer that receives vertices, and where the next one goes.
#[derive(Clone)]
pub struct StreamTarget {
    pub buffer: Ref<Resource>,
    pub offset: u32,
    /// How many vertices went into the buffer since its target was set.
    pub vertices: u32,
}
/// The memory that a tessellated draw hands from the vertex shader to the domain shader.
#[derive(Clone)]
struct TessState {
    info: [u32; 8],
    capture: Memory,
    points: Memory,
    patches: Memory,
    factors: Memory,
    /// Where a domain shader writes its vertices when it runs as a compute kernel.
    output: Option<Memory>,
    /// The domain coordinates that a tessellated draw evaluates or records.
    coordinates: Option<Memory>,
    /// How many corners Metal's tessellator has written to the output buffer.
    counts: Option<Memory>,
}
/// The vertices and indices that a geometry shader produced for one draw.
#[derive(Clone)]
struct GsState {
    /// The size of a captured vertex, the vertices of an instance, its primitive count, and how
    /// many input vertices separate its primitives.
    info: Vec<u32>,
    capture: Memory,
    vertices: Memory,
    indices: Memory,
    counts: Memory,
    /// One entry for each input primitive, holding its geometry shader primitive number.
    primitive_ids: Option<Memory>,
    output: Gs,
    /// The vertices of one instance if the buffer holds captured vertex shader outputs.
    from_vertex: Option<u32>,
    /// The shader that produced the captured vertices when it is not the geometry shader.
    source: Option<Ref<Shader>>,
}
/// Everything that the program can set.
#[derive(Clone)]
pub struct Bound {
    pub stages: [StageState; STAGES],
    pub layout: Option<Ref<InputLayout>>,
    pub vertices: [Option<VertexBuffer>; VERTEX_BUFFERS],
    /// The buffer, the format and the offset.
    pub indices: Option<(Ref<Resource>, u32, u32)>,
    pub stream_targets: [Option<StreamTarget>; 4],
    pub stream_vertices: u32,
    pub topology: u32,
    pub targets: [Option<Ref<View>>; TARGETS],
    pub depth_target: Option<Ref<View>>,
    /// For pixel shaders, and for compute shaders.
    pub uavs: [[Option<Ref<View>>; TARGETS]; 2],
    pub blend: Option<Ref<Blend>>,
    pub blend_factor: [f32; 4],
    pub sample_mask: u32,
    pub depth: Option<Ref<Depth>>,
    pub stencil_reference: u32,
    pub raster: Option<Ref<Raster>>,
    pub viewports: Vec<[f32; 6]>,
    pub scissors: Vec<[i32; 4]>,
    pub predicate: Option<Ref<Query>>,
    pub predicate_value: i32,
}
impl Bound {
    /// How many samples the targets have.
    fn samples(&self) -> u32 {
        self.targets.iter().chain([&self.depth_target]).flatten().next().map_or(1, |t| t.resource.desc.samples.max(1))
    }
    /// The samples that the sample mask leaves out, as bits.
    fn hidden(&self) -> u32 {
        hidden_samples(self.sample_mask, self.samples())
    }
    /// Makes it like a new one. Nearly all places are empty already, and only looking at them is much quicker than
    /// writing all of them.
    pub fn clear(&mut self) {
        fn all<T>(slots: &mut [Option<T>]) {
            slots.iter_mut().filter(|s| s.is_some()).for_each(|s| *s = None);
        }
        let Bound {
            stages, layout, vertices, indices, stream_targets, stream_vertices, topology, targets, depth_target, uavs, blend,
            blend_factor, sample_mask, depth, stencil_reference, raster, viewports, scissors, predicate, predicate_value,
        } = self;
        for StageState { shader, constants, views, samplers } in stages {
            *shader = None;
            all(constants);
            all(views);
            all(samplers);
        }
        all(vertices);
        all(stream_targets);
        all(targets);
        uavs.iter_mut().for_each(|u| all(u));
        (*layout, *indices, *depth_target, *blend, *depth, *raster, *predicate) = (None, None, None, None, None, None, None);
        (*stream_vertices, *topology, *stencil_reference, *predicate_value) = (0, 0, 0, 0);
        (*blend_factor, *sample_mask) = ([1.0; 4], u32::MAX);
        viewports.clear();
        scissors.clear();
    }
}
impl Default for Bound {
    fn default() -> Bound {
        Bound {
            stages: std::array::from_fn(|_| StageState {
                shader: None,
                constants: [const { None }; 14],
                views: [const { None }; 128],
                samplers: [const { None }; 16],
            }),
            layout: None,
            vertices: [const { None }; VERTEX_BUFFERS],
            indices: None,
            stream_targets: std::array::from_fn(|_| None),
            stream_vertices: 0,
            topology: 0,
            targets: [const { None }; TARGETS],
            depth_target: None,
            uavs: [const { [const { None }; TARGETS] }; 2],
            blend: None,
            blend_factor: [1.0; 4],
            sample_mask: u32::MAX,
            depth: None,
            stencil_reference: 0,
            raster: None,
            viewports: Vec::new(),
            scissors: Vec::new(),
            predicate: None,
            predicate_value: 0,
        }
    }
}

/// Depth bounds that allow everything.
pub const ALL_DEPTHS: [f32; 2] = [0.0, 1.0];
enum Encoder {
    None,
    Render(Obj),
    Compute(Obj),
    Blit(Obj),
}
struct Clear {
    view: Ref<View>,
    color: [f32; 4],
    depth: Option<f32>,
    stencil: Option<u8>,
}
/// The contents of a target with several samples, resolved to a spare texture.
///
/// A pass of its own for that would have to read and write all samples again. But Metal wants to
/// know about it when a pass starts, while Direct3D tells it at the end or later. So passes whose
/// result was resolved in the last frame are expected to need that again. The spare texture is
/// copied if the program does ask for it. If not, only that work was in vain.
struct Resolved {
    target: usize,
    spare: Obj,
}
/// What decides about a render pipeline.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PipelineKey {
    /// Vertex, pixel and geometry shader.
    pub shaders: [u64; 3],
    pub layout: u64,
    pub blend: u64,
    pub strides: [u32; VERTEX_BUFFERS],
    pub colors: [u32; TARGETS],
    pub depth: u32,
    pub samples: u32,
    /// Samples that are not drawn, as bits.
    pub hidden: u32,
    /// MTLPrimitiveTopologyClass
    pub topology: usize,
    /// The vertices of one instance when a generated vertex shader reads captured outputs.
    pub generated: u32,
}
/// Everything that a pipeline is made from, for a background thread.
pub struct Recipe {
    pub key: PipelineKey,
    pub vertex: Arc<Code>,
    pub pixel: Option<Arc<Code>>,
    pub geometry: Option<Arc<Code>>,
    pub attributes: Option<Arc<Vec<Attribute>>>,
    pub blend: BlendDesc<TargetBlend>,
    pub dual_source: bool,
    /// How the hull shader divides surfaces. The vertex shader is the domain shader then.
    pub patch: Option<crate::dxil::Patch>,
    /// There is a mesh shader in the place of the vertex shader, and maybe an amplification shader.
    pub mesh: Option<Option<Arc<Code>>>,
    /// The vertex function that reads the vertices of a geometry shader, when there is one.
    pub generated: Option<String>,
}
/// How long the drawing of one frame may wait for pipelines that it could do without.
pub const PATIENCE: Duration = Duration::from_millis(6);
/// What the program has changed since the last drawing, as bits.
pub mod changed {
    pub const PIPELINE: u32 = 1;
    /// The states that are not a part of the pipeline.
    pub const FIXED: u32 = 2;
    pub const VERTICES: u32 = 4;
    /// The resources of one kind of shader.
    pub const fn stage(stage: usize) -> u32 {
        8 << stage
    }
    /// Only constants of it, which change more often than anything else.
    pub const fn constants(stage: usize) -> u32 {
        1 << 16 << stage
    }
    /// Everything that finds memory of buffers.
    pub const MEMORY: u32 = !(PIPELINE | FIXED);
    pub const ALL: u32 = !0;
}
/// What has already been told to the current encoder, so that it is not told again.
pub struct Told {
    raster: Option<RasterDesc>,
    depth: usize,
    stencil_reference: Option<u32>,
    blend_factor: Option<[f32; 4]>,
    /// The least and the greatest depth that a place may have for drawing there. Metal starts with all.
    depth_bounds: [f32; 2],
    viewports: Vec<[f32; 6]>,
    /// None stands for the whole target.
    scissors: Option<Vec<[i32; 4]>>,
    buffers: [[(usize, usize); 31]; 4],
    textures: [[usize; 128]; 4],
    samplers: [[usize; 16]; 4],
    /// The last numbers for each stage, and where they went.
    numbers: [(usize, Vec<u32>); 4],
}
impl Default for Told {
    fn default() -> Told {
        Told {
            raster: None,
            depth: 0,
            stencil_reference: None,
            blend_factor: None,
            depth_bounds: ALL_DEPTHS,
            viewports: Vec::new(),
            scissors: None,
            buffers: [[(0, 0); 31]; 4],
            textures: [[0; 128]; 4],
            samplers: [[0; 16]; 4],
            numbers: Default::default(),
        }
    }
}
/// The stage is `VERTEX`, `PIXEL`, `MESH`, `OBJECT` or `COMPUTE`, which has an encoder of its own.
impl Told {
    pub fn raster(&mut self, e: Id, raster: &RasterDesc) {
        if self.raster.replace(*raster) == Some(*raster) {
            return;
        }
        msg!(e, "setCullMode:", raster.cull as usize - 1 => usize; ());
        msg!(e, "setFrontFacingWinding:", (raster.front_counter_clockwise != 0) as usize => usize; ());
        msg!(e, "setTriangleFillMode:", (raster.fill == 2) as usize => usize; ());
        msg!(e, "setDepthClipMode:", (raster.depth_clip == 0) as usize => usize; ());
        msg!(e, "setDepthBias:slopeScale:clamp:", raster.bias as f32 => f32, raster.slope_bias => f32,
            raster.bias_clamp => f32; ());
    }
    pub fn depth(&mut self, e: Id, depth: Id, stencil_reference: u32) {
        if std::mem::replace(&mut self.depth, depth as usize) != depth as usize {
            msg!(e, "setDepthStencilState:", depth => Id; ());
        }
        if self.stencil_reference.replace(stencil_reference) != Some(stencil_reference) {
            msg!(e, "setStencilReferenceValue:", stencil_reference => u32; ());
        }
    }
    /// Only for `metal::has_depth_bounds`.
    pub fn depth_bounds(&mut self, e: Id, bounds: [f32; 2]) {
        if std::mem::replace(&mut self.depth_bounds, bounds) != bounds {
            msg!(e, "setDepthTestMinBound:maxBound:", bounds[0] => f32, bounds[1] => f32; ());
        }
    }
    pub fn blend_factor(&mut self, e: Id, factor: [f32; 4]) {
        if self.blend_factor.replace(factor) != Some(factor) {
            let [red, green, blue, alpha] = factor;
            msg!(e, "setBlendColorRed:green:blue:alpha:", red => f32, green => f32, blue => f32, alpha => f32; ());
        }
    }
    /// Without `scissors` everything in the targets is drawn. A missing one is empty.
    pub fn viewports(&mut self, e: Id, viewports: &[[f32; 6]], scissors: Option<&Vec<[i32; 4]>>, target_size: (u32, u32)) {
        if self.viewports == viewports && self.scissors.as_ref() == scissors {
            return;
        }
        self.viewports = viewports.to_vec();
        self.scissors = scissors.cloned();
        let viewports: Vec<metal::Viewport> = viewports.iter()
            .map(|v| v.map(f64::from))
            .map(|[x, y, width, height, near, far]| metal::Viewport { x, y, width, height, near, far })
            .collect();
        msg!(e, "setViewports:count:", viewports.as_ptr() => *const metal::Viewport, viewports.len() => usize; ());
        // Metal does not allow them to reach out of the targets.
        let (width, height) = (target_size.0 as i32, target_size.1 as i32);
        let rects: Vec<metal::ScissorRect> = (0..viewports.len())
            .map(|i| {
                let whole = [0, 0, width, height];
                let [l, t, r, b] = scissors.map_or(whole, |s| s.get(i).copied().unwrap_or([0; 4]));
                let (l, t) = (l.clamp(0, width), t.clamp(0, height));
                let (r, b) = (r.clamp(l, width), b.clamp(t, height));
                metal::ScissorRect { x: l as usize, y: t as usize, width: (r - l) as usize, height: (b - t) as usize }
            })
            .collect();
        msg!(e, "setScissorRects:count:", rects.as_ptr() => *const metal::ScissorRect, rects.len() => usize; ());
    }
    pub fn buffer(&mut self, e: Id, stage: usize, index: usize, buffer: Id, offset: usize) {
        let new = (buffer as usize, offset);
        let old = std::mem::replace(&mut self.buffers[stage & 3][index], new);
        if old == new {
            return;
        }
        if old.0 == new.0 {
            // Much cheaper than the buffer with it.
            return match stage {
                MESH => msg!(e, "setMeshBufferOffset:atIndex:", offset => usize, index => usize; ()),
                OBJECT => msg!(e, "setObjectBufferOffset:atIndex:", offset => usize, index => usize; ()),
                VERTEX => msg!(e, "setVertexBufferOffset:atIndex:", offset => usize, index => usize; ()),
                PIXEL => msg!(e, "setFragmentBufferOffset:atIndex:", offset => usize, index => usize; ()),
                _ => msg!(e, "setBufferOffset:atIndex:", offset => usize, index => usize; ()),
            };
        }
        match stage {
            MESH => msg!(e, "setMeshBuffer:offset:atIndex:", buffer => Id, offset => usize, index => usize; ()),
            OBJECT => msg!(e, "setObjectBuffer:offset:atIndex:", buffer => Id, offset => usize, index => usize; ()),
            VERTEX => msg!(e, "setVertexBuffer:offset:atIndex:", buffer => Id, offset => usize, index => usize; ()),
            PIXEL => msg!(e, "setFragmentBuffer:offset:atIndex:", buffer => Id, offset => usize, index => usize; ()),
            _ => msg!(e, "setBuffer:offset:atIndex:", buffer => Id, offset => usize, index => usize; ()),
        }
    }
    /// Copies a few numbers into the commands.
    pub fn numbers(&mut self, e: Id, stage: usize, index: usize, numbers: &[u32]) {
        // No buffer has this address.
        const NUMBERS: (usize, usize) = (1, 0);
        let (last_index, last) = &mut self.numbers[stage & 3];
        if self.buffers[stage & 3][index] == NUMBERS && *last_index == index && last == numbers {
            return;
        }
        *last_index = index;
        last.clear();
        last.extend_from_slice(numbers);
        self.buffers[stage & 3][index] = NUMBERS;
        let (p, len) = (numbers.as_ptr(), numbers.len() * 4);
        match stage {
            MESH => msg!(e, "setMeshBytes:length:atIndex:", p => *const u32, len => usize, index => usize; ()),
            OBJECT => msg!(e, "setObjectBytes:length:atIndex:", p => *const u32, len => usize, index => usize; ()),
            VERTEX => msg!(e, "setVertexBytes:length:atIndex:", p => *const u32, len => usize, index => usize; ()),
            PIXEL => msg!(e, "setFragmentBytes:length:atIndex:", p => *const u32, len => usize, index => usize; ()),
            _ => msg!(e, "setBytes:length:atIndex:", p => *const u32, len => usize, index => usize; ()),
        }
    }
    pub fn texture(&mut self, e: Id, stage: usize, index: usize, texture: Id) {
        // Zero stands for not known, so that a missing texture is always told.
        let old = std::mem::replace(&mut self.textures[stage & 3][index], texture as usize);
        if old == texture as usize && old != 0 {
            return;
        }
        match stage {
            MESH => msg!(e, "setMeshTexture:atIndex:", texture => Id, index => usize; ()),
            OBJECT => msg!(e, "setObjectTexture:atIndex:", texture => Id, index => usize; ()),
            VERTEX => msg!(e, "setVertexTexture:atIndex:", texture => Id, index => usize; ()),
            PIXEL => msg!(e, "setFragmentTexture:atIndex:", texture => Id, index => usize; ()),
            _ => msg!(e, "setTexture:atIndex:", texture => Id, index => usize; ()),
        }
    }
    pub fn sampler(&mut self, e: Id, stage: usize, index: usize, sampler: Id) {
        if std::mem::replace(&mut self.samplers[stage & 3][index], sampler as usize) == sampler as usize {
            return;
        }
        match stage {
            MESH => msg!(e, "setMeshSamplerState:atIndex:", sampler => Id, index => usize; ()),
            OBJECT => msg!(e, "setObjectSamplerState:atIndex:", sampler => Id, index => usize; ()),
            VERTEX => msg!(e, "setVertexSamplerState:atIndex:", sampler => Id, index => usize; ()),
            PIXEL => msg!(e, "setFragmentSamplerState:atIndex:", sampler => Id, index => usize; ()),
            _ => msg!(e, "setSamplerState:atIndex:", sampler => Id, index => usize; ()),
        }
    }
}

pub struct State {
    gpu: Arc<Gpu>,
    /// It has several kilobytes, so it is exchanged and not copied.
    pub bound: Box<Bound>,
    /// An empty one for the next ClearState, which some programs call for each draw.
    pub empty: Option<Box<Bound>>,
    commands: Option<Obj>,
    encoder: Encoder,
    clears: Vec<Clear>,
    /// See `changed`.
    pub changed: u32,
    targets_changed: bool,
    /// What the open pass draws to. The pass keeps these textures alive, so no other one gets their addresses.
    open_targets: Vec<OpenTarget>,
    /// For `bind_code`, which needs such a list for each draw.
    sizes: Vec<u32>,
    told: Told,
    pipelines: Map<PipelineKey, work::Later<Option<Obj>>>,
    /// Compute pipelines for vertex capture, by shader, layout, strides and index kind.
    capture_states: HashMap<(u64, u64, [u32; VERTEX_BUFFERS], Option<usize>), Option<Obj>>,
    /// Render pipelines that capture tessellated points, by domain and hull shader.
    patch_capture_states: HashMap<(u64, u64), Option<Obj>>,
    /// A small target for passes that only run a vertex function.
    capture_target: Option<Obj>,
    tess: Option<TessState>,
    gs: Option<GsState>,
    /// What is left of PATIENCE for this frame.
    patience: Duration,
    /// The number of frames shown so far.
    shown: u64,
    current_pipeline: Option<PipelineKey>,
    /// The size and the number of samples of the current targets.
    target_size: (u32, u32),
    default_depth: [Obj; 2],
    default_sampler: Obj,
    /// Takes the place of buffers that are missing.
    zeros: Memory,
    /// Queries that count samples, and where the current command buffer writes the numbers.
    counting: Vec<Ref<Query>>,
    /// Queries that follow stream output.
    stream_queries: Vec<Ref<Query>>,
    counts: Option<(Memory, usize)>,
    pass_counts: bool,
    /// Whether there was a pixel shader when the counting into the current place began.
    counts_pixels: bool,
    clear_shaders: HashMap<(usize, u8), Option<Obj>>,
    /// Passes whose result was resolved, and the last frame where it was: by the address of the
    /// target, and which of its passes in the frame it is.
    resolves: HashMap<(usize, u32), u64>,
    passes: HashMap<usize, u32>,
    /// Those that are still valid, also at the end of the current pass.
    resolved: Vec<Resolved>,
    /// Where they resolve to, by size and format, with the last frame that used it.
    spares: HashMap<(u32, u32, u32), (Obj, u64)>,
    show: Show,
    frames: VecDeque<u64>,
    /// The commands that a deferred context has recorded since its last command list. None for
    /// the immediate context, which does everything at once.
    pub log: Option<Vec<Command>>,
}

/// D3D11_MAPPED_SUBRESOURCE
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mapped {
    pub memory: *mut u8,
    pub row: u32,
    pub slice: u32,
}
narrow::shape!(Mapped { memory: *mut u8, row: u32, slice: u32 });
impl Default for Mapped {
    fn default() -> Mapped {
        Mapped { memory: std::ptr::null_mut(), row: 0, slice: 0 }
    }
}
/// D3D11_BOX, with the ends not included.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub left: u32,
    pub top: u32,
    pub front: u32,
    pub right: u32,
    pub bottom: u32,
    pub back: u32,
}
narrow::same!(Region);
impl Region {
    fn whole(place: &Place) -> Region {
        Region { left: 0, top: 0, front: 0, right: place.width, bottom: place.height, back: place.depth }
    }
    fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom || self.front >= self.back
    }
    fn size(&self) -> Size {
        Size {
            width: (self.right - self.left) as usize,
            height: (self.bottom - self.top) as usize,
            depth: (self.back - self.front) as usize,
        }
    }
    fn origin(&self) -> Origin {
        Origin { x: self.left as usize, y: self.top as usize, z: self.front as usize }
    }
    /// The same part of the second plane, which has half the width and height.
    fn plane(&self, plane: usize) -> Region {
        if plane == 0 {
            return *self;
        }
        Region {
            left: self.left / 2, top: self.top / 2, right: self.right.div_ceil(2), bottom: self.bottom.div_ceil(2), ..*self
        }
    }
}

impl Context {
    /// `deferred` makes a context that only records what the program asks it to do.
    pub fn new(owner: Owner, device: &Device, deferred: bool) -> Option<Context> {
        let gpu = device.gpu.clone();
        const ZEROS: usize = 65536;
        let zeros = gpu.allocate(ZEROS)?;
        unsafe { zeros.contents().write_bytes(0, ZEROS) };
        let state = State {
            bound: Box::default(),
            empty: None,
            commands: None,
            encoder: Encoder::None,
            clears: Vec::new(),
            changed: changed::ALL,
            targets_changed: true,
            open_targets: Vec::new(),
            sizes: Vec::new(),
            told: Told::default(),
            pipelines: Map::default(),
            capture_states: HashMap::new(),
            patch_capture_states: HashMap::new(),
            capture_target: None,
            tess: None,
            gs: None,
            patience: PATIENCE,
            shown: 0,
            current_pipeline: None,
            target_size: (0, 0),
            default_depth: [DepthDesc::DEFAULT.object(gpu.device)?, DepthDesc::OFF.object(gpu.device)?],
            default_sampler: SamplerDesc::DEFAULT.object(gpu.device)?,
            zeros,
            counting: Vec::new(),
            stream_queries: Vec::new(),
            counts: None,
            pass_counts: false,
            counts_pixels: false,
            clear_shaders: HashMap::new(),
            resolves: HashMap::new(),
            spares: HashMap::new(),
            passes: HashMap::new(),
            resolved: Vec::new(),
            show: Show::default(),
            frames: VecDeque::new(),
            log: deferred.then(Vec::new),
            gpu: gpu.clone(),
        };
        Some(Context { owner, gpu, is_deferred: deferred, state: Mutex::new(state) })
    }
    /// For changing what is bound.
    pub fn change(&self) -> MutexGuard<'_, State> {
        self.change_only(changed::ALL)
    }
    /// The same, if it is known what depends on it.
    pub fn change_only(&self, what: u32) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap();
        state.changed |= what;
        state
    }
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    /// A buffer has other memory now.
    fn memory_changed(&self, r: &Ref<Resource>) {
        let mut state = self.lock();
        if r.desc.bind != bind::CONSTANT_BUFFER {
            state.changed |= changed::MEMORY;
            return;
        }
        // Such a buffer cannot be anything else, and many programs write one for each draw.
        for stage in 0..state.bound.stages.len() {
            if state.bound.stages[stage].constants.iter().flatten().any(|c| c.buffer == *r) {
                state.changed |= changed::constants(stage);
            }
        }
    }

    /// Waits until commands that use a resource are done. The lock must be free.
    fn wait(&self, serial: u64, can_wait: bool) -> bool {
        if self.gpu.is_finished(serial) {
            return true;
        }
        {
            let _pool = Pool::new();
            let mut state = self.lock();
            if serial >= self.gpu.open.load(SeqCst) {
                state.commit();
            }
        }
        if can_wait {
            self.gpu.wait(serial);
        }
        can_wait
    }

    pub fn map(&self, r: &Ref<Resource>, sub: u32, how: u32, flags: u32, out: &mut Mapped) -> Hresult {
        const READ: u32 = 1;
        const WRITE: u32 = 2;
        const READ_WRITE: u32 = 3;
        const WRITE_DISCARD: u32 = 4;
        const WRITE_NO_OVERWRITE: u32 = 5;
        const DO_NOT_WAIT: u32 = 0x10_0000;
        let desc = &r.desc;
        if sub >= desc.mips * desc.array || !(READ..=WRITE_NO_OVERWRITE).contains(&how) {
            return E_INVALIDARG;
        }
        let serial = match how {
            READ => r.last_write.load(SeqCst),
            WRITE | READ_WRITE => r.last_use.load(SeqCst),
            _ => 0,
        };
        if !self.wait(serial, flags & DO_NOT_WAIT == 0) {
            return DXGI_ERROR_WAS_STILL_DRAWING;
        }
        match &r.storage {
            Storage::Buffer(memory) => {
                if how == WRITE_DISCARD && !self.gpu.is_finished(r.last_use.load(SeqCst)) {
                    let Some(new) = desc.memory(&self.gpu) else { return E_OUTOFMEMORY };
                    *memory.lock().unwrap() = new;
                    r.last_use.store(0, SeqCst);
                    self.memory_changed(r);
                }
                let memory = memory.lock().unwrap().contents();
                *out = Mapped { memory, row: desc.width, slice: desc.width };
            }
            Storage::Linear(memory) => {
                let place = desc.place(sub, 0);
                let memory = unsafe { memory.contents().add(place.offset) };
                *out = Mapped { memory, row: place.row as u32, slice: place.slice as u32 };
            }
            Storage::Texture(_) => {
                if matches!(how, READ | READ_WRITE) || desc.usage != usage::DYNAMIC {
                    return E_INVALIDARG;
                }
                let place = desc.place(sub, 0);
                let end = desc.place(sub, desc.planes() - 1);
                let size = end.offset - place.offset + end.slice * end.depth as usize;
                let Some(memory) = self.gpu.allocate_short(size) else { return E_OUTOFMEMORY };
                *out = Mapped { memory: memory.contents(), row: place.row as u32, slice: place.slice as u32 };
                r.mapped.lock().unwrap().push((sub, memory));
            }
        }
        S_OK
    }
    pub fn unmap(&self, r: &Ref<Resource>, sub: u32) {
        let memory = {
            let mut mapped = r.mapped.lock().unwrap();
            let Some(i) = mapped.iter().position(|(s, _)| *s == sub) else { return };
            mapped.swap_remove(i).1
        };
        let _pool = Pool::new();
        let mut state = self.lock();
        let first = r.desc.place(sub, 0);
        for plane in 0..r.desc.planes() {
            let mut place = r.desc.place(sub, plane);
            place.offset -= first.offset;
            state.upload(r, sub, plane, &memory, &place, &Region::whole(&place));
        }
    }

    pub unsafe fn update(
        &self, r: &Ref<Resource>, sub: u32, region: Option<Region>, data: *const u8, row: u32, slice: u32,
    ) {
        let desc = &r.desc;
        if data.is_null() || sub >= desc.mips * desc.array {
            return;
        }
        if let Storage::Buffer(memory) = &r.storage {
            let (start, end) = region.map_or((0, desc.width), |b| (b.left, b.right.min(desc.width)));
            if start >= end {
                return;
            }
            let len = (end - start) as usize;
            let is_idle = || self.gpu.is_finished(r.last_use.load(SeqCst));
            // Other devices keep the memory of a shared buffer, and may still need what is in it.
            if !is_idle() || r.shared.is_some() {
                if len == desc.width as usize && r.shared.is_none() {
                    let Some(new) = desc.memory(&self.gpu) else { return };
                    std::ptr::copy_nonoverlapping(data, new.contents(), len);
                    *memory.lock().unwrap() = new;
                    r.last_use.store(0, SeqCst);
                    self.memory_changed(r);
                    return;
                }
                if (start | end) % 4 == 0 {
                    let Some(new) = self.gpu.allocate_short(len) else { return };
                    std::ptr::copy_nonoverlapping(data, new.contents(), len);
                    let _pool = Pool::new();
                    let mut state = self.lock();
                    let target = memory.lock().unwrap().clone();
                    state.copy_bytes(&new, 0, &target, start as usize, len);
                    r.note_use(self.gpu.open.load(SeqCst), true);
                    return;
                }
                self.wait(r.last_use.load(SeqCst), true);
            }
            let target = memory.lock().unwrap().clone();
            return std::ptr::copy_nonoverlapping(data, target.contents().add(start as usize), len);
        }

        for plane in 0..desc.planes() {
            let f = desc.plane_format(plane);
            let place = desc.place(sub, plane);
            let mut region = region.map_or(Region::whole(&place), |b| b.plane(plane));
            region.right = region.right.min(place.width.next_multiple_of(f.block));
            region.bottom = region.bottom.min(place.height.next_multiple_of(f.block));
            region.back = region.back.min(place.depth);
            if region.is_empty() {
                continue;
            }
            let size = region.size();
            let len = row_bytes(&f, size.width as u32);
            let rows = size.height.div_ceil(f.block as usize);
            let from = if plane == 1 { data.add(row as usize * desc.height as usize) } else { data };
            if let Storage::Linear(memory) = &r.storage {
                self.wait(r.last_use.load(SeqCst), true);
                for z in 0..size.depth {
                    let to = at(&place, &f, region.left, region.top, region.front + z as u32);
                    copy_rows(from.add(z * slice as usize), row as usize, memory.contents().add(to), place.row, len, rows);
                }
                continue;
            }
            let packed = Place { offset: 0, row: len, slice: len * rows, rows, ..place };
            let Some(memory) = self.gpu.allocate_short(packed.slice * size.depth) else { return };
            for z in 0..size.depth {
                let to = memory.contents().add(z * packed.slice);
                copy_rows(from.add(z * slice as usize), row as usize, to, len, len, rows);
            }
            let _pool = Pool::new();
            self.lock().upload(r, sub, plane, &memory, &packed, &region);
        }
    }

    /// Shows a texture in a layer. Without a layer it only finishes the frame.
    pub fn present(&self, source: &Ref<Resource>, screen: Option<&Screen>, interval: u32, color_space: u32) {
        let _pool = Pool::new();
        crate::time_frame();
        // Let the GPU draw the frame while the window server releases a drawable.
        if interval == 0 && screen.is_some() {
            self.lock().flush();
        }
        let picture = screen.and_then(|s| s.next(source.desc.width, source.desc.height, interval));
        let latency = self.owner.device().latency.load(SeqCst) as usize;
        let wait_for = {
            let mut state = self.lock();
            state.show(source, picture.as_ref(), color_space);
            state.patience = PATIENCE;
            state.shown += 1;
            state.passes.clear();
            // The program may let go of the targets, and new ones may get their addresses.
            state.resolved.clear();
            let shown = state.shown;
            const KEPT: u64 = 60;
            state.resolves.retain(|_, frame| *frame + 1 >= shown);
            state.spares.retain(|_, (_, frame)| *frame + KEPT > shown);
            let serial = state.gpu.open.load(SeqCst);
            state.commit();
            state.frames.push_back(serial);
            if state.frames.len() > latency { state.frames.pop_front() } else { None }
        };
        if let Some(serial) = wait_for {
            self.gpu.wait(serial);
        }
        if let Some(file) = frame_file() {
            self.save_frame(source, &file);
            crate::restart_frame_time(); // saving is slow
        }
    }
    fn save_frame(&self, source: &Ref<Resource>, file: &std::path::Path) {
        let (width, height) = (source.desc.width, source.desc.height);
        let row = (width as usize * 4).next_multiple_of(256);
        let size = row * height as usize;
        let place = Place { offset: 0, row, slice: size, width, height, depth: 1, rows: height as usize };
        let region = Region { left: 0, top: 0, front: 0, right: width, bottom: height, back: 1 };
        let Some(memory) = self.gpu.allocate(size) else { return };
        let serial = {
            let mut state = self.lock();
            state.download(source, 0, 0, &memory, &place, &region);
            let serial = state.gpu.open.load(SeqCst);
            state.commit();
            serial
        };
        self.gpu.wait(serial);
        unsafe { write_frame(file, source.desc.format, width, height, memory.contents(), row) };
    }

    pub fn end_query(&self, q: &Ref<Query>) {
        let _pool = Pool::new();
        let mut state = self.lock();
        if q.counts_samples() {
            state.counting.retain(|c| c != q);
            state.count_samples();
        }
        if q.tracks_stream() {
            state.stream_queries.retain(|c| c != q);
        }
        let commands = (q.kind == query_kind::TIMESTAMP).then(|| Obj::retain(state.commands())).flatten();
        let mut answer = q.answer.lock().unwrap();
        answer.serial = self.gpu.open.load(SeqCst);
        answer.commands = commands;
    }
    pub fn begin_query(&self, q: &Ref<Query>) {
        if !q.counts_samples() && !q.tracks_stream() {
            return;
        }
        let _pool = Pool::new();
        let mut state = self.lock();
        *q.answer.lock().unwrap() = Answer::default();
        if q.counts_samples() {
            if !state.counting.contains(q) {
                state.counting.push(q.clone());
            }
            state.count_samples();
        }
        if q.tracks_stream() && !state.stream_queries.contains(q) {
            state.stream_queries.push(q.clone());
        }
    }
    /// The bytes of the answer, or None if the graphics card is not done.
    pub fn answer(&self, q: &Ref<Query>, flush: bool) -> Option<[u64; 11]> {
        let answer = q.answer.lock().unwrap();
        if answer.serial > self.gpu.finished() {
            let serial = answer.serial;
            drop(answer);
            if flush {
                self.wait(serial, false);
            }
            return None;
        }
        let mut out = [0; 11];
        match q.kind {
            query_kind::EVENT => out[0] = 1,
            query_kind::OCCLUSION | query_kind::OCCLUSION_PREDICATE => {
                out[0] = answer.counts.iter().map(|m| unsafe { (m.contents() as *const u64).read_volatile() }).sum();
                if q.kind == query_kind::OCCLUSION_PREDICATE {
                    out[0] = (out[0] != 0) as u64;
                }
            }
            query_kind::TIMESTAMP => {
                if let Some(commands) = &answer.commands {
                    // The time is only known a moment after the event.
                    msg!(commands.0, "waitUntilCompleted"; ());
                    out[0] = (msg!(commands.0, "GPUEndTime"; f64) * 1e9) as u64;
                }
            }
            query_kind::TIMESTAMP_DISJOINT => out[0] = 1_000_000_000,
            kind if query_kind::is_stream_statistics(kind) => {
                out[0] = answer.so_written;
                out[1] = answer.so_needed;
            }
            kind if query_kind::is_stream_overflow(kind) => out[0] = answer.so_overflow as u64,
            _ => {
                out = answer.numbers;
                answer.later.iter().for_each(|later| later.add_to(&mut out));
            }
        }
        Some(out)
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        let _pool = Pool::new();
        if let Ok(state) = self.state.get_mut() {
            state.commit();
            if !state.is_deferred() {
                // Partners keep each other alive. This one has no more work.
                let partners = std::mem::take(&mut *self.gpu.partners.lock().unwrap());
                drop(partners);
            }
        }
    }
}

/// Copies the data of UpdateSubresource, which the program is free to change right after the call.
/// A deferred context keeps this copy until its command list plays.
pub fn recorded_data(
    desc: &Desc, sub: u32, region: Option<Region>, data: *const u8, row: u32, slice: u32,
) -> Option<Vec<u8>> {
    if data.is_null() || sub >= desc.mips * desc.array {
        return None;
    }
    if desc.dimension == Dimension::Buffer {
        let (start, end) = region.map_or((0, desc.width), |b| (b.left, b.right.min(desc.width)));
        if start >= end {
            return None;
        }
        return Some(unsafe { std::slice::from_raw_parts(data, (end - start) as usize) }.to_vec());
    }
    let mut len = 0usize;
    for plane in 0..desc.planes() {
        let f = desc.plane_format(plane);
        let place = desc.place(sub, plane);
        let mut area = region.map_or(Region::whole(&place), |b| b.plane(plane));
        area.right = area.right.min(place.width.next_multiple_of(f.block));
        area.bottom = area.bottom.min(place.height.next_multiple_of(f.block));
        area.back = area.back.min(place.depth);
        if area.is_empty() {
            continue;
        }
        let size = area.size();
        let row_length = row_bytes(&f, size.width as u32);
        let rows = size.height.div_ceil(f.block as usize);
        let from = if plane == 1 { row as usize * desc.height as usize } else { 0 };
        let end = from + (size.depth - 1) * slice as usize + (rows - 1) * row as usize + row_length;
        len = len.max(end);
    }
    (len != 0).then(|| unsafe { std::slice::from_raw_parts(data, len) }.to_vec())
}

/// The byte where a texel is.
fn at(place: &Place, f: &format::Format, x: u32, y: u32, z: u32) -> usize {
    place.offset
        + z as usize * place.slice
        + (y / f.block) as usize * place.row
        + (x / f.block * f.bytes) as usize
}

// --- Encoders ---

fn valid_arguments(arguments: &Resource, at: u32, bytes: u32) -> bool {
    if arguments.desc.dimension != crate::resource::Dimension::Buffer || at % 4 != 0
        || at.checked_add(bytes).is_none_or(|end| end > arguments.desc.width) {
        once("indirect arguments are unaligned or outside the buffer".into());
        return false;
    }
    true
}

impl State {
    /// Whether this context only records commands, to play them later.
    pub fn is_deferred(&self) -> bool {
        self.log.is_some()
    }
    /// Remembers a command of a deferred context. The immediate context does without.
    pub fn record(&mut self, command: Command) {
        if let Some(log) = &mut self.log {
            log.push(command);
        }
    }
    /// Whether the predicate of the state lets a command through. Direct3D skips a command when
    /// the data of the predicate equals the value that the program gave, so programs pass FALSE
    /// to draw only when samples passed. Some predicates are only hints in Direct3D; here they
    /// are followed.
    fn allowed(&mut self) -> bool {
        self.meet_partners();
        let Some(query) = self.bound.predicate.clone() else { return true };
        let asked = self.bound.predicate_value != 0;
        let data = match query.kind {
            query_kind::OCCLUSION | query_kind::OCCLUSION_PREDICATE => self.query_has_samples(&query),
            query_kind::EVENT => true,
            kind if query_kind::is_stream_overflow(kind) => query.answer.lock().unwrap().so_overflow,
            _ => false,
        };
        data != asked
    }
    /// Reads how many samples of a query passed the tests. The graphics card may still be at it:
    /// then everything so far is sent off and waited for.
    fn query_has_samples(&mut self, query: &Ref<Query>) -> bool {
        let serial = query.answer.lock().unwrap().serial;
        if serial == 0 {
            return false; // the query has not ended
        }
        if !self.gpu.is_finished(serial) {
            self.commit();
            self.gpu.wait(serial);
        }
        let answer = query.answer.lock().unwrap();
        answer.counts.iter().any(|m| unsafe { (m.contents() as *const u64).read_volatile() } != 0)
    }
    fn commands(&mut self) -> Id {
        if self.commands.is_none() {
            self.commands = Obj::retain(msg!(self.gpu.queue.0, "commandBuffer"; Id));
        }
        self.commands.as_ref().expect("Metal makes no command buffer").0
    }
    /// Lets the next commands wait for everything that devices with shared resources have sent off.
    fn meet_partners(&mut self) {
        if !self.gpu.has_partners.load(SeqCst) || self.is_deferred() {
            return;
        }
        let gpu = self.gpu.clone();
        for (partner, met) in gpu.partners.lock().unwrap().iter_mut() {
            let sent = partner.open.load(SeqCst) - 1;
            if sent <= *met {
                continue;
            }
            *met = sent;
            if !partner.is_finished(sent) {
                self.end_encoder();
                msg!(self.commands(), "encodeWaitForEvent:value:", partner.event.0 => Id, sent => u64; ());
            }
        }
    }
    fn end_encoder(&mut self) {
        match std::mem::replace(&mut self.encoder, Encoder::None) {
            Encoder::None => {}
            Encoder::Render(e) | Encoder::Compute(e) | Encoder::Blit(e) => msg!(e.0, "endEncoding"; ()),
        }
        self.current_pipeline = None;
        self.changed = changed::ALL;
        self.targets_changed = true;
        self.open_targets.clear();
        self.pass_counts = false;
    }
    /// Sends off everything so far.
    pub fn commit(&mut self) {
        if self.is_deferred() {
            return;
        }
        self.end_encoder();
        if !self.clears.is_empty() {
            self.meet_partners();
        }
        self.finish_clears();
        let serial = self.gpu.open.load(SeqCst);
        let commands = self.commands();
        msg!(commands, "encodeSignalEvent:value:", self.gpu.event.0 => Id, serial => u64; ());
        crate::hud::watch(commands);
        self.gpu.send(self.commands.take());
        self.counts = None;
        self.gpu.open.store(serial + 1, SeqCst);
    }
    pub fn flush(&mut self) {
        if !self.is_deferred() && (self.commands.is_some() || !self.clears.is_empty()) {
            self.commit();
        }
    }
    /// The next drawing needs a new pass.
    pub fn targets_change(&mut self) {
        self.targets_changed = true;
    }
    fn blit(&mut self) -> Id {
        self.meet_partners();
        // Clears that still wait belong before what comes next.
        if let (Encoder::Blit(e), true) = (&self.encoder, self.clears.is_empty()) {
            return e.0;
        }
        self.end_encoder();
        self.finish_clears();
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "blitCommandEncoder"; Id)).expect("Metal makes no encoder");
        let id = e.0;
        name_pass(id, || "copies".to_owned());
        self.encoder = Encoder::Blit(e);
        id
    }
    fn compute(&mut self) -> Id {
        self.meet_partners();
        if let (Encoder::Compute(e), true) = (&self.encoder, self.clears.is_empty()) {
            return e.0;
        }
        self.end_encoder();
        self.finish_clears();
        self.told = Told::default();
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "computeCommandEncoder"; Id)).expect("Metal makes no encoder");
        let id = e.0;
        self.encoder = Encoder::Compute(e);
        id
    }
    /// For shaders of our own, which get their buffers directly. So nothing in `told` is true after them.
    fn compute_for_us(&mut self) -> Id {
        let e = self.compute();
        self.told = Told::default();
        e
    }
    /// Starts a pass whose vertex function writes memory and draws nothing.
    fn capture_encoder(&mut self) -> Option<Id> {
        const BGRA8_UNORM: u32 = 80;
        self.end_encoder();
        self.finish_clears();
        if self.capture_target.is_none() {
            self.capture_target = spare_texture(self.gpu.device, (1, 1, BGRA8_UNORM));
        }
        let texture = self.capture_target.as_ref()?.0;
        let pass = metal::new(c"MTLRenderPassDescriptor");
        let c = msg!(msg!(pass.0, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", texture => Id; ());
        msg!(c, "setLoadAction:", 0 => usize; ());
        msg!(c, "setStoreAction:", 0 => usize; ());
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "renderCommandEncoderWithDescriptor:", pass.0 => Id; Id))?;
        let id = e.0;
        self.encoder = Encoder::Render(e);
        self.told = Told::default();
        Some(id)
    }

    // --- Clearing ---

    pub fn clear(&mut self, view: Ref<View>, color: [f32; 4], mut depth: Option<f32>, mut stencil: Option<u8>) {
        if self.is_deferred() {
            return self.record(Command::Clear { view, color, depth, stencil });
        }
        if !self.allowed() {
            return;
        }
        // Drawing that came before has to stay before.
        if let Encoder::Render(_) = self.encoder {
            self.end_encoder();
        }
        if let Some(i) = self.clears.iter().position(|c| same_target(&c.view, &view)) {
            let old = self.clears.remove(i);
            depth = depth.or(old.depth);
            stencil = stencil.or(old.stencil);
        }
        self.resolved.retain(|r| r.target != view.resource.address());
        self.clears.push(Clear { view, color, depth, stencil });
    }
    /// Clears in passes of their own.
    fn finish_clears(&mut self) {
        for clear in std::mem::take(&mut self.clears) {
            let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
            let is_depth = clear.view.kind == ViewKind::DepthStencil;
            if is_depth {
                Attachment::of(&clear.view).depth(pass, clear.depth, clear.stencil);
            } else {
                Attachment::of(&clear.view).color(pass, 0, Some(clear.color));
            }
            set_layers(pass, clear.view.slices);
            clear.view.resource.note_use(self.gpu.open.load(SeqCst), true);
            let commands = self.commands();
            let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
            name_pass(e, || format!("only clear {}", describe(&clear.view)));
            msg!(e, "endEncoding"; ());
        }
    }

    // --- Copying ---

    fn copy_bytes(&mut self, from: &Memory, from_offset: usize, to: &Memory, to_offset: usize, len: usize) {
        let (from_at, to_at) = (from.offset + from_offset, to.offset + to_offset);
        // Metal blits require offsets and lengths that are multiples of 4.
        let whole = if (from_at | to_at) % 4 == 0 { len & !3 } else { 0 };
        if whole > 0 {
            let blit = self.blit();
            msg!(blit, "copyFromBuffer:sourceOffset:toBuffer:destinationOffset:size:",
                from.buffer() => Id, from_at => usize, to.buffer() => Id, to_at => usize, whole => usize; ());
        }
        if len > whole {
            static COPY: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
            const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
kernel void copy(device uchar* to [[buffer(0)]], const device uchar* from [[buffer(1)]],
                 constant ulong2& at [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    to[at.x + i] = from[at.y + i];
}";
            let Some(shader) = COPY.get_or_init(|| compute_pipeline(SOURCE, "copy")) else { return };
            let at = [(to_at + whole) as u64, (from_at + whole) as u64];
            let e = self.compute_for_us();
            msg!(e, "setComputePipelineState:", shader.0 => Id; ());
            msg!(e, "setBuffer:offset:atIndex:", to.buffer() => Id, 0 => usize, 0 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", from.buffer() => Id, 0 => usize, 1 => usize; ());
            msg!(e, "setBytes:length:atIndex:", at.as_ptr() => *const u64, 16 => usize, 2 => usize; ());
            let size = |width| Size { width, height: 1, depth: 1 };
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", size(len - whole) => Size, size(32) => Size; ());
        }
    }
    /// Copies memory to a region of a texture. `place` tells where the region starts in memory,
    /// the length of its rows, and the size of the mip level.
    fn upload(&mut self, r: &Ref<Resource>, sub: u32, plane: usize, memory: &Memory, place: &Place, region: &Region) {
        let Some(texture) = r.texture(plane) else { return };
        let mut size = region.size();
        // Compressed blocks at the edge of small levels reach over it.
        size.width = size.width.min((place.width - region.left) as usize);
        size.height = size.height.min((place.height - region.top) as usize);
        if format::has_stencil(msg!(texture, "pixelFormat"; usize) as u32) {
            return once("copying to a depth buffer with a stencil is not supported".into());
        }
        let blit = self.blit();
        msg!(blit,
            "copyFromBuffer:sourceOffset:sourceBytesPerRow:sourceBytesPerImage:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
            memory.buffer() => Id, memory.offset + place.offset => usize, place.row => usize, place.slice => usize, size => Size,
            texture => Id, (sub / r.desc.mips) as usize => usize, (sub % r.desc.mips) as usize => usize,
            region.origin() => Origin; ());
        r.note_use(self.gpu.open.load(SeqCst), true);
    }
    /// The other way round.
    fn download(&mut self, r: &Ref<Resource>, sub: u32, plane: usize, memory: &Memory, place: &Place, region: &Region) {
        let Some(texture) = r.texture(plane) else { return };
        if format::has_stencil(msg!(texture, "pixelFormat"; usize) as u32) {
            return self.download_depth_stencil(r, sub, texture, memory, place, region);
        }
        let blit = self.blit();
        msg!(blit,
            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:destinationBytesPerRow:destinationBytesPerImage:",
            texture => Id, (sub / r.desc.mips) as usize => usize, (sub % r.desc.mips) as usize => usize,
            region.origin() => Origin, region.size() => Size, memory.buffer() => Id, memory.offset + place.offset => usize,
            place.row => usize, place.slice => usize; ());
        r.note_use(self.gpu.open.load(SeqCst), false);
    }
    /// Metal blits depth and stencil of a combined texture separately, so pack them as Direct3D
    /// lays them out in memory.
    fn download_depth_stencil(
        &mut self, r: &Ref<Resource>, sub: u32, texture: Id, memory: &Memory, place: &Place, region: &Region,
    ) {
        let Some(bytes) = format::depth_stencil_bytes(r.desc.format) else {
            return once("reading this depth-stencil format is not supported".into());
        };
        let size = region.size();
        let depth_row = size.width * 4;
        let stencil_row = size.width.next_multiple_of(4);
        let Some(depth) = self.gpu.allocate_short(depth_row * size.height) else { return };
        let Some(stencil) = self.gpu.allocate_short(stencil_row * size.height) else { return };
        const DEPTH_FROM_DEPTH_STENCIL: usize = 1;
        const STENCIL_FROM_DEPTH_STENCIL: usize = 2;
        let (slice, level) = ((sub / r.desc.mips) as usize, (sub % r.desc.mips) as usize);
        let blit = self.blit();
        msg!(blit,
            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:\
             destinationBytesPerRow:destinationBytesPerImage:options:",
            texture => Id, slice => usize, level => usize, region.origin() => Origin, size => Size,
            depth.buffer() => Id, depth.offset => usize, depth_row => usize, depth_row * size.height => usize,
            DEPTH_FROM_DEPTH_STENCIL => usize; ());
        msg!(blit,
            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:\
             destinationBytesPerRow:destinationBytesPerImage:options:",
            texture => Id, slice => usize, level => usize, region.origin() => Origin, size => Size,
            stencil.buffer() => Id, stencil.offset => usize, stencil_row => usize, stencil_row * size.height => usize,
            STENCIL_FROM_DEPTH_STENCIL => usize; ());

        const PACK_24: &str = "\
#include <metal_stdlib>
using namespace metal;
kernel void pack(device uint* out [[buffer(0)]], const device float* depth [[buffer(1)]],
                 const device uchar* stencil [[buffer(2)]], constant uint4& layout [[buffer(3)]],
                 uint2 at [[thread_position_in_grid]]) {
    if (at.x >= layout.x || at.y >= layout.y) return;
    uint index = at.y * layout.x + at.x;
    uint d = uint(rint(clamp(depth[index], 0.0f, 1.0f) * 16777215.0f));
    out[at.y * layout.z + at.x] = d | (uint(stencil[index]) << 24);
}";
        const PACK_32: &str = "\
#include <metal_stdlib>
using namespace metal;
kernel void pack(device uint* out [[buffer(0)]], const device float* depth [[buffer(1)]],
                 const device uchar* stencil [[buffer(2)]], constant uint4& layout [[buffer(3)]],
                 uint2 at [[thread_position_in_grid]]) {
    if (at.x >= layout.x || at.y >= layout.y) return;
    uint index = at.y * layout.x + at.x;
    uint word = at.y * layout.z + at.x * 2;
    out[word] = as_type<uint>(depth[index]);
    out[word + 1] = uint(stencil[index]);
    out[word + 2] = 0;
    out[word + 3] = 0;
}";
        let pipeline = if bytes == 4 {
            static PACK: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
            PACK.get_or_init(|| compute_pipeline(PACK_24, "pack"))
        } else {
            static PACK: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
            PACK.get_or_init(|| compute_pipeline(PACK_32, "pack"))
        };
        let Some(pipeline) = pipeline else { return };
        let e = self.compute_for_us();
        msg!(e, "setComputePipelineState:", pipeline.0 => Id; ());
        msg!(e, "setBuffer:offset:atIndex:", memory.buffer() => Id,
            memory.offset + place.offset => usize, 0 => usize; ());
        msg!(e, "setBuffer:offset:atIndex:", depth.buffer() => Id, depth.offset => usize, 1 => usize; ());
        msg!(e, "setBuffer:offset:atIndex:", stencil.buffer() => Id, stencil.offset => usize, 2 => usize; ());
        let layout = [size.width as u32, size.height as u32, (place.row / 4) as u32, 0];
        msg!(e, "setBytes:length:atIndex:", layout.as_ptr() => *const u32, 16 => usize, 3 => usize; ());
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", size => Size,
            Size { width: 8, height: 8, depth: 1 } => Size; ());
        r.note_use(self.gpu.open.load(SeqCst), false);
    }

    pub fn copy(
        &mut self, to: &Ref<Resource>, to_sub: u32, corner: [u32; 3], from: &Ref<Resource>, from_sub: u32, region: Option<Region>,
    ) {
        if self.is_deferred() {
            let command = Command::Copy { to: to.clone(), to_sub, corner, from: from.clone(), from_sub, region };
            return self.record(command);
        }
        if !self.allowed() {
            return;
        }
        self.resolved.retain(|r| r.target != to.address());
        let (d, s) = (&to.desc, &from.desc);
        if to_sub >= d.mips * d.array || from_sub >= s.mips * s.array {
            return;
        }
        let serial = self.gpu.open.load(SeqCst);
        if d.dimension == Dimension::Buffer || s.dimension == Dimension::Buffer {
            let (Storage::Buffer(a), Storage::Buffer(b)) = (&to.storage, &from.storage) else { return };
            let (start, end) = region.map_or((0, s.width), |b| (b.left, b.right.min(s.width)));
            let len = end.saturating_sub(start).min(d.width.saturating_sub(corner[0]));
            if len == 0 {
                return;
            }
            let (a, b) = (a.lock().unwrap().clone(), b.lock().unwrap().clone());
            self.copy_bytes(&b, start as usize, &a, corner[0] as usize, len as usize);
            to.note_use(serial, true);
            from.note_use(serial, false);
            return;
        }

        for plane in 0..d.planes().min(s.planes()) {
            let (df, sf) = (d.plane_format(plane), s.plane_format(plane));
            if df.bytes != sf.bytes {
                return once("copying between formats of different size".into());
            }
            let (dp, sp) = (d.place(to_sub, plane), s.place(from_sub, plane));
            let half = |n: u32| if plane == 1 { n / 2 } else { n };
            let [x, y, z] = [half(corner[0]), half(corner[1]), corner[2]];
            let mut region = region.map_or(Region::whole(&sp), |b| b.plane(plane));
            // Nothing outside of either texture. Compressed textures count in blocks.
            region.right = region.right.min(sp.width);
            region.bottom = region.bottom.min(sp.height);
            region.back = region.back.min(sp.depth);
            if region.is_empty() || x >= dp.width || y >= dp.height || z >= dp.depth {
                continue;
            }
            let blocks = |pixels: u32, from: u32, to: u32| pixels.div_ceil(from) * to;
            let across = |n: u32| if df.block == sf.block { n } else { blocks(n, sf.block, df.block) };
            let target = Region {
                left: x, top: y, front: z,
                right: (x + across(region.right - region.left)).min(dp.width),
                bottom: (y + across(region.bottom - region.top)).min(dp.height),
                back: (z + region.back - region.front).min(dp.depth),
            };
            if df.block == sf.block {
                region.right = region.left + target.right - target.left;
                region.bottom = region.top + target.bottom - target.top;
            }
            region.back = region.front + target.back - target.front;

            let from_at = at(&sp, &sf, region.left, region.top, region.front);
            let to_at = at(&dp, &df, x, y, z);
            match (&to.storage, &from.storage) {
                (Storage::Texture(a), Storage::Texture(b)) => {
                    let (a, b) = (a[plane].0, b[plane].0);
                    if msg!(a, "pixelFormat"; usize) == msg!(b, "pixelFormat"; usize) {
                        let blit = self.blit();
                        msg!(blit,
                            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
                            b => Id, (from_sub / s.mips) as usize => usize, (from_sub % s.mips) as usize => usize,
                            region.origin() => Origin, region.size() => Size,
                            a => Id, (to_sub / d.mips) as usize => usize, (to_sub % d.mips) as usize => usize,
                            target.origin() => Origin; ());
                    } else if d.samples == 1 {
                        // Metal only copies between equal formats, but memory has none.
                        let size = region.size();
                        let row = row_bytes(&sf, size.width as u32);
                        let rows = size.height.div_ceil(sf.block as usize);
                        let packed = Place { offset: 0, row, slice: row * rows, rows, ..dp };
                        let Some(memory) = self.gpu.allocate_short(packed.slice * size.depth) else { return };
                        self.download(from, from_sub, plane, &memory, &packed, &region);
                        self.upload(to, to_sub, plane, &memory, &packed, &target);
                    }
                }
                (Storage::Linear(memory), Storage::Texture(_)) => {
                    self.download(from, from_sub, plane, memory, &Place { offset: to_at, ..dp }, &region);
                }
                (Storage::Texture(_), Storage::Linear(memory)) => {
                    let place = Place { offset: from_at, width: dp.width, height: dp.height, ..sp };
                    self.upload(to, to_sub, plane, memory, &place, &target);
                }
                (Storage::Linear(a), Storage::Linear(b)) => {
                    let size = region.size();
                    let len = row_bytes(&sf, size.width as u32);
                    let blit = self.blit();
                    for z in 0..size.depth {
                        for row in 0..size.height.div_ceil(sf.block as usize) {
                            msg!(blit, "copyFromBuffer:sourceOffset:toBuffer:destinationOffset:size:",
                                b.buffer() => Id, b.offset + from_at + z * sp.slice + row * sp.row => usize,
                                a.buffer() => Id, a.offset + to_at + z * dp.slice + row * dp.row => usize, len => usize; ());
                        }
                    }
                }
                _ => return,
            }
            to.note_use(serial, true);
            from.note_use(serial, false);
        }
    }

    pub fn resolve(&mut self, to: &Ref<Resource>, to_sub: u32, from: &Ref<Resource>, from_sub: u32) {
        if self.is_deferred() {
            let command = Command::Resolve { to: to.clone(), to_sub, from: from.clone(), from_sub };
            return self.record(command);
        }
        if !self.allowed() {
            return;
        }
        if from.desc.samples == 1 {
            return self.copy(to, to_sub, [0; 3], from, from_sub, None);
        }
        let (Some(a), Some(b)) = (to.texture(0), from.texture(0)) else { return };
        if msg!(a, "pixelFormat"; usize) != msg!(b, "pixelFormat"; usize) || format::is_depth(msg!(a, "pixelFormat"; usize) as u32) {
            return once("resolving between these formats is not supported".into());
        }
        let serial = self.gpu.open.load(SeqCst);
        // All samples are equal after a clear, which can go on waiting for a pass then.
        let clear = self.clears.iter().find(|c| c.view.resource == *from && from.desc.array == 1);
        if let (Some(color), true) = (clear.map(|c| c.color), to.desc.bind & bind::RENDER_TARGET != 0) {
            self.end_encoder();
            let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
            let (level, slice) = (to_sub % to.desc.mips, to_sub / to.desc.mips);
            Attachment { texture: a, pixel: 0, level, slice, is_3d: false }.color(pass, 0, Some(color));
            let commands = self.commands();
            let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
            name_pass(e, || format!("clear instead of resolve {:x}", to.address() & 0xffffff));
            msg!(e, "endEncoding"; ());
            to.note_use(serial, true);
            return;
        }
        if let Some(nth) = self.passes.get(&from.address()) {
            self.resolves.insert((from.address(), *nth), self.shown);
        }
        let done = self.resolved.iter().find(|r| r.target == from.address()).map(|r| r.spare.clone());
        if let Some(spare) = done {
            let blit = self.blit();
            let size = Size { width: from.desc.width as usize, height: from.desc.height as usize, depth: 1 };
            msg!(blit,
                "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
                spare.0 => Id, 0 => usize, 0 => usize, Origin::default() => Origin, size => Size,
                a => Id, (to_sub / to.desc.mips) as usize => usize, (to_sub % to.desc.mips) as usize => usize,
                Origin::default() => Origin; ());
            to.note_use(serial, true);
            from.note_use(serial, false);
            return;
        }
        self.end_encoder();
        self.finish_clears();
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", b => Id; ());
        msg!(c, "setSlice:", from_sub as usize => usize; ());
        msg!(c, "setResolveTexture:", a => Id; ());
        msg!(c, "setResolveSlice:", (to_sub / to.desc.mips) as usize => usize; ());
        msg!(c, "setResolveLevel:", (to_sub % to.desc.mips) as usize => usize; ());
        msg!(c, "setLoadAction:", LOAD => usize; ());
        msg!(c, "setStoreAction:", STORE_AND_RESOLVE => usize; ());
        let commands = self.commands();
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        name_pass(e, || format!("only resolve {:x} to {:x}", from.address() & 0xffffff, to.address() & 0xffffff));
        msg!(e, "endEncoding"; ());
        to.note_use(serial, true);
        from.note_use(serial, false);
    }
    pub fn generate_mips(&mut self, view: &Ref<View>) {
        if self.is_deferred() {
            return self.record(Command::GenerateMips(view.clone()));
        }
        let Some(texture) = &view.texture else { return };
        if view.levels < 2 || view.resource.desc.bind & bind::RENDER_TARGET == 0 {
            return;
        }
        let blit = self.blit();
        msg!(blit, "generateMipmapsForTexture:", texture.0 => Id; ());
        view.resource.note_use(self.gpu.open.load(SeqCst), true);
    }
    pub fn copy_count(&mut self, to: &Ref<Resource>, offset: u32, view: &Ref<View>) {
        if self.is_deferred() {
            let command = Command::CopyCount { to: to.clone(), offset, view: view.clone() };
            return self.record(command);
        }
        let Some(counter) = view.counter.lock().unwrap().clone() else { return };
        let Some(target) = to.memory() else { return };
        self.copy_bytes(&counter, 0, &target, offset as usize, 4);
        to.note_use(self.gpu.open.load(SeqCst), true);
    }

    /// Fills an unordered access view. The bits of the values are those of floating-point
    /// numbers if `is_float`.
    pub fn clear_uav(&mut self, view: &Ref<View>, values: [u32; 4], is_float: bool) {
        if self.is_deferred() {
            let command = Command::ClearUav { view: view.clone(), values, is_float };
            return self.record(command);
        }
        if !self.allowed() {
            return;
        }
        let serial = self.gpu.open.load(SeqCst);
        let Some(f) = (match view.bytes {
            Some(bytes) if bytes.is_raw => {
                let Some(target) = view.resource.memory() else { return };
                let [value, ..] = values;
                let byte = value as u8;
                if value == u32::from_ne_bytes([byte; 4]) {
                    let blit = self.blit();
                    let range = Range { start: target.offset + bytes.start, len: bytes.len & !3 };
                    msg!(blit, "fillBuffer:range:value:", target.buffer() => Id, range => Range, byte => u8; ());
                } else {
                    let Some(source) = self.gpu.allocate_short(bytes.len) else { return };
                    unsafe { std::slice::from_raw_parts_mut(source.contents() as *mut u32, bytes.len / 4).fill(value) };
                    self.copy_bytes(&source, 0, &target, bytes.start, bytes.len & !3);
                }
                return view.resource.note_use(serial, true);
            }
            _ => format::format(view.format),
        }) else {
            return;
        };
        let (texture, metal_type) = match &view.texture {
            Some(texture) => (texture.0, msg!(texture.0, "textureType"; usize)),
            None => {
                let Some(texture) = view.resource.memory().and_then(|m| view.texels(&m)) else { return };
                (texture, 9)
            }
        };
        let pipeline = self.clear_shaders.entry((metal_type, f.kind as u8)).or_insert_with(|| clear_shader(metal_type, f.kind));
        let Some(pipeline) = pipeline.clone() else { return };
        let mut values = values;
        if is_float && f.kind != Numbers::Float {
            values = values.map(|v| f32::from_bits(v) as i32 as u32);
        }
        let e = self.compute_for_us();
        clear_texture(e, &pipeline, texture, view.lead(), values);
        self.changed = changed::ALL;
        view.resource.note_use(serial, true);
    }

    // --- Counting samples ---

    /// Called when queries start or end, and with each new pass.
    fn count_samples(&mut self) {
        const DISABLED: usize = 0;
        const COUNTING: usize = 2;
        const ROOM: usize = 65536;
        let Encoder::Render(e) = &self.encoder else { return };
        if self.counting.is_empty() {
            if self.pass_counts {
                msg!(e.0, "setVisibilityResultMode:offset:", DISABLED => usize, 0 => usize; ());
            }
            return;
        }
        match &mut self.counts {
            Some((memory, used)) if self.pass_counts && *used + 8 <= ROOM => {
                msg!(e.0, "setVisibilityResultMode:offset:", COUNTING => usize, *used => usize; ());
                let slot = memory.at(*used);
                *used += 8;
                let per_pixel = self.bound.samples();
                self.counts_pixels = self.bound.stages[PIXEL].shader.is_some();
                for q in &self.counting {
                    let mut answer = q.answer.lock().unwrap();
                    if q.kind != query_kind::PIPELINE {
                        answer.counts.push(slot.clone());
                    } else if self.counts_pixels {
                        answer.later.push(Later::Samples { memory: slot.clone(), per_pixel });
                    }
                }
            }
            // The pass has no memory for it. The next one gets some.
            _ => self.end_encoder(),
        }
    }
    fn counts_pipeline(&self) -> bool {
        self.counting.iter().any(|q| q.kind == query_kind::PIPELINE)
    }
    /// Changes the answers of all queries for the statistics of the pipeline.
    fn note_work(&self, mut change: impl FnMut(&mut Answer)) {
        for q in self.counting.iter().filter(|q| q.kind == query_kind::PIPELINE) {
            change(&mut q.answer.lock().unwrap());
        }
    }
    /// Whether what comes out of the vertex or the geometry shader is drawn, and does not only go to buffers.
    fn is_drawn(&self) -> bool {
        self.bound.stages[GEOMETRY].shader.as_ref().and_then(|s| s.streams.as_ref()).is_none_or(|s| s.draws)
    }
    /// Whether a shader makes other primitives than those of the draw call.
    fn changes_primitives(&self) -> bool {
        self.bound.topology > 32 || self.bound.stages[GEOMETRY].shader.as_ref().is_some_and(|s| s.code.geometry().is_some())
    }
    fn note_draw(&self, count: u32, instances: u32) {
        let is_drawn = self.is_drawn() && !self.changes_primitives();
        self.note_work(|answer| statistics::add_draw(&mut answer.numbers, self.bound.topology, count, instances, is_drawn));
    }
    /// The program may change the arguments of an indirect call before it asks for the statistics.
    fn kept_arguments(&mut self, arguments: &Ref<Resource>, at: u32) -> Option<Memory> {
        const SIZE: usize = 12;
        if !self.counts_pipeline() {
            return None;
        }
        let copy = self.gpu.allocate_short(SIZE)?;
        self.copy_bytes(&arguments.memory()?, at as usize, &copy, 0, SIZE);
        arguments.note_use(self.gpu.open.load(SeqCst), false);
        Some(copy)
    }
    fn memory_for_counts(&mut self, pass: Id) {
        const ROOM: usize = 65536;
        const RESERVE: usize = 1024;
        if self.counting.is_empty() {
            return;
        }
        if self.counts.as_ref().is_none_or(|(_, used)| used + RESERVE > ROOM) {
            let Some(memory) = self.gpu.allocate(ROOM) else { return };
            unsafe { memory.contents().write_bytes(0, ROOM) };
            // Passes without counting still write to the first place.
            self.counts = Some((memory, 8));
        }
        let buffer = self.counts.as_ref().unwrap().0.buffer();
        msg!(pass, "setVisibilityResultBuffer:", buffer => Id; ());
        self.pass_counts = true;
    }

    // --- Drawing ---

    /// The bound targets with their places.
    fn bound_targets(&self) -> impl Iterator<Item = OpenTarget> + '_ {
        let all = self.bound.targets.iter().chain([&self.bound.depth_target]).enumerate();
        // Shaders can read depth that is only tested, but not what was written before in the same pass.
        all.filter_map(|(i, v)| v.as_ref().map(|v| (i, Attachment::of(v), v.slices, v.read_only)))
    }
    fn begin_pass(&mut self) -> Option<Id> {
        self.end_encoder();
        // Clears of other targets cannot be a part of this pass.
        let is_bound = |b: &Bound, c: &Clear| {
            b.targets.iter().chain([&b.depth_target]).flatten().any(|v| same_target(v, &c.view))
        };
        let (mine, others) = std::mem::take(&mut self.clears).into_iter().partition(|c| is_bound(&self.bound, c));
        self.clears = others;
        self.finish_clears();
        let clears: Vec<Clear> = mine;
        let find = |v: &Ref<View>| clears.iter().find(|c| same_target(&c.view, v));

        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let serial = self.gpu.open.load(SeqCst);
        let mut used = Vec::new();
        let (mut width, mut height, mut slices) = (u32::MAX, u32::MAX, u32::MAX);
        for (i, view) in self.bound.targets.iter().chain([&self.bound.depth_target]).enumerate() {
            let Some(view) = view else { continue };
            let clear = find(view);
            if i < TARGETS {
                Attachment::of(view).color(pass, i, clear.map(|c| c.color));
                let desc = &view.resource.desc;
                if desc.samples > 1 && desc.array == 1 {
                    let target = view.resource.address();
                    let nth = self.passes.entry(target).or_insert(0);
                    *nth += 1;
                    self.resolved.retain(|r| r.target != target);
                    let is_usual = view.resource.texture(0).is_some_and(|t| msg!(t, "pixelFormat"; usize) == view.pixel as usize);
                    if is_usual && self.resolves.contains_key(&(target, *nth)) {
                        let key = (desc.width, desc.height, view.pixel);
                        let shown = self.shown;
                        let made = || Some((spare_texture(self.gpu.device, key)?, shown));
                        let found = self.spares.remove(&key).or_else(made).map(|(spare, _)| spare);
                        self.spares.extend(found.clone().map(|spare| (key, (spare, shown))));
                        // Two targets of a pass cannot share one.
                        let is_free = |s: &Obj| !used.contains(s);
                        if let Some(spare) = found.filter(is_free) {
                            let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", i => usize; Id);
                            msg!(c, "setResolveTexture:", spare.0 => Id; ());
                            msg!(c, "setStoreAction:", STORE_AND_RESOLVE => usize; ());
                            self.resolved.retain(|r| r.spare != spare);
                            used.push(spare.clone());
                            self.resolved.push(Resolved { target, spare });
                        }
                    }
                }
            } else {
                Attachment::of(view).depth(pass, clear.and_then(|c| c.depth), clear.and_then(|c| c.stencil));
            }
            view.resource.note_use(serial, true);
            view.resource.note_drawing(self.shown);
            let (w, h, _) = view.resource.desc.size(view.first_level);
            (width, height, slices) = (width.min(w), height.min(h), slices.min(view.slices));
        }
        if width == u32::MAX {
            // Only writes to unordered access views.
            let [_, _, w, h, ..] = *self.bound.viewports.first()?;
            (width, height, slices) = ((w as u32).clamp(1, 16384), (h as u32).clamp(1, 16384), 1);
            msg!(pass, "setRenderTargetWidth:", width as usize => usize; ());
            msg!(pass, "setRenderTargetHeight:", height as usize => usize; ());
            msg!(pass, "setDefaultRasterSampleCount:", 1 => usize; ());
        }
        set_layers(pass, slices);
        self.memory_for_counts(pass);
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id))?;
        crate::hud::count_pass(self.bound.targets.iter().any(Option::is_some).then_some((width, height)));
        let id = e.0;
        name_pass(id, || {
            let targets = self.bound.targets.iter().chain([&self.bound.depth_target]).flatten();
            let how = |view| if find(view).is_some() { "clear" } else { "load" };
            targets.map(|view| format!("{} {} ", how(view), describe(view))).collect()
        });
        self.encoder = Encoder::Render(e);
        self.told = Told::default();
        self.target_size = (width, height);
        self.targets_changed = false;
        self.open_targets = self.bound_targets().collect();
        self.count_samples();
        Some(id)
    }

    /// Gets everything ready. Returns the encoder and the MTLPrimitiveType.
    fn prepare(&mut self) -> Option<(Id, usize)> {
        let tess = self.tess.is_some();
        let gs = self.gs.as_ref().map(|state| state.output);
        let (primitive, class) = if tess {
            (3, 3)
        } else if let Some(gs) = gs {
            match gs.output {
                1 => (0, 1),
                2 | 3 => (1, 2),
                4 | 5 => (3, 3),
                other => {
                    once(format!("geometry shader output {other} is not supported"));
                    return None;
                }
            }
        } else {
            match self.bound.topology {
                1 => (0, 1),
                2 => (1, 2),
                3 => (2, 2),
                4 => (3, 3),
                5 => (4, 3),
                other => {
                    once(format!("primitives of the kind {other} are not supported"));
                    return None;
                }
            }
        };
        const TRIANGLES: usize = 3;
        let joinable = |s: &Ref<Shader>| s.streams.is_some() || (s.stage == Stage::Geometry && class == TRIANGLES);
        if gs.is_none() && self.bound.stages[GEOMETRY].shader.as_ref().is_some_and(|s| !joinable(s)) {
            return None;
        }
        if self.bound.viewports.is_empty() || self.bound.sample_mask & u32::MAX >> (32 - self.bound.samples()) == 0 {
            return None;
        }
        if self.counts_pipeline() && self.counts_pixels != self.bound.stages[PIXEL].shader.is_some() {
            self.count_samples();
        }
        // Programs also set other targets and then these again, without drawing in between. A new pass for that would
        // make the graphics card write the whole picture to the memory and read it again.
        let is_same = |s: &State| !s.open_targets.is_empty() && s.bound_targets().eq(s.open_targets.iter().copied());
        let goes_on = !self.targets_changed || self.clears.is_empty() && is_same(self);
        let e = match &self.encoder {
            Encoder::Render(e) if goes_on => e.0,
            _ => self.begin_pass()?,
        };
        self.targets_changed = false;
        crate::hud::count_draw();
        let changed = self.changed;
        if changed == 0 {
            return Some((e, primitive));
        }
        if changed & changed::PIPELINE != 0 {
            self.set_pipeline(e, class)?;
        }
        if changed & changed::FIXED != 0 {
            self.set_fixed(e);
        }
        if tess {
            for (source, target) in [(DOMAIN, VERTEX), (PIXEL, PIXEL)] {
                if changed & (changed::stage(source) | changed::constants(source) | changed::PIPELINE) != 0 {
                    let dual = source == PIXEL && self.bound.blend.as_ref().is_some_and(|b| b.dual_source);
                    let role = if dual { Role::DualSource } else { Role::Usual };
                    if let Some(shader) = self.bound.stages[source].shader.clone() {
                        let code = if source == PIXEL { shader.code.without_samples(self.bound.hidden()) } else { shader.code.clone() };
                        self.bind_code(e, source, target, &code, role);
                    }
                }
            }
        } else if gs.is_some() {
            if changed & (changed::stage(PIXEL) | changed::constants(PIXEL) | changed::PIPELINE) != 0 {
                self.bind(e, PIXEL);
            }
        } else {
            for stage in [VERTEX, PIXEL] {
                if changed & changed::stage(stage) != 0 {
                    self.bind(e, stage);
                } else if changed & changed::constants(stage) != 0 {
                    self.bind_constants(e, stage);
                }
            }
        }
        if changed & changed::VERTICES != 0 && !tess && gs.is_none() {
            self.bind_vertices(e);
        }
        self.changed = 0;
        Some((e, primitive))
    }

    fn set_pipeline(&mut self, e: Id, topology: usize) -> Option<()> {
        let from_vertex = self.gs.as_ref().and_then(|state| state.from_vertex);
        let b = &self.bound;
        let tess_active = self.tess.is_some();
        let gs_active = self.gs.is_some();
        let geometry_shader = b.stages[GEOMETRY].shader.as_ref();
        let vertex = if tess_active {
            b.stages[DOMAIN].shader.as_ref()?
        } else if gs_active && from_vertex.is_none() {
            match self.gs.as_ref().and_then(|state| state.source.as_ref()) {
                Some(source) => source,
                None => geometry_shader?,
            }
        } else {
            b.stages[VERTEX].shader.as_ref()?
        };
        let pixel = b.stages[PIXEL].shader.as_ref();
        let geometry = if tess_active || gs_active {
            None
        } else {
            b.stages[2..COMPUTE].iter().find_map(|s| s.shader.as_ref()).filter(|g| g.streams.is_none())
        };
        let hull = if tess_active { b.stages[HULL].shader.as_ref() } else { None };
        let blend: &Blend = b.blend.as_deref().unwrap_or(Blend::default());
        let third = if tess_active {
            hull.map_or(0, |h| h.id)
        } else if gs_active {
            0
        } else {
            geometry.map_or(0, |g| g.id)
        };
        let mut key = PipelineKey {
            shaders: [vertex.id, pixel.map_or(0, |p| p.id), third],
            layout: b.layout.as_ref().map_or(0, |l| l.id),
            blend: blend.id,
            strides: [0; VERTEX_BUFFERS],
            colors: std::array::from_fn(|i| b.targets[i].as_ref().map_or(0, |t| t.pixel)),
            depth: b.depth_target.as_ref().map_or(0, |t| t.pixel),
            samples: b.samples(),
            hidden: b.hidden(),
            topology,
            generated: from_vertex.unwrap_or(0),
        };
        for a in b.layout.iter().flat_map(|l| l.attributes.iter()) {
            key.strides[a.slot as usize] = b.vertices[a.slot as usize].as_ref().map_or(0, |v| v.stride);
        }
        if self.current_pipeline.as_ref() == Some(&key) {
            return Some(());
        }
        if !self.pipelines.contains_key(&key) {
            let patch = if tess_active {
                let tess = hull?.hull.as_ref()?;
                Some(crate::dxil::Patch::new(
                    tess.tess.input_count, tess.tess.output_count, tess.tess.domain, tess.tess.partition,
                    tess.tess.primitive, tess.tess.most,
                ))
            } else {
                None
            };
            let generated = if gs_active {
                match vertex.code.output_vertex(from_vertex) {
                    Ok(source) => Some(source),
                    Err(e) => {
                        once(format!("a generated vertex shader cannot be drawn: {e}"));
                        return None;
                    }
                }
            } else {
                None
            };
            let vertex_code = if tess_active || gs_active {
                vertex.code.clone()
            } else {
                b.layout.as_ref().map_or(vertex.code.clone(), |l| vertex.code.for_layout(&l.attributes))
            };
            let recipe = Recipe {
                key: key.clone(),
                vertex: vertex_code,
                pixel: pixel.map(|p| p.code.without_samples(b.hidden())),
                geometry: geometry.map(|g| g.code.clone()),
                attributes: if tess_active || gs_active { None } else { b.layout.as_ref().map(|l| l.attributes.clone()) },
                blend: blend.desc,
                dual_source: blend.dual_source,
                patch,
                mesh: None,
                generated,
            };
            let make = move || crate::timed("a pipeline", || new_pipeline(&recipe).map_err(once).ok());
            self.pipelines.insert(key.clone(), work::Later::new(true, make));
        }
        // Objects of a scene are drawn again and again, so they may be missing from a few frames
        // until the pipeline is ready. That needs a depth buffer that is in constant use:
        // shadows that do not move, for example, are drawn once and kept. Without depth it is
        // likely an effect on the whole picture, which would be broken, or a part of the interface,
        // which would flicker. Programs often leave the depth buffer bound for those and turn it off.
        let can_wait = b.depth_target.as_ref().is_some_and(|t| t.resource.is_always_drawn())
            && b.depth.as_ref().is_none_or(|d| d.is_for_objects());
        let patience = if can_wait { Some(&mut self.patience) } else { None };
        let later = &self.pipelines[&key];
        let name = match (can_wait, key.depth) {
            (true, _) => "waiting for an object",
            (false, 0) => "waiting for an effect",
            (false, _) => "waiting for new depth",
        };
        let pipeline = crate::timed(name, || later.get(patience))??;
        msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
        self.current_pipeline = Some(key);
        Some(())
    }

    fn set_fixed(&mut self, e: Id) {
        let b = &self.bound;
        let raster = b.raster.as_ref().map_or(RasterDesc::DEFAULT, |r| r.desc);
        let depth = match (&b.depth_target, &b.depth) {
            (None, _) => self.default_depth[1].0,
            (_, Some(d)) => d.object.0,
            _ => self.default_depth[0].0,
        };
        self.told.raster(e, &raster);
        self.told.depth(e, depth, b.stencil_reference);
        self.told.blend_factor(e, b.blend_factor);
        self.told.viewports(e, &b.viewports, (raster.scissor != 0).then_some(&b.scissors), self.target_size);
    }

    fn bind_vertices(&mut self, e: Id) {
        let Some(layout) = self.bound.layout.clone() else { return };
        let mut done = 0u32;
        for a in layout.attributes.iter() {
            if done & 1 << a.slot != 0 {
                continue;
            }
            done |= 1 << a.slot;
            let place = self.bound.vertices[a.slot as usize].as_ref().and_then(|v| {
                v.buffer.note_use(self.gpu.open.load(SeqCst), false);
                let (buffer, start) = v.buffer.place_in_metal()?;
                Some((buffer, start + v.offset as usize))
            });
            let (buffer, offset) = place.unwrap_or((self.zeros.buffer(), self.zeros.offset));
            self.told.buffer(e, VERTEX, vertex_index(a.slot), buffer, offset);
        }
    }

    /// Hands a capture shader the state of the vertex shader and the memory for its outputs.
    fn bind_capture(
        &mut self, e: Id, compiled: &Compiled, vertices: &Memory, info: &[u32; 5],
        indices: Option<(Memory, usize, usize)>,
    ) {
        let serial = self.gpu.open.load(SeqCst);
        let mut sizes = Vec::new();
        for b in &compiled.bindings {
            let (slot, index) = (b.slot as usize, b.index as usize);
            match b.kind {
                Kind::Constants => {
                    let constants = self.bound.stages[VERTEX].constants.get(slot).and_then(Option::as_ref);
                    let place = constants.and_then(|c| {
                        c.buffer.note_use(serial, false);
                        let (buffer, start) = c.buffer.place_in_metal()?;
                        Some((buffer, start + c.first as usize * 16))
                    });
                    let (buffer, offset) = place.unwrap_or((self.zeros.buffer(), self.zeros.offset));
                    self.told.buffer(e, COMPUTE, index, buffer, offset);
                }
                Kind::Texture => {
                    let view = self.bound.stages[VERTEX].views.get(slot).and_then(Option::as_ref);
                    sizes.push(view.map_or(0, |v| v.lead()));
                    let texture = view.map_or(
                        std::ptr::null_mut(),
                        |view| {
                            view.resource.note_use(serial, false);
                            texture_of(view)
                        },
                    );
                    self.told.texture(e, COMPUTE, index, texture);
                }
                Kind::Sampler => {
                    let sampler = self.bound.stages[VERTEX].samplers.get(slot).and_then(Option::as_ref);
                    self.told.sampler(e, COMPUTE, index, sampler.map_or(self.default_sampler.0, |s| s.object.0));
                }
                Kind::UavTexture => {
                    sizes.push(0);
                    self.told.texture(e, COMPUTE, index, std::ptr::null_mut());
                }
                Kind::Buffer | Kind::UavBuffer => {
                    let view = if b.kind == Kind::Buffer {
                        self.bound.stages[VERTEX].views.get(slot).and_then(Option::clone)
                    } else {
                        None
                    };
                    let part = view.as_ref().and_then(|v| Some((v.resource.memory()?, v.bytes?)));
                    match (part, &view) {
                        (Some((memory, bytes)), Some(view)) => {
                            view.resource.note_use(serial, false);
                            sizes.push(bytes.len as u32 / 4);
                            self.tell_buffer(e, COMPUTE, index, &memory, bytes.start);
                        }
                        _ => {
                            sizes.push(0);
                            let zeros = self.zeros.clone();
                            self.tell_buffer(e, COMPUTE, index, &zeros, 0);
                        }
                    }
                }
                Kind::Counter => {
                    let zeros = self.zeros.clone();
                    self.tell_buffer(e, COMPUTE, index, &zeros, 0);
                }
                Kind::Sizes => self.told.numbers(e, COMPUTE, index, &sizes),
                Kind::Memory(Shared::Info) => self.told.numbers(e, COMPUTE, index, info),
                Kind::Memory(Shared::Vertices) => {
                    self.told.buffer(e, COMPUTE, index, vertices.buffer(), vertices.offset);
                }
                Kind::Memory(Shared::Indices) => match &indices {
                    Some((memory, offset, _)) => {
                        self.told.buffer(e, COMPUTE, index, memory.buffer(), memory.offset + offset);
                    }
                    None => {
                        let zeros = self.zeros.clone();
                        self.told.buffer(e, COMPUTE, index, zeros.buffer(), zeros.offset);
                    }
                },
                Kind::Memory(_) | Kind::Table(_) | Kind::Heap(_) | Kind::Scene => {}
            }
        }
    }
    /// Runs the vertex shader as a compute shader and returns its outputs in memory.
    fn capture_vertices(
        &mut self, count: u32, first: u32, base: i32, instances: u32, first_instance: u32, indexed: bool,
    ) -> Option<(Memory, u32)> {
        let vertex = self.bound.stages[VERTEX].shader.clone()?;
        let layout = self.bound.layout.clone();
        let attributes = layout.as_ref().map(|l| l.attributes.clone()).unwrap_or_default();
        let mut strides = [0; VERTEX_BUFFERS];
        for a in attributes.iter() {
            strides[a.slot as usize] = self.bound.vertices[a.slot as usize].as_ref().map_or(0, |v| v.stride);
        }
        let indices = if indexed {
            let (memory, offset, kind) = self.indices()?;
            Some((memory, offset + first as usize * (2 << kind), kind))
        } else {
            None
        };
        let kind = indices.as_ref().map(|(_, _, kind)| *kind);
        let code = layout.as_ref().map_or(vertex.code.clone(), |l| vertex.code.for_layout(&l.attributes));
        let compiled = code.compiled(Role::Capture)?;
        let key = (vertex.id, layout.as_ref().map_or(0, |l| l.id), strides, kind);
        let pipeline = match self.capture_states.get(&key) {
            Some(pipeline) => pipeline.clone(),
            None => {
                let made = capture_pipeline(self.gpu.device, compiled, &code, &attributes, strides, kind)
                    .map_err(once)
                    .ok();
                self.capture_states.insert(key, made.clone());
                made
            }
        }?;
        let stride = compiled.stride;
        let size = stride as usize * count as usize * instances as usize * 4;
        let vertices = self.gpu.allocate_short(size)?;
        let vertex_offset = if indexed { base as u32 } else { first };
        let info = [stride, count, kind.map_or(0, |kind| kind as u32 + 1), first_instance, vertex_offset];
        let e = self.compute();
        msg!(e, "setComputePipelineState:", pipeline.0 => Id; ());
        self.bind_capture(e, compiled, &vertices, &info, indices.as_ref().map(|(m, o, k)| (m.clone(), *o, *k)));
        let serial = self.gpu.open.load(SeqCst);
        let bound_vertices = self.bound.vertices.clone();
        for a in attributes.iter() {
            let stride = strides[a.slot as usize] as i64;
            let skipped = match (a.per_instance, a.step) {
                (true, 0) => 0,
                (true, step) => i64::from(first_instance / step),
                _ if indexed => i64::from(base),
                _ => i64::from(first),
            };
            let place = bound_vertices[a.slot as usize].as_ref().and_then(|v| {
                v.buffer.note_use(serial, false);
                let (buffer, start) = v.buffer.place_in_metal()?;
                let offset = (start as i64 + v.offset as i64 + skipped * stride).try_into().ok()?;
                Some((buffer, offset))
            });
            let (buffer, offset) = place.unwrap_or((self.zeros.buffer(), self.zeros.offset));
            self.told.buffer(e, COMPUTE, vertex_index(a.slot), buffer, offset);
        }
        let threads = Size { width: count as usize, height: instances as usize, depth: 1 };
        let group = Size { width: (count as usize).clamp(1, 32), height: 1, depth: 1 };
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
        Some((vertices, stride))
    }
    /// Which place in a captured vertex each number of a stream output buffer reads.
    fn stream_words(&self, streams: &StreamOutput, vertex: &Ref<Shader>, stream: u32) -> Result<[Vec<u32>; 4], String> {
        for stride in streams.strides {
            if stride % 4 != 0 {
                return Err("a stream output buffer stride is not a multiple of 4".into());
            }
        }
        let mut words: [Vec<u32>; 4] = std::array::from_fn(|i| {
            let used = streams.entries.iter().any(|entry| entry.stream == stream && entry.buffer as usize == i);
            if used { vec![u32::MAX; streams.strides[i] as usize / 4] } else { Vec::new() }
        });
        let mut places = [0usize; 4];
        for entry in &streams.entries {
            if entry.stream != stream {
                continue;
            }
            let output = vertex.code.outputs.iter()
                .filter(|o| vertex.stage != Stage::Geometry || o.stream == stream)
                .find(|o| o.name.eq_ignore_ascii_case(&entry.name) && o.index == entry.index)
                .ok_or_else(|| format!("the vertex shader has no output {}", entry.name))?;
            if output.register == u32::MAX {
                return Err(format!("the output {} has no register", entry.name));
            }
            let bits: Vec<u32> = (0..4).filter(|c| output.mask >> c & 1 != 0).collect();
            let buffer = entry.buffer as usize;
            for j in 0..entry.count as usize {
                let at = entry.start as usize + j;
                if at >= bits.len() {
                    return Err("a stream output declaration reaches past its output".into());
                }
                let place = places[buffer];
                if place >= words[buffer].len() {
                    return Err("a stream output declaration is longer than its buffer stride".into());
                }
                words[buffer][place] = output.register * 4 + bits[at];
                places[buffer] += 1;
            }
        }
        Ok(words)
    }
    fn count_stream_queries(&self, written: u32, needed: u32, is_overflow: bool, stream: u32) {
        for query in &self.stream_queries {
            let receives = match query.kind {
                query_kind::SO_STATISTICS | query_kind::SO_OVERFLOW_PREDICATE => true,
                query_kind::SO_STATISTICS_STREAM0 | query_kind::SO_OVERFLOW_PREDICATE_STREAM0 => stream == 0,
                10 | 11 => stream == 1,
                12 | 13 => stream == 2,
                14 | 15 => stream == 3,
                _ => false,
            };
            if receives {
                let mut answer = query.answer.lock().unwrap();
                answer.so_written += u64::from(written);
                answer.so_needed += u64::from(needed);
                answer.so_overflow |= is_overflow;
            }
        }
    }
    /// Writes the vertices of one draw. Returns whether the vertices also go to the rasterizer.
    fn write_streams(
        &mut self, count: u32, first: u32, base: i32, instances: u32, first_instance: u32, indexed: bool,
    ) -> Option<bool> {
        let shader = self.bound.stages[2].shader.clone()?;
        let streams = shader.streams.clone()?;
        let vertex = self.bound.stages[VERTEX].shader.clone()?;
        let (corners, is_strip, adjacent) = match self.bound.topology {
            1 => (1, false, None),
            2 => (2, false, None),
            3 => (2, true, None),
            4 => (3, false, None),
            5 => (3, true, None),
            10..=13 => {
                let Some((corners, source)) = adjacency_sources(self.bound.topology, count) else {
                    return Some(streams.draws);
                };
                (corners, false, Some(source))
            }
            other => {
                once(format!("stream output with topology {other} is not supported"));
                return Some(streams.draws);
            }
        };
        let primitives = match &adjacent {
            Some(source) => source.len() as u32 / corners,
            None if is_strip => (count + 1).saturating_sub(corners),
            None => count / corners,
        };
        let desired = match &adjacent {
            Some(source) => (source.len() as u32).saturating_mul(instances),
            None => primitives.saturating_mul(instances).saturating_mul(corners),
        };
        let words = match self.stream_words(&streams, &vertex, 0) {
            Ok(words) => words,
            Err(problem) => {
                once(format!("stream output is not written: {problem}"));
                return Some(streams.draws);
            }
        };
        let targets: [Option<StreamTarget>; 4] = std::array::from_fn(|i| self.bound.stream_targets[i].clone());
        let mut limit = desired;
        let mut active = 0;
        for (i, target) in targets.iter().enumerate() {
            let Some(target) = target else { continue };
            if words[i].is_empty() {
                continue;
            }
            active += 1;
            let stride = words[i].len() * 4;
            let room = target.buffer.desc.width.saturating_sub(target.offset);
            limit = limit.min(room / stride as u32);
        }
        if active == 0 {
            return Some(streams.draws);
        }
        limit -= limit % corners.max(1);
        let written = limit / corners;
        let needed = desired / corners;
        let is_overflow = limit < desired;
        if limit == 0 {
            self.count_stream_queries(0, needed, is_overflow, 0);
            self.bound.stream_vertices = 0;
            return Some(streams.draws);
        }
        let (captured, from_stride) =
            self.capture_vertices(count, first, base, instances, first_instance, indexed)?;
        let mapped = if let Some(source) = &adjacent {
            let Some(table) = self.gpu.allocate_short(source.len() * 4) else { return Some(streams.draws) };
            unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), table.contents() as *mut u32, source.len()) };
            Some((table, source.len() as u32))
        } else {
            None
        };
        let pipeline = if mapped.is_some() { stream_mapped_pipeline() } else { stream_pipeline() };
        let Some(pipeline) = pipeline else { return Some(streams.draws) };
        let serial = self.gpu.open.load(SeqCst);
        let mut used = [0u32; 4];
        for (i, target) in targets.iter().enumerate() {
            let Some(target) = target else { continue };
            if words[i].is_empty() {
                continue;
            }
            if target.offset % 4 != 0 {
                once("a stream output buffer starts at a byte that is not a multiple of 4".into());
                return Some(streams.draws);
            }
            let Some((to, start)) = target.buffer.place_in_metal() else { continue };
            let Some(table) = self.gpu.allocate_short(words[i].len() * 4) else { continue };
            unsafe { std::ptr::copy_nonoverlapping(words[i].as_ptr(), table.contents() as *mut u32, words[i].len()) };
            let e = self.compute_for_us();
            msg!(e, "setComputePipelineState:", pipeline.0 => Id; ());
            msg!(e, "setBuffer:offset:atIndex:", to => Id, start + target.offset as usize => usize, 0 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", captured.buffer() => Id, captured.offset => usize, 1 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", table.buffer() => Id, table.offset => usize, 2 => usize; ());
            if let Some((sources, per_instance)) = &mapped {
                msg!(e, "setBuffer:offset:atIndex:", sources.buffer() => Id, sources.offset => usize, 3 => usize; ());
                let parameters = [from_stride, words[i].len() as u32, count, *per_instance, limit];
                msg!(e, "setBytes:length:atIndex:", parameters.as_ptr() => *const u32,
                    parameters.len() * 4 => usize, 4 => usize; ());
            } else {
                let parameters = [from_stride, words[i].len() as u32, count, primitives, corners, is_strip as u32];
                msg!(e, "setBytes:length:atIndex:", parameters.as_ptr() => *const u32,
                    parameters.len() * 4 => usize, 3 => usize; ());
            }
            let threads = limit as usize * words[i].len();
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", Size { width: threads, height: 1, depth: 1 } => Size,
                Size { width: 32, height: 1, depth: 1 } => Size; ());
            target.buffer.note_use(serial, true);
            used[i] = limit * words[i].len() as u32 * 4;
        }
        for (i, target) in targets.iter().enumerate() {
            if target.is_some() && used[i] != 0 {
                if let Some(target) = &mut self.bound.stream_targets[i] {
                    target.offset += used[i];
                    target.vertices += limit;
                    *target.buffer.stream_cursor.lock().unwrap() = (target.offset, target.vertices);
                }
            }
        }
        self.count_stream_queries(written, needed, is_overflow, 0);
        self.bound.stream_vertices = limit;
        Some(streams.draws)
    }

    // --- Resources of shaders ---

    fn tell_buffer(&mut self, e: Id, stage: usize, index: usize, memory: &Memory, offset: usize) {
        self.told.buffer(e, stage, index, memory.buffer(), memory.offset + offset);
    }

    /// Hands a shader everything that it uses.
    fn bind(&mut self, e: Id, stage: usize) {
        self.with_code(stage, |state, code, role| state.bind_code(e, stage, stage, code, role));
    }
    /// The same if nothing but constants has changed.
    fn bind_constants(&mut self, e: Id, stage: usize) {
        self.with_code(stage, |state, code, role| {
            let Some(compiled) = code.compiled(role) else { return };
            let serial = state.gpu.open.load(SeqCst);
            for b in compiled.bindings.iter().filter(|b| b.kind == Kind::Constants) {
                state.bind_constant(e, stage, stage, b.slot as usize, b.index as usize, serial);
            }
        });
    }
    fn bind_constant(&mut self, e: Id, source: usize, target: usize, slot: usize, index: usize, serial: u64) {
        let constants = self.bound.stages[source].constants.get(slot).and_then(Option::as_ref);
        let place = constants.and_then(|c| {
            c.buffer.note_use(serial, false);
            let (buffer, start) = c.buffer.place_in_metal()?;
            Some((buffer, start + c.first as usize * 16))
        });
        let (buffer, offset) = place.unwrap_or((self.zeros.buffer(), self.zeros.offset));
        self.told.buffer(e, target, index, buffer, offset);
    }
    /// Calls a function with the code for the shader of a stage, as the current targets need it.
    fn with_code(&mut self, stage: usize, f: impl FnOnce(&mut State, &Arc<Code>, Role)) {
        // Taken out meanwhile, because counting another reference for each draw costs more.
        let Some(shader) = self.bound.stages[stage].shader.take() else { return };
        let dual_source = stage == PIXEL && self.bound.blend.as_ref().is_some_and(|b| b.dual_source);
        let role = if dual_source { Role::DualSource } else { Role::Usual };
        let hidden = if stage == PIXEL { self.bound.hidden() } else { shader.code.packed };
        if hidden == shader.code.packed {
            f(self, &shader.code, role);
        } else {
            f(self, &shader.code.without_samples(hidden), role);
        }
        self.bound.stages[stage].shader = Some(shader);
    }
    /// Binds the resources of a shader of one Direct3D stage to an encoder of another.
    fn bind_code(&mut self, e: Id, source: usize, target: usize, code: &Arc<Code>, role: Role) {
        let Some(compiled) = code.compiled(role) else { return };
        let serial = self.gpu.open.load(SeqCst);
        let tess = self.tess.clone();
        let gs = self.gs.clone();
        // In units of 4 bytes, as the shader wants them.
        let mut sizes = std::mem::take(&mut self.sizes);
        sizes.clear();
        for b in &compiled.bindings {
            let (slot, index) = (b.slot as usize, b.index as usize);
            let uav = || match source {
                COMPUTE => self.bound.uavs[1].get(slot).and_then(Option::clone),
                PIXEL => self.bound.uavs[0].get(slot).and_then(Option::clone),
                _ => None,
            };
            match b.kind {
                Kind::Constants => self.bind_constant(e, source, target, slot, index, serial),
                Kind::Texture => {
                    let mut texture = std::ptr::null_mut();
                    let mut lead = 0;
                    if let Some(view) = self.bound.stages[source].views.get(slot).and_then(Option::as_ref) {
                        // Direct3D takes textures away from shaders while they are drawn to.
                        let is_target = source != COMPUTE && {
                            let depth = self.bound.depth_target.iter().filter(|d| !d.read_only);
                            self.bound.targets.iter().flatten().chain(depth).any(|t| t.overlaps(view))
                        };
                        if !is_target {
                            texture = texture_of(view);
                            lead = view.lead();
                            view.resource.note_use(serial, false);
                        }
                    }
                    sizes.push(lead);
                    self.told.texture(e, target, index, texture);
                }
                Kind::Sampler => {
                    let sampler = self.bound.stages[source].samplers.get(slot).and_then(Option::as_ref);
                    let sampler = sampler.map_or(self.default_sampler.0, |s| s.object.0);
                    self.told.sampler(e, target, index, sampler);
                }
                Kind::UavTexture => {
                    let view = uav();
                    let texture = view.as_ref().map_or(std::ptr::null_mut(), |v| texture_of(v));
                    sizes.push(view.as_ref().map_or(0, |v| v.lead()));
                    if let Some(view) = &view {
                        view.resource.note_use(serial, true);
                    }
                    self.told.texture(e, target, index, texture);
                }
                Kind::Buffer | Kind::UavBuffer => {
                    let is_uav = b.kind == Kind::UavBuffer;
                    let view = if is_uav { uav() } else { self.bound.stages[source].views.get(slot).and_then(Option::clone) };
                    let part = view.as_ref().and_then(|v| Some((v.resource.memory()?, v.bytes?)));
                    match (part, &view) {
                        (Some((memory, bytes)), Some(view)) => {
                            view.resource.note_use(serial, is_uav);
                            sizes.push(bytes.len as u32 / 4);
                            self.tell_buffer(e, target, index, &memory, bytes.start);
                        }
                        _ => {
                            sizes.push(0);
                            let zeros = self.zeros.clone();
                            self.tell_buffer(e, target, index, &zeros, 0);
                        }
                    }
                }
                Kind::Counter => {
                    let counter = uav().and_then(|v| v.counter.lock().unwrap().clone());
                    // Whatever is counted without a counter goes nowhere.
                    let Some(counter) = counter.or_else(|| self.gpu.allocate_short(4)) else { return };
                    self.tell_buffer(e, target, index, &counter, 0);
                }
                Kind::Sizes => {
                    self.told.numbers(e, target, index, &sizes);
                }
                Kind::Memory(which) => {
                    if source == GEOMETRY {
                        let Some(gs) = gs.as_ref() else { continue };
                        match which {
                            Shared::Info => self.told.numbers(e, target, index, &gs.info),
                            Shared::Vertices => self.told.buffer(e, target, index, gs.capture.buffer(), gs.capture.offset),
                            Shared::Points => self.told.buffer(e, target, index, gs.vertices.buffer(), gs.vertices.offset),
                            Shared::Indices => self.told.buffer(e, target, index, gs.indices.buffer(), gs.indices.offset),
                            Shared::Counts => self.told.buffer(e, target, index, gs.counts.buffer(), gs.counts.offset),
                            Shared::PrimitiveIds => {
                                let ids = gs.primitive_ids.clone().unwrap_or_else(|| self.zeros.clone());
                                self.told.buffer(e, target, index, ids.buffer(), ids.offset);
                            }
                            _ => {
                                let zeros = self.zeros.clone();
                                self.told.buffer(e, target, index, zeros.buffer(), zeros.offset);
                            }
                        }
                        continue;
                    }
                    let memory = tess.as_ref().and_then(|t| match which {
                        Shared::Info => None,
                        Shared::Vertices if matches!(role, Role::DomainBuffer | Role::DomainCapture) => {
                            t.output.as_ref()
                        }
                        Shared::Vertices => Some(&t.capture),
                        Shared::Points => Some(&t.points),
                        Shared::Patches => Some(&t.patches),
                        Shared::Factors => Some(&t.factors),
                        Shared::Coordinates => t.coordinates.as_ref(),
                        Shared::Counts if role == Role::DomainCapture => t.counts.as_ref(),
                        Shared::Indices => None,
                        Shared::Counts => None,
                        Shared::PrimitiveIds | Shared::Locks => None,
                    });
                    match (which, memory) {
                        (Shared::Info, _) => {
                            let info = tess.as_ref().map_or([0; 8], |t| t.info);
                            self.told.numbers(e, target, index, &info);
                        }
                        (_, Some(memory)) => {
                            self.told.buffer(e, target, index, memory.buffer(), memory.offset);
                        }
                        _ => {
                            let zeros = self.zeros.clone();
                            self.told.buffer(e, target, index, zeros.buffer(), zeros.offset);
                        }
                    }
                }
                Kind::Table(_) | Kind::Heap(_) | Kind::Scene => {}
            }
        }
        self.sizes = sizes;
    }

    /// Draws control point patches through a hull and domain shader.
    fn draw_patches(
        &mut self, count: u32, first: u32, base: i32, instances: u32, first_instance: u32, indexed: bool,
    ) -> Option<()> {
        self.gs = None;
        let hull_shader = self.bound.stages[HULL].shader.clone()?;
        let domain = self.bound.stages[DOMAIN].shader.clone()?;
        let hull = hull_shader.hull.clone()?;
        let isoline = hull.tess.domain == 1;
        let geometry_shader = self.bound.stages[GEOMETRY].shader.clone();
        let domain_role = if isoline {
            Role::DomainBuffer
        } else if hull.tess.primitive == 1 {
            Role::DomainCapture
        } else if geometry_shader.is_some() {
            Role::DomainBuffer
        } else {
            Role::Usual
        };
        if domain.code.compiled(domain_role).is_none() {
            return None;
        }
        if let Some(shader) = &geometry_shader {
            if shader.code.geometry().is_none() {
                once("stream output from a domain shader is not supported".into());
                return None;
            }
            if !isoline && !matches!(hull.tess.primitive, 1 | 3 | 4) {
                once("geometry shaders after tessellation into lines are not supported".into());
                return None;
            }
            if !isoline && hull.tess.primitive != 1 {
                let Some(gs) = shader.code.geometry() else { return None; };
                if gs.input != 3 || gs.input_vertices() != Some(3) {
                    once("the geometry shader input does not match the tessellation output".into());
                    return None;
                }
            }
        }
        if isoline && !matches!(hull.tess.primitive, 1 | 2) {
            once("tessellation into triangles is not supported".into());
            return None;
        }
        let input_count = hull.tess.input_count;
        let output_count = hull.tess.output_count;
        if input_count == 0 || output_count == 0 || self.bound.topology.checked_sub(32) != Some(input_count) {
            return None;
        }
        let patches_per_instance = count / input_count;
        if patches_per_instance == 0 {
            return None;
        }
        // Points that do not fill the last patch are left out.
        let count = patches_per_instance * input_count;
        let total_patches = patches_per_instance.checked_mul(instances)?;
        let factor_count = match hull.tess.domain {
            1 => 2,
            2 => 4,
            3 => 6,
            other => {
                once(format!("the tessellation domain {other} is not supported"));
                return None;
            }
        };
        let (capture, capture_stride) = self.capture_vertices(count, first, base, instances, first_instance, indexed)?;
        let control = hull_shader.code.compiled(Role::Usual)?;
        let control_id = control.pipeline.as_ref()?.0;
        let control_stride = control.stride;
        let mut forks = Vec::new();
        for (phase, instances) in &hull.forks {
            let compiled = phase.compiled(Role::Patch)?;
            forks.push((phase.clone(), *instances, compiled.pipeline.as_ref()?.0, compiled.stride));
        }
        let mut joins = Vec::new();
        for (phase, instances) in &hull.joins {
            let compiled = phase.compiled(Role::Patch)?;
            joins.push((phase.clone(), *instances, compiled.pipeline.as_ref()?.0, compiled.stride));
        }
        let patch_stride = forks.iter().chain(joins.iter()).map(|(_, _, _, stride)| *stride).max().unwrap_or(0);
        let points_size = total_patches as usize * output_count as usize * control_stride as usize * 4;
        let patches_size = total_patches as usize * patch_stride as usize * 4;
        let factors_size = total_patches as usize * factor_count as usize * 2;
        let points = self.gpu.allocate_short(points_size.max(4))?;
        let patches = self.gpu.allocate_short(patches_size.max(4))?;
        let factors = self.gpu.allocate_short(factors_size.max(4))?;
        unsafe {
            points.contents().write_bytes(0, points_size);
            patches.contents().write_bytes(0, patches_size);
            factors.contents().write_bytes(0, factors_size);
        }
        let is_drawn = geometry_shader.is_none();
        self.note_work(|answer| {
            answer.numbers[statistics::HULL_RUNS] += u64::from(total_patches);
            let (factors, tess) = (factors.clone(), hull.tess);
            answer.later.push(Later::Patches { factors, patches: total_patches, factors_each: factor_count, tess, is_drawn });
        });
        let info = [capture_stride, count, 0, patches_per_instance, input_count, output_count, control_stride, patch_stride];
        self.tess = Some(TessState {
            info, capture: capture.clone(), points, patches, factors, output: None, coordinates: None, counts: None,
        });
        {
            let e = self.compute();
            self.told = Told::default();
            msg!(e, "setComputePipelineState:", control_id => Id; ());
            self.bind_code(e, HULL, COMPUTE, &hull_shader.code, Role::Usual);
            let threads = Size { width: output_count as usize, height: total_patches as usize, depth: 1 };
            let group = Size { width: (output_count as usize).clamp(1, 32), height: 1, depth: 1 };
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
        }
        for (phase, count_per_patch, pipeline, _) in forks.into_iter().chain(joins) {
            let e = self.compute();
            self.told = Told::default();
            msg!(e, "setComputePipelineState:", pipeline => Id; ());
            self.bind_code(e, HULL, COMPUTE, &phase, Role::Patch);
            let width = count_per_patch.max(1) as usize;
            let threads = Size { width, height: total_patches as usize, depth: 1 };
            let group = Size { width: width.min(32), height: 1, depth: 1 };
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
        }
        if isoline {
            // Lines have two factors per patch, so their pattern can be made here. The domain
            // shader then evaluates all the points of that pattern as a compute kernel.
            let serial = self.gpu.open.load(SeqCst);
            self.commit();
            self.gpu.wait(serial);
            let factors = self.tess.as_ref()?.factors.clone();
            let halves = factors.contents() as *const u16;
            let mut coordinates: Vec<f32> = Vec::new();
            let mut indices: Vec<u32> = Vec::new();
            let mut primitive_patches: Vec<u32> = Vec::new();
            for patch in 0..total_patches {
                let density = half_to_float(unsafe { halves.add(patch as usize * 2).read_volatile() });
                let detail = half_to_float(unsafe { halves.add(patch as usize * 2 + 1).read_volatile() });
                if !(density > 0.0) || !(detail > 0.0) {
                    continue;
                }
                let density = (density.ceil().min(64.0) as u32).max(1);
                let positions = line_positions(detail, hull.tess.partition);
                let points_per_line = positions.len() as u32;
                let base = u32::try_from(coordinates.len() / 4).ok()?;
                for line in 0..density {
                    let v = line as f32 / density as f32;
                    for &u in &positions {
                        // The domain kernel reads the patch number from the bits of this float.
                        coordinates.extend_from_slice(&[u, v, f32::from_bits(patch), 0.0]);
                    }
                }
                if hull.tess.primitive == 1 {
                    for i in 0..density.checked_mul(points_per_line)? {
                        indices.push(base.checked_add(i)?);
                        primitive_patches.push(patch % patches_per_instance);
                    }
                } else {
                    for line in 0..density {
                        let start = base.checked_add(line.checked_mul(points_per_line)?)?;
                        for i in 0..points_per_line.saturating_sub(1) {
                            indices.push(start.checked_add(i)?);
                            indices.push(start.checked_add(i + 1)?);
                            primitive_patches.push(patch % patches_per_instance);
                        }
                    }
                }
            }
            if indices.is_empty() {
                self.tess = None;
                return Some(());
            }
            let geometry = geometry_shader.as_ref();
            let step = if hull.tess.primitive == 1 { 1u32 } else { 2u32 };
            if let Some(shader) = geometry {
                let Some(gs) = shader.code.geometry() else { return None; };
                if gs.input != step || gs.input_vertices() != Some(step) {
                    once("the geometry shader input does not match the tessellation output".into());
                    return None;
                }
            }
            let coordinates = if geometry.is_some() {
                let mut expanded = Vec::with_capacity(indices.len().checked_mul(4)?);
                for &index in &indices {
                    let at = index as usize * 4;
                    expanded.extend_from_slice(&coordinates[at..at + 4]);
                }
                expanded
            } else {
                coordinates
            };
            let compiled = domain.code.compiled(Role::DomainBuffer)?;
            let pipeline = compiled.pipeline.as_ref()?.0;
            let stride = compiled.stride as usize;
            let vertices_count = coordinates.len() / 4;
            let coordinate_size = coordinates.len().checked_mul(4)?;
            let index_size = indices.len().checked_mul(4)?;
            let vertices_size = vertices_count.checked_mul(stride)?.checked_mul(4)?;
            let coordinates_memory = self.gpu.allocate_short(coordinate_size.max(4))?;
            let indices_memory = self.gpu.allocate_short(index_size.max(4))?;
            let vertices = self.gpu.allocate_short(vertices_size.max(4))?;
            unsafe {
                std::slice::from_raw_parts_mut(coordinates_memory.contents() as *mut f32, coordinates.len())
                    .copy_from_slice(&coordinates);
                std::slice::from_raw_parts_mut(indices_memory.contents() as *mut u32, indices.len())
                    .copy_from_slice(&indices);
                vertices.contents().write_bytes(0, vertices_size);
            }
            {
                let state = self.tess.as_mut()?;
                state.info[0] = stride as u32;
                state.output = Some(vertices.clone());
                state.coordinates = Some(coordinates_memory);
            }
            let e = self.compute();
            self.told = Told::default();
            msg!(e, "setComputePipelineState:", pipeline => Id; ());
            self.bind_code(e, DOMAIN, COMPUTE, &domain.code, Role::DomainBuffer);
            let threads = Size { width: vertices_count, height: 1, depth: 1 };
            let group = Size { width: vertices_count.clamp(1, 32), height: 1, depth: 1 };
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
            self.tess = None;
            if let Some(shader) = geometry {
                let Some(gs) = shader.code.geometry() else { return None; };
                let mapping = geometry_mapping(shader, &domain.code.outputs);
                let count = u32::try_from(indices.len()).ok()?;
                let ids = self.gpu.allocate_short(primitive_patches.len() * 4)?;
                unsafe {
                    std::ptr::copy_nonoverlapping(primitive_patches.as_ptr(), ids.contents() as *mut u32,
                        primitive_patches.len());
                }
                return self.run_geometry(
                    shader, gs, vertices, stride as u32, count, count / step, step, &mapping, 1, Some(ids),
                );
            }
            self.gs = Some(GsState {
                info: Vec::new(),
                capture,
                vertices,
                indices: indices_memory,
                counts: self.zeros.clone(),
                primitive_ids: None,
                output: Gs { output: hull.tess.primitive, ..Gs::default() },
                from_vertex: None,
                source: Some(domain),
            });
            let (e, primitive) = self.prepare()?;
            let state = self.gs.clone()?;
            self.tell_buffer(e, VERTEX, 0, &state.vertices, 0);
            msg!(e,
                "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:",
                primitive => usize, indices.len() => usize, 1 => usize, state.indices.buffer() => Id,
                state.indices.offset => usize; ());
            self.changed |= changed::VERTICES;
            return Some(());
        }
        if geometry_shader.is_some() && hull.tess.primitive != 1 {
            let Some(shader) = geometry_shader.as_ref() else { return None; };
            // A geometry shader sees the fixed function triangles themselves. Metal makes the
            // points but not their triangles, so the patch is tessellated here and the domain
            // shader evaluates its triangle corners.
            let serial = self.gpu.open.load(SeqCst);
            self.commit();
            self.gpu.wait(serial);
            let tess = self.tess.take()?;
            let halves = tess.factors.contents() as *const u16;
            let pattern = |patch: u32| {
                let mut values = [0.0f32; 6];
                for (i, value) in values.iter_mut().take(factor_count as usize).enumerate() {
                    *value = half_to_float(unsafe {
                        halves.add(patch as usize * factor_count as usize + i).read_volatile()
                    });
                }
                crate::tessellation::mesh(
                    hull.tess.domain, hull.tess.partition, hull.tess.primitive,
                    &values[..factor_count as usize],
                ).or_else(|| {
                    once("the tessellated triangles are not supported".into());
                    None
                })
            };
            let Some(gs) = shader.code.geometry() else { return None; };
            let Some(compiled) = domain.code.compiled(Role::DomainBuffer) else { return None; };
            let Some(pipeline) = compiled.pipeline.as_ref() else { return None; };
            let stride = compiled.stride as usize;
            // Budget the expanded geometry output too. A single triangle can emit many vertices.
            let registers = shader.code.outputs.iter().filter(|e| e.register != u32::MAX)
                .map(|e| e.register as usize + 1).max()?;
            let streams = shader.streams.as_ref().map_or(1, |s| {
                1 + (1..=3).filter(|i| s.entries.iter().any(|e| e.stream == *i)).count()
            });
            let output = gs.most as usize * registers * 16 + gs.index_region()? as usize * 4 + 4;
            let bytes = 52 + 12 * stride + output.checked_mul(gs.instances as usize * streams)?;
            let limit = ((32 << 20) / bytes).clamp(1, 65536);
            let mapping = geometry_mapping(shader, &domain.code.outputs);
            let mut pending = None;
            let submit = |coordinates: &[f32], primitive_patches: &[u32], more: bool| {
                let vertices_count = (coordinates.len() / 4) as u32;
                let vertices_size = vertices_count as usize * stride * 4;
                let coordinates_memory = self.gpu.allocate_short(coordinates.len() * 4)?;
                let vertices = self.gpu.allocate_short(vertices_size.max(4))?;
                let ids = self.gpu.allocate_short(primitive_patches.len() * 4)?;
                unsafe {
                    std::ptr::copy_nonoverlapping(coordinates.as_ptr(), coordinates_memory.contents() as *mut f32,
                        coordinates.len());
                    std::ptr::copy_nonoverlapping(primitive_patches.as_ptr(), ids.contents() as *mut u32,
                        primitive_patches.len());
                    vertices.contents().write_bytes(0, vertices_size);
                }
                self.gs = None;
                let state = self.tess.insert(tess.clone());
                state.info[0] = stride as u32;
                state.output = Some(vertices.clone());
                state.coordinates = Some(coordinates_memory);
                let e = self.compute();
                self.told = Told::default();
                msg!(e, "setComputePipelineState:", pipeline.0 => Id; ());
                self.bind_code(e, DOMAIN, COMPUTE, &domain.code, Role::DomainBuffer);
                let threads = Size { width: vertices_count as usize, height: 1, depth: 1 };
                let group = Size { width: (vertices_count as usize).clamp(1, 32), height: 1, depth: 1 };
                msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
                self.tess = None;
                self.run_geometry(
                    shader, gs, vertices, stride as u32, vertices_count, vertices_count / 3, 3, &mapping, 1,
                    Some(ids),
                )?;
                if more {
                    let serial = self.gpu.open.load(SeqCst);
                    self.commit();
                    if let Some(previous) = pending.replace(serial) {
                        self.gpu.wait(previous);
                    }
                }
                Some(())
            };
            return crate::tessellation::batches(total_patches, patches_per_instance, limit, pattern, submit);
        }
        if hull.tess.primitive == 1 {
            // Triangles and quads are made by Metal's tessellator. A vertex function that writes
            // memory collects each corner it makes; the duplicate domain locations are dropped
            // here. Points are then drawn, or sent to a geometry shader as a point list.
            let patch = crate::dxil::Patch::new(
                hull.tess.input_count, hull.tess.output_count, hull.tess.domain, hull.tess.partition,
                hull.tess.primitive, hull.tess.most,
            );
            let compiled = domain.code.compiled(Role::DomainCapture)?;
            let key = (domain.id, hull_shader.id);
            let pipeline = match self.patch_capture_states.get(&key) {
                Some(pipeline) => pipeline.clone(),
                None => {
                    let made = patch_capture_pipeline(self.gpu.device, compiled, &patch).map_err(once).ok();
                    self.patch_capture_states.insert(key, made.clone());
                    made
                }
            };
            let Some(pipeline) = pipeline else { return None; };
            let stride = compiled.stride as usize;
            let edge = hull.tess.most.clamp(1.0, 64.0).ceil() as u32;
            let grid = edge.checked_add(5)?;
            // Metal calls the vertex function for every corner of every tessellated triangle.
            // Eight times the points of a grid is enough for all of them.
            let per_patch = grid.checked_mul(grid)?.checked_mul(8)?;
            let capacity = total_patches.checked_mul(per_patch)?;
            let vertices_size = (capacity as usize).checked_mul(stride)?.checked_mul(4)?;
            let Some(vertices) = self.gpu.allocate_short(vertices_size) else {
                once("the tessellated point buffer is too large".into());
                return None;
            };
            let keys_size = (capacity as usize).checked_mul(16)?;
            let Some(keys) = self.gpu.allocate_short(keys_size) else {
                once("the tessellated point buffer is too large".into());
                return None;
            };
            let counts = self.gpu.allocate_short(4)?;
            unsafe { counts.contents().write_bytes(0, 4); }
            {
                let state = self.tess.as_mut()?;
                state.info[0] = stride as u32;
                state.info[2] = capacity;
                state.output = Some(vertices.clone());
                state.counts = Some(counts.clone());
                state.coordinates = Some(keys.clone());
            }
            let e = self.capture_encoder()?;
            msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
            self.bind_code(e, DOMAIN, VERTEX, &domain.code, Role::DomainCapture);
            let factors = self.tess.as_ref()?.factors.clone();
            msg!(e, "setTessellationFactorBuffer:offset:instanceStride:", factors.buffer() => Id,
                factors.offset => usize, 0 => usize; ());
            msg!(e,
                "drawPatches:patchStart:patchCount:patchIndexBuffer:patchIndexBufferOffset:instanceCount:baseInstance:",
                output_count as usize => usize, 0 => usize, total_patches as usize => usize,
                std::ptr::null_mut() => Id, 0 => usize, 1 => usize, 0 => usize; ());
            let serial = self.gpu.open.load(SeqCst);
            self.commit();
            self.gpu.wait(serial);
            let written = unsafe { (counts.contents() as *const u32).read_volatile() };
            let invocations = written.min(capacity);
            if written > capacity {
                once("the tessellator made more corners than the capture buffer can hold".into());
            }
            if invocations == 0 {
                self.tess = None;
                return Some(());
            }
            // One point for each domain location, whichever corner first produced it.
            let key_words = keys.contents() as *const u32;
            let mut seen = HashSet::new();
            let mut unique = Vec::new();
            for slot in 0..invocations {
                let at = slot as usize * 4;
                let key = unsafe {
                    [
                        key_words.add(at).read_volatile(),
                        key_words.add(at + 1).read_volatile(),
                        key_words.add(at + 2).read_volatile(),
                        key_words.add(at + 3).read_volatile(),
                    ]
                };
                if seen.insert(key) {
                    unique.push(slot);
                }
            }
            if unique.is_empty() {
                self.tess = None;
                return Some(());
            }
            if let Some(shader) = geometry_shader.as_ref() {
                let Some(gs) = shader.code.geometry() else { return None; };
                if gs.input != 1 || gs.input_vertices() != Some(1) {
                    once("the geometry shader input does not match the tessellation output".into());
                    return None;
                }
                let compact_size = unique.len().checked_mul(stride)?.checked_mul(4)?;
                let Some(compact) = self.gpu.allocate_short(compact_size) else {
                    once("the tessellated point buffer is too large".into());
                    return None;
                };
                unsafe {
                    let source = vertices.contents() as *const u32;
                    let target = compact.contents() as *mut u32;
                    for (i, &slot) in unique.iter().enumerate() {
                        std::ptr::copy_nonoverlapping(source.add(slot as usize * stride),
                            target.add(i * stride), stride);
                    }
                }
                let mapping = geometry_mapping(shader, &domain.code.outputs);
                let count = u32::try_from(unique.len()).ok()?;
                let ids = self.gpu.allocate_short(unique.len() * 4)?;
                unsafe {
                    let target = ids.contents() as *mut u32;
                    for (i, &slot) in unique.iter().enumerate() {
                        let patch = key_words.add(slot as usize * 4 + 2).read_volatile();
                        *target.add(i) = patch % patches_per_instance;
                    }
                }
                self.tess = None;
                return self.run_geometry(
                    shader, gs, compact, stride as u32, count, count, 1, &mapping, 1, Some(ids),
                );
            }
            let indices = self.gpu.allocate_short(unique.len() * 4)?;
            unsafe {
                std::ptr::copy_nonoverlapping(unique.as_ptr(), indices.contents() as *mut u32, unique.len());
            }
            self.tess = None;
            self.gs = Some(GsState {
                info: Vec::new(),
                capture,
                vertices,
                indices,
                counts: self.zeros.clone(),
                primitive_ids: None,
                output: Gs { output: 1, ..Gs::default() },
                from_vertex: None,
                source: Some(domain),
            });
            let (e, primitive) = self.prepare()?;
            let state = self.gs.clone()?;
            self.tell_buffer(e, VERTEX, 0, &state.vertices, 0);
            msg!(e,
                "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:",
                primitive => usize, unique.len() => usize, 1 => usize, state.indices.buffer() => Id,
                state.indices.offset => usize; ());
            self.changed |= changed::VERTICES;
            return Some(());
        }
        let (e, _) = self.prepare()?;
        let factors = self.tess.as_ref()?.factors.clone();
        msg!(e, "setTessellationFactorBuffer:offset:instanceStride:", factors.buffer() => Id,
            factors.offset => usize, 0 => usize; ());
        msg!(e,
            "drawPatches:patchStart:patchCount:patchIndexBuffer:patchIndexBufferOffset:instanceCount:baseInstance:",
            output_count as usize => usize, 0 => usize, total_patches as usize => usize,
            std::ptr::null_mut() => Id, 0 => usize, 1 => usize, 0 => usize; ());
        Some(())
    }
    /// Allocates the shared output buffers of one geometry shader pass.
    fn allocate_geometry_output(
        &self, total: u32, most: u32, stride: usize, region: u32, position: u32,
    ) -> Option<(Memory, Memory, Memory)> {
        let slots = total.checked_mul(most)?.checked_add(1)? as usize;
        let vertices_size = slots.checked_mul(stride)?;
        let index_count = total.checked_mul(region)? as usize;
        let indices_size = index_count.checked_mul(4)?;
        let vertices = self.gpu.allocate_short(vertices_size.max(4))?;
        let indices = self.gpu.allocate_short(indices_size.max(4))?;
        let counts = self.gpu.allocate_short(total as usize * 4)?;
        unsafe {
            // The first vertex is never emitted. It is where unused indices point. Its position
            // is outside the clip volume, so a point drawn there disappears.
            vertices.contents().write_bytes(0, stride);
            let at = vertices.contents().add(position as usize * 16);
            let far = [10.0f32, 10.0, 10.0, 1.0];
            std::ptr::copy_nonoverlapping(far.as_ptr() as *const u8, at, 16);
            indices.contents().write_bytes(0, indices_size);
            counts.contents().write_bytes(0, total as usize * 4);
        }
        Some((vertices, indices, counts))
    }
    /// Runs one pass of a geometry shader as a compute kernel.
    fn dispatch_geometry(
        &mut self, geometry_shader: &Ref<Shader>, pipeline: Id, primitives: u32, instances: u32,
        gs_instances: u32,
    ) {
        let e = self.compute();
        self.told = Told::default();
        msg!(e, "setComputePipelineState:", pipeline => Id; ());
        self.bind_code(e, GEOMETRY, COMPUTE, &geometry_shader.code, Role::Usual);
        let width = primitives as usize;
        let threads = Size { width, height: instances as usize, depth: gs_instances as usize };
        let group = Size { width: width.clamp(1, 32), height: 1, depth: 1 };
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());
    }
    /// Runs a geometry shader as a compute kernel and draws the vertices that it wrote.
    fn draw_geometry(
        &mut self, geometry_shader: &Ref<Shader>, count: u32, first: u32, base: i32, instances: u32,
        first_instance: u32, indexed: bool,
    ) -> Option<()> {
        let gs = geometry_shader.code.geometry()?;
        if gs.input_vertices().is_none() {
            once("this geometry shader input primitive is not supported".into());
            return None;
        }
        if gs.instances == 0 || gs.instances > 32 {
            once("this geometry shader instance count is not supported".into());
            return None;
        }
        let (primitives, step) = match (self.bound.topology, gs.input) {
            (1, 1) => (count, 1),
            (2, 2) => (count / 2, 2),
            (3, 2) => (count.saturating_sub(1), 1),
            (4, 3) => (count / 3, 3),
            (5, 3) => (count.saturating_sub(2), 1),
            (10, 6) => (count / 4, 4),
            (11, 6) => (count.saturating_sub(3), 1),
            (12, 7) => (count / 6, 6),
            (13, 7) => (count.saturating_sub(4) / 2, 2),
            (topology, input) => {
                once(format!("geometry shader input {input} with topology {topology} is not supported"));
                return None;
            }
        };
        if primitives == 0 || instances == 0 {
            return Some(());
        }
        let vertex = self.bound.stages[VERTEX].shader.clone()?;
        let (capture, capture_stride) = self.capture_vertices(count, first, base, instances, first_instance, indexed)?;
        let mapping = geometry_mapping(geometry_shader, &vertex.code.outputs);
        self.run_geometry(
            geometry_shader, gs, capture, capture_stride, count, primitives, step, &mapping, instances, None,
        )
    }
    /// Runs a geometry shader over input vertices that are already in memory.
    fn run_geometry(
        &mut self, geometry_shader: &Ref<Shader>, gs: Gs, capture: Memory, capture_stride: u32,
        count: u32, primitives: u32, step: u32, mapping: &[u32], instances: u32,
        primitive_ids: Option<Memory>,
    ) -> Option<()> {
        if gs.instances == 0 || gs.instances > 32 {
            once("this geometry shader instance count is not supported".into());
            return None;
        }
        let region = gs.index_region().filter(|region| *region != 0).or_else(|| {
            once("this geometry shader output is not supported".into());
            None
        })?;
        let total = primitives.checked_mul(instances)?.checked_mul(gs.instances)?;
        let compiled = geometry_shader.code.compiled(Role::Usual)?;
        let pipeline = compiled.pipeline.as_ref()?.0;
        let registers = geometry_shader.code.outputs.iter().filter(|e| e.register != u32::MAX)
            .map(|e| e.register + 1).max().unwrap_or(0);
        if registers == 0 || gs.most == 0 {
            once("a geometry shader has no outputs".into());
            return None;
        }
        let Some(position) = geometry_shader.code.outputs.iter().find(|e| e.system == crate::dxbc::system::POSITION) else {
            once("geometry shaders without a position output are not supported".into());
            return None;
        };
        let stride = registers as usize * 16;
        let index_count = total.checked_mul(region)? as usize;
        let (vertices, indices, counts) =
            self.allocate_geometry_output(total, gs.most, stride, region, position.register)?;
        let mut info = vec![capture_stride, count, primitives, step];
        info.extend_from_slice(mapping);
        info.push(0);
        let primitive_ids = match primitive_ids {
            Some(ids) => ids,
            None => {
                let ids = self.gpu.allocate_short(primitives as usize * 4)?;
                unsafe {
                    for i in 0..primitives {
                        *(ids.contents() as *mut u32).add(i as usize) = i;
                    }
                }
                ids
            }
        };
        self.tess = None;
        self.gs = Some(GsState {
            info,
            capture,
            vertices,
            indices,
            counts,
            primitive_ids: Some(primitive_ids),
            output: gs,
            from_vertex: None,
            source: None,
        });
        self.dispatch_geometry(geometry_shader, pipeline, primitives, instances, gs.instances);
        if self.counts_pipeline() {
            let (counts, corners, is_drawn) = (self.gs.as_ref()?.counts.clone(), gs.output_vertices().unwrap_or(1), self.is_drawn());
            self.note_work(|answer| {
                answer.numbers[statistics::GEOMETRY_RUNS] += u64::from(total);
                answer.later.push(Later::Geometry { counts: counts.clone(), runs: total, corners, is_drawn });
            });
        }
        if let Some(streams) = geometry_shader.streams.as_ref() {
            let stream0 = self.gs.clone()?;
            self.write_geometry_streams(geometry_shader, total, region, registers, 0)?;
            for stream in 1..=3u32 {
                if !streams.entries.iter().any(|entry| entry.stream == stream) {
                    continue;
                }
                let (vertices, indices, counts) =
                    self.allocate_geometry_output(total, gs.most, stride, region, position.register)?;
                let mut info = stream0.info.clone();
                if let Some(last) = info.last_mut() {
                    *last = stream;
                }
                self.gs = Some(GsState {
                    info,
                    capture: stream0.capture.clone(),
                    vertices,
                    indices,
                    counts,
                    primitive_ids: stream0.primitive_ids.clone(),
                    output: gs,
                    from_vertex: None,
                    source: None,
                });
                self.dispatch_geometry(geometry_shader, pipeline, primitives, instances, gs.instances);
                self.write_geometry_streams(geometry_shader, total, region, registers, stream)?;
            }
            self.gs = Some(stream0);
            if !streams.draws {
                return Some(());
            }
        }
        let (e, primitive) = self.prepare()?;
        let state = self.gs.clone()?;
        self.tell_buffer(e, VERTEX, 0, &state.vertices, 0);
        msg!(e,
            "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:",
            primitive => usize, index_count => usize, 1 => usize, state.indices.buffer() => Id,
            state.indices.offset => usize; ());
        // The next ordinary draw has to bind the original vertex buffers again.
        self.changed |= changed::VERTICES;
        Some(())
    }
    /// Writes the complete primitives of a geometry shader to its stream output buffers.
    fn write_geometry_streams(
        &mut self, geometry_shader: &Ref<Shader>, invocations: u32, region: u32, registers: u32, stream: u32,
    ) -> Option<()> {
        let Some(streams) = geometry_shader.streams.clone() else { return Some(()) };
        let words = match self.stream_words(&streams, geometry_shader, stream) {
            Ok(words) => words,
            Err(problem) => {
                once(format!("stream output is not written: {problem}"));
                return Some(());
            }
        };
        let targets: [Option<StreamTarget>; 4] = std::array::from_fn(|i| self.bound.stream_targets[i].clone());
        let mut capacity = u32::MAX;
        let mut active = 0;
        for (i, target) in targets.iter().enumerate() {
            let Some(target) = target else { continue };
            if words[i].is_empty() {
                continue;
            }
            active += 1;
            let stride = words[i].len() * 4;
            let room = target.buffer.desc.width.saturating_sub(target.offset);
            capacity = capacity.min(room / stride as u32);
        }
        if active == 0 {
            return Some(());
        }
        let state = self.gs.clone()?;
        let serial = self.gpu.open.load(SeqCst);
        self.commit();
        self.gpu.wait(serial);
        let counts = state.counts.contents() as *const u32;
        let mut offsets = Vec::with_capacity(invocations as usize + 1);
        offsets.push(0u32);
        let mut total = 0u32;
        for i in 0..invocations {
            let count = unsafe { counts.add(i as usize).read_volatile() };
            total = total.checked_add(count)?;
            offsets.push(total);
        }
        let Some(corners) = geometry_shader.code.geometry().and_then(|gs| gs.output_vertices()) else {
            once("this geometry shader output is not supported".into());
            return Some(());
        };
        let limit = total.min(capacity);
        let limit = limit - limit % corners;
        let written = limit / corners;
        let needed = total / corners;
        let is_overflow = limit < total;
        if total == 0 {
            self.count_stream_queries(0, 0, false, stream);
            if stream == 0 {
                self.bound.stream_vertices = 0;
            }
            return Some(());
        }
        if limit == 0 {
            self.count_stream_queries(0, needed, is_overflow, stream);
            if stream == 0 {
                self.bound.stream_vertices = 0;
            }
            return Some(());
        }
        let Some(offsets_memory) = self.gpu.allocate_short(offsets.len() * 4) else { return Some(()) };
        unsafe {
            std::ptr::copy_nonoverlapping(offsets.as_ptr(), offsets_memory.contents() as *mut u32, offsets.len());
        }
        let Some(pipeline) = stream_geometry_pipeline() else { return Some(()) };
        let serial = self.gpu.open.load(SeqCst);
        let mut used = [0u32; 4];
        for (i, target) in targets.iter().enumerate() {
            let Some(target) = target else { continue };
            if words[i].is_empty() {
                continue;
            }
            if target.offset % 4 != 0 {
                once("a stream output buffer starts at a byte that is not a multiple of 4".into());
                return Some(());
            }
            let Some((to, start)) = target.buffer.place_in_metal() else { continue };
            let Some(table) = self.gpu.allocate_short(words[i].len() * 4) else { continue };
            unsafe { std::ptr::copy_nonoverlapping(words[i].as_ptr(), table.contents() as *mut u32, words[i].len()) };
            let e = self.compute_for_us();
            msg!(e, "setComputePipelineState:", pipeline.0 => Id; ());
            msg!(e, "setBuffer:offset:atIndex:", to => Id, start + target.offset as usize => usize, 0 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", state.vertices.buffer() => Id, state.vertices.offset => usize,
                1 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", state.indices.buffer() => Id, state.indices.offset => usize,
                2 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", offsets_memory.buffer() => Id, offsets_memory.offset => usize,
                3 => usize; ());
            msg!(e, "setBuffer:offset:atIndex:", table.buffer() => Id, table.offset => usize, 4 => usize; ());
            let parameters = [registers * 4, words[i].len() as u32, region, invocations, limit];
            msg!(e, "setBytes:length:atIndex:", parameters.as_ptr() => *const u32, parameters.len() * 4 => usize,
                5 => usize; ());
            let threads = invocations as usize;
            msg!(e, "dispatchThreads:threadsPerThreadgroup:", Size { width: threads, height: 1, depth: 1 } => Size,
                Size { width: threads.clamp(1, 32), height: 1, depth: 1 } => Size; ());
            target.buffer.note_use(serial, true);
            used[i] = limit * words[i].len() as u32 * 4;
        }
        for (i, target) in targets.iter().enumerate() {
            if target.is_some() && used[i] != 0 {
                if let Some(target) = &mut self.bound.stream_targets[i] {
                    target.offset += used[i];
                    target.vertices += limit;
                    *target.buffer.stream_cursor.lock().unwrap() = (target.offset, target.vertices);
                }
            }
        }
        self.count_stream_queries(written, needed, is_overflow, stream);
        if stream == 0 {
            self.bound.stream_vertices = limit;
        }
        Some(())
    }
    /// Draws adjacency primitives without a geometry shader by removing the adjacent vertices.
    fn draw_adjacency(
        &mut self, count: u32, first: u32, base: i32, instances: u32, first_instance: u32, indexed: bool,
    ) -> Option<()> {
        self.gs = None;
        let Some((corners, source)) = adjacency_sources(self.bound.topology, count) else {
            once(format!("adjacency topology {} is not supported", self.bound.topology));
            return None;
        };
        let output = if corners == 2 { 2 } else { 4 };
        if source.is_empty() {
            return Some(());
        }
        let (capture, _) = self.capture_vertices(count, first, base, instances, first_instance, indexed)?;
        let indices = self.gpu.allocate_short(source.len() * 4)?;
        unsafe {
            std::ptr::copy_nonoverlapping(source.as_ptr(), indices.contents() as *mut u32, source.len());
        }
        let index_count = source.len();
        self.gs = Some(GsState {
            info: Vec::new(),
            capture: capture.clone(),
            vertices: capture.clone(),
            indices,
            counts: capture,
            primitive_ids: None,
            output: Gs { output, ..Gs::default() },
            from_vertex: Some(count),
            source: None,
        });
        let (e, primitive) = self.prepare()?;
        let state = self.gs.clone()?;
        self.tell_buffer(e, VERTEX, 0, &state.vertices, 0);
        msg!(e,
            "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:instanceCount:baseVertex:baseInstance:",
            primitive => usize, index_count => usize, 1 => usize, state.indices.buffer() => Id,
            state.indices.offset => usize, instances as usize => usize, 0 => isize, 0 => usize; ());
        // The next ordinary draw has to bind the original vertex buffers again.
        self.changed |= changed::VERTICES;
        Some(())
    }
    pub fn draw(&mut self, count: u32, first: u32, instances: u32, first_instance: u32) {
        if count == 0 || instances == 0 {
            return;
        }
        if self.is_deferred() {
            return self.record(Command::Draw { count, first, instances, first_instance });
        }
        if !self.allowed() {
            return;
        }
        self.note_draw(count, instances);
        if self.bound.topology > 32 {
            self.gs = None;
            let _ = self.draw_patches(count, first, 0, instances, first_instance, false);
            return;
        }
        self.tess = None;
        if let Some(shader) = self.bound.stages[GEOMETRY].shader.clone() {
            if shader.code.geometry().is_some() {
                let _ = self.draw_geometry(&shader, count, first, 0, instances, first_instance, false);
                return;
            }
        }
        if matches!(self.bound.topology, 10..=13) && self.bound.stages[GEOMETRY].shader.is_none() {
            let _ = self.draw_adjacency(count, first, 0, instances, first_instance, false);
            return;
        }
        self.gs = None;
        if let Some(draws) = self.write_streams(count, first, 0, instances, first_instance, false) {
            if !draws {
                return;
            }
        }
        if matches!(self.bound.topology, 10..=13)
            && self.bound.stages[GEOMETRY].shader.as_ref().is_none_or(|s| s.code.geometry().is_none())
        {
            let _ = self.draw_adjacency(count, first, 0, instances, first_instance, false);
            return;
        }
        let Some((e, primitive)) = self.prepare() else { return };
        msg!(e, "drawPrimitives:vertexStart:vertexCount:instanceCount:baseInstance:", primitive => usize,
            first as usize => usize, count as usize => usize, instances as usize => usize, first_instance as usize => usize; ());
    }
    /// Draws the vertices that stream output wrote last.
    pub fn draw_auto(&mut self) {
        if self.is_deferred() {
            return self.record(Command::DrawAuto);
        }
        if !self.allowed() {
            return;
        }
        let count = self.bound.vertices[0].as_ref()
            .map(|v| v.buffer.stream_cursor.lock().unwrap().1)
            .unwrap_or(self.bound.stream_vertices);
        if count != 0 {
            self.draw(count, 0, 1, 0);
        }
    }
    /// The index buffer, its offset in bytes and MTLIndexType.
    fn indices(&self) -> Option<(Memory, usize, usize)> {
        let (buffer, format, offset) = self.bound.indices.as_ref()?;
        buffer.note_use(self.gpu.open.load(SeqCst), false);
        Some((buffer.memory()?, *offset as usize, (*format == format::R32_UINT) as usize))
    }
    pub fn draw_indexed(&mut self, count: u32, first: u32, base: i32, instances: u32, first_instance: u32) {
        if count == 0 || instances == 0 {
            return;
        }
        if self.is_deferred() {
            return self.record(Command::DrawIndexed { count, first, base, instances, first_instance });
        }
        if !self.allowed() {
            return;
        }
        self.note_draw(count, instances);
        if self.bound.topology > 32 {
            self.gs = None;
            let _ = self.draw_patches(count, first, base, instances, first_instance, true);
            return;
        }
        self.tess = None;
        if let Some(shader) = self.bound.stages[GEOMETRY].shader.clone() {
            if shader.code.geometry().is_some() {
                let _ = self.draw_geometry(&shader, count, first, base, instances, first_instance, true);
                return;
            }
        }
        if matches!(self.bound.topology, 10..=13) && self.bound.stages[GEOMETRY].shader.is_none() {
            let _ = self.draw_adjacency(count, first, base, instances, first_instance, true);
            return;
        }
        self.gs = None;
        if let Some(draws) = self.write_streams(count, first, base, instances, first_instance, true) {
            if !draws {
                return;
            }
        }
        if matches!(self.bound.topology, 10..=13)
            && self.bound.stages[GEOMETRY].shader.as_ref().is_none_or(|s| s.code.geometry().is_none())
        {
            let _ = self.draw_adjacency(count, first, base, instances, first_instance, true);
            return;
        }
        let Some((e, primitive)) = self.prepare() else { return };
        let Some((memory, offset, kind)) = self.indices() else { return };
        let offset = memory.offset + offset + first as usize * (2 << kind);
        msg!(e,
            "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:instanceCount:baseVertex:baseInstance:",
            primitive => usize, count as usize => usize, kind => usize, memory.buffer() => Id, offset => usize,
            instances as usize => usize, base as isize => isize, first_instance as usize => usize; ());
    }
    pub fn draw_indirect(&mut self, arguments: &Ref<Resource>, at: u32, indexed: bool) {
        if !valid_arguments(arguments, at, if indexed { 20 } else { 16 }) { return }
        if self.is_deferred() {
            let command = Command::DrawIndirect { arguments: arguments.clone(), at, indexed };
            return self.record(command);
        }
        if !self.allowed() {
            return;
        }
        let geometry = self.bound.stages[GEOMETRY].shader.clone();
        let resolved = self.bound.topology > 32
            || matches!(self.bound.topology, 10..=13)
            || geometry.as_ref().is_some_and(|s| s.code.geometry().is_some() || s.streams.is_some());
        if resolved {
            let Some(source) = arguments.memory() else { return };
            let serial = self.gpu.open.load(SeqCst);
            self.commit();
            self.gpu.wait(serial);
            let base = unsafe { source.contents().add(at as usize) as *const u32 };
            let argument = |n: usize| unsafe { base.add(n).read_volatile() };
            if indexed {
                self.draw_indexed(argument(0), argument(2), argument(3) as i32, argument(1), argument(4));
            } else {
                self.draw(argument(0), argument(2), argument(1), argument(3));
            }
            return;
        }
        self.tess = None;
        self.gs = None;
        let Some(source) = arguments.memory() else { return };
        if let Some(copy) = self.kept_arguments(arguments, at) {
            let (topology, is_drawn) = (self.bound.topology, self.is_drawn());
            self.note_work(|answer| answer.later.push(Later::Draw { arguments: copy.clone(), topology, is_drawn }));
        }
        let Some((e, primitive)) = self.prepare() else { return };
        arguments.note_use(self.gpu.open.load(SeqCst), false);
        let at = source.offset + at as usize;
        if !indexed {
            return msg!(e, "drawPrimitives:indirectBuffer:indirectBufferOffset:", primitive => usize,
                source.buffer() => Id, at => usize; ());
        }
        let Some((memory, offset, kind)) = self.indices() else { return };
        msg!(e, "drawIndexedPrimitives:indexType:indexBuffer:indexBufferOffset:indirectBuffer:indirectBufferOffset:",
            primitive => usize, kind => usize, memory.buffer() => Id, memory.offset + offset => usize,
            source.buffer() => Id, at => usize; ());
    }

    fn prepare_compute(&mut self) -> Option<(Id, Size)> {
        let shader = self.bound.stages[COMPUTE].shader.clone()?;
        let compiled = crate::timed("waiting for a compute shader", || shader.code.compiled(Role::Usual))?;
        let e = self.compute();
        msg!(e, "setComputePipelineState:", compiled.pipeline.as_ref()?.0 => Id; ());
        self.bind(e, COMPUTE);
        let [x, y, z] = compiled.threads;
        Some((e, Size { width: x as usize, height: y as usize, depth: z as usize }))
    }
    pub fn dispatch(&mut self, x: u32, y: u32, z: u32) {
        if x == 0 || y == 0 || z == 0 {
            return;
        }
        if self.is_deferred() {
            return self.record(Command::Dispatch { x, y, z });
        }
        if !self.allowed() {
            return;
        }
        let Some((e, threads)) = self.prepare_compute() else { return };
        if crate::watch::lists_passes() {
            let shader = self.bound.stages[COMPUTE].shader.as_ref().map_or(0, |s| s.id);
            name_pass(e, || format!("compute shader {shader}, {x}x{y}x{z} groups of {threads:?}"));
        }
        let all = [x as usize, y as usize, z as usize, threads.width, threads.height, threads.depth];
        self.note_work(|answer| answer.numbers[statistics::COMPUTE_RUNS] += all.iter().map(|n| *n as u64).product::<u64>());
        msg!(e, "dispatchThreadgroups:threadsPerThreadgroup:",
            Size { width: x as usize, height: y as usize, depth: z as usize } => Size, threads => Size; ());
    }
    pub fn dispatch_indirect(&mut self, arguments: &Ref<Resource>, at: u32) {
        if !valid_arguments(arguments, at, 12) { return }
        if self.is_deferred() {
            let command = Command::DispatchIndirect { arguments: arguments.clone(), at };
            return self.record(command);
        }
        if !self.allowed() {
            return;
        }
        let Some(source) = arguments.memory() else { return };
        let copy = self.kept_arguments(arguments, at);
        let Some((e, threads)) = self.prepare_compute() else { return };
        if let Some(copy) = copy {
            let threads = (threads.width * threads.height * threads.depth) as u64;
            self.note_work(|answer| answer.later.push(Later::Dispatch { arguments: copy.clone(), threads }));
        }
        arguments.note_use(self.gpu.open.load(SeqCst), false);
        msg!(e, "dispatchThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerThreadgroup:",
            source.buffer() => Id, source.offset + at as usize => usize, threads => Size; ());
    }

    // --- Showing a frame ---

    fn show(&mut self, source: &Ref<Resource>, frame: Option<&crate::screen::Frame>, color_space: u32) {
        self.end_encoder();
        self.finish_clears();
        let Some(frame) = frame else { return };
        let Some(texture) = source.texture(0) else { return };
        let commands = self.commands();
        self.show.encode(commands, texture, source.desc.format, color_space, frame);
    }
}

/// Shows textures on the screen, with a shader for each kind of texture.
#[derive(Default)]
pub struct Show {
    pipelines: HashMap<(bool, bool, bool, usize), Option<Obj>>,
    cursor: crate::hud::Pointer,
}
impl Show {
    pub fn encode(&mut self, commands: Id, texture: Id, format: u32, color_space: u32, frame: &crate::screen::Frame) {
        let drawable = frame.picture.0;
        let is_multi = msg!(texture, "sampleCount"; usize) > 1;
        let target = layer_format(format);
        let encode_linear = format == format::R16G16B16A16_FLOAT && color_space == COLOR_SPACE_SRGB;
        // Programs that use the whole range of an HDR screen do not expect a ramp.
        let ramp = frame.ramp.as_ref().filter(|_| target != HDR_LAYER_FORMAT);
        let make = || present_pipeline(metal::device().ok_or("no graphics card")?, is_multi, encode_linear, ramp.is_some(), target);
        let pipeline = self.pipelines.entry((is_multi, encode_linear, ramp.is_some(), target))
            .or_insert_with(|| make().map_err(once).ok());
        let Some(pipeline) = pipeline else { return };
        // The numbers go to the screen as they are, so they must not be decoded.
        let pixel = msg!(texture, "pixelFormat"; usize);
        let raw = if format::is_srgb(pixel as u32) {
            Obj::owned(msg!(texture, "newTextureViewWithPixelFormat:", pixel - 1 => usize; Id))
        } else {
            Obj::retain(texture)
        };
        let Some(raw) = raw else { return };
        const DONT_CARE: usize = 0;
        const STORE: usize = 1;
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", msg!(drawable, "texture"; Id) => Id; ());
        msg!(c, "setLoadAction:", DONT_CARE => usize; ());
        msg!(c, "setStoreAction:", STORE => usize; ());
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
        msg!(e, "setFragmentTexture:atIndex:", raw.0 => Id, 0 => usize; ());
        if let Some(ramp) = ramp {
            msg!(e, "setFragmentBytes:length:atIndex:", ramp.as_ptr() => *const [u16; 4], size_of_val(&**ramp) => usize, 0 => usize; ());
        }
        msg!(e, "drawPrimitives:vertexStart:vertexCount:", 3 => usize, 0 => usize, 3 => usize; ());
        let shown = msg!(drawable, "texture"; Id);
        let (w, h) = (msg!(shown, "width"; usize), msg!(shown, "height"; usize));
        crate::hud::draw(e, w, h, target, color_space);
        if let Some(cursor) = &frame.cursor {
            if let Err(problem) = self.cursor.draw(e, w, h, cursor, target, color_space) {
                crate::hud::CAN_DRAW_POINTER.store(false, SeqCst);
                once(format!("cannot draw the cursor: {problem}"));
            }
        }
        msg!(e, "endEncoding"; ());
        msg!(commands, "presentDrawable:", drawable => Id; ());
    }
}
/// For looking into problems: where to save the frame that is shown now. One frame of each
/// second gets a file, which is named after its number.
pub fn frame_file() -> Option<std::path::PathBuf> {
    static LAST: Mutex<(u64, Option<std::time::Instant>)> = Mutex::new((0, None));
    let folder = std::env::var_os("GUNNLOD_FRAMES")?;
    let mut last = LAST.lock().unwrap();
    last.0 += 1;
    if last.1.is_some_and(|t| t.elapsed().as_secs() < 1) {
        return None;
    }
    last.1 = Some(std::time::Instant::now());
    Some(std::path::Path::new(&folder).join(format!("{:06}.ppm", last.0)))
}
/// Writes such a file. The texels have 4 bytes, and `row` bytes are between two rows.
pub unsafe fn write_frame(file: &std::path::Path, format: u32, width: u32, height: u32, texels: *const u8, row: usize) {
    let mut out = format!("P6 {width} {height} 255\n").into_bytes();
    for y in 0..height as usize {
        for texel in std::slice::from_raw_parts(texels.add(y * row), width as usize * 4).chunks_exact(4) {
            let number = u32::from_le_bytes(texel.try_into().unwrap());
            out.extend(match format {
                format::R10G10B10A2_UNORM => [(number >> 2) as u8, (number >> 12) as u8, (number >> 22) as u8],
                format::B8G8R8A8_UNORM | format::B8G8R8A8_UNORM_SRGB | format::B8G8R8X8_UNORM => [texel[2], texel[1], texel[0]],
                _ => [texel[0], texel[1], texel[2]],
            });
        }
    }
    if let Err(e) = std::fs::write(file, out) {
        once(format!("cannot save a frame: {e}"));
    }
}

pub fn compute_pipeline(source: &str, name: &str) -> Option<Obj> {
    let function = metal::compile(source, name).map_err(once).ok()?;
    let null = std::ptr::null_mut::<Id>();
    let device = metal::device()?;
    Obj::owned(msg!(device, "newComputePipelineStateWithFunction:error:", function.0 => Id, null => *mut Id; Id))
}
/// Makes a shader that fills a texture. The type is a MTLTextureType.
pub fn clear_shader(metal_type: usize, kind: Numbers) -> Option<Obj> {
    let ty = match kind {
        Numbers::Float => "float",
        Numbers::Uint => "uint",
        Numbers::Sint => "int",
    };
    let (name, place) = match metal_type {
        2 => ("2d", "at.xy"),
        3 => ("2d_array", "at.xy, at.z"),
        7 => ("3d", "at"),
        9 => ("_buffer", "at.x + lead"),
        _ => return None,
    };
    let source = format!(
        "#include <metal_stdlib>\nusing namespace metal;\n\
         kernel void clear(texture{name}<{ty}, access::write> t [[texture(0)]], constant {ty}4& value [[buffer(0)]], \
         constant uint& lead [[buffer(1)]], uint3 at [[thread_position_in_grid]]) {{ t.write(value, {place}); }}"
    );
    compute_pipeline(&source, "clear")
}
/// Fills a rectangle of a texture, at an offset that the caller gives. The threads cover only
/// that rectangle; the array or the depth of a 3D texture is passed to the shader as usual.
pub fn clear_rect_shader(metal_type: usize, kind: Numbers) -> Option<Obj> {
    let ty = match kind {
        Numbers::Float => "float",
        Numbers::Uint => "uint",
        Numbers::Sint => "int",
    };
    let (name, place) = match metal_type {
        2 => ("2d", "at.xy + offset"),
        3 => ("2d_array", "at.xy + offset, at.z"),
        7 => ("3d", "at + uint3(offset.x, offset.y, 0)"),
        9 => ("_buffer", "at.x + offset.x"),
        _ => return None,
    };
    let source = format!(
        "#include <metal_stdlib>\nusing namespace metal;\n\
         kernel void clear(texture{name}<{ty}, access::write> t [[texture(0)]], constant {ty}4& value [[buffer(0)]], \
         constant uint2& offset [[buffer(1)]], uint3 at [[thread_position_in_grid]]) {{ t.write(value, {place}); }}"
    );
    compute_pipeline(&source, "clear")
}
/// Runs such a shader. `lead` is how many texels of a buffer stay as they are.
pub fn clear_texture(e: Id, shader: &Obj, texture: Id, lead: u32, values: [u32; 4]) {
    let width = msg!(texture, "width"; usize) - lead as usize;
    let height = msg!(texture, "height"; usize);
    let depth = msg!(texture, "depth"; usize) * msg!(texture, "arrayLength"; usize);
    msg!(e, "setComputePipelineState:", shader.0 => Id; ());
    msg!(e, "setTexture:atIndex:", texture => Id, 0 => usize; ());
    msg!(e, "setBytes:length:atIndex:", values.as_ptr() => *const u32, 16 => usize, 0 => usize; ());
    msg!(e, "setBytes:length:atIndex:", &lead => *const u32, 4 => usize, 1 => usize; ());
    msg!(e, "dispatchThreads:threadsPerThreadgroup:", Size { width, height, depth } => Size,
        Size { width: 32, height: 1, depth: 1 } => Size; ());
}

/// The format of the layers that frames are shown in.
pub const LAYER_FORMAT: usize = 80;
/// The layer format for swap chains whose format can carry HDR.
pub const HDR_LAYER_FORMAT: usize = 115;
pub const COLOR_SPACE_SRGB: u32 = 0;
pub const COLOR_SPACE_SCRGB: u32 = 1;
pub const COLOR_SPACE_HDR10: u32 = 12;
/// Whether a swap chain of this format can show a color space.
pub fn supports_color_space(format: u32, color_space: u32) -> bool {
    match color_space {
        COLOR_SPACE_SRGB => true,
        COLOR_SPACE_SCRGB => format == format::R16G16B16A16_FLOAT,
        COLOR_SPACE_HDR10 => matches!(format, format::R16G16B16A16_FLOAT | format::R10G10B10A2_UNORM),
        _ => false,
    }
}
/// What a layer needs for the formats that can carry HDR.
pub fn layer_format(format: u32) -> usize {
    if matches!(format, format::R16G16B16A16_FLOAT | format::R10G10B10A2_UNORM) {
        HDR_LAYER_FORMAT
    } else {
        LAYER_FORMAT
    }
}
fn present_pipeline(device: Id, is_multi: bool, encode_linear: bool, has_ramp: bool, target: usize) -> Result<Obj, String> {
    let texture = if is_multi { "texture2d_ms" } else { "texture2d" };
    let read = if is_multi {
        "float4 c = 0; for (uint i = 0; i < t.get_num_samples(); i++) c += t.read(uint2(at.xy), i); c /= t.get_num_samples();"
    } else {
        "float4 c = t.read(uint2(at.xy));"
    };
    let encode = if encode_linear {
        "c = saturate(c); c = select(1.055 * pow(c, 1.0 / 2.4) - 0.055, c * 12.92, c < 0.0031308);"
    } else {
        ""
    };
    let (ramp, change) = if has_ramp {
        let change = "uint3 i = uint3(saturate(c.rgb) * 255 + 0.5); c.rgb = float3(ramp[i.r].r, ramp[i.g].g, ramp[i.b].b) / 65535;";
        (", constant ushort4* ramp [[buffer(0)]]", change)
    } else {
        ("", "")
    };
    let source = format!(
        "#include <metal_stdlib>\nusing namespace metal;\n\
         vertex float4 corner(uint i [[vertex_id]]) {{ return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0, 1); }}\n\
         fragment float4 color({texture}<float> t [[texture(0)]], float4 at [[position]]{ramp}) {{
             {read} {encode} {change} return float4(c.rgb, 1);
         }}"
    );
    let d = metal::new(c"MTLRenderPipelineDescriptor");
    msg!(d.0, "setVertexFunction:", metal::compile(&source, "corner")?.0 => Id; ());
    msg!(d.0, "setFragmentFunction:", metal::compile(&source, "color")?.0 => Id; ());
    let c = msg!(msg!(d.0, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
    msg!(c, "setPixelFormat:", target => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    Obj::owned(msg!(device, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id))
        .ok_or_else(|| metal::error(problem))
}

fn texture_of(view: &Ref<View>) -> Id {
    match &view.texture {
        Some(texture) => texture.0,
        None => view.resource.memory().and_then(|m| view.texels(&m)).unwrap_or(std::ptr::null_mut()),
    }
}
fn same_target(a: &Ref<View>, b: &Ref<View>) -> bool {
    a == b
        || (a.kind == b.kind
            && a.resource == b.resource
            && (a.first_level, a.first_slice, a.slices, a.pixel) == (b.first_level, b.first_slice, b.slices, b.pixel))
}
/// Shaders use the first places for buffers, so vertices come from the other end.
pub fn vertex_index(slot: u32) -> usize {
    30 - slot.min(30) as usize
}

// --- Render passes and pipelines ---

/// Where a pass resolves to before it is known what for.
fn spare_texture(device: Id, (width, height, pixel): (u32, u32, u32)) -> Option<Obj> {
    const TARGET: usize = 4;
    const PRIVATE: usize = 2;
    let d = metal::new(c"MTLTextureDescriptor");
    msg!(d.0, "setPixelFormat:", pixel as usize => usize; ());
    msg!(d.0, "setWidth:", width as usize => usize; ());
    msg!(d.0, "setHeight:", height as usize => usize; ());
    msg!(d.0, "setStorageMode:", PRIVATE => usize; ());
    msg!(d.0, "setUsage:", TARGET => usize; ());
    Obj::owned(msg!(device, "newTextureWithDescriptor:", d.0 => Id; Id))
}
/// For looking into problems: Instruments shows how long each pass takes, under this name.
fn name_pass(e: Id, name: impl FnOnce() -> String) {
    if crate::reports_times() || crate::watch::lists_passes() {
        let name = name();
        crate::watch::pass(&name, crate::hud::draws());
        msg!(e, "setLabel:", metal::string(&name) => Id; ());
    }
}
fn describe(view: &Ref<View>) -> String {
    let desc = &view.resource.desc;
    let (width, height, _) = desc.size(view.first_level);
    format!("{width}x{height}x{} {} {:x}", desc.samples, view.pixel, view.resource.address() & 0xffffff)
}

const LOAD: usize = 1;
const CLEAR: usize = 2;
const STORE: usize = 1;
const STORE_AND_RESOLVE: usize = 3;

/// The index, the place, the number of slices, and whether it is only tested.
type OpenTarget = (usize, Attachment, u32, bool);
/// What is drawn to: a texture with a level, and a slice or a layer of a 3D texture.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Attachment {
    pub texture: Id,
    pub pixel: u32,
    pub level: u32,
    pub slice: u32,
    pub is_3d: bool,
}
impl Attachment {
    fn of(view: &View) -> Attachment {
        Attachment {
            texture: view.texture.as_ref().map_or(std::ptr::null_mut(), |t| t.0),
            pixel: view.pixel,
            level: view.first_level,
            slice: view.first_slice,
            is_3d: view.resource.desc.dimension == Dimension::D3,
        }
    }
    fn set(&self, attachment: Id) {
        msg!(attachment, "setTexture:", self.texture => Id; ());
        msg!(attachment, "setLevel:", self.level as usize => usize; ());
        if self.is_3d {
            msg!(attachment, "setDepthPlane:", self.slice as usize => usize; ());
        } else {
            msg!(attachment, "setSlice:", self.slice as usize => usize; ());
        }
        msg!(attachment, "setStoreAction:", STORE => usize; ());
    }
    /// Attaches a target to a render pass, which clears it to a color if there is one.
    pub fn color(&self, pass: Id, i: usize, clear: Option<[f32; 4]>) {
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", i => usize; Id);
        self.set(c);
        msg!(c, "setLoadAction:", if clear.is_some() { CLEAR } else { LOAD } => usize; ());
        if let Some(color) = clear {
            msg!(c, "setClearColor:", ClearColor(color.map(f64::from)) => ClearColor; ());
        }
    }
    pub fn depth(&self, pass: Id, depth: Option<f32>, stencil: Option<u8>) {
        let d = msg!(pass, "depthAttachment"; Id);
        self.set(d);
        msg!(d, "setLoadAction:", if depth.is_some() { CLEAR } else { LOAD } => usize; ());
        msg!(d, "setClearDepth:", depth.unwrap_or(1.0).into() => f64; ());
        if format::has_stencil(self.pixel) {
            let s = msg!(pass, "stencilAttachment"; Id);
            self.set(s);
            msg!(s, "setLoadAction:", if stencil.is_some() { CLEAR } else { LOAD } => usize; ());
            msg!(s, "setClearStencil:", stencil.unwrap_or(0).into() => u32; ());
        }
    }
}
/// The list primitives of an adjacency topology, as positions in its input vertices.
fn adjacency_sources(topology: u32, count: u32) -> Option<(u32, Vec<u32>)> {
    match topology {
        10 => {
            let mut source = Vec::new();
            for group in 0..count / 4 {
                let at = group * 4;
                source.extend([at + 1, at + 2]);
            }
            Some((2, source))
        }
        11 => {
            let mut source = Vec::new();
            for at in 0..count.saturating_sub(3) {
                source.extend([at + 1, at + 2]);
            }
            Some((2, source))
        }
        12 => {
            let mut source = Vec::new();
            for group in 0..count / 6 {
                let at = group * 6;
                source.extend([at, at + 2, at + 4]);
            }
            Some((3, source))
        }
        13 => {
            let mut source = Vec::new();
            for triangle in 0..count.saturating_sub(4) / 2 {
                let at = triangle * 2;
                if triangle & 1 == 0 {
                    source.extend([at, at + 2, at + 4]);
                } else {
                    source.extend([at, at + 4, at + 2]);
                }
            }
            Some((3, source))
        }
        _ => None,
    }
}
/// Where a geometry shader finds each input in the vertices of the stage before it.
fn geometry_mapping(geometry_shader: &Ref<Shader>, source: &[crate::dxbc::Element]) -> Vec<u32> {
    let input_registers = geometry_shader.code.inputs.iter().filter(|e| e.register != u32::MAX)
        .map(|e| e.register as usize + 1).max().unwrap_or(0);
    let mut mapping = vec![u32::MAX; input_registers * 4];
    for input in geometry_shader.code.inputs.iter().filter(|e| e.register != u32::MAX) {
        let Some(output) = source.iter()
            .find(|o| o.name.eq_ignore_ascii_case(&input.name) && o.index == input.index)
        else {
            continue;
        };
        for c in (0..4).filter(|c| input.mask >> c & 1 != 0 && output.mask >> c & 1 != 0) {
            mapping[input.register as usize * 4 + c as usize] = output.register * 4 + c;
        }
    }
    mapping
}
pub fn set_layers(pass: Id, slices: u32) {
    if slices != u32::MAX {
        msg!(pass, "setRenderTargetArrayLength:", slices as usize => usize; ());
    }
}

/// Metal wants a limit from 1 to 64 that suits the way of dividing.
fn most_factor(patch: &crate::dxil::Patch) -> usize {
    const POWERS: u32 = 2;
    const ODD: u32 = 3;
    const EVEN: u32 = 4;
    let most = patch.most.clamp(1.0, 64.0).ceil() as usize;
    match patch.partition {
        POWERS => most.next_power_of_two(),
        // There is no odd limit, so this may be one more than the shader wants.
        ODD | EVEN => most.next_multiple_of(2),
        _ => most,
    }
}
/// Reads a number that the tessellator stored as a half.
pub(crate) fn half_to_float(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from(bits >> 10 & 31);
    let fraction = u32::from(bits & 1023);
    if exponent == 0 {
        if fraction == 0 {
            return f32::from_bits(sign);
        }
        let mut mantissa = fraction;
        let mut exponent = -14i32;
        while mantissa & 0x400 == 0 {
            mantissa <<= 1;
            exponent -= 1;
        }
        return f32::from_bits(sign | ((exponent + 127) as u32) << 23 | (mantissa & 1023) << 13);
    }
    if exponent == 31 {
        return f32::from_bits(sign | 0x7f800000 | fraction << 13);
    }
    f32::from_bits(sign | (exponent + 112) << 23 | fraction << 13)
}
/// How many segments a line has under the partitioning mode of its hull shader.
fn line_segments(factor: f32, partition: u32) -> u32 {
    match partition {
        // Powers of two are rounded up after the integer rounding.
        2 => (factor.ceil().clamp(1.0, 64.0) as u32).next_power_of_two().min(64),
        // Fractional odd and even modes have no middle in their ranges.
        3 => {
            let mut count = factor.clamp(1.0, 63.0).ceil() as u32;
            if count % 2 == 0 {
                count += 1;
            }
            count.min(63)
        }
        4 => {
            let mut count = factor.clamp(2.0, 64.0).ceil() as u32;
            if count % 2 == 1 {
                count += 1;
            }
            count.min(64)
        }
        _ => factor.ceil().clamp(1.0, 64.0) as u32,
    }
}
/// The points of a line in its U direction, from 0 to 1.
pub(crate) fn line_positions(factor: f32, partition: u32) -> Vec<f32> {
    let count = line_segments(factor, partition);
    if count <= 1 {
        return vec![0.0, 1.0];
    }
    if !matches!(partition, 3 | 4) {
        return (0..=count).map(|i| i as f32 / count as f32).collect();
    }
    if count == 2 {
        return vec![0.0, 0.5, 1.0];
    }
    let factor = match partition {
        3 => factor.clamp(1.0, 63.0),
        4 => factor.clamp(2.0, 64.0),
        _ => factor,
    };
    // Two outer pieces grow while the equal middle pieces shrink. At the integer boundaries
    // this gives the same evenly divided line as integer partitioning.
    let count_float = count as f32;
    let outer = (factor - (count_float - 2.0)) / (2.0 * count_float);
    let middle = (1.0 - 2.0 * outer) / (count_float - 2.0);
    let mut positions = Vec::with_capacity(count as usize + 1);
    positions.push(0.0);
    let mut at = outer;
    for _ in 0..count - 2 {
        positions.push(at);
        at += middle;
    }
    positions.push(at);
    positions.push(1.0);
    positions
}
/// Matches the signedness of an integer MTLVertexFormat to what the shader attribute declares.
/// Direct3D allows reading e.g. R16G16_SINT into uint4, while Metal rejects signed/unsigned mismatches.
fn vertex_format(format: u32, component: crate::dxbc::Component) -> u32 {
    use crate::dxbc::Component;
    match component {
        Component::Uint => match format {
            4..=6 | 16..=18 => format - 3, // Char2..4 -> UChar2..4, Short2..4 -> UShort2..4
            46 | 50 => format - 1,         // Char -> UChar, Short -> UShort
            32..=35 => format + 4,         // Int..Int4 -> UInt..UInt4
            _ => format,
        },
        Component::Int => match format {
            1..=3 | 13..=15 => format + 3, // UChar2..4 -> Char2..4, UShort2..4 -> Short2..4
            45 | 49 => format + 1,         // UChar -> Char, UShort -> Short
            36..=39 => format - 4,         // UInt..UInt4 -> Int..Int4
            _ => format,
        },
        Component::Float => format,
    }
}

/// Fills an MTLVertexDescriptor or an MTLStageInputOutputDescriptor. `steps` are the numbers for
/// buffers that are the same for all, that go on with each vertex, and with each instance.
pub fn describe_vertices(
    descriptor: Id, vertex: &Code, layout: &[Attribute], strides: &[u32; VERTEX_BUFFERS], steps: [usize; 3],
) -> Result<(), String> {
    let mut ends = [0; VERTEX_BUFFERS];
    let attributes = msg!(descriptor, "attributes"; Id);
    let layouts = msg!(descriptor, "layouts"; Id);
    for input in vertex.inputs.iter().filter(|e| e.system == 0 || e.system == crate::dxbc::system::POSITION) {
        let Some(a) = layout.iter().find(|a| a.is(input)) else {
            return Err(format!("the vertices have no {}{}", input.name, input.index));
        };
        let end = &mut ends[a.slot as usize];
        *end = (a.offset + a.format.bytes).max(*end);
        let m = msg!(attributes, "objectAtIndexedSubscript:", input.register as usize => usize; Id);
        msg!(m, "setFormat:", vertex_format(a.format.vertex, input.component) as usize => usize; ());
        msg!(m, "setOffset:", a.offset as usize => usize; ());
        msg!(m, "setBufferIndex:", vertex_index(a.slot) => usize; ());
        let l = msg!(layouts, "objectAtIndexedSubscript:", vertex_index(a.slot) => usize; Id);
        let stride = strides[a.slot as usize];
        let (function, rate) = match (stride, a.per_instance, a.step) {
            (0, ..) | (_, true, 0) => (steps[0], 0),
            (_, true, step) => (steps[2], step),
            _ => (steps[1], 1),
        };
        let stride = if stride == 0 { u32::next_multiple_of(*end, 4) } else { stride };
        msg!(l, "setStride:", stride as usize => usize; ());
        msg!(l, "setStepFunction:", function => usize; ());
        msg!(l, "setStepRate:", rate as usize => usize; ());
    }
    Ok(())
}
/// A compute pipeline for a vertex shader that writes its outputs to memory.
fn capture_pipeline(
    device: Id, compiled: &Compiled, code: &Code, attributes: &[Attribute], strides: [u32; VERTEX_BUFFERS],
    indices: Option<usize>,
) -> Result<Obj, String> {
    const FOR_ALL: usize = 0;
    const COLUMN: usize = 5;
    const ROW: usize = 6;
    const COLUMN_INDEXED: usize = 7;
    let input = metal::new(c"MTLStageInputOutputDescriptor");
    let column = if indices.is_some() { COLUMN_INDEXED } else { COLUMN };
    describe_vertices(input.0, code, attributes, &strides, [FOR_ALL, column, ROW])?;
    if let Some(kind) = indices {
        let binding = compiled.bindings.iter().find(|b| b.kind == Kind::Memory(Shared::Indices));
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
}
/// Makes a render pipeline whose tessellation vertex function writes its outputs to memory.
fn patch_capture_pipeline(
    device: Id, compiled: &Compiled, patch: &crate::dxil::Patch,
) -> Result<Obj, String> {
    const PARTITIONS: [usize; 5] = [1, 1, 0, 2, 3];
    const BGRA8_UNORM: usize = 80;
    let d = metal::new(c"MTLRenderPipelineDescriptor");
    msg!(d.0, "setRasterizationEnabled:", false => bool; ());
    msg!(d.0, "setVertexFunction:", compiled.function.0 => Id; ());
    msg!(d.0, "setTessellationPartitionMode:", PARTITIONS[patch.partition.min(4) as usize] => usize; ());
    msg!(d.0, "setTessellationFactorStepFunction:", 1 => usize; ());
    msg!(d.0, "setTessellationOutputWindingOrder:", (patch.primitive == 3) as usize => usize; ());
    msg!(d.0, "setMaxTessellationFactor:", most_factor(patch) => usize; ());
    // The pass needs one target, even though the vertex function writes nothing into it.
    let colors = msg!(d.0, "colorAttachments"; Id);
    let c = msg!(colors, "objectAtIndexedSubscript:", 0 => usize; Id);
    msg!(c, "setPixelFormat:", BGRA8_UNORM => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    Obj::owned(msg!(device, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id,
        &mut problem => *mut Id; Id))
        .ok_or_else(|| format!("Metal cannot make a tessellation capture pipeline: {}", metal::error(problem)))
}
/// Writes captured vertices to one stream output buffer.
fn stream_pipeline() -> Option<&'static Obj> {
    const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
struct Stream { uint from_stride, to_stride, vertices, primitives, corners, is_strip; };
kernel void stream(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]],
                   const device uint* words [[buffer(2)]],
                   constant Stream& s [[buffer(3)]], uint i [[thread_position_in_grid]]) {
    uint v = i / s.to_stride, word = words[i % s.to_stride], n = v / s.corners, corner = v % s.corners;
    if (word == ~0u) return;
    uint instance = n / s.primitives, primitive = n % s.primitives;
    // Every second triangle of a strip has two corners the other way round.
    if (s.is_strip && s.corners == 3u && (primitive & 1u) && corner) corner = 3u - corner;
    uint source = instance * s.vertices + (s.is_strip ? primitive + corner : primitive * s.corners + corner);
    to[i] = from[source * s.from_stride + word];
}
";
    static PIPELINE: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
    PIPELINE.get_or_init(|| compute_pipeline(SOURCE, "stream")).as_ref()
}
/// Writes captured vertices whose order is given by a table of positions.
fn stream_mapped_pipeline() -> Option<&'static Obj> {
    const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
struct Mapped { uint from_stride, to_stride, vertices, per_instance, limit; };
kernel void stream(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]],
                   const device uint* words [[buffer(2)]], const device uint* sources [[buffer(3)]],
                   constant Mapped& s [[buffer(4)]], uint i [[thread_position_in_grid]]) {
    uint v = i / s.to_stride, word = words[i % s.to_stride];
    if (v >= s.limit || word == ~0u) return;
    uint source = (v / s.per_instance) * s.vertices + sources[v % s.per_instance];
    to[i] = from[source * s.from_stride + word];
}
";
    static PIPELINE: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
    PIPELINE.get_or_init(|| compute_pipeline(SOURCE, "stream")).as_ref()
}
/// Writes the complete primitives of geometry shader invocations to stream output buffers.
fn stream_geometry_pipeline() -> Option<&'static Obj> {
    const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
struct Pack { uint from_stride, to_stride, region, invocations, limit; };
kernel void stream(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]],
                   const device uint* indices [[buffer(2)]], const device uint* offsets [[buffer(3)]],
                   const device uint* words [[buffer(4)]], constant Pack& s [[buffer(5)]],
                   uint i [[thread_position_in_grid]]) {
    if (i >= s.invocations) return;
    uint start = offsets[i], end = min(offsets[i + 1], s.limit);
    for (uint v = start; v < end; v++) {
        uint source = indices[i * s.region + (v - start)];
        for (uint k = 0; k < s.to_stride; k++) {
            uint word = words[k];
            if (word != ~0u) to[v * s.to_stride + k] = from[source * s.from_stride + word];
        }
    }
}
";
    static PIPELINE: std::sync::OnceLock<Option<Obj>> = std::sync::OnceLock::new();
    PIPELINE.get_or_init(|| compute_pipeline(SOURCE, "stream")).as_ref()
}
pub fn new_pipeline(recipe: &Recipe) -> Result<Obj, String> {
    let Recipe { key, vertex, pixel, geometry, attributes, blend, dual_source, patch, mesh, generated } = recipe;
    let layout = attributes.as_ref();
    let device = metal::device().ok_or("no graphics card")?;
    let broken = || String::from("something is not drawn because of its shader");
    let d = metal::new(if mesh.is_some() { c"MTLMeshRenderPipelineDescriptor" } else { c"MTLRenderPipelineDescriptor" });
    let function = if let Some(source) = generated {
        Some(metal::compile(source, crate::msl::ENTRY).map_err(|e| format!("something is not drawn: {e}"))?)
    } else {
        let mut function = Obj::retain(vertex.compiled(Role::Usual).ok_or_else(broken)?.function.0);
        if let Some(geometry) = geometry {
            function = Some(vertex.joined(geometry).map_err(|e| format!("something is not drawn: {e}"))?);
        }
        function
    }
    .ok_or_else(broken)?;
    if let Some(object) = mesh {
        msg!(d.0, "setMeshFunction:", function.0 => Id; ());
        if let Some(object) = object {
            msg!(d.0, "setObjectFunction:", object.compiled(Role::Usual).ok_or_else(broken)?.function.0 => Id; ());
        }
    } else {
        msg!(d.0, "setVertexFunction:", function.0 => Id; ());
    }
    if let Some(pixel) = pixel {
        let role = if *dual_source { Role::DualSource } else { Role::Usual };
        msg!(d.0, "setFragmentFunction:", pixel.compiled(role).ok_or_else(broken)?.function.0 => Id; ());
    } else if key.hidden != 0 {
        let source = format!("struct Out {{ uint samples [[sample_mask]]; }};\nfragment Out hide() {{ return Out {{ 0x{:x}u }}; }}", !key.hidden);
        msg!(d.0, "setFragmentFunction:", metal::compile(&source, "hide")?.0 => Id; ());
    }

    // --- Vertices ---
    if let Some(patch) = patch {
        // Whole numbers, powers of 2, odd and even with fractions.
        const PARTITIONS: [usize; 5] = [1, 1, 0, 2, 3];
        const PER_PATCH: usize = 1;
        const CLOCKWISE: u32 = 3;
        if !matches!(patch.primitive, 3 | 4) {
            return Err("tessellation into points and lines is not supported".into());
        }
        msg!(d.0, "setTessellationPartitionMode:", PARTITIONS[patch.partition.min(4) as usize] => usize; ());
        msg!(d.0, "setTessellationFactorStepFunction:", PER_PATCH => usize; ());
        // 1 means counter-clockwise. In a patch, v goes up in Metal and down in Direct3D.
        msg!(d.0, "setTessellationOutputWindingOrder:", (patch.primitive == CLOCKWISE) as usize => usize; ());
        msg!(d.0, "setMaxTessellationFactor:", most_factor(patch) => usize; ());
    } else if mesh.is_none() && generated.is_none() {
        // The numbers of Metal: the same for all, for each vertex, and for each instance.
        let v = metal::new(c"MTLVertexDescriptor");
        describe_vertices(v.0, vertex, layout.map_or(&[], |l| l), &key.strides, [0, 1, 2])?;
        msg!(d.0, "setVertexDescriptor:", v.0 => Id; ());
    }

    // --- Targets ---
    let colors = msg!(d.0, "colorAttachments"; Id);
    for (i, pixel) in key.colors.iter().enumerate().filter(|(_, p)| **p != 0) {
        let c = msg!(colors, "objectAtIndexedSubscript:", i => usize; Id);
        msg!(c, "setPixelFormat:", *pixel as usize => usize; ());
        let t = blend.target(i);
        // Red is the lowest bit in Direct3D and the highest one in Metal.
        let mask = (t.mask as usize & 15).reverse_bits() >> (usize::BITS - 4);
        msg!(c, "setWriteMask:", mask => usize; ());
        if t.enabled == 0 {
            continue;
        }
        const FACTORS: [usize; 20] = [0, 0, 1, 2, 3, 4, 5, 8, 9, 6, 7, 10, 0, 0, 11, 12, 15, 16, 17, 18];
        let factor = |n: u32| FACTORS[n as usize];
        msg!(c, "setBlendingEnabled:", true => bool; ());
        msg!(c, "setSourceRGBBlendFactor:", factor(t.color[0]) => usize; ());
        msg!(c, "setDestinationRGBBlendFactor:", factor(t.color[1]) => usize; ());
        msg!(c, "setRgbBlendOperation:", t.color[2] as usize - 1 => usize; ());
        msg!(c, "setSourceAlphaBlendFactor:", factor(t.alpha[0]) => usize; ());
        msg!(c, "setDestinationAlphaBlendFactor:", factor(t.alpha[1]) => usize; ());
        msg!(c, "setAlphaBlendOperation:", t.alpha[2] as usize - 1 => usize; ());
    }
    if key.depth != 0 {
        msg!(d.0, "setDepthAttachmentPixelFormat:", key.depth as usize => usize; ());
        if format::has_stencil(key.depth) {
            msg!(d.0, "setStencilAttachmentPixelFormat:", key.depth as usize => usize; ());
        }
    }
    msg!(d.0, "setRasterSampleCount:", key.samples as usize => usize; ());
    msg!(d.0, "setAlphaToCoverageEnabled:", blend.alpha_to_coverage != 0 => bool; ());
    let mut problem: Id = std::ptr::null_mut();
    let made = if mesh.is_some() {
        msg!(device, "newRenderPipelineStateWithMeshDescriptor:options:reflection:error:",
            d.0 => Id, 0 => usize, std::ptr::null_mut() => Id, &mut problem => *mut Id; Id)
    } else {
        msg!(d.0, "setInputPrimitiveTopology:", key.topology => usize; ());
        msg!(device, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id)
    };
    Obj::owned(made).ok_or_else(|| format!("Metal cannot make a pipeline: {}", metal::error(problem)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::Component;

    #[test]
    fn vertex_format_matches_shader_signedness() {
        assert_eq!(vertex_format(16, Component::Uint), 13); // Short2 -> UShort2
        assert_eq!(vertex_format(18, Component::Uint), 15); // Short4 -> UShort4
        assert_eq!(vertex_format(13, Component::Int), 16);  // UShort2 -> Short2
        assert_eq!(vertex_format(6, Component::Uint), 3);   // Char4 -> UChar4
        assert_eq!(vertex_format(35, Component::Uint), 39); // Int4 -> UInt4
        assert_eq!(vertex_format(39, Component::Int), 35);  // UInt4 -> Int4
        assert_eq!(vertex_format(50, Component::Uint), 49); // Short -> UShort
        assert_eq!(vertex_format(31, Component::Float), 31); // Float4 unchanged
    }

    #[test]
    fn presents_to_an_hdr_layer() {
        let Some(device) = metal::device() else { return };
        assert!(present_pipeline(device, false, false, false, HDR_LAYER_FORMAT).is_ok());
        assert!(present_pipeline(device, true, false, false, HDR_LAYER_FORMAT).is_ok());
    }

    #[test]
    fn ramps_change_the_brightness() {
        let Some(device) = metal::device() else { return };
        let _pool = Pool::new();
        const BGRA: usize = 80;
        let texture = || {
            let d = metal::new(c"MTLTextureDescriptor");
            msg!(d.0, "setPixelFormat:", BGRA => usize; ());
            msg!(d.0, "setUsage:", 1 | 4 => usize; ());
            Obj::owned(msg!(device, "newTextureWithDescriptor:", d.0 => Id; Id)).unwrap()
        };
        let (from, to) = (texture(), texture());
        /// MTLRegion
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Region3 {
            origin: [usize; 3],
            size: [usize; 3],
        }
        let one = Region3 { origin: [0; 3], size: [1; 3] };
        // Blue, green, red: 10, 20, 30
        let pixel = [10u8, 20, 30, 255];
        msg!(from.0, "replaceRegion:mipmapLevel:withBytes:bytesPerRow:", one => Region3, 0 => usize, pixel.as_ptr() => *const u8, 4 => usize; ());
        let mut ramp = crate::screen::usual_ramp();
        (ramp[0][30], ramp[1][20]) = (0xffff, 0);
        let ramp = crate::screen::for_shader(&ramp);
        let pipeline = present_pipeline(device, false, false, true, BGRA).unwrap();
        let queue = Obj::owned(msg!(device, "newCommandQueue"; Id)).unwrap();
        let commands = msg!(queue.0, "commandBuffer"; Id);
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", to.0 => Id; ());
        msg!(c, "setStoreAction:", 1 => usize; ());
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
        msg!(e, "setFragmentTexture:atIndex:", from.0 => Id, 0 => usize; ());
        msg!(e, "setFragmentBytes:length:atIndex:", ramp.as_ptr() => *const [u16; 4], size_of_val(&*ramp) => usize, 0 => usize; ());
        msg!(e, "drawPrimitives:vertexStart:vertexCount:", 3 => usize, 0 => usize, 3 => usize; ());
        msg!(e, "endEncoding"; ());
        msg!(commands, "commit"; ());
        msg!(commands, "waitUntilCompleted"; ());
        let mut shown = [0u8; 4];
        msg!(to.0, "getBytes:bytesPerRow:fromRegion:mipmapLevel:", shown.as_mut_ptr() => *mut u8, 4 => usize, one => Region3, 0 => usize; ());
        assert_eq!(shown, [10, 0, 255, 255]);
    }

    #[test]
    fn tessellation_factors_are_read_from_halves() {
        assert_eq!(half_to_float(0x0000), 0.0);
        assert_eq!(half_to_float(0x3c00), 1.0);
        assert_eq!(half_to_float(0x3800), 0.5);
        assert_eq!(half_to_float(0xc200), -3.0);
        assert_eq!(half_to_float(0x7c00), f32::INFINITY);
        assert_eq!(half_to_float(0x0001), 2.0f32.powi(-24));
    }

    #[test]
    fn tessellation_lines_follow_the_partitioning_mode() {
        let about = |positions: &[f32], expected: &[f32]| {
            assert_eq!(positions.len(), expected.len());
            for (at, want) in positions.iter().zip(expected) {
                assert!((at - want).abs() < 1e-6, "{at} is not {want}");
            }
        };
        about(&line_positions(3.0, 1), &[0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]);
        about(&line_positions(3.0, 2), &[0.0, 0.25, 0.5, 0.75, 1.0]);
        about(&line_positions(3.5, 3), &[0.0, 0.05, 0.35, 0.65, 0.95, 1.0]);
        about(&line_positions(2.0, 4), &[0.0, 0.5, 1.0]);
        about(&line_positions(3.0, 4), &[0.0, 0.125, 0.5, 0.875, 1.0]);
        about(&line_positions(0.0, 3), &[0.0, 1.0]);
    }
}
