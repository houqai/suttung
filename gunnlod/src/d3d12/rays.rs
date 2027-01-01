//! Acceleration structures, which rays are tested against.
//!
//! The memory that a program sets aside for one gets only a `Header`. The structure itself is an
//! object of Metal, whose size the program never learns. Shaders and the building of other
//! structures start from the address of the header.
use super::list::{Command, List};
use super::memory::{find, has_reachable, Block, Body, Reached};
use super::state_object::StateObject;
use super::*;
use crate::format::format;
use crate::metal::{self, Id, Obj};
use crate::once;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

/// What programs learn about the size of structures and of the memory for building them.
pub const SIZE: u64 = 256;

/// Whether the graphics card can do it.
pub fn has_rays() -> bool {
    const APPLE_6: usize = 1006;
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        let has = |d: Id| msg!(d, "supportsRaytracing"; bool) && msg!(d, "supportsFamily:", APPLE_6 => usize; bool);
        // For looking into problems: programs then see a graphics card without it.
        let is_unwanted = std::env::var_os("GUNNLOD_RAYS").is_some_and(|v| v == "0");
        !is_unwanted && has_reachable() && metal::device().is_some_and(has)
    })
}

/// Whether structures keep what they were built from. That takes about as much memory as the structures, so it
/// starts when a program first asks about stored structures.
static KEEPS_INPUTS: AtomicBool = AtomicBool::new(false);
pub fn keeps_inputs() -> bool {
    static IS_WANTED: OnceLock<bool> = OnceLock::new();
    KEEPS_INPUTS.load(SeqCst) || *IS_WANTED.get_or_init(|| std::env::var_os("GUNNLOD_KEEP_RAYS").is_some_and(|v| v == "1"))
}

/// `Scene` in dxil.rs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Header {
    /// The MTLResourceID.
    pub structure: u64,
    /// The address of the contributions of all instances to the index of their hit groups.
    pub contributions: u64,
}
/// What a structure was built from, so that it can be stored in a file later.
#[derive(Clone)]
pub struct Definition {
    pub inputs: Inputs,
    pub flags: u32,
}
pub struct Structure {
    /// Comes first, since it must go before the object.
    _reached: Reached,
    pub object: Obj,
    pub size: usize,
    pub contributions: Option<Arc<Block>>,
    /// The data that was copied from the program for a stored structure.
    owned: Mutex<Vec<Arc<Body>>>,
    /// The inputs and build flags of the last build.
    definition: Mutex<Option<Definition>>,
    /// A top-level structure whose bottom-level structures are not there yet.
    pending: AtomicBool,
}
impl Structure {
    pub fn new(size: usize, instances: Option<u32>) -> Option<Arc<Structure>> {
        let device = metal::device()?;
        let object = Obj::owned(msg!(device, "newAccelerationStructureWithSize:", size => usize; Id))?;
        let contributions = match instances {
            Some(n) => Some(Block::reachable(n as usize * 4)?),
            None => None,
        };
        Some(Arc::new(Structure {
            _reached: Reached::new(object.0), object, size, contributions,
            owned: Mutex::default(), definition: Mutex::default(), pending: AtomicBool::new(false),
        }))
    }
    pub fn header(&self) -> Header {
        Header {
            structure: msg!(self.object.0, "gpuResourceID"; u64),
            contributions: self.contributions.as_ref().map_or(0, |c| msg!(c.buffer.0, "gpuAddress"; u64)),
        }
    }
    pub fn remember(&self, inputs: Inputs, flags: u32) {
        *self.definition.lock().unwrap() = Some(Definition { inputs, flags });
    }
    pub fn forget_inputs(&self) {
        *self.definition.lock().unwrap() = None;
        self.owned.lock().unwrap().clear();
    }
    pub fn definition(&self) -> Option<Definition> {
        self.definition.lock().unwrap().clone()
    }
    pub fn owned(&self) -> Vec<Arc<Body>> {
        self.owned.lock().unwrap().clone()
    }
    pub fn set_owned(&self, bodies: Vec<Arc<Body>>) {
        *self.owned.lock().unwrap() = bodies;
    }
    pub fn is_pending(&self) -> bool {
        self.pending.load(SeqCst)
    }
    pub fn set_pending(&self, yes: bool) {
        self.pending.store(yes, SeqCst);
    }
}
/// The structures by the addresses of their headers.
static STRUCTURES: Mutex<BTreeMap<u64, Arc<Structure>>> = Mutex::new(BTreeMap::new());

pub fn structure(address: u64) -> Option<Arc<Structure>> {
    STRUCTURES.lock().unwrap().get(&address).cloned()
}
/// Returns the one that was there before.
pub fn put_structure(address: u64, new: Arc<Structure>) -> Option<Arc<Structure>> {
    STRUCTURES.lock().unwrap().insert(address, new)
}
/// Top-level structures that still wait for the bottom-level structures they name.
pub fn pending_structures() -> Vec<(u64, Arc<Structure>)> {
    let all = STRUCTURES.lock().unwrap();
    all.iter().filter(|(_, s)| s.is_pending()).map(|(a, s)| (*a, s.clone())).collect()
}
/// For memory that goes away.
pub fn forget_structures(address: u64, size: u64) {
    let mut all = STRUCTURES.lock().unwrap();
    let old: Vec<u64> = all.range(address..address + size).map(|(a, _)| *a).collect();
    let _old: Vec<_> = old.iter().map(|a| all.remove(a)).collect();
    drop(all);
}

// --- What a program wants ---

/// D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputsDesc {
    kind: u32,
    flags: u32,
    count: u32,
    layout: u32,
    /// The address of the instances, or a pointer to the geometries.
    descs: u64,
}
narrow::unknown!(InputsDesc);
/// D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC
#[repr(C)]
pub struct BuildDesc {
    to: u64,
    inputs: InputsDesc,
    from: u64,
    _scratch: u64,
}
narrow::unknown!(BuildDesc);
/// D3D12_RAYTRACING_GEOMETRY_DESC, with its union as numbers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    kind: u32,
    flags: u32,
    n: [u64; 6],
}
#[derive(Clone)]
pub enum Inputs {
    /// Instances of other structures. They are behind another list of addresses if `is_indirect`.
    Top { address: u64, count: u32, is_indirect: bool },
    Bottom(Vec<Geometry>),
}
impl Inputs {
    /// Replace the addresses with private copies taken in command order. Instance pointers
    /// must be followed on the GPU, since the previous command may have written them.
    pub fn snapshot(&mut self, mut copy: impl FnMut(u64, usize, bool) -> Result<u64, String>) -> Result<(), String> {
        match self {
            Inputs::Top { address, count, is_indirect } => {
                *address = copy(*address, *count as usize * STORED_INSTANCE, *is_indirect)?;
                *is_indirect = false;
            }
            Inputs::Bottom(all) => {
                for g in all {
                    for (field, len) in g.segments()? {
                        g.n[field] = copy(g.n[field], len, false)?;
                    }
                }
            }
        }
        Ok(())
    }
}
pub struct Build {
    pub to: u64,
    /// A structure to update.
    pub from: Option<u64>,
    pub inputs: Inputs,
    pub flags: u32,
}
const PERFORM_UPDATE: u32 = 0x20;
unsafe fn inputs(d: &InputsDesc) -> Option<Inputs> {
    let is_indirect = d.layout == 1;
    if d.kind == 0 {
        return Some(Inputs::Top { address: d.descs, count: d.count, is_indirect });
    }
    if d.count == 0 {
        return Some(Inputs::Bottom(Vec::new()));
    }
    let first = d.descs as *const Geometry;
    if first.is_null() {
        return None;
    }
    let all = (0..d.count as usize).map(|i| if is_indirect { **(first as *const *const Geometry).add(i) } else { *first.add(i) });
    Some(Inputs::Bottom(all.collect()))
}
/// A buffer of Metal and a place in it.
fn place(address: u64) -> Option<(Id, usize, Arc<super::memory::Body>)> {
    let place = super::memory::find(address)?;
    let (buffer, start) = place.body.buffer()?;
    Some((buffer, start + place.offset, place.body))
}
/// How Metal wants the inputs. The instances are already in the form of Metal.
pub fn descriptor(inputs: &Inputs, flags: u32, instances: Option<(Id, usize)>) -> Result<Obj, String> {
    const ALLOW_UPDATE: u32 = 1;
    const PREFER_FAST_BUILD: u32 = 8;
    let mut usage = 0;
    if flags & ALLOW_UPDATE != 0 {
        usage |= 1;
    }
    if flags & PREFER_FAST_BUILD != 0 {
        usage |= 2;
    }
    let d = match inputs {
        Inputs::Top { count, .. } => {
            const INDIRECT: usize = 3;
            let d = metal::new(c"MTLInstanceAccelerationStructureDescriptor");
            let (buffer, offset) = instances.ok_or("there are no instances")?;
            msg!(d.0, "setInstanceDescriptorType:", INDIRECT => usize; ());
            msg!(d.0, "setInstanceDescriptorBuffer:", buffer => Id; ());
            msg!(d.0, "setInstanceDescriptorBufferOffset:", offset => usize; ());
            msg!(d.0, "setInstanceDescriptorStride:", INSTANCE => usize; ());
            msg!(d.0, "setInstanceCount:", *count as usize => usize; ());
            d
        }
        Inputs::Bottom(all) => {
            let list = metal::new(c"NSMutableArray");
            for g in all {
                msg!(list.0, "addObject:", geometry(g)?.0 => Id; ());
            }
            let d = metal::new(c"MTLPrimitiveAccelerationStructureDescriptor");
            msg!(d.0, "setGeometryDescriptors:", list.0 => Id; ());
            d
        }
    };
    msg!(d.0, "setUsage:", usage => usize; ());
    Ok(d)
}
/// The size of MTLIndirectAccelerationStructureInstanceDescriptor.
pub const INSTANCE: usize = 72;

fn geometry(g: &Geometry) -> Result<Obj, String> {
    const OPAQUE: u32 = 1;
    const NO_DUPLICATES: u32 = 2;
    const TRIANGLES: u32 = 0;
    let low = |n: u64| n as u32;
    let high = |n: u64| (n >> 32) as u32;
    let [first, second, third, ..] = g.n;
    let d;
    if g.kind == TRIANGLES {
        d = metal::new(c"MTLAccelerationStructureTriangleGeometryDescriptor");
        let (index_format, vertex_format, index_count, vertex_count) = (low(second), high(second), low(third), high(third));
        let [.., indices, vertices, stride] = g.n;
        let format = format(vertex_format).map_or(0, |f| f.vertex);
        if format == 0 {
            return Err(format!("vertices of the format {vertex_format} are not supported"));
        }
        let count = if index_format != 0 { index_count } else { vertex_count };
        if let Some((buffer, offset, _body)) = place(vertices) {
            msg!(d.0, "setVertexBuffer:", buffer => Id; ());
            msg!(d.0, "setVertexBufferOffset:", offset => usize; ());
        } else if count >= 3 {
            return Err("vertices are missing".into());
        }
        msg!(d.0, "setVertexFormat:", format as usize => usize; ());
        msg!(d.0, "setVertexStride:", stride as usize => usize; ());
        msg!(d.0, "setTriangleCount:", count as usize / 3 => usize; ());
        if index_format != 0 {
            const R32_UINT: u32 = crate::format::R32_UINT;
            let (buffer, offset, _body) = place(indices).ok_or("indices are missing")?;
            msg!(d.0, "setIndexBuffer:", buffer => Id; ());
            msg!(d.0, "setIndexBufferOffset:", offset => usize; ());
            msg!(d.0, "setIndexType:", (index_format == R32_UINT) as usize => usize; ());
        }
        if let Some((buffer, offset, _body)) = place(first) {
            const ROWS_FIRST: usize = 1;
            msg!(d.0, "setTransformationMatrixBuffer:", buffer => Id; ());
            msg!(d.0, "setTransformationMatrixBufferOffset:", offset => usize; ());
            msg!(d.0, "setTransformationMatrixLayout:", ROWS_FIRST => usize; ());
        }
    } else {
        d = metal::new(c"MTLAccelerationStructureBoundingBoxGeometryDescriptor");
        let (buffer, offset, _body) = place(second).ok_or("boxes are missing")?;
        msg!(d.0, "setBoundingBoxBuffer:", buffer => Id; ());
        msg!(d.0, "setBoundingBoxBufferOffset:", offset => usize; ());
        msg!(d.0, "setBoundingBoxStride:", third as usize => usize; ());
        msg!(d.0, "setBoundingBoxCount:", first as usize => usize; ());
    }
    msg!(d.0, "setOpaque:", g.flags & OPAQUE != 0 => bool; ());
    msg!(d.0, "setAllowDuplicateIntersectionFunctionInvocation:", g.flags & NO_DUPLICATES == 0 => bool; ());
    Ok(d)
}

// --- Storing structures in files ---

const DRIVER_GUID: Guid = guid(0x51c3_5a5e, 0x2c11, 0x4b44, 0xa1f0_7c6d5e4b3a29);
const DRIVER_VERSION: [u8; 16] = *b"gunnlod-2026-002";
const STORED_MAGIC: u32 = u32::from_le_bytes(*b"GAS1");
const STORED_VERSION: u32 = 1;
const STORED_HEADER: usize = 56;
const STORED_INSTANCE: usize = 64;
const NO_BOTTOM: u64 = u64::MAX;

fn read_memory(address: u64, len: usize) -> Result<Vec<u8>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let place = find(address).ok_or("the memory of a structure's input is missing")?;
    let end = place.offset.checked_add(len).ok_or("a structure's input is too large")?;
    if end > place.body.size() {
        return Err("a structure's input is too short".into());
    }
    let source = place.body.contents();
    if source.is_null() {
        return Err("a structure's input cannot be read".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(source.add(place.offset), len).to_vec() })
}
fn take<'a>(data: &'a [u8], at: &mut usize, len: usize) -> Result<&'a [u8], String> {
    let end = at.checked_add(len).ok_or("a stored structure is too large")?;
    let part = data.get(*at..end).ok_or("a stored structure is too short")?;
    *at = end;
    Ok(part)
}
fn u32_at(data: &[u8], at: &mut usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(take(data, at, 4)?.try_into().unwrap()))
}
fn u64_at(data: &[u8], at: &mut usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(take(data, at, 8)?.try_into().unwrap()))
}
fn instance_data(inputs: &Inputs) -> Result<Vec<u8>, String> {
    let Inputs::Top { address, count, is_indirect } = inputs else {
        return Err("a bottom-level structure has no instances".into());
    };
    let count = *count as usize;
    if !*is_indirect {
        return read_memory(*address, count.checked_mul(STORED_INSTANCE).ok_or("too many instances")?);
    }
    let mut all = Vec::with_capacity(count.checked_mul(STORED_INSTANCE).ok_or("too many instances")?);
    for i in 0..count {
        let pointer = read_memory(*address + i as u64 * 8, 8)?;
        let pointer = u64::from_le_bytes(pointer[..8].try_into().unwrap());
        all.extend(read_memory(pointer, STORED_INSTANCE)?);
    }
    Ok(all)
}
/// The bytes from the start of the first element to the end of the last one. Other data may come between them, but
/// a buffer may end right after the last one.
fn span(count: usize, stride: usize, last: usize) -> Option<usize> {
    count.checked_sub(1)?.checked_mul(stride)?.checked_add(last)
}
impl Geometry {
    /// The address fields that hold data for this geometry, and how many bytes each uses.
    fn segments(&self) -> Result<Vec<(usize, usize)>, String> {
        let low = |n: u64| (n as u32) as usize;
        let high = |n: u64| (n >> 32) as usize;
        if self.kind == 0 {
            let index_format = low(self.n[1]);
            let index_count = low(self.n[2]);
            let vertex_count = high(self.n[2]);
            let stride = usize::try_from(self.n[5]).map_err(|_| "vertices of a structure are too large")?;
            let mut all = Vec::new();
            if self.n[0] != 0 {
                all.push((0, 48));
            }
            if index_format != 0 {
                let bytes = match index_format as u32 {
                    crate::format::R16_UINT => 2,
                    crate::format::R32_UINT => 4,
                    _ => return Err("the indices of a structure are not supported".into()),
                };
                all.push((3, index_count.checked_mul(bytes).ok_or("too many indices")?));
            }
            if vertex_count > 0 {
                let last = format(high(self.n[1]) as u32).map_or(stride, |f| f.bytes as usize);
                all.push((4, span(vertex_count, stride, last).ok_or("too many vertices")?));
            }
            Ok(all)
        } else {
            let count = usize::try_from(self.n[0]).map_err(|_| "too many boxes")?;
            let stride = usize::try_from(self.n[2]).map_err(|_| "the boxes of a structure are too large")?;
            if count == 0 {
                Ok(Vec::new())
            } else {
                const BOX: usize = 24;
                Ok(vec![(1, span(count, stride, BOX).ok_or("too many boxes")?)])
            }
        }
    }
}
struct TopData {
    table: Vec<u64>,
    records: Vec<u8>,
}
fn top_data(inputs: &Inputs) -> Result<TopData, String> {
    let mut records = instance_data(inputs)?;
    let count = records.len() / STORED_INSTANCE;
    let mut table = Vec::new();
    for i in 0..count {
        let at = i * STORED_INSTANCE + 56;
        let address = u64::from_le_bytes(records[at..at + 8].try_into().unwrap());
        let index = if address == 0 {
            NO_BOTTOM
        } else {
            match table.iter().position(|p| *p == address) {
                Some(index) => index as u64,
                None => {
                    table.push(address);
                    (table.len() - 1) as u64
                }
            }
        };
        records[at..at + 8].copy_from_slice(&index.to_le_bytes());
    }
    Ok(TopData { table, records })
}
/// The bottom-level structures a top-level structure names.
pub fn children(inputs: &Inputs) -> Result<Vec<u64>, String> {
    match inputs {
        Inputs::Bottom(_) => Ok(Vec::new()),
        Inputs::Top { .. } => Ok(top_data(inputs)?.table),
    }
}
fn bottom_size(all: &[Geometry]) -> Result<usize, String> {
    let mut size = 20usize;
    for g in all {
        size = size.checked_add(56).ok_or("a stored structure is too large")?;
        for (_, len) in g.segments()? {
            size = size.checked_add(len).ok_or("a stored structure is too large")?;
        }
    }
    Ok(size)
}
/// How many bytes the serialized form needs, and how many bottom-level structures it names.
pub fn serialization_info(structure: &Structure) -> Result<(u64, u64), String> {
    const MISSING: &str = "a structure was built before the program asked about storing, so it cannot be stored. \
        GUNNLOD_KEEP_RAYS=1 keeps what is needed from the start";
    let definition = structure.definition().ok_or(MISSING)?;
    let (payload, pointers) = match &definition.inputs {
        Inputs::Bottom(all) => (bottom_size(all)?, 0usize),
        Inputs::Top { .. } => {
            let data = top_data(&definition.inputs)?;
            (20 + data.records.len(), data.table.len() * 8)
        }
    };
    let total = STORED_HEADER.checked_add(pointers).and_then(|n| n.checked_add(payload))
        .ok_or("a stored structure is too large")?;
    Ok((total as u64, (pointers / 8) as u64))
}
fn push_geometry(out: &mut Vec<u8>, g: &Geometry) {
    out.extend(g.kind.to_le_bytes());
    out.extend(g.flags.to_le_bytes());
    for n in g.n {
        out.extend(n.to_le_bytes());
    }
}
/// The bytes that hold a structure, including the header.
pub fn serialize(structure: &Structure) -> Result<Vec<u8>, String> {
    let definition = structure.definition().ok_or("the structure has nothing to store")?;
    let (table, bottom, records) = match &definition.inputs {
        Inputs::Bottom(all) => (Vec::new(), Some(all), None),
        Inputs::Top { .. } => {
            let data = top_data(&definition.inputs)?;
            (data.table, None, Some(data.records))
        }
    };
    let payload = match (&bottom, &records) {
        (Some(all), _) => bottom_size(all)?,
        (_, Some(records)) => 20 + records.len(),
        _ => return Err("a structure has no inputs".into()),
    };
    let total = STORED_HEADER.checked_add(table.len() * 8).and_then(|n| n.checked_add(payload))
        .ok_or("a stored structure is too large")?;
    let mut out = Vec::with_capacity(total);
    out.extend(DRIVER_GUID);
    out.extend(DRIVER_VERSION);
    out.extend((total as u64).to_le_bytes());
    out.extend((SIZE as u64).to_le_bytes());
    out.extend((table.len() as u64).to_le_bytes());
    for address in &table {
        out.extend(address.to_le_bytes());
    }
    out.extend(STORED_MAGIC.to_le_bytes());
    out.extend(STORED_VERSION.to_le_bytes());
    out.extend((if bottom.is_some() { 0u32 } else { 1u32 }).to_le_bytes());
    out.extend(definition.flags.to_le_bytes());
    match (&bottom, &records) {
        (Some(all), _) => {
            out.extend((all.len() as u32).to_le_bytes());
            for g in all.iter().copied() {
                push_geometry(&mut out, &g);
                for (field, len) in g.segments()? {
                    out.extend(read_memory(g.n[field], len)?);
                }
            }
        }
        (_, Some(records)) => {
            out.extend(((records.len() / STORED_INSTANCE) as u32).to_le_bytes());
            out.extend(records);
        }
        _ => return Err("a structure has no inputs".into()),
    }
    Ok(out)
}
/// Data copied from a stored structure, and what the structure was made from.
pub struct Loaded {
    pub inputs: Inputs,
    pub flags: u32,
    pub owned: Vec<Arc<Body>>,
    pub children: Vec<u64>,
}
/// Reads a structure that was stored in a buffer.
pub fn deserialize(address: u64) -> Result<Loaded, String> {
    let header = read_memory(address, STORED_HEADER)?;
    if header[..16] != DRIVER_GUID || header[16..32] != DRIVER_VERSION {
        return Err("the stored structure was made by another driver".into());
    }
    let total = u64::from_le_bytes(header[32..40].try_into().unwrap()) as usize;
    let wanted = u64::from_le_bytes(header[40..48].try_into().unwrap());
    let pointers = u64::from_le_bytes(header[48..56].try_into().unwrap()) as usize;
    if wanted != SIZE as u64 {
        return Err("the stored structure is for another kind of memory".into());
    }
    if total < STORED_HEADER || pointers > (total - STORED_HEADER) / 8 {
        return Err("a stored structure has a bad header".into());
    }
    let data = read_memory(address, total)?;
    let mut at = STORED_HEADER;
    let mut table = Vec::with_capacity(pointers);
    for _ in 0..pointers {
        table.push(u64_at(&data, &mut at)?);
    }
    let magic = u32_at(&data, &mut at)?;
    let version = u32_at(&data, &mut at)?;
    let kind = u32_at(&data, &mut at)?;
    let flags = u32_at(&data, &mut at)?;
    if magic != STORED_MAGIC || version != STORED_VERSION {
        return Err("the stored structure has another form".into());
    }
    let count = u32_at(&data, &mut at)? as usize;
    let mut owned = Vec::new();
    let mut bottom = Vec::new();
    let mut instance = None;
    if kind == 0 {
        if !table.is_empty() {
            return Err("a bottom-level structure names no others".into());
        }
        for _ in 0..count {
            let kind = u32_at(&data, &mut at)?;
            let flags = u32_at(&data, &mut at)?;
            let mut n = [0u64; 6];
            for value in &mut n {
                *value = u64_at(&data, &mut at)?;
            }
            let old = Geometry { kind, flags, n };
            let segments = old.segments()?;
            let mut new = old;
            if new.kind == 0 {
                new.n[0] = 0;
                new.n[3] = 0;
                new.n[4] = 0;
            } else {
                new.n[1] = 0;
            }
            for (field, len) in segments {
                if len == 0 {
                    continue;
                }
                let data = take(&data, &mut at, len)?;
                let block = Block::reachable(len).ok_or("no memory for a stored structure")?;
                unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), block.contents as *mut u8, len) };
                let body = Body::listed(block, len);
                new.n[field] = body.address;
                owned.push(body);
            }
            bottom.push(new);
        }
    } else if kind == 1 {
        let mut records = take(&data, &mut at, count.checked_mul(STORED_INSTANCE).ok_or("too many instances")?)?.to_vec();
        for i in 0..count {
            let at = i * STORED_INSTANCE + 56;
            let index = u64::from_le_bytes(records[at..at + 8].try_into().unwrap());
            let address = if index == NO_BOTTOM {
                0
            } else if let Some(address) = table.get(index as usize) {
                *address
            } else {
                return Err("a stored structure names too many others".into());
            };
            records[at..at + 8].copy_from_slice(&address.to_le_bytes());
        }
        let len = records.len().max(STORED_INSTANCE);
        let block = Block::reachable(len).ok_or("no memory for a stored structure")?;
        unsafe { std::ptr::copy_nonoverlapping(records.as_ptr(), block.contents as *mut u8, records.len()) };
        let body = Body::listed(block, len);
        let address = body.address;
        owned.push(body);
        instance = Some(Inputs::Top { address, count: count as u32, is_indirect: false });
    } else {
        return Err("a stored structure has an unknown kind".into());
    }
    let inputs = if let Some(instance) = instance { instance } else { Inputs::Bottom(bottom) };
    Ok(Loaded { inputs, flags, owned, children: table })
}

// --- Functions of the device and of command lists ---

/// D3D12_DISPATCH_RAYS_DESC: the shader tables, and how many rays start.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Default)]
pub struct RaysDesc {
    pub tables: [u64; 11],
    pub size: [u32; 3],
}
narrow::same!(RaysDesc);
pub unsafe extern "win64" fn DispatchRays(this: This<List>, desc: *const RaysDesc) {
    if !desc.is_null() {
        this.note(Command::DispatchRays(Box::new(*desc)));
    }
}
pub unsafe extern "win64" fn SetPipelineState1(this: This<List>, object: This<StateObject>) {
    if let Some(object) = object.get() {
        this.note(Command::RayPipeline(object));
    }
}

pub unsafe extern "win64" fn GetRaytracingAccelerationStructurePrebuildInfo(
    _this: This<Device>, _inputs: *const InputsDesc, out: *mut [u64; 3],
) {
    if !out.is_null() {
        // The structure, and the memory for building and for updating it.
        *out = if has_rays() { [SIZE; 3] } else { [0; 3] };
    }
}
/// Whether a stored structure says that this graphics card and driver made it.
pub unsafe extern "win64" fn CheckDriverMatchingIdentifier(_this: This<Device>, kind: u32, id: usize) -> u32 {
    const UNSUPPORTED_TYPE: u32 = 1;
    const UNRECOGNIZED: u32 = 2;
    const INCOMPATIBLE_VERSION: u32 = 3;
    if kind != 0 {
        return UNSUPPORTED_TYPE;
    }
    KEEPS_INPUTS.store(true, SeqCst);
    if id == 0 {
        return UNRECOGNIZED;
    }
    let bytes = std::slice::from_raw_parts(id as *const u8, 32);
    if bytes[..16] != DRIVER_GUID {
        return UNRECOGNIZED;
    }
    if bytes[16..] != DRIVER_VERSION {
        return INCOMPATIBLE_VERSION;
    }
    0
}
/// D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InfoDesc {
    to: u64,
    kind: u32,
}
narrow::same!(InfoDesc);
/// What programs want to know about finished structures.
unsafe fn note_info(list: &List, d: &InfoDesc, structures: &[u64]) {
    const SERIALIZATION: u32 = 2;
    if d.kind == SERIALIZATION {
        KEEPS_INPUTS.store(true, SeqCst);
    }
    list.note(Command::StructureInfo { to: d.to, kind: d.kind, structures: structures.to_vec() });
}
pub unsafe extern "win64" fn BuildRaytracingAccelerationStructure(
    this: This<List>, desc: *const BuildDesc, count: u32, infos: *const InfoDesc,
) {
    if desc.is_null() {
        return;
    }
    let d = &*desc;
    let Some(inputs) = inputs(&d.inputs) else { return };
    let flags = d.inputs.flags;
    let from = (flags & PERFORM_UPDATE != 0 && d.from != 0).then_some(d.from);
    this.note(Command::Build(Box::new(Build { to: d.to, from, inputs, flags })));
    if !infos.is_null() {
        std::slice::from_raw_parts(infos, count as usize).iter().for_each(|i| note_info(&this, i, &[d.to]));
    }
}
pub unsafe extern "win64" fn EmitRaytracingAccelerationStructurePostbuildInfo(
    this: This<List>, desc: *const InfoDesc, count: u32, structures: *const u64,
) {
    if !desc.is_null() {
        let all = if structures.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(structures, count as usize)
        };
        note_info(&this, &*desc, all);
    }
}
pub unsafe extern "win64" fn CopyRaytracingAccelerationStructure(this: This<List>, to: u64, from: u64, mode: u32) {
    const CLONE: u32 = 0;
    const COMPACT: u32 = 1;
    const SERIALIZE: u32 = 3;
    const DESERIALIZE: u32 = 4;
    if matches!(mode, SERIALIZE | DESERIALIZE) {
        KEEPS_INPUTS.store(true, SeqCst);
    }
    match mode {
        CLONE | COMPACT | SERIALIZE | DESERIALIZE => this.note(Command::CopyStructure { to, from, mode }),
        _ => once("storing structures for ray tracing is not supported".into()),
    }
}
