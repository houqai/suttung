//! Turns the notes of command lists into commands of Metal.
mod patches;
mod structures;

use self::patches::{Handed, Vertices};
use self::structures::Rays;
use super::state_object::StateObject;
use super::descriptors::{Descriptor, DescriptorHeap, Slot, Target, STEP};
use super::debug::{is_enabled, report};
use super::list::{COMPUTE, *};
use super::memory::{find, has_mesh_shaders, update_reachable, Block, Body, Footprint, Place, Sub};
use super::pipeline::{Graphics, Part, Pipeline, Work};
use super::root::{Register, RootSignature, Source};
use super::*;
use crate::context::*;
use crate::dxil::Class;
use crate::format::{self, format, Kind as Numbers};
use crate::metal::{self, Id, Obj, Origin, Range, Size};
use crate::msl::Kind;
use crate::resource::Dimension;
use crate::state::{DepthDesc, SamplerDesc};
use crate::{once, HOST};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

/// The number of frames shown so far.
pub static SHOWN: AtomicU64 = AtomicU64::new(0);
/// Some program counts samples, so that passes need memory for it.
pub static COUNTS_SAMPLES: AtomicBool = AtomicBool::new(false);

enum Encoder {
    None,
    Render(Obj),
    Compute(Obj),
    Blit(Obj),
}
struct Clear {
    /// Keeps the texture.
    _body: Arc<Body>,
    target: Target,
    color: [f32; 4],
    depth: Option<f32>,
    stencil: Option<u8>,
}
enum Bound {
    None,
    Table(usize),
    Numbers(Vec<u32>),
    Address(Option<Place>),
}
#[derive(Default)]
struct Root {
    signature: Option<Ref<RootSignature>>,
    arguments: Vec<Bound>,
}
type Targets = [Option<Target>; TARGETS + 1];
/// What a command list has set. The next one starts anew.
struct Set {
    pipeline: Option<Ref<Pipeline>>,
    rays: Option<Ref<StateObject>>,
    heaps: Vec<Ref<DescriptorHeap>>,
    /// Buffers that get vertices: address, size, and the address of the number of bytes in it.
    streams: [[u64; 3]; 4],
    roots: [Root; 2],
    topology: u32,
    viewports: Vec<[f32; 6]>,
    scissors: Vec<[i32; 4]>,
    blend_factor: [f32; 4],
    stencil_reference: u32,
    depth_bounds: [f32; 2],
    /// The buffer and MTLIndexType.
    indices: Option<(Place, usize)>,
    vertices: [Option<(Place, u32)>; VERTEX_BUFFERS],
    /// The last one is for depth and stencil.
    targets: Targets,
    /// The last SetPredication command allows the work commands that follow.
    predicate_allows: bool,
    bodies: Vec<Arc<Body>>,
}
impl Default for Set {
    fn default() -> Set {
        Set {
            pipeline: None,
            rays: None,
            heaps: Vec::new(),
            streams: [[0; 3]; 4],
            roots: Default::default(),
            topology: 0,
            viewports: Vec::new(),
            scissors: Vec::new(),
            blend_factor: [1.0; 4],
            stencil_reference: 0,
            depth_bounds: ALL_DEPTHS,
            indices: None,
            vertices: [const { None }; VERTEX_BUFFERS],
            targets: [None; TARGETS + 1],
            predicate_allows: true,
            bodies: Vec::new(),
        }
    }
}

pub struct Player {
    /// The Direct3D device, for messages of the debug layer.
    device: Back<Device>,
    queue: Obj,
    commands: Option<Obj>,
    /// To find out whether the graphics card had a problem.
    last: Option<Obj>,
    encoder: Encoder,
    clears: Vec<Clear>,
    set: Set,
    changed: bool,
    told: Told,
    current_pipeline: Option<(u64, PipelineKey)>,
    /// The targets of the current pass.
    pass: Targets,
    pass_bodies: Vec<Arc<Body>>,
    pass_size: (u32, u32),
    /// Shaders of the current pass write to more than its targets.
    pass_writes: bool,
    pass_counts: bool,
    /// Queries that count samples at the moment.
    counting: Vec<(Ref<QueryHeap>, u32)>,
    counts: Option<(Arc<Block>, usize)>,
    /// Takes the place of buffers that are missing.
    zeros: Arc<Block>,
    default_sampler: Obj,
    no_depth: Obj,
    clear_shaders: HashMap<(usize, u8), Option<Obj>>,
    /// Shaders for the same, at an offset inside the texture.
    clear_rect_shaders: HashMap<(usize, u8), Option<Obj>>,
    /// Pipelines that paint one value into a part of a target.
    fill_pipelines: HashMap<(u32, u32, u8, bool, bool), Option<(Obj, Option<Obj>)>>,
    /// For `resolve_by_drawing`.
    resolve_pipelines: HashMap<(u32, bool, u8, bool, u32), Option<(Obj, Option<Obj>)>>,
    helpers: HashMap<&'static str, Option<Obj>>,
    show: Show,
    /// An MTLFence that every encoder passes on to the next one. It exists as soon as a shader
    /// chooses descriptors itself: from then on, Metal does not know what depends on what.
    order: Option<Obj>,
    handed: Handed,
    /// Memory for draw commands, how much of it is used, and its size.
    scratch: Option<(Arc<Block>, usize, usize)>,
    /// Only the GPU writes this memory. The next draw on this queue can reuse it.
    isolines: Option<(Arc<Block>, usize)>,
    /// What is left of PATIENCE for this frame.
    pub patience: Duration,
}

const ZEROS: usize = 65536;
/// Of a buffer for numbers of samples.
const ROOM: usize = 65536;

impl Player {
    pub fn new(queue: Obj, owner: &Ref<Device>) -> Option<Player> {
        let device = metal::device()?;
        Some(Player {
            device: Back::new(owner),
            queue,
            commands: None,
            last: None,
            encoder: Encoder::None,
            clears: Vec::new(),
            set: Set::default(),
            changed: true,
            told: Told::default(),
            current_pipeline: None,
            pass: [None; TARGETS + 1],
            pass_bodies: Vec::new(),
            pass_size: (0, 0),
            pass_writes: false,
            pass_counts: false,
            counting: Vec::new(),
            counts: None,
            zeros: Block::reachable(ZEROS)?,
            default_sampler: SamplerDesc::DEFAULT.object(device)?,
            no_depth: DepthDesc::OFF.object(device)?,
            clear_shaders: HashMap::new(),
            clear_rect_shaders: HashMap::new(),
            fill_pipelines: HashMap::new(),
            resolve_pipelines: HashMap::new(),
            helpers: HashMap::new(),
            show: Show::default(),
            order: None,
            handed: Handed::default(),
            scratch: None,
            isolines: None,
            patience: PATIENCE,
        })
    }

    // --- Encoders ---

    pub fn commands(&mut self) -> Id {
        if self.commands.is_none() {
            self.commands = Obj::retain(msg!(self.queue.0, "commandBuffer"; Id));
        }
        self.commands.as_ref().expect("Metal makes no command buffer").0
    }
    /// Lets commands wait for all that are before them, even if Metal sees no reason for that.
    fn keep_order(&mut self) -> Option<()> {
        self.end_encoder();
        self.finish_clears();
        let device = metal::device()?;
        // The passes before this one know nothing of the fence.
        let event = Obj::owned(msg!(device, "newEvent"; Id))?;
        let commands = self.commands();
        msg!(commands, "encodeSignalEvent:value:", event.0 => Id, 1 => u64; ());
        self.commit();
        let commands = self.commands();
        msg!(commands, "encodeWaitForEvent:value:", event.0 => Id, 1 => u64; ());
        self.order = Obj::owned(msg!(device, "newFence"; Id));
        // The first pass must not wait for a fence that nobody has passed on.
        let e = msg!(commands, "blitCommandEncoder"; Id);
        msg!(e, "updateFence:", self.order.as_ref()?.0 => Id; ());
        msg!(e, "endEncoding"; ());
        Some(())
    }
    /// Must be called for each new encoder.
    fn started(&self, e: Id, is_render: bool) {
        const VERTEX: usize = 1;
        const OBJECT_AND_MESH: usize = 8 | 16;
        let Some(fence) = &self.order else { return };
        if is_render {
            let stages = if has_mesh_shaders() { VERTEX | OBJECT_AND_MESH } else { VERTEX };
            msg!(e, "waitForFence:beforeStages:", fence.0 => Id, stages => usize; ());
        } else {
            msg!(e, "waitForFence:", fence.0 => Id; ());
        }
    }
    fn end(&self, e: Id, is_render: bool) {
        const FRAGMENT: usize = 2;
        if let Some(fence) = &self.order {
            if is_render {
                msg!(e, "updateFence:afterStages:", fence.0 => Id, FRAGMENT => usize; ());
            } else {
                msg!(e, "updateFence:", fence.0 => Id; ());
            }
        }
        msg!(e, "endEncoding"; ());
    }
    pub fn end_encoder(&mut self) {
        match std::mem::replace(&mut self.encoder, Encoder::None) {
            Encoder::None => {}
            Encoder::Render(e) => self.end(e.0, true),
            Encoder::Compute(e) | Encoder::Blit(e) => self.end(e.0, false),
        }
        self.current_pipeline = None;
        self.changed = true;
        self.pass_writes = false;
        self.pass_counts = false;
        self.pass_bodies.clear();
    }
    /// Sends off everything so far.
    pub fn commit(&mut self) {
        self.end_encoder();
        self.finish_clears();
        let Some(commands) = self.commands.take() else { return };
        update_reachable();
        crate::hud::watch(commands.0);
        crate::watch::sent(commands.0);
        msg!(commands.0, "commit"; ());
        const ERROR: usize = 5;
        if let Some(last) = self.last.replace(commands) {
            if msg!(last.0, "status"; usize) == ERROR {
                once(format!("the graphics card had a problem: {}", metal::error(msg!(last.0, "error"; Id))));
            }
        }
    }
    /// Only for debugging: what follows gets a command buffer of its own.
    fn split(&mut self) {
        if crate::watch::is_on() {
            self.commit();
        }
    }
    fn blit(&mut self) -> Id {
        // Clears that still wait belong before what comes next.
        if let (Encoder::Blit(e), true) = (&self.encoder, self.clears.is_empty()) {
            return e.0;
        }
        self.end_encoder();
        self.finish_clears();
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "blitCommandEncoder"; Id)).expect("Metal makes no encoder");
        let id = e.0;
        self.started(id, false);
        self.encoder = Encoder::Blit(e);
        id
    }
    fn compute(&mut self) -> Id {
        if let (Encoder::Compute(e), true) = (&self.encoder, self.clears.is_empty()) {
            return e.0;
        }
        self.end_encoder();
        self.finish_clears();
        self.told = Told::default();
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "computeCommandEncoder"; Id)).expect("Metal makes no encoder");
        let id = e.0;
        self.started(id, false);
        self.encoder = Encoder::Compute(e);
        id
    }

    // --- Playing ---

    pub fn play(&mut self, list: &List) {
        self.set = Set::default();
        self.changed = true;
        for command in list.commands().iter() {
            self.command(command);
        }
        // Queries do not go on in the next list.
        self.counting.clear();
        self.count_samples();
        self.set = Set::default();
    }
    /// Direct3D 12 takes the 64-bit predicate value when SetPredication is executed, not when
    /// each later command is. The graphics card may still be writing that value, so finish what
    /// is before it and read the buffer here.
    fn set_predicate(&mut self, condition: &Option<(Arc<Body>, u64, u32)>) {
        let Some((body, offset, operation)) = condition else {
            self.set.predicate_allows = true;
            return;
        };
        self.end_encoder();
        self.finish_clears();
        self.commit();
        if let Some(last) = &self.last {
            msg!(last.0, "waitUntilCompleted"; ());
        }
        let at = *offset;
        let readable = at % 8 == 0 && at.checked_add(8).is_some_and(|end| end <= body.size() as u64);
        let value = if readable {
            let pointer = body.contents();
            (!pointer.is_null()).then(|| unsafe { (pointer.add(at as usize) as *const u64).read_volatile() })
        } else {
            None
        };
        self.set.predicate_allows = match (value, *operation) {
            (Some(value), 0) => value != 0,
            (Some(value), 1) => value == 0,
            _ => {
                once("predication could not read its buffer".into());
                true
            }
        };
    }
    fn command(&mut self, command: &Command) {
        match command {
            Command::Draw { count, instances, first, first_instance } => {
                if !self.set.predicate_allows {
                    return;
                }
                if *count == 0 || *instances == 0 {
                    return;
                }
                let vertices = Vertices {
                    count: *count, instances: *instances, first: *first, base: 0, first_instance: *first_instance,
                    is_indexed: false,
                };
                if !self.goes_on(vertices) {
                    return;
                }
                let Some((e, primitive)) = self.prepare() else { return };
                msg!(e, "drawPrimitives:vertexStart:vertexCount:instanceCount:baseInstance:", primitive => usize,
                    *first as usize => usize, *count as usize => usize, *instances as usize => usize,
                    *first_instance as usize => usize; ());
            }
            Command::DrawIndexed { count, instances, first, base, first_instance } => {
                if !self.set.predicate_allows {
                    return;
                }
                if *count == 0 || *instances == 0 {
                    return;
                }
                let vertices = Vertices {
                    count: *count, instances: *instances, first: *first, base: *base, first_instance: *first_instance,
                    is_indexed: true,
                };
                if !self.goes_on(vertices) {
                    return;
                }
                let Some((e, primitive)) = self.prepare() else { return };
                let Some((buffer, offset, kind)) = self.indices() else { return };
                msg!(e,
                    "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:instanceCount:baseVertex:baseInstance:",
                    primitive => usize, *count as usize => usize, kind => usize, buffer => Id,
                    offset + *first as usize * (2 << kind) => usize, *instances as usize => usize, *base as isize => isize,
                    *first_instance as usize => usize; ());
            }
            Command::Dispatch([x, y, z]) => {
                if !self.set.predicate_allows {
                    return;
                }
                if *x == 0 || *y == 0 || *z == 0 {
                    return;
                }
                let Some((e, threads)) = self.prepare_compute() else { return };
                let groups = Size { width: *x as usize, height: *y as usize, depth: *z as usize };
                msg!(e, "dispatchThreadgroups:threadsPerThreadgroup:", groups => Size, threads => Size; ());
            }
            Command::DispatchMesh([x, y, z]) => {
                if !self.set.predicate_allows {
                    return;
                }
                if *x == 0 || *y == 0 || *z == 0 {
                    return;
                }
                let Some((e, [object, mesh])) = self.prepare_mesh() else { return };
                let groups = Size { width: *x as usize, height: *y as usize, depth: *z as usize };
                msg!(e, "drawMeshThreadgroups:threadsPerObjectThreadgroup:threadsPerMeshThreadgroup:",
                    groups => Size, object => Size, mesh => Size; ());
            }
            Command::RayPipeline(object) => self.set.rays = Some(object.clone()),
            Command::DispatchRays(desc) => {
                if !self.set.predicate_allows {
                    return;
                }
                if let Some(object) = self.set.rays.clone() {
                    self.dispatch_rays(&object, Rays::Here(desc));
                }
            }
            Command::Build(build) => self.build(build),
            Command::CopyStructure { to, from, mode } => {
                self.copy_structure(*to, *from, *mode);
            }
            Command::StructureInfo { to, kind, structures } => {
                self.structure_info(*to, *kind, structures);
            }
            Command::Indirect { signature, most, arguments, count } => {
                if !self.set.predicate_allows {
                    return;
                }
                self.indirect(signature, *most, arguments, count.as_ref())
            }

            Command::CopyBytes { to, from, len } => {
                if self.set.predicate_allows {
                    self.copy_bytes(to, from, *len as usize);
                }
            }
            Command::CopyTexture { to, corner, from, region } => {
                if self.set.predicate_allows {
                    self.copy_texture(to, *corner, from, *region);
                }
            }
            Command::CopyAll { to, from } => {
                if self.set.predicate_allows {
                    self.copy_all(to, from);
                }
            }
            Command::DepthBounds(bounds) => self.change(|s| s.depth_bounds = *bounds),
            Command::Resolve { to, from, how, predicated } => {
                if !*predicated || self.set.predicate_allows {
                    self.resolve(to, from, *how);
                }
            }
            Command::Write(address, value) => {
                let (Some(place), Some(block)) = (find(*address), Block::new(4)) else { return };
                unsafe { (block.contents as *mut u32).write(*value) };
                let from = Body::hidden(block, 4);
                self.copy_bytes(&(place.body, place.offset as u64), &(from, 0), 4);
            }

            Command::Topology(topology) => self.change(|s| s.topology = *topology),
            Command::Viewports(all) => self.change(|s| s.viewports.clone_from(all)),
            Command::Scissors(all) => self.change(|s| s.scissors.clone_from(all)),
            Command::BlendFactor(factor) => self.change(|s| s.blend_factor = *factor),
            Command::StencilReference(reference) => self.change(|s| s.stencil_reference = *reference),
            Command::ClearState => self.change(|s| *s = Set { blend_factor: [0.0; 4], ..Set::default() }),
            Command::Pipeline(pipeline) => self.change(|s| s.pipeline = Some(pipeline.clone())),
            Command::Predication(condition) => self.set_predicate(condition),
            Command::EndTarget(body) => {
                if self.pass_bodies.iter().any(|b| Arc::ptr_eq(b, body)) {
                    self.end_encoder();
                }
            }
            Command::EndWrites => {
                if self.pass_writes {
                    self.end_encoder();
                }
                if let (Encoder::Compute(e), Some(_)) = (&self.encoder, &self.order) {
                    const BUFFERS_AND_TEXTURES: usize = 3;
                    msg!(e.0, "memoryBarrierWithScope:", BUFFERS_AND_TEXTURES => usize; ());
                }
            }
            Command::Heaps(heaps) => self.change(|s| s.heaps.clone_from(heaps)),
            Command::Bundle(bundle) => {
                self.change(|s| {
                    s.topology = 0;
                    s.pipeline = None;
                });
                bundle.commands().iter().for_each(|c| self.command(c));
            }
            Command::Root(which, signature) => self.change(|s| {
                let root = &mut s.roots[*which];
                if root.signature != *signature {
                    let count = signature.as_ref().map_or(0, |r| r.layout.parameters());
                    let arguments = (0..count).map(|_| Bound::None).collect();
                    *root = Root { signature: signature.clone(), arguments };
                }
            }),
            Command::Argument(which, parameter, argument) => self.apply_argument(*which, *parameter, argument),
            Command::Indices(view) => self.change(|s| {
                s.indices = view.and_then(|(address, _, dxgi)| Some((find(address)?, (dxgi == format::R32_UINT) as usize)));
            }),
            Command::Vertices(start, views) => self.change(|s| {
                for (slot, (address, _, stride)) in s.vertices.iter_mut().skip(*start as usize).zip(views) {
                    *slot = find(*address).map(|place| (place, *stride));
                }
            }),
            Command::Streams(start, views) => self.change(|s| {
                s.streams.iter_mut().skip(*start as usize).zip(views).for_each(|(slot, view)| *slot = *view);
            }),
            Command::Targets(colors, depth) => self.change(|s| {
                s.targets = [None; TARGETS + 1];
                s.bodies.clear();
                let colors = colors.iter().take(TARGETS).enumerate();
                for (i, slot) in colors.chain([(TARGETS, depth)]) {
                    let Some(d) = slot else { continue };
                    if let (Some(target), Some(body)) = (d.target, d.body()) {
                        s.targets[i] = Some(target);
                        s.bodies.push(body);
                    }
                }
            }),

            Command::Clear { target, color, depth, stencil, rects, predicated } => {
                if *predicated && !self.set.predicate_allows {
                    return;
                }
                let (Some(body), Some(target)) = (target.body(), target.target) else { return };
                if rects.is_empty() {
                    self.clear(Clear { _body: body, target, color: *color, depth: *depth, stencil: *stencil });
                } else {
                    // The whole-target clears before this one would otherwise run after it.
                    self.end_encoder();
                    self.finish_clears();
                    self.fill_rects(&target, *color, *depth, *stencil, rects);
                }
            }
            Command::ClearAccess { view, values, is_float, rects } => {
                if self.set.predicate_allows {
                    self.clear_access(view, *values, *is_float, rects);
                }
            }

            Command::BeginQuery(heap, index) => {
                if heap.kind == QueryHeap::OCCLUSION {
                    heap.results.lock().unwrap()[*index as usize] = QueryResult::default();
                    self.counting.push((heap.clone(), *index));
                    self.count_samples();
                }
            }
            Command::EndQuery(heap, index) => {
                if heap.kind == QueryHeap::OCCLUSION {
                    self.counting.retain(|(h, i)| h != heap || i != index);
                    self.count_samples();
                } else {
                    // Metal cannot tell the time between commands of a pass, so this is when they
                    // were sent off.
                    heap.results.lock().unwrap()[*index as usize].time = (HOST.get().unwrap().clock)();
                }
            }
            Command::ResolveQueries { heap, first, count, to } => self.resolve_queries(heap, *first, *count, to),
        }
    }
    fn change(&mut self, f: impl FnOnce(&mut Set)) {
        self.changed = true;
        f(&mut self.set);
    }
    /// Sets one argument of a root signature, as a command of the program does.
    fn apply_argument(&mut self, which: usize, parameter: u32, argument: &Argument) {
        self.changed = true;
        let Some(bound) = self.set.roots[which].arguments.get_mut(parameter as usize) else { return };
        match argument {
            Argument::Table(first) => *bound = Bound::Table(*first),
            Argument::Address(address) => *bound = Bound::Address(find(*address)),
            Argument::Numbers(at, new) => {
                if !matches!(bound, Bound::Numbers(_)) {
                    *bound = Bound::Numbers(Vec::new());
                }
                let Bound::Numbers(numbers) = bound else { return };
                let (start, end) = (*at as usize, *at as usize + new.len());
                if numbers.len() < end {
                    numbers.resize(end, 0);
                }
                numbers[start..end].copy_from_slice(new);
            }
        }
    }

    // --- Clearing ---

    fn clear(&mut self, mut new: Clear) {
        // Drawing that came before has to stay before.
        if let Encoder::Render(_) = self.encoder {
            self.end_encoder();
        }
        if let Some(i) = self.clears.iter().position(|c| is_same(&c.target, &new.target)) {
            let old = self.clears.remove(i);
            new.depth = new.depth.or(old.depth);
            new.stencil = new.stencil.or(old.stencil);
        }
        self.clears.push(new);
    }
    /// Clears in passes of their own.
    fn finish_clears(&mut self) {
        for clear in std::mem::take(&mut self.clears) {
            let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
            let target = &clear.target;
            if format::is_depth(target.attachment.pixel) {
                target.attachment.depth(pass, clear.depth, clear.stencil);
            } else {
                target.attachment.color(pass, 0, Some(clear.color));
            }
            set_layers(pass, target.slices);
            let commands = self.commands();
            let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
            self.started(e, true);
            self.end(e, true);
        }
    }
    /// Clears parts of a target by drawing one value into each rectangle. A load action can only
    /// replace the whole attachment, so the contents outside the rectangles have to stay loaded.
    fn fill_rects(&mut self, target: &Target, color: [f32; 4], depth: Option<f32>, stencil: Option<u8>, rects: &[[i32; 4]]) {
        let pixel = target.attachment.pixel;
        let is_depth = format::is_depth(pixel);
        let (write_depth, write_stencil) = if is_depth { (depth.is_some(), stencil.is_some()) } else { (false, false) };
        if is_depth && !write_depth && !write_stencil {
            return;
        }
        let key = (pixel, target.samples, target.kind as u8, write_depth, write_stencil);
        let Some((shader, depth_state)) = self
            .fill_pipelines
            .entry(key)
            .or_insert_with(|| fill_pipeline(pixel, target.samples, target.kind, write_depth, write_stencil))
            .clone()
        else {
            return;
        };
        for slice in 0..target.slices {
            let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
            let mut attachment = target.attachment;
            attachment.slice += slice;
            if is_depth {
                attachment.depth(pass, None, None);
            } else {
                attachment.color(pass, 0, None);
            }
            msg!(pass, "setDefaultRasterSampleCount:", target.samples as usize => usize; ());
            let commands = self.commands();
            let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
            self.started(e, true);
            msg!(e, "setRenderPipelineState:", shader.0 => Id; ());
            let view = metal::Viewport {
                x: 0.0, y: 0.0, width: target.size.0.into(), height: target.size.1.into(), near: 0.0, far: 1.0,
            };
            msg!(e, "setViewport:", view => metal::Viewport; ());
            if let Some(state) = &depth_state {
                msg!(e, "setDepthStencilState:", state.0 => Id; ());
            }
            let z = if is_depth { depth.unwrap_or(0.0) } else { 0.0 };
            msg!(e, "setVertexBytes:length:atIndex:", &z => *const f32, 4 => usize, 0 => usize; ());
            if is_depth {
                if let Some(value) = stencil {
                    msg!(e, "setStencilReferenceValue:", value as u32 => u32; ());
                }
            } else {
                let values = match target.kind {
                    Numbers::Float => color.map(f32::to_bits),
                    Numbers::Uint => color.map(|v| v as u32),
                    Numbers::Sint => color.map(|v| v as i32 as u32),
                };
                msg!(e, "setFragmentBytes:length:atIndex:", values.as_ptr() => *const u32, 16 => usize, 0 => usize; ());
            }
            for r in rects {
                let (left, top) = (r[0].max(0) as usize, r[1].max(0) as usize);
                let (right, bottom) = (r[2].min(target.size.0 as i32).max(0) as usize, r[3].min(target.size.1 as i32).max(0) as usize);
                if left >= right || top >= bottom {
                    continue;
                }
                let scissor = metal::ScissorRect { x: left, y: top, width: right - left, height: bottom - top };
                msg!(e, "setScissorRect:", scissor => metal::ScissorRect; ());
                // A triangle that covers the viewport, of which the scissor keeps the rectangle.
                msg!(e, "drawPrimitives:vertexStart:vertexCount:", 3 => usize, 0 => usize, 3 => usize; ());
            }
            self.end(e, true);
        }
        self.changed = true;
    }
    fn clear_access(&mut self, view: &Descriptor, mut values: [u32; 4], is_float: bool, rects: &[[i32; 4]]) {
        let Some(_body) = view.body() else { return };
        if let (true, Some((buffer, start, len))) = (view.is_raw, view.buffer) {
            let len = len & !3;
            let [value, ..] = values;
            let byte = value as u8;
            if len == 0 {
                return;
            }
            if value == u32::from_ne_bytes([byte; 4]) {
                let blit = self.blit();
                msg!(blit, "fillBuffer:range:value:", buffer as Id => Id, Range { start, len } => Range, byte => u8; ());
            } else if let Some(block) = Block::new(len) {
                unsafe { std::slice::from_raw_parts_mut(block.contents as *mut u32, len / 4).fill(value) };
                let blit = self.blit();
                copy_buffer(blit, (block.buffer.0, 0), (buffer as Id, start), len);
            }
            return;
        }
        let Some(f) = format(view.format).filter(|_| view.texture != 0) else { return };
        let texture = view.texture as Id;
        let metal_type = msg!(texture, "textureType"; usize);
        if is_float && f.kind != Numbers::Float {
            values = values.map(|v| f32::from_bits(v) as i32 as u32);
        }
        if !rects.is_empty() && matches!(metal_type, 2 | 3 | 7) {
            let (width, height) = (msg!(texture, "width"; usize), msg!(texture, "height"; usize));
            let layers = if metal_type == 3 {
                msg!(texture, "arrayLength"; usize)
            } else if metal_type == 7 {
                msg!(texture, "depth"; usize)
            } else {
                1
            };
            let parts: Vec<[i32; 4]> = rects
                .iter()
                .filter_map(|r| {
                    let (left, top) = (r[0].max(0), r[1].max(0));
                    let (right, bottom) = (r[2].min(width as i32), r[3].min(height as i32));
                    (left < right && top < bottom).then_some([left, top, right, bottom])
                })
                .collect();
            if parts.is_empty() {
                return;
            }
            let Some(shader) = self
                .clear_rect_shaders
                .entry((metal_type, f.kind as u8))
                .or_insert_with(|| clear_rect_shader(metal_type, f.kind))
                .clone()
            else {
                return;
            };
            let e = self.compute();
            msg!(e, "setComputePipelineState:", shader.0 => Id; ());
            msg!(e, "setTexture:atIndex:", texture => Id, 0 => usize; ());
            msg!(e, "setBytes:length:atIndex:", values.as_ptr() => *const u32, 16 => usize, 0 => usize; ());
            for r in parts {
                let offset = [r[0] as u32, r[1] as u32];
                msg!(e, "setBytes:length:atIndex:", offset.as_ptr() => *const u32, 8 => usize, 1 => usize; ());
                let size = Size { width: (r[2] - r[0]) as usize, height: (r[3] - r[1]) as usize, depth: layers };
                msg!(e, "dispatchThreads:threadsPerThreadgroup:", size => Size,
                    Size { width: 32, height: 1, depth: 1 } => Size; ());
            }
            self.told = Told::default();
            self.changed = true;
            return;
        }
        let shader = self.clear_shaders.entry((metal_type, f.kind as u8)).or_insert_with(|| clear_shader(metal_type, f.kind));
        let Some(shader) = shader.clone() else { return };
        let e = self.compute();
        clear_texture(e, &shader, texture, view.lead, values);
        self.told = Told::default();
        self.changed = true;
    }

    // --- Copying ---

    /// A small shader of our own.
    fn helper(&mut self, name: &'static str) -> Option<Obj> {
        const SOURCE: &str = concat!("\
#include <metal_stdlib>
using namespace metal;
kernel void copy(device uchar* to [[buffer(0)]], const device uchar* from [[buffer(1)]], constant ulong2& at [[buffer(2)]],
                 uint i [[thread_position_in_grid]]) { to[at.x + i] = from[at.y + i]; }
kernel void add(device ulong& to [[buffer(0)]], const device ulong& from [[buffer(1)]]) { to += from; }
kernel void limit(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]], const device uint& count [[buffer(2)]],
                  constant uint& stride [[buffer(3)]], uint i [[thread_position_in_grid]]) {
    to[i] = i / stride < count ? from[i] : 0u;
}
// Writes captured vertices to a buffer of the program, as separate points, lines or triangles.
struct Stream {
    uint from_stride, to_stride, vertices, primitives, corners, is_strip, room;
};
kernel void stream(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]], const device uint* words [[buffer(2)]],
                   const device uint& used [[buffer(3)]], constant Stream& s [[buffer(4)]], uint i [[thread_position_in_grid]]) {
    uint vertex_ = i / s.to_stride, word = words[i % s.to_stride], n = vertex_ / s.corners, corner = vertex_ % s.corners;
    // Whole primitives only.
    if (word == ~0u || used / 4u + (n + 1u) * s.corners * s.to_stride > s.room) return;
    uint instance = n / s.primitives, primitive = n % s.primitives;
    // Every second triangle of a strip has two corners the other way round.
    if (s.is_strip && s.corners == 3u && (primitive & 1u) && corner) corner = 3u - corner;
    uint source = instance * s.vertices + (s.is_strip ? primitive + corner : primitive * s.corners + corner);
    to[used / 4u + i] = from[source * s.from_stride + word];
}
// Turns descriptions of instances into those of Metal: `FromInstance` is D3D12_RAYTRACING_INSTANCE_DESC.
struct FromInstance { packed_float4 rows[3]; uint id_and_mask, contribution_and_flags; const device uint2* structure; };
struct ToInstance { packed_float3 columns[4]; uint options, mask, table, user; uint2 structure; };
static void instance(device ToInstance& to, device uint& contribution, const device FromInstance& from) {
    for (uint c = 0u; c < 4u; c++) to.columns[c] = packed_float3(from.rows[0][c], from.rows[1][c], from.rows[2][c]);
    to.options = from.contribution_and_flags >> 24u;
    to.table = 0u;
    to.user = from.id_and_mask & 0xffffffu;
    contribution = from.contribution_and_flags & 0xffffffu;
    to.structure = from.structure ? *from.structure : uint2(0u);
    to.mask = any(to.structure != 0u) ? from.id_and_mask >> 24u : 0u;
}
kernel void instances(device ToInstance* to [[buffer(0)]], device uint* contributions [[buffer(1)]],
                      const device FromInstance* from [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    instance(to[i], contributions[i], from[i]);
}
// Copies D3D12_DISPATCH_RAYS_DESC, and counts the groups of 8 x 4 threads.
kernel void ray_counts(device uint* to [[buffer(0)]], device packed_uint3& groups [[buffer(1)]],
                       const device uint* from [[buffer(2)]]) {
    for (uint i = 0u; i < 25u; i++) to[i] = from[i];
    groups = packed_uint3((from[22] + 7u) / 8u, (from[23] + 3u) / 4u, from[24]);
}
struct Behind { const device FromInstance* instance; };
kernel void gather_instances(device FromInstance* to [[buffer(0)]], const device Behind* from [[buffer(1)]],
                             uint i [[thread_position_in_grid]]) {
    to[i] = *from[i].instance;
}
kernel void instances_behind(device ToInstance* to [[buffer(0)]], device uint* contributions [[buffer(1)]],
                             const device Behind* from [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    instance(to[i], contributions[i], *from[i].instance);
}
// Finds where the vertices of each invocation of a geometry shader start, with the number of all at the end.
kernel void geometry_offsets(device uint* offsets [[buffer(0)]], const device uint* counts [[buffer(1)]],
                             constant uint& invocations [[buffer(2)]]) {
    uint at = 0u;
    for (uint i = 0u; i < invocations; i++) { offsets[i] = at; at += counts[i]; }
    offsets[invocations] = at;
}
// The indices of each invocation have a region of their own.
struct Pack { uint from_stride, to_stride, region, corners, room; };
kernel void stream_geometry(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]],
                            const device uint* indices [[buffer(2)]], const device uint* offsets [[buffer(3)]],
                            const device uint* words [[buffer(4)]], const device uint& used [[buffer(5)]],
                            constant Pack& s [[buffer(6)]], uint i [[thread_position_in_grid]]) {
    for (uint v = offsets[i]; v < offsets[i + 1u]; v++) {
        // Whole primitives only.
        if (used / 4u + (v / s.corners + 1u) * s.corners * s.to_stride > s.room) return;
        uint source = indices[i * s.region + (v - offsets[i])];
        for (uint k = 0u; k < s.to_stride; k++) {
            if (words[k] != ~0u) to[used / 4u + v * s.to_stride + k] = from[source * s.from_stride + words[k]];
        }
    }
}
kernel void advance_geometry(device uint& used [[buffer(0)]], const device uint& vertices [[buffer(1)]],
                             constant uint3& s [[buffer(2)]]) {
    // Bytes of a primitive, its vertices, and the size of the buffer.
    used += min(vertices / s.y, used < s.z ? (s.z - used) / s.x : 0u) * s.x;
}
kernel void advance(device uint& used [[buffer(0)]], constant uint3& s [[buffer(1)]]) {
    // Bytes of a primitive, primitives, and the size of the buffer.
    used += min(s.y, used < s.z ? (s.z - used) / s.x : 0u) * s.x;
}
", include_str!("player/isolines.metal"));
        self.helpers.entry(name).or_insert_with(|| compute_pipeline(SOURCE, name)).clone()
    }
    /// Runs one for a number of threads.
    fn run_helper(&mut self, name: &'static str, buffers: &[(Id, usize)], numbers: &[u32], threads: usize) {
        let Some(shader) = self.helper(name) else { return };
        let e = self.compute();
        msg!(e, "setComputePipelineState:", shader.0 => Id; ());
        for (i, (buffer, offset)) in buffers.iter().enumerate() {
            msg!(e, "setBuffer:offset:atIndex:", *buffer => Id, *offset => usize, i => usize; ());
        }
        if !numbers.is_empty() {
            msg!(e, "setBytes:length:atIndex:", numbers.as_ptr() => *const u32, numbers.len() * 4 => usize,
                buffers.len() => usize; ());
        }
        let size = |width| Size { width, height: 1, depth: 1 };
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", size(threads) => Size, size(32) => Size; ());
        self.told = Told::default();
        self.changed = true;
    }
    fn copy_bytes(&mut self, to: &(Arc<Body>, u64), from: &(Arc<Body>, u64), len: usize) {
        let (Some((a, a_start)), Some((b, b_start))) = (to.0.buffer(), from.0.buffer()) else { return };
        let (to_at, from_at) = (to.1 as usize, from.1 as usize);
        let len = len.min(to.0.size().saturating_sub(to_at)).min(from.0.size().saturating_sub(from_at));
        let (to_at, from_at) = (a_start + to_at, b_start + from_at);
        // Metal copies units of 4 bytes.
        let whole = if (to_at | from_at) % 4 == 0 { len & !3 } else { 0 };
        if whole > 0 {
            let blit = self.blit();
            copy_buffer(blit, (b, from_at), (a, to_at), whole);
        }
        if len > whole {
            let at = [to_at + whole, from_at + whole].map(|n| n as u64);
            let numbers = at.map(|n| [n as u32, (n >> 32) as u32]);
            self.run_helper("copy", &[(a, 0), (b, 0)], numbers.as_flattened(), len - whole);
        }
    }
    fn copy_texture(&mut self, to: &Location, corner: [u32; 3], from: &Location, region: Option<Region>) {
        match (to, from) {
            (Location::Buffer(a, ap), Location::Buffer(b, bp)) => {
                // The same as copying bytes, if the rows are the same.
                if ap.row == bp.row && region.is_none() && corner == [0; 3] {
                    let Some(f) = format(ap.format) else { return };
                    let len = ap.row as usize * ap.height.div_ceil(f.block) as usize * ap.depth as usize;
                    return self.copy_bytes(&(a.clone(), ap.offset), &(b.clone(), bp.offset), len);
                }
                let Some(f) = format(ap.format) else { return };
                let r = region.unwrap_or(Region { left: 0, top: 0, front: 0, right: bp.width, bottom: bp.height, back: bp.depth });
                let len = (r.right.saturating_sub(r.left)).div_ceil(f.block) as usize * f.bytes as usize;
                for z in 0..r.back.saturating_sub(r.front) {
                    for y in (0..r.bottom.saturating_sub(r.top)).step_by(f.block as usize) {
                        let to_at = place(ap, &f, [corner[0], corner[1] + y, corner[2] + z]) as u64;
                        let from_at = place(bp, &f, [r.left, r.top + y, r.front + z]) as u64;
                        self.copy_bytes(&(a.clone(), to_at), &(b.clone(), from_at), len);
                    }
                }
            }
            (Location::Texture(body, sub), Location::Buffer(buffer, p)) => {
                let all = Region { left: 0, top: 0, front: 0, right: p.width, bottom: p.height, back: p.depth };
                self.upload(body, *sub, corner, buffer, p, region.unwrap_or(all));
            }
            (Location::Buffer(buffer, p), Location::Texture(body, sub)) => {
                let Some((width, height, depth)) = level_size(body, *sub) else { return };
                let all = Region { left: 0, top: 0, front: 0, right: width, bottom: height, back: depth };
                self.download(body, *sub, region.unwrap_or(all), buffer, p, corner);
            }
            (Location::Texture(a, a_sub), Location::Texture(b, b_sub)) => {
                let Some((width, height, depth)) = level_size(b, *b_sub) else { return };
                let all = Region { left: 0, top: 0, front: 0, right: width, bottom: height, back: depth };
                self.copy_part(a, *a_sub, corner, b, *b_sub, region.unwrap_or(all));
            }
        }
    }
    fn upload(&mut self, body: &Arc<Body>, sub: Sub, to: [u32; 3], buffer: &Arc<Body>, p: &Footprint, from: Region) {
        let (Some(texture), Some((memory, start)), Some(f)) = (body.texture(sub.plane), buffer.buffer(), format(p.format)) else {
            return;
        };
        let Some((width, height, depth)) = level_size(body, sub) else { return };
        if to[0] >= width || to[1] >= height || to[2] >= depth || is_empty(&from) {
            return;
        }
        let size = Size {
            width: (from.right - from.left).min(width - to[0]) as usize,
            height: (from.bottom - from.top).min(height - to[1]) as usize,
            depth: (from.back - from.front).min(depth - to[2]) as usize,
        };
        let slice = p.row as usize * p.height.div_ceil(f.block) as usize;
        let offset = start + place(p, &f, [from.left, from.top, from.front]);
        let blit = self.blit();
        msg!(blit,
            "copyFromBuffer:sourceOffset:sourceBytesPerRow:sourceBytesPerImage:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:options:",
            memory => Id, offset => usize, p.row as usize => usize, slice => usize, size => Size, texture => Id,
            sub.slice as usize => usize, sub.level as usize => usize, origin(to) => Origin,
            plane_option(texture, sub.plane) => usize; ());
    }
    fn download(&mut self, body: &Arc<Body>, sub: Sub, from: Region, buffer: &Arc<Body>, p: &Footprint, to: [u32; 3]) {
        let (Some(texture), Some((memory, start)), Some(f)) = (body.texture(sub.plane), buffer.buffer(), format(p.format)) else {
            return;
        };
        let Some((width, height, depth)) = level_size(body, sub) else { return };
        let from = Region { right: from.right.min(width), bottom: from.bottom.min(height), back: from.back.min(depth), ..from };
        if is_empty(&from) {
            return;
        }
        let slice = p.row as usize * p.height.div_ceil(f.block) as usize;
        let offset = start + place(p, &f, to);
        let blit = self.blit();
        msg!(blit,
            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:destinationBytesPerRow:destinationBytesPerImage:options:",
            texture => Id, sub.slice as usize => usize, sub.level as usize => usize,
            origin([from.left, from.top, from.front]) => Origin, size(&from) => Size, memory => Id, offset => usize,
            p.row as usize => usize, slice => usize, plane_option(texture, sub.plane) => usize; ());
    }
    /// Copies a part of a texture to another one.
    fn copy_part(&mut self, to: &Arc<Body>, to_sub: Sub, corner: [u32; 3], from: &Arc<Body>, from_sub: Sub, region: Region) {
        let (Some(a), Some(b)) = (to.texture(to_sub.plane), from.texture(from_sub.plane)) else { return };
        let (Some(to_size), Some(from_size)) = (level_size(to, to_sub), level_size(from, from_sub)) else { return };
        let (Some(a_desc), Some(b_desc)) = (to.desc(), from.desc()) else { return };
        let (Some(af), Some(bf)) = (format(a_desc.format), format(b_desc.format)) else { return };
        let [x, y, z] = corner;
        let mut region = Region {
            right: region.right.min(from_size.0), bottom: region.bottom.min(from_size.1), back: region.back.min(from_size.2),
            ..region
        };
        if af.block == bf.block {
            region.right = region.right.min(region.left + to_size.0.saturating_sub(x));
            region.bottom = region.bottom.min(region.top + to_size.1.saturating_sub(y));
        }
        region.back = region.back.min(region.front + to_size.2.saturating_sub(z));
        if is_empty(&region) {
            return;
        }
        if msg!(a, "pixelFormat"; usize) == msg!(b, "pixelFormat"; usize) {
            let blit = self.blit();
            return msg!(blit,
                "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
                b => Id, from_sub.slice as usize => usize, from_sub.level as usize => usize,
                origin([region.left, region.top, region.front]) => Origin, size(&region) => Size,
                a => Id, to_sub.slice as usize => usize, to_sub.level as usize => usize, origin(corner) => Origin; ());
        }
        // Metal only copies between equal formats, but memory has none.
        if a_desc.samples != 1 || af.bytes != bf.bytes {
            return once("copying between these formats is not supported".into());
        }
        let blocks = |n: u32| n.div_ceil(bf.block);
        let (width, height, depth) = (blocks(region.right - region.left), blocks(region.bottom - region.top), region.back - region.front);
        let row = (width * bf.bytes).next_multiple_of(256);
        let Some(block) = Block::new((row * height * depth) as usize) else { return };
        let len = (row * height * depth) as usize;
        let memory = Body::hidden(block, len);
        let print = |dxgi: u32, block: u32| Footprint {
            offset: 0, format: dxgi, width: width * block, height: height * block, depth, row,
        };
        self.download(from, from_sub, region, &memory, &print(b_desc.format, bf.block), [0; 3]);
        let all = Region { left: 0, top: 0, front: 0, right: width * af.block, bottom: height * af.block, back: depth };
        self.upload(to, to_sub, corner, &memory, &print(a_desc.format, af.block), all);
    }
    fn copy_all(&mut self, to: &Arc<Body>, from: &Arc<Body>) {
        let (Some(a), Some(b)) = (to.desc(), from.desc()) else {
            return self.copy_bytes(&(to.clone(), 0), &(from.clone(), 0), to.size());
        };
        for plane in 0..a.planes().min(b.planes()) {
            for slice in 0..a.array.min(b.array) {
                for level in 0..a.mips.min(b.mips) {
                    let sub = Sub { level, slice, plane };
                    let Some((right, bottom, back)) = level_size(from, sub) else { return };
                    let all = Region { left: 0, top: 0, front: 0, right, bottom, back };
                    self.copy_part(to, sub, [0; 3], from, sub, all);
                }
            }
        }
    }
    fn resolve(&mut self, to: &(Arc<Body>, Sub), from: &(Arc<Body>, Sub), how: Resolving) {
        let (Some(a), Some(b)) = (to.0.texture(to.1.plane), from.0.texture(from.1.plane)) else { return };
        if msg!(b, "sampleCount"; usize) == 1 {
            let Some((right, bottom, back)) = level_size(&from.0, from.1) else { return };
            let mut all = Region { left: 0, top: 0, front: 0, right, bottom, back };
            if let Some(part) = how.region {
                let [left, top, right, bottom] = part.map(|n| n.max(0) as u32);
                all = Region { left, top, right: right.min(all.right), bottom: bottom.min(all.bottom), ..all };
            }
            return self.copy_part(&to.0, to.1, [how.corner[0], how.corner[1], 0], &from.0, from.1, all);
        }
        let pixel = msg!(a, "pixelFormat"; usize);
        const TARGET: usize = 4;
        let is_whole = how.region.is_none() && how.corner == [0; 2] && how.mode == Resolving::AVERAGE;
        let is_number = from.0.desc().and_then(|d| format(d.format)).is_none_or(|f| f.kind != Numbers::Float);
        if !is_whole || is_number || pixel != msg!(b, "pixelFormat"; usize) || format::is_depth(pixel as u32)
            || msg!(a, "usage"; usize) & TARGET == 0
        {
            return self.resolve_by_drawing(a, to.1, b, from.1, from.0.desc().map_or(0, |d| d.format), how);
        }
        self.end_encoder();
        self.finish_clears();
        const LOAD: usize = 1;
        const STORE_AND_RESOLVE: usize = 3;
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", b => Id; ());
        msg!(c, "setSlice:", from.1.slice as usize => usize; ());
        msg!(c, "setResolveTexture:", a => Id; ());
        msg!(c, "setResolveSlice:", to.1.slice as usize => usize; ());
        msg!(c, "setResolveLevel:", to.1.level as usize => usize; ());
        msg!(c, "setLoadAction:", LOAD => usize; ());
        msg!(c, "setStoreAction:", STORE_AND_RESOLVE => usize; ());
        let commands = self.commands();
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        self.started(e, true);
        self.end(e, true);
    }

    /// Resolves with a shader, in the ways that Metal does not have.
    fn resolve_by_drawing(&mut self, to: Id, to_sub: Sub, from: Id, from_sub: Sub, from_format: u32, how: Resolving) {
        const MULTISAMPLE_ARRAY: usize = 8;
        const TARGET: usize = 4;
        let [to_pixel, from_pixel] = [to, from].map(|t| msg!(t, "pixelFormat"; usize) as u32);
        if to_sub.plane != 0 || from_sub.plane != 0 {
            return once("resolving the stencil is not supported".into());
        }
        let kind = format(from_format).map_or(Numbers::Float, |f| f.kind);
        let is_array = msg!(from, "textureType"; usize) == MULTISAMPLE_ARRAY;
        let key = (to_pixel, format::is_depth(from_pixel), kind as u8, is_array, how.mode);
        let shader = self.resolve_pipelines.entry(key).or_insert_with(|| resolve_pipeline(to_pixel, format::is_depth(from_pixel), kind, is_array, how.mode));
        let Some((shader, depth_state)) = shader.clone() else { return };

        let size = |t: Id, level: u32| [msg!(t, "width"; usize), msg!(t, "height"; usize)].map(|n| (n >> level).max(1) as u32);
        let (source, target) = (size(from, 0), size(to, to_sub.level));
        let [left, top, right, bottom] = how.region.unwrap_or([0, 0, i32::MAX, i32::MAX]).map(|n| n.max(0) as u32);
        let [x, y] = how.corner;
        let width = right.min(source[0]).saturating_sub(left).min(target[0].saturating_sub(x));
        let height = bottom.min(source[1]).saturating_sub(top).min(target[1].saturating_sub(y));
        if width == 0 || height == 0 {
            return;
        }
        self.end_encoder();
        self.finish_clears();
        // A texture that nothing may draw to gets a copy.
        let between = if msg!(to, "usage"; usize) & TARGET != 0 { None } else {
            const PRIVATE: usize = 2;
            let d = msg!(metal::class(c"MTLTextureDescriptor"), "texture2DDescriptorWithPixelFormat:width:height:mipmapped:",
                to_pixel as usize => usize, target[0] as usize => usize, target[1] as usize => usize, false => bool; Id);
            msg!(d, "setUsage:", TARGET => usize; ());
            msg!(d, "setStorageMode:", PRIVATE => usize; ());
            let Some(made) = metal::device().and_then(|gpu| Obj::owned(msg!(gpu, "newTextureWithDescriptor:", d => Id; Id))) else { return };
            Some(made)
        };
        let (texture, level, slice) = match &between {
            Some(t) => (t.0, 0, 0),
            None => (to, to_sub.level as usize, to_sub.slice as usize),
        };
        const LOAD: usize = 1;
        const STORE: usize = 1;
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let mut attachments = Vec::new();
        if format::is_depth(to_pixel) {
            attachments.push(msg!(pass, "depthAttachment"; Id));
            if format::has_stencil(to_pixel) {
                attachments.push(msg!(pass, "stencilAttachment"; Id));
            }
        } else {
            attachments.push(msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id));
        }
        for c in attachments {
            msg!(c, "setTexture:", texture => Id; ());
            msg!(c, "setLevel:", level => usize; ());
            msg!(c, "setSlice:", slice => usize; ());
            msg!(c, "setLoadAction:", LOAD => usize; ());
            msg!(c, "setStoreAction:", STORE => usize; ());
        }
        let commands = self.commands();
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        self.started(e, true);
        msg!(e, "setRenderPipelineState:", shader.0 => Id; ());
        if let Some(state) = &depth_state {
            msg!(e, "setDepthStencilState:", state.0 => Id; ());
        }
        let z = 0.0f32;
        msg!(e, "setVertexBytes:length:atIndex:", &z => *const f32, 4 => usize, 0 => usize; ());
        let at = [left.wrapping_sub(x), top.wrapping_sub(y), from_sub.slice, 0];
        msg!(e, "setFragmentBytes:length:atIndex:", at.as_ptr() => *const u32, 16 => usize, 0 => usize; ());
        msg!(e, "setFragmentTexture:atIndex:", from => Id, 0 => usize; ());
        let scissor = metal::ScissorRect { x: x as usize, y: y as usize, width: width as usize, height: height as usize };
        msg!(e, "setScissorRect:", scissor => metal::ScissorRect; ());
        msg!(e, "drawPrimitives:vertexStart:vertexCount:", 3 => usize, 0 => usize, 3 => usize; ());
        self.end(e, true);
        self.changed = true;
        if let Some(made) = between {
            let blit = self.blit();
            let size = Size { width: width as usize, height: height as usize, depth: 1 };
            msg!(blit,
                "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
                made.0 => Id, 0 => usize, 0 => usize, origin([x, y, 0]) => Origin, size => Size,
                to => Id, to_sub.slice as usize => usize, to_sub.level as usize => usize, origin([x, y, 0]) => Origin; ());
        }
    }

    // --- Queries ---

    /// Called when queries start or end, and with each new pass.
    fn count_samples(&mut self) {
        const DISABLED: usize = 0;
        const COUNTING: usize = 2;
        let Encoder::Render(e) = &self.encoder else { return };
        if self.counting.is_empty() {
            if self.pass_counts {
                msg!(e.0, "setVisibilityResultMode:offset:", DISABLED => usize, 0 => usize; ());
            }
            return;
        }
        match &mut self.counts {
            Some((block, used)) if self.pass_counts && *used + 8 <= ROOM => {
                msg!(e.0, "setVisibilityResultMode:offset:", COUNTING => usize, *used => usize; ());
                for (heap, index) in &self.counting {
                    heap.results.lock().unwrap()[*index as usize].counts.push((block.clone(), *used));
                }
                *used += 8;
            }
            // The pass has no memory for it. The next one gets some.
            _ => self.end_encoder(),
        }
    }
    fn resolve_queries(&mut self, heap: &Ref<QueryHeap>, first: u32, count: u32, to: &(Arc<Body>, u64)) {
        let Some((buffer, start)) = to.0.buffer() else { return };
        let (at, size) = (start + to.1 as usize, heap.size());
        let len = count as usize * size;
        if to.1 as usize + len > to.0.size() || len == 0 {
            return;
        }
        let results = heap.results.lock().unwrap()[first as usize..][..count as usize].to_vec();
        if heap.kind != QueryHeap::OCCLUSION {
            let Some(block) = Block::new(len) else { return };
            if size == 8 {
                for (i, result) in results.iter().enumerate() {
                    unsafe { (block.contents as *mut u64).add(i).write(result.time) };
                }
            }
            let blit = self.blit();
            return copy_buffer(blit, (block.buffer.0, 0), (buffer, at), len);
        }
        let blit = self.blit();
        let mut i = 0;
        while i < results.len() {
            let mut number = 1;
            match results[i].counts.first() {
                Some((block, offset)) => {
                    // Queries that were made one after the other have their numbers side by side.
                    let follows = |n: usize| results.get(i + n).and_then(|r| r.counts.first())
                        .is_some_and(|(b, o)| b.buffer.0 == block.buffer.0 && *o == offset + n * 8);
                    while follows(number) {
                        number += 1;
                    }
                    copy_buffer(blit, (block.buffer.0, *offset), (buffer, at + i * 8), number * 8);
                }
                None => msg!(blit, "fillBuffer:range:value:", buffer => Id, Range { start: at + i * 8, len: 8 } => Range, 0 => u8; ()),
            }
            i += number;
        }
        // Queries over several passes have a number for each.
        for (i, result) in results.iter().enumerate() {
            for (block, offset) in result.counts.iter().skip(1) {
                self.run_helper("add", &[(buffer, at + i * 8), (block.buffer.0, *offset)], &[], 1);
            }
        }
    }

    // --- Drawing ---

    fn begin_pass(&mut self) -> Option<Id> {
        self.end_encoder();
        let targets = self.set.targets;
        // Clears of other targets cannot be a part of this pass.
        let is_mine = |c: &Clear| targets.iter().flatten().any(|t| is_same(t, &c.target));
        let (mine, others): (Vec<Clear>, _) = std::mem::take(&mut self.clears).into_iter().partition(is_mine);
        self.clears = others;
        self.finish_clears();
        self.split();

        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let (mut width, mut height, mut slices) = (u32::MAX, u32::MAX, u32::MAX);
        for (i, target) in targets.iter().enumerate() {
            let Some(target) = target else { continue };
            let clear = mine.iter().find(|c| is_same(target, &c.target));
            if i < TARGETS {
                target.attachment.color(pass, i, clear.map(|c| c.color));
            } else {
                target.attachment.depth(pass, clear.and_then(|c| c.depth), clear.and_then(|c| c.stencil));
            }
            (width, height, slices) = (width.min(target.size.0), height.min(target.size.1), slices.min(target.slices));
        }
        if width == u32::MAX {
            // Only writes to unordered access views.
            let [_, _, w, h, ..] = *self.set.viewports.first()?;
            (width, height, slices) = ((w as u32).clamp(1, 16384), (h as u32).clamp(1, 16384), 1);
            msg!(pass, "setRenderTargetWidth:", width as usize => usize; ());
            msg!(pass, "setRenderTargetHeight:", height as usize => usize; ());
            msg!(pass, "setDefaultRasterSampleCount:", 1 => usize; ());
        }
        set_layers(pass, slices);
        if COUNTS_SAMPLES.load(SeqCst) {
            const RESERVE: usize = 4096;
            if self.counts.as_ref().is_none_or(|(_, used)| used + RESERVE > ROOM) {
                // Passes without counting still write to the first place.
                self.counts = Block::new(ROOM).map(|block| (block, 8));
            }
            if let Some((block, _)) = &self.counts {
                msg!(pass, "setVisibilityResultBuffer:", block.buffer.0 => Id; ());
                self.pass_counts = true;
            }
        }
        let commands = self.commands();
        let e = Obj::retain(msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id))?;
        crate::hud::count_pass(targets[..TARGETS].iter().any(Option::is_some).then_some((width, height)));
        let id = e.0;
        self.started(id, true);
        self.encoder = Encoder::Render(e);
        self.told = Told::default();
        self.pass = targets;
        self.pass_size = (width, height);
        self.pass_bodies.clone_from(&self.set.bodies);
        let frame = SHOWN.load(SeqCst);
        self.pass_bodies.iter().for_each(|b| b.note_drawing(frame));
        self.count_samples();
        Some(id)
    }

    /// Whether the vertex shader has to run as a compute shader.
    fn captures(&self) -> bool {
        let work = self.set.pipeline.as_ref().map(|p| &p.work);
        matches!(work, Some(Work::Graphics(g))
            if g.tessellation.is_some() || g.streams.is_some() || g.expansion.is_some())
    }
    fn has_mesh(&self) -> bool {
        matches!(self.set.pipeline.as_ref().map(|p| &p.work), Some(Work::Graphics(g)) if g.is_mesh)
    }
    /// Returns the encoder, and the sizes of the groups of the amplification and the mesh shader.
    fn prepare_mesh(&mut self) -> Option<(Id, [Size; 2])> {
        let pipeline = self.set.pipeline.clone()?;
        let Work::Graphics(graphics) = &pipeline.work else { return None };
        if !graphics.is_mesh {
            return None;
        }
        let (e, _) = self.prepare()?;
        let size = |[x, y, z]: [u32; 3]| Size { width: x as usize, height: y as usize, depth: z as usize };
        let first = graphics.amplification.as_ref().map_or(Some([1; 3]), |a| Some(a.compiled()?.threads))?;
        Some((e, [size(first), size(graphics.vertex.compiled()?.threads)]))
    }
    /// Gets everything ready. Returns the encoder and the MTLPrimitiveType.
    fn prepare(&mut self) -> Option<(Id, usize)> {
        let pipeline = self.set.pipeline.clone()?;
        let Work::Graphics(graphics) = &pipeline.work else { return None };
        let primitive = match self.set.topology {
            _ if graphics.is_mesh => 0, // the shader says what it makes
            n @ 1..=5 => n as usize - 1,
            33..=64 if graphics.tessellation.is_some() => 0, // drawing patches does not need it
            other => {
                once(format!("primitives of the kind {other} are not supported"));
                return None;
            }
        };
        if self.set.viewports.is_empty() || graphics.sample_mask == 0 {
            return None;
        }
        let e = match &self.encoder {
            Encoder::Render(e) if self.pass == self.set.targets => e.0,
            _ => self.begin_pass()?,
        };
        crate::hud::count_draw();
        if !self.changed {
            return Some((e, primitive));
        }
        self.set_pipeline(e, &pipeline, graphics)?;
        let others = [&graphics.pixel, &graphics.amplification];
        if self.order.is_none() && (graphics.vertex.chooses() || others.into_iter().flatten().any(Part::chooses)) {
            self.keep_order()?;
            return self.prepare();
        }
        let set = &self.set;
        let depth = if set.targets[TARGETS].is_some() { &graphics.depth } else { &self.no_depth };
        self.told.raster(e, &graphics.raster);
        self.told.depth(e, depth.0, set.stencil_reference);
        self.told.depth_bounds(e, if graphics.has_bounds { set.depth_bounds } else { ALL_DEPTHS });
        self.told.blend_factor(e, set.blend_factor);
        self.told.viewports(e, &set.viewports, Some(&set.scissors), self.pass_size);
        self.bind(e, if graphics.is_mesh { MESH } else { VERTEX }, GRAPHICS, &pipeline, &graphics.vertex);
        if let Some(amplification) = &graphics.amplification {
            self.bind(e, OBJECT, GRAPHICS, &pipeline, amplification);
        }
        if let Some(pixel) = &graphics.pixel {
            self.bind(e, PIXEL, GRAPHICS, &pipeline, pixel);
        }
        // A domain shader does not read the vertices of the program.
        for a in graphics.attributes.iter().filter(|_| graphics.tessellation.is_none()) {
            let (buffer, offset) = self.set.vertices[a.slot as usize].as_ref()
                .and_then(|(place, _)| place.body.buffer().map(|(b, start)| (b, start + place.offset)))
                .unwrap_or((self.zeros.buffer.0, 0));
            self.told.buffer(e, VERTEX, vertex_index(a.slot), buffer, offset);
        }
        self.changed = false;
        Some((e, primitive))
    }
    fn pipeline_key(&self, graphics: &Graphics) -> PipelineKey {
        let set = &self.set;
        let pixel = |t: &Option<Target>| t.map_or(0, |t| t.attachment.pixel);
        let mut key = PipelineKey {
            shaders: [0; 3],
            layout: 0,
            blend: 0,
            strides: [0; VERTEX_BUFFERS],
            colors: std::array::from_fn(|i| pixel(&set.targets[i])),
            depth: pixel(&set.targets[TARGETS]),
            samples: set.targets.iter().flatten().next().map_or(1, |t| t.samples),
            hidden: graphics.hidden,
            topology: graphics.topology,
            generated: 0,
        };
        for a in graphics.attributes.iter() {
            key.strides[a.slot as usize] = set.vertices[a.slot as usize].as_ref().map_or(0, |(_, stride)| *stride);
        }
        key
    }
    fn set_pipeline(&mut self, e: Id, pipeline: &Ref<Pipeline>, graphics: &Graphics) -> Option<()> {
        let key = self.pipeline_key(graphics);
        let new = (pipeline.id(), key);
        if self.current_pipeline.as_ref() == Some(&new) {
            return Some(());
        }
        // Like in Direct3D 11, objects of a scene may be missing from a few frames until their
        // pipeline is ready. Everything else has to wait for it.
        let depth_body = if self.set.targets[TARGETS].is_some() { self.set.bodies.last() } else { None };
        let can_wait = depth_body.is_some_and(|b| b.is_always_drawn());
        let later = graphics.made(new.1.clone());
        let patience = if can_wait { Some(&mut self.patience) } else { None };
        let name = if can_wait { "waiting for an object" } else { "waiting for an effect" };
        let made = crate::timed(name, || later.get(patience))??;
        crate::watch::note(|| {
            let name = |part: &Part| part.compiled().map_or(0, |c| c.function.0 as usize);
            format!("draw {:x}+{:x}", name(&graphics.vertex), graphics.pixel.as_ref().map_or(0, name))
        });
        msg!(e, "setRenderPipelineState:", made.0 => Id; ());
        self.current_pipeline = Some(new);
        Some(())
    }
    /// Sets a pipeline whose vertex function reads captured outputs from memory.
    fn set_generated_pipeline(
        &mut self, e: Id, graphics: &Graphics, class: usize, source: String,
    ) -> Option<()> {
        let mut key = self.pipeline_key(graphics);
        key.topology = class;
        key.generated = 1;
        let later = graphics.made_generated(key, source);
        let made = crate::timed("waiting for a generated shader", || later.get(None))??;
        msg!(e, "setRenderPipelineState:", made.0 => Id; ());
        Some(())
    }
    /// The Metal buffer, the offset and MTLIndexType.
    fn indices(&self) -> Option<(Id, usize, usize)> {
        let (place, kind) = self.set.indices.as_ref()?;
        let (buffer, start) = place.body.buffer()?;
        Some((buffer, start + place.offset, *kind))
    }
    fn prepare_compute(&mut self) -> Option<(Id, Size)> {
        let pipeline = self.set.pipeline.clone()?;
        let Work::Compute(part) = &pipeline.work else { return None };
        let compiled = crate::timed("waiting for a compute shader", || part.compiled())?;
        if self.order.is_none() && part.chooses() {
            self.keep_order()?;
        }
        self.split();
        crate::watch::note(|| format!("compute {:x}", compiled.function.0 as usize));
        let e = self.compute();
        msg!(e, "setComputePipelineState:", compiled.pipeline.as_ref()?.0 => Id; ());
        self.bind(e, crate::context::COMPUTE, COMPUTE, &pipeline, part);
        let [x, y, z] = compiled.threads;
        Some((e, Size { width: x as usize, height: y as usize, depth: z as usize }))
    }

    /// Hands a shader everything that it uses. `which` tells whose root signature counts, since
    /// some stages for drawing run as compute shaders.
    fn bind(&mut self, e: Id, stage: usize, which: usize, pipeline: &Pipeline, part: &Part) {
        let Some(compiled) = part.compiled() else { return };
        let sources = part.sources(compiled, &pipeline.root);
        if is_enabled()
            && self.set.roots[which].signature.as_ref().is_some_and(|root| root.layout == pipeline.root.layout)
        {
            let device = self.device.get();
            let arguments = &self.set.roots[which].arguments;
            for source in sources.iter().flatten() {
                match source {
                    Source::Table(parameter, _) => {
                        if !matches!(arguments.get(*parameter as usize), Some(Bound::Table(first)) if *first != 0) {
                            let text = "A descriptor table that the shader uses is not set.";
                            report(&device, 6, 1, 0x3df, text);
                        }
                    }
                    Source::Address(parameter) => {
                        if matches!(arguments.get(*parameter as usize), Some(Bound::Address(Some(_)))) {
                            continue;
                        }
                        let layout = &pipeline.root.layout;
                        let id = if layout.is_address(*parameter, Register::Constants) {
                            0x3e0
                        } else if layout.is_address(*parameter, Register::Resource) {
                            0x3e1
                        } else if layout.is_address(*parameter, Register::Access) {
                            0x3e2
                        } else {
                            continue;
                        };
                        report(&device, 6, 1, id, "A root view that the shader uses is not set.");
                    }
                    _ => {}
                }
            }
        }
        for b in &compiled.bindings {
            if let Kind::Memory(memory) = b.kind {
                self.bind_handed(e, stage, b.index as usize, memory);
            }
        }
        let arguments = &self.set.roots[which].arguments;
        let zeros = self.zeros.buffer.0;
        // In units of 4 bytes, as the shader wants them.
        let mut sizes: Vec<u32> = Vec::new();
        for (b, source) in compiled.bindings.iter().zip(sources) {
            let index = b.index as usize;
            let argument = |i: u32| arguments.get(i as usize).unwrap_or(&Bound::None);
            let descriptor: Option<&Descriptor> = match source {
                Some(Source::Table(parameter, n)) => match argument(*parameter) {
                    // The program keeps the heap until the commands are done.
                    Bound::Table(first) if *first != 0 => {
                        unsafe { &*((*first + *n as usize * STEP) as *const Slot) }.view.as_deref().filter(|d| d.is_alive())
                    }
                    _ => None,
                },
                _ => None,
            };
            // The buffer, the offset and the size.
            let bytes = || match source {
                Some(Source::Address(parameter)) => match argument(*parameter) {
                    Bound::Address(Some(place)) => {
                        let (buffer, start) = place.body.buffer()?;
                        Some((buffer, start + place.offset, place.body.size() - place.offset))
                    }
                    _ => None,
                },
                _ => descriptor?.buffer.map(|(buffer, start, len)| (buffer as Id, start, len)),
            };
            match b.kind {
                Kind::Constants => {
                    if let Some(Source::Numbers(parameter)) = source {
                        if let Bound::Numbers(numbers) = argument(*parameter) {
                            // Shaders read whole registers.
                            let mut numbers = numbers.clone();
                            numbers.resize(numbers.len().next_multiple_of(4), 0);
                            self.told.numbers(e, stage, index, &numbers);
                            continue;
                        }
                    }
                    let (buffer, offset, len) = bytes().unwrap_or((zeros, 0, 0));
                    if stage == crate::context::COMPUTE {
                        crate::watch::uses(index, buffer, offset, len);
                    }
                    self.told.buffer(e, stage, index, buffer, offset);
                }
                Kind::Scene => {
                    let (buffer, offset, _) = bytes().unwrap_or((zeros, 0, 0));
                    self.told.buffer(e, stage, index, buffer, offset);
                }
                Kind::Texture | Kind::UavTexture => {
                    sizes.push(descriptor.map_or(0, |d| d.lead));
                    self.told.texture(e, stage, index, descriptor.map_or(0, |d| d.texture_for(b.is_array)) as Id);
                }
                Kind::Sampler => {
                    let sampler = match source {
                        Some(Source::Sampler(sampler)) => sampler,
                        _ => descriptor.and_then(|d| d.sampler.as_ref()).unwrap_or(&self.default_sampler),
                    };
                    self.told.sampler(e, stage, index, sampler.0);
                }
                Kind::Buffer | Kind::UavBuffer => {
                    let (buffer, offset, len) = bytes().unwrap_or((zeros, 0, 0));
                    sizes.push((len / 4).min(u32::MAX as usize) as u32);
                    if stage == crate::context::COMPUTE {
                        crate::watch::uses(index, buffer, offset, len);
                    }
                    self.told.buffer(e, stage, index, buffer, offset);
                }
                Kind::Counter => {
                    // Whatever is counted without a counter goes nowhere.
                    match descriptor.and_then(Descriptor::counter).and_then(|(body, at)| body.buffer().map(|(b, s)| (b, s + at))) {
                        Some((buffer, offset)) => self.told.buffer(e, stage, index, buffer, offset),
                        None => self.told.numbers(e, stage, index, &[0]),
                    }
                }
                Kind::Sizes => self.told.numbers(e, stage, index, &sizes),
                Kind::Memory(_) => {}
                Kind::Table(_) => {
                    let first = match source {
                        Some(Source::Table(parameter, n)) => match argument(*parameter) {
                            Bound::Table(first) => first + *n as usize * STEP,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    let place = self.set.heaps.iter().find_map(|h| Some((h.entries()?, h.offset(first)?)));
                    let (buffer, offset) = place.unwrap_or((zeros, 0));
                    self.told.buffer(e, stage, index, buffer, offset);
                }
                Kind::Heap(class) => {
                    let heap = self.set.heaps.iter().find(|h| h.is_for_samplers() == (class == Class::Sampler));
                    self.told.buffer(e, stage, index, heap.and_then(|h| h.entries()).unwrap_or(zeros), 0);
                }
            }
            let writes = matches!(b.kind, Kind::UavTexture | Kind::UavBuffer | Kind::Table(Class::Access) | Kind::Heap(_));
            if stage != crate::context::COMPUTE && writes {
                self.pass_writes = true;
            }
        }
    }

    // --- Indirect commands ---

    fn indirect(&mut self, signature: &Signature, most: u32, arguments: &(Arc<Body>, u64), count: Option<&(Arc<Body>, u64)>) {
        let draws = !matches!(signature.kind, Indirect::Dispatch | Indirect::DispatchRays);
        if draws && self.has_mesh() != (signature.kind == Indirect::DispatchMesh) {
            return;
        }
        if (draws && self.captures()) || signature.steps.iter().any(|s| !s.kind.is_command()) {
            self.indirect_changes(signature, most, arguments, count);
            return;
        }
        let Some((mut buffer, start)) = arguments.0.buffer() else { return };
        let mut at = start + arguments.1 as usize;
        let stride = signature.stride as usize;
        let mut _limited = None;
        if let Some((counter, counter_start)) = count.and_then(|(body, offset)| Some((body.buffer()?, *offset as usize))) {
            // Commands after the wanted ones become empty.
            let words = most as usize * stride / 4;
            let Some(block) = Block::new(words * 4) else { return };
            let buffers = [(block.buffer.0, 0), (buffer, at), (counter.0, counter.1 + counter_start)];
            self.run_helper("limit", &buffers, &[stride as u32 / 4], words);
            (buffer, at) = (block.buffer.0, 0);
            _limited = Some(block);
        }
        for i in 0..most as usize {
            let at = at + i * stride + signature.command_offset as usize;
            match signature.kind {
                Indirect::Draw => {
                    let Some((e, primitive)) = self.prepare() else { return };
                    msg!(e, "drawPrimitives:indirectBuffer:indirectBufferOffset:", primitive => usize, buffer => Id, at => usize; ());
                }
                Indirect::DrawIndexed => {
                    let Some((e, primitive)) = self.prepare() else { return };
                    let Some((indices, offset, kind)) = self.indices() else { return };
                    msg!(e, "drawIndexedPrimitives:indexType:indexBuffer:indexBufferOffset:indirectBuffer:indirectBufferOffset:",
                        primitive => usize, kind => usize, indices => Id, offset => usize, buffer => Id, at => usize; ());
                }
                Indirect::DispatchMesh => {
                    let Some((e, [object, mesh])) = self.prepare_mesh() else { return };
                    msg!(e, "drawMeshThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerObjectThreadgroup:threadsPerMeshThreadgroup:",
                        buffer => Id, at => usize, object => Size, mesh => Size; ());
                }
                Indirect::DispatchRays => {
                    let Some(object) = self.set.rays.clone() else { return };
                    self.dispatch_rays(&object, Rays::There(buffer, at));
                }
                Indirect::Dispatch => {
                    let Some((e, threads)) = self.prepare_compute() else { return };
                    crate::watch::uses(99, buffer, at, 12);
                    msg!(e, "dispatchThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerThreadgroup:",
                        buffer => Id, at => usize, threads => Size; ());
                }
                _ => {}
            }
        }
    }
    /// Finishes what the graphics card was given so that its memory can be read here.
    fn wait_for_indirect(&mut self) {
        self.end_encoder();
        self.finish_clears();
        self.commit();
        if let Some(last) = &self.last {
            msg!(last.0, "waitUntilCompleted"; ());
        }
    }
    /// Runs an indirect command whose signature also changes arguments. Metal can change only the
    /// draw or dispatch arguments on the card, so the other values are read and set here.
    fn indirect_changes(
        &mut self, signature: &Signature, most: u32, arguments: &(Arc<Body>, u64), count: Option<&(Arc<Body>, u64)>,
    ) {
        let which = if matches!(signature.kind, Indirect::Dispatch | Indirect::DispatchRays) { COMPUTE } else { GRAPHICS };
        if let Some(root) = &signature.root {
            if self.set.roots[which].signature.as_ref() != Some(root) {
                return once("indirect arguments need the root signature that they change".into());
            }
        }
        let Some(arguments_at) = usize::try_from(arguments.1).ok() else { return };
        let Some((buffer, start)) = arguments.0.buffer() else { return };
        let body = &arguments.0;
        let stride = signature.stride as usize;
        let mut total = most as usize;
        // Waiting once is enough: while a buffer has the state for arguments, nothing can write to it, so the commands
        // cannot change those that follow.
        let mut synced = false;
        if let Some(counter) = count {
            self.wait_for_indirect();
            synced = true;
            let Some(at) = usize::try_from(counter.1).ok() else { return };
            let Some(value) = indirect_u32(&counter.0, at) else {
                return once("the number of indirect commands could not be read".into());
            };
            total = total.min(value as usize);
        }
        let mut failed = false;
        'commands: for i in 0..total {
            let Some(record) = i.checked_mul(stride).and_then(|n| arguments_at.checked_add(n)) else { break };
            if record.checked_add(stride).is_none_or(|end| end > body.size()) {
                break;
            }
            for step in &signature.steps {
                let Some(at) = record.checked_add(step.offset as usize) else { failed = true; break 'commands };
                match step.kind {
                    Indirect::VertexBuffer(slot) => {
                        if !synced {
                            self.wait_for_indirect();
                            synced = true;
                        }
                        let address = indirect_u64(body, at);
                        let stride = indirect_u32(body, at.saturating_add(12));
                        let (Some(address), Some(stride)) = (address, stride) else { failed = true; break 'commands };
                        if let Some(place) = find(address) {
                            if let Some(entry) = self.set.vertices.get_mut(slot as usize) {
                                *entry = Some((place, stride));
                            }
                        }
                        self.changed = true;
                    }
                    Indirect::IndexBuffer => {
                        if !synced {
                            self.wait_for_indirect();
                            synced = true;
                        }
                        let address = indirect_u64(body, at);
                        let format = indirect_u32(body, at.saturating_add(12));
                        let (Some(address), Some(format)) = (address, format) else { failed = true; break 'commands };
                        self.set.indices = find(address).map(|place| (place, (format == format::R32_UINT) as usize));
                        self.changed = true;
                    }
                    Indirect::Constant(parameter, destination, number) => {
                        if !synced {
                            self.wait_for_indirect();
                            synced = true;
                        }
                        let Some(words) = indirect_words(body, at, number as usize) else {
                            failed = true;
                            break 'commands;
                        };
                        self.apply_argument(which, parameter, &Argument::Numbers(destination, words));
                    }
                    Indirect::ConstantBufferView(parameter)
                    | Indirect::ShaderResourceView(parameter)
                    | Indirect::UnorderedAccessView(parameter) => {
                        if !synced {
                            self.wait_for_indirect();
                            synced = true;
                        }
                        let Some(address) = indirect_u64(body, at) else { failed = true; break 'commands };
                        self.apply_argument(which, parameter, &Argument::Address(address));
                    }
                    Indirect::Incrementing(parameter, destination) => {
                        self.apply_argument(which, parameter, &Argument::Numbers(destination, vec![i as u32]));
                    }
                    Indirect::Draw
                    | Indirect::DrawIndexed
                    | Indirect::Dispatch
                    | Indirect::DispatchMesh
                    | Indirect::DispatchRays => {
                        if self.captures() && matches!(step.kind, Indirect::Draw | Indirect::DrawIndexed) {
                            if !synced {
                                self.wait_for_indirect();
                                synced = true;
                            }
                            let Some(cpu_at) = record.checked_add(step.offset as usize) else {
                                failed = true;
                                break 'commands;
                            };
                            let number = if matches!(step.kind, Indirect::Draw) { 4 } else { 5 };
                            let Some(words) = indirect_words(body, cpu_at, number) else {
                                failed = true;
                                break 'commands;
                            };
                            if step.kind == Indirect::Draw {
                                self.command(&Command::Draw {
                                    count: words[0], instances: words[1], first: words[2], first_instance: words[3],
                                });
                            } else {
                                self.command(&Command::DrawIndexed {
                                    count: words[0], instances: words[1], first: words[2],
                                    base: words[3] as i32, first_instance: words[4],
                                });
                            }
                            continue;
                        }
                        let Some(at) = start.checked_add(record).and_then(|n| n.checked_add(step.offset as usize)) else {
                            failed = true;
                            break 'commands;
                        };
                        match step.kind {
                            Indirect::Draw => {
                                let Some((e, primitive)) = self.prepare() else { break 'commands };
                                msg!(e, "drawPrimitives:indirectBuffer:indirectBufferOffset:",
                                    primitive => usize, buffer => Id, at => usize; ());
                            }
                            Indirect::DrawIndexed => {
                                let Some((e, primitive)) = self.prepare() else { break 'commands };
                                let Some((indices, offset, kind)) = self.indices() else { break 'commands };
                                msg!(e, "drawIndexedPrimitives:indexType:indexBuffer:indexBufferOffset:indirectBuffer:indirectBufferOffset:",
                                    primitive => usize, kind => usize, indices => Id, offset => usize, buffer => Id, at => usize; ());
                            }
                            Indirect::DispatchMesh => {
                                let Some((e, [object, mesh])) = self.prepare_mesh() else { break 'commands };
                                msg!(e, "drawMeshThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerObjectThreadgroup:threadsPerMeshThreadgroup:",
                                    buffer => Id, at => usize, object => Size, mesh => Size; ());
                            }
                            Indirect::DispatchRays => {
                                let Some(object) = self.set.rays.clone() else { break 'commands };
                                self.dispatch_rays(&object, Rays::There(buffer, at));
                            }
                            Indirect::Dispatch => {
                                let Some((e, threads)) = self.prepare_compute() else { break 'commands };
                                msg!(e, "dispatchThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerThreadgroup:",
                                    buffer => Id, at => usize, threads => Size; ());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.reset_indirect(signature, which);
        if failed {
            once("an indirect command did not fit in its buffer".into());
        }
    }
    /// Takes back the bindings that an indirect command signature sets, as Direct3D 12 requires.
    fn reset_indirect(&mut self, signature: &Signature, which: usize) {
        for step in &signature.steps {
            match step.kind {
                Indirect::VertexBuffer(slot) => {
                    if let Some(entry) = self.set.vertices.get_mut(slot as usize) {
                        *entry = None;
                    }
                }
                Indirect::IndexBuffer => self.set.indices = None,
                Indirect::Constant(parameter, destination, number) => {
                    self.apply_argument(which, parameter, &Argument::Numbers(destination, vec![0; number as usize]));
                }
                Indirect::Incrementing(parameter, destination) => {
                    self.apply_argument(which, parameter, &Argument::Numbers(destination, vec![0]));
                }
                Indirect::ConstantBufferView(parameter)
                | Indirect::ShaderResourceView(parameter)
                | Indirect::UnorderedAccessView(parameter) => {
                    if let Some(entry) = self.set.roots[which].arguments.get_mut(parameter as usize) {
                        *entry = Bound::Address(None);
                    }
                }
                _ => {}
            }
            self.changed = true;
        }
    }

    // --- Showing a frame ---

    pub fn show(&mut self, body: &Body, drawable: &crate::screen::Frame, color_space: u32) {
        self.end_encoder();
        self.finish_clears();
        let (Some(texture), Some(desc)) = (body.texture(0), body.desc()) else { return };
        let commands = self.commands();
        self.show.encode(commands, texture, desc.format, color_space, drawable);
    }
    /// Copies a frame to memory, for looking into problems. Returns the memory and the length of its rows.
    pub fn save(&mut self, body: &Arc<Body>) -> Option<(Arc<Block>, usize)> {
        let desc = body.desc()?;
        let row = (desc.width * 4).next_multiple_of(256);
        let len = (row * desc.height) as usize;
        let block = Block::new(len)?;
        let sub = Sub { level: 0, slice: 0, plane: 0 };
        let all = Region { left: 0, top: 0, front: 0, right: desc.width, bottom: desc.height, back: 1 };
        let print = Footprint { offset: 0, format: desc.format, width: desc.width, height: desc.height, depth: 1, row };
        self.download(body, sub, all, &Body::hidden(block.clone(), len), &print, [0; 3]);
        self.commit();
        msg!(self.last.as_ref()?.0, "waitUntilCompleted"; ());
        Some((block, row as usize))
    }
}

/// Whether both draw to the same place. Only one of them may say that it does not write.
fn is_same(a: &Target, b: &Target) -> bool {
    a.attachment == b.attachment && a.slices == b.slices
}
/// Reads one number of a buffer that an indirect command changes. The caller has already waited
/// for the card, so the memory is current.
fn indirect_u32(body: &Body, at: usize) -> Option<u32> {
    let mut bytes = [0; 4];
    indirect_bytes(body, at, &mut bytes)?;
    Some(u32::from_le_bytes(bytes))
}
fn indirect_u64(body: &Body, at: usize) -> Option<u64> {
    let mut bytes = [0; 8];
    indirect_bytes(body, at, &mut bytes)?;
    Some(u64::from_le_bytes(bytes))
}
fn indirect_words(body: &Body, at: usize, count: usize) -> Option<Vec<u32>> {
    (0..count).map(|i| indirect_u32(body, at.checked_add(i * 4)?)).collect()
}
fn indirect_bytes(body: &Body, at: usize, bytes: &mut [u8]) -> Option<()> {
    if at.checked_add(bytes.len())? > body.size() {
        return None;
    }
    let contents = body.contents();
    if contents.is_null() {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(contents.add(at), bytes.as_mut_ptr(), bytes.len()) };
    Some(())
}
/// A pipeline that paints one value into a target. The shader's triangle covers the viewport,
/// and a scissor rectangle keeps only the part that the clear names.
fn fill_pipeline(
    pixel: u32, samples: u32, kind: Numbers, write_depth: bool, write_stencil: bool,
) -> Option<(Obj, Option<Obj>)> {
    const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
vertex float4 corner(uint i [[vertex_id]], constant float& z [[buffer(0)]]) {
    return float4(i == 1u ? 3.0 : -1.0, i == 2u ? 3.0 : -1.0, z, 1.0);
}
fragment float4 fill_float(constant float4& value [[buffer(0)]]) { return value; }
fragment uint4 fill_uint(constant uint4& value [[buffer(0)]]) { return value; }
fragment int4 fill_sint(constant int4& value [[buffer(0)]]) { return value; }
fragment float4 fill_depth() { return float4(0.0); }
";
    let device = metal::device()?;
    let name = if write_depth || write_stencil {
        "fill_depth"
    } else {
        match kind {
            Numbers::Float => "fill_float",
            Numbers::Uint => "fill_uint",
            Numbers::Sint => "fill_sint",
        }
    };
    let vertex = metal::compile(SOURCE, "corner").map_err(once).ok()?;
    let fragment = metal::compile(SOURCE, name).map_err(once).ok()?;
    let d = metal::new(c"MTLRenderPipelineDescriptor");
    msg!(d.0, "setVertexFunction:", vertex.0 => Id; ());
    msg!(d.0, "setFragmentFunction:", fragment.0 => Id; ());
    let mut depth_state = None;
    if write_depth || write_stencil {
        msg!(d.0, "setDepthAttachmentPixelFormat:", pixel as usize => usize; ());
        if format::has_stencil(pixel) {
            msg!(d.0, "setStencilAttachmentPixelFormat:", pixel as usize => usize; ());
        }
        let ds = metal::new(c"MTLDepthStencilDescriptor");
        const ALWAYS: usize = 7;
        msg!(ds.0, "setDepthCompareFunction:", ALWAYS => usize; ());
        msg!(ds.0, "setDepthWriteEnabled:", write_depth => bool; ());
        if write_stencil || format::has_stencil(pixel) {
            let s = metal::new(c"MTLStencilDescriptor");
            const KEEP: usize = 0;
            const REPLACE: usize = 2;
            msg!(s.0, "setStencilCompareFunction:", ALWAYS => usize; ());
            msg!(s.0, "setStencilFailureOperation:", KEEP => usize; ());
            msg!(s.0, "setDepthFailureOperation:", KEEP => usize; ());
            msg!(s.0, "setDepthStencilPassOperation:", if write_stencil { REPLACE } else { KEEP } => usize; ());
            msg!(s.0, "setReadMask:", 0xff => u32; ());
            msg!(s.0, "setWriteMask:", if write_stencil { 0xff } else { 0 } => u32; ());
            msg!(ds.0, "setFrontFaceStencil:", s.0 => Id; ());
            msg!(ds.0, "setBackFaceStencil:", s.0 => Id; ());
        }
        depth_state = Obj::owned(msg!(device, "newDepthStencilStateWithDescriptor:", ds.0 => Id; Id));
        if depth_state.is_none() {
            once("Metal cannot make a depth state for a clear".into());
            return None;
        }
    } else {
        let colors = msg!(d.0, "colorAttachments"; Id);
        let c = msg!(colors, "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setPixelFormat:", pixel as usize => usize; ());
        msg!(c, "setWriteMask:", 0xf => usize; ());
    }
    msg!(d.0, "setRasterSampleCount:", samples as usize => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    let made = msg!(device, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id);
    if made.is_null() {
        once(format!("Metal cannot make a fill pipeline: {}", metal::error(problem)));
        return None;
    }
    Some((Obj::owned(made)?, depth_state))
}
/// A pipeline that makes one value out of the samples of each texel.
fn resolve_pipeline(to: u32, from_depth: bool, kind: Numbers, is_array: bool, mode: u32) -> Option<(Obj, Option<Obj>)> {
    let ty = match kind {
        Numbers::Uint => "uint",
        Numbers::Sint => "int",
        Numbers::Float => "float",
    };
    let class = if from_depth { "depth" } else { "texture" };
    let array = if is_array { "_array" } else { "" };
    let place = if is_array { "xy, uint(at.z)" } else { "xy" };
    let (more, end) = match mode {
        Resolving::MIN => ("value = min(value, next);", ""),
        Resolving::MAX => ("value = max(value, next);", ""),
        // Whole numbers have no average, so the first sample stands for all.
        Resolving::AVERAGE if kind == Numbers::Float => ("value += next;", "value /= float(count);"),
        _ => ("", ""),
    };
    let (result, attribute) = if format::is_depth(to) { ("float".into(), "[[depth(any)]]") } else { (format!("{ty}4"), "[[color(0)]]") };
    let part = if format::is_depth(to) { "value.x" } else { "value" };
    let source = format!("\
#include <metal_stdlib>
using namespace metal;
vertex float4 corner(uint i [[vertex_id]], constant float& z [[buffer(0)]]) {{
    return float4(i == 1u ? 3.0 : -1.0, i == 2u ? 3.0 : -1.0, z, 1.0);
}}
struct Out {{ {result} value {attribute}; }};
fragment Out resolve(float4 position [[position]], {class}2d_ms{array}<{ty}, access::read> t [[texture(0)]],
                     constant int4& at [[buffer(0)]]) {{
    uint2 xy = uint2(int2(position.xy) + at.xy);
    uint count = t.get_num_samples();
    {ty}4 value = {ty}4(t.read({place}, 0u));
    for (uint i = 1u; i < count; i++) {{ {ty}4 next = {ty}4(t.read({place}, i)); {more} }}
    {end}
    return Out {{ {part} }};
}}
");
    let vertex = metal::compile(&source, "corner").map_err(once).ok()?;
    let fragment = metal::compile(&source, "resolve").map_err(once).ok()?;
    let d = metal::new(c"MTLRenderPipelineDescriptor");
    msg!(d.0, "setVertexFunction:", vertex.0 => Id; ());
    msg!(d.0, "setFragmentFunction:", fragment.0 => Id; ());
    let mut depth_state = None;
    if format::is_depth(to) {
        msg!(d.0, "setDepthAttachmentPixelFormat:", to as usize => usize; ());
        if format::has_stencil(to) {
            msg!(d.0, "setStencilAttachmentPixelFormat:", to as usize => usize; ());
        }
        // The same as for clearing the depth only.
        depth_state = Some(fill_pipeline(to, 1, Numbers::Float, true, false)?.1?);
    } else {
        let c = msg!(msg!(d.0, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setPixelFormat:", to as usize => usize; ());
    }
    let mut problem: Id = std::ptr::null_mut();
    let made = Obj::owned(msg!(metal::device()?, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id));
    if made.is_none() {
        once(format!("a shader for resolving cannot be used: {}", metal::error(problem)));
    }
    Some((made?, depth_state))
}
fn copy_buffer(blit: Id, from: (Id, usize), to: (Id, usize), len: usize) {
    msg!(blit, "copyFromBuffer:sourceOffset:toBuffer:destinationOffset:size:",
        from.0 => Id, from.1 => usize, to.0 => Id, to.1 => usize, len => usize; ());
}
fn level_size(body: &Body, sub: Sub) -> Option<(u32, u32, u32)> {
    let desc = body.desc()?;
    let (width, height, depth) = desc.size(sub.level);
    let depth = if desc.dimension == Dimension::D3 { depth } else { 1 };
    let is_half = desc.format == format::NV12 && sub.plane == 1;
    Some(if is_half { (width.div_ceil(2), height.div_ceil(2), depth) } else { (width, height, depth) })
}
/// The byte where a texel is.
fn place(p: &Footprint, f: &format::Format, [x, y, z]: [u32; 3]) -> usize {
    let (row, rows) = (p.row as usize, p.height.div_ceil(f.block) as usize);
    p.offset as usize + (z as usize * rows + (y / f.block) as usize) * row + (x / f.block * f.bytes) as usize
}
/// MTLBlitOption: depth and stencil share a texture, but are copied one by one.
pub fn plane_option(texture: Id, plane: usize) -> usize {
    if format::has_stencil(msg!(texture, "pixelFormat"; usize) as u32) { 1 << plane } else { 0 }
}
fn is_empty(r: &Region) -> bool {
    r.left >= r.right || r.top >= r.bottom || r.front >= r.back
}
fn origin([x, y, z]: [u32; 3]) -> Origin {
    Origin { x: x as usize, y: y as usize, z: z as usize }
}
fn size(r: &Region) -> Size {
    Size { width: (r.right - r.left) as usize, height: (r.bottom - r.top) as usize, depth: (r.back - r.front) as usize }
}
