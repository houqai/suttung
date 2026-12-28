//! Acceleration structures, which rays are tested against.
//!
//! The memory that a program sets aside for one gets only a `Header`. The structure itself is an
//! object of Metal, whose size the program never learns. Shaders and the building of other
//! structures start from the address of the header.
use super::list::{Command, List};
use super::memory::{has_reachable, Block, Reached};
use super::state_object::StateObject;
use super::*;
use crate::format::format;
use crate::metal::{self, Id, Obj};
use crate::once;
use std::collections::BTreeMap;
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

/// `Scene` in dxil.rs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Header {
    /// The MTLResourceID.
    pub structure: u64,
    /// The address of the contributions of all instances to the index of their hit groups.
    pub contributions: u64,
}
pub struct Structure {
    /// Comes first, since it must go before the object.
    _reached: Reached,
    pub object: Obj,
    pub size: usize,
    pub contributions: Option<Arc<Block>>,
}
impl Structure {
    pub fn new(size: usize, instances: Option<u32>) -> Option<Arc<Structure>> {
        let device = metal::device()?;
        let object = Obj::owned(msg!(device, "newAccelerationStructureWithSize:", size => usize; Id))?;
        let contributions = match instances {
            Some(n) => Some(Block::reachable(n as usize * 4)?),
            None => None,
        };
        Some(Arc::new(Structure { _reached: Reached::new(object.0), object, size, contributions }))
    }
    pub fn header(&self) -> Header {
        Header {
            structure: msg!(self.object.0, "gpuResourceID"; u64),
            contributions: self.contributions.as_ref().map_or(0, |c| msg!(c.buffer.0, "gpuAddress"; u64)),
        }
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
/// D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC
#[repr(C)]
pub struct BuildDesc {
    to: u64,
    inputs: InputsDesc,
    from: u64,
    _scratch: u64,
}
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

// --- Functions of the device and of command lists ---

/// D3D12_DISPATCH_RAYS_DESC: the shader tables, and how many rays start.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Default)]
pub struct RaysDesc {
    pub tables: [u64; 11],
    pub size: [u32; 3],
}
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
/// Nothing from another graphics card or another version can be read.
pub unsafe extern "win64" fn CheckDriverMatchingIdentifier(_this: This<Device>, _kind: u32, _id: usize) -> u32 {
    const UNRECOGNIZED: u32 = 2;
    UNRECOGNIZED
}
/// D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InfoDesc {
    to: u64,
    kind: u32,
}
/// What programs want to know about finished structures. All of it is known in advance.
unsafe fn note_info(list: &List, d: &InfoDesc, count: u32) {
    const COMPACTED_SIZE: u32 = 0;
    const CURRENT_SIZE: u32 = 3;
    // Structures that can be stored in files have two numbers each.
    let (value, words) = match d.kind {
        COMPACTED_SIZE | CURRENT_SIZE => (SIZE as u32, 2),
        _ => {
            once("storing structures for ray tracing is not supported".into());
            (0, 4)
        }
    };
    for i in 0..count {
        for word in 0..words {
            list.note(Command::Write(d.to + u64::from(i * words + word) * 4, if word == 0 { value } else { 0 }));
        }
    }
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
        std::slice::from_raw_parts(infos, count as usize).iter().for_each(|i| note_info(&this, i, 1));
    }
}
pub unsafe extern "win64" fn EmitRaytracingAccelerationStructurePostbuildInfo(
    this: This<List>, desc: *const InfoDesc, count: u32, _structures: *const u64,
) {
    if !desc.is_null() {
        note_info(&this, &*desc, count);
    }
}
pub unsafe extern "win64" fn CopyRaytracingAccelerationStructure(this: This<List>, to: u64, from: u64, mode: u32) {
    const CLONE: u32 = 0;
    const COMPACT: u32 = 1;
    match mode {
        CLONE | COMPACT => this.note(Command::CopyStructure { to, from, is_compact: mode == COMPACT }),
        _ => once("storing structures for ray tracing is not supported".into()),
    }
}
