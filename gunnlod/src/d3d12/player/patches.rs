//! Tessellation.
//!
//! Metal divides patches by itself, but wants to know how finely before a render pass starts. So
//! vertex shaders and hull shaders run as compute shaders that leave their outputs in memory, and
//! the domain shader is the vertex shader of the pass.
use super::*;
use crate::d3d12::pipeline::Tessellation;
use crate::msl::Memory;

/// What a draw command says. The first index and the base vertex count from the start of buffers.
#[derive(Clone, Copy)]
pub struct Vertices {
    pub count: u32,
    pub instances: u32,
    pub first: u32,
    pub base: i32,
    pub first_instance: u32,
    pub is_indexed: bool,
}
/// Where the stages of the current draw find what they hand to each other.
#[derive(Default)]
pub struct Handed {
    pub info: [u32; 8],
    places: [Option<(Arc<Block>, usize)>; 4],
    /// The Metal buffer and the offset.
    indices: Option<(Id, usize)>,
}
impl Handed {
    fn at(&self, memory: Memory) -> Option<(Id, usize)> {
        let n = match memory {
            Memory::Info => return None,
            Memory::Indices => return self.indices,
            Memory::Vertices => 0,
            Memory::Points => 1,
            Memory::Patches => 2,
            Memory::Factors => 3,
        };
        self.places[n].as_ref().map(|(block, offset)| (block.buffer.0, *offset))
    }
}
/// MTLRegion
#[repr(C)]
struct Region3 {
    origin: Size,
    size: Size,
}

impl Player {
    /// Memory for one draw command.
    fn scratch(&mut self, size: usize) -> Option<(Arc<Block>, usize)> {
        const ALIGNMENT: usize = 256;
        const CHUNK: usize = 4 << 20;
        let size = size.max(4).next_multiple_of(ALIGNMENT);
        if let Some((block, used, room)) = &mut self.scratch {
            if *used + size <= *room {
                let at = *used;
                *used += size;
                return Some((block.clone(), at));
            }
        }
        // Commands that use the old one keep it.
        let room = size.max(CHUNK);
        let block = Block::new(room)?;
        self.scratch = Some((block.clone(), size, room));
        Some((block, 0))
    }
    /// Tells a shader about memory that stages share.
    pub(super) fn bind_handed(&mut self, e: Id, stage: usize, index: usize, memory: Memory) {
        if memory == Memory::Info {
            return self.told.numbers(e, stage, index, &self.handed.info);
        }
        let (buffer, offset) = self.handed.at(memory).unwrap_or((self.zeros.buffer.0, 0));
        self.told.buffer(e, stage, index, buffer, offset);
    }
    /// Runs a part as a compute shader for a number of threads.
    fn run_part(&mut self, pipeline: &Pipeline, part: &Part, state: Id, threads: [usize; 2]) -> Option<()> {
        let e = self.compute();
        msg!(e, "setComputePipelineState:", state => Id; ());
        self.bind(e, crate::context::COMPUTE, GRAPHICS, pipeline, part);
        let size = Size { width: threads[0], height: threads[1], depth: 1 };
        let group = Size { width: threads[0].min(32), height: 1, depth: 1 };
        msg!(e, "setStageInRegion:", Region3 { origin: Size { width: 0, height: 0, depth: 0 }, size } => Region3; ());
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", size => Size, group => Size; ());
        Some(())
    }
    /// Runs the vertex shader, whose outputs go to memory in the order of the vertices.
    fn capture(&mut self, pipeline: &Pipeline, graphics: &Graphics, t: &Tessellation, v: Vertices) -> Option<()> {
        let compiled = t.capture.compiled()?;
        let indices = if v.is_indexed { Some(self.indices()?) } else { None };
        let mut strides = [0; VERTEX_BUFFERS];
        for a in graphics.attributes.iter() {
            strides[a.slot as usize] = self.set.vertices[a.slot as usize].as_ref().map_or(0, |(_, stride)| *stride);
        }
        let kind = indices.map(|(_, _, kind)| kind);
        let state = t.capture_state(compiled, &graphics.attributes, strides, kind)?;
        let size = (compiled.stride * 4) as usize * v.count as usize * v.instances as usize;
        self.handed.places[0] = Some(self.scratch(size)?);
        self.handed.info[0] = compiled.stride;
        self.handed.info[1] = v.count;
        self.handed.info[2] = kind.map_or(0, |k| k as u32 + 1);
        self.handed.indices = indices.map(|(buffer, start, kind)| (buffer, start + v.first as usize * (2 << kind)));
        let e = self.compute();
        for a in graphics.attributes.iter() {
            let stride = strides[a.slot as usize] as i64;
            let skipped = match (a.per_instance, a.step) {
                (true, 0) => 0,
                (true, step) => i64::from(v.first_instance / step),
                _ if v.is_indexed => i64::from(v.base),
                _ => i64::from(v.first),
            };
            let place = self.set.vertices[a.slot as usize].as_ref().and_then(|(place, _)| {
                let (buffer, start) = place.body.buffer()?;
                Some((buffer, usize::try_from((start + place.offset) as i64 + skipped * stride).ok()?))
            });
            let (buffer, offset) = place.unwrap_or((self.zeros.buffer.0, 0));
            self.told.buffer(e, crate::context::COMPUTE, vertex_index(a.slot), buffer, offset);
        }
        self.run_part(pipeline, &t.capture, state.0, [v.count as usize, v.instances as usize])
    }
    pub(super) fn draw_patches(&mut self, mut v: Vertices) -> Option<()> {
        let pipeline = self.set.pipeline.clone()?;
        let Work::Graphics(graphics) = &pipeline.work else { return None };
        let t = graphics.tessellation.as_ref()?;
        // Patches with 1 to 32 vertices follow the other kinds of primitives.
        let vertices = self.set.topology.checked_sub(32).filter(|n| (1..=32).contains(n))?;
        let patches = v.count / vertices;
        let all = patches as usize * v.instances as usize;
        if all == 0 {
            return Some(());
        }
        v.count = patches * vertices;
        if self.order.is_none() && [&t.capture, &t.hull, &t.constants].iter().any(|p| p.chooses()) {
            self.keep_order()?;
        }
        let (hull, constants) = (t.hull.compiled()?, t.constants.compiled()?);
        let points = t.patch.outputs as usize;
        let factors = if t.patch.domain == 3 { 12 } else { 8 };
        self.capture(&pipeline, graphics, t, v)?;
        self.handed.info[3..].copy_from_slice(&[patches, vertices, hull.stride, t.patch.outputs, constants.stride]);
        self.handed.places[1] = Some(self.scratch(all * points * hull.stride as usize * 4)?);
        self.handed.places[2] = Some(self.scratch(all * constants.stride as usize * 4)?);
        self.handed.places[3] = Some(self.scratch(all * factors)?);
        self.run_part(&pipeline, &t.hull, hull.pipeline.as_ref()?.0, [points, all])?;
        self.run_part(&pipeline, &t.constants, constants.pipeline.as_ref()?.0, [all, 1])?;

        self.changed = true;
        let (e, _) = self.prepare()?;
        let (buffer, offset) = self.handed.at(Memory::Factors)?;
        msg!(e, "setTessellationFactorBuffer:offset:instanceStride:", buffer => Id, offset => usize, 0 => usize; ());
        msg!(e, "drawPatches:patchStart:patchCount:patchIndexBuffer:patchIndexBufferOffset:instanceCount:baseInstance:",
            points => usize, 0 => usize, all => usize, std::ptr::null_mut() => Id, 0 => usize, 1 => usize, 0 => usize; ());
        Some(())
    }
}
