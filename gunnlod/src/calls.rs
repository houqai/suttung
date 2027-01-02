//! The methods of ID3D11DeviceContext, for the immediate context that does everything at once
//! and the deferred ones that only record, and the playback of their command lists.
use crate::commands::{Command, CommandList};
use crate::com::*;
use crate::context::*;
use crate::device::{GetMultithreadProtected, Nothing, Owner, SetMultithreadProtected, ID3D11_MULTITHREAD};
use crate::metal::Pool;
use crate::resource::*;
use crate::state::*;
use narrow::List;

pub mod blocks;
pub mod ten;

const ID3D11_DEVICE_CONTEXT: Guid = guid(0xc0bfa96c, 0xe089, 0x44fb, 0x8eaf_26f8796190da);
const ID3D11_DEVICE_CONTEXT1: Guid = guid(0xbb2c6faa, 0xb5fb, 0x4082, 0x8e6b_388b8cfa90e1);

const VS: usize = VERTEX;
const PS: usize = PIXEL;
const GS: usize = 2;
const HS: usize = 3;
const DS: usize = 4;
const CS: usize = COMPUTE;

impl HasOwner for Context {
    fn owner(&self) -> &crate::device::Owner {
        &self.owner
    }
}
impl Class for Context {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Context, "ID3D11DeviceContext";
            [ID3D11_DEVICE_CONTEXT, ID3D11_DEVICE_CONTEXT1, ID3D11_DEVICE_CHILD] {
                (get_device::<Context>) (get_private::<Context>) (set_private::<Context>) (set_private_interface::<Context>)
                (SetConstantBuffers::<VS>) (SetShaderResources::<PS>) (SetShader::<PS>) (SetSamplers::<PS>) (SetShader::<VS>)
                DrawIndexed Draw Map Unmap (SetConstantBuffers::<PS>)
                IASetInputLayout IASetVertexBuffers IASetIndexBuffer DrawIndexedInstanced DrawInstanced
                (SetConstantBuffers::<GS>) (SetShader::<GS>) IASetPrimitiveTopology (SetShaderResources::<VS>) (SetSamplers::<VS>)
                Begin End GetData SetPredication (SetShaderResources::<GS>) (SetSamplers::<GS>)
                OMSetRenderTargets OMSetRenderTargetsAndUnorderedAccessViews OMSetBlendState OMSetDepthStencilState
                SOSetTargets DrawAuto DrawIndexedInstancedIndirect DrawInstancedIndirect Dispatch DispatchIndirect
                RSSetState RSSetViewports RSSetScissorRects CopySubresourceRegion CopyResource UpdateSubresource
                CopyStructureCount ClearRenderTargetView ClearUnorderedAccessViewUint ClearUnorderedAccessViewFloat
                ClearDepthStencilView GenerateMips SetResourceMinLOD GetResourceMinLOD ResolveSubresource ExecuteCommandList
                (SetShaderResources::<HS>) (SetShader::<HS>) (SetSamplers::<HS>) (SetConstantBuffers::<HS>)
                (SetShaderResources::<DS>) (SetShader::<DS>) (SetSamplers::<DS>) (SetConstantBuffers::<DS>)
                (SetShaderResources::<CS>) CSSetUnorderedAccessViews (SetShader::<CS>) (SetSamplers::<CS>) (SetConstantBuffers::<CS>)
                (GetConstantBuffers::<VS>) (GetShaderResources::<PS>) (GetShader::<PS>) (GetSamplers::<PS>) (GetShader::<VS>)
                (GetConstantBuffers::<PS>) IAGetInputLayout IAGetVertexBuffers IAGetIndexBuffer
                (GetConstantBuffers::<GS>) (GetShader::<GS>) IAGetPrimitiveTopology (GetShaderResources::<VS>) (GetSamplers::<VS>)
                GetPredication (GetShaderResources::<GS>) (GetSamplers::<GS>)
                OMGetRenderTargets OMGetRenderTargetsAndUnorderedAccessViews OMGetBlendState OMGetDepthStencilState
                SOGetTargets RSGetState RSGetViewports RSGetScissorRects
                (GetShaderResources::<HS>) (GetShader::<HS>) (GetSamplers::<HS>) (GetConstantBuffers::<HS>)
                (GetShaderResources::<DS>) (GetShader::<DS>) (GetSamplers::<DS>) (GetConstantBuffers::<DS>)
                (GetShaderResources::<CS>) CSGetUnorderedAccessViews (GetShader::<CS>) (GetSamplers::<CS>) (GetConstantBuffers::<CS>)
                ClearState Flush GetContextType GetContextFlags FinishCommandList
                CopySubresourceRegion1 UpdateSubresource1 Discard Discard
                (SetConstantBuffers1::<VS>) (SetConstantBuffers1::<HS>) (SetConstantBuffers1::<DS>)
                (SetConstantBuffers1::<GS>) (SetConstantBuffers1::<PS>) (SetConstantBuffers1::<CS>)
                (GetConstantBuffers1::<VS>) (GetConstantBuffers1::<HS>) (GetConstantBuffers1::<DS>)
                (GetConstantBuffers1::<GS>) (GetConstantBuffers1::<PS>) (GetConstantBuffers1::<CS>)
                "SwapDeviceContextState" ClearView DiscardView1
            }
            [ID3D11_MULTITHREAD] {
                (Nothing::<Context>) (Nothing::<Context>) (SetMultithreadProtected::<Context>)
                (GetMultithreadProtected::<Context>)
            })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
type C = This<Context>;

/// Objects that were bound before. They are let go without the lock. Games bind thousands of things in each frame,
/// mostly one or two at once, so the first ones need no memory of their own.
struct Old<T: Class> {
    first: [Option<Ref<T>>; 4],
    more: Vec<Ref<T>>,
    len: usize,
}
impl<T: Class> Old<T> {
    fn add(&mut self, object: Option<Ref<T>>) {
        match self.first.get_mut(self.len) {
            Some(place) => *place = object,
            None => self.more.extend(object),
        }
        self.len += 1;
    }
    fn is_empty(&self) -> bool {
        self.len == 0
    }
}
/// Replaces a part of a list. Too many are ignored. Returns those that were replaced by something else: programs
/// often bind what is already there.
unsafe fn replace<T: Class>(slots: &mut [Option<Ref<T>>], start: u32, count: u32, new: narrow::List<This<T>>) -> Old<T> {
    let mut old = Old { first: [const { None }; 4], more: Vec::new(), len: 0 };
    for (i, slot) in slots.iter_mut().skip(start as usize).take(count as usize).enumerate() {
        let new = if new.is_null() { None } else { Some(new.get(i)) };
        if slot.as_ref().is_some_and(|s| new.is_some_and(|n| n.is(s))) {
            continue;
        }
        let new = new.and_then(This::get);
        if slot.is_some() || new.is_some() {
            old.add(std::mem::replace(slot, new));
        }
    }
    old
}
/// Replaces one object. Returns the old one, and whether there was another one.
fn replace_one<T: Class>(slot: &mut Option<Ref<T>>, new: This<T>) -> (Option<Ref<T>>, bool) {
    if slot.as_ref().is_some_and(|s| new.is(s)) {
        return (None, false);
    }
    let old = std::mem::replace(slot, new.get());
    let is_new = old.is_some() || slot.is_some();
    (old, is_new)
}
/// Hands out references to a part of a list.
unsafe fn give_all<T: Class>(slots: &[Option<Ref<T>>], start: u32, count: u32, out: List<usize>) {
    if out.is_null() {
        return;
    }
    for i in 0..count as usize {
        out.set(i, slots.get(start as usize + i).and_then(Option::as_ref).map_or(0, Ref::give));
    }
}
unsafe fn give_one<T: Class>(slot: &Option<Ref<T>>, out: *mut usize) {
    if !out.is_null() {
        *out = slot.as_ref().map_or(0, Ref::give);
    }
}

// --- What all kinds of shaders have ---

unsafe extern "win64" fn SetShader<const S: usize>(this: C, shader: This<Shader>, _instances: usize, _count: u32) {
    let mut state = this.lock();
    let (old, is_new) = replace_one(&mut state.bound.stages[S].shader, shader);
    if is_new {
        state.changed |= changed::PIPELINE | changed::stage(S);
    }
    if state.is_deferred() {
        let shader = state.bound.stages[S].shader.clone();
        state.record(Command::Shader(S, shader));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn GetShader<const S: usize>(this: C, out: *mut usize, _instances: usize, count: *mut u32) {
    if !count.is_null() {
        *count = 0;
    }
    give_one(&this.lock().bound.stages[S].shader, out);
}
unsafe extern "win64" fn SetShaderResources<const S: usize>(this: C, start: u32, count: u32, views: narrow::List<This<View>>) {
    let mut state = this.lock();
    let old = replace(&mut state.bound.stages[S].views, start, count, views);
    if !old.is_empty() {
        state.changed |= changed::stage(S);
    }
    if state.is_deferred() {
        let views = state.bound.stages[S].views.iter().skip(start as usize).take(count as usize).cloned().collect();
        state.record(Command::Views(S, start, views));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn GetShaderResources<const S: usize>(this: C, start: u32, count: u32, out: List<usize>) {
    give_all(&this.lock().bound.stages[S].views, start, count, out);
}
unsafe extern "win64" fn SetSamplers<const S: usize>(this: C, start: u32, count: u32, samplers: narrow::List<This<Sampler>>) {
    let mut state = this.lock();
    let old = replace(&mut state.bound.stages[S].samplers, start, count, samplers);
    if !old.is_empty() {
        state.changed |= changed::stage(S);
    }
    if state.is_deferred() {
        let samplers = state.bound.stages[S].samplers.iter().skip(start as usize).take(count as usize).cloned().collect();
        state.record(Command::Samplers(S, start, samplers));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn GetSamplers<const S: usize>(this: C, start: u32, count: u32, out: List<usize>) {
    give_all(&this.lock().bound.stages[S].samplers, start, count, out);
}
unsafe extern "win64" fn SetConstantBuffers<const S: usize>(this: C, start: u32, count: u32, buffers: narrow::List<This<Resource>>) {
    SetConstantBuffers1::<S>(this, start, count, buffers, std::ptr::null(), std::ptr::null());
}
unsafe extern "win64" fn SetConstantBuffers1<const S: usize>(
    this: C, start: u32, count: u32, buffers: narrow::List<This<Resource>>, first: *const u32, len: *const u32,
) {
    const ALL: u32 = 4096;
    let number = |p: *const u32, i: usize, default: u32| if p.is_null() { default } else { *p.add(i) };
    // The old ones, which must be let go without the lock.
    let mut old = [const { None::<Constants> }; 14];
    let mut state = this.lock();
    let slots = state.bound.stages[S].constants.iter_mut().skip(start as usize).take(count as usize);
    let mut is_new = false;
    for (i, (slot, old)) in slots.zip(&mut old).enumerate() {
        let buffer = if buffers.is_null() { None } else { Some(buffers.get(i)) };
        let (first, count) = (number(first, i, 0), number(len, i, ALL));
        match (slot.as_mut(), buffer) {
            // Programs often only move on in the same buffer.
            (Some(c), Some(buffer)) if buffer.is(&c.buffer) => {
                is_new |= (c.first, c.count) != (first, count);
                (c.first, c.count) = (first, count);
            }
            _ => {
                is_new = true;
                *old = std::mem::replace(slot, buffer.and_then(This::get).map(|buffer| Constants { buffer, first, count }));
            }
        }
    }
    if is_new {
        state.changed |= changed::constants(S);
    }
    if state.is_deferred() {
        let values = state.bound.stages[S].constants.iter().skip(start as usize).take(count as usize).cloned().collect();
        state.record(Command::Constants(S, start, values));
    }
    drop(state);
}
unsafe extern "win64" fn GetConstantBuffers<const S: usize>(this: C, start: u32, count: u32, out: List<usize>) {
    GetConstantBuffers1::<S>(this, start, count, out, std::ptr::null_mut(), std::ptr::null_mut());
}
unsafe extern "win64" fn GetConstantBuffers1<const S: usize>(
    this: C, start: u32, count: u32, out: List<usize>, first: *mut u32, len: *mut u32,
) {
    let state = this.lock();
    for i in 0..count as usize {
        let c = state.bound.stages[S].constants.get(start as usize + i).and_then(Option::as_ref);
        if !out.is_null() {
            out.set(i, c.map_or(0, |c| c.buffer.give()));
        }
        if !first.is_null() {
            *first.add(i) = c.map_or(0, |c| c.first);
        }
        if !len.is_null() {
            *len.add(i) = c.map_or(0, |c| c.count);
        }
    }
}

// --- Vertices ---

unsafe extern "win64" fn IASetInputLayout(this: C, layout: This<InputLayout>) {
    let mut state = this.lock();
    let (old, is_new) = replace_one(&mut state.bound.layout, layout);
    if is_new {
        state.changed |= changed::PIPELINE | changed::VERTICES;
    }
    if state.is_deferred() {
        let layout = state.bound.layout.clone();
        state.record(Command::Layout(layout));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn IAGetInputLayout(this: C, out: *mut usize) {
    give_one(&this.lock().bound.layout, out);
}
unsafe extern "win64" fn IASetVertexBuffers(
    this: C, start: u32, count: u32, buffers: narrow::List<This<Resource>>, strides: *const u32, offsets: *const u32,
) {
    let mut old = [const { None::<VertexBuffer> }; VERTEX_BUFFERS];
    let mut state = this.lock();
    let mut what = 0;
    let slots = state.bound.vertices.iter_mut().skip(start as usize).take(count as usize);
    for (i, (slot, old)) in slots.zip(&mut old).enumerate() {
        let new = if buffers.is_null() { None } else { buffers.get(i).get() };
        let new = new.map(|buffer| VertexBuffer { buffer, stride: *strides.add(i), offset: *offsets.add(i) });
        let is_same = match (&*slot, &new) {
            (Some(a), Some(b)) => a.buffer == b.buffer && (a.stride, a.offset) == (b.stride, b.offset),
            (None, None) => true,
            _ => false,
        };
        // Some programs set everything for each draw.
        if is_same {
            *old = new;
            continue;
        }
        if slot.as_ref().map(|v| v.stride) != new.as_ref().map(|v| v.stride) {
            what |= changed::PIPELINE;
        }
        what |= changed::VERTICES;
        *old = std::mem::replace(slot, new);
    }
    state.changed |= what;
    if state.is_deferred() {
        let values = state.bound.vertices.iter().skip(start as usize).take(count as usize).cloned().collect();
        state.record(Command::VertexBuffers(start, values));
    }
    drop(state);
}
unsafe extern "win64" fn IAGetVertexBuffers(this: C, start: u32, count: u32, out: List<usize>, strides: *mut u32, offsets: *mut u32) {
    let state = this.lock();
    for i in 0..count as usize {
        let v = state.bound.vertices.get(start as usize + i).and_then(Option::as_ref);
        if !out.is_null() {
            out.set(i, v.map_or(0, |v| v.buffer.give()));
        }
        if !strides.is_null() {
            *strides.add(i) = v.map_or(0, |v| v.stride);
        }
        if !offsets.is_null() {
            *offsets.add(i) = v.map_or(0, |v| v.offset);
        }
    }
}
unsafe extern "win64" fn IASetIndexBuffer(this: C, buffer: This<Resource>, format: u32, offset: u32) {
    let mut state = this.change_only(0);
    let old = std::mem::replace(&mut state.bound.indices, buffer.get().map(|b| (b, format, offset)));
    if state.is_deferred() {
        let indices = state.bound.indices.clone();
        state.record(Command::IndexBuffer(indices));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn IAGetIndexBuffer(this: C, out: *mut usize, format: *mut u32, offset: *mut u32) {
    let state = this.lock();
    let indices = state.bound.indices.as_ref();
    if !out.is_null() {
        *out = indices.map_or(0, |i| i.0.give());
    }
    if !format.is_null() {
        *format = indices.map_or(0, |i| i.1);
    }
    if !offset.is_null() {
        *offset = indices.map_or(0, |i| i.2);
    }
}
unsafe extern "win64" fn IASetPrimitiveTopology(this: C, topology: u32) {
    let mut state = this.lock();
    if state.bound.topology != topology {
        state.changed |= changed::PIPELINE;
        state.bound.topology = topology;
    }
    if state.is_deferred() {
        state.record(Command::Topology(topology));
    }
}
unsafe extern "win64" fn IAGetPrimitiveTopology(this: C, out: *mut u32) {
    *out = this.lock().bound.topology;
}
unsafe extern "win64" fn SOSetTargets(this: C, count: u32, buffers: List<This<Resource>>, offsets: *const u32) {
    let mut state = this.lock();
    let mut targets: [Option<StreamTarget>; 4] = std::array::from_fn(|_| None);
    for (i, buffer) in list(buffers, count.min(4)).into_iter().enumerate() {
        let Some(buffer) = buffer else { continue };
        let offset = if offsets.is_null() { 0 } else { *offsets.add(i) };
        targets[i] = Some(StreamTarget { buffer, offset, vertices: 0 });
    }
    if state.is_deferred() {
        state.bound.stream_targets = targets.clone();
        state.record(Command::StreamTargets(targets));
    } else {
        bind_streams(&mut state, targets);
    }
}
fn bind_streams(state: &mut State, mut targets: [Option<StreamTarget>; 4]) {
    // Resolve append at playback time because earlier draws in this list may advance the cursor.
    for target in targets.iter_mut().flatten() {
        let mut cursor = target.buffer.stream_cursor.lock().unwrap();
        if target.offset == u32::MAX {
            (target.offset, target.vertices) = *cursor;
        } else {
            *cursor = (target.offset, 0);
            state.bound.stream_vertices = 0;
        }
    }
    state.bound.stream_targets = targets;
}
unsafe extern "win64" fn SOGetTargets(this: C, count: u32, out: List<usize>) {
    if !out.is_null() {
        let state = this.lock();
        for i in 0..count as usize {
            let target = state.bound.stream_targets.get(i).and_then(Option::as_ref);
            out.set(i, target.map_or(0, |target| target.buffer.give()));
        }
    }
}

// --- Drawing ---

unsafe extern "win64" fn Draw(this: C, count: u32, first: u32) {
    let _pool = Pool::new();
    this.lock().draw(count, first, 1, 0);
}
unsafe extern "win64" fn DrawInstanced(this: C, count: u32, instances: u32, first: u32, first_instance: u32) {
    let _pool = Pool::new();
    this.lock().draw(count, first, instances, first_instance);
}
unsafe extern "win64" fn DrawAuto(this: C) {
    let _pool = Pool::new();
    this.lock().draw_auto();
}
unsafe extern "win64" fn DrawIndexed(this: C, count: u32, first: u32, base: i32) {
    let _pool = Pool::new();
    this.lock().draw_indexed(count, first, base, 1, 0);
}
unsafe extern "win64" fn DrawIndexedInstanced(this: C, count: u32, instances: u32, first: u32, base: i32, first_instance: u32) {
    let _pool = Pool::new();
    this.lock().draw_indexed(count, first, base, instances, first_instance);
}
unsafe extern "win64" fn DrawInstancedIndirect(this: C, arguments: This<Resource>, at: u32) {
    let _pool = Pool::new();
    if let Some(arguments) = arguments.get() {
        this.lock().draw_indirect(&arguments, at, false);
    }
}
unsafe extern "win64" fn DrawIndexedInstancedIndirect(this: C, arguments: This<Resource>, at: u32) {
    let _pool = Pool::new();
    if let Some(arguments) = arguments.get() {
        this.lock().draw_indirect(&arguments, at, true);
    }
}
unsafe extern "win64" fn Dispatch(this: C, x: u32, y: u32, z: u32) {
    let _pool = Pool::new();
    this.lock().dispatch(x, y, z);
}
unsafe extern "win64" fn DispatchIndirect(this: C, arguments: This<Resource>, at: u32) {
    let _pool = Pool::new();
    if let Some(arguments) = arguments.get() {
        this.lock().dispatch_indirect(&arguments, at);
    }
}

// --- Targets ---

const KEEP: u32 = u32::MAX;

impl State {
    /// Returns the old ones, which must be let go without the lock.
    pub(crate) fn set_targets(&mut self, targets: Vec<Option<Ref<View>>>, depth: Option<Ref<View>>) -> Vec<Option<Ref<View>>> {
        let mut old: Vec<Option<Ref<View>>> = Vec::new();
        let mut targets = targets.into_iter();
        let mut changed = false;
        for slot in &mut self.bound.targets {
            let new = targets.next().flatten();
            changed |= *slot != new;
            old.push(std::mem::replace(slot, new));
        }
        changed |= self.bound.depth_target != depth;
        old.push(std::mem::replace(&mut self.bound.depth_target, depth));
        if changed {
            self.targets_change();
        }
        old
    }
}
/// Counters start with the given numbers, or go on if the number is -1.
unsafe fn start_counters(context: &Context, views: &[Option<Ref<View>>], counts: *const u32) {
    if counts.is_null() {
        return;
    }
    for (i, view) in views.iter().enumerate() {
        let (Some(view), count) = (view, *counts.add(i)) else { continue };
        let mut counter = view.counter.lock().unwrap();
        if counter.is_none() || count == KEEP {
            continue;
        }
        if let Some(new) = context.gpu.allocate(4) {
            (new.contents() as *mut u32).write(count);
            *counter = Some(new);
        }
    }
}
unsafe extern "win64" fn OMSetRenderTargets(this: C, count: u32, targets: narrow::List<This<View>>, depth: This<View>) {
    let mut state = this.lock();
    let is_bound = |slot: &Option<Ref<View>>, new: This<View>| match slot {
        Some(slot) => new.is(slot),
        None => new.get().is_none(),
    };
    let count = count.min(8);
    let is_same = !state.is_deferred()
        && state.bound.uavs[0].iter().all(Option::is_none)
        && is_bound(&state.bound.depth_target, depth)
        && state.bound.targets.iter().enumerate().all(|(i, slot)| {
            if i < count as usize && !targets.is_null() { is_bound(slot, targets.get(i)) } else { slot.is_none() }
        });
    if is_same {
        return;
    }
    state.changed = changed::ALL;
    let targets = list(targets, count);
    let old = state.set_targets(targets, depth.get());
    let old_uavs = std::mem::take(&mut state.bound.uavs[0]);
    if state.is_deferred() {
        let (targets, depth) = (state.bound.targets.clone(), state.bound.depth_target.clone());
        state.record(Command::Targets(targets, depth));
        state.record(Command::Uavs(0, 0, vec![None; TARGETS]));
    }
    drop(state);
    drop((old, old_uavs));
}
unsafe extern "win64" fn OMSetRenderTargetsAndUnorderedAccessViews(
    this: C, count: u32, targets: narrow::List<This<View>>, depth: This<View>, start: u32, uav_count: u32, uavs: narrow::List<This<View>>,
    counts: *const u32,
) {
    let mut old = Vec::new();
    if count != KEEP {
        let targets = list(targets, count.min(8));
        let mut state = this.change();
        old = state.set_targets(targets, depth.get());
        if state.is_deferred() {
            let (targets, depth) = (state.bound.targets.clone(), state.bound.depth_target.clone());
            state.record(Command::Targets(targets, depth));
        }
    }
    if uav_count != KEEP {
        let mut new = list(uavs, uav_count.min(8));
        let mut state = this.change();
        if state.is_deferred() {
            if !counts.is_null() {
                let initial: Vec<u32> = (0..new.len()).map(|i| *counts.add(i)).collect();
                state.record(Command::Counters(new.clone(), initial));
            }
            state.record(Command::Uavs(0, start, new.clone()));
        } else {
            start_counters(&this, &new, counts);
        }
        let mut all: [Option<Ref<View>>; TARGETS] = [const { None }; TARGETS];
        for (slot, new) in all.iter_mut().skip(start as usize).zip(&mut new) {
            *slot = new.take();
        }
        std::mem::swap(&mut state.bound.uavs[0], &mut all);
        drop(state);
        old.extend(all);
    }
    drop(old);
}
unsafe extern "win64" fn OMGetRenderTargets(this: C, count: u32, targets: List<usize>, depth: *mut usize) {
    let state = this.lock();
    give_all(&state.bound.targets, 0, count, targets);
    give_one(&state.bound.depth_target, depth);
}
unsafe extern "win64" fn OMGetRenderTargetsAndUnorderedAccessViews(
    this: C, count: u32, targets: List<usize>, depth: *mut usize, start: u32, uav_count: u32, uavs: List<usize>,
) {
    OMGetRenderTargets(this, count, targets, depth);
    give_all(&this.lock().bound.uavs[0], start, uav_count, uavs);
}
unsafe extern "win64" fn CSSetUnorderedAccessViews(this: C, start: u32, count: u32, uavs: narrow::List<This<View>>, counts: *const u32) {
    let values = list(uavs, count.min(8));
    // These are not for drawing, and a dispatch looks at everything anyway.
    let mut state = this.lock();
    if state.is_deferred() {
        if !counts.is_null() {
            let initial: Vec<u32> = (0..values.len()).map(|i| *counts.add(i)).collect();
            state.record(Command::Counters(values.clone(), initial));
        }
        state.record(Command::Uavs(1, start, values.clone()));
        for (slot, value) in state.bound.uavs[1].iter_mut().skip(start as usize).zip(values) {
            *slot = value;
        }
        return;
    }
    start_counters(&this, &values, counts);
    let old = replace(&mut state.bound.uavs[1], start, count, uavs);
    drop(state);
    drop(old);
}
unsafe extern "win64" fn CSGetUnorderedAccessViews(this: C, start: u32, count: u32, out: List<usize>) {
    give_all(&this.lock().bound.uavs[1], start, count, out);
}
unsafe extern "win64" fn OMSetBlendState(this: C, blend: This<Blend>, factor: *const [f32; 4], mask: u32) {
    let mut state = this.lock();
    let factor = if factor.is_null() { [1.0; 4] } else { *factor };
    if state.bound.blend_factor != factor {
        state.bound.blend_factor = factor;
        state.changed |= changed::FIXED;
    }
    let is_dual = |s: &State| s.bound.blend.as_ref().is_some_and(|b| b.dual_source);
    let was_dual = is_dual(&state);
    let (old, is_new) = replace_one(&mut state.bound.blend, blend);
    if is_new {
        state.changed |= changed::PIPELINE;
    }
    // Only these make another variant of the pixel shader.
    if state.bound.sample_mask != mask || was_dual != is_dual(&state) {
        state.bound.sample_mask = mask;
        state.changed |= changed::PIPELINE | changed::stage(PIXEL);
    }
    if state.is_deferred() {
        let blend = state.bound.blend.clone();
        state.record(Command::Blend(blend, factor, mask));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn OMGetBlendState(this: C, out: *mut usize, factor: *mut [f32; 4], mask: *mut u32) {
    let state = this.lock();
    give_one(&state.bound.blend, out);
    if !factor.is_null() {
        *factor = state.bound.blend_factor;
    }
    if !mask.is_null() {
        *mask = state.bound.sample_mask;
    }
}
unsafe extern "win64" fn OMSetDepthStencilState(this: C, depth: This<Depth>, reference: u32) {
    let mut state = this.lock();
    let (old, is_new) = replace_one(&mut state.bound.depth, depth);
    if is_new || state.bound.stencil_reference != reference & 255 {
        state.bound.stencil_reference = reference & 255;
        state.changed |= changed::FIXED;
    }
    if state.is_deferred() {
        let depth = state.bound.depth.clone();
        state.record(Command::DepthState(depth, reference & 255));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn OMGetDepthStencilState(this: C, out: *mut usize, reference: *mut u32) {
    let state = this.lock();
    give_one(&state.bound.depth, out);
    if !reference.is_null() {
        *reference = state.bound.stencil_reference;
    }
}

// --- Rasterizer ---

unsafe extern "win64" fn RSSetState(this: C, raster: This<Raster>) {
    let mut state = this.lock();
    let (old, is_new) = replace_one(&mut state.bound.raster, raster);
    if is_new {
        state.changed |= changed::FIXED;
    }
    if state.is_deferred() {
        let raster = state.bound.raster.clone();
        state.record(Command::Raster(raster));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn RSGetState(this: C, out: *mut usize) {
    give_one(&this.lock().bound.raster, out);
}
/// Metal has no more viewports than Direct3D. Returns whether they are others than before.
unsafe fn copy_in<T: Copy + PartialEq>(to: &mut Vec<T>, p: *const T, count: u32) -> bool {
    let new = if p.is_null() { &[] } else { std::slice::from_raw_parts(p, count.min(16) as usize) };
    if to == new {
        return false;
    }
    to.clear();
    to.extend_from_slice(new);
    true
}
unsafe fn copy_out<T: Copy>(from: &[T], count: *mut u32, out: *mut T, empty: T) {
    if out.is_null() {
        *count = from.len() as u32;
        return;
    }
    for i in 0..*count as usize {
        *out.add(i) = from.get(i).copied().unwrap_or(empty);
    }
    *count = (*count).min(from.len() as u32);
}
unsafe extern "win64" fn RSSetViewports(this: C, count: u32, viewports: *const [f32; 6]) {
    let mut state = this.lock();
    if copy_in(&mut state.bound.viewports, viewports, count) {
        state.changed |= changed::FIXED;
    }
    if state.is_deferred() {
        let viewports = state.bound.viewports.clone();
        state.record(Command::Viewports(viewports));
    }
}
unsafe extern "win64" fn RSGetViewports(this: C, count: *mut u32, out: *mut [f32; 6]) {
    copy_out(&this.lock().bound.viewports, count, out, [0.0; 6]);
}
unsafe extern "win64" fn RSSetScissorRects(this: C, count: u32, rects: *const [i32; 4]) {
    let mut state = this.lock();
    if copy_in(&mut state.bound.scissors, rects, count) {
        state.changed |= changed::FIXED;
    }
    if state.is_deferred() {
        let scissors = state.bound.scissors.clone();
        state.record(Command::Scissors(scissors));
    }
}
unsafe extern "win64" fn RSGetScissorRects(this: C, count: *mut u32, out: *mut [i32; 4]) {
    copy_out(&this.lock().bound.scissors, count, out, [0; 4]);
}

// --- Memory ---

unsafe extern "win64" fn Map(this: C, resource: This<Resource>, sub: u32, how: u32, flags: u32, out: *mut Mapped) -> Hresult {
    let Some(resource) = resource.get() else { return E_INVALIDARG };
    let mut mapped = Mapped::default();
    let result = if this.is_deferred {
        map_deferred(&this, &resource, sub, how, &mut mapped)
    } else {
        this.map(&resource, sub, how, flags, &mut mapped)
    };
    if !out.is_null() {
        *out = mapped;
    }
    result
}
/// A deferred context has no memory of its own for mapped resources, so the bytes go into a copy
/// that the command list carries to where it is played. Only writing to dynamic resources works,
/// as in Direct3D.
fn map_deferred(this: &Context, r: &Ref<Resource>, sub: u32, how: u32, out: &mut Mapped) -> Hresult {
    const WRITE_DISCARD: u32 = 4;
    const WRITE_NO_OVERWRITE: u32 = 5;
    if !matches!(how, WRITE_DISCARD | WRITE_NO_OVERWRITE) || sub >= r.desc.mips * r.desc.array {
        return E_INVALIDARG;
    }
    let desc = &r.desc;
    match &r.storage {
        Storage::Buffer(_) => {
            let Some(memory) = desc.memory(&this.gpu) else { return E_OUTOFMEMORY };
            *out = Mapped { memory: memory.contents(), row: desc.width, slice: desc.width };
            r.mapped.lock().unwrap().push((sub, memory));
            S_OK
        }
        Storage::Texture(_) if desc.usage == usage::DYNAMIC => {
            let place = desc.place(sub, 0);
            let end = desc.place(sub, desc.planes() - 1);
            let size = end.offset - place.offset + end.slice * end.depth as usize;
            let Some(memory) = this.gpu.allocate(size) else { return E_OUTOFMEMORY };
            *out = Mapped { memory: memory.contents(), row: place.row as u32, slice: place.slice as u32 };
            r.mapped.lock().unwrap().push((sub, memory));
            S_OK
        }
        _ => E_INVALIDARG,
    }
}
unsafe extern "win64" fn Unmap(this: C, resource: This<Resource>, sub: u32) {
    let Some(resource) = resource.get() else { return };
    if this.is_deferred {
        // What the program wrote is copied now: it may change the memory right away.
        let memory = {
            let mut mapped = resource.mapped.lock().unwrap();
            let Some(i) = mapped.iter().position(|(s, _)| *s == sub) else { return };
            mapped.swap_remove(i).1
        };
        let desc = &resource.desc;
        let (row, slice, size) = match &resource.storage {
            Storage::Buffer(_) => (desc.width, desc.width, desc.width as usize),
            Storage::Texture(_) => {
                let place = desc.place(sub, 0);
                let end = desc.place(sub, desc.planes() - 1);
                (place.row as u32, place.slice as u32, end.offset - place.offset + end.slice * end.depth as usize)
            }
            _ => return,
        };
        let data = std::slice::from_raw_parts(memory.contents(), size).to_vec();
        this.lock().record(Command::Update { resource, sub, region: None, data, row, slice });
        return;
    }
    this.unmap(&resource, sub);
}
unsafe extern "win64" fn UpdateSubresource(
    this: C, resource: This<Resource>, sub: u32, region: *const Region, data: *const u8, row: u32, slice: u32,
) {
    if let Some(resource) = resource.get() {
        if this.is_deferred {
            let region = region.as_ref().copied();
            if let Some(bytes) = recorded_data(&resource.desc, sub, region, data, row, slice) {
                this.lock().record(Command::Update { resource, sub, region, data: bytes, row, slice });
            }
            return;
        }
        this.update(&resource, sub, region.as_ref().copied(), data, row, slice);
    }
}
unsafe extern "win64" fn UpdateSubresource1(
    this: C, resource: This<Resource>, sub: u32, region: *const Region, data: *const u8, row: u32, slice: u32, _flags: u32,
) {
    UpdateSubresource(this, resource, sub, region, data, row, slice);
}
unsafe extern "win64" fn CopySubresourceRegion(
    this: C, to: This<Resource>, to_sub: u32, x: u32, y: u32, z: u32, from: This<Resource>, from_sub: u32, region: *const Region,
) {
    let _pool = Pool::new();
    if let (Some(to), Some(from)) = (to.get(), from.get()) {
        this.lock().copy(&to, to_sub, [x, y, z], &from, from_sub, region.as_ref().copied());
    }
}
unsafe extern "win64" fn CopySubresourceRegion1(
    this: C, to: This<Resource>, to_sub: u32, x: u32, y: u32, z: u32, from: This<Resource>, from_sub: u32, region: *const Region,
    _flags: u32,
) {
    CopySubresourceRegion(this, to, to_sub, x, y, z, from, from_sub, region);
}
unsafe extern "win64" fn CopyResource(this: C, to: This<Resource>, from: This<Resource>) {
    let _pool = Pool::new();
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    let mut state = this.lock();
    for sub in 0..to.desc.mips * to.desc.array {
        state.copy(&to, sub, [0; 3], &from, sub, None);
    }
}
unsafe extern "win64" fn CopyStructureCount(this: C, to: This<Resource>, offset: u32, view: This<View>) {
    let _pool = Pool::new();
    if let (Some(to), Some(view)) = (to.get(), view.get()) {
        this.lock().copy_count(&to, offset, &view);
    }
}
unsafe extern "win64" fn ResolveSubresource(
    this: C, to: This<Resource>, to_sub: u32, from: This<Resource>, from_sub: u32, _format: u32,
) {
    let _pool = Pool::new();
    if let (Some(to), Some(from)) = (to.get(), from.get()) {
        this.lock().resolve(&to, to_sub, &from, from_sub);
    }
}
unsafe extern "win64" fn GenerateMips(this: C, view: This<View>) {
    let _pool = Pool::new();
    if let Some(view) = view.get() {
        this.lock().generate_mips(&view);
    }
}
unsafe extern "win64" fn SetResourceMinLOD(_this: C, _resource: This<Resource>, _lod: f32) {}
unsafe extern "win64" fn GetResourceMinLOD(_this: C, _resource: This<Resource>) -> f32 {
    0.0
}

// --- Clearing ---

unsafe extern "win64" fn ClearRenderTargetView(this: C, view: This<View>, color: *const [f32; 4]) {
    let _pool = Pool::new();
    if let Some(view) = view.get() {
        this.lock().clear(view, *color, None, None);
    }
}
unsafe extern "win64" fn ClearDepthStencilView(this: C, view: This<View>, flags: u32, depth: f32, stencil: u8) {
    const DEPTH: u32 = 1;
    const STENCIL: u32 = 2;
    let _pool = Pool::new();
    if let Some(view) = view.get() {
        let depth = (flags & DEPTH != 0).then_some(depth.clamp(0.0, 1.0));
        this.lock().clear(view, [0.0; 4], depth, (flags & STENCIL != 0).then_some(stencil));
    }
}
unsafe extern "win64" fn ClearUnorderedAccessViewUint(this: C, view: This<View>, values: *const [u32; 4]) {
    let _pool = Pool::new();
    if let Some(view) = view.get() {
        this.lock().clear_uav(&view, *values, false);
    }
}
unsafe extern "win64" fn ClearUnorderedAccessViewFloat(this: C, view: This<View>, values: *const [u32; 4]) {
    let _pool = Pool::new();
    if let Some(view) = view.get() {
        this.lock().clear_uav(&view, *values, true);
    }
}
unsafe extern "win64" fn ClearView(this: C, view: This<View>, color: *const [f32; 4], rects: *const [i32; 4], count: u32) {
    if !rects.is_null() && count != 0 {
        return crate::once("clearing parts of a view is not supported".into());
    }
    match view.get().map(|v| v.kind) {
        Some(ViewKind::RenderTarget) => ClearRenderTargetView(this, view, color),
        Some(ViewKind::UnorderedAccess) => ClearUnorderedAccessViewFloat(this, view, color as *const [u32; 4]),
        Some(ViewKind::DepthStencil) => ClearDepthStencilView(this, view, 1, (*color)[0], 0),
        _ => {}
    }
}
/// The contents may be lost, but do not have to.
unsafe extern "win64" fn Discard(_this: C, _object: usize) {}
unsafe extern "win64" fn DiscardView1(_this: C, _view: usize, _rects: usize, _count: u32) {}

// --- Queries ---

unsafe extern "win64" fn Begin(this: C, query: This<Query>) {
    if let Some(query) = query.get() {
        let mut state = this.lock();
        if state.is_deferred() {
            state.record(Command::Begin(query));
            return;
        }
        drop(state);
        this.begin_query(&query);
    }
}
unsafe extern "win64" fn End(this: C, query: This<Query>) {
    if let Some(query) = query.get() {
        let mut state = this.lock();
        if state.is_deferred() {
            state.record(Command::End(query));
            return;
        }
        drop(state);
        this.end_query(&query);
    }
}
unsafe extern "win64" fn GetData(this: C, query: This<Query>, out: *mut u8, len: u32, flags: u32) -> Hresult {
    const DO_NOT_FLUSH: u32 = 1;
    let Some(query) = query.get() else { return E_INVALIDARG };
    if this.is_deferred {
        // Only the context that does the work has answers.
        return E_FAIL;
    }
    if !out.is_null() && len != 0 && len != query.size() {
        return E_INVALIDARG;
    }
    let Some(answer) = this.answer(&query, flags & DO_NOT_FLUSH == 0) else { return S_FALSE };
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(answer.as_ptr() as *const u8, out, len as usize);
    }
    S_OK
}
unsafe extern "win64" fn SetPredication(this: C, query: This<Query>, value: i32) {
    let mut state = this.change();
    state.bound.predicate_value = value;
    let old = std::mem::replace(&mut state.bound.predicate, query.get());
    if state.is_deferred() {
        let predicate = state.bound.predicate.clone();
        state.record(Command::Predication(predicate, value));
    }
    drop(state);
    drop(old);
}
unsafe extern "win64" fn GetPredication(this: C, out: *mut usize, value: *mut i32) {
    let state = this.lock();
    give_one(&state.bound.predicate, out);
    if !value.is_null() {
        *value = state.bound.predicate_value;
    }
}

// --- The context itself ---

unsafe extern "win64" fn ClearState(this: C) {
    let mut state = this.change();
    let empty = state.empty.take().unwrap_or_default();
    let mut old = std::mem::replace(&mut state.bound, empty);
    state.targets_change();
    if state.is_deferred() {
        state.record(Command::ClearState);
    }
    drop(state);
    // Without the lock, since objects are freed here.
    old.clear();
    this.lock().empty = Some(old);
}
unsafe extern "win64" fn Flush(this: C) {
    let _pool = Pool::new();
    this.lock().flush();
}
unsafe extern "win64" fn GetContextType(_this: C) -> u32 {
    0 // immediate
}
unsafe extern "win64" fn GetContextFlags(_this: C) -> u32 {
    0
}

unsafe extern "win64" fn FinishCommandList(this: C, restore: i32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut state = this.lock();
    if !state.is_deferred() {
        return E_FAIL; // The immediate context does its work right away.
    }
    let commands = std::mem::take(state.log.as_mut().unwrap());
    if restore == 0 {
        state.bound = Box::default();
        state.changed = changed::ALL;
    }
    let device = this.owner.device();
    drop(state);
    Ref::new(CommandList::new(Owner::new(&device), commands)).give_to(out);
    S_OK
}
unsafe extern "win64" fn ExecuteCommandList(this: C, list: This<CommandList>, restore: i32) {
    let Some(list) = list.get() else { return };
    {
        let mut state = this.lock();
        if state.is_deferred() {
            state.record(Command::Nested(list, restore != 0));
            if restore == 0 {
                state.bound = Box::default();
                state.changed = changed::ALL;
            }
            return;
        }
    }
    let _pool = Pool::new();
    let context = this.object();
    play(&list, &context, restore != 0);
}

// --- Playing command lists ---

/// Does what a deferred context recorded, here and now. With `restore`, the context keeps the
/// state that it had before.
fn play(list: &Ref<CommandList>, context: &Ref<Context>, restore: bool) {
    // Lists never inherit the immediate context's bindings or predicate.
    let previous = {
        let mut state = context.change();
        state.targets_change();
        std::mem::take(&mut state.bound)
    };
    for command in &list.commands {
        unsafe { apply(context, command) };
    }
    let old = {
        let mut state = context.change();
        state.targets_change();
        std::mem::replace(&mut state.bound, if restore { previous } else { Box::default() })
    };
    drop(old);
}

/// A pointer to one of our objects for a function that the program would call.
fn this_of<T: Class>(object: Option<&Ref<T>>) -> This<T> {
    unsafe { from_address::<T>(object.map_or(0, Ref::address)) }
}
/// Interface pointers in memory, as functions that take lists want them.
/// As the functions here read them, which are also those of the program.
fn addresses<T: Class>(list: &[Option<Ref<T>>]) -> Vec<usize> {
    table(list.iter().map(|o| o.as_ref().map_or(0, Ref::address)).collect())
}

unsafe fn apply(context: &Ref<Context>, command: &Command) {
    let this = from_address::<Context>(context.address());
    macro_rules! by_stage {
        ($stage:expr, $f:ident $(, $arg:expr)*) => {
            match *$stage {
                0 => $f::<0>(this $(, $arg)*),
                1 => $f::<1>(this $(, $arg)*),
                2 => $f::<2>(this $(, $arg)*),
                3 => $f::<3>(this $(, $arg)*),
                4 => $f::<4>(this $(, $arg)*),
                _ => $f::<5>(this $(, $arg)*),
            }
        };
    }
    match command {
        Command::Shader(stage, shader) => by_stage!(stage, SetShader, this_of(shader.as_ref()), 0, 0),
        Command::Constants(stage, start, values) => {
            let buffers: Vec<usize> = values.iter().map(|c| c.as_ref().map_or(0, |c| c.buffer.address())).collect();
            let first: Vec<u32> = values.iter().map(|c| c.as_ref().map_or(0, |c| c.first)).collect();
            let len: Vec<u32> = values.iter().map(|c| c.as_ref().map_or(4096, |c| c.count)).collect();
            let (count, buffers) = (values.len() as u32, narrow::List(buffers.as_ptr() as *mut This<Resource>));
            by_stage!(stage, SetConstantBuffers1, *start, count, buffers, first.as_ptr(), len.as_ptr());
        }
        Command::Views(stage, start, values) => {
            let pointers = addresses(values);
            let (count, pointers) = (values.len() as u32, narrow::List(pointers.as_ptr() as *mut This<View>));
            by_stage!(stage, SetShaderResources, *start, count, pointers);
        }
        Command::Samplers(stage, start, values) => {
            let pointers = addresses(values);
            let (count, pointers) = (values.len() as u32, narrow::List(pointers.as_ptr() as *mut This<Sampler>));
            by_stage!(stage, SetSamplers, *start, count, pointers);
        }
        Command::Layout(layout) => IASetInputLayout(this, this_of(layout.as_ref())),
        Command::VertexBuffers(start, values) => {
            let buffers = table(values.iter().map(|v| v.as_ref().map_or(0, |v| v.buffer.address())).collect());
            let strides: Vec<u32> = values.iter().map(|v| v.as_ref().map_or(0, |v| v.stride)).collect();
            let offsets: Vec<u32> = values.iter().map(|v| v.as_ref().map_or(0, |v| v.offset)).collect();
            let buffers = narrow::List(buffers.as_ptr() as *mut This<Resource>);
            IASetVertexBuffers(this, *start, values.len() as u32, buffers, strides.as_ptr(), offsets.as_ptr());
        }
        Command::IndexBuffer(indices) => match indices {
            Some((buffer, format, offset)) => IASetIndexBuffer(this, this_of(Some(buffer)), *format, *offset),
            None => IASetIndexBuffer(this, this_of::<Resource>(None), 0, 0),
        },
        Command::StreamTargets(targets) => bind_streams(&mut context.lock(), targets.clone()),
        Command::Topology(topology) => IASetPrimitiveTopology(this, *topology),
        Command::Targets(targets, depth) => {
            let pointers = addresses(&targets[..]);
            OMSetRenderTargets(this, TARGETS as u32, narrow::List(pointers.as_ptr() as *mut This<View>), this_of(depth.as_ref()));
        }
        Command::Uavs(which, start, values) => {
            let pointers = addresses(values);
            let pointers = narrow::List(pointers.as_ptr() as *mut This<View>);
            if *which == 0 {
                let keep = KEEP;
                OMSetRenderTargetsAndUnorderedAccessViews(
                    this, keep, narrow::List(std::ptr::null_mut()), this_of::<View>(None), *start, values.len() as u32, pointers,
                    std::ptr::null(),
                );
            } else {
                CSSetUnorderedAccessViews(this, *start, values.len() as u32, pointers, std::ptr::null());
            }
        }
        Command::Counters(views, counts) => start_counters(context, views, counts.as_ptr()),
        Command::Blend(blend, factor, mask) => {
            OMSetBlendState(this, this_of(blend.as_ref()), factor as *const [f32; 4], *mask);
        }
        Command::DepthState(depth, reference) => OMSetDepthStencilState(this, this_of(depth.as_ref()), *reference),
        Command::Raster(raster) => RSSetState(this, this_of(raster.as_ref())),
        Command::Viewports(viewports) => RSSetViewports(this, viewports.len() as u32, viewports.as_ptr()),
        Command::Scissors(scissors) => RSSetScissorRects(this, scissors.len() as u32, scissors.as_ptr()),
        Command::Predication(query, value) => SetPredication(this, this_of(query.as_ref()), *value),
        Command::Draw { count, first, instances, first_instance } => {
            DrawInstanced(this, *count, *instances, *first, *first_instance);
        }
        Command::DrawAuto => DrawAuto(this),
        Command::DrawIndexed { count, first, base, instances, first_instance } => {
            DrawIndexedInstanced(this, *count, *instances, *first, *base, *first_instance);
        }
        Command::DrawIndirect { arguments, at, indexed } => {
            if *indexed {
                DrawIndexedInstancedIndirect(this, this_of(Some(arguments)), *at);
            } else {
                DrawInstancedIndirect(this, this_of(Some(arguments)), *at);
            }
        }
        Command::Dispatch { x, y, z } => Dispatch(this, *x, *y, *z),
        Command::DispatchIndirect { arguments, at } => DispatchIndirect(this, this_of(Some(arguments)), *at),
        Command::Update { resource, sub, region, data, row, slice } => {
            let region = region.as_ref().map_or(std::ptr::null(), |r| r as *const Region);
            UpdateSubresource(this, this_of(Some(resource)), *sub, region, data.as_ptr(), *row, *slice);
        }
        Command::Copy { to, to_sub, corner, from, from_sub, region } => {
            let region = region.as_ref().map_or(std::ptr::null(), |r| r as *const Region);
            let [x, y, z] = *corner;
            CopySubresourceRegion(this, this_of(Some(to)), *to_sub, x, y, z, this_of(Some(from)), *from_sub, region);
        }
        Command::Resolve { to, to_sub, from, from_sub } => {
            ResolveSubresource(this, this_of(Some(to)), *to_sub, this_of(Some(from)), *from_sub, 0);
        }
        Command::GenerateMips(view) => GenerateMips(this, this_of(Some(view))),
        Command::Clear { view, color, depth, stencil } => {
            context.lock().clear(view.clone(), *color, *depth, *stencil);
        }
        Command::ClearUav { view, values, is_float } => context.lock().clear_uav(view, *values, *is_float),
        Command::CopyCount { to, offset, view } => context.lock().copy_count(to, *offset, view),
        Command::Begin(query) => context.begin_query(query),
        Command::End(query) => context.end_query(query),
        Command::Nested(list, restore) => play(list, context, *restore),
        Command::ClearState => ClearState(this),
    }
}
