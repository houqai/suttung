//! Command lists, and the objects that belong to them.
use super::descriptors::{read, Descriptor, DescriptorHeap, SubresourceRange};
use super::memory::{Block, Body, Footprint, Resource, Sub};
use super::pipeline::{Part, Pipeline, Work};
use super::rays::*;
use super::state_object::StateObject;
use super::root::{Register, RootSignature, Source, PIXEL};
use super::tiles::CopyTiles;
use super::debug::{is_enabled, report};
use super::*;
use crate::context::{Region, VERTEX_BUFFERS};
use crate::metal;
use crate::msl::Kind;
use crate::once;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};

const ID3D12_COMMAND_LIST: Guid = guid(0x7116d91c, 0xe7e4, 0x47ce, 0xb8c6_ec8168f437e5);
const ID3D12_GRAPHICS_COMMAND_LIST: Guid = guid(0x5b160d0f, 0xac1b, 0x4185, 0x8ba8_b3ae42a5a455);
const ID3D12_GRAPHICS_COMMAND_LIST1: Guid = guid(0x553103fb, 0x1fe7, 0x4557, 0xbb38_946d7d0e7ca7);
const ID3D12_GRAPHICS_COMMAND_LIST2: Guid = guid(0x38c3e585, 0xff17, 0x412c, 0x9150_4fc6f9d72a28);
const ID3D12_GRAPHICS_COMMAND_LIST3: Guid = guid(0x6fda83a7, 0xb84c, 0x4e38, 0x9ac8_c7bd22016b3d);
const ID3D12_GRAPHICS_COMMAND_LIST4: Guid = guid(0x8754318e, 0xd3a9, 0x4541, 0x98cf_645b50dc4874);
const ID3D12_GRAPHICS_COMMAND_LIST5: Guid = guid(0x55050859, 0x4024, 0x474c, 0x87f5_6472eaee44ea);
const ID3D12_GRAPHICS_COMMAND_LIST6: Guid = guid(0xc3827890, 0xe548, 0x4cfa, 0x96cf_5689a9370f80);
const ID3D12_GRAPHICS_COMMAND_LIST7: Guid = guid(0xdd171223, 0x8b61, 0x4769, 0x90e3_160ccde4e2c1);
const ID3D12_COMMAND_ALLOCATOR: Guid = guid(0x6102dee4, 0xaf59, 0x4b09, 0xb999_b44d73f09b24);
const ID3D12_COMMAND_SIGNATURE: Guid = guid(0xc36a797c, 0xec80, 0x4f0a, 0x8985_a7b2475082d1);
const ID3D12_QUERY_HEAP: Guid = guid(0x0d9658ae, 0xed45, 0x469e, 0xa61d_970ec583cab4);

const STATE_COPY_DEST: u32 = 0x400;
const STATE_COPY_SOURCE: u32 = 0x800;
const STATE_RESOLVE_DEST: u32 = 0x1000;
const STATE_RESOLVE_SOURCE: u32 = 0x2000;
const STATE_VERTEX_AND_CONSTANT_BUFFER: u32 = 0x1;
const STATE_INDEX_BUFFER: u32 = 0x2;
const STATE_RENDER_TARGET: u32 = 0x4;
const STATE_UNORDERED_ACCESS: u32 = 0x8;
const STATE_DEPTH_WRITE: u32 = 0x10;
const STATE_DEPTH_READ: u32 = 0x20;
const STATE_NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
const STATE_PIXEL_SHADER_RESOURCE: u32 = 0x80;
const STATE_STREAM_OUT: u32 = 0x100;
const STATE_INDIRECT_ARGUMENT: u32 = 0x200;

/// What a root parameter of one root signature holds.
#[derive(Clone, Copy)]
enum BoundArgument {
    None,
    Table(usize),
    Address(u64),
}

pub const GRAPHICS: usize = 0;
pub const COMPUTE: usize = 1;

/// A side of a copy between textures and buffers.
#[derive(Clone)]
pub enum Location {
    Texture(Arc<Body>, Sub),
    Buffer(Arc<Body>, Footprint),
}
/// An argument for a parameter of a root signature.
pub enum Argument {
    /// The first descriptor of a table.
    Table(usize),
    /// Numbers from a place on.
    Numbers(u32, Vec<u32>),
    Address(u64),
}
/// What a command list has noted. `GRAPHICS` or `COMPUTE` comes first where both exist.
pub enum Command {
    ClearState,
    Draw { count: u32, instances: u32, first: u32, first_instance: u32 },
    DrawIndexed { count: u32, instances: u32, first: u32, base: i32, first_instance: u32 },
    Dispatch([u32; 3]),
    DispatchMesh([u32; 3]),
    RayPipeline(Ref<StateObject>),
    DispatchRays(Box<RaysDesc>),
    Build(Box<Build>),
    CopyStructure { to: u64, from: u64, mode: u32 },
    /// Sizes and counts that programs ask after a structure is built.
    StructureInfo { to: u64, kind: u32, structures: Vec<u64> },
    Indirect { signature: Ref<Signature>, most: u32, arguments: (Arc<Body>, u64), count: Option<(Arc<Body>, u64)> },
    CopyBytes { to: (Arc<Body>, u64), from: (Arc<Body>, u64), len: u64 },
    CopyTexture { to: Location, corner: [u32; 3], from: Location, region: Option<Region> },
    CopyAll { to: Arc<Body>, from: Arc<Body> },
    Resolve { to: (Arc<Body>, Sub), from: (Arc<Body>, Sub), how: Resolving, predicated: bool },
    DepthBounds([f32; 2]),
    Topology(u32),
    Viewports(Vec<[f32; 6]>),
    Scissors(Vec<[i32; 4]>),
    BlendFactor([f32; 4]),
    StencilReference(u32),
    Pipeline(Ref<Pipeline>),
    /// The resource is no longer a target.
    EndTarget(Arc<Body>),
    /// Everything that shaders have written must be there for the next ones.
    EndWrites,
    Bundle(Ref<List>),
    Heaps(Vec<Ref<DescriptorHeap>>),
    Root(usize, Option<Ref<RootSignature>>),
    Argument(usize, u32, Argument),
    /// Address, size and format.
    Indices(Option<(u64, u32, u32)>),
    /// The first slot, and address, size and stride of each.
    Vertices(u32, Vec<(u64, u32, u32)>),
    /// The first buffer that gets vertices. Of each: address, size, and where the number of bytes is.
    Streams(u32, Vec<[u64; 3]>),
    Targets(Vec<Option<Arc<Descriptor>>>, Option<Arc<Descriptor>>),
    Clear {
        target: Arc<Descriptor>,
        color: [f32; 4],
        depth: Option<f32>,
        stencil: Option<u8>,
        /// Empty for the whole target, otherwise the parts to change.
        rects: Vec<[i32; 4]>,
        predicated: bool,
    },
    ClearAccess { view: Arc<Descriptor>, values: [u32; 4], is_float: bool, rects: Vec<[i32; 4]> },
    BeginQuery(Ref<QueryHeap>, u32),
    EndQuery(Ref<QueryHeap>, u32),
    ResolveQueries { heap: Ref<QueryHeap>, first: u32, count: u32, to: (Arc<Body>, u64) },
    Predication(Option<(Arc<Body>, u64, u32)>),
    Write(u64, u32),
}

/// The states of a texture's subresources in one command list.
struct TextureStates {
    _body: Arc<Body>,
    count: u32,
    all: Option<u32>,
    subresources: HashMap<u32, u32>,
}
pub struct List {
    device: Back<Device>,
    kind: u32,
    /// Notes that are complete stay until the list is reset.
    commands: Mutex<Vec<Command>>,
    is_open: AtomicBool,
    invalid: AtomicBool,
    /// What has to be resolved at the end of the current render pass.
    resolves: Mutex<Vec<Command>>,
    /// The pipeline state and the root signatures, for checks of the debug layer.
    pipeline: Mutex<Option<Ref<Pipeline>>>,
    roots: Mutex<[Option<Ref<RootSignature>>; 2]>,
    /// The descriptors and addresses that the root parameters hold.
    arguments: Mutex<[Vec<BoundArgument>; 2]>,
    /// The descriptor heaps that the program last set.
    heaps: Mutex<Vec<Ref<DescriptorHeap>>>,
    /// Indirect arguments have changed root parameters that this list does not know.
    arguments_unknown: AtomicBool,
    /// Address, size and stride of each vertex buffer.
    vertices: Mutex<[(u64, u32, u32); VERTEX_BUFFERS]>,
    /// Address, size and format of the index buffer.
    indices: Mutex<Option<(u64, u32, u32)>>,
    /// The state that the last buffer transition of this command list ended in.
    states: Mutex<HashMap<usize, (Arc<Body>, u32)>>,
    /// The same for the subresources of textures.
    textures: Mutex<HashMap<usize, TextureStates>>,
    /// The color render targets that the program last bound.
    targets: Mutex<Vec<Option<Arc<Descriptor>>>>,
    /// The depth stencil target that the program last bound.
    depth_target: Mutex<Option<Arc<Descriptor>>>,
    /// D3D_PRIMITIVE_TOPOLOGY of the input assembler.
    topology: Mutex<u32>,
    /// The addresses, sizes and counter addresses of the stream output targets.
    streams: Mutex<[[u64; 3]; 4]>,
}
impl Child for List {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for List {
    fn interfaces(&self) -> &'static [Interface] {
        const G: usize = GRAPHICS;
        const C: usize = COMPUTE;
        interfaces!(List, "ID3D12GraphicsCommandList";
            [ID3D12_GRAPHICS_COMMAND_LIST, ID3D12_GRAPHICS_COMMAND_LIST1, ID3D12_GRAPHICS_COMMAND_LIST2, ID3D12_COMMAND_LIST,
             ID3D12_GRAPHICS_COMMAND_LIST3, ID3D12_GRAPHICS_COMMAND_LIST4, ID3D12_GRAPHICS_COMMAND_LIST5,
             ID3D12_GRAPHICS_COMMAND_LIST6, ID3D12_GRAPHICS_COMMAND_LIST7, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<List>) (set_private::<List>) (set_private_interface::<List>) (SetName::<List>)
                (GetDevice::<List>) GetType Close Reset ClearState DrawInstanced DrawIndexedInstanced Dispatch
                CopyBufferRegion CopyTextureRegion CopyResource CopyTiles ResolveSubresource IASetPrimitiveTopology
                RSSetViewports RSSetScissorRects OMSetBlendFactor OMSetStencilRef SetPipelineState ResourceBarrier
                ExecuteBundle SetDescriptorHeaps (SetRootSignature::<C>) (SetRootSignature::<G>)
                (SetRootDescriptorTable::<C>) (SetRootDescriptorTable::<G>)
                (SetRoot32BitConstant::<C>) (SetRoot32BitConstant::<G>)
                (SetRoot32BitConstants::<C>) (SetRoot32BitConstants::<G>)
                (SetRootConstantBuffer::<C>) (SetRootConstantBuffer::<G>)
                (SetRootShaderResource::<C>) (SetRootShaderResource::<G>)
                (SetRootUnorderedAccess::<C>) (SetRootUnorderedAccess::<G>)
                IASetIndexBuffer IASetVertexBuffers SOSetTargets OMSetRenderTargets ClearDepthStencilView
                ClearRenderTargetView ClearUnorderedAccessViewUint ClearUnorderedAccessViewFloat DiscardResource
                BeginQuery EndQuery ResolveQueryData SetPredication SetMarker SetMarker EndEvent ExecuteIndirect
                (AtomicCopyBuffer::<4>) (AtomicCopyBuffer::<8>) OMSetDepthBounds "SetSamplePositions"
                ResolveSubresourceRegion "SetViewInstanceMask" WriteBufferImmediate
                SetProtectedResourceSession
                BeginRenderPass EndRenderPass "InitializeMetaCommand" "ExecuteMetaCommand"
                BuildRaytracingAccelerationStructure EmitRaytracingAccelerationStructurePostbuildInfo
                CopyRaytracingAccelerationStructure SetPipelineState1 DispatchRays
                RSSetShadingRate RSSetShadingRateImage
                DispatchMesh
                Barrier
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x23d, "Command list");
    }
}
impl List {
    pub fn commands(&self) -> MutexGuard<'_, Vec<Command>> {
        self.commands.lock().unwrap()
    }
    pub fn is_open(&self) -> bool {
        self.is_open.load(SeqCst)
    }
    pub fn executable(&self) -> bool {
        !self.is_open() && !self.invalid.load(SeqCst)
    }
    pub fn note(&self, command: Command) {
        self.commands().push(command);
    }
    fn checking(&self) -> bool {
        is_enabled() && self.kind != 1
    }
    fn bind_root(&self, which: usize, signature: &Option<Ref<RootSignature>>) {
        let mut roots = self.roots.lock().unwrap();
        if roots[which] != *signature {
            roots[which] = signature.clone();
            let count = signature.as_ref().map_or(0, |s| s.layout.parameters());
            self.arguments.lock().unwrap()[which] = vec![BoundArgument::None; count];
            self.arguments_unknown.store(false, SeqCst);
        }
    }
    /// A bundle inherits arguments and writes its changes back into the parent list.
    fn inherit(&self, command: &Command) {
        match command {
            Command::Pipeline(p) => *self.pipeline.lock().unwrap() = Some(p.clone()),
            Command::Root(which, signature) => self.bind_root(*which, signature),
            Command::Argument(which, parameter, value) => {
                if let Some(slot) = self.arguments.lock().unwrap()[*which].get_mut(*parameter as usize) {
                    *slot = match value {
                        Argument::Table(first) => BoundArgument::Table(*first),
                        Argument::Address(address) => BoundArgument::Address(*address),
                        Argument::Numbers(..) => return,
                    };
                }
            }
            Command::Topology(topology) => *self.topology.lock().unwrap() = *topology,
            Command::Indices(view) => *self.indices.lock().unwrap() = *view,
            Command::Vertices(start, views) => {
                let mut slots = self.vertices.lock().unwrap();
                for (slot, view) in slots.iter_mut().skip(*start as usize).zip(views) { *slot = *view }
            }
            Command::Heaps(heaps) => self.heaps.lock().unwrap().clone_from(heaps),
            _ => {}
        }
    }
    /// Reports a draw or a dispatch that has no pipeline state, no root signature, or the wrong one.
    fn check_root(&self, which: usize, is_graphics: bool, what: &str) {
        const PIPELINE_STATE_NOT_SET: u32 = 0x415;
        const DRAW_ROOT_SIGNATURE_NOT_SET: u32 = 0xc8;
        const DRAW_ROOT_SIGNATURE_MISMATCH: u32 = 0xc9;
        const DISPATCH_ROOT_SIGNATURE_NOT_SET: u32 = 0x3b8;
        const DISPATCH_ROOT_SIGNATURE_MISMATCH: u32 = 0x3b9;
        const STATE_SETTING: u32 = 6;
        const ERROR: u32 = 1;
        if !self.checking() {
            return;
        }
        let device = self.device.get();
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else {
            report(&device, STATE_SETTING, ERROR, PIPELINE_STATE_NOT_SET, "The command list has no pipeline state.");
            return;
        };
        // A compute pipeline for a draw or a graphics pipeline for a dispatch is another mistake.
        if matches!(pipeline.work, Work::Graphics(_)) != is_graphics {
            return;
        }
        let root = self.roots.lock().unwrap()[which].clone();
        let Some(root) = root else {
            let id = if is_graphics { DRAW_ROOT_SIGNATURE_NOT_SET } else { DISPATCH_ROOT_SIGNATURE_NOT_SET };
            report(&device, STATE_SETTING, ERROR, id, &format!("The {what} has no root signature."));
            return;
        };
        if root.layout != pipeline.root.layout {
            let id = if is_graphics { DRAW_ROOT_SIGNATURE_MISMATCH } else { DISPATCH_ROOT_SIGNATURE_MISMATCH };
            let text = format!("The root signature of the {what} does not match the pipeline state.");
            report(&device, STATE_SETTING, ERROR, id, &text);
        }
    }
    /// Reports a draw whose topology is not of the kind that the pipeline state names.
    fn check_topology(&self) {
        if !self.checking() {
            return;
        }
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else { return };
        let Work::Graphics(graphics) = &pipeline.work else { return };
        let topology = *self.topology.lock().unwrap();
        let fits = match graphics.topology_type {
            1 => topology == 1,
            2 => matches!(topology, 2 | 3 | 10 | 11),
            3 => matches!(topology, 4 | 5 | 12 | 13),
            4 => (33..=64).contains(&topology),
            _ => true,
        };
        if !fits {
            let device = self.device.get();
            const PRIMITIVE_TOPOLOGY_MISMATCH_PIPELINE_STATE: u32 = 0x263;
            report(&device, 6, 1, PRIMITIVE_TOPOLOGY_MISMATCH_PIPELINE_STATE,
                "The primitive topology does not match the pipeline state.");
        }
    }
    /// Reports stream output targets whose resources are in a state other than STREAM_OUT.
    fn check_streams(&self) {
        if !self.checking() {
            return;
        }
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else { return };
        let Work::Graphics(graphics) = &pipeline.work else { return };
        if graphics.streams.is_none() {
            return;
        }
        let views = *self.streams.lock().unwrap();
        for view in views {
            if view[0] != 0 {
                self.check_use("stream output buffer", STATE_STREAM_OUT, self.address_state(view[0]));
            }
            if view[2] != 0 {
                self.check_use("stream output counter", STATE_STREAM_OUT, self.address_state(view[2]));
            }
        }
    }
    /// Reports a draw whose vertex or index buffers do not fit the pipeline.
    fn check_buffers(&self, indexed: bool, count: u32, instances: u32, first: u32) {
        const VERTEX_BUFFER_NOT_SET: u32 = 0xca;
        const VERTEX_BUFFER_STRIDE_TOO_SMALL: u32 = 0xd1;
        const INDEX_BUFFER_NOT_SET: u32 = 0xd3;
        const INDEX_BUFFER_FORMAT_INVALID: u32 = 0xd4;
        const INDEX_BUFFER_TOO_SMALL: u32 = 0xd5;
        const STATE_SETTING: u32 = 6;
        const ERROR: u32 = 1;
        if !self.checking() || count == 0 || instances == 0 {
            return;
        }
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else { return };
        let Work::Graphics(graphics) = &pipeline.work else { return };
        if graphics.is_mesh {
            return;
        }
        let device = self.device.get();
        // With tessellation, the input layout belongs to the vertex shader before the hull shader.
        let first_stage = match &graphics.tessellation {
            Some(tessellation) => &tessellation.capture.part.code,
            None => &graphics.vertex.code,
        };
        let used = graphics.attributes.iter().filter(|a| first_stage.inputs.iter().any(|e| a.is(e)));
        let mut ends = [0u32; VERTEX_BUFFERS];
        for attribute in used {
            let slot = attribute.slot as usize;
            if slot >= VERTEX_BUFFERS {
                continue;
            }
            ends[slot] = ends[slot].max(attribute.offset.saturating_add(attribute.format.bytes));
        }
        let buffers = self.vertices.lock().unwrap();
        let mut missing = false;
        let mut narrow = false;
        let mut used_buffers = Vec::new();
        for slot in 0..VERTEX_BUFFERS {
            if ends[slot] == 0 {
                continue;
            }
            let (address, _, stride) = buffers[slot];
            if address == 0 {
                missing = true;
            } else {
                used_buffers.push(address);
                if stride < ends[slot] {
                    narrow = true;
                }
            }
        }
        drop(buffers);
        if missing {
            let text = "A vertex buffer that the pipeline uses is not set.";
            report(&device, STATE_SETTING, ERROR, VERTEX_BUFFER_NOT_SET, text);
        }
        if narrow {
            let text = "A vertex buffer stride is too small for its input layout.";
            report(&device, STATE_SETTING, ERROR, VERTEX_BUFFER_STRIDE_TOO_SMALL, text);
        }
        for address in used_buffers {
            self.check_use("vertex buffer", STATE_VERTEX_AND_CONSTANT_BUFFER, self.address_state(address));
        }
        if !indexed {
            return;
        }
        let Some((address, size, format)) = self.indices.lock().unwrap().filter(|(address, _, _)| *address != 0) else {
            report(&device, STATE_SETTING, ERROR, INDEX_BUFFER_NOT_SET, "An indexed draw has no index buffer.");
            return;
        };
        self.check_use("index buffer", STATE_INDEX_BUFFER, self.address_state(address));
        let bytes: u64 = match format {
            57 => 2, // DXGI_FORMAT_R16_UINT
            42 => 4, // DXGI_FORMAT_R32_UINT
            _ => {
                let text = "The index buffer format is not a 16 or 32 bit unsigned integer.";
                report(&device, STATE_SETTING, ERROR, INDEX_BUFFER_FORMAT_INVALID, text);
                return;
            }
        };
        let needed = (first as u64 + count as u64) * bytes;
        if needed > size as u64 {
            report(&device, STATE_SETTING, ERROR, INDEX_BUFFER_TOO_SMALL, "The index buffer is too small for this draw.");
        }
    }
    /// Reports a root parameter that the current root signature does not take that way.
    fn check_root_parameter(&self, which: usize, valid: impl FnOnce(&RootSignature) -> bool, id: u32, text: &str) {
        if !self.checking() {
            return;
        }
        let root = self.roots.lock().unwrap()[which].clone();
        let Some(root) = root else { return };
        if !valid(&root) {
            let device = self.device.get();
            report(&device, 6, 1, id, text);
        }
    }
    /// Reports a buffer transition that does not start where the previous one ended.
    fn check_transition(&self, body: &Arc<Body>, before: u32, after: u32) {
        if !self.checking() {
            return;
        }
        let key = Arc::as_ptr(body) as usize;
        let (previous, mismatch) = {
            let mut states = self.states.lock().unwrap();
            let previous = states.get(&key).map(|(_, state)| *state);
            let mismatch = previous.is_some_and(|value| value != 0 && before != value);
            states.insert(key, (body.clone(), after));
            (previous, mismatch)
        };
        if mismatch {
            let device = self.device.get();
            let text = format!(
                "A buffer transition starts from 0x{before:x} but the previous one ended in 0x{:x}.",
                previous.unwrap_or(0)
            );
            report(&device, 8, 1, 0x20f, &text);
        }
    }
    /// Reports a texture transition that does not start where the previous one ended.
    fn check_texture_transition(&self, body: &Arc<Body>, subresource: u32, before: u32, after: u32) {
        if !self.checking() {
            return;
        }
        let Some(desc) = body.desc() else { return };
        let count = desc.mips * desc.array * desc.planes() as u32;
        if subresource != u32::MAX && subresource >= count {
            return;
        }
        let key = Arc::as_ptr(body) as usize;
        let text = {
            let mut textures = self.textures.lock().unwrap();
            let entry = textures.entry(key).or_insert_with(|| TextureStates {
                _body: body.clone(), count, all: None, subresources: HashMap::new(),
            });
            let mut mismatch = None;
            if subresource == u32::MAX {
                if entry.subresources.len() < entry.count as usize {
                    if let Some(state) = entry.all {
                        if state != 0 && state != before {
                            mismatch = Some(state);
                        }
                    }
                }
                if mismatch.is_none() {
                    mismatch = entry.subresources.values().copied().find(|state| *state != 0 && *state != before);
                }
                entry.all = Some(after);
                entry.subresources.clear();
            } else {
                let current = entry.subresources.get(&subresource).copied().or(entry.all);
                if let Some(state) = current {
                    if state != 0 && state != before {
                        mismatch = Some(state);
                    }
                }
                entry.subresources.insert(subresource, after);
            }
            mismatch.map(|state| {
                if subresource == u32::MAX {
                    format!("A transition of all texture subresources starts from 0x{before:x} but one is in 0x{state:x}.")
                } else {
                    format!("A texture subresource transition starts from 0x{before:x} but subresource {subresource} is in 0x{state:x}.")
                }
            })
        };
        if let Some(text) = text {
            let device = self.device.get();
            report(&device, 8, 1, 0x20f, &text);
        }
    }
    /// The state that this command list's last transition gave a buffer.
    fn buffer_state(&self, body: &Arc<Body>) -> Option<u32> {
        self.states.lock().unwrap().get(&(Arc::as_ptr(body) as usize)).map(|(_, state)| *state)
    }
    /// A GPU address can refer to a placed buffer inside a heap. Avoid guessing between
    /// overlapping aliases with different states when a view only gives us an address.
    fn address_state(&self, address: u64) -> Option<u32> {
        let states = self.states.lock().unwrap();
        let mut matches = states.values().filter_map(|(body, state)| {
            (address.checked_sub(body.address)? < body.size() as u64).then_some(*state)
        });
        let first = matches.next()?;
        matches.all(|state| state == first).then_some(first)
    }
    /// The state of one subresource of a texture.
    fn texture_state(&self, body: &Arc<Body>, subresource: u32) -> Option<u32> {
        let desc = body.desc()?;
        let count = desc.mips * desc.array * desc.planes() as u32;
        if subresource >= count {
            return None;
        }
        self.textures.lock().unwrap().get(&(Arc::as_ptr(body) as usize))
            .and_then(|entry| entry.subresources.get(&subresource).copied().or(entry.all))
    }
    /// Reports a command that needs a resource in a state that it does not have.
    fn check_use(&self, what: &str, required: u32, state: Option<u32>) {
        if !self.checking() {
            return;
        }
        let Some(state) = state else { return };
        if state != 0 && state & required != required {
            let device = self.device.get();
            let text = format!("The {what} needs state 0x{required:x}, but the resource is in state 0x{state:x}.");
            report(&device, 9, 1, 0x21a, &text);
        }
    }
    /// Reports a command that needs a resource in one of several states.
    fn check_use_any(&self, what: &str, allowed: u32, state: Option<u32>) {
        if !self.checking() {
            return;
        }
        let Some(state) = state else { return };
        if state != 0 && state & allowed == 0 {
            let device = self.device.get();
            let text = format!("The {what} needs a state in 0x{allowed:x}, but the resource is in state 0x{state:x}.");
            report(&device, 9, 1, 0x21a, &text);
        }
    }
    /// The same for a resource that the command uses whole.
    fn check_resource_use(&self, body: &Arc<Body>, required: u32, what: &str) {
        if body.desc().is_none() {
            self.check_use(what, required, self.buffer_state(body));
            return;
        }
        if !self.checking() {
            return;
        }
        let state = {
            let textures = self.textures.lock().unwrap();
            let Some(entry) = textures.get(&(Arc::as_ptr(body) as usize)) else { return };
            let mut state = None;
            if entry.subresources.len() < entry.count as usize {
                if let Some(all) = entry.all {
                    if all != 0 && all & required != required {
                        state = Some(all);
                    }
                }
            }
            if state.is_none() {
                state = entry.subresources.values().copied().find(|state| *state != 0 && *state & required != required);
            }
            state
        };
        if let Some(state) = state {
            let device = self.device.get();
            let text = format!("The {what} needs state 0x{required:x}, but one subresource is in state 0x{state:x}.");
            report(&device, 9, 1, 0x21a, &text);
        }
    }
    /// The same for a location of a texture copy.
    fn check_location_use(&self, location: &Location, required: u32, what: &str) {
        match location {
            Location::Buffer(body, _) => self.check_use(what, required, self.buffer_state(body)),
            Location::Texture(body, sub) => {
                let Some(desc) = body.desc() else { return };
                let (mips, array) = (desc.mips.max(1), desc.array.max(1));
                let n = sub.level + sub.slice * mips + sub.plane as u32 * mips * array;
                self.check_use(what, required, self.texture_state(body, n));
            }
        }
    }
    /// Reports a render target whose resource is in a state other than the one the operation needs.
    fn check_target_use(&self, target: &Descriptor, required: u32, what: &str) {
        if !self.checking() {
            return;
        }
        let Some(view) = target.target else { return };
        let Some(body) = target.body() else { return };
        let Some(desc) = body.desc() else { return };
        if view.attachment.is_3d {
            self.check_use(what, required, self.texture_state(&body, view.attachment.level));
            return;
        }
        let mips = desc.mips.max(1);
        let first = view.attachment.slice;
        let end = first.saturating_add(view.slices);
        for slice in first..end {
            self.check_use(what, required, self.texture_state(&body, view.attachment.level + slice * mips));
        }
    }
    /// The same for a target that may be in one of several states.
    fn check_target_use_any(&self, target: &Descriptor, allowed: u32, what: &str) {
        if !self.checking() {
            return;
        }
        let Some(view) = target.target else { return };
        let Some(body) = target.body() else { return };
        let Some(desc) = body.desc() else { return };
        if view.attachment.is_3d {
            self.check_use_any(what, allowed, self.texture_state(&body, view.attachment.level));
            return;
        }
        let mips = desc.mips.max(1);
        let first = view.attachment.slice;
        let end = first.saturating_add(view.slices);
        for slice in first..end {
            self.check_use_any(what, allowed, self.texture_state(&body, view.attachment.level + slice * mips));
        }
    }
    /// Reports a target whose format differs from the one that the pipeline state names.
    fn check_target_format(&self, target: &Descriptor, expected: Option<u32>, what: &str, id: u32) {
        if !self.checking() {
            return;
        }
        let (Some(view), Some(expected)) = (target.target, expected) else { return };
        if view.attachment.pixel != expected {
            let device = self.device.get();
            let text = format!("The {what} format does not match the pipeline state.");
            report(&device, 6, 1, id, &text);
        }
    }
    /// Reports a target whose sample count differs from the one that the pipeline state names.
    fn check_target_samples(&self, target: &Descriptor, expected: u32, what: &str, id: u32) {
        if !self.checking() {
            return;
        }
        let Some(view) = target.target else { return };
        if view.samples != expected {
            let device = self.device.get();
            let text = format!("The {what} sample count does not match the pipeline state.");
            report(&device, 6, 1, id, &text);
        }
    }
    /// Reports the bound render targets that the current pipeline uses in the wrong state or form.
    fn check_targets(&self) {
        if !self.checking() {
            return;
        }
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else { return };
        let Work::Graphics(graphics) = &pipeline.work else { return };
        let targets = self.targets.lock().unwrap().clone();
        for i in 0..graphics.target_count {
            let dxgi = graphics.target_formats.get(i).copied().unwrap_or(0);
            match targets.get(i).cloned().flatten() {
                Some(target) => {
                    self.check_target_use(&target, STATE_RENDER_TARGET, "render target");
                    let format = crate::format::format(dxgi).map(|f| f.pixel);
                    self.check_target_format(&target, format, "render target", 0x265);
                    self.check_target_samples(&target, graphics.sample_count, "render target", 0x266);
                }
                None if dxgi != 0 => {
                    let device = self.device.get();
                    const RENDER_TARGET_FORMAT_MISMATCH_PIPELINE_STATE: u32 = 0x265;
                    report(&device, 6, 1, RENDER_TARGET_FORMAT_MISMATCH_PIPELINE_STATE,
                        "A render target that the pipeline state names is not set.");
                }
                None => {}
            }
        }
        match (graphics.depth_format, self.depth_target.lock().unwrap().clone()) {
            (0, Some(_)) => {
                let device = self.device.get();
                const DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE: u32 = 0x267;
                report(&device, 6, 1, DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE,
                    "A depth stencil view is set but the pipeline state does not name a depth stencil format.");
            }
            (0, None) => {}
            (_, None) => {
                let device = self.device.get();
                const DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE: u32 = 0x267;
                report(&device, 6, 1, DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE,
                    "The pipeline state names a depth stencil format but no depth stencil view is set.");
            }
            (_, Some(target)) => {
                if graphics.has_depth {
                    self.check_target_use_any(&target, STATE_DEPTH_WRITE | STATE_DEPTH_READ, "depth stencil");
                }
                self.check_target_format(&target, crate::format::depth(graphics.depth_format), "depth stencil", 0x267);
                self.check_target_samples(&target, graphics.sample_count, "depth stencil", 0x268);
            }
        }
    }
    /// The descriptor that a table entry names, if a heap that the program set holds it.
    fn table_descriptor(&self, first: usize, index: u32) -> Option<Arc<Descriptor>> {
        let handle = first.checked_add(index as usize * super::descriptors::STEP)?;
        if !self.heaps.lock().unwrap().iter().any(|heap| heap.holds(handle)) {
            return None;
        }
        unsafe { read(handle) }
    }
    /// Reports a shader view whose subresources are in a state other than the one the operation needs.
    fn check_shader_view(&self, descriptor: &Descriptor, allowed: u32, what: &str) {
        let Some(body) = descriptor.body() else { return };
        let Some(desc) = body.desc() else {
            self.check_use_any(what, allowed, self.buffer_state(&body));
            return;
        };
        let all = SubresourceRange { level: 0, levels: desc.mips, slice: 0, slices: desc.array, plane: 0 };
        let range = descriptor.subresources.unwrap_or(all);
        let mips = desc.mips.max(1);
        let arrays = desc.array.max(1);
        if range.plane >= desc.planes() as u32 {
            return;
        }
        let levels = range.levels.min(desc.mips.saturating_sub(range.level));
        let slices = range.slices.min(desc.array.saturating_sub(range.slice));
        for level in range.level..range.level.saturating_add(levels) {
            for slice in range.slice..range.slice.saturating_add(slices) {
                let n = level + slice * mips + range.plane * mips * arrays;
                self.check_use_any(what, allowed, self.texture_state(&body, n));
            }
        }
    }
    /// Reports the shader resources of one stage that the operation uses in the wrong state.
    fn check_shader_part(&self, part: &Part, root: &RootSignature, arguments: &[BoundArgument]) {
        let Some(compiled) = part.compiled() else { return };
        let sources = part.sources(compiled, root);
        let srv_state = if part.visibility() == PIXEL {
            STATE_PIXEL_SHADER_RESOURCE
        } else {
            STATE_NON_PIXEL_SHADER_RESOURCE
        };
        for (binding, source) in compiled.bindings.iter().zip(sources) {
            let (mut allowed, what) = match binding.kind {
                Kind::Texture | Kind::Buffer | Kind::Scene => (srv_state, "shader resource"),
                Kind::UavTexture | Kind::UavBuffer => (STATE_UNORDERED_ACCESS, "unordered access"),
                Kind::Constants => (STATE_VERTEX_AND_CONSTANT_BUFFER, "constant buffer"),
                _ => continue,
            };
            match source {
                Some(Source::Table(parameter, index)) => {
                    let first = match arguments.get(*parameter as usize) {
                        Some(BoundArgument::Table(first)) if *first != 0 => *first,
                        _ => continue,
                    };
                    let Some(descriptor) = self.table_descriptor(first, *index) else { continue };
                    let is_depth = descriptor.body()
                        .and_then(|body| body.desc().map(|d| crate::format::is_depth(d.format)));
                    if is_depth == Some(true) {
                        allowed |= STATE_DEPTH_READ;
                    }
                    self.check_shader_view(&descriptor, allowed, what);
                }
                Some(Source::Address(parameter)) => {
                    let address = match arguments.get(*parameter as usize) {
                        Some(BoundArgument::Address(address)) if *address != 0 => *address,
                        _ => continue,
                    };
                    self.check_use_any(what, allowed, self.address_state(address));
                }
                _ => {}
            }
        }
    }
    /// Reports the shader resources of the current pipeline that the operation uses in the wrong state.
    fn check_shader_resources(&self, which: usize) {
        if !self.checking() || self.arguments_unknown.load(SeqCst) {
            return;
        }
        let Some(pipeline) = self.pipeline.lock().unwrap().clone() else { return };
        let root = pipeline.root.clone();
        let matches = self.roots.lock().unwrap()[which].as_ref().is_some_and(|set| set.layout == root.layout);
        if !matches {
            return;
        }
        let arguments = self.arguments.lock().unwrap()[which].clone();
        match &pipeline.work {
            Work::Graphics(graphics) => {
                self.check_shader_part(&graphics.vertex, &root, &arguments);
                if let Some(t) = &graphics.tessellation {
                    self.check_shader_part(&t.capture.part, &root, &arguments);
                    self.check_shader_part(&t.hull, &root, &arguments);
                    if let Some(constants) = &t.constants {
                        self.check_shader_part(constants, &root, &arguments);
                    }
                    for (phase, _) in &t.phases {
                        self.check_shader_part(phase, &root, &arguments);
                    }
                }
                if let Some(amplification) = &graphics.amplification {
                    self.check_shader_part(amplification, &root, &arguments);
                }
                if let Some(pixel) = &graphics.pixel {
                    self.check_shader_part(pixel, &root, &arguments);
                }
            }
            Work::Compute(part) => self.check_shader_part(part, &root, &arguments),
        }
    }
}
type L = This<List>;

pub unsafe extern "win64" fn CreateCommandList(
    this: This<Device>, _nodes: u32, kind: u32, _allocator: This<Allocator>, pipeline: This<Pipeline>, id: *const Guid,
    out: *mut usize,
) -> Hresult {
    give(new_list(&this.object(), kind, pipeline.get(), true), id, out)
}
pub fn new_list(device: &Ref<Device>, kind: u32, pipeline: Option<Ref<Pipeline>>, is_open: bool) -> Ref<List> {
    let commands = pipeline.clone().map(Command::Pipeline).into_iter().collect();
    Ref::new(List {
        device: Back::new(device), kind, commands: Mutex::new(commands), is_open: AtomicBool::new(is_open),
        invalid: AtomicBool::new(false),
        resolves: Mutex::default(), pipeline: Mutex::new(pipeline), roots: Mutex::new([None, None]),
        arguments: Mutex::new([Vec::new(), Vec::new()]), heaps: Mutex::default(),
        arguments_unknown: AtomicBool::new(false),
        vertices: Mutex::new([(0, 0, 0); VERTEX_BUFFERS]), indices: Mutex::new(None),
        states: Mutex::default(), textures: Mutex::default(),
        targets: Mutex::default(),
        depth_target: Mutex::default(),
        topology: Mutex::default(),
        streams: Mutex::default(),
    })
}
unsafe extern "win64" fn GetType(this: L) -> u32 {
    this.kind
}
unsafe extern "win64" fn Close(this: L) -> Hresult {
    if !this.is_open.swap(false, SeqCst) { E_FAIL } else if this.invalid.load(SeqCst) { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn Reset(this: L, _allocator: This<Allocator>, pipeline: This<Pipeline>) -> Hresult {
    if this.invalid.load(SeqCst) && !this.is_open() { return E_INVALIDARG }
    if this.is_open.swap(true, SeqCst) {
        return E_FAIL;
    }
    let pipeline = pipeline.get();
    let mut commands = this.commands();
    let room = commands.capacity();
    let old = std::mem::replace(&mut *commands, Vec::with_capacity(room));
    commands.extend(pipeline.clone().map(Command::Pipeline));
    drop(commands);
    drop(old);
    this.states.lock().unwrap().clear();
    this.textures.lock().unwrap().clear();
    reset_bindings(&this, pipeline);
    S_OK
}
fn reset_bindings(this: &List, pipeline: Option<Ref<Pipeline>>) {
    *this.pipeline.lock().unwrap() = pipeline;
    *this.roots.lock().unwrap() = [None, None];
    *this.arguments.lock().unwrap() = [Vec::new(), Vec::new()];
    this.heaps.lock().unwrap().clear();
    this.arguments_unknown.store(false, SeqCst);
    *this.vertices.lock().unwrap() = [(0, 0, 0); VERTEX_BUFFERS];
    *this.indices.lock().unwrap() = None;
    this.targets.lock().unwrap().clear();
    *this.depth_target.lock().unwrap() = None;
    *this.topology.lock().unwrap() = 0;
    *this.streams.lock().unwrap() = [[0; 3]; 4];
}
unsafe extern "win64" fn ClearState(this: L, pipeline: This<Pipeline>) {
    let pipeline = pipeline.get();
    reset_bindings(&this, pipeline.clone());
    this.note(Command::ClearState);
    if let Some(pipeline) = pipeline {
        this.note(Command::Pipeline(pipeline));
    }
}

// --- Drawing and computing ---

unsafe extern "win64" fn DrawInstanced(this: L, count: u32, instances: u32, first: u32, first_instance: u32) {
    this.check_root(GRAPHICS, true, "draw");
    this.check_topology();
    this.check_streams();
    this.check_buffers(false, count, instances, first);
    if count != 0 && instances != 0 {
        this.check_targets();
        this.check_shader_resources(GRAPHICS);
    }
    this.note(Command::Draw { count, instances, first, first_instance });
}
unsafe extern "win64" fn DrawIndexedInstanced(this: L, count: u32, instances: u32, first: u32, base: i32, first_instance: u32) {
    this.check_root(GRAPHICS, true, "draw");
    this.check_topology();
    this.check_streams();
    this.check_buffers(true, count, instances, first);
    if count != 0 && instances != 0 {
        this.check_targets();
        this.check_shader_resources(GRAPHICS);
    }
    this.note(Command::DrawIndexed { count, instances, first, base, first_instance });
}
unsafe extern "win64" fn Dispatch(this: L, x: u32, y: u32, z: u32) {
    this.check_root(COMPUTE, false, "dispatch");
    if x != 0 && y != 0 && z != 0 {
        this.check_shader_resources(COMPUTE);
    }
    this.note(Command::Dispatch([x, y, z]));
}
unsafe extern "win64" fn DispatchMesh(this: L, x: u32, y: u32, z: u32) {
    this.check_root(GRAPHICS, true, "draw");
    if x != 0 && y != 0 && z != 0 {
        this.check_targets();
        this.check_shader_resources(GRAPHICS);
    }
    this.note(Command::DispatchMesh([x, y, z]));
}
unsafe extern "win64" fn ExecuteIndirect(
    this: L, signature: This<Signature>, most: u32, arguments: This<Resource>, offset: u64, count: This<Resource>,
    count_offset: u64,
) {
    let invalid = || {
        this.invalid.store(true, SeqCst);
        report(&this.device.get(), 6, 1, 0x2e8, "Invalid ExecuteIndirect signature, buffer range or alignment.");
    };
    let (Some(signature), Some(arguments)) = (signature.get(), arguments.get()) else { return invalid() };
    let fits = |body: &Body, at: u64, bytes: u64| {
        body.buffer().is_some() && at % 4 == 0 && at.checked_add(bytes).is_some_and(|end| end <= body.size() as u64)
    };
    if !fits(&arguments.body, offset, most as u64 * signature.stride as u64)
        || count.get().is_some_and(|c| !fits(&c.body, count_offset, 4)) {
        return invalid();
    }
    match signature.kind {
        Indirect::Draw | Indirect::DrawIndexed | Indirect::DispatchMesh => this.check_root(GRAPHICS, true, "draw"),
        Indirect::Dispatch => this.check_root(COMPUTE, false, "dispatch"),
        _ => {}
    }
    if signature.root.is_some() {
        this.arguments_unknown.store(true, SeqCst);
    }
    let count = count.get().map(|c| (c.body.clone(), count_offset));
    this.check_use("indirect argument", STATE_INDIRECT_ARGUMENT, this.buffer_state(&arguments.body));
    if let Some((body, _)) = &count {
        this.check_use("indirect count", STATE_INDIRECT_ARGUMENT, this.buffer_state(body));
    }
    this.note(Command::Indirect { signature, most, arguments: (arguments.body.clone(), offset), count });
}
unsafe extern "win64" fn ExecuteBundle(this: L, bundle: L) {
    if let Some(bundle) = bundle.get() {
        if this.kind != 0 || bundle.kind != 1 || !bundle.executable() {
            this.invalid.store(true, SeqCst);
            let id = if bundle.is_open() { 0x2b4 } else { 0x2b6 };
            report(&this.device.get(), 6, 1, id, "ExecuteBundle requires a closed bundle and a direct list.");
            return;
        }
        if this.checking() {
            *this.topology.lock().unwrap() = 0;
            *this.pipeline.lock().unwrap() = None;
            for command in bundle.commands().iter() { this.inherit(command) }
        }
        this.note(Command::Bundle(bundle));
    }
}

// --- Copying ---

unsafe extern "win64" fn CopyBufferRegion(
    this: L, to: This<Resource>, to_offset: u64, from: This<Resource>, from_offset: u64, len: u64,
) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    if to.body.desc().is_none() {
        this.check_use("copy destination", STATE_COPY_DEST, this.buffer_state(&to.body));
    }
    if from.body.desc().is_none() {
        this.check_use("copy source", STATE_COPY_SOURCE, this.buffer_state(&from.body));
    }
    this.note(Command::CopyBytes { to: (to.body.clone(), to_offset), from: (from.body.clone(), from_offset), len });
}
/// Copies one number. Copies run in their order here, so there is no need to wait for the other resources.
unsafe extern "win64" fn AtomicCopyBuffer<const BYTES: u64>(
    this: L, to: This<Resource>, to_offset: u64, from: This<Resource>, from_offset: u64, _count: u32, _others: usize, _ranges: usize,
) {
    CopyBufferRegion(this, to, to_offset, from, from_offset, BYTES);
}
/// D3D12_TEXTURE_COPY_LOCATION. A number of a part shares its place with the footprint.
#[repr(C)]
struct LocationDesc {
    resource: This<Resource>,
    kind: u32,
    footprint: Footprint,
}
narrow::unknown!(LocationDesc);
impl LocationDesc {
    unsafe fn read(&self) -> Option<Location> {
        const PLACED: u32 = 1;
        let body = self.resource.get()?.body.clone();
        if self.kind == PLACED {
            return body.buffer().map(|_| Location::Buffer(body.clone(), self.footprint));
        }
        let sub = Sub::of(body.desc()?, self.footprint.offset as u32);
        Some(Location::Texture(body, sub))
    }
}
unsafe extern "win64" fn CopyTextureRegion(
    this: L, to: *const LocationDesc, x: u32, y: u32, z: u32, from: *const LocationDesc, region: *const Region,
) {
    let (Some(to), Some(from)) = ((*to).read(), (*from).read()) else { return };
    this.check_location_use(&to, STATE_COPY_DEST, "copy destination");
    this.check_location_use(&from, STATE_COPY_SOURCE, "copy source");
    this.note(Command::CopyTexture { to, corner: [x, y, z], from, region: region.as_ref().copied() });
}
unsafe extern "win64" fn CopyResource(this: L, to: This<Resource>, from: This<Resource>) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    this.check_resource_use(&to.body, STATE_COPY_DEST, "copy destination");
    this.check_resource_use(&from.body, STATE_COPY_SOURCE, "copy source");
    this.note(Command::CopyAll { to: to.body.clone(), from: from.body.clone() });
}
unsafe extern "win64" fn ResolveSubresource(
    this: L, to: This<Resource>, to_sub: u32, from: This<Resource>, from_sub: u32, _format: u32,
) {
    resolve(this, to, to_sub, from, from_sub, Resolving::ALL);
}
fn resolve(this: L, to: This<Resource>, to_sub: u32, from: This<Resource>, from_sub: u32, how: Resolving) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    this.check_use("resolve destination", STATE_RESOLVE_DEST, this.texture_state(&to.body, to_sub));
    this.check_use("resolve source", STATE_RESOLVE_SOURCE, this.texture_state(&from.body, from_sub));
    let (Some(a), Some(b)) = (to.body.desc(), from.body.desc()) else { return };
    let (a, b) = (Sub::of(a, to_sub), Sub::of(b, from_sub));
    this.note(Command::Resolve { to: (to.body.clone(), a), from: (from.body.clone(), b), how, predicated: true });
}
unsafe extern "win64" fn ResolveSubresourceRegion(
    this: L, to: This<Resource>, to_sub: u32, x: u32, y: u32, from: This<Resource>, from_sub: u32, region: *const [i32; 4],
    _format: u32, mode: u32,
) {
    resolve(this, to, to_sub, from, from_sub, Resolving { corner: [x, y], region: region.as_ref().copied(), mode });
}
/// What is resolved, and how.
#[derive(Clone, Copy)]
pub struct Resolving {
    pub corner: [u32; 2],
    /// Left, top, right and bottom in the source, if it is not all of it.
    pub region: Option<[i32; 4]>,
    /// D3D12_RESOLVE_MODE
    pub mode: u32,
}
impl Resolving {
    pub const MIN: u32 = 1;
    pub const MAX: u32 = 2;
    pub const AVERAGE: u32 = 3;
    const ALL: Resolving = Resolving { corner: [0; 2], region: None, mode: Resolving::AVERAGE };
}
/// D3D12_WRITEBUFFERIMMEDIATE_PARAMETER
#[repr(C)]
struct Immediate {
    address: u64,
    value: u32,
}
narrow::same!(Immediate);
unsafe extern "win64" fn WriteBufferImmediate(this: L, count: u32, all: *const Immediate, _modes: *const u32) {
    for i in 0..count as usize {
        let one = &*all.add(i);
        this.note(Command::Write(one.address, one.value));
    }
}

// --- What drawing depends on ---

unsafe extern "win64" fn IASetPrimitiveTopology(this: L, topology: u32) {
    *this.topology.lock().unwrap() = topology;
    this.note(Command::Topology(topology));
}
unsafe fn numbers<T: Copy>(p: *const T, count: u32) -> Vec<T> {
    if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, count as usize).to_vec() }
}
unsafe extern "win64" fn RSSetViewports(this: L, count: u32, viewports: *const [f32; 6]) {
    this.note(Command::Viewports(numbers(viewports, count)));
}
unsafe extern "win64" fn RSSetScissorRects(this: L, count: u32, rects: *const [i32; 4]) {
    this.note(Command::Scissors(numbers(rects, count)));
}
unsafe extern "win64" fn OMSetBlendFactor(this: L, factor: *const [f32; 4]) {
    this.note(Command::BlendFactor(factor.as_ref().copied().unwrap_or([1.0; 4])));
}
unsafe extern "win64" fn OMSetStencilRef(this: L, reference: u32) {
    this.note(Command::StencilReference(reference));
}
unsafe extern "win64" fn OMSetDepthBounds(this: L, near: f32, far: f32) {
    if !metal::has_depth_bounds() {
        return if (near, far) != (0.0, 1.0) { once("this graphics card has no depth bounds".into()) };
    }
    // Metal wants them in this order, and numbers from 0 to 1.
    let near = near.clamp(0.0, 1.0);
    this.note(Command::DepthBounds([near, far.clamp(near, 1.0)]));
}
unsafe extern "win64" fn SetPipelineState(this: L, pipeline: This<Pipeline>) {
    let pipeline = pipeline.get();
    *this.pipeline.lock().unwrap() = pipeline.clone();
    if let Some(pipeline) = pipeline {
        this.note(Command::Pipeline(pipeline));
    }
}
/// D3D12_INDEX_BUFFER_VIEW
#[repr(C)]
struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}
narrow::same!(IndexView);
unsafe extern "win64" fn IASetIndexBuffer(this: L, view: *const IndexView) {
    let current = view.as_ref().map(|v| (v.address, v.size, v.format));
    *this.indices.lock().unwrap() = current;
    this.note(Command::Indices(current));
}
/// D3D12_VERTEX_BUFFER_VIEW
#[repr(C)]
#[derive(Clone, Copy)]
struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}
narrow::same!(VertexView);
unsafe extern "win64" fn IASetVertexBuffers(this: L, start: u32, count: u32, views: *const VertexView) {
    {
        let mut buffers = this.vertices.lock().unwrap();
        for i in 0..count as usize {
            let view = if views.is_null() { VertexView { address: 0, size: 0, stride: 0 } } else { *views.add(i) };
            if let Some(slot) = buffers.get_mut(start as usize + i) {
                *slot = (view.address, view.size, view.stride);
            }
        }
    }
    let views = if views.is_null() {
        vec![(0, 0, 0); count as usize]
    } else {
        std::slice::from_raw_parts(views, count as usize).iter().map(|v| (v.address, v.size, v.stride)).collect()
    };
    this.note(Command::Vertices(start, views));
}
unsafe extern "win64" fn SOSetTargets(this: L, start: u32, count: u32, views: *const [u64; 3]) {
    let views = if views.is_null() { vec![[0; 3]; count as usize] } else { numbers(views, count) };
    for (slot, view) in this.streams.lock().unwrap().iter_mut().skip(start as usize).zip(&views) {
        *slot = *view;
    }
    this.note(Command::Streams(start, views));
}
unsafe extern "win64" fn SetPredication(this: L, buffer: This<Resource>, offset: u64, operation: u32) {
    this.note(Command::Predication(buffer.get().map(|r| (r.body.clone(), offset, operation))));
}

// --- Arguments for shaders ---

/// Handles are addresses, so only shaders that choose descriptors themselves need the heaps.
unsafe extern "win64" fn SetDescriptorHeaps(this: L, count: u32, heaps: narrow::List<This<DescriptorHeap>>) {
    let entries = list(heaps, count);
    if this.checking() {
        let mut kinds = [false; 2];
        let invalid = count > 2 || entries.iter().any(|entry| {
            let Some(heap) = entry else { return true };
            let kind = heap.kind() as usize;
            if kind > 1 || !heap.is_shader_visible() || kinds[kind] {
                true
            } else {
                kinds[kind] = true;
                false
            }
        });
        if invalid {
            let device = this.device.get();
            const SET_DESCRIPTOR_HEAP_INVALID: u32 = 0x22a;
            report(&device, 6, 1, SET_DESCRIPTOR_HEAP_INVALID,
                "The descriptor heaps must be shader visible and at most one of each kind.");
        }
    }
    let heaps: Vec<Ref<DescriptorHeap>> = entries.into_iter().flatten().collect();
    *this.heaps.lock().unwrap() = heaps.clone();
    this.note(Command::Heaps(heaps));
}
unsafe extern "win64" fn SetRootSignature<const W: usize>(this: L, signature: This<RootSignature>) {
    let signature = signature.get();
    this.bind_root(W, &signature);
    this.note(Command::Root(W, signature));
}
unsafe extern "win64" fn SetRootDescriptorTable<const W: usize>(this: L, parameter: u32, first: usize) {
    this.check_root_parameter(
        W, |root| root.layout.is_table(parameter), 0x2c4, "The root parameter is not a descriptor table.",
    );
    if let Some(argument) = this.arguments.lock().unwrap()[W].get_mut(parameter as usize) {
        *argument = BoundArgument::Table(first);
    }
    this.note(Command::Argument(W, parameter, Argument::Table(first)));
}
unsafe extern "win64" fn SetRoot32BitConstant<const W: usize>(this: L, parameter: u32, value: u32, offset: u32) {
    this.check_root_parameter(
        W, |root| root.layout.constants(parameter).is_some_and(|count| offset < count),
        0x2c5, "The root constants offset is outside the parameter.",
    );
    this.note(Command::Argument(W, parameter, Argument::Numbers(offset, vec![value])));
}
unsafe extern "win64" fn SetRoot32BitConstants<const W: usize>(
    this: L, parameter: u32, count: u32, values: *const u32, offset: u32,
) {
    this.check_root_parameter(
        W,
        |root| root.layout.constants(parameter).is_some_and(|total| offset.checked_add(count).is_some_and(|end| end <= total)),
        0x2c5, "The root constants do not fit in the parameter.",
    );
    this.note(Command::Argument(W, parameter, Argument::Numbers(offset, numbers(values, count))));
}
unsafe extern "win64" fn SetRootConstantBuffer<const W: usize>(this: L, parameter: u32, address: u64) {
    this.check_root_parameter(
        W, |root| root.layout.is_address(parameter, Register::Constants),
        0x2c6, "The root parameter is not a constant buffer view.",
    );
    if let Some(argument) = this.arguments.lock().unwrap()[W].get_mut(parameter as usize) {
        *argument = BoundArgument::Address(address);
    }
    this.note(Command::Argument(W, parameter, Argument::Address(address)));
}
unsafe extern "win64" fn SetRootShaderResource<const W: usize>(this: L, parameter: u32, address: u64) {
    this.check_root_parameter(
        W, |root| root.layout.is_address(parameter, Register::Resource),
        0x2c7, "The root parameter is not a shader resource view.",
    );
    if let Some(argument) = this.arguments.lock().unwrap()[W].get_mut(parameter as usize) {
        *argument = BoundArgument::Address(address);
    }
    this.note(Command::Argument(W, parameter, Argument::Address(address)));
}
unsafe extern "win64" fn SetRootUnorderedAccess<const W: usize>(this: L, parameter: u32, address: u64) {
    this.check_root_parameter(
        W, |root| root.layout.is_address(parameter, Register::Access),
        0x2c8, "The root parameter is not an unordered access view.",
    );
    if let Some(argument) = this.arguments.lock().unwrap()[W].get_mut(parameter as usize) {
        *argument = BoundArgument::Address(address);
    }
    this.note(Command::Argument(W, parameter, Argument::Address(address)));
}

// --- Targets ---

unsafe extern "win64" fn OMSetRenderTargets(this: L, count: u32, targets: *const usize, is_range: i32, depth: *const usize) {
    let handle = |i: usize| if is_range != 0 { *targets + i * super::descriptors::STEP } else { *targets.add(i) };
    let targets: Vec<Option<Arc<Descriptor>>> = (0..count as usize).map(|i| read(handle(i))).collect();
    *this.targets.lock().unwrap() = targets.clone();
    let depth_target = depth.as_ref().and_then(|d| read(*d));
    *this.depth_target.lock().unwrap() = depth_target.clone();
    this.note(Command::Targets(targets, depth_target));
}
unsafe fn covers_all(target: &Descriptor, count: u32, rects: *const [i32; 4]) -> bool {
    let Some(t) = &target.target else { return false };
    let is_whole = |r: &[i32; 4]| r[0] <= 0 && r[1] <= 0 && r[2] >= t.size.0 as i32 && r[3] >= t.size.1 as i32;
    count == 0 || rects.is_null() || std::slice::from_raw_parts(rects, count as usize).iter().any(is_whole)
}
/// The parts of a target that a clear changes, cut to its size. None if that leaves nothing.
unsafe fn clear_rects(target: &Descriptor, count: u32, rects: *const [i32; 4]) -> Option<Vec<[i32; 4]>> {
    let t = target.target.as_ref()?;
    let (width, height) = (t.size.0 as i32, t.size.1 as i32);
    let mut kept = Vec::new();
    for r in std::slice::from_raw_parts(rects, count as usize) {
        let (left, top) = (r[0].max(0), r[1].max(0));
        let (right, bottom) = (r[2].min(width), r[3].min(height));
        if left < right && top < bottom {
            kept.push([left, top, right, bottom]);
        }
    }
    Some(kept)
}
unsafe fn clear(
    this: L, handle: usize, color: [f32; 4], depth: Option<f32>, stencil: Option<u8>, count: u32, rects: *const [i32; 4],
) {
    let Some(target) = read(handle) else { return };
    let mut chosen = Vec::new();
    if !covers_all(&target, count, rects) {
        let Some(rects) = clear_rects(&target, count, rects) else { return };
        if rects.is_empty() {
            return;
        }
        chosen = rects;
    }
    this.note(Command::Clear { target, color, depth, stencil, rects: chosen, predicated: true });
}
unsafe extern "win64" fn ClearRenderTargetView(this: L, handle: usize, color: *const [f32; 4], count: u32, rects: *const [i32; 4]) {
    if let Some(target) = read(handle) {
        this.check_target_use(&target, STATE_RENDER_TARGET, "render target clear");
    }
    clear(this, handle, *color, None, None, count, rects);
}
unsafe extern "win64" fn ClearDepthStencilView(
    this: L, handle: usize, flags: u32, depth: f32, stencil: u8, count: u32, rects: *const [i32; 4],
) {
    let (depth, stencil) = ((flags & 1 != 0).then_some(depth), (flags & 2 != 0).then_some(stencil));
    if depth.is_some() || stencil.is_some() {
        if let Some(target) = read(handle) {
            this.check_target_use(&target, STATE_DEPTH_WRITE, "depth stencil clear");
        }
    }
    clear(this, handle, [0.0; 4], depth, stencil, count, rects);
}
unsafe fn clear_access(
    this: L, handle: usize, resource: This<Resource>, values: *const [u32; 4], is_float: bool, count: u32,
    rects: *const [i32; 4],
) {
    if let Some(view) = read(handle) {
        let matches = resource.get().is_some_and(|r| view.body().is_some_and(|body| Arc::ptr_eq(&body, &r.body)));
        if !matches {
            let device = this.device.get();
            const CLEARUNORDEREDACCESSVIEW_INVALID_RESOURCE_PTR: u32 = 0x4bf;
            report(&device, 6, 1, CLEARUNORDEREDACCESSVIEW_INVALID_RESOURCE_PTR,
                "The resource of an unordered access clear is not the one named by the view.");
        }
        this.check_shader_view(&view, STATE_UNORDERED_ACCESS, "unordered access clear");
        let rects = if count == 0 || rects.is_null() { Vec::new() } else {
            std::slice::from_raw_parts(rects, count as usize).to_vec()
        };
        this.note(Command::ClearAccess { view, values: *values, is_float, rects });
    }
}
unsafe extern "win64" fn ClearUnorderedAccessViewUint(
    this: L, _gpu: usize, handle: usize, resource: This<Resource>, values: *const [u32; 4], count: u32,
    rects: *const [i32; 4],
) {
    clear_access(this, handle, resource, values, false, count, rects);
}
unsafe extern "win64" fn ClearUnorderedAccessViewFloat(
    this: L, _gpu: usize, handle: usize, resource: This<Resource>, values: *const [u32; 4], count: u32,
    rects: *const [i32; 4],
) {
    clear_access(this, handle, resource, values, true, count, rects);
}
unsafe extern "win64" fn DiscardResource(_this: L, _resource: usize, _region: usize) {}

// --- Render passes ---

/// D3D12_RENDER_PASS_BEGINNING_ACCESS, with the format and the numbers for clearing.
#[repr(C)]
struct Beginning {
    kind: u32,
    format: u32,
    values: [f32; 4],
}
/// D3D12_RENDER_PASS_ENDING_ACCESS, with what is resolved.
#[repr(C)]
struct Ending {
    kind: u32,
    from: This<Resource>,
    to: This<Resource>,
    count: u32,
    /// Number of the part in both resources, the corner in the target, and a rectangle.
    parts: *const [u32; 8],
    format: u32,
    mode: u32,
    preserves: i32,
}
/// D3D12_RENDER_PASS_RENDER_TARGET_DESC
#[repr(C)]
struct PassTarget {
    handle: usize,
    beginning: Beginning,
    ending: Ending,
}
narrow::unknown!(PassTarget);
/// D3D12_RENDER_PASS_DEPTH_STENCIL_DESC: first for depth, then for stencil.
#[repr(C)]
struct PassDepth {
    handle: usize,
    beginnings: [Beginning; 2],
    endings: [Ending; 2],
}
narrow::unknown!(PassDepth);
impl Beginning {
    fn clears(&self) -> bool {
        const CLEAR: u32 = 2;
        self.kind == CLEAR
    }
}
impl Ending {
    unsafe fn resolves(&self) -> Vec<Command> {
        const RESOLVE: u32 = 2;
        if self.kind != RESOLVE || self.parts.is_null() {
            return Vec::new();
        }
        let (Some(to), Some(from)) = (self.to.get(), self.from.get()) else { return Vec::new() };
        let (Some(a), Some(b)) = (to.body.desc(), from.body.desc()) else { return Vec::new() };
        numbers(self.parts, self.count).iter().map(|part| Command::Resolve {
            to: (to.body.clone(), Sub::of(a, part[1])), from: (from.body.clone(), Sub::of(b, part[0])),
            how: Resolving {
                corner: [part[2], part[3]], region: Some([part[4], part[5], part[6], part[7]].map(|n| n as i32)), mode: self.mode,
            },
            predicated: false,
        }).collect()
    }
}
/// Render passes of Metal are found out from the commands, so this only sets the targets.
unsafe extern "win64" fn BeginRenderPass(this: L, count: u32, targets: *const PassTarget, depth: *const PassDepth, _flags: u32) {
    let targets = if count == 0 || targets.is_null() { &[] } else { std::slice::from_raw_parts(targets, count as usize) };
    let mut resolves = this.resolves.lock().unwrap();
    resolves.clear();
    for t in targets {
        if let Some(target) = read(t.handle).filter(|_| t.beginning.clears()) {
            this.check_target_use(&target, STATE_RENDER_TARGET, "render target clear");
            this.note(Command::Clear {
                target, color: t.beginning.values, depth: None, stencil: None, rects: Vec::new(), predicated: false,
            });
        }
        resolves.extend(t.ending.resolves());
    }
    let mut depth_target = None;
    if let Some(d) = depth.as_ref() {
        depth_target = read(d.handle);
        let [first, second] = &d.beginnings;
        let depth = first.clears().then_some(first.values[0]);
        let stencil = second.clears().then_some(second.values[1].to_bits() as u8);
        if let Some(target) = depth_target.clone().filter(|_| depth.is_some() || stencil.is_some()) {
            this.check_target_use(&target, STATE_DEPTH_WRITE, "depth stencil clear");
            this.note(Command::Clear {
                target, color: [0.0; 4], depth, stencil, rects: Vec::new(), predicated: false,
            });
        }
        resolves.extend(d.endings[0].resolves());
    }
    let bound: Vec<Option<Arc<Descriptor>>> = targets.iter().map(|t| read(t.handle)).collect();
    *this.targets.lock().unwrap() = bound.clone();
    *this.depth_target.lock().unwrap() = depth_target.clone();
    this.note(Command::Targets(bound, depth_target));
}
unsafe extern "win64" fn EndRenderPass(this: L) {
    this.targets.lock().unwrap().clear();
    *this.depth_target.lock().unwrap() = None;
    let resolves = std::mem::take(&mut *this.resolves.lock().unwrap());
    this.commands().extend(resolves);
}
// There is only one shading rate, and nothing is protected.
unsafe extern "win64" fn SetProtectedResourceSession(_this: L, _session: usize) {}
unsafe extern "win64" fn RSSetShadingRate(_this: L, _rate: u32, _combiners: usize) {}
unsafe extern "win64" fn RSSetShadingRateImage(_this: L, _image: usize) {}

// --- Barriers ---

/// D3D12_BARRIER_GROUP
#[repr(C)]
struct BarrierGroup {
    kind: u32,
    count: u32,
    barriers: *const u8,
}
narrow::unknown!(BarrierGroup);
/// The start of D3D12_GLOBAL_BARRIER, D3D12_TEXTURE_BARRIER and D3D12_BUFFER_BARRIER.
#[repr(C)]
struct Access {
    _sync: [u32; 2],
    before: u32,
    _after: u32,
}
/// D3D12_TEXTURE_BARRIER
#[repr(C)]
struct TextureBarrier {
    access: Access,
    _layouts: [u32; 2],
    resource: This<Resource>,
    _parts: [u32; 6],
    _flags: u32,
}
/// The newer kind of barriers.
unsafe extern "win64" fn Barrier(this: L, count: u32, groups: *const BarrierGroup) {
    const GLOBAL: u32 = 0;
    const TEXTURE: u32 = 1;
    const BUFFER_SIZE: usize = 40;
    const TARGET: u32 = 8 | 0x20;
    const UNORDERED: u32 = 0x10;
    // Common access is every kind.
    let has = |access: &Access, kind: u32| access.before == 0 || access.before & kind != 0;
    let mut ends_writes = false;
    for i in 0..count as usize {
        let group = &*groups.add(i);
        let size = match group.kind {
            GLOBAL => size_of::<Access>(),
            TEXTURE => size_of::<TextureBarrier>(),
            _ => BUFFER_SIZE,
        };
        for n in 0..group.count as usize {
            let access = &*(group.barriers.add(n * size) as *const Access);
            ends_writes |= has(access, UNORDERED);
            if group.kind == TEXTURE && has(access, TARGET) {
                if let Some(resource) = (*(access as *const Access as *const TextureBarrier)).resource.get() {
                    this.note(Command::EndTarget(resource.body.clone()));
                }
            }
        }
    }
    if ends_writes {
        this.note(Command::EndWrites);
    }
}

/// D3D12_RESOURCE_BARRIER, for transitions and for unordered access.
#[repr(C)]
struct OldBarrier {
    kind: u32,
    flags: u32,
    resource: This<Resource>,
    sub: u32,
    before: u32,
    after: u32,
}
narrow::unknown!(OldBarrier);
/// Metal keeps the order of commands by itself. Only drawing in one pass needs help.
unsafe extern "win64" fn ResourceBarrier(this: L, count: u32, barriers: *const OldBarrier) {
    const TRANSITION: u32 = 0;
    const ALIASING: u32 = 1;
    const BEGIN_ONLY: u32 = 1;
    const ACCESS: u32 = 8;
    const TARGET: u32 = 4 | 0x10;
    let mut ends_writes = false;
    for i in 0..count as usize {
        let b = &*barriers.add(i);
        if b.kind == TRANSITION {
            if let Some(resource) = b.resource.get() {
                if resource.body.desc().is_none() {
                    if b.flags == 0 {
                        this.check_transition(&resource.body, b.before, b.after);
                    } else {
                        this.states.lock().unwrap().remove(&(Arc::as_ptr(&resource.body) as usize));
                    }
                } else if b.flags == 0 {
                    this.check_texture_transition(&resource.body, b.sub, b.before, b.after);
                } else {
                    this.textures.lock().unwrap().remove(&(Arc::as_ptr(&resource.body) as usize));
                }
            }
        } else if b.kind == ALIASING {
            this.states.lock().unwrap().clear();
            this.textures.lock().unwrap().clear();
        }
        match b.kind {
            TRANSITION if b.flags & BEGIN_ONLY != 0 => {}
            TRANSITION if b.before & TARGET != 0 => {
                if let Some(resource) = b.resource.get() {
                    this.note(Command::EndTarget(resource.body.clone()));
                }
            }
            TRANSITION => ends_writes |= b.before & ACCESS != 0,
            ALIASING => {}
            _ => ends_writes = true,
        }
    }
    if ends_writes {
        this.note(Command::EndWrites);
    }
}

// --- Queries ---

unsafe extern "win64" fn BeginQuery(this: L, heap: This<QueryHeap>, _kind: u32, index: u32) {
    if let Some(heap) = heap.get().filter(|h| (index as usize) < h.count) {
        this.note(Command::BeginQuery(heap, index));
    }
}
unsafe extern "win64" fn EndQuery(this: L, heap: This<QueryHeap>, _kind: u32, index: u32) {
    if let Some(heap) = heap.get().filter(|h| (index as usize) < h.count) {
        this.note(Command::EndQuery(heap, index));
    }
}
unsafe extern "win64" fn ResolveQueryData(
    this: L, heap: This<QueryHeap>, _kind: u32, first: u32, count: u32, to: This<Resource>, offset: u64,
) {
    let (Some(heap), Some(to)) = (heap.get(), to.get()) else { return };
    if first as usize + count as usize <= heap.count {
        this.note(Command::ResolveQueries { heap, first, count, to: (to.body.clone(), offset) });
    }
}
// Names of parts of a frame, for tools.
unsafe extern "win64" fn SetMarker(_this: L, _kind: u32, _data: usize, _len: u32) {}
unsafe extern "win64" fn EndEvent(_this: L) {}

pub struct QueryHeap {
    device: Back<Device>,
    pub kind: u32,
    count: usize,
    pub results: Mutex<Vec<QueryResult>>,
}
#[derive(Clone, Default)]
pub struct QueryResult {
    /// Where the graphics card writes the number of samples of each render pass.
    pub counts: Vec<(Arc<Block>, usize)>,
    pub time: u64,
}
impl QueryHeap {
    pub const OCCLUSION: u32 = 0;
    /// The size of a result.
    pub fn size(&self) -> usize {
        match self.kind {
            2 => 88,
            3 => 16,
            _ => 8,
        }
    }
}
impl Child for QueryHeap {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for QueryHeap {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(QueryHeap, "ID3D12QueryHeap"; [ID3D12_QUERY_HEAP, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
            (get_private::<QueryHeap>) (set_private::<QueryHeap>) (set_private_interface::<QueryHeap>)
            (SetName::<QueryHeap>) (GetDevice::<QueryHeap>)
        })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x245, "Query heap");
    }
}
pub unsafe extern "win64" fn CreateQueryHeap(
    this: This<Device>, desc: *const [u32; 3], id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() || (*desc)[1] == 0 {
        return E_INVALIDARG;
    }
    let [kind, count, _] = *desc;
    if !matches!(kind, 0 | 1 | 5) {
        once(format!("queries of the kind {kind} are always zero"));
    }
    if kind == QueryHeap::OCCLUSION {
        super::player::COUNTS_SAMPLES.store(true, SeqCst);
    }
    let results = Mutex::new(vec![QueryResult::default(); count as usize]);
    give(Ref::new(QueryHeap { device: Back::new(&this.object()), kind, count: count as usize, results }), id, out)
}

// --- Allocators ---

/// Command lists have their own memory, so there is nothing in here.
pub struct Allocator {
    device: Back<Device>,
}
impl Child for Allocator {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Allocator {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Allocator, "ID3D12CommandAllocator";
            [ID3D12_COMMAND_ALLOCATOR, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Allocator>) (set_private::<Allocator>) (set_private_interface::<Allocator>)
                (SetName::<Allocator>) (GetDevice::<Allocator>) ResetAllocator
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x23b, "Command allocator");
    }
}
unsafe extern "win64" fn ResetAllocator(_this: This<Allocator>) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn CreateCommandAllocator(this: This<Device>, _kind: u32, id: *const Guid, out: *mut usize) -> Hresult {
    give(Ref::new(Allocator { device: Back::new(&this.object()) }), id, out)
}

// --- Signatures of indirect commands ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Indirect {
    Draw,
    DrawIndexed,
    Dispatch,
    DispatchMesh,
    DispatchRays,
    VertexBuffer(u32),
    IndexBuffer,
    Constant(u32, u32, u32),
    ConstantBufferView(u32),
    ShaderResourceView(u32),
    UnorderedAccessView(u32),
    Incrementing(u32, u32),
}
impl Indirect {
    /// A draw or dispatch, which is the work that the other arguments change.
    pub fn is_command(self) -> bool {
        matches!(
            self,
            Indirect::Draw | Indirect::DrawIndexed | Indirect::Dispatch | Indirect::DispatchMesh | Indirect::DispatchRays
        )
    }
    fn root_parameter(self) -> Option<u32> {
        match self {
            Indirect::Constant(parameter, _, _)
            | Indirect::ConstantBufferView(parameter)
            | Indirect::ShaderResourceView(parameter)
            | Indirect::UnorderedAccessView(parameter)
            | Indirect::Incrementing(parameter, _) => Some(parameter),
            _ => None,
        }
    }
}
/// One argument of a command signature, and where it is in the command.
pub struct Step {
    pub kind: Indirect,
    pub offset: u32,
}
pub struct Signature {
    device: Back<Device>,
    /// The work of each command.
    pub kind: Indirect,
    /// Where the work arguments are in each command.
    pub command_offset: u32,
    /// All arguments in the order that the program gave them.
    pub steps: Vec<Step>,
    /// The distance between two commands.
    pub stride: u32,
    /// The signature of the arguments, when some of them change it.
    pub root: Option<Ref<RootSignature>>,
}
impl Child for Signature {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Signature {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Signature, "ID3D12CommandSignature";
            [ID3D12_COMMAND_SIGNATURE, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Signature>) (set_private::<Signature>) (set_private_interface::<Signature>)
                (SetName::<Signature>) (GetDevice::<Signature>)
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x246, "Command signature");
    }
}
/// D3D12_COMMAND_SIGNATURE_DESC
#[repr(C)]
pub struct SignatureDesc {
    stride: u32,
    count: u32,
    /// The kind, and three numbers that depend on it.
    arguments: *const [u32; 4],
    nodes: u32,
}
narrow::unknown!(SignatureDesc);
pub unsafe extern "win64" fn CreateCommandSignature(
    this: This<Device>, desc: *const SignatureDesc, root: This<RootSignature>, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() || (*desc).count == 0 || (*desc).arguments.is_null() {
        return E_INVALIDARG;
    }
    let desc = &*desc;
    let root = root.get();
    let mut steps = Vec::new();
    let mut command = None;
    let mut offset = 0u32;
    let mut slots = Vec::new();
    let mut vertex_slots = Vec::new();
    let mut last_root = None;
    let mut has_index = false;
    let mut incrementing = false;
    let mut changes_root = false;
    for i in 0..desc.count as usize {
        let a = *desc.arguments.add(i);
        let (kind, size) = match a[0] {
            0 => (Indirect::Draw, 16),
            1 => (Indirect::DrawIndexed, 20),
            2 => (Indirect::Dispatch, 12),
            3 => {
                if a[1] >= VERTEX_BUFFERS as u32 {
                    return E_INVALIDARG;
                }
                (Indirect::VertexBuffer(a[1]), 16)
            }
            4 => (Indirect::IndexBuffer, 16),
            5 => {
                let Some(layout) = root.as_ref().map(|r| &r.layout) else { return E_INVALIDARG };
                let (parameter, destination, count) = (a[1], a[2], a[3]);
                let Some(total) = layout.constants(parameter) else { return E_INVALIDARG };
                if count == 0 || destination.checked_add(count).is_none_or(|end| end > total) {
                    return E_INVALIDARG;
                }
                if slots.contains(&parameter) {
                    return E_INVALIDARG;
                }
                slots.push(parameter);
                changes_root = true;
                let Some(bytes) = count.checked_mul(4) else { return E_INVALIDARG };
                (Indirect::Constant(parameter, destination, count), bytes)
            }
            6 | 7 | 8 => {
                let Some(layout) = root.as_ref().map(|r| &r.layout) else { return E_INVALIDARG };
                let parameter = a[1];
                let (register, kind) = match a[0] {
                    6 => (Register::Constants, Indirect::ConstantBufferView(parameter)),
                    7 => (Register::Resource, Indirect::ShaderResourceView(parameter)),
                    _ => (Register::Access, Indirect::UnorderedAccessView(parameter)),
                };
                if !layout.is_address(parameter, register) || slots.contains(&parameter) {
                    return E_INVALIDARG;
                }
                slots.push(parameter);
                changes_root = true;
                (kind, 8)
            }
            9 => (Indirect::DispatchRays, 100),
            10 => (Indirect::DispatchMesh, 12),
            11 => {
                let Some(layout) = root.as_ref().map(|r| &r.layout) else { return E_INVALIDARG };
                let (parameter, destination) = (a[1], a[2]);
                let Some(total) = layout.constants(parameter) else { return E_INVALIDARG };
                if destination >= total || slots.contains(&parameter) || incrementing {
                    return E_INVALIDARG;
                }
                incrementing = true;
                slots.push(parameter);
                changes_root = true;
                (Indirect::Incrementing(parameter, destination), 0)
            }
            other => {
                once(format!("indirect arguments of type {other} are not supported"));
                return E_NOTIMPL;
            }
        };
        if let Some(parameter) = kind.root_parameter() {
            if last_root.is_some_and(|last| parameter <= last) {
                return E_INVALIDARG;
            }
            last_root = Some(parameter);
        }
        if let Indirect::VertexBuffer(slot) = kind {
            if vertex_slots.contains(&slot) {
                return E_INVALIDARG;
            }
            vertex_slots.push(slot);
        }
        if matches!(kind, Indirect::IndexBuffer) {
            if has_index {
                return E_INVALIDARG;
            }
            has_index = true;
        }
        if kind.is_command() {
            // Only one command, and it comes after all that it uses.
            if command.is_some() || i + 1 != desc.count as usize {
                return E_INVALIDARG;
            }
            command = Some((kind, offset));
        }
        steps.push(Step { kind, offset });
        let Some(next) = offset.checked_add(size) else { return E_INVALIDARG };
        offset = next;
    }
    let Some((kind, command_offset)) = command else { return E_INVALIDARG };
    if steps.iter().any(|s| matches!(s.kind, Indirect::IndexBuffer)) && !matches!(kind, Indirect::DrawIndexed) {
        return E_INVALIDARG;
    }
    if matches!(kind, Indirect::Dispatch | Indirect::DispatchRays)
        && steps.iter().any(|s| matches!(s.kind, Indirect::VertexBuffer(_) | Indirect::IndexBuffer))
    {
        return E_INVALIDARG;
    }
    if desc.stride % 4 != 0 || desc.stride < offset {
        return E_INVALIDARG;
    }
    if root.is_some() != changes_root {
        return E_INVALIDARG;
    }
    let root = if changes_root { root } else { None };
    give(Ref::new(Signature {
        device: Back::new(&this.object()),
        kind,
        command_offset,
        steps,
        stride: desc.stride,
        root,
    }), id, out)
}
