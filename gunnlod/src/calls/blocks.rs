//! State blocks of Direct3D 10: a part of everything that a program can set, kept to be set again later.
//!
//! A mask tells which part. It is a list of bytes with a place for each kind of state, and a bit for each slot.
use super::*;
use crate::calls::ten::ID3D10_DEVICE;
use crate::context::{Bound, GEOMETRY, PIXEL, VERTEX};
use crate::device::Device;
use std::sync::Mutex;

pub const STATE_BLOCK: Guid = guid(0x0803425a, 0x57f5, 0x4dd6, 0x9465_a87570834a08);

/// D3D10_STATE_BLOCK_MASK
pub type Mask = [u8; 76];
/// Where the bits of each of D3D10_DEVICE_STATE_TYPES begin, and how many slots there are. The first type is 1.
const PLACES: [(usize, u32); 24] = [
    (74, 1), (68, 1), (69, 1), (70, 1), // stream output, render targets, depth, blending
    (0, 1), (1, 16), (3, 128), (19, 14), // the vertex shader with its samplers, resources and constants
    (21, 1), (22, 16), (24, 128), (40, 14), // the geometry shader
    (42, 1), (43, 16), (45, 128), (61, 14), // the pixel shader
    (63, 16), (65, 1), (66, 1), (67, 1), // vertex buffers, indices, the layout, the topology
    (71, 1), (72, 1), (73, 1), (75, 1), // viewports, scissors, the rasterizer, predication
];
fn has(mask: &Mask, kind: usize, slot: usize) -> bool {
    mask[PLACES[kind - 1].0 + slot / 8] >> (slot % 8) & 1 != 0
}
/// The bits of a mask are changed in place. None if there are no such slots.
unsafe fn change(mask: *mut Mask, kind: u32, start: u32, count: u32, on: bool) -> Hresult {
    let Some(mask) = mask.as_mut() else { return E_INVALIDARG };
    let Some(&(at, slots)) = (kind as usize).checked_sub(1).and_then(|i| PLACES.get(i)) else { return E_INVALIDARG };
    if start.checked_add(count).is_none_or(|end| end > slots) {
        return E_INVALIDARG;
    }
    for slot in start as usize..(start + count) as usize {
        let bit = 1 << (slot % 8);
        if on { mask[at + slot / 8] |= bit } else { mask[at + slot / 8] &= !bit }
    }
    S_OK
}
pub unsafe extern "win64" fn D3D10StateBlockMaskEnableCapture(mask: *mut Mask, kind: u32, start: u32, count: u32) -> Hresult {
    change(mask, kind, start, count, true)
}
pub unsafe extern "win64" fn D3D10StateBlockMaskDisableCapture(mask: *mut Mask, kind: u32, start: u32, count: u32) -> Hresult {
    change(mask, kind, start, count, false)
}
pub unsafe extern "win64" fn D3D10StateBlockMaskEnableAll(mask: *mut Mask) -> Hresult {
    let Some(mask) = mask.as_mut() else { return E_INVALIDARG };
    *mask = [0xff; 76];
    S_OK
}
pub unsafe extern "win64" fn D3D10StateBlockMaskDisableAll(mask: *mut Mask) -> Hresult {
    let Some(mask) = mask.as_mut() else { return E_INVALIDARG };
    *mask = [0; 76];
    S_OK
}
pub unsafe extern "win64" fn D3D10StateBlockMaskGetSetting(mask: *const Mask, kind: u32, slot: u32) -> i32 {
    let is_known = PLACES.get((kind as usize).wrapping_sub(1)).is_some_and(|(_, slots)| slot < *slots);
    match mask.as_ref() {
        Some(mask) if is_known => has(mask, kind as usize, slot as usize) as i32,
        _ => 0,
    }
}
unsafe fn combine(a: *const Mask, b: *const Mask, out: *mut Mask, f: impl Fn(u8, u8) -> u8) -> Hresult {
    let (Some(a), Some(b), false) = (a.as_ref(), b.as_ref(), out.is_null()) else { return E_INVALIDARG };
    let result = std::array::from_fn(|i| f(a[i], b[i]));
    out.write(result);
    S_OK
}
pub unsafe extern "win64" fn D3D10StateBlockMaskUnion(a: *const Mask, b: *const Mask, out: *mut Mask) -> Hresult {
    combine(a, b, out, |a, b| a | b)
}
pub unsafe extern "win64" fn D3D10StateBlockMaskIntersect(a: *const Mask, b: *const Mask, out: *mut Mask) -> Hresult {
    combine(a, b, out, |a, b| a & b)
}
/// What only one of them has.
pub unsafe extern "win64" fn D3D10StateBlockMaskDifference(a: *const Mask, b: *const Mask, out: *mut Mask) -> Hresult {
    combine(a, b, out, |a, b| a ^ b)
}

pub struct StateBlock {
    device: Ref<Device>,
    mask: Mask,
    saved: Mutex<Option<Box<Bound>>>,
}
impl Class for StateBlock {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(StateBlock, "ID3D10StateBlock"; [STATE_BLOCK] { Capture Apply ReleaseAllDeviceObjects GetBlockDevice })
    }
}
/// Copies what the mask has. The program may have no more references to what is replaced, so it goes to `old`.
fn copy(mask: &Mask, from: &Bound, to: &mut Bound) {
    for (stage, first) in [(VERTEX, 5), (GEOMETRY, 9), (PIXEL, 13)] {
        let (from, to) = (&from.stages[stage], &mut to.stages[stage]);
        if has(mask, first, 0) {
            to.shader = from.shader.clone();
        }
        (0..from.samplers.len()).filter(|i| has(mask, first + 1, *i)).for_each(|i| to.samplers[i] = from.samplers[i].clone());
        (0..from.views.len()).filter(|i| has(mask, first + 2, *i)).for_each(|i| to.views[i] = from.views[i].clone());
        (0..from.constants.len()).filter(|i| has(mask, first + 3, *i)).for_each(|i| to.constants[i] = from.constants[i].clone());
    }
    (0..16).filter(|i| has(mask, 17, *i)).for_each(|i| to.vertices[i] = from.vertices[i].clone());
    if has(mask, 1, 0) {
        (to.stream_targets, to.stream_vertices) = (from.stream_targets.clone(), from.stream_vertices);
    }
    if has(mask, 2, 0) {
        (to.targets, to.depth_target) = (from.targets.clone(), from.depth_target.clone());
    }
    if has(mask, 3, 0) {
        (to.depth, to.stencil_reference) = (from.depth.clone(), from.stencil_reference);
    }
    if has(mask, 4, 0) {
        (to.blend, to.blend_factor, to.sample_mask) = (from.blend.clone(), from.blend_factor, from.sample_mask);
    }
    if has(mask, 18, 0) {
        to.indices = from.indices.clone();
    }
    if has(mask, 19, 0) {
        to.layout = from.layout.clone();
    }
    if has(mask, 20, 0) {
        to.topology = from.topology;
    }
    if has(mask, 21, 0) {
        to.viewports = from.viewports.clone();
    }
    if has(mask, 22, 0) {
        to.scissors = from.scissors.clone();
    }
    if has(mask, 23, 0) {
        to.raster = from.raster.clone();
    }
    if has(mask, 24, 0) {
        (to.predicate, to.predicate_value) = (from.predicate.clone(), from.predicate_value);
    }
}
pub unsafe extern "win64" fn D3D10CreateStateBlock(device: This<Device>, mask: *const Mask, out: *mut usize) -> Hresult {
    let (Some(device), Some(mask), false) = (device.get(), mask.as_ref(), out.is_null()) else { return E_INVALIDARG };
    Ref::new(StateBlock { device, mask: *mask, saved: Mutex::new(None) }).give_to(out);
    S_OK
}
unsafe extern "win64" fn Capture(this: This<StateBlock>) -> Hresult {
    let mut saved = Box::<Bound>::default();
    copy(&this.mask, &this.device.context().lock().bound, &mut saved);
    let old = this.saved.lock().unwrap().replace(saved);
    drop(old);
    S_OK
}
unsafe extern "win64" fn Apply(this: This<StateBlock>) -> Hresult {
    let saved = this.saved.lock().unwrap();
    let Some(saved) = &*saved else { return S_OK };
    let context = this.device.context();
    let mut state = context.change();
    // Objects must not go away while the context is locked.
    let old = state.bound.clone();
    copy(&this.mask, saved, &mut state.bound);
    state.targets_change();
    drop(state);
    drop(old);
    S_OK
}
unsafe extern "win64" fn ReleaseAllDeviceObjects(this: This<StateBlock>) -> Hresult {
    let old = this.saved.lock().unwrap().take();
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetBlockDevice(this: This<StateBlock>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    this.device.give_as(&ID3D10_DEVICE, out);
    S_OK
}
