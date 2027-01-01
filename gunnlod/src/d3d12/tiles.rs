//! Resources without memory of their own ("reserved" or "tiled"), whose tiles of 64 KB get places in a heap.
//! Metal calls them placement sparse resources. Only queues of Metal 4 can change the places, so each queue
//! of Direct3D has one of these beside its usual one, and an event keeps the order between the two.
use super::list::{Command, List, Location};
use super::memory::{give_resource, new_reserved, reach_from, Body, Footprint, Heap, Resource, ResourceDesc, Storage, Sub, Tiles};
use super::player::Player;
use super::queue::Queue;
use super::*;
use crate::context::Region;
use crate::format::format;
use crate::metal::{self, Id, Obj, Pool};
use crate::once;
use crate::resource::Desc;
use std::sync::{Arc, OnceLock};

pub const TILE: usize = 0x1_0000;

pub fn has_tiles() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        let Some(device) = metal::device() else { return false };
        // The property exists from macOS 26.4 on.
        let selector = unsafe { metal::sel_registerName(c"supportsPlacementSparse".as_ptr()) };
        memory::has_reachable()
            && msg!(device, "respondsToSelector:", selector => *const std::ffi::c_void; bool)
            && msg!(device, "supportsPlacementSparse"; bool)
    })
}

// --- Where tiles are ---

/// How a resource is divided into tiles. They are counted level by level, and then slice by slice.
struct Layout {
    /// Texels of a tile.
    shape: [u32; 2],
    /// The tiles of the levels that are not packed.
    levels: Vec<[u32; 2]>,
    /// The small levels share some tiles.
    packed_levels: u32,
    packed_tiles: u32,
    slices: u32,
}
/// A tile, as Metal names it: its place, the level and the slice. Those of buffers only have `x`.
#[derive(Clone, Copy)]
struct Spot {
    x: u32,
    y: u32,
    level: u32,
    slice: u32,
}
impl Layout {
    fn of(body: &Body) -> Layout {
        let Storage::Texture { planes, desc, .. } = &body.storage else {
            let tiles = body.size().div_ceil(TILE) as u32;
            return Layout { shape: [TILE as u32, 1], levels: vec![[tiles, 1]], packed_levels: 0, packed_tiles: 0, slices: 1 };
        };
        let shape = shape(desc.format);
        let tail = msg!(planes[0].0, "firstMipmapInTail"; usize) as u32;
        let packed_levels = desc.mips.saturating_sub(tail);
        let tail_size = if packed_levels == 0 { 0 } else { msg!(planes[0].0, "tailSizeInBytes"; usize) };
        let levels = (0..desc.mips - packed_levels).map(|level| {
            let (width, height, _) = desc.size(level);
            [width.div_ceil(shape[0]), height.div_ceil(shape[1])]
        });
        Layout { shape, levels: levels.collect(), packed_levels, packed_tiles: tail_size.div_ceil(TILE) as u32, slices: desc.array }
    }
    fn before(&self, level: u32) -> u32 {
        self.levels.iter().take(level as usize).map(|[w, h]| w * h).sum()
    }
    fn per_slice(&self) -> u32 {
        self.before(u32::MAX) + self.packed_tiles
    }
    fn all(&self) -> u32 {
        self.per_slice() * self.slices
    }
    /// The number of a tile. For packed levels, `x` counts their tiles.
    fn number(&self, at: &Coordinate) -> u32 {
        let levels = self.levels.len() as u32 + self.packed_levels;
        let (level, slice) = (at.sub % levels, at.sub / levels);
        let row = self.levels.get(level as usize).map_or(0, |l| l[0]);
        slice * self.per_slice() + self.before(level) + at.y * row + at.x
    }
    fn spot(&self, number: u32) -> Option<Spot> {
        let slice = number / self.per_slice();
        let mut left = number % self.per_slice();
        if slice >= self.slices {
            return None;
        }
        for (level, [w, h]) in self.levels.iter().enumerate() {
            if left < w * h {
                return Some(Spot { x: left % w, y: left / w, level: level as u32, slice });
            }
            left -= w * h;
        }
        Some(Spot { x: left, y: 0, level: self.levels.len() as u32, slice })
    }
    /// The tiles of a region, in the order that places are given to them.
    unsafe fn region(&self, start: Coordinate, size: Option<&RegionSize>) -> Vec<Option<Spot>> {
        let first = self.number(&start);
        let numbers: Vec<u32> = match size {
            Some(s) if s.is_box != 0 => {
                let row = self.levels.get((start.sub % (self.levels.len() as u32 + self.packed_levels)) as usize).map_or(0, |l| l[0]);
                (0..u32::from(s.height)).flat_map(|y| (0..s.width).map(move |x| first + y * row + x)).collect()
            }
            Some(s) => (first..first.saturating_add(s.tiles.min(self.all()))).collect(),
            None => vec![first],
        };
        numbers.into_iter().map(|n| self.spot(n)).collect()
    }
}
/// The texels of a tile, which are the same in Metal and in Direct3D.
fn shape(dxgi: u32) -> [u32; 2] {
    let (bytes, block) = format(dxgi).map_or((4, 1), |f| (f.bytes, f.block));
    let blocks = match bytes {
        1 => [256, 256],
        2 => [256, 128],
        4 => [128, 128],
        8 => [128, 64],
        _ => [64, 64],
    };
    blocks.map(|n| n * block)
}

// --- What programs call ---

/// D3D12_TILED_RESOURCE_COORDINATE
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Coordinate {
    x: u32,
    y: u32,
    _z: u32,
    sub: u32,
}
narrow::same!(Coordinate);
/// D3D12_TILE_REGION_SIZE
#[repr(C)]
pub struct RegionSize {
    tiles: u32,
    is_box: i32,
    width: u32,
    height: u16,
    _depth: u16,
}
narrow::same!(RegionSize);
/// D3D12_PACKED_MIP_INFO
#[repr(C)]
pub struct PackedLevels {
    standard: u8,
    packed: u8,
    tiles: u32,
    start: u32,
}
narrow::same!(PackedLevels);
/// D3D12_SUBRESOURCE_TILING
#[repr(C)]
pub struct Tiling {
    width: u32,
    height: u16,
    depth: u16,
    start: u32,
}
narrow::same!(Tiling);

pub unsafe extern "win64" fn CreateReservedResource(
    this: This<Device>, desc: *const ResourceDesc, _state: u32, _clear: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() || !has_tiles() {
        return E_INVALIDARG;
    }
    let _pool = Pool::new();
    give_resource(new_reserved(&this.object(), &*desc), id, out)
}
pub unsafe extern "win64" fn CreateReservedResource1(
    this: This<Device>, desc: *const ResourceDesc, state: u32, clear: usize, _session: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateReservedResource(this, desc, state, clear, id, out)
}
pub unsafe extern "win64" fn CreateReservedResource2(
    this: This<Device>, desc: *const ResourceDesc, layout: u32, clear: usize, _session: usize, _formats: u32, _castable: usize,
    id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateReservedResource(this, desc, layout, clear, id, out)
}
pub unsafe extern "win64" fn GetResourceTiling(
    _this: This<Device>, resource: This<Resource>, all: *mut u32, packed: *mut PackedLevels, tile: *mut [u32; 3], count: *mut u32,
    first: u32, tilings: *mut Tiling,
) {
    let Some(resource) = resource.get() else { return };
    let layout = Layout::of(&resource.body);
    if !all.is_null() {
        *all = layout.all();
    }
    let standard = layout.levels.len() as u32;
    if !packed.is_null() {
        let start = if layout.packed_levels == 0 { 0 } else { layout.before(standard) };
        *packed = PackedLevels { standard: standard as u8, packed: layout.packed_levels as u8, tiles: layout.packed_tiles, start };
    }
    if !tile.is_null() {
        *tile = [layout.shape[0], layout.shape[1], 1];
    }
    if count.is_null() {
        return;
    }
    let levels = standard + layout.packed_levels;
    *count = (*count).min((levels * layout.slices).saturating_sub(first));
    for i in 0..if tilings.is_null() { 0 } else { *count } {
        let (level, slice) = ((first + i) % levels, (first + i) / levels);
        const PACKED: Tiling = Tiling { width: 0, height: 0, depth: 0, start: u32::MAX };
        *tilings.add(i as usize) = layout.levels.get(level as usize).map_or(PACKED, |&[width, height]| {
            Tiling { width, height: height as u16, depth: 1, start: slice * layout.per_slice() + layout.before(level) }
        });
    }
}

pub unsafe extern "win64" fn UpdateTileMappings(
    this: This<Queue>, resource: This<Resource>, regions: u32, starts: *const Coordinate, sizes: *const RegionSize, heap: This<Heap>,
    ranges: u32, kinds: *const u32, places: *const u32, counts: *const u32, _flags: u32,
) {
    const NOTHING: u32 = 1;
    const SKIP: u32 = 2;
    const ONE_FOR_ALL: u32 = 4;
    let Some(resource) = resource.get() else { return };
    let _pool = Pool::new();
    let layout = Layout::of(&resource.body);
    let mut spots = Vec::new();
    for i in 0..regions as usize {
        let start = if starts.is_null() { Coordinate::default() } else { *starts.add(i) };
        // Without both, it is the whole resource.
        let whole = RegionSize { tiles: layout.all(), is_box: 0, width: 0, height: 0, _depth: 0 };
        let size = if !sizes.is_null() { Some(&*sizes.add(i)) } else if starts.is_null() { Some(&whole) } else { None };
        spots.extend(layout.region(start, size));
    }
    let mut spots = spots.into_iter();
    let tiles = heap.get().and_then(|h| h.tiles().cloned());
    let mut all = Vec::new();
    for i in 0..ranges as usize {
        let kind = if kinds.is_null() { 0 } else { *kinds.add(i) };
        let place = if places.is_null() { 0 } else { *places.add(i) };
        let count = if counts.is_null() { u32::MAX } else { *counts.add(i) };
        for (n, spot) in spots.by_ref().take(count as usize).enumerate() {
            let Some(spot) = spot.filter(|_| kind != SKIP) else { continue };
            let is_mapped = kind != NOTHING && tiles.is_some();
            all.push((spot, is_mapped.then(|| if kind == ONE_FOR_ALL { place } else { place + n as u32 })));
        }
    }
    this.mappings.lock().unwrap().waiting.push(Change::Places(resource.body.clone(), tiles, all));
}
pub unsafe extern "win64" fn CopyTileMappings(
    this: This<Queue>, to: This<Resource>, to_start: *const Coordinate, from: This<Resource>, from_start: *const Coordinate,
    size: *const RegionSize, _flags: u32,
) {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return };
    if to_start.is_null() || from_start.is_null() || size.is_null() {
        return;
    }
    let _pool = Pool::new();
    let a = Layout::of(&to.body).region(*to_start, Some(&*size));
    let b = Layout::of(&from.body).region(*from_start, Some(&*size));
    let both = a.into_iter().zip(b).filter_map(|(a, b)| Some((a?, b?))).collect();
    this.mappings.lock().unwrap().waiting.push(Change::Copy { to: to.body.clone(), from: from.body.clone(), both });
}
/// Copies whole tiles from or to a buffer, where one follows the other.
pub unsafe extern "win64" fn CopyTiles(
    this: This<List>, resource: This<Resource>, start: *const Coordinate, size: *const RegionSize, buffer: This<Resource>,
    offset: u64, flags: u32,
) {
    const TO_BUFFER: u32 = 4;
    let (Some(resource), Some(buffer)) = (resource.get(), buffer.get()) else { return };
    if start.is_null() || size.is_null() || buffer.body.buffer().is_none() {
        return;
    }
    let _pool = Pool::new();
    let layout = Layout::of(&resource.body);
    let is_reading = flags & TO_BUFFER != 0;
    for (i, spot) in layout.region(*start, Some(&*size)).into_iter().enumerate() {
        let Some(spot) = spot else { continue };
        let offset = offset + (i * TILE) as u64;
        let Some(desc) = resource.body.desc() else {
            let place = u64::from(spot.x) * TILE as u64;
            let len = (resource.body.size() as u64 - place).min(TILE as u64);
            let (a, b) = ((resource.body.clone(), place), (buffer.body.clone(), offset));
            let (to, from) = if is_reading { (b, a) } else { (a, b) };
            this.note(Command::CopyBytes { to, from, len });
            continue;
        };
        if spot.level as usize >= layout.levels.len() {
            // Programs do not know the order inside of these tiles, so it can be a simple one. The first tile stands for all.
            if spot.x == 0 {
                copy_packed(&this, &layout, &resource.body, desc, spot.slice, (&buffer.body, offset), is_reading);
            }
            continue;
        }
        let Some(f) = format(desc.format) else { continue };
        let [w, h] = layout.shape;
        let (width, height, _) = desc.size(spot.level);
        let (x, y) = (spot.x * w, spot.y * h);
        // Whole blocks, also at the edges.
        let cut = |all: u32, at: u32, most: u32| (all - at).min(most).next_multiple_of(f.block);
        let (width, height) = (cut(width, x, w), cut(height, y, h));
        let texture = Location::Texture(resource.body.clone(), Sub { level: spot.level, slice: spot.slice, plane: 0 });
        let row = w / f.block * f.bytes;
        let memory = Location::Buffer(buffer.body.clone(), Footprint { offset, format: desc.format, width, height, depth: 1, row });
        this.note(if is_reading {
            let region = Region { left: x, top: y, front: 0, right: x + width, bottom: y + height, back: 1 };
            Command::CopyTexture { to: memory, corner: [0; 3], from: texture, region: Some(region) }
        } else {
            Command::CopyTexture { to: texture, corner: [x, y, 0], from: memory, region: None }
        });
    }
}

/// Copies the levels that share tiles, one after the other.
fn copy_packed(
    list: &List, layout: &Layout, body: &Arc<Body>, desc: &Desc, slice: u32, (buffer, mut offset): (&Arc<Body>, u64), is_reading: bool,
) {
    let Some(f) = format(desc.format) else { return };
    let end = offset + u64::from(layout.packed_tiles) * TILE as u64;
    for level in layout.levels.len() as u32..desc.mips {
        let (width, height, _) = desc.size(level);
        let [width, height] = [width, height].map(|n| n.next_multiple_of(f.block));
        let row = width / f.block * f.bytes;
        let len = u64::from(row * (height / f.block));
        if offset + len > end {
            return once("the packed levels of a texture need more memory than their tiles have".into());
        }
        let texture = Location::Texture(body.clone(), Sub { level, slice, plane: 0 });
        let memory = Location::Buffer(buffer.clone(), Footprint { offset, format: desc.format, width, height, depth: 1, row });
        let (to, from) = if is_reading { (memory, texture) } else { (texture, memory) };
        list.note(Command::CopyTexture { to, corner: [0; 3], from, region: None });
        offset += len.next_multiple_of(16);
    }
}

// --- What a queue does ---

enum Change {
    /// The places of tiles in the heap. None takes the memory away.
    Places(Arc<Body>, Option<Arc<Tiles>>, Vec<(Spot, Option<u32>)>),
    Copy { to: Arc<Body>, from: Arc<Body>, both: Vec<(Spot, Spot)> },
}
/// Changes of a queue that are not sent off yet, and what it needs for them.
#[derive(Default)]
pub struct Mappings {
    waiting: Vec<Change>,
    /// An MTL4CommandQueue and an MTLSharedEvent with its last value.
    metal: Option<(Obj, Obj, u64)>,
}
/// MTL4UpdateSparseTextureMappingOperation
#[repr(C)]
struct TextureChange {
    mode: usize,
    region: [usize; 6],
    level: usize,
    slice: usize,
    place: usize,
}
/// MTL4UpdateSparseBufferMappingOperation
#[repr(C)]
struct BufferChange {
    mode: usize,
    range: [usize; 2],
    place: usize,
}
/// MTL4CopySparseTextureMappingOperation
#[repr(C)]
struct TextureCopy {
    region: [usize; 6],
    level: usize,
    slice: usize,
    to: [usize; 3],
    to_level: usize,
    to_slice: usize,
}
impl Spot {
    fn region(&self) -> [usize; 6] {
        [self.x as usize, self.y as usize, 0, 1, 1, 1]
    }
}
impl Mappings {
    /// Must be called before the queue sends off what comes after the changes.
    pub fn send(&mut self, player: &mut Player) {
        if self.waiting.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut self.waiting);
        if self.metal.is_none() {
            let make = || {
                let device = metal::device()?;
                let queue = Obj::owned(msg!(device, "newMTL4CommandQueue"; Id))?;
                reach_from(queue.0);
                Some((queue, Obj::owned(msg!(device, "newSharedEvent"; Id))?, 0))
            };
            self.metal = make();
        }
        let Some((queue, event, last)) = &mut self.metal else {
            once("Metal makes no queue for tiles".into());
            return;
        };
        let (before, after) = (*last + 1, *last + 2);
        *last = after;
        player.end_encoder();
        msg!(player.commands(), "encodeSignalEvent:value:", event.0 => Id, before => u64; ());
        player.commit();
        msg!(queue.0, "waitForEvent:value:", event.0 => Id, before => u64; ());
        for change in &waiting {
            change.send(queue.0);
        }
        msg!(queue.0, "signalEvent:value:", event.0 => Id, after => u64; ());
        msg!(player.commands(), "encodeWaitForEvent:value:", event.0 => Id, after => u64; ());
    }
}
impl Change {
    fn send(&self, queue: Id) {
        match self {
            Change::Places(_, _, all) if all.is_empty() => {}
            Change::Places(body, tiles, all) => {
                let heap = tiles.as_ref().map_or(std::ptr::null_mut(), |t| t.heap.0);
                let mode = |place: &Option<u32>| place.is_none() as usize;
                if let Some(texture) = body.texture(0) {
                    let changes: Vec<TextureChange> = all.iter().map(|(spot, place)| TextureChange {
                        mode: mode(place), region: spot.region(), level: spot.level as usize, slice: spot.slice as usize,
                        place: place.unwrap_or(0) as usize,
                    }).collect();
                    msg!(queue, "updateTextureMappings:heap:operations:count:", texture => Id, heap => Id,
                        changes.as_ptr() => *const TextureChange, changes.len() => usize; ());
                } else if let Some((buffer, _)) = body.buffer() {
                    let changes: Vec<BufferChange> = all.iter().map(|(spot, place)| BufferChange {
                        mode: mode(place), range: [spot.x as usize, 1], place: place.unwrap_or(0) as usize,
                    }).collect();
                    msg!(queue, "updateBufferMappings:heap:operations:count:", buffer => Id, heap => Id,
                        changes.as_ptr() => *const BufferChange, changes.len() => usize; ());
                }
            }
            Change::Copy { to, from, both } => match (to.texture(0), from.texture(0), to.buffer(), from.buffer()) {
                (Some(to), Some(from), ..) => {
                    let copies: Vec<TextureCopy> = both.iter().map(|(a, b)| TextureCopy {
                        region: b.region(), level: b.level as usize, slice: b.slice as usize,
                        to: [a.x as usize, a.y as usize, 0], to_level: a.level as usize, to_slice: a.slice as usize,
                    }).collect();
                    msg!(queue, "copyTextureMappingsFromTexture:toTexture:operations:count:", from => Id, to => Id,
                        copies.as_ptr() => *const TextureCopy, copies.len() => usize; ());
                }
                (_, _, Some((to, _)), Some((from, _))) => {
                    // The range, and the first tile that it goes to.
                    let copies: Vec<[usize; 3]> = both.iter().map(|(a, b)| [b.x as usize, 1, a.x as usize]).collect();
                    msg!(queue, "copyBufferMappingsFromBuffer:toBuffer:operations:count:", from => Id, to => Id,
                        copies.as_ptr() => *const [usize; 3], copies.len() => usize; ());
                }
                _ => once("places of tiles are not copied between a texture and a buffer".into()),
            },
        }
    }
}
