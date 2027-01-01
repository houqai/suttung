//! Heaps, buffers and textures, and where they are in the address space of the graphics card.
use super::direct::{ReadFromSubresource, WriteToSubresource};
use super::newer::{GetProtectedResourceSession, ResourceDesc1};
use super::*;
use crate::format::{self, format};
use crate::metal::{self, Id, Obj, Pool};
use crate::{once, HOST};
use super::tiles::TILE;
use crate::resource::{bind, new_texture, new_texture_in_heap, new_texture_of, Desc, Dimension};
use std::collections::{BTreeMap, HashMap};
use super::rays::forget_structures;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

const ID3D12_HEAP: Guid = guid(0x6b3b2502, 0x6e51, 0x45b3, 0x90ee_9884265e8df3);
const ID3D12_HEAP1: Guid = guid(0x572f7389, 0x2168, 0x49e3, 0x9693_d6df5871bf6d);
const ID3D12_RESOURCE: Guid = guid(0x696442be, 0xa72e, 0x4059, 0xbc79_5b5c98040fad);
const ID3D12_RESOURCE1: Guid = guid(0x9d5e227a, 0x4430, 0x4161, 0x88b3_3eca6bb16e19);
const ID3D12_RESOURCE2: Guid = guid(0xbe36ec3b, 0xea85, 0x4aeb, 0xa45a_e9d76404a495);

/// D3D12_RESOURCE_DESC
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ResourceDesc {
    pub dimension: u32,
    pub alignment: u64,
    pub width: u64,
    pub height: u32,
    pub depth_or_array: u16,
    pub mips: u16,
    pub format: u32,
    pub samples: [u32; 2],
    pub layout: u32,
    pub flags: u32,
}
narrow::same!(ResourceDesc);
const BUFFER: u32 = 1;
pub const ALLOW_RENDER_TARGET: u32 = 1;
pub const ALLOW_DEPTH_STENCIL: u32 = 2;
pub const ALLOW_UNORDERED_ACCESS: u32 = 4;

impl ResourceDesc {
    /// The same in the words of Direct3D 11. None if it is wrong.
    fn read(&self) -> Option<Desc> {
        let dimension = match self.dimension {
            BUFFER => return None,
            2 => Dimension::D1,
            3 => Dimension::D2,
            4 => Dimension::D3,
            _ => return None,
        };
        let is_3d = dimension == Dimension::D3;
        let n = u32::from(self.depth_or_array).max(1);
        let has = |flag: u32, bind: u32| if self.flags & flag != 0 { bind } else { 0 };
        let mut desc = Desc {
            dimension,
            width: u32::try_from(self.width).ok()?,
            height: self.height,
            depth: if is_3d { n } else { 1 },
            mips: self.mips.into(),
            array: if is_3d { 1 } else { n },
            format: self.format,
            samples: self.samples[0].max(1),
            quality: self.samples[1],
            usage: 0,
            bind: has(ALLOW_RENDER_TARGET, bind::RENDER_TARGET) | has(ALLOW_DEPTH_STENCIL, bind::DEPTH_STENCIL)
                | has(ALLOW_UNORDERED_ACCESS, bind::UNORDERED_ACCESS),
            cpu: 0,
            misc: 0,
            stride: 0,
        };
        let most = if is_3d { 2048 } else { 16384 };
        if desc.width == 0 || desc.height == 0 || desc.width > most || desc.height > most || desc.depth > 2048 || desc.array > 2048 {
            return None;
        }
        if desc.mips == 0 {
            desc.mips = desc.full_mips();
        }
        if format(desc.format).is_none_or(|f| f.pixel == 0) {
            once(format!("textures of the format {} are not supported", desc.format));
            return None;
        }
        let is_wrong = desc.mips > desc.full_mips()
            || (self.flags & ALLOW_DEPTH_STENCIL != 0 && format::depth(desc.format).is_none())
            || (desc.samples > 1 && (desc.mips != 1 || !crate::device::has_samples(metal::device()?, desc.samples)));
        (!is_wrong).then_some(desc)
    }
}

// --- Memory ---

/// A Metal buffer that the processor sees too. New ones are full of zeros.
pub struct Block {
    /// Comes first, since it must go before the buffer.
    reached: OnceLock<Reached>,
    pub buffer: Obj,
    pub contents: usize,
}
impl Block {
    pub fn new(size: usize) -> Option<Arc<Block>> {
        const SHARED: usize = 0;
        let size = size.max(1).next_multiple_of(256);
        let device = metal::device()?;
        let make = || msg!(device, "newBufferWithLength:options:", size => usize, SHARED => usize; Id);
        let buffer = Obj::owned(crate::timed("new memory", make))?;
        let contents = msg!(buffer.0, "contents"; usize);
        crate::usage::note(buffer.0, size, || format!("blocks up to {} KB", size.next_power_of_two() >> 10));
        Some(Arc::new(Block { reached: OnceLock::new(), buffer, contents }))
    }
    /// One that shaders can reach with addresses.
    pub fn reachable(size: usize) -> Option<Arc<Block>> {
        let block = Block::new(size)?;
        block.reached.get_or_init(|| Reached::new(block.buffer.0));
        Some(block)
    }
    /// A buffer that already has its memory, such as one placed in a heap.
    pub fn from_buffer(buffer: Obj) -> Option<Arc<Block>> {
        let contents = msg!(buffer.0, "contents"; usize);
        if contents == 0 {
            return None;
        }
        let block = Arc::new(Block { reached: OnceLock::new(), buffer, contents });
        block.reached.get_or_init(|| Reached::new(block.buffer.0));
        Some(block)
    }
}

impl Block {
    /// One without memory, until tiles of a heap are mapped to it.
    fn sparse(size: usize) -> Option<Arc<Block>> {
        const PRIVATE: usize = 0x20;
        let device = metal::device()?;
        let buffer = Obj::owned(msg!(device, "newBufferWithLength:options:placementSparsePageSize:",
            size.next_multiple_of(TILE) => usize, PRIVATE => usize, metal::PAGE_64_KB => usize; Id))?;
        let block = Arc::new(Block { reached: OnceLock::new(), buffer, contents: 0 });
        block.reached.get_or_init(|| Reached::new(block.buffer.0));
        Some(block)
    }
}

/// Everything that shaders may reach without Metal knowing it: an MTLResidencySet, and whether
/// it has changed. It exists from macOS 15 on.
static REACHABLE: OnceLock<Option<Mutex<(Obj, bool)>>> = OnceLock::new();
fn reachable() -> Option<&'static Mutex<(Obj, bool)>> {
    let make = || {
        let device = metal::device()?;
        const NAME: &std::ffi::CStr = c"newResidencySetWithDescriptor:error:";
        let selector = unsafe { metal::sel_registerName(NAME.as_ptr()) };
        if !msg!(device, "respondsToSelector:", selector => *const std::ffi::c_void; bool) {
            return None;
        }
        let d = metal::new(c"MTLResidencySetDescriptor");
        let set = Obj::owned(msg!(device, "newResidencySetWithDescriptor:error:", d.0 => Id, std::ptr::null_mut() => *mut Id; Id))?;
        Some(Mutex::new((set, false)))
    };
    REACHABLE.get_or_init(make).as_ref()
}
/// Whether there are mesh shaders. They need model 6, too.
pub fn has_mesh_shaders() -> bool {
    const METAL_3: usize = 5001;
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| has_reachable() && metal::device().is_some_and(|d| msg!(d, "supportsFamily:", METAL_3 => usize; bool)))
}
/// Whether shaders can choose descriptors themselves.
pub fn has_reachable() -> bool {
    reachable().is_some()
}
fn reach(allocation: Id, yes: bool) {
    let Some(set) = reachable() else { return };
    let mut set = set.lock().unwrap();
    if yes {
        msg!(set.0.0, "addAllocation:", allocation => Id; ());
    } else {
        msg!(set.0.0, "removeAllocation:", allocation => Id; ());
    }
    set.1 = true;
}
/// Lets the commands of a queue reach everything.
pub fn reach_from(queue: Id) {
    if let Some(set) = reachable() {
        msg!(queue, "addResidencySet:", set.lock().unwrap().0.0 => Id; ());
    }
}
/// Must be called before commands are sent off.
pub fn update_reachable() {
    let Some(set) = reachable() else { return };
    let mut set = set.lock().unwrap();
    if std::mem::replace(&mut set.1, false) {
        msg!(set.0.0, "commit"; ());
    }
}
/// The memory of a resource or a heap, which shaders can reach as long as this exists.
pub struct Reached(Id);
unsafe impl Send for Reached {}
unsafe impl Sync for Reached {}
impl Reached {
    pub fn new(allocation: Id) -> Reached {
        reach(allocation, true);
        Reached(allocation)
    }
}
impl Drop for Reached {
    fn drop(&mut self) {
        reach(self.0, false);
    }
}

pub enum Storage {
    Buffer { block: Arc<Block>, offset: usize, size: usize },
    /// One texture for each plane, but depth and stencil share one.
    Texture { _reached: Vec<Reached>, planes: Vec<Obj>, desc: Desc },
}
/// The part of a resource that commands and descriptors refer to.
pub struct Body {
    pub storage: Storage,
    /// Where it starts for the graphics card. Textures have none.
    pub address: u64,
    /// The whole heap that a placed buffer is a part of.
    heap: Option<Arc<Body>>,
    /// `find` knows it.
    is_listed: bool,
    /// Views belong to the resource, since programs leave old descriptors behind.
    views: Mutex<HashMap<[usize; 8], Obj>>,
    drawn: Mutex<(u64, u32)>,
}

/// Buffers with memory of their own, and whole heaps. The buffers in a heap can overlap.
static BUFFERS: RwLock<BTreeMap<u64, Weak<Body>>> = RwLock::new(BTreeMap::new());

/// A place in a buffer.
#[derive(Clone)]
pub struct Place {
    pub body: Arc<Body>,
    pub offset: usize,
}
/// Finds the buffer or the heap that an address belongs to.
pub fn find(address: u64) -> Option<Place> {
    if address == 0 {
        return None;
    }
    let buffers = BUFFERS.read().unwrap();
    let (start, body) = buffers.range(..=address).next_back().map(|(start, body)| (*start, body.upgrade()))?;
    drop(buffers); // letting the body go may need the list
    let body = body?;
    let offset = (address - start) as usize;
    (offset < body.size()).then_some(Place { body, offset })
}

impl Body {
    fn new(storage: Storage, heap: Option<Arc<Body>>, is_listed: bool) -> Arc<Body> {
        // The real address, since shaders read addresses that the program has written somewhere.
        let address = match &storage {
            Storage::Buffer { block, offset, .. } => msg!(block.buffer.0, "gpuAddress"; u64) + *offset as u64,
            Storage::Texture { .. } => 0,
        };
        let is_listed = is_listed && address != 0;
        let body = Arc::new(Body { storage, address, heap, is_listed, views: Mutex::default(), drawn: Mutex::default() });
        if is_listed {
            BUFFERS.write().unwrap().insert(address, Arc::downgrade(&body));
        }
        body
    }
    /// A buffer of our own.
    pub fn hidden(block: Arc<Block>, size: usize) -> Arc<Body> {
        Body::new(Storage::Buffer { block, offset: 0, size }, None, false)
    }
    /// A buffer of our own that `find` can find, for data kept for another object.
    pub fn listed(block: Arc<Block>, size: usize) -> Arc<Body> {
        Body::new(Storage::Buffer { block, offset: 0, size }, None, true)
    }
    /// The size of a buffer, or 0 for a texture.
    pub fn size(&self) -> usize {
        match &self.storage {
            Storage::Buffer { size, .. } => *size,
            Storage::Texture { .. } => 0,
        }
    }
    /// The Metal buffer and where this one starts in it.
    pub fn buffer(&self) -> Option<(Id, usize)> {
        match &self.storage {
            Storage::Buffer { block, offset, .. } => Some((block.buffer.0, *offset)),
            Storage::Texture { .. } => None,
        }
    }
    pub fn contents(&self) -> *mut u8 {
        match &self.storage {
            Storage::Buffer { block, offset, .. } => (block.contents + offset) as *mut u8,
            Storage::Texture { .. } => std::ptr::null_mut(),
        }
    }
    pub fn desc(&self) -> Option<&Desc> {
        match &self.storage {
            Storage::Buffer { .. } => None,
            Storage::Texture { desc, .. } => Some(desc),
        }
    }
    pub fn texture(&self, plane: usize) -> Option<Id> {
        match &self.storage {
            Storage::Buffer { .. } => None,
            Storage::Texture { planes, .. } => planes.get(plane.min(planes.len() - 1)).map(|t| t.0),
        }
    }
    /// A view that lives as long as the resource does.
    pub fn view(&self, key: [usize; 8], make: impl FnOnce() -> Option<Obj>) -> Option<Id> {
        let mut views = self.views.lock().unwrap();
        if let Some(view) = views.get(&key) {
            return Some(view.0);
        }
        let _pool = Pool::new();
        let view = make()?;
        let id = view.0;
        views.insert(key, view);
        Some(id)
    }
    /// Remembers that it is a target in the frame with this number.
    pub fn note_drawing(&self, frame: u64) {
        const GAP: u64 = 2;
        let mut drawn = self.drawn.lock().unwrap();
        let (last, streak) = *drawn;
        if last != frame {
            *drawn = (frame, if frame <= last + GAP { streak + 1 } else { 1 });
        }
    }
    /// Whether it has been a target in all of the last frames.
    pub fn is_always_drawn(&self) -> bool {
        self.drawn.lock().unwrap().1 >= 10
    }
}
impl Drop for Body {
    fn drop(&mut self) {
        if self.is_listed {
            BUFFERS.write().unwrap().remove(&self.address);
        }
        if self.is_listed || self.heap.is_some() {
            forget_structures(self.address, self.size() as u64);
        }
    }
}

// --- Heaps ---

/// D3D12_HEAP_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HeapDesc {
    size: u64,
    properties: [u32; 5],
    alignment: u64,
    flags: u32,
}
narrow::same!(HeapDesc);
/// The memory of a heap: an MTLHeap of placed resources, and a buffer over all of it, so that
/// buffers and textures share it, as in Direct3D.
struct HeapMemory {
    _reached: Reached,
    /// None for memory of the program, which only holds buffers.
    heap: Option<Obj>,
    body: Arc<Body>,
}
pub struct Heap {
    device: Back<Device>,
    desc: HeapDesc,
    memory: OnceLock<Option<Arc<HeapMemory>>>,
    tiles: OnceLock<Option<Arc<Tiles>>>,
}
/// The memory for tiles in a heap, an MTLHeap. It is not the same as that for buffers.
pub struct Tiles {
    _reached: Reached,
    pub heap: Obj,
}
impl Child for Heap {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Heap {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Heap, "ID3D12Heap"; [ID3D12_HEAP, ID3D12_HEAP1, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
            (get_private::<Heap>) (set_private::<Heap>) (set_private_interface::<Heap>) (SetName::<Heap>)
            (GetDevice::<Heap>) GetHeapDesc (GetProtectedResourceSession::<Heap>)
        })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x243, "Heap");
    }
}
unsafe extern "win64" fn GetHeapDesc(this: This<Heap>, out: *mut HeapDesc) -> *mut HeapDesc {
    out.write(this.desc);
    out
}
pub unsafe extern "win64" fn CreateHeap(this: This<Device>, desc: *const HeapDesc, id: *const Guid, out: *mut usize) -> Hresult {
    if desc.is_null() || (*desc).size == 0 {
        return E_INVALIDARG;
    }
    let mut desc = *desc;
    if desc.alignment == 0 {
        desc.alignment = 0x1_0000;
    }
    give(Ref::new(Heap { device: Back::new(&this.object()), desc, memory: OnceLock::new(), tiles: OnceLock::new() }), id, out)
}
/// Makes a heap out of memory that the program has allocated. It has to stay as long as the heap.
pub unsafe extern "win64" fn OpenExistingHeapFromAddress(
    this: This<Device>, address: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    const PAGE: usize = 0x4000;
    const SHARED: usize = 0;
    let Some((start, size)) = HOST.get().and_then(|host| (host.allocation)(address)) else { return E_INVALIDARG };
    let size = size & !(PAGE - 1);
    if start != address || address % PAGE != 0 || size == 0 {
        return E_INVALIDARG;
    }
    let _pool = metal::Pool::new();
    let make = || {
        let buffer = Obj::owned(msg!(metal::device()?, "newBufferWithBytesNoCopy:length:options:deallocator:",
            address => usize, size => usize, SHARED => usize, std::ptr::null_mut() => Id; Id))?;
        let block = Block::from_buffer(buffer)?;
        let reached = Reached::new(block.buffer.0);
        let body = Body::new(Storage::Buffer { block, offset: 0, size }, None, true);
        Some(Arc::new(HeapMemory { _reached: reached, heap: None, body }))
    };
    let Some(memory) = make() else { return E_INVALIDARG };
    // A heap of the processor that is written back, for other graphics cards too.
    const WRITE_BACK: [u32; 5] = [4, 3, 1, 1, 1];
    const SHARED_BUFFERS: u32 = 0x1 | 0x20;
    let desc = HeapDesc { size: size as u64, properties: WRITE_BACK, alignment: 0x1_0000, flags: SHARED_BUFFERS };
    give(Ref::new(Heap { device: Back::new(&this.object()), desc, memory: OnceLock::from(Some(memory)), tiles: OnceLock::new() }), id, out)
}
/// The same for a file mapping, whose memory stays as long as the program.
pub unsafe extern "win64" fn OpenExistingHeapFromFileMapping(
    this: This<Device>, mapping: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    let Some(address) = HOST.get().and_then(|host| (host.view)(mapping)) else { return E_INVALIDARG };
    OpenExistingHeapFromAddress(this, address, id, out)
}
impl Heap {
    /// All of its memory, which exists only if something is placed in it.
    fn memory(&self) -> Option<&Arc<HeapMemory>> {
        let make = || {
            let device = metal::device()?;
            let size = usize::try_from(self.desc.size).ok()?;
            let rounded = size.next_multiple_of(TILE);
            let d = metal::new(c"MTLHeapDescriptor");
            const PLACEMENT: usize = 1;
            const SHARED: usize = 0;
            msg!(d.0, "setType:", PLACEMENT => usize; ());
            msg!(d.0, "setStorageMode:", SHARED => usize; ());
            msg!(d.0, "setSize:", rounded => usize; ());
            // Without this, passes would not wait for the ones before them that write to the same resource. It also
            // covers resources that share memory, since Metal then tracks the heap as a whole.
            const TRACKED: usize = 2;
            msg!(d.0, "setHazardTrackingMode:", TRACKED => usize; ());
            msg!(d.0, "setMaxCompatiblePlacementSparsePageSize:", metal::PAGE_64_KB => usize; ());
            let heap = Obj::owned(msg!(device, "newHeapWithDescriptor:", d.0 => Id; Id))?;
            crate::usage::note(heap.0, size, || format!("heaps up to {} MB", rounded.next_power_of_two() >> 20));
            let buffer = Obj::owned(msg!(heap.0, "newBufferWithLength:options:offset:",
                rounded => usize, SHARED => usize, 0 => usize; Id))?;
            let block = Block::from_buffer(buffer)?;
            let body = Body::new(Storage::Buffer { block, offset: 0, size: rounded }, None, true);
            Some(Arc::new(HeapMemory { _reached: Reached::new(heap.0), heap: Some(heap), body }))
        };
        self.memory.get_or_init(make).as_ref()
    }
    /// The memory as a buffer, for the addresses of placed buffers.
    fn body(&self) -> Option<&Arc<Body>> {
        self.memory().map(|m| &m.body)
    }
    pub fn tiles(&self) -> Option<&Arc<Tiles>> {
        let make = || {
            let memory = self.memory()?;
            let heap = memory.heap.clone()?;
            Some(Arc::new(Tiles { _reached: Reached::new(heap.0), heap }))
        };
        self.tiles.get_or_init(make).as_ref()
    }
}

// --- Resources ---

pub struct Resource {
    device: Back<Device>,
    pub desc: ResourceDesc,
    pub properties: [u32; 5],
    heap_flags: u32,
    pub body: Arc<Body>,
}
impl Child for Resource {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Resource {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Resource, "ID3D12Resource"; [ID3D12_RESOURCE, ID3D12_RESOURCE1, ID3D12_RESOURCE2, ID3D12_PAGEABLE,
            ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
            (get_private::<Resource>) (set_private::<Resource>) (set_private_interface::<Resource>) (SetName::<Resource>)
            (GetDevice::<Resource>) Map Unmap GetDesc GetGPUVirtualAddress WriteToSubresource ReadFromSubresource
            GetHeapProperties (GetProtectedResourceSession::<Resource>) GetDesc1
        })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x23f, "Resource");
    }
}
unsafe extern "win64" fn Map(this: This<Resource>, _sub: u32, _read: *const [usize; 2], out: *mut *mut u8) -> Hresult {
    const DEFAULT: u32 = 1;
    let memory = this.body.contents();
    if !out.is_null() {
        if memory.is_null() || this.properties[0] == DEFAULT {
            *out = std::ptr::null_mut();
            return E_INVALIDARG;
        }
        *out = memory;
    }
    S_OK
}
unsafe extern "win64" fn Unmap(_this: This<Resource>, _sub: u32, _written: *const [usize; 2]) {}
unsafe extern "win64" fn GetDesc(this: This<Resource>, out: *mut ResourceDesc) -> *mut ResourceDesc {
    out.write(this.desc);
    out
}
unsafe extern "win64" fn GetDesc1(this: This<Resource>, out: *mut ResourceDesc1) -> *mut ResourceDesc1 {
    ResourceDesc1::write(out, &this.desc);
    out
}
unsafe extern "win64" fn GetGPUVirtualAddress(this: This<Resource>) -> u64 {
    this.body.address
}
unsafe extern "win64" fn GetHeapProperties(this: This<Resource>, properties: *mut [u32; 5], flags: *mut u32) -> Hresult {
    if !properties.is_null() {
        *properties = this.properties;
    }
    if !flags.is_null() {
        *flags = this.heap_flags;
    }
    S_OK
}

/// Makes a resource, in a heap or with memory of its own.
pub fn new_resource(
    device: &Ref<Device>, desc: &ResourceDesc, properties: [u32; 5], heap_flags: u32, heap: Option<(&Heap, u64)>,
) -> Result<Ref<Resource>, Hresult> {
    let mut desc = *desc;
    if desc.alignment == 0 {
        desc.alignment = if desc.samples[0] > 1 { 0x40_0000 } else { 0x1_0000 };
    }
    let mut whole = None;
    let storage = if desc.dimension == BUFFER {
        let size = usize::try_from(desc.width).map_err(|_| E_INVALIDARG)?;
        if size == 0 {
            return Err(E_INVALIDARG);
        }
        let (block, offset) = match heap {
            Some((heap, offset)) => {
                if offset.checked_add(desc.width).is_none_or(|end| end > heap.desc.size) {
                    return Err(E_INVALIDARG);
                }
                whole = heap.body().cloned();
                let block = whole.as_ref().and_then(|body| match &body.storage {
                    Storage::Buffer { block, .. } => Some(block.clone()),
                    Storage::Texture { .. } => None,
                });
                (block, offset as usize)
            }
            None => (Block::reachable(size), 0),
        };
        Storage::Buffer { block: block.ok_or(E_OUTOFMEMORY)?, offset, size }
    } else {
        let texture = desc.read().ok_or(E_INVALIDARG)?;
        desc.mips = texture.mips as u16;
        let planes = match heap {
            Some((heap, offset)) => {
                let memory = heap.memory().ok_or(E_OUTOFMEMORY)?;
                whole = Some(memory.body.clone());
                metal::device()
                    .and_then(|d| new_texture_in_heap(d, &texture, memory.heap.as_ref()?.0, offset as usize))
                    .ok_or(E_OUTOFMEMORY)?
            }
            None => metal::device().and_then(|d| new_texture(d, &texture)).ok_or(E_OUTOFMEMORY)?,
        };
        Storage::Texture { _reached: planes.iter().map(|p| Reached::new(p.0)).collect(), planes, desc: texture }
    };
    let is_alone = whole.is_none();
    let body = Body::new(storage, whole, is_alone);
    Ok(Ref::new(Resource { device: Back::new(device), desc, properties, heap_flags, body }))
}
/// Makes a resource without memory, which gets it later in tiles.
pub fn new_reserved(device: &Ref<Device>, desc: &ResourceDesc) -> Result<Ref<Resource>, Hresult> {
    const DEFAULT_HEAP: [u32; 5] = [1, 0, 0, 1, 1];
    let mut desc = *desc;
    desc.alignment = TILE as u64;
    let storage = if desc.dimension == BUFFER {
        let size = usize::try_from(desc.width).ok().filter(|n| *n != 0).ok_or(E_INVALIDARG)?;
        Storage::Buffer { block: Block::sparse(size).ok_or(E_OUTOFMEMORY)?, offset: 0, size }
    } else {
        let texture = desc.read().ok_or(E_INVALIDARG)?;
        if texture.dimension != Dimension::D2 || texture.samples != 1 || planes(texture.format) != 1 {
            once("only simple textures with two dimensions can have tiles".into());
            return Err(E_INVALIDARG);
        }
        desc.mips = texture.mips as u16;
        let planes = metal::device().and_then(|d| new_texture_of(d, &texture, true)).ok_or(E_OUTOFMEMORY)?;
        Storage::Texture { _reached: planes.iter().map(|p| Reached::new(p.0)).collect(), planes, desc: texture }
    };
    let body = Body::new(storage, None, true);
    Ok(Ref::new(Resource { device: Back::new(device), desc, properties: DEFAULT_HEAP, heap_flags: 0, body }))
}
pub unsafe fn give_resource(resource: Result<Ref<Resource>, Hresult>, id: *const Guid, out: *mut usize) -> Hresult {
    match resource {
        Ok(resource) => give(resource, id, out),
        Err(e) => {
            if !out.is_null() {
                *out = 0;
            }
            e
        }
    }
}
pub unsafe extern "win64" fn CreateCommittedResource(
    this: This<Device>, properties: *const [u32; 5], flags: u32, desc: *const ResourceDesc, _state: u32, _clear: usize,
    id: *const Guid, out: *mut usize,
) -> Hresult {
    if properties.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    give_resource(new_resource(&this.object(), &*desc, *properties, flags, None), id, out)
}
pub unsafe extern "win64" fn CreatePlacedResource(
    this: This<Device>, heap: This<Heap>, offset: u64, desc: *const ResourceDesc, _state: u32, _clear: usize, id: *const Guid,
    out: *mut usize,
) -> Hresult {
    let Some(heap) = heap.get() else { return E_INVALIDARG };
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let (properties, flags) = (heap.desc.properties, heap.desc.flags);
    give_resource(new_resource(&this.object(), &*desc, properties, flags, Some((&heap, offset))), id, out)
}

// --- Where the parts of textures are in buffers ---

/// Which part of a texture a number stands for.
#[derive(Clone, Copy, Debug)]
pub struct Sub {
    pub level: u32,
    pub slice: u32,
    pub plane: usize,
}
impl Sub {
    pub fn of(desc: &Desc, n: u32) -> Sub {
        let (mips, array) = (desc.mips.max(1), desc.array.max(1));
        Sub { level: n % mips, slice: n / mips % array, plane: (n / mips / array) as usize }
    }
}
/// The number of planes that Direct3D counts.
pub fn planes(dxgi: u32) -> u32 {
    if dxgi == format::NV12 || matches!(dxgi, 19..=22 | 44..=47) { 2 } else { 1 }
}
/// The format, the size and the bytes of a texel or block of one part.
pub struct Part {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub bytes: u32,
    pub block: u32,
}
impl Part {
    pub fn of(desc: &Desc, sub: Sub) -> Option<Part> {
        const R8_TYPELESS: u32 = 60;
        const R8G8_TYPELESS: u32 = 48;
        const R32_TYPELESS: u32 = 39;
        let (mut width, mut height, depth) = desc.size(sub.level);
        let format = match (desc.format, sub.plane) {
            (format::NV12, 0) => R8_TYPELESS,
            (format::NV12, _) => {
                (width, height) = (width.div_ceil(2), height.div_ceil(2));
                R8G8_TYPELESS
            }
            (19..=22 | 44..=47, 0) => R32_TYPELESS,
            (19..=22 | 44..=47, _) => R8_TYPELESS,
            (other, _) => other,
        };
        let f = crate::format::format(format)?;
        Some(Part { format, width, height, depth, bytes: f.bytes, block: f.block })
    }
    fn row(&self) -> usize {
        (self.width.div_ceil(self.block) * self.bytes) as usize
    }
    fn rows(&self) -> u32 {
        self.height.div_ceil(self.block)
    }
}
/// D3D12_PLACED_SUBRESOURCE_FOOTPRINT
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Footprint {
    pub offset: u64,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub row: u32,
}
narrow::same!(Footprint);
pub unsafe extern "win64" fn GetCopyableFootprints(
    _this: This<Device>, desc: *const ResourceDesc, first: u32, count: u32, base: u64, layouts: *mut Footprint, rows: *mut u32,
    row_sizes: *mut u64, total: *mut u64,
) {
    const ROW_ALIGNMENT: usize = 256;
    const OFFSET_ALIGNMENT: u64 = 512;
    let resource = &*desc;
    let texture = resource.read();
    let (mut offset, mut end) = (base, base);
    let mut failed = false;
    for i in 0..count as usize {
        let part = match &texture {
            Some(desc) => Part::of(desc, Sub::of(desc, first + i as u32)),
            None if resource.dimension == BUFFER => {
                Some(Part { format: 0, width: resource.width as u32, height: 1, depth: 1, bytes: 1, block: 1 })
            }
            None => None,
        };
        let Some(p) = part else {
            failed = true;
            break;
        };
        offset = offset.next_multiple_of(OFFSET_ALIGNMENT);
        let row = p.row().next_multiple_of(ROW_ALIGNMENT);
        if !layouts.is_null() {
            let whole = |n: u32| n.next_multiple_of(p.block);
            let (width, height) = (whole(p.width), whole(p.height));
            layouts.add(i).write(Footprint { offset, format: p.format, width, height, depth: p.depth, row: row as u32 });
        }
        if !rows.is_null() {
            *rows.add(i) = p.rows();
        }
        if !row_sizes.is_null() {
            *row_sizes.add(i) = p.row() as u64;
        }
        let all_rows = u64::from(p.rows()) * u64::from(p.depth);
        // The last row does not have to be a full one.
        end = offset + (all_rows - 1) * row as u64 + p.row() as u64;
        offset += all_rows * row as u64;
    }
    if !total.is_null() {
        *total = if failed { u64::MAX } else { end - base };
    }
}

/// Size and alignment of resources that are placed in a heap one after another.
pub unsafe extern "win64" fn GetResourceAllocationInfo(
    _this: This<Device>, out: *mut [u64; 2], _mask: u32, count: u32, descs: *const ResourceDesc,
) -> *mut [u64; 2] {
    allocation(out, (0..count as usize).map(|i| &*descs.add(i)), std::ptr::null_mut())
}
/// The size and the alignment for all together. `each` may get offset, alignment and size of each.
pub unsafe fn allocation<'a>(
    out: *mut [u64; 2], descs: impl Iterator<Item = &'a ResourceDesc>, each: *mut [u64; 3],
) -> *mut [u64; 2] {
    const SMALL: u64 = 0x1000;
    const NORMAL: u64 = 0x1_0000;
    const SAMPLES: u64 = 0x40_0000;
    let (mut end, mut most) = (0u64, SMALL);
    for (i, desc) in descs.enumerate() {
        let room = if desc.dimension == BUFFER { None } else { desc.read().and_then(|t| crate::resource::room_in_heap(&t)) };
        let (size, least) = match room {
            _ if desc.dimension == BUFFER => (desc.width, 1),
            Some((size, align)) => (size as u64, align as u64),
            None => {
                *out = [u64::MAX, NORMAL];
                return out;
            }
        };
        let alignment = match desc.alignment {
            _ if desc.samples[0] > 1 => SAMPLES,
            SMALL if size <= NORMAL && least <= SMALL && desc.dimension != BUFFER => SMALL,
            _ => NORMAL.max(least),
        };
        let (start, size) = (end.next_multiple_of(alignment), size.next_multiple_of(alignment));
        if !each.is_null() {
            *each.add(i) = [start, alignment, size];
        }
        end = start + size;
        most = most.max(alignment);
    }
    *out = [end, most];
    out
}
