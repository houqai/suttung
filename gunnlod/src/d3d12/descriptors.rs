//! Descriptors, which tell shaders and render passes about resources, and heaps of them.
//!
//! A handle is the address of a slot. This way copying descriptors needs no searching, and
//! programs that calculate handles get what they expect.
use super::memory::{find, Body, Resource, Sub};
use super::*;
use crate::context::Attachment;
use crate::format::{self, format};
use crate::metal::{self, Id, Obj, Range};
use crate::once;
use crate::resource::{Desc, Dimension};
use crate::state::SamplerDesc;
use std::cell::UnsafeCell;
use std::sync::{Arc, Weak};

const ID3D12_DESCRIPTOR_HEAP: Guid = guid(0x8efb471d, 0x616c, 0x4f49, 0x90f7_127bb763fa51);

/// What a descriptor says. The numbers of Metal objects are valid as long as the resource exists.
pub struct Descriptor {
    body: Weak<Body>,
    pub texture: usize,
    /// A Metal buffer, the place in it and the size.
    pub buffer: Option<(usize, usize, usize)>,
    pub format: u32,
    /// The shader knows the format, instead of the graphics card.
    pub is_raw: bool,
    /// The buffer with the hidden counter.
    counter: Option<(Weak<Body>, usize)>,
    pub sampler: Option<Obj>,
    pub target: Option<Target>,
}
/// What is drawn to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Target {
    pub attachment: Attachment,
    pub slices: u32,
    pub size: (u32, u32),
    pub samples: u32,
    /// Neither the depth nor the stencil is written.
    pub read_only: bool,
}
unsafe impl Send for Descriptor {}
unsafe impl Sync for Descriptor {}
impl Descriptor {
    fn new(body: &Arc<Body>) -> Descriptor {
        Descriptor {
            body: Arc::downgrade(body),
            texture: 0,
            buffer: None,
            format: 0,
            is_raw: false,
            counter: None,
            sampler: None,
            target: None,
        }
    }
    /// Programs leave old descriptors in their heaps, but do not use them.
    pub fn is_alive(&self) -> bool {
        self.body.strong_count() > 0
    }
    pub fn body(&self) -> Option<Arc<Body>> {
        self.body.upgrade()
    }
    pub fn counter(&self) -> Option<(Arc<Body>, usize)> {
        let (body, offset) = self.counter.as_ref()?;
        Some((body.upgrade()?, *offset))
    }
}

pub type Slot = Option<Arc<Descriptor>>;
/// The distance between two descriptors.
pub const STEP: usize = size_of::<Slot>();

/// Reads a descriptor for a command that needs it at once.
pub unsafe fn read(handle: usize) -> Slot {
    if handle == 0 { None } else { (*(handle as *const Slot)).clone() }
}
unsafe fn write(handle: usize, new: Slot) {
    if handle != 0 {
        *(handle as *mut Slot) = new;
    }
}

// --- Heaps ---

/// D3D12_DESCRIPTOR_HEAP_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HeapDesc {
    kind: u32,
    count: u32,
    flags: u32,
    nodes: u32,
}
pub struct DescriptorHeap {
    device: Back<Device>,
    desc: HeapDesc,
    slots: Box<[UnsafeCell<Slot>]>,
}
impl Child for DescriptorHeap {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for DescriptorHeap {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(DescriptorHeap, "ID3D12DescriptorHeap";
            [ID3D12_DESCRIPTOR_HEAP, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<DescriptorHeap>) (set_private::<DescriptorHeap>) (set_private_interface::<DescriptorHeap>)
                (SetName::<DescriptorHeap>) (GetDevice::<DescriptorHeap>) GetHeapDesc GetCPUDescriptorHandleForHeapStart
                GetGPUDescriptorHandleForHeapStart
            })
    }
    fn used(&self, yes: bool) {
        self.device.used(yes);
    }
}
unsafe extern "win64" fn GetHeapDesc(this: This<DescriptorHeap>, out: *mut HeapDesc) -> *mut HeapDesc {
    out.write(this.desc);
    out
}
unsafe extern "win64" fn GetCPUDescriptorHandleForHeapStart(this: This<DescriptorHeap>, out: *mut usize) -> *mut usize {
    *out = this.slots.as_ptr() as usize;
    out
}
unsafe extern "win64" fn GetGPUDescriptorHandleForHeapStart(this: This<DescriptorHeap>, out: *mut usize) -> *mut usize {
    const SHADER_VISIBLE: u32 = 1;
    *out = if this.desc.flags & SHADER_VISIBLE != 0 { this.slots.as_ptr() as usize } else { 0 };
    out
}
pub unsafe extern "win64" fn CreateDescriptorHeap(
    this: This<Device>, desc: *const HeapDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() || (*desc).kind > 3 || (*desc).count == 0 {
        return E_INVALIDARG;
    }
    let desc = *desc;
    let slots = (0..desc.count).map(|_| UnsafeCell::new(None)).collect();
    give(Ref::new(DescriptorHeap { device: Back::new(&this.object()), desc, slots }), id, out)
}
pub unsafe extern "win64" fn GetDescriptorHandleIncrementSize(_this: This<Device>, _kind: u32) -> u32 {
    STEP as u32
}
pub unsafe extern "win64" fn CopyDescriptorsSimple(_this: This<Device>, count: u32, to: usize, from: usize, _kind: u32) {
    for i in 0..count as usize {
        write(to + i * STEP, read(from + i * STEP));
    }
}
pub unsafe extern "win64" fn CopyDescriptors(
    _this: This<Device>, to_count: u32, to: *const usize, to_sizes: *const u32, from_count: u32, from: *const usize,
    from_sizes: *const u32, _kind: u32,
) {
    /// All handles in a list of ranges. Without sizes every range has one.
    unsafe fn all(count: u32, starts: *const usize, sizes: *const u32) -> impl Iterator<Item = usize> {
        (0..count as usize).flat_map(move |i| {
            let (start, len) = unsafe { (*starts.add(i), if sizes.is_null() { 1 } else { *sizes.add(i) }) };
            (0..len as usize).map(move |n| start + n * STEP)
        })
    }
    for (to, from) in all(to_count, to, to_sizes).zip(all(from_count, from, from_sizes)) {
        write(to, read(from));
    }
}

// --- Views of buffers ---

/// The part of a buffer that a view covers.
struct Elements {
    first: u64,
    count: u32,
    stride: u32,
    is_raw: bool,
}
fn buffer_view(body: &Arc<Body>, dxgi: u32, e: Elements, is_uav: bool) -> Option<Descriptor> {
    let (buffer, base) = body.buffer()?;
    let mut view = Descriptor::new(body);
    let format = if e.is_raw || e.stride != 0 { None } else { Some(format(dxgi)?) };
    let element = if e.is_raw { 4 } else { format.map_or(e.stride, |f| f.bytes) } as usize;
    let start = usize::try_from(e.first).ok()?.checked_mul(element)?;
    let len = (e.count as usize * element).min(body.size().checked_sub(start)?);
    view.buffer = Some((buffer as usize, base + start, len));
    view.is_raw = format.is_none();
    view.format = dxgi;
    let Some(f) = format.filter(|_| len > 0) else { return Some(view) };

    let device = metal::device()?;
    let alignment = msg!(device, "minimumTextureBufferAlignmentForPixelFormat:", f.pixel as usize => usize; usize);
    let mut offset = base + start;
    if offset % alignment != 0 {
        once(format!("a view starts at byte {start} of a buffer, which Metal does not allow"));
        offset -= offset % alignment;
    }
    const SHARED: usize = 0;
    let usage = if is_uav { 3 } else { 1 };
    let key = [f.pixel as usize, usize::MAX, offset, len, usage, 0, 0, 0];
    view.texture = body.view(key, || {
        let d = msg!(metal::class(c"MTLTextureDescriptor"),
            "textureBufferDescriptorWithPixelFormat:width:resourceOptions:usage:",
            f.pixel as usize => usize, len / element => usize, SHARED => usize, usage => usize; Id);
        Obj::owned(msg!(buffer, "newTextureWithDescriptor:offset:bytesPerRow:",
            d => Id, offset => usize, len.next_multiple_of(alignment) => usize; Id))
    })? as usize;
    Some(view)
}
/// D3D12_CONSTANT_BUFFER_VIEW_DESC
#[repr(C)]
pub struct ConstantsDesc {
    address: u64,
    size: u32,
}
pub unsafe extern "win64" fn CreateConstantBufferView(_this: This<Device>, desc: *const ConstantsDesc, handle: usize) {
    let view = desc.as_ref().and_then(|d| {
        let place = find(d.address)?;
        let (buffer, base) = place.body.buffer()?;
        let mut view = Descriptor::new(&place.body);
        view.buffer = Some((buffer as usize, base + place.offset, d.size as usize));
        Some(Arc::new(view))
    });
    write(handle, view);
}

// --- Views of textures ---

/// A part of a texture that a shader sees.
struct Portion {
    metal_type: usize,
    levels: Range,
    slices: Range,
    plane: usize,
    /// As MTLTextureSwizzle.
    swizzle: [u8; 4],
}
const NO_SWIZZLE: [u8; 4] = [2, 3, 4, 5];
fn texture_view(body: &Arc<Body>, dxgi: u32, p: Portion) -> Option<Descriptor> {
    let desc = body.desc()?;
    let texture = body.texture(p.plane)?;
    let mut f = format(dxgi)?;
    let base = msg!(texture, "pixelFormat"; usize) as u32;
    if format::is_depth(base) && !format::is_depth(f.pixel) {
        f.pixel = base; // a depth buffer that is read as a number
    }
    // The program chooses from what the format gives.
    let swizzle = match f.swizzle {
        Some(own) => p.swizzle.map(|s| if s >= 2 { own[s as usize - 2] } else { s }),
        None => p.swizzle,
    };
    let mut view = Descriptor::new(body);
    view.format = dxgi;
    let is_whole = p.metal_type == desc.metal_type() && p.levels.len == desc.mips as usize && p.slices.len == desc.array as usize;
    if f.pixel == base && is_whole && swizzle == NO_SWIZZLE {
        view.texture = texture as usize;
        return Some(view);
    }
    let swizzle = u32::from_le_bytes(swizzle);
    let key = [
        f.pixel as usize, p.metal_type, p.levels.start, p.levels.len, p.slices.start, p.slices.len, p.plane, swizzle as usize,
    ];
    view.texture = body.view(key, || {
        Obj::owned(if swizzle == u32::from_le_bytes(NO_SWIZZLE) {
            msg!(texture, "newTextureViewWithPixelFormat:textureType:levels:slices:",
                f.pixel as usize => usize, p.metal_type => usize, p.levels => Range, p.slices => Range; Id)
        } else {
            msg!(texture, "newTextureViewWithPixelFormat:textureType:levels:slices:swizzle:",
                f.pixel as usize => usize, p.metal_type => usize, p.levels => Range, p.slices => Range, swizzle => u32; Id)
        })
    })? as usize;
    Some(view)
}
/// A range that does not reach over the end.
fn range(start: u32, len: u32, all: u32) -> Option<Range> {
    let len = len.min(all.checked_sub(start)?);
    (len > 0).then_some(Range { start: start as usize, len: len as usize })
}

/// D3D12_SHADER_RESOURCE_VIEW_DESC, with the union as numbers.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct ResourceViewDesc {
    format: u32,
    dimension: u32,
    mapping: u32,
    _pad: u32,
    n: [u32; 6],
}
fn shader_resource(body: &Arc<Body>, desc: Option<&ResourceViewDesc>) -> Option<Descriptor> {
    const DEFAULT_MAPPING: u32 = 0x1688;
    const ALL: u32 = u32::MAX;
    let texture = body.desc();
    let (dxgi, dimension, mapping, n) = match (desc, texture) {
        (Some(d), _) => (d.format, d.dimension, d.mapping, d.n),
        (None, Some(t)) => {
            // All of the texture.
            let (dimension, n) = match (t.dimension, t.array > 1, t.samples > 1) {
                (Dimension::D3, ..) => (8, [0, ALL, 0, 0, 0, 0]),
                (_, false, true) => (6, [0; 6]),
                (_, true, true) => (7, [0, ALL, 0, 0, 0, 0]),
                (_, true, _) => (5, [0, ALL, 0, ALL, 0, 0]),
                _ => (4, [0, ALL, 0, 0, 0, 0]),
            };
            (0, dimension, DEFAULT_MAPPING, n)
        }
        (None, None) => return None,
    };
    const BUFFER: u32 = 1;
    const RAW: u32 = 1;
    if dimension == BUFFER {
        let first = u64::from(n[0]) | u64::from(n[1]) << 32;
        let e = Elements { first, count: n[2], stride: n[3], is_raw: n[4] & RAW != 0 };
        return buffer_view(body, dxgi, e, false);
    }
    let t = texture?;
    let dxgi = if dxgi == 0 { t.format } else { dxgi };
    let all_slices = range(0, 1, t.array);
    // The Metal type, the levels, the slices and the plane.
    let (metal_type, levels, slices, plane) = match dimension {
        2 => (2, range(n[0], n[1], t.mips)?, all_slices?, 0),
        3 => (3, range(n[0], n[1], t.mips)?, range(n[2], n[3], t.array)?, 0),
        4 => (2, range(n[0], n[1], t.mips)?, all_slices?, n[2]),
        5 => (3, range(n[0], n[1], t.mips)?, range(n[2], n[3], t.array)?, n[4]),
        6 => (4, range(0, 1, 1)?, all_slices?, 0),
        7 => (8, range(0, 1, 1)?, range(n[0], n[1], t.array)?, 0),
        8 => (7, range(n[0], n[1], t.mips)?, all_slices?, 0),
        9 => (5, range(n[0], n[1], t.mips)?, range(0, 6, t.array)?, 0),
        10 => (6, range(n[0], n[1], t.mips)?, range(n[2], n[3].saturating_mul(6), t.array)?, 0),
        _ => return None,
    };
    // Red, green, blue, alpha, zero and one.
    let swizzle = [0, 3, 6, 9].map(|shift| [2, 3, 4, 5, 0, 1, 0, 0][(mapping >> shift & 7) as usize]);
    texture_view(body, dxgi, Portion { metal_type, levels, slices, plane: plane as usize, swizzle })
}
pub unsafe extern "win64" fn CreateShaderResourceView(
    _this: This<Device>, resource: This<Resource>, desc: *const ResourceViewDesc, handle: usize,
) {
    let view = resource.get().and_then(|r| {
        let view = shader_resource(&r.body, desc.as_ref());
        if view.is_none() {
            once(format!("a view of {:?} is not supported: {:?}", r.desc, desc.as_ref().map(|d| (d.format, d.dimension, d.n))));
        }
        view
    });
    write(handle, view.map(Arc::new));
}

/// D3D12_UNORDERED_ACCESS_VIEW_DESC
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct AccessViewDesc {
    format: u32,
    dimension: u32,
    n: [u32; 8],
}
fn unordered_access(body: &Arc<Body>, counter: Option<&Arc<Body>>, desc: Option<&AccessViewDesc>) -> Option<Descriptor> {
    let texture = body.desc();
    let (dxgi, dimension, n) = match (desc, texture) {
        (Some(d), _) => (d.format, d.dimension, d.n),
        (None, Some(t)) => {
            let dimension = if t.dimension == Dimension::D3 { 8 } else if t.array > 1 { 5 } else { 4 };
            (0, dimension, [0, 0, if dimension == 4 { 0 } else { u32::MAX }, 0, 0, 0, 0, 0])
        }
        (None, None) => return None,
    };
    const BUFFER: u32 = 1;
    const RAW: u32 = 1;
    if dimension == BUFFER {
        let first = u64::from(n[0]) | u64::from(n[1]) << 32;
        let e = Elements { first, count: n[2], stride: n[3], is_raw: n[6] & RAW != 0 };
        let mut view = buffer_view(body, dxgi, e, true)?;
        view.counter = counter.map(|c| (Arc::downgrade(c), n[4] as usize));
        return Some(view);
    }
    let t = texture?;
    let dxgi = if dxgi == 0 { t.format } else { dxgi };
    let levels = range(n[0], 1, t.mips)?;
    let one = range(0, 1, 1)?;
    let (metal_type, slices, plane) = match dimension {
        2 => (2, one, 0),
        3 => (3, range(n[1], n[2], t.array)?, 0),
        4 => (2, one, n[1]),
        5 => (3, range(n[1], n[2], t.array)?, n[3]),
        8 => (7, one, 0),
        _ => return None,
    };
    texture_view(body, dxgi, Portion { metal_type, levels, slices, plane: plane as usize, swizzle: NO_SWIZZLE })
}
pub unsafe extern "win64" fn CreateUnorderedAccessView(
    _this: This<Device>, resource: This<Resource>, counter: This<Resource>, desc: *const AccessViewDesc, handle: usize,
) {
    let counter = counter.get();
    let view = resource.get().and_then(|r| unordered_access(&r.body, counter.as_ref().map(|c| &c.body), desc.as_ref()));
    write(handle, view.map(Arc::new));
}

// --- Targets ---

/// The slices that a target view names, for an array and for a 3D texture.
fn target(body: &Arc<Body>, dxgi: u32, sub: Sub, count: u32, read_only: bool) -> Option<Descriptor> {
    let desc: &Desc = body.desc()?;
    let texture = body.texture(sub.plane)?;
    let base = msg!(texture, "pixelFormat"; usize) as u32;
    let mut pixel = format(if dxgi == 0 { desc.format } else { dxgi })?.pixel;
    if format::is_depth(base) {
        pixel = base;
    }
    let mut texture = texture;
    if pixel != base {
        let (levels, slices) = (desc.mips as usize, desc.array as usize);
        texture = body.view([pixel as usize, desc.metal_type(), 0, levels, 0, slices, sub.plane, usize::MAX], || {
            Obj::owned(msg!(texture, "newTextureViewWithPixelFormat:textureType:levels:slices:",
                pixel as usize => usize, desc.metal_type() => usize, Range { start: 0, len: levels } => Range,
                Range { start: 0, len: slices } => Range; Id))
        })?;
    }
    let (width, height, depth) = desc.size(sub.level);
    let is_3d = desc.dimension == Dimension::D3;
    let slices = count.min((if is_3d { depth } else { desc.array }).checked_sub(sub.slice)?);
    let mut view = Descriptor::new(body);
    view.target = Some(Target {
        attachment: Attachment { texture, pixel, level: sub.level, slice: sub.slice, is_3d },
        slices,
        size: (width, height),
        samples: desc.samples,
        read_only,
    });
    (sub.level < desc.mips && slices > 0).then_some(view)
}
/// D3D12_RENDER_TARGET_VIEW_DESC
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct TargetViewDesc {
    format: u32,
    dimension: u32,
    n: [u32; 4],
}
pub unsafe extern "win64" fn CreateRenderTargetView(
    _this: This<Device>, resource: This<Resource>, desc: *const TargetViewDesc, handle: usize,
) {
    let view = resource.get().and_then(|r| {
        let all = Sub { level: 0, slice: 0, plane: 0 };
        let Some(d) = desc.as_ref() else { return target(&r.body, 0, all, u32::MAX, false) };
        let n = d.n;
        let (sub, count) = match d.dimension {
            2 => (Sub { level: n[0], ..all }, 1),
            4 => (Sub { level: n[0], plane: n[1] as usize, ..all }, 1),
            3 | 8 => (Sub { level: n[0], slice: n[1], plane: 0 }, n[2]),
            5 => (Sub { level: n[0], slice: n[1], plane: n[3] as usize }, n[2]),
            6 => (all, 1),
            7 => (Sub { slice: n[0], ..all }, n[1]),
            other => {
                once(format!("drawing to the dimension {other} is not supported"));
                return None;
            }
        };
        target(&r.body, d.format, sub, count, false)
    });
    write(handle, view.map(Arc::new));
}
/// D3D12_DEPTH_STENCIL_VIEW_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DepthViewDesc {
    format: u32,
    dimension: u32,
    flags: u32,
    n: [u32; 3],
}
pub unsafe extern "win64" fn CreateDepthStencilView(
    _this: This<Device>, resource: This<Resource>, desc: *const DepthViewDesc, handle: usize,
) {
    const READ_ONLY: u32 = 1;
    let view = resource.get().and_then(|r| {
        let all = Sub { level: 0, slice: 0, plane: 0 };
        let Some(d) = desc.as_ref() else { return target(&r.body, 0, all, u32::MAX, false) };
        let n = d.n;
        let (sub, count) = match d.dimension {
            1 | 3 => (Sub { level: n[0], ..all }, 1),
            2 | 4 => (Sub { level: n[0], slice: n[1], plane: 0 }, n[2]),
            5 => (all, 1),
            6 => (Sub { slice: n[0], ..all }, n[1]),
            _ => return None,
        };
        target(&r.body, d.format, sub, count, d.flags & READ_ONLY != 0)
    });
    write(handle, view.map(Arc::new));
}

// --- Samplers ---

pub unsafe extern "win64" fn CreateSampler(this: This<Device>, desc: *const SamplerDesc, handle: usize) {
    let sampler = desc.as_ref().and_then(|d| this.sampler(d));
    let view = sampler.map(|sampler| {
        let mut view = Descriptor::new(&this.nothing);
        view.sampler = Some(sampler);
        Arc::new(view)
    });
    write(handle, view);
}
