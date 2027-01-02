//! Buffers and textures, and views of them.
use crate::calls::ten;
use crate::com::*;
use crate::device::{Device, Owner};
use crate::format::{self, format, Format};
use crate::global::Global;
use crate::memory::{Gpu, Memory};
use crate::metal::{Id, Obj, Origin, Pool, Range, Size};
use crate::dxgi;
use crate::shared::{self, Shared};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

pub const ID3D11_DEVICE_CHILD: Guid = guid(0x1841e5c8, 0x16b0, 0x489b, 0xbcc8_44cfb0d5deae);
const ID3D11_RESOURCE: Guid = guid(0xdc8e63f3, 0xd12b, 0x4952, 0xb47b_5e45026a862d);
const ID3D11_BUFFER: Guid = guid(0x48570b85, 0xd1ee, 0x4fcd, 0xa250_eb350722b037);
const ID3D11_TEXTURE1D: Guid = guid(0xf8fb5c27, 0xc6b3, 0x4f75, 0xa4c8_439af2ef564c);
pub const ID3D11_TEXTURE2D: Guid = guid(0x6f15aaf2, 0xd208, 0x4e89, 0x9ab4_489535d34f9c);
const ID3D11_TEXTURE3D: Guid = guid(0x037e866e, 0xf56d, 0x4357, 0xa8af_9dabbe6e250e);
const ID3D11_VIEW: Guid = guid(0x839d1216, 0xbb2e, 0x412b, 0xb7f4_a9dbebe08ed1);
const ID3D11_SHADER_RESOURCE_VIEW: Guid = guid(0xb0e06fe0, 0x8192, 0x4e1a, 0xb1ca_36d7414710b2);
const ID3D11_RENDER_TARGET_VIEW: Guid = guid(0xdfdba067, 0x0b8d, 0x4865, 0x875b_d7b4516cc164);
const ID3D11_DEPTH_STENCIL_VIEW: Guid = guid(0x9fdac92a, 0x1876, 0x48c3, 0xafad_25b94f84a9b6);
const ID3D11_UNORDERED_ACCESS_VIEW: Guid = guid(0x28acf509, 0x7f5c, 0x48f6, 0x8611_f316010a6380);

pub mod bind {
    pub const CONSTANT_BUFFER: u32 = 4;
    pub const SHADER_RESOURCE: u32 = 8;
    pub const STREAM_OUTPUT: u32 = 0x10;
    pub const RENDER_TARGET: u32 = 0x20;
    pub const DEPTH_STENCIL: u32 = 0x40;
    pub const UNORDERED_ACCESS: u32 = 0x80;
}
pub mod usage {
    pub const IMMUTABLE: u32 = 1;
    pub const DYNAMIC: u32 = 2;
    pub const STAGING: u32 = 3;
}
pub mod misc {
    pub const SHARED: u32 = 2;
    pub const TEXTURE_CUBE: u32 = 4;
    pub const STRUCTURED: u32 = 0x40;
    pub const KEYED_MUTEX: u32 = 0x100;
    pub const SHARED_NT_HANDLE: u32 = 0x800;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dimension {
    Buffer = 1,
    D1,
    D2,
    D3,
}
/// What all kinds of resources are made from. The width of a buffer is its size.
#[derive(Clone, Copy, Debug)]
pub struct Desc {
    pub dimension: Dimension,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mips: u32,
    pub array: u32,
    pub format: u32,
    pub samples: u32,
    pub quality: u32,
    pub usage: u32,
    pub bind: u32,
    pub cpu: u32,
    pub misc: u32,
    pub stride: u32,
}
/// Where a mip level is in linear memory.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub offset: usize,
    pub row: usize,
    /// The size of one layer of a 3D texture.
    pub slice: usize,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub rows: usize,
}
impl Desc {
    pub fn size(&self, level: u32) -> (u32, u32, u32) {
        let at = |n: u32| (n >> level).max(1);
        (at(self.width), at(self.height), at(self.depth))
    }
    pub fn full_mips(&self) -> u32 {
        32 - self.width.max(self.height).max(self.depth).leading_zeros()
    }
    pub fn planes(&self) -> usize {
        if self.format == format::NV12 { 2 } else { 1 }
    }
    /// The format of a plane.
    pub fn plane_format(&self, plane: usize) -> Format {
        let dxgi = if plane == 1 { format::R8G8_UNORM } else { self.format };
        let f = format(dxgi).unwrap();
        // Metal keeps both depth-stencil families in 8 bytes, but Direct3D keeps D24S8 in 4.
        match (plane, format::depth_stencil_bytes(self.format)) {
            (0, Some(bytes)) => Format { bytes, ..f },
            _ => f,
        }
    }
    /// The place of a subresource, after those before it.
    pub fn place(&self, subresource: u32, plane: usize) -> Place {
        let mut offset = 0;
        for i in 0..subresource {
            let p = self.level(i % self.mips, 0);
            offset += self.planes_size(&p);
        }
        let first = self.level(subresource % self.mips, 0);
        if plane == 0 {
            return Place { offset, ..first };
        }
        Place { offset: offset + first.slice, ..self.level(subresource % self.mips, 1) }
    }
    fn planes_size(&self, first: &Place) -> usize {
        let size = first.slice * first.depth as usize;
        if self.planes() == 2 { size + size.div_ceil(2) } else { size }
    }
    fn level(&self, level: u32, plane: usize) -> Place {
        const ROW_ALIGNMENT: usize = 64;
        let f = self.plane_format(plane);
        let (mut width, mut height, depth) = self.size(level);
        // Both planes have rows of the same length.
        let row = (width.div_ceil(f.block) * if plane == 1 { 1 } else { f.bytes }) as usize;
        let row = row.next_multiple_of(ROW_ALIGNMENT);
        if plane == 1 {
            (width, height) = (width.div_ceil(2), height.div_ceil(2));
        }
        let rows = height.div_ceil(f.block) as usize;
        Place { offset: 0, row, slice: row * rows, width, height, depth, rows }
    }
    pub fn linear_size(&self) -> usize {
        (0..self.mips * self.array).map(|i| self.planes_size(&self.level(i % self.mips, 0))).sum()
    }
    /// New memory for a buffer like this.
    pub fn memory(&self, gpu: &Arc<Gpu>) -> Option<crate::memory::Memory> {
        let is_written = self.bind & (bind::UNORDERED_ACCESS | bind::RENDER_TARGET | bind::STREAM_OUTPUT) != 0;
        let size = self.width as usize;
        if is_written { gpu.allocate_alone(size) } else { gpu.allocate(size) }
    }
    /// MTLTextureType
    pub fn metal_type(&self) -> usize {
        match (self.dimension, self.array > 1, self.samples > 1) {
            (Dimension::D3, ..) => 7,
            (_, false, false) => 2,
            (_, true, false) => 3,
            (_, false, true) => 4,
            (_, true, true) => 8,
        }
    }
}

pub enum Storage {
    /// The memory of a buffer is replaced when the program wants to overwrite all of it.
    Buffer(Mutex<Memory>),
    /// A staging texture.
    Linear(Memory),
    /// One Metal texture for each plane.
    Texture(Vec<Obj>),
}
pub struct Resource {
    pub owner: Owner,
    pub desc: Desc,
    pub storage: Storage,
    /// The serials of the last command buffers that use the memory, and that write to it.
    pub last_use: AtomicU64,
    pub last_write: AtomicU64,
    /// Stream output can resume after the buffer has been unbound, even in a different slot.
    pub stream_cursor: Mutex<(u32, u32)>,
    /// The last frame that had it as a target, and how many did so without a longer gap.
    drawn: Mutex<(u64, u32)>,
    /// Memory that the program fills at the moment, for each subresource of a dynamic texture.
    pub mapped: Mutex<Vec<(u32, Memory)>>,
    priority: AtomicU64,
    /// What other devices can open.
    pub shared: Option<Arc<Shared>>,
}
/// All resources are also resources of DXGI. The last interface is only for those that devices use in turn.
macro_rules! resource_interfaces {
    ($name:literal; $($own:tt)*) => {
        interfaces!(Resource, $name; $($own)*
            [shared::IDXGI_RESOURCE, shared::IDXGI_RESOURCE1, dxgi::IDXGI_DEVICE_SUB_OBJECT, dxgi::IDXGI_OBJECT] {
                (set_private::<Resource>) (set_private_interface::<Resource>) (get_private::<Resource>) "GetParent"
                (GetSubObjectDevice::<Resource>) (shared::GetSharedHandle) (shared::GetUsage) (shared::SetPriority)
                (shared::GetPriority) "CreateSubresourceSurface" (shared::CreateSharedHandle)
            }
            [shared::IDXGI_KEYED_MUTEX] {
                (set_private::<Resource>) (set_private_interface::<Resource>) (get_private::<Resource>) "GetParent"
                (GetSubObjectDevice::<Resource>) (shared::AcquireSync) (shared::ReleaseSync)
            })
    };
}
impl Class for Resource {
    fn interfaces(&self) -> &'static [Interface] {
        let all = self.all_interfaces();
        let takes_turns = self.shared.is_some() && self.desc.misc & misc::KEYED_MUTEX != 0;
        if takes_turns { all } else { &all[..all.len() - 1] }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Resource {
    pub fn new(owner: Owner, desc: Desc, storage: Storage, shared: Option<Arc<Shared>>) -> Resource {
        Resource {
            owner,
            desc,
            storage,
            last_use: AtomicU64::new(0),
            drawn: Mutex::new((0, 0)),
            last_write: AtomicU64::new(0),
            stream_cursor: Mutex::new((0, 0)),
            mapped: Mutex::new(Vec::new()),
            priority: AtomicU64::new(0xa000_0000), // normal
            shared,
        }
    }
    fn all_interfaces(&self) -> &'static [Interface] {
        match self.desc.dimension {
            Dimension::Buffer => resource_interfaces!("ID3D11Buffer";
                [ID3D11_BUFFER, ID3D11_RESOURCE, ID3D11_DEVICE_CHILD] {
                    (get_device::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority GetBufferDesc
                }
                [ten::ID3D10_BUFFER, ten::ID3D10_RESOURCE, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority
                    (ten::MapBuffer10) (ten::UnmapBuffer10) (ten::GetBufferDesc10)
                }),
            Dimension::D1 => resource_interfaces!("ID3D11Texture1D";
                [ID3D11_TEXTURE1D, ID3D11_RESOURCE, ID3D11_DEVICE_CHILD] {
                    (get_device::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority GetDesc1D
                }
                [ten::ID3D10_TEXTURE1D, ten::ID3D10_RESOURCE, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority
                    (ten::MapTexture1D10) (ten::UnmapTexture10) (ten::GetDesc1D10)
                }),
            Dimension::D2 => resource_interfaces!("ID3D11Texture2D";
                [ID3D11_TEXTURE2D, ID3D11_RESOURCE, ID3D11_DEVICE_CHILD] {
                    (get_device::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority GetDesc2D
                }
                [dxgi::IDXGI_SURFACE, dxgi::IDXGI_SURFACE1, dxgi::IDXGI_DEVICE_SUB_OBJECT, dxgi::IDXGI_OBJECT] {
                    (set_private::<Resource>) (set_private_interface::<Resource>) (get_private::<Resource>)
                    "GetParent" (GetSubObjectDevice::<Resource>) GetSurfaceDesc MapSurface UnmapSurface "GetDC" "ReleaseDC"
                }
                [ten::ID3D10_TEXTURE2D, ten::ID3D10_RESOURCE, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority
                    (ten::MapTexture2D10) (ten::UnmapTexture10) (ten::GetDesc2D10)
                }),
            Dimension::D3 => resource_interfaces!("ID3D11Texture3D";
                [ID3D11_TEXTURE3D, ID3D11_RESOURCE, ID3D11_DEVICE_CHILD] {
                    (get_device::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority GetDesc3D
                }
                [ten::ID3D10_TEXTURE3D, ten::ID3D10_RESOURCE, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<Resource>) (get_private::<Resource>) (set_private::<Resource>)
                    (set_private_interface::<Resource>) GetType SetEvictionPriority GetEvictionPriority
                    (ten::MapTexture3D10) (ten::UnmapTexture10) (ten::GetDesc3D10)
                }),
        }
    }
    /// The texture for a plane. None for buffers and staging textures.
    pub fn texture(&self, plane: usize) -> Option<Id> {
        match &self.storage {
            Storage::Texture(planes) => planes.get(plane).map(|t| t.0),
            _ => None,
        }
    }
    /// The memory of a buffer or of a staging texture.
    pub fn memory(&self) -> Option<Memory> {
        match &self.storage {
            Storage::Buffer(m) => Some(m.lock().unwrap().clone()),
            Storage::Linear(m) => Some(m.clone()),
            Storage::Texture(_) => None,
        }
    }
    /// Remembers that it is a target in the frame with this number.
    pub fn note_drawing(&self, frame: u64) {
        const GAP: u64 = 2;
        let (last, streak) = *self.drawn.lock().unwrap();
        if last != frame {
            *self.drawn.lock().unwrap() = (frame, if frame <= last + GAP { streak + 1 } else { 1 });
        }
    }
    /// Whether it has been a target in all of the last frames.
    pub fn is_always_drawn(&self) -> bool {
        self.drawn.lock().unwrap().1 >= 10
    }
    /// The Metal buffer that has the contents of a buffer, and where they start in it.
    pub fn place_in_metal(&self) -> Option<(Id, usize)> {
        match &self.storage {
            Storage::Buffer(m) => {
                let memory = m.lock().unwrap();
                Some((memory.buffer(), memory.offset))
            }
            Storage::Linear(m) => Some((m.buffer(), m.offset)),
            Storage::Texture(_) => None,
        }
    }
    pub fn note_use(&self, serial: u64, writes: bool) {
        // Most are used many times in a row, and looking is cheaper than storing.
        if self.last_use.load(SeqCst) != serial {
            self.last_use.store(serial, SeqCst);
        }
        if writes {
            self.last_write.store(serial, SeqCst);
        }
    }
}

/// D3D11_SUBRESOURCE_DATA
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Data {
    pub memory: *const u8,
    pub row: u32,
    pub slice: u32,
}
narrow::shape!(Data { memory: *const u8, row: u32, slice: u32 });

/// Copies rows with a length that the source and the target have in common.
pub unsafe fn copy_rows(from: *const u8, from_row: usize, to: *mut u8, to_row: usize, len: usize, rows: usize) {
    if from_row == to_row && len == to_row {
        return std::ptr::copy_nonoverlapping(from, to, len * rows);
    }
    for y in 0..rows {
        std::ptr::copy_nonoverlapping(from.add(y * from_row), to.add(y * to_row), len);
    }
}
/// The number of bytes in a row of a mip level that have a meaning.
pub fn row_bytes(f: &Format, width: u32) -> usize {
    (width.div_ceil(f.block) * f.bytes) as usize
}

/// Makes a texture for each plane.
pub fn new_texture(device: Id, desc: &Desc) -> Option<Vec<Obj>> {
    new_texture_of(device, desc, false)
}
/// The texture or the buffer in memory that other processes use too.
pub fn storage_in(global: &Global, gpu: &Arc<Gpu>, desc: &Desc) -> Option<Storage> {
    let _pool = Pool::new();
    if desc.dimension == Dimension::Buffer {
        let buffer = global.buffer(gpu.device)?;
        return Some(Storage::Buffer(Mutex::new(gpu.around(buffer, global.address(), desc.width as usize))));
    }
    let descriptor = descriptors(desc, false, true)?.pop()?;
    Some(Storage::Texture(vec![global.texture(gpu.device, &descriptor)?]))
}
/// A sparse texture has no memory until tiles of a heap are mapped to it.
pub fn new_texture_of(device: Id, desc: &Desc, is_sparse: bool) -> Option<Vec<Obj>> {
    new_texture_with(device, desc, is_sparse, None)
}
/// A texture whose memory is placed in a heap.
pub fn new_texture_in_heap(device: Id, desc: &Desc, heap: Id, offset: usize) -> Option<Vec<Obj>> {
    new_texture_with(device, desc, false, Some((heap, offset)))
}
fn new_texture_with(device: Id, desc: &Desc, is_sparse: bool, heap: Option<(Id, usize)>) -> Option<Vec<Obj>> {
    let _pool = Pool::new();
    let mut end = heap.map_or(0, |(_, offset)| offset);
    let make = |d: Obj| Obj::owned(match heap {
        Some((heap, _)) => {
            let room = size_in_heap(device, &d);
            let offset = end.next_multiple_of(room.align.max(1));
            end = offset + room.size;
            msg!(heap, "newTextureWithDescriptor:offset:", d.0 => Id, offset => usize; Id)
        }
        None => msg!(device, "newTextureWithDescriptor:", d.0 => Id; Id),
    });
    let planes: Vec<Obj> = descriptors(desc, is_sparse, heap.is_some())?.into_iter().map(make).collect::<Option<_>>()?;
    for plane in planes.iter().filter(|_| heap.is_none() && !is_sparse) {
        crate::usage::note(plane.0, desc.linear_size() / planes.len() * desc.samples as usize, || {
            let size = if desc.width.max(desc.height) >= 1024 { format!("{}x{}", desc.width, desc.height) } else { "small".into() };
            format!("textures, {size}, format {}, bind {:#x}, mips {}, samples {}", desc.format, desc.bind, (desc.mips > 1) as u32, desc.samples)
        });
    }
    Some(planes)
}
/// MTLSizeAndAlign
#[repr(C)]
#[derive(Clone, Copy)]
struct Room {
    size: usize,
    align: usize,
}
fn size_in_heap(device: Id, descriptor: &Obj) -> Room {
    msg!(device, "heapTextureSizeAndAlignWithDescriptor:", descriptor.0 => Id; Room)
}
/// The size and the alignment of a texture in a heap. Metal needs more than the texels take, and does not notice
/// when a texture reaches into what comes after it.
pub fn room_in_heap(desc: &Desc) -> Option<(usize, usize)> {
    let _pool = Pool::new();
    let device = crate::metal::device()?;
    let (mut end, mut align) = (0usize, 1);
    for d in descriptors(desc, false, true)? {
        let room = size_in_heap(device, &d);
        end = end.next_multiple_of(room.align.max(1)) + room.size;
        align = align.max(room.align);
    }
    Some((end, align))
}
/// Describes a texture for each plane.
fn descriptors(desc: &Desc, is_sparse: bool, is_shared: bool) -> Option<Vec<Obj>> {
    let mut planes = Vec::new();
    for plane in 0..desc.planes() {
        let mut pixel = desc.plane_format(plane).pixel;
        if desc.bind & bind::DEPTH_STENCIL != 0 {
            pixel = format::depth(desc.format)?;
        }
        if pixel == 0 {
            return None;
        }
        let (mut width, mut height) = (desc.width, desc.height);
        if plane == 1 {
            (width, height) = (width.div_ceil(2), height.div_ceil(2));
        }
        const READ: usize = 1;
        const WRITE: usize = 2;
        const TARGET: usize = 4;
        const VIEWS: usize = 0x10;
        let mut usage = READ;
        if desc.bind & bind::UNORDERED_ACCESS != 0 {
            // All views of a texture share its usage, so it must have the format for atomic functions itself.
            const R32G32_TYPELESS: u32 = 15;
            const R32G32_UINT: u32 = 17;
            if desc.format == R32G32_TYPELESS {
                pixel = format::format(R32G32_UINT)?.pixel;
            }
            usage |= WRITE | crate::metal::long_atomic_usage(pixel) | crate::metal::texture_atomic_usage(pixel);
        }
        if desc.bind & (bind::RENDER_TARGET | bind::DEPTH_STENCIL) != 0 {
            usage |= TARGET;
        }
        // The graphics card compresses textures worse if they can have views of other formats. Metal does not need to
        // be told about those that only differ in sRGB. These two have no other views, except for writing numbers.
        const B8G8R8A8_TYPELESS: u32 = 90;
        const B8G8R8X8_TYPELESS: u32 = 92;
        let differs_in_srgb = matches!(desc.format, B8G8R8A8_TYPELESS | B8G8R8X8_TYPELESS)
            && desc.bind & bind::UNORDERED_ACCESS == 0;
        if format::is_typeless(desc.format) && !differs_in_srgb || format::is_depth(pixel) {
            usage |= VIEWS;
        }
        const SHARED: usize = 0;
        const PRIVATE: usize = 2;
        let d = crate::metal::new(c"MTLTextureDescriptor");
        msg!(d.0, "setTextureType:", desc.metal_type() => usize; ());
        msg!(d.0, "setPixelFormat:", pixel as usize => usize; ());
        msg!(d.0, "setWidth:", width as usize => usize; ());
        msg!(d.0, "setHeight:", height as usize => usize; ());
        msg!(d.0, "setDepth:", desc.depth as usize => usize; ());
        msg!(d.0, "setMipmapLevelCount:", desc.mips as usize => usize; ());
        msg!(d.0, "setSampleCount:", desc.samples as usize => usize; ());
        msg!(d.0, "setArrayLength:", desc.array as usize => usize; ());
        msg!(d.0, "setStorageMode:", if is_shared { SHARED } else { PRIVATE } => usize; ());
        msg!(d.0, "setUsage:", usage => usize; ());
        if is_sparse {
            msg!(d.0, "setPlacementSparsePageSize:", crate::metal::PAGE_64_KB => usize; ());
        }
        planes.push(d);
    }
    Some(planes)
}

/// Fills a new texture. Runs before all commands that are not sent off yet.
unsafe fn fill(device: &Device, desc: &Desc, planes: &[Obj], data: narrow::List<Data>) {
    let _pool = Pool::new();
    let commands = msg!(device.gpu.queue.0, "commandBuffer"; Id);
    let blit = msg!(commands, "blitCommandEncoder"; Id);
    for sub in 0..desc.mips * desc.array {
        let data = data.get(sub as usize);
        for (plane, texture) in planes.iter().enumerate() {
            let place = desc.place(sub, plane);
            let f = desc.plane_format(plane);
            let len = row_bytes(&f, place.width);
            let slice = len * place.rows;
            const SHARED: usize = 0;
            let size = slice * place.depth as usize;
            let Some(buffer) =
                Obj::owned(msg!(device.gpu.device, "newBufferWithLength:options:", size => usize, SHARED => usize; Id))
            else {
                continue;
            };
            let to = msg!(buffer.0, "contents"; *mut u8);
            let from = if plane == 1 { data.memory.add(data.row as usize * desc.height as usize) } else { data.memory };
            for z in 0..place.depth as usize {
                copy_rows(from.add(z * data.slice as usize), data.row as usize, to.add(z * slice), len, len, place.rows);
            }
            msg!(blit,
                "copyFromBuffer:sourceOffset:sourceBytesPerRow:sourceBytesPerImage:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",
                buffer.0 => Id, 0 => usize, len => usize, slice => usize,
                Size { width: place.width as usize, height: place.height as usize, depth: place.depth as usize } => Size,
                texture.0 => Id, (sub / desc.mips) as usize => usize, (sub % desc.mips) as usize => usize,
                Origin::default() => Origin; ());
        }
    }
    msg!(blit, "endEncoding"; ());
    msg!(commands, "commit"; ());
}

/// Checks a description and makes the resource. With `out` null it only checks.
pub unsafe fn create(device: &Ref<Device>, mut desc: Desc, data: narrow::List<Data>, out: *mut usize) -> Hresult {
    let is_buffer = desc.dimension == Dimension::Buffer;
    let biggest = match desc.dimension {
        Dimension::Buffer => u32::MAX,
        Dimension::D3 => 2048,
        _ => 16384,
    };
    let in_range = |n: u32, most: u32| (1..=most).contains(&n);
    if !in_range(desc.width, biggest) || !in_range(desc.height, 16384) || !in_range(desc.depth, 2048)
        || !in_range(desc.array, 2048) || desc.usage > usage::STAGING
        || (desc.usage == usage::IMMUTABLE && data.is_null())
    {
        return E_INVALIDARG;
    }
    if desc.mips == 0 {
        desc.mips = desc.full_mips();
    }
    if !is_buffer {
        let Some(f) = format(desc.format) else {
            crate::once(format!("textures of the format {} are not supported", desc.format));
            return E_INVALIDARG;
        };
        let depth_is_wrong = desc.bind & bind::DEPTH_STENCIL != 0 && format::depth(desc.format).is_none();
        if f.pixel == 0 || desc.mips > desc.full_mips() || depth_is_wrong {
            return E_INVALIDARG;
        }
        if desc.samples > 1 && (desc.mips != 1 || !device.has_samples(desc.samples)) {
            return E_INVALIDARG;
        }
    }
    if out.is_null() {
        return S_FALSE;
    }
    let is_shared = desc.misc & (misc::SHARED | misc::KEYED_MUTEX) != 0 && desc.usage != usage::STAGING;
    // If this is not possible, other devices of this process can still open it.
    let global = is_shared.then(|| if is_buffer { Global::for_buffer(&desc) } else { Global::for_texture(&desc) }).flatten()
        .and_then(|global| storage_in(&global, &device.gpu, &desc).map(|storage| (global, storage)));
    let (global, known) = global.map_or((None, None), |(global, storage)| (Some(global), Some(storage)));
    let storage = if is_buffer {
        let memory = match known {
            Some(Storage::Buffer(memory)) => memory.into_inner().unwrap(),
            _ => match desc.memory(&device.gpu) {
                Some(memory) => memory,
                None => return E_OUTOFMEMORY,
            },
        };
        if data.is_null() {
            memory.contents().write_bytes(0, desc.width as usize);
        } else {
            std::ptr::copy_nonoverlapping(data.read().memory, memory.contents(), desc.width as usize);
        }
        Storage::Buffer(Mutex::new(memory))
    } else if desc.usage == usage::STAGING {
        let size = desc.linear_size();
        let Some(memory) = device.gpu.allocate(size) else { return E_OUTOFMEMORY };
        memory.contents().write_bytes(0, size);
        for sub in 0..if data.is_null() { 0 } else { desc.mips * desc.array } {
            let data = data.get(sub as usize);
            for plane in 0..desc.planes() {
                let place = desc.place(sub, plane);
                let len = row_bytes(&desc.plane_format(plane), place.width);
                let from = data.memory.add(plane * data.row as usize * desc.height as usize);
                for z in 0..place.depth as usize {
                    let to = memory.contents().add(place.offset + z * place.slice);
                    copy_rows(from.add(z * data.slice as usize), data.row as usize, to, place.row, len, place.rows);
                }
            }
        }
        Storage::Linear(memory)
    } else {
        let planes = match known {
            Some(Storage::Texture(planes)) => Some(planes),
            _ => new_texture(device.gpu.device, &desc),
        };
        let Some(planes) = planes else { return E_INVALIDARG };
        if !data.is_null() && desc.samples == 1 {
            fill(device, &desc, &planes, data);
        }
        Storage::Texture(planes)
    };
    let shared = if is_shared { Shared::new(&device.gpu, &desc, &storage, global, None) } else { None };
    if shared.is_some() && !is_buffer && !data.is_null() {
        // Other devices wait for the commands of the context. So the filling has to be followed by some.
        let _pool = Pool::new();
        device.context().lock().commit();
    }
    Ref::new(Resource::new(Owner::new(device), desc, storage, shared)).give_to(out);
    S_OK
}

pub unsafe extern "win64" fn get_device<T: Class + HasOwner>(this: This<T>, out: *mut usize) {
    this.owner().device().give_to(out);
}
pub trait HasOwner {
    fn owner(&self) -> &Owner;
}
impl HasOwner for Resource {
    fn owner(&self) -> &Owner {
        &self.owner
    }
}
impl HasOwner for View {
    fn owner(&self) -> &Owner {
        &self.owner
    }
}
/// The one of IDXGIDeviceSubObject.
pub unsafe extern "win64" fn GetSubObjectDevice<T: Class + HasOwner>(this: This<T>, id: *const Guid, out: *mut usize) -> Hresult {
    query(from_address::<Device>(this.owner().device().address()), id, out)
}

unsafe extern "win64" fn GetType(this: This<Resource>, out: *mut u32) {
    *out = this.desc.dimension as u32;
}
pub unsafe extern "win64" fn SetEvictionPriority(this: This<Resource>, priority: u32) {
    this.priority.store(priority.into(), SeqCst);
}
pub unsafe extern "win64" fn GetEvictionPriority(this: This<Resource>) -> u32 {
    this.priority.load(SeqCst) as u32
}
unsafe extern "win64" fn GetBufferDesc(this: This<Resource>, out: *mut [u32; 6]) {
    let d = &this.desc;
    *out = [d.width, d.usage, d.bind, d.cpu, d.misc, d.stride];
}
unsafe extern "win64" fn GetDesc1D(this: This<Resource>, out: *mut [u32; 8]) {
    let d = &this.desc;
    *out = [d.width, d.mips, d.array, d.format, d.usage, d.bind, d.cpu, d.misc];
}
unsafe extern "win64" fn GetDesc2D(this: This<Resource>, out: *mut [u32; 11]) {
    let d = &this.desc;
    *out = [d.width, d.height, d.mips, d.array, d.format, d.samples, d.quality, d.usage, d.bind, d.cpu, d.misc];
}
unsafe extern "win64" fn GetDesc3D(this: This<Resource>, out: *mut [u32; 9]) {
    let d = &this.desc;
    *out = [d.width, d.height, d.depth, d.mips, d.format, d.usage, d.bind, d.cpu, d.misc];
}
unsafe extern "win64" fn GetSurfaceDesc(this: This<Resource>, out: *mut [u32; 5]) -> Hresult {
    let d = &this.desc;
    *out = [d.width, d.height, d.format, d.samples, d.quality];
    S_OK
}
unsafe extern "win64" fn MapSurface(this: This<Resource>, out: *mut (i32, *mut u8), flags: u32) -> Hresult {
    const READ: u32 = 1;
    const DISCARD: u32 = 4;
    let how = match flags {
        READ => 1,
        f if f & DISCARD != 0 => 4,
        f if f & READ != 0 => 3,
        _ => 2,
    };
    let mut mapped = crate::context::Mapped::default();
    let result = this.owner.device().context().map(&this.object(), 0, how, 0, &mut mapped);
    *out = (mapped.row as i32, mapped.memory);
    result
}
unsafe extern "win64" fn UnmapSurface(this: This<Resource>) -> Hresult {
    this.owner.device().context().unmap(&this.object(), 0);
    S_OK
}

// --- Views ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewKind {
    ShaderResource,
    RenderTarget,
    DepthStencil,
    UnorderedAccess,
}
/// The dimensions as shader resource views number them.
mod dim {
    pub const BUFFER: u32 = 1;
    pub const D1: u32 = 2;
    pub const D1_ARRAY: u32 = 3;
    pub const D2: u32 = 4;
    pub const D2_ARRAY: u32 = 5;
    pub const MULTI: u32 = 6;
    pub const MULTI_ARRAY: u32 = 7;
    pub const D3: u32 = 8;
    pub const CUBE: u32 = 9;
    pub const CUBE_ARRAY: u32 = 10;
    pub const BUFFER_EX: u32 = 11;
}

/// What a view of a buffer covers.
#[derive(Clone, Copy, Debug)]
pub struct Bytes {
    pub start: usize,
    pub len: usize,
    /// The shader knows the format, instead of the graphics card.
    pub is_raw: bool,
}
pub struct View {
    owner: Owner,
    pub kind: ViewKind,
    pub resource: Ref<Resource>,
    /// The description, as the program gets it back.
    desc: [u32; 6],
    pub format: u32,
    pub pixel: u32,
    pub first_level: u32,
    pub levels: u32,
    /// Slices of an array, or of a 3D texture that is drawn to.
    pub first_slice: u32,
    pub slices: u32,
    /// The Metal texture for a shader, or for drawing.
    pub texture: Option<Obj>,
    pub bytes: Option<Bytes>,
    /// The texture for a buffer with a format, and the memory that it is for.
    texels: Mutex<Option<(usize, Obj)>>,
    /// The counter of a structured buffer.
    pub counter: Mutex<Option<Memory>>,
    /// The depth or the stencil is not written.
    pub read_only: bool,
}
impl Class for View {
    fn interfaces(&self) -> &'static [Interface] {
        match self.kind {
            ViewKind::ShaderResource => interfaces!(View, "ID3D11ShaderResourceView";
                [ID3D11_SHADER_RESOURCE_VIEW, ID3D11_VIEW, ID3D11_DEVICE_CHILD] {
                    (get_device::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    GetResource (GetViewDesc::<6>)
                }
                [ten::ID3D10_SHADER_RESOURCE_VIEW, ten::ID3D10_SHADER_RESOURCE_VIEW1, ten::ID3D10_VIEW, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    (ten::GetResource10) (GetViewDesc::<6>) (GetViewDesc::<6>)
                }),
            ViewKind::RenderTarget => interfaces!(View, "ID3D11RenderTargetView";
                [ID3D11_RENDER_TARGET_VIEW, ID3D11_VIEW, ID3D11_DEVICE_CHILD] {
                    (get_device::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    GetResource (GetViewDesc::<5>)
                }
                [ten::ID3D10_RENDER_TARGET_VIEW, ten::ID3D10_VIEW, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    (ten::GetResource10) (GetViewDesc::<5>)
                }),
            ViewKind::DepthStencil => interfaces!(View, "ID3D11DepthStencilView";
                [ID3D11_DEPTH_STENCIL_VIEW, ID3D11_VIEW, ID3D11_DEVICE_CHILD] {
                    (get_device::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    GetResource (GetViewDesc::<6>)
                }
                [ten::ID3D10_DEPTH_STENCIL_VIEW, ten::ID3D10_VIEW, ten::ID3D10_DEVICE_CHILD] {
                    (ten::GetDevice10::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    (ten::GetResource10) GetDepthViewDesc10
                }),
            ViewKind::UnorderedAccess => interfaces!(View, "ID3D11UnorderedAccessView";
                [ID3D11_UNORDERED_ACCESS_VIEW, ID3D11_VIEW, ID3D11_DEVICE_CHILD] {
                    (get_device::<View>) (get_private::<View>) (set_private::<View>) (set_private_interface::<View>)
                    GetResource (GetViewDesc::<5>)
                }),
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
unsafe extern "win64" fn GetResource(this: This<View>, out: *mut usize) {
    this.resource.give_to(out);
}
unsafe extern "win64" fn GetViewDesc<const N: usize>(this: This<View>, out: *mut [u32; N]) {
    (*out).copy_from_slice(&this.desc[..N]);
}
/// Direct3D 10 has no flags after the format and the dimension.
unsafe extern "win64" fn GetDepthViewDesc10(this: This<View>, out: *mut [u32; 5]) {
    let d = &this.desc;
    *out = [d[0], d[1], d[3], d[4], d[5]];
}

impl View {
    /// Whether both views have a part of a texture in common.
    pub fn overlaps(&self, other: &View) -> bool {
        let meet = |a: u32, a_len: u32, b: u32, b_len: u32| a < b.saturating_add(b_len) && b < a.saturating_add(a_len);
        self.resource == other.resource
            && meet(self.first_level, self.levels, other.first_level, other.levels)
            && (self.resource.desc.dimension == Dimension::D3
                || meet(self.first_slice, self.slices, other.first_slice, other.slices))
    }
    /// How many texels of the texture for a buffer come before the view, with `format::TRIPLE`.
    pub fn lead(&self) -> u32 {
        if self.bytes.is_none() {
            return 0; // as for nearly all views, and quicker than what follows
        }
        match (self.bytes, format(self.format).and_then(Format::in_buffer), self.resource.memory()) {
            (Some(bytes), Some((f, triple)), Some(memory)) if !bytes.is_raw => {
                texels_before(f, memory.offset + bytes.start) | triple
            }
            _ => 0,
        }
    }
    /// The texture for a buffer with a format. It changes together with the memory.
    pub fn texels(&self, memory: &Memory) -> Option<Id> {
        let bytes = self.bytes?;
        let mut texels = self.texels.lock().unwrap();
        if let Some((id, texture)) = &*texels {
            if *id == memory.id() {
                return Some(texture.0);
            }
        }
        let _pool = Pool::new();
        let Some((f, triple)) = format(self.format)?.in_buffer() else {
            crate::once(format!("buffers cannot have the format {}", self.format));
            return None;
        };
        if triple != 0 && self.kind == ViewKind::UnorderedAccess {
            crate::once("shaders cannot write texels of three numbers".into());
            return None;
        }
        let device = self.owner.device().gpu.device;
        let alignment = msg!(device, "minimumTextureBufferAlignmentForPixelFormat:", f.pixel as usize => usize; usize);
        let start = memory.offset + bytes.start;
        let offset = start - start % alignment;
        let len = start - offset + bytes.len;
        const SHARED: usize = 0;
        const READ: usize = 1;
        const READ_WRITE: usize = 3;
        let usage = if self.kind == ViewKind::UnorderedAccess { READ_WRITE } else { READ };
        let count = len / f.bytes as usize;
        let d = msg!(crate::metal::class(c"MTLTextureDescriptor"),
            "textureBufferDescriptorWithPixelFormat:width:resourceOptions:usage:",
            f.pixel as usize => usize, count => usize, SHARED => usize, usage => usize; Id);
        let texture = Obj::owned(msg!(memory.buffer(), "newTextureWithDescriptor:offset:bytesPerRow:",
            d => Id, offset => usize, len.next_multiple_of(alignment) => usize; Id))?;
        let id = texture.0;
        *texels = Some((memory.id(), texture));
        Some(id)
    }
}

/// Metal wants the texture for a part of a buffer to start at a multiple of 16 bytes, so it starts earlier than the
/// view, and shaders skip this many texels.
pub fn texels_before(f: crate::format::Format, start: usize) -> u32 {
    let Some(device) = crate::metal::device() else { return 0 };
    let alignment = msg!(device, "minimumTextureBufferAlignmentForPixelFormat:", f.pixel as usize => usize; usize);
    let bytes = f.bytes.max(1) as usize;
    if start % alignment % bytes != 0 {
        crate::once(format!("a view starts at byte {start} of a buffer, between two texels"));
    }
    (start % alignment / bytes) as u32
}
/// The description of a view of the whole resource.
fn whole(kind: ViewKind, r: &Desc) -> [u32; 6] {
    const ALL: u32 = u32::MAX;
    let is_srv = kind == ViewKind::ShaderResource;
    let (dimension, numbers) = match (r.dimension, r.array > 1, r.samples > 1) {
        (Dimension::Buffer, ..) => (dim::BUFFER, [0, r.width / r.stride.max(1), 0, 0]),
        (Dimension::D3, ..) => (dim::D3, if is_srv { [0, ALL, 0, 0] } else { [0, 0, ALL, 0] }),
        _ if is_srv && r.misc & misc::TEXTURE_CUBE != 0 => {
            if r.array > 6 { (dim::CUBE_ARRAY, [0, ALL, 0, r.array / 6]) } else { (dim::CUBE, [0, ALL, 0, 0]) }
        }
        (Dimension::D1, false, _) => (dim::D1, [0, if is_srv { ALL } else { 0 }, 0, 0]),
        (Dimension::D1, true, _) => (dim::D1_ARRAY, if is_srv { [0, ALL, 0, r.array] } else { [0, 0, r.array, 0] }),
        (_, false, false) => (dim::D2, [0, if is_srv { ALL } else { 0 }, 0, 0]),
        (_, true, false) => (dim::D2_ARRAY, if is_srv { [0, ALL, 0, r.array] } else { [0, 0, r.array, 0] }),
        (_, false, true) => (dim::MULTI, [0; 4]),
        (_, true, true) => (dim::MULTI_ARRAY, [0, r.array, 0, 0]),
    };
    if kind == ViewKind::DepthStencil {
        // Has flags in front of the numbers, and other dimensions.
        return [r.format, dimension - 1, 0, numbers[0], numbers[1], numbers[2]];
    }
    [r.format, dimension, numbers[0], numbers[1], numbers[2], numbers[3]]
}

pub unsafe fn create_view(
    device: &Ref<Device>, kind: ViewKind, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    let Some(resource) = resource.get() else { return E_INVALIDARG };
    let r = resource.desc;
    let mut desc = if desc.is_null() {
        whole(kind, &r)
    } else {
        // Render target and unordered access views have only three numbers.
        let count = if matches!(kind, ViewKind::ShaderResource | ViewKind::DepthStencil) { 6 } else { 5 };
        let mut all = [0; 6];
        all[..count].copy_from_slice(std::slice::from_raw_parts(desc, count));
        all
    };
    if desc[0] == 0 {
        desc[0] = r.format;
    }
    let (dimension, numbers) = match kind {
        ViewKind::DepthStencil => (desc[1] + 1, [desc[3], desc[4], desc[5], 0]),
        _ => (desc[1], [desc[2], desc[3], desc[4], desc[5]]),
    };
    let is_srv = kind == ViewKind::ShaderResource;
    let mut view = View {
        owner: Owner::new(device),
        kind,
        resource: resource.clone(),
        desc,
        format: desc[0],
        pixel: 0,
        first_level: 0,
        levels: 1,
        first_slice: 0,
        slices: 1,
        texture: None,
        bytes: None,
        texels: Mutex::new(None),
        counter: Mutex::new(None),
        read_only: kind == ViewKind::DepthStencil && desc[2] & 1 != 0,
    };

    if r.dimension == Dimension::Buffer {
        if !matches!(dimension, dim::BUFFER | dim::BUFFER_EX) || kind == ViewKind::DepthStencil {
            return E_INVALIDARG;
        }
        if kind == ViewKind::RenderTarget {
            crate::once("drawing to buffers is not supported".into());
            return E_NOTIMPL;
        }
        const RAW: u32 = 1;
        let has_flags = dimension == dim::BUFFER_EX || !is_srv;
        let is_raw = has_flags && numbers[2] & RAW != 0;
        let element = if is_raw {
            4
        } else if r.misc & misc::STRUCTURED != 0 {
            r.stride.max(4)
        } else {
            let Some(f) = format(view.format) else { return E_INVALIDARG };
            view.pixel = f.pixel;
            f.bytes
        } as usize;
        let (first, count) = (numbers[0] as usize, numbers[1] as usize);
        let start = first * element;
        if start >= r.width as usize {
            return E_INVALIDARG;
        }
        let len = (count * element).min(r.width as usize - start);
        view.bytes = Some(Bytes { start, len, is_raw: is_raw || r.misc & misc::STRUCTURED != 0 });
        const APPEND_OR_COUNTER: u32 = 2 | 4;
        if kind == ViewKind::UnorderedAccess && numbers[2] & APPEND_OR_COUNTER != 0 {
            let Some(memory) = device.gpu.allocate(4) else { return E_OUTOFMEMORY };
            (memory.contents() as *mut u32).write(0);
            view.counter = Mutex::new(Some(memory));
        }
    } else {
        let Some(mut f) = format(view.format) else { return E_INVALIDARG };
        let mut plane = 0;
        if r.format == format::NV12 && view.format == format::R8G8_UNORM {
            plane = 1;
        }
        let Some(texture) = resource.texture(plane) else { return E_INVALIDARG };
        let base = msg!(texture, "pixelFormat"; usize) as u32;
        if format::is_depth(base) && !format::is_depth(f.pixel) {
            f.pixel = base; // a depth buffer that is read as a number
        }
        view.pixel = f.pixel;
        let array_from = |first: u32, count: u32| (first, count.min(r.array.saturating_sub(first)));
        let (levels, (first, slices)) = match dimension {
            dim::D1 | dim::D2 | dim::CUBE | dim::D3 if is_srv => {
                (numbers[1], (0, if dimension == dim::CUBE { 6 } else { 1 }))
            }
            dim::D1_ARRAY | dim::D2_ARRAY if is_srv => (numbers[1], array_from(numbers[2], numbers[3])),
            dim::CUBE_ARRAY if is_srv => (numbers[1], array_from(numbers[2], numbers[3].saturating_mul(6))),
            dim::MULTI => (1, (0, 1)),
            dim::MULTI_ARRAY => (1, array_from(numbers[0], numbers[1])),
            dim::D1 | dim::D2 => (1, (0, 1)),
            dim::D1_ARRAY | dim::D2_ARRAY => (1, array_from(numbers[1], numbers[2])),
            dim::D3 => {
                let depth = r.size(numbers[0]).2;
                (1, (numbers[1], numbers[2].min(depth.saturating_sub(numbers[1]))))
            }
            _ => return E_INVALIDARG,
        };
        view.first_level = if matches!(dimension, dim::MULTI | dim::MULTI_ARRAY) { 0 } else { numbers[0] };
        if view.first_level >= r.mips || slices == 0 {
            return E_INVALIDARG;
        }
        view.levels = levels.min(r.mips - view.first_level);
        (view.first_slice, view.slices) = (first, slices);

        let is_target = matches!(kind, ViewKind::RenderTarget | ViewKind::DepthStencil);
        let is_multi = matches!(dimension, dim::MULTI | dim::MULTI_ARRAY);
        if !is_target && is_multi && r.samples == 1 {
            // Metal has no such views, and shaders for several samples cannot read this one.
            crate::once("a view for several samples of a texture with one is not supported".into());
        }
        let metal_type = if is_target {
            r.metal_type()
        } else {
            match dimension {
                dim::D1 | dim::D2 => 2,
                dim::D1_ARRAY | dim::D2_ARRAY => 3,
                dim::MULTI => if r.samples > 1 { 4 } else { 2 },
                dim::MULTI_ARRAY => if r.samples > 1 { 8 } else { 3 },
                dim::D3 => 7,
                dim::CUBE => 5,
                _ => 6,
            }
        };
        // A target chooses its level and slice when it is drawn to.
        let (mut level_range, mut slice_range) = (
            Range { start: view.first_level as usize, len: view.levels as usize },
            Range { start: first as usize, len: slices as usize },
        );
        if is_target {
            level_range = Range { start: 0, len: r.mips as usize };
            slice_range = Range { start: 0, len: r.array as usize };
        } else if dimension == dim::D3 {
            slice_range = Range { start: 0, len: 1 };
        }
        let swizzle = if is_srv { f.swizzle } else { None };
        let is_whole = metal_type == r.metal_type() && level_range.len == r.mips as usize
            && slice_range.len == r.array as usize;
        view.texture = if f.pixel == base && is_whole && swizzle.is_none() {
            Obj::retain(texture)
        } else if let Some(swizzle) = swizzle {
            Obj::owned(msg!(texture, "newTextureViewWithPixelFormat:textureType:levels:slices:swizzle:",
                f.pixel as usize => usize, metal_type => usize, level_range => Range, slice_range => Range,
                u32::from_le_bytes(swizzle) => u32; Id))
        } else {
            Obj::owned(msg!(texture, "newTextureViewWithPixelFormat:textureType:levels:slices:",
                f.pixel as usize => usize, metal_type => usize, level_range => Range, slice_range => Range; Id))
        };
        if view.texture.is_none() {
            return E_INVALIDARG;
        }
    }
    if out.is_null() {
        return S_FALSE;
    }
    Ref::new(view).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn CreateShaderResourceView(
    this: This<Device>, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    create_view(&this.object(), ViewKind::ShaderResource, resource, desc, out)
}
pub unsafe extern "win64" fn CreateUnorderedAccessView(
    this: This<Device>, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    create_view(&this.object(), ViewKind::UnorderedAccess, resource, desc, out)
}
pub unsafe extern "win64" fn CreateRenderTargetView(
    this: This<Device>, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    create_view(&this.object(), ViewKind::RenderTarget, resource, desc, out)
}
pub unsafe extern "win64" fn CreateDepthStencilView(
    this: This<Device>, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    create_view(&this.object(), ViewKind::DepthStencil, resource, desc, out)
}
