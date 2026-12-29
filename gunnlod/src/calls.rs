//! The methods of ID3D11DeviceContext.
use crate::com::*;
use crate::context::*;
use crate::device::{GetMultithreadProtected, Nothing, SetMultithreadProtected, ID3D11_MULTITHREAD};
use crate::metal::Pool;
use crate::resource::*;
use crate::state::*;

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
                SOSetTargets "DrawAuto" DrawIndexedInstancedIndirect DrawInstancedIndirect Dispatch DispatchIndirect
                RSSetState RSSetViewports RSSetScissorRects CopySubresourceRegion CopyResource UpdateSubresource
                CopyStructureCount ClearRenderTargetView ClearUnorderedAccessViewUint ClearUnorderedAccessViewFloat
                ClearDepthStencilView GenerateMips SetResourceMinLOD GetResourceMinLOD ResolveSubresource "ExecuteCommandList"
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
                ClearState Flush GetContextType GetContextFlags "FinishCommandList"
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

/// Replaces a part of a list. Too many are ignored. The old ones are let go without the lock.
unsafe fn replace<T: Class>(slots: &mut [Option<Ref<T>>], start: u32, count: u32, new: *const This<T>) -> Vec<Option<Ref<T>>> {
    let mut objects = list(new, count);
    for (slot, object) in slots.iter_mut().skip(start as usize).zip(&mut objects) {
        std::mem::swap(slot, object);
    }
    objects
}
/// Hands out references to a part of a list.
unsafe fn give_all<T: Class>(slots: &[Option<Ref<T>>], start: u32, count: u32, out: *mut usize) {
    if out.is_null() {
        return;
    }
    for i in 0..count as usize {
        *out.add(i) = slots.get(start as usize + i).and_then(Option::as_ref).map_or(0, Ref::give);
    }
}

// --- What all kinds of shaders have ---

unsafe extern "win64" fn SetShader<const S: usize>(this: C, shader: This<Shader>, _instances: usize, _count: u32) {
    let old = std::mem::replace(&mut this.change_only(changed::PIPELINE | changed::stage(S)).bound.stages[S].shader, shader.get());
    drop(old);
}
unsafe extern "win64" fn GetShader<const S: usize>(this: C, out: *mut usize, _instances: usize, count: *mut u32) {
    if !count.is_null() {
        *count = 0;
    }
    give_all(std::slice::from_ref(&this.lock().bound.stages[S].shader), 0, 1, out);
}
unsafe extern "win64" fn SetShaderResources<const S: usize>(this: C, start: u32, count: u32, views: *const This<View>) {
    let old = replace(&mut this.change_only(changed::stage(S)).bound.stages[S].views, start, count, views);
    drop(old);
}
unsafe extern "win64" fn GetShaderResources<const S: usize>(this: C, start: u32, count: u32, out: *mut usize) {
    give_all(&this.lock().bound.stages[S].views, start, count, out);
}
unsafe extern "win64" fn SetSamplers<const S: usize>(this: C, start: u32, count: u32, samplers: *const This<Sampler>) {
    let old = replace(&mut this.change_only(changed::stage(S)).bound.stages[S].samplers, start, count, samplers);
    drop(old);
}
unsafe extern "win64" fn GetSamplers<const S: usize>(this: C, start: u32, count: u32, out: *mut usize) {
    give_all(&this.lock().bound.stages[S].samplers, start, count, out);
}
unsafe extern "win64" fn SetConstantBuffers<const S: usize>(this: C, start: u32, count: u32, buffers: *const This<Resource>) {
    SetConstantBuffers1::<S>(this, start, count, buffers, std::ptr::null(), std::ptr::null());
}
unsafe extern "win64" fn SetConstantBuffers1<const S: usize>(
    this: C, start: u32, count: u32, buffers: *const This<Resource>, first: *const u32, len: *const u32,
) {
    const ALL: u32 = 4096;
    let number = |p: *const u32, i: usize, default: u32| if p.is_null() { default } else { *p.add(i) };
    // The old ones, which must be let go without the lock.
    let mut old = [const { None::<Constants> }; 14];
    let mut state = this.lock();
    let slots = state.bound.stages[S].constants.iter_mut().skip(start as usize).take(count as usize);
    let mut is_new = false;
    for (i, (slot, old)) in slots.zip(&mut old).enumerate() {
        let buffer = if buffers.is_null() { None } else { Some(*buffers.add(i)) };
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
        state.changed |= changed::stage(S);
    }
    drop(state);
}
unsafe extern "win64" fn GetConstantBuffers<const S: usize>(this: C, start: u32, count: u32, out: *mut usize) {
    GetConstantBuffers1::<S>(this, start, count, out, std::ptr::null_mut(), std::ptr::null_mut());
}
unsafe extern "win64" fn GetConstantBuffers1<const S: usize>(
    this: C, start: u32, count: u32, out: *mut usize, first: *mut u32, len: *mut u32,
) {
    let state = this.lock();
    for i in 0..count as usize {
        let c = state.bound.stages[S].constants.get(start as usize + i).and_then(Option::as_ref);
        if !out.is_null() {
            *out.add(i) = c.map_or(0, |c| c.buffer.give());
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
    let old = std::mem::replace(&mut this.change_only(changed::PIPELINE | changed::VERTICES).bound.layout, layout.get());
    drop(old);
}
unsafe extern "win64" fn IAGetInputLayout(this: C, out: *mut usize) {
    give_all(std::slice::from_ref(&this.lock().bound.layout), 0, 1, out);
}
unsafe extern "win64" fn IASetVertexBuffers(
    this: C, start: u32, count: u32, buffers: *const This<Resource>, strides: *const u32, offsets: *const u32,
) {
    let mut old = [const { None::<VertexBuffer> }; VERTEX_BUFFERS];
    let mut state = this.lock();
    let mut what = 0;
    let slots = state.bound.vertices.iter_mut().skip(start as usize).take(count as usize);
    for (i, (slot, old)) in slots.zip(&mut old).enumerate() {
        let new = if buffers.is_null() { None } else { (*buffers.add(i)).get() };
        let new = new.map(|buffer| VertexBuffer { buffer, stride: *strides.add(i), offset: *offsets.add(i) });
        if slot.as_ref().map(|v| v.stride) != new.as_ref().map(|v| v.stride) {
            what |= changed::PIPELINE;
        }
        what |= changed::VERTICES;
        *old = std::mem::replace(slot, new);
    }
    state.changed |= what;
    drop(state);
}
unsafe extern "win64" fn IAGetVertexBuffers(this: C, start: u32, count: u32, out: *mut usize, strides: *mut u32, offsets: *mut u32) {
    let state = this.lock();
    for i in 0..count as usize {
        let v = state.bound.vertices.get(start as usize + i).and_then(Option::as_ref);
        if !out.is_null() {
            *out.add(i) = v.map_or(0, |v| v.buffer.give());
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
    let old = std::mem::replace(&mut this.change_only(0).bound.indices, buffer.get().map(|b| (b, format, offset)));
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
    this.change_only(changed::PIPELINE).bound.topology = topology;
}
unsafe extern "win64" fn IAGetPrimitiveTopology(this: C, out: *mut u32) {
    *out = this.lock().bound.topology;
}
unsafe extern "win64" fn SOSetTargets(_this: C, count: u32, buffers: *const usize, _offsets: *const u32) {
    if !buffers.is_null() && (0..count as usize).any(|i| *buffers.add(i) != 0) {
        crate::once("writing vertices to buffers is not supported".into());
    }
}
unsafe extern "win64" fn SOGetTargets(_this: C, count: u32, out: *mut usize) {
    if !out.is_null() {
        out.write_bytes(0, count as usize);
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
    fn set_targets(&mut self, targets: Vec<Option<Ref<View>>>, depth: Option<Ref<View>>) -> Vec<Option<Ref<View>>> {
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
        if let Some(new) = context.gpu.allocate_short(4) {
            (new.contents() as *mut u32).write(count);
            *counter = Some(new);
        }
    }
}
unsafe extern "win64" fn OMSetRenderTargets(this: C, count: u32, targets: *const This<View>, depth: This<View>) {
    let targets = list(targets, count.min(8));
    let mut state = this.change();
    let old = state.set_targets(targets, depth.get());
    let old_uavs = std::mem::take(&mut state.bound.uavs[0]);
    drop(state);
    drop((old, old_uavs));
}
unsafe extern "win64" fn OMSetRenderTargetsAndUnorderedAccessViews(
    this: C, count: u32, targets: *const This<View>, depth: This<View>, start: u32, uav_count: u32, uavs: *const This<View>,
    counts: *const u32,
) {
    let mut old = Vec::new();
    if count != KEEP {
        let targets = list(targets, count.min(8));
        old = this.change().set_targets(targets, depth.get());
    }
    if uav_count != KEEP {
        let mut new = list(uavs, uav_count.min(8));
        start_counters(&this, &new, counts);
        let mut state = this.change();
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
unsafe extern "win64" fn OMGetRenderTargets(this: C, count: u32, targets: *mut usize, depth: *mut usize) {
    let state = this.lock();
    give_all(&state.bound.targets, 0, count, targets);
    give_all(std::slice::from_ref(&state.bound.depth_target), 0, 1, depth);
}
unsafe extern "win64" fn OMGetRenderTargetsAndUnorderedAccessViews(
    this: C, count: u32, targets: *mut usize, depth: *mut usize, start: u32, uav_count: u32, uavs: *mut usize,
) {
    OMGetRenderTargets(this, count, targets, depth);
    give_all(&this.lock().bound.uavs[0], start, uav_count, uavs);
}
unsafe extern "win64" fn CSSetUnorderedAccessViews(this: C, start: u32, count: u32, uavs: *const This<View>, counts: *const u32) {
    start_counters(&this, &list(uavs, count.min(8)), counts);
    let old = replace(&mut this.change().bound.uavs[1], start, count, uavs);
    drop(old);
}
unsafe extern "win64" fn CSGetUnorderedAccessViews(this: C, start: u32, count: u32, out: *mut usize) {
    give_all(&this.lock().bound.uavs[1], start, count, out);
}
unsafe extern "win64" fn OMSetBlendState(this: C, blend: This<Blend>, factor: *const [f32; 4], mask: u32) {
    let mut state = this.change_only(changed::PIPELINE | changed::FIXED | changed::stage(PIXEL));
    state.bound.blend_factor = if factor.is_null() { [1.0; 4] } else { *factor };
    state.bound.sample_mask = mask;
    let old = std::mem::replace(&mut state.bound.blend, blend.get());
    drop(state);
    drop(old);
}
unsafe extern "win64" fn OMGetBlendState(this: C, out: *mut usize, factor: *mut [f32; 4], mask: *mut u32) {
    let state = this.lock();
    give_all(std::slice::from_ref(&state.bound.blend), 0, 1, out);
    if !factor.is_null() {
        *factor = state.bound.blend_factor;
    }
    if !mask.is_null() {
        *mask = state.bound.sample_mask;
    }
}
unsafe extern "win64" fn OMSetDepthStencilState(this: C, depth: This<Depth>, reference: u32) {
    let mut state = this.change_only(changed::FIXED);
    state.bound.stencil_reference = reference & 255;
    let old = std::mem::replace(&mut state.bound.depth, depth.get());
    drop(state);
    drop(old);
}
unsafe extern "win64" fn OMGetDepthStencilState(this: C, out: *mut usize, reference: *mut u32) {
    let state = this.lock();
    give_all(std::slice::from_ref(&state.bound.depth), 0, 1, out);
    if !reference.is_null() {
        *reference = state.bound.stencil_reference;
    }
}

// --- Rasterizer ---

unsafe extern "win64" fn RSSetState(this: C, raster: This<Raster>) {
    let old = std::mem::replace(&mut this.change_only(changed::FIXED).bound.raster, raster.get());
    drop(old);
}
unsafe extern "win64" fn RSGetState(this: C, out: *mut usize) {
    give_all(std::slice::from_ref(&this.lock().bound.raster), 0, 1, out);
}
/// Metal has no more viewports than Direct3D.
unsafe fn copy_in<T: Copy>(p: *const T, count: u32) -> Vec<T> {
    if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, count.min(16) as usize).to_vec() }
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
    this.change_only(changed::FIXED).bound.viewports = copy_in(viewports, count);
}
unsafe extern "win64" fn RSGetViewports(this: C, count: *mut u32, out: *mut [f32; 6]) {
    copy_out(&this.lock().bound.viewports, count, out, [0.0; 6]);
}
unsafe extern "win64" fn RSSetScissorRects(this: C, count: u32, rects: *const [i32; 4]) {
    this.change_only(changed::FIXED).bound.scissors = copy_in(rects, count);
}
unsafe extern "win64" fn RSGetScissorRects(this: C, count: *mut u32, out: *mut [i32; 4]) {
    copy_out(&this.lock().bound.scissors, count, out, [0; 4]);
}

// --- Memory ---

unsafe extern "win64" fn Map(this: C, resource: This<Resource>, sub: u32, how: u32, flags: u32, out: *mut Mapped) -> Hresult {
    let Some(resource) = resource.get() else { return E_INVALIDARG };
    let mut mapped = Mapped::default();
    let result = this.map(&resource, sub, how, flags, &mut mapped);
    if !out.is_null() {
        *out = mapped;
    }
    result
}
unsafe extern "win64" fn Unmap(this: C, resource: This<Resource>, sub: u32) {
    if let Some(resource) = resource.get() {
        this.unmap(&resource, sub);
    }
}
unsafe extern "win64" fn UpdateSubresource(
    this: C, resource: This<Resource>, sub: u32, region: *const Region, data: *const u8, row: u32, slice: u32,
) {
    if let Some(resource) = resource.get() {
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
        this.begin_query(&query);
    }
}
unsafe extern "win64" fn End(this: C, query: This<Query>) {
    if let Some(query) = query.get() {
        this.end_query(&query);
    }
}
unsafe extern "win64" fn GetData(this: C, query: This<Query>, out: *mut u8, len: u32, flags: u32) -> Hresult {
    const DO_NOT_FLUSH: u32 = 1;
    let Some(query) = query.get() else { return E_INVALIDARG };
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
    drop(state);
    drop(old);
}
unsafe extern "win64" fn GetPredication(this: C, out: *mut usize, value: *mut i32) {
    let state = this.lock();
    give_all(std::slice::from_ref(&state.bound.predicate), 0, 1, out);
    if !value.is_null() {
        *value = state.bound.predicate_value;
    }
}

// --- The context itself ---

unsafe extern "win64" fn ClearState(this: C) {
    let mut state = this.change();
    let old = std::mem::take(&mut state.bound);
    state.targets_change();
    drop(state);
    drop(old);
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
