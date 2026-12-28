//! Command lists, and the objects that belong to them.
use super::descriptors::{read, Descriptor, DescriptorHeap};
use super::memory::{Block, Body, Footprint, Resource, Sub};
use super::pipeline::Pipeline;
use super::root::RootSignature;
use super::*;
use crate::context::Region;
use crate::once;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};

const ID3D12_COMMAND_LIST: Guid = guid(0x7116d91c, 0xe7e4, 0x47ce, 0xb8c6_ec8168f437e5);
const ID3D12_GRAPHICS_COMMAND_LIST: Guid = guid(0x5b160d0f, 0xac1b, 0x4185, 0x8ba8_b3ae42a5a455);
const ID3D12_GRAPHICS_COMMAND_LIST1: Guid = guid(0x553103fb, 0x1fe7, 0x4557, 0xbb38_946d7d0e7ca7);
const ID3D12_GRAPHICS_COMMAND_LIST2: Guid = guid(0x38c3e585, 0xff17, 0x412c, 0x9150_4fc6f9d72a28);
const ID3D12_COMMAND_ALLOCATOR: Guid = guid(0x6102dee4, 0xaf59, 0x4b09, 0xb999_b44d73f09b24);
const ID3D12_COMMAND_SIGNATURE: Guid = guid(0xc36a797c, 0xec80, 0x4f0a, 0x8985_a7b2475082d1);
const ID3D12_QUERY_HEAP: Guid = guid(0x0d9658ae, 0xed45, 0x469e, 0xa61d_970ec583cab4);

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
    Draw { count: u32, instances: u32, first: u32, first_instance: u32 },
    DrawIndexed { count: u32, instances: u32, first: u32, base: i32, first_instance: u32 },
    Dispatch([u32; 3]),
    Indirect { signature: Ref<Signature>, most: u32, arguments: (Arc<Body>, u64), count: Option<(Arc<Body>, u64)> },
    CopyBytes { to: (Arc<Body>, u64), from: (Arc<Body>, u64), len: u64 },
    CopyTexture { to: Location, corner: [u32; 3], from: Location, region: Option<Region> },
    CopyAll { to: Arc<Body>, from: Arc<Body> },
    Resolve { to: (Arc<Body>, Sub), from: (Arc<Body>, Sub) },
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
    Root(usize, Ref<RootSignature>),
    Argument(usize, u32, Argument),
    /// Address, size and format.
    Indices(Option<(u64, u32, u32)>),
    /// The first slot, and address and stride of each.
    Vertices(u32, Vec<(u64, u32)>),
    Targets(Vec<Option<Arc<Descriptor>>>, Option<Arc<Descriptor>>),
    Clear { target: Arc<Descriptor>, color: [f32; 4], depth: Option<f32>, stencil: Option<u8> },
    ClearAccess { view: Arc<Descriptor>, values: [u32; 4], is_float: bool },
    BeginQuery(Ref<QueryHeap>, u32),
    EndQuery(Ref<QueryHeap>, u32),
    ResolveQueries { heap: Ref<QueryHeap>, first: u32, count: u32, to: (Arc<Body>, u64) },
    Write(u64, u32),
}

pub struct List {
    device: Back<Device>,
    kind: u32,
    /// Notes that are complete stay until the list is reset.
    commands: Mutex<Vec<Command>>,
    is_open: AtomicBool,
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
             ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<List>) (set_private::<List>) (set_private_interface::<List>) (SetName::<List>)
                (GetDevice::<List>) GetType Close Reset ClearState DrawInstanced DrawIndexedInstanced Dispatch
                CopyBufferRegion CopyTextureRegion CopyResource "CopyTiles" ResolveSubresource IASetPrimitiveTopology
                RSSetViewports RSSetScissorRects OMSetBlendFactor OMSetStencilRef SetPipelineState ResourceBarrier
                ExecuteBundle SetDescriptorHeaps (SetRootSignature::<C>) (SetRootSignature::<G>)
                (SetRootDescriptorTable::<C>) (SetRootDescriptorTable::<G>)
                (SetRoot32BitConstant::<C>) (SetRoot32BitConstant::<G>)
                (SetRoot32BitConstants::<C>) (SetRoot32BitConstants::<G>)
                (SetRootView::<C>) (SetRootView::<G>) (SetRootView::<C>) (SetRootView::<G>) (SetRootView::<C>) (SetRootView::<G>)
                IASetIndexBuffer IASetVertexBuffers SOSetTargets OMSetRenderTargets ClearDepthStencilView
                ClearRenderTargetView ClearUnorderedAccessViewUint ClearUnorderedAccessViewFloat DiscardResource
                BeginQuery EndQuery ResolveQueryData SetPredication SetMarker SetMarker EndEvent ExecuteIndirect
                "AtomicCopyBufferUINT" "AtomicCopyBufferUINT64" OMSetDepthBounds "SetSamplePositions"
                ResolveSubresourceRegion "SetViewInstanceMask" WriteBufferImmediate
            })
    }
    fn used(&self, yes: bool) {
        self.device.used(yes);
    }
}
impl List {
    pub fn commands(&self) -> MutexGuard<'_, Vec<Command>> {
        self.commands.lock().unwrap()
    }
    pub fn is_open(&self) -> bool {
        self.is_open.load(SeqCst)
    }
    fn note(&self, command: Command) {
        self.commands().push(command);
    }
}
type L = This<List>;

pub unsafe extern "win64" fn CreateCommandList(
    this: This<Device>, _nodes: u32, kind: u32, _allocator: This<Allocator>, pipeline: This<Pipeline>, id: *const Guid,
    out: *mut usize,
) -> Hresult {
    let commands = pipeline.get().map(Command::Pipeline).into_iter().collect();
    let list = List {
        device: Back::new(&this.object()), kind, commands: Mutex::new(commands), is_open: AtomicBool::new(true),
    };
    give(Ref::new(list), id, out)
}
unsafe extern "win64" fn GetType(this: L) -> u32 {
    this.kind
}
unsafe extern "win64" fn Close(this: L) -> Hresult {
    if this.is_open.swap(false, SeqCst) { S_OK } else { E_FAIL }
}
unsafe extern "win64" fn Reset(this: L, _allocator: This<Allocator>, pipeline: This<Pipeline>) -> Hresult {
    if this.is_open.swap(true, SeqCst) {
        return E_FAIL;
    }
    let mut commands = this.commands();
    let room = commands.capacity();
    let old = std::mem::replace(&mut *commands, Vec::with_capacity(room));
    commands.extend(pipeline.get().map(Command::Pipeline));
    drop(commands);
    drop(old);
    S_OK
}
unsafe extern "win64" fn ClearState(this: L, pipeline: This<Pipeline>) {
    once("clearing the state of a command list is not supported".into());
    SetPipelineState(this, pipeline);
}

// --- Drawing and computing ---

unsafe extern "win64" fn DrawInstanced(this: L, count: u32, instances: u32, first: u32, first_instance: u32) {
    this.note(Command::Draw { count, instances, first, first_instance });
}
unsafe extern "win64" fn DrawIndexedInstanced(this: L, count: u32, instances: u32, first: u32, base: i32, first_instance: u32) {
    this.note(Command::DrawIndexed { count, instances, first, base, first_instance });
}
unsafe extern "win64" fn Dispatch(this: L, x: u32, y: u32, z: u32) {
    this.note(Command::Dispatch([x, y, z]));
}
unsafe extern "win64" fn ExecuteIndirect(
    this: L, signature: This<Signature>, most: u32, arguments: This<Resource>, offset: u64, count: This<Resource>,
    count_offset: u64,
) {
    let (Some(signature), Some(arguments)) = (signature.get(), arguments.get()) else { return };
    let count = count.get().map(|c| (c.body.clone(), count_offset));
    this.note(Command::Indirect { signature, most, arguments: (arguments.body.clone(), offset), count });
}
unsafe extern "win64" fn ExecuteBundle(this: L, bundle: L) {
    if let Some(bundle) = bundle.get() {
        this.note(Command::Bundle(bundle));
    }
}

// --- Copying ---

unsafe extern "win64" fn CopyBufferRegion(
    this: L, to: This<Resource>, to_offset: u64, from: This<Resource>, from_offset: u64, len: u64,
) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    this.note(Command::CopyBytes { to: (to.body.clone(), to_offset), from: (from.body.clone(), from_offset), len });
}
/// D3D12_TEXTURE_COPY_LOCATION. A number of a part shares its place with the footprint.
#[repr(C)]
struct LocationDesc {
    resource: This<Resource>,
    kind: u32,
    footprint: Footprint,
}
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
    this.note(Command::CopyTexture { to, corner: [x, y, z], from, region: region.as_ref().copied() });
}
unsafe extern "win64" fn CopyResource(this: L, to: This<Resource>, from: This<Resource>) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    this.note(Command::CopyAll { to: to.body.clone(), from: from.body.clone() });
}
unsafe extern "win64" fn ResolveSubresource(
    this: L, to: This<Resource>, to_sub: u32, from: This<Resource>, from_sub: u32, _format: u32,
) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    let (Some(a), Some(b)) = (to.body.desc(), from.body.desc()) else { return };
    let (a, b) = (Sub::of(a, to_sub), Sub::of(b, from_sub));
    this.note(Command::Resolve { to: (to.body.clone(), a), from: (from.body.clone(), b) });
}
unsafe extern "win64" fn ResolveSubresourceRegion(
    this: L, to: This<Resource>, to_sub: u32, _x: u32, _y: u32, from: This<Resource>, from_sub: u32, region: usize,
    format: u32, _mode: u32,
) {
    if region != 0 {
        once("resolving a part of a texture resolves all of it".into());
    }
    ResolveSubresource(this, to, to_sub, from, from_sub, format);
}
/// D3D12_WRITEBUFFERIMMEDIATE_PARAMETER
#[repr(C)]
struct Immediate {
    address: u64,
    value: u32,
}
unsafe extern "win64" fn WriteBufferImmediate(this: L, count: u32, all: *const Immediate, _modes: *const u32) {
    for i in 0..count as usize {
        let one = &*all.add(i);
        this.note(Command::Write(one.address, one.value));
    }
}

// --- What drawing depends on ---

unsafe extern "win64" fn IASetPrimitiveTopology(this: L, topology: u32) {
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
unsafe extern "win64" fn OMSetDepthBounds(_this: L, near: f32, far: f32) {
    if (near, far) != (0.0, 1.0) {
        once("depth bounds are not supported".into());
    }
}
unsafe extern "win64" fn SetPipelineState(this: L, pipeline: This<Pipeline>) {
    if let Some(pipeline) = pipeline.get() {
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
unsafe extern "win64" fn IASetIndexBuffer(this: L, view: *const IndexView) {
    this.note(Command::Indices(view.as_ref().map(|v| (v.address, v.size, v.format))));
}
/// D3D12_VERTEX_BUFFER_VIEW
#[repr(C)]
#[derive(Clone, Copy)]
struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}
unsafe extern "win64" fn IASetVertexBuffers(this: L, start: u32, count: u32, views: *const VertexView) {
    let views = if views.is_null() {
        vec![(0, 0); count as usize]
    } else {
        std::slice::from_raw_parts(views, count as usize).iter().map(|v| (v.address, v.stride)).collect()
    };
    this.note(Command::Vertices(start, views));
}
unsafe extern "win64" fn SOSetTargets(_this: L, count: u32, _start: u32, views: *const [u64; 3]) {
    if !views.is_null() && numbers(views, count).iter().any(|v| v[0] != 0) {
        once("writing vertices to buffers is not supported".into());
    }
}
unsafe extern "win64" fn SetPredication(_this: L, buffer: usize, _offset: u64, _operation: u32) {
    if buffer != 0 {
        once("predication is not supported, so everything is drawn".into());
    }
}

// --- Arguments for shaders ---

/// Handles are addresses, so only shaders that choose descriptors themselves need the heaps.
unsafe extern "win64" fn SetDescriptorHeaps(this: L, count: u32, heaps: *const This<DescriptorHeap>) {
    this.note(Command::Heaps(list(heaps, count).into_iter().flatten().collect()));
}
unsafe extern "win64" fn SetRootSignature<const W: usize>(this: L, signature: This<RootSignature>) {
    if let Some(signature) = signature.get() {
        this.note(Command::Root(W, signature));
    }
}
unsafe extern "win64" fn SetRootDescriptorTable<const W: usize>(this: L, parameter: u32, first: usize) {
    this.note(Command::Argument(W, parameter, Argument::Table(first)));
}
unsafe extern "win64" fn SetRoot32BitConstant<const W: usize>(this: L, parameter: u32, value: u32, offset: u32) {
    this.note(Command::Argument(W, parameter, Argument::Numbers(offset, vec![value])));
}
unsafe extern "win64" fn SetRoot32BitConstants<const W: usize>(
    this: L, parameter: u32, count: u32, values: *const u32, offset: u32,
) {
    this.note(Command::Argument(W, parameter, Argument::Numbers(offset, numbers(values, count))));
}
/// For constants, shader resources and unordered access.
unsafe extern "win64" fn SetRootView<const W: usize>(this: L, parameter: u32, address: u64) {
    this.note(Command::Argument(W, parameter, Argument::Address(address)));
}

// --- Targets ---

unsafe extern "win64" fn OMSetRenderTargets(this: L, count: u32, targets: *const usize, is_range: i32, depth: *const usize) {
    let handle = |i: usize| if is_range != 0 { *targets + i * super::descriptors::STEP } else { *targets.add(i) };
    let targets = (0..count as usize).map(|i| read(handle(i))).collect();
    this.note(Command::Targets(targets, depth.as_ref().and_then(|d| read(*d))));
}
unsafe fn covers_all(target: &Descriptor, count: u32, rects: *const [i32; 4]) -> bool {
    let Some(t) = &target.target else { return false };
    let is_whole = |r: &[i32; 4]| r[0] <= 0 && r[1] <= 0 && r[2] >= t.size.0 as i32 && r[3] >= t.size.1 as i32;
    count == 0 || rects.is_null() || std::slice::from_raw_parts(rects, count as usize).iter().any(is_whole)
}
unsafe fn clear(
    this: L, handle: usize, color: [f32; 4], depth: Option<f32>, stencil: Option<u8>, count: u32, rects: *const [i32; 4],
) {
    let Some(target) = read(handle) else { return };
    if !covers_all(&target, count, rects) {
        return once("clearing a part of a target is not supported".into());
    }
    this.note(Command::Clear { target, color, depth, stencil });
}
unsafe extern "win64" fn ClearRenderTargetView(this: L, handle: usize, color: *const [f32; 4], count: u32, rects: *const [i32; 4]) {
    clear(this, handle, *color, None, None, count, rects);
}
unsafe extern "win64" fn ClearDepthStencilView(
    this: L, handle: usize, flags: u32, depth: f32, stencil: u8, count: u32, rects: *const [i32; 4],
) {
    let (depth, stencil) = ((flags & 1 != 0).then_some(depth), (flags & 2 != 0).then_some(stencil));
    clear(this, handle, [0.0; 4], depth, stencil, count, rects);
}
unsafe fn clear_access(this: L, handle: usize, values: *const [u32; 4], is_float: bool) {
    if let Some(view) = read(handle) {
        this.note(Command::ClearAccess { view, values: *values, is_float });
    }
}
unsafe extern "win64" fn ClearUnorderedAccessViewUint(
    this: L, _gpu: usize, handle: usize, _resource: usize, values: *const [u32; 4], _count: u32, _rects: usize,
) {
    clear_access(this, handle, values, false);
}
unsafe extern "win64" fn ClearUnorderedAccessViewFloat(
    this: L, _gpu: usize, handle: usize, _resource: usize, values: *const [u32; 4], _count: u32, _rects: usize,
) {
    clear_access(this, handle, values, true);
}
unsafe extern "win64" fn DiscardResource(_this: L, _resource: usize, _region: usize) {}

/// D3D12_RESOURCE_BARRIER, for transitions and for unordered access.
#[repr(C)]
struct Barrier {
    kind: u32,
    flags: u32,
    resource: This<Resource>,
    sub: u32,
    before: u32,
    after: u32,
}
/// Metal keeps the order of commands by itself. Only drawing in one pass needs help.
unsafe extern "win64" fn ResourceBarrier(this: L, count: u32, barriers: *const Barrier) {
    const TRANSITION: u32 = 0;
    const ALIASING: u32 = 1;
    const BEGIN_ONLY: u32 = 1;
    const ACCESS: u32 = 8;
    const TARGET: u32 = 4 | 0x10;
    let mut ends_writes = false;
    for i in 0..count as usize {
        let b = &*barriers.add(i);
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
        self.device.used(yes);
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
        self.device.used(yes);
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
}
pub struct Signature {
    device: Back<Device>,
    pub kind: Indirect,
    /// The distance between two commands.
    pub stride: u32,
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
        self.device.used(yes);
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
pub unsafe extern "win64" fn CreateCommandSignature(
    this: This<Device>, desc: *const SignatureDesc, _root: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() || (*desc).count == 0 || (*desc).arguments.is_null() {
        return E_INVALIDARG;
    }
    let desc = &*desc;
    let kind = match (desc.count, (*desc.arguments)[0]) {
        (1, 0) => Indirect::Draw,
        (1, 1) => Indirect::DrawIndexed,
        (1, 2) => Indirect::Dispatch,
        _ => {
            once("indirect commands that also change arguments are not supported".into());
            return E_NOTIMPL;
        }
    };
    give(Ref::new(Signature { device: Back::new(&this.object()), kind, stride: desc.stride }), id, out)
}
