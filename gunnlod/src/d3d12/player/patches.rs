//! Tessellation, and vertices that go to buffers of the program.
//!
//! Metal divides patches by itself, but wants to know how finely before a render pass starts. So
//! vertex shaders and hull shaders run as compute shaders that leave their outputs in memory, and
//! the domain shader is the vertex shader of the pass.
use super::*;
use crate::d3d12::pipeline::{Capture, Expansion, Streams, Tessellation};
use crate::msl::Memory;
use std::sync::OnceLock;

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
    /// Instead of `info` for a geometry shader, see `msl::geometry_start`.
    geometry: Vec<u32>,
    /// What each invocation of a geometry shader has counted, and the numbers of its primitives.
    counts: Option<(Arc<Block>, usize)>,
    primitive_ids: Option<(Arc<Block>, usize)>,
    places: [Option<(Arc<Block>, usize)>; 4],
    /// The domain coordinates that a domain shader evaluates.
    coordinates: Option<(Arc<Block>, usize)>,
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
            Memory::Counts => return self.counts.as_ref().map(|(block, offset)| (block.buffer.0, *offset)),
            Memory::Locks => {
                static LOCKS: OnceLock<Option<Arc<Block>>> = OnceLock::new();
                let locks = LOCKS.get_or_init(|| Block::new(crate::dxil::LOCKS * 4));
                return locks.as_ref().map(|block| (block.buffer.0, 0));
            }
            Memory::Coordinates => {
                return self.coordinates.as_ref().map(|(block, offset)| (block.buffer.0, *offset));
            }
            Memory::PrimitiveIds => return self.primitive_ids.as_ref().map(|(block, offset)| (block.buffer.0, *offset)),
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
    pub(super) fn scratch(&mut self, size: usize) -> Option<(Arc<Block>, usize)> {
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
        if memory == Memory::Info && !self.handed.geometry.is_empty() {
            return self.told.numbers(e, stage, index, &self.handed.geometry);
        }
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
    /// Does what comes before a render pass. False if there is nothing left to draw.
    pub(super) fn goes_on(&mut self, v: Vertices) -> bool {
        let Some(pipeline) = self.set.pipeline.clone() else { return false };
        let Work::Graphics(graphics) = &pipeline.work else { return false };
        if graphics.is_mesh {
            return false; // the program has mixed something up
        }
        if let Some(t) = &graphics.tessellation {
            self.draw_patches(&pipeline, graphics, t, v);
            return false;
        }
        if let Some(x) = &graphics.expansion {
            self.draw_expanded(&pipeline, graphics, x, v);
            self.handed.geometry.clear();
            return false;
        }
        if let Some(streams) = &graphics.streams {
            self.write_vertices(&pipeline, graphics, streams, v);
            return streams.draws;
        }
        true
    }
    /// Writes the vertices to buffers of the program.
    fn write_vertices(&mut self, pipeline: &Pipeline, graphics: &Graphics, streams: &Streams, v: Vertices) -> Option<()> {
        let (corners, is_strip) = match self.set.topology {
            1 => (1, false),
            2 => (2, false),
            3 => (2, true),
            4 => (3, false),
            5 => (3, true),
            _ => return None,
        };
        let primitives = if is_strip { (v.count + 1).saturating_sub(corners) } else { v.count / corners };
        if primitives == 0 {
            return None;
        }
        if let Some(capture) = &streams.capture {
            if self.order.is_none() && capture.part.chooses() {
                self.keep_order()?;
            }
            self.capture(pipeline, graphics, capture, v)?;
        }
        self.write_captured(streams, &v, primitives, corners, is_strip, None)
    }
    /// Writes captured vertices to the buffers of stream output.
    fn write_captured(&mut self, streams: &Streams, v: &Vertices, primitives: u32, corners: u32,
        is_strip: bool, indirect: Option<Id>) -> Option<()> {
        let from = self.handed.at(Memory::Vertices)?;
        for (words, [address, size, used]) in streams.words.iter().zip(self.set.streams) {
            let Some(to) = find(address).filter(|_| !words.is_empty()) else { continue };
            let (table, start) = self.scratch(words.len() * 4)?;
            unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), (table.contents + start) as *mut u32, words.len()) };
            // Without a place for the number of bytes, every draw starts from the beginning.
            let (none, none_start) = self.scratch(4)?;
            unsafe { ((none.contents + none_start) as *mut u32).write(0) };
            let place = |p: &Place| p.body.buffer().map(|(buffer, start)| (buffer, start + p.offset));
            let used = find(used).as_ref().and_then(place).unwrap_or((none.buffer.0, none_start));
            let size = size.min((to.body.size() - to.offset) as u64) as u32;
            let (stride, all) = (words.len() as u32, primitives * v.instances);
            if let Some(buffer) = indirect {
                let layout = [self.handed.info[0], stride, corners, size];
                let buffers = [place(&to)?, from, (table.buffer.0, start), used, (buffer, 0)];
                self.run_helper("output_lines", &buffers, &layout, 256);
                self.run_helper("advance_lines", &[used, (buffer, 0)], &layout, 1);
                continue;
            }
            let numbers = [self.handed.info[0], stride, v.count, primitives, corners, is_strip as u32, size / 4];
            let buffers = [place(&to)?, from, (table.buffer.0, start), used];
            self.run_helper("stream", &buffers, &numbers, all as usize * corners as usize * words.len());
            self.run_helper("advance", &[used], &[corners * stride * 4, all, size, 0], 1);
        }
        Some(())
    }
    /// Runs the vertex shader, whose outputs go to memory in the order of the vertices.
    fn capture(&mut self, pipeline: &Pipeline, graphics: &Graphics, capture: &Capture, v: Vertices) -> Option<()> {
        let compiled = capture.part.compiled()?;
        let indices = if v.is_indexed { Some(self.indices()?) } else { None };
        let mut strides = [0; VERTEX_BUFFERS];
        for a in graphics.attributes.iter() {
            strides[a.slot as usize] = self.set.vertices[a.slot as usize].as_ref().map_or(0, |(_, stride)| *stride);
        }
        let kind = indices.map(|(_, _, kind)| kind);
        let state = capture.state(compiled, &graphics.attributes, strides, kind)?;
        let size = (compiled.stride * 4) as usize * v.count as usize * v.instances as usize;
        self.handed.places[0] = Some(self.scratch(size)?);
        self.handed.info[0] = compiled.stride;
        self.handed.info[1] = v.count;
        self.handed.info[2] = kind.map_or(0, |k| k as u32 + 1);
        self.handed.info[3] = v.first_instance;
        self.handed.info[4] = if v.is_indexed { v.base as u32 } else { v.first };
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
        self.run_part(pipeline, &capture.part, state.0, [v.count as usize, v.instances as usize])
    }
    /// Runs the vertex shader and the geometry shader as compute shaders, and draws what they leave in memory.
    fn draw_expanded(&mut self, pipeline: &Pipeline, graphics: &Graphics, x: &Expansion, v: Vertices) -> Option<()> {
        let gs = x.gs;
        // The primitives, and the vertices from one to the next.
        let (primitives, step) = match (self.set.topology, gs.input) {
            (1, 1) => (v.count, 1),
            (2, 2) => (v.count / 2, 2),
            (3, 2) => (v.count.saturating_sub(1), 1),
            (4, 3) => (v.count / 3, 3),
            (5, 3) => (v.count.saturating_sub(2), 1),
            (10, 6) => (v.count / 4, 4),
            (11, 6) => (v.count.saturating_sub(3), 1),
            (12, 7) => (v.count / 6, 6),
            (13, 7) => (v.count.saturating_sub(4) / 2, 2),
            (topology, input) => {
                once(format!("a geometry shader for {input} with the topology {topology} is not supported"));
                return None;
            }
        };
        if primitives == 0 || v.instances == 0 {
            return Some(());
        }
        if self.order.is_none() && (x.capture.part.chooses() || x.part.chooses()) {
            self.keep_order()?;
        }
        let compiled = x.part.compiled()?;
        let region = gs.index_region()?;
        let row = x.part.code.registers()[1] as usize * 16;
        let all = primitives.checked_mul(v.instances)?.checked_mul(gs.instances)? as usize;
        const MOST_BYTES: usize = 1 << 30;
        let (points, indices) = ((all * gs.most as usize + 1) * row, all * region as usize * 4);
        if points + indices > MOST_BYTES {
            once("a geometry shader makes too much for one draw".into());
            return None;
        }
        self.capture(pipeline, graphics, &x.capture, v)?;
        let (vertices, first) = self.scratch(points)?;
        let (list, list_at) = self.scratch(indices)?;
        let (ids, ids_at) = self.scratch(primitives as usize * 4)?;
        unsafe {
            // Unused indices point to the first vertex, and that is outside of everything visible.
            std::ptr::write_bytes((vertices.contents + first) as *mut u8, 0, row);
            let far = (vertices.contents + first + x.position as usize * 16) as *mut [f32; 4];
            far.write([10.0, 10.0, 10.0, 1.0]);
            std::ptr::write_bytes((list.contents + list_at) as *mut u8, 0, indices);
            let numbers = std::slice::from_raw_parts_mut((ids.contents + ids_at) as *mut u32, primitives as usize);
            numbers.iter_mut().enumerate().for_each(|(i, n)| *n = i as u32);
        }
        self.handed.geometry = [self.handed.info[0], v.count, primitives, step].into_iter().chain(x.mapping.iter().copied()).chain([0]).collect();
        self.handed.places[1] = Some((vertices.clone(), first));
        self.handed.indices = Some((list.buffer.0, list_at));
        self.handed.counts = Some(self.scratch(all * 4)?);
        self.handed.primitive_ids = Some((ids, ids_at));
        let e = self.compute();
        msg!(e, "setComputePipelineState:", compiled.pipeline.as_ref()?.0 => Id; ());
        self.bind(e, crate::context::COMPUTE, GRAPHICS, pipeline, &x.part);
        let threads = Size { width: primitives as usize, height: v.instances as usize, depth: gs.instances as usize };
        let group = Size { width: threads.width.min(32), height: 1, depth: 1 };
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", threads => Size, group => Size; ());

        // MTLPrimitiveType, and what a pipeline calls the same.
        let corners = gs.output_vertices()?;
        let (primitive, class) = match corners { 1 => (0, 1), 2 => (1, 2), _ => (3, 3) };
        let e = self.captured_pass(pipeline, graphics, class, x.reader.clone(), (vertices.buffer.0, first))?;
        msg!(e, "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:",
            primitive => usize, all * region as usize => usize, 1 => usize, list.buffer.0 => Id, list_at => usize; ());
        Some(())
    }
    fn draw_patches(&mut self, pipeline: &Pipeline, graphics: &Graphics, t: &Tessellation, mut v: Vertices) -> Option<()> {
        // Patches with 1 to 32 vertices follow the other kinds of primitives.
        let vertices = self.set.topology.checked_sub(32).filter(|n| (1..=32).contains(n))?;
        let patches = v.count / vertices;
        let all = patches.checked_mul(v.instances)? as usize;
        if all == 0 {
            return Some(());
        }
        v.count = patches * vertices;
        let chooses = [&t.capture.part, &t.hull].iter().any(|p| p.chooses())
            || t.constants.as_ref().is_some_and(|p| p.chooses())
            || t.phases.iter().any(|(p, _)| p.chooses());
        if self.order.is_none() && chooses {
            self.keep_order()?;
        }
        let hull = t.hull.compiled()?;
        let mut patch_stride = t.constants.as_ref().map_or(0, |c| c.compiled().map_or(0, |c| c.stride));
        for (phase, _) in &t.phases {
            patch_stride = patch_stride.max(phase.compiled()?.stride);
        }
        let points = t.patch.outputs as usize;
        let factors = if t.patch.domain == 3 { 12 } else { 8 };
        self.capture(pipeline, graphics, &t.capture, v)?;
        self.handed.info[3] = patches;
        self.handed.info[4] = vertices;
        self.handed.info[7] = patch_stride;
        // Model 6 uses one patch constant phase, whose indexing puts the stride first.
        if t.constants.is_some() {
            self.handed.info[5] = hull.stride;
            self.handed.info[6] = t.patch.outputs;
        } else {
            self.handed.info[5] = t.patch.outputs;
            self.handed.info[6] = hull.stride;
        }
        self.handed.places[1] = Some(self.scratch(all * points * hull.stride as usize * 4)?);
        self.handed.places[2] = Some(self.scratch(all * patch_stride as usize * 4)?);
        self.handed.places[3] = Some(self.scratch(all * factors)?);
        self.run_part(pipeline, &t.hull, hull.pipeline.as_ref()?.0, [points, all])?;
        if let Some(constants) = &t.constants {
            let compiled = constants.compiled()?;
            self.run_part(pipeline, constants, compiled.pipeline.as_ref()?.0, [all, 1])?;
        } else {
            for (phase, count) in &t.phases {
                let compiled = phase.compiled()?;
                self.run_part(pipeline, phase, compiled.pipeline.as_ref()?.0, [(*count).max(1) as usize, all])?;
            }
        }

        if matches!(t.patch.primitive, 3 | 4) {
            if graphics.streams.as_ref().is_none_or(|s| s.draws) {
                self.changed = true;
                let (e, _) = self.prepare()?;
                let (buffer, offset) = self.handed.at(Memory::Factors)?;
                msg!(e, "setTessellationFactorBuffer:offset:instanceStride:", buffer => Id, offset => usize, 0 => usize; ());
                msg!(e, "drawPatches:patchStart:patchCount:patchIndexBuffer:patchIndexBufferOffset:instanceCount:baseInstance:",
                    points => usize, 0 => usize, all => usize, std::ptr::null_mut() => Id, 0 => usize, 1 => usize, 0 => usize; ());
            }
            if graphics.streams.is_some() {
                self.write_tessellation_streams(pipeline, graphics, t, v, patches)?;
            }
        } else if t.patch.domain == 1 {
            self.draw_isolines(pipeline, graphics, t, v, patches)?;
        } else {
            self.write_tessellation_points(pipeline, graphics, t, v, patches)?;
        }
        Some(())
    }
    /// The GPU produces both indirect argument lists. Reuse the same buffers after
    /// each draw, so temporary storage is bounded even at the highest subdivision.
    fn draw_isolines(
        &mut self, pipeline: &Pipeline, graphics: &Graphics, t: &Tessellation, v: Vertices, patches: u32,
    ) -> Option<()> {
        let domain = t.domain.as_ref()?;
        let compiled = domain.compiled()?;
        let state = compiled.pipeline.as_ref()?.0;
        let stride = compiled.stride as usize;
        let corners = if t.patch.primitive == 1 { 1 } else { 2 };
        let max_vertices = if corners == 1 { 64 * 65 } else { 64 * 128 };
        let bytes = max_vertices * (16 + stride * 4);
        let batch = patches.min(((4 << 20) / bytes).clamp(1, 16) as u32);
        let capacity = batch as usize * max_vertices;
        let factors = self.handed.at(Memory::Factors)?;
        let offset = 256;
        let start = offset + capacity * 16;
        let need = start + capacity * stride * 4;
        if self.isolines.as_ref().is_none_or(|(_, size)| *size < need) {
            self.isolines = Some((Block::new(need)?, need));
        }
        let block = self.isolines.as_ref()?.0.clone();
        let buffer = block.buffer.0;
        let buffers = [(buffer, offset), (buffer, 0), factors];
        self.handed.coordinates = Some((block.clone(), offset));
        self.handed.places[0] = Some((block, start));
        self.handed.info[0] = compiled.stride;
        self.helper("isolines")?;
        for instance in 0..v.instances {
            for local in (0..patches).step_by(batch as usize) {
                let count = batch.min(patches - local);
                let first = instance.checked_mul(patches)?.checked_add(local)?;
                let numbers = [first, count, instance, t.patch.partition, corners];
                self.run_helper("isolines", &buffers, &numbers, count as usize * 64);
                let e = self.compute();
                msg!(e, "setComputePipelineState:", state => Id; ());
                self.bind(e, crate::context::COMPUTE, GRAPHICS, pipeline, domain);
                let threads = Size { width: 32, height: 1, depth: 1 };
                msg!(e, "dispatchThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerThreadgroup:",
                    buffer => Id, 16 => usize, threads => Size; ());
                if let Some(streams) = &graphics.streams {
                    self.write_captured(streams, &v, 0, corners, false, Some(buffer))?;
                    if !streams.draws { continue }
                }
                let source = graphics.vertex.code.output_vertex(None).map_err(once).ok()?;
                let e = self.captured_pass(pipeline, graphics, corners as usize, source, (buffer, start))?;
                msg!(e, "drawPrimitives:indirectBuffer:indirectBufferOffset:",
                    corners as usize - 1 => usize, buffer => Id, 0 => usize; ());
            }
        }
        self.changed = true;
        Some(())
    }
    /// Evaluates points made from triangles and quads, then draws them and writes streams.
    fn write_tessellation_points(
        &mut self, pipeline: &Pipeline, graphics: &Graphics, t: &Tessellation, v: Vertices, patches: u32,
    ) -> Option<()> {
        let domain = t.domain.as_ref()?;
        let compiled = domain.compiled()?;
        let stride = compiled.stride as usize;
        let state = compiled.pipeline.as_ref()?.0;
        if t.patch.primitive != 1 {
            once("tessellation into lines from triangles and quads is not supported".into());
            return None;
        }
        let factor_count = if t.patch.domain == 3 { 6 } else { 4 };
        let (factors, factor_at) = self.handed.places[3].clone()?;
        self.wait_for_indirect();
        let halves = (factors.contents + factor_at) as *const u16;
        let streams = graphics.streams.as_ref();
        let raster = streams.is_none_or(|s| s.draws);
        let mut coordinates: Vec<f32> = Vec::new();
        let mut next = 0;
        let total = patches.checked_mul(v.instances)?;
        while next < total {
            let instance = next / patches;
            coordinates.clear();
            let mut primitives = 0u32;
            while next / patches == instance && coordinates.len() < 65536 {
                let patch = next;
                next += 1;
                let mut values = [0.0f32; 6];
                for (i, value) in values.iter_mut().take(factor_count).enumerate() {
                    *value = crate::context::half_to_float(unsafe {
                        halves.add(patch as usize * factor_count + i).read_volatile()
                    });
                }
                let patch_bits = f32::from_bits(patch);
                let instance_bits = f32::from_bits(instance);
                let mesh = crate::tessellation::mesh(t.patch.domain, t.patch.partition, 3, &values[..factor_count])?;
                for point in &mesh.points {
                    coordinates.extend_from_slice(&[point[0], point[1], patch_bits, instance_bits]);
                    primitives += 1;
                }
            }
            if coordinates.is_empty() {
                continue;
            }
            let vertex_count = u32::try_from(coordinates.len() / 4).ok()?;
            let (coordinates_block, coordinates_at) = self.scratch(coordinates.len() * 4)?;
            unsafe {
                std::slice::from_raw_parts_mut((coordinates_block.contents + coordinates_at) as *mut f32, coordinates.len())
                    .copy_from_slice(&coordinates);
            }
            let size = vertex_count as usize * stride * 4;
            let (vertices, vertices_at) = self.scratch(size)?;
            unsafe { std::ptr::write_bytes((vertices.contents + vertices_at) as *mut u8, 0, size) };
            self.handed.places[0] = Some((vertices.clone(), vertices_at));
            self.handed.coordinates = Some((coordinates_block, coordinates_at));
            self.handed.info[0] = stride as u32;
            self.run_part(pipeline, domain, state, [vertex_count as usize, 1])?;
            let one = Vertices {
                count: vertex_count, instances: 1, first: 0, base: 0, first_instance: 0, is_indexed: false,
            };
            if raster {
                let from = (vertices.buffer.0, vertices_at);
                let source = graphics.vertex.code.output_vertex(None).map_err(once).ok()?;
                let e = self.captured_pass(pipeline, graphics, 1, source, from)?;
                msg!(e, "drawPrimitives:vertexStart:vertexCount:instanceCount:baseInstance:",
                    0 => usize, 0 => usize, vertex_count as usize => usize, 1 => usize, instance as usize => usize; ());
            }
            if let Some(streams) = streams {
                self.write_captured(streams, &one, primitives, 1, false, None)?;
            }
        }
        self.changed = true;
        Some(())
    }
    /// Draws captured vertices with a vertex shader made for this shader's outputs.
    fn captured_pass(&mut self, pipeline: &Pipeline, graphics: &Graphics, class: usize, source: String, from: (Id, usize)) -> Option<Id> {
        let e = self.begin_pass()?;
        self.set_generated_pipeline(e, graphics, class, source)?;
        let set = &self.set;
        let depth = if set.targets[TARGETS].is_some() { &graphics.depth } else { &self.no_depth };
        self.told.raster(e, &graphics.raster);
        self.told.depth(e, depth.0, set.stencil_reference);
        self.told.blend_factor(e, set.blend_factor);
        self.told.viewports(e, &set.viewports, Some(&set.scissors), self.pass_size);
        if let Some(pixel) = &graphics.pixel {
            self.bind(e, PIXEL, GRAPHICS, pipeline, pixel);
        }
        self.told.buffer(e, VERTEX, 0, from.0, from.1);
        self.changed = true;
        Some(e)
    }
    /// Evaluates the domain shader and writes its vertices to stream output buffers.
    fn write_tessellation_streams(
        &mut self, pipeline: &Pipeline, graphics: &Graphics, t: &Tessellation, v: Vertices, patches: u32,
    ) -> Option<()> {
        let streams = graphics.streams.as_ref()?;
        let domain = t.domain.as_ref()?;
        let compiled = domain.compiled()?;
        let stride = compiled.stride as usize;
        let state = compiled.pipeline.as_ref()?.0;
        let factor_count = if t.patch.domain == 3 { 6 } else { 4 };
        let (factors, factor_at) = self.handed.places[3].clone()?;
        // The hull shader wrote the factors. They are read on the processor here.
        self.wait_for_indirect();
        let halves = (factors.contents + factor_at) as *const u16;
        // Flush at patch boundaries. One high-detail patch may itself exceed the budget.
        let mut coordinates: Vec<f32> = Vec::new();
        let mut next = 0;
        let total = patches.checked_mul(v.instances)?;
        while next < total {
            let instance = next / patches;
            coordinates.clear();
            let mut triangles = 0u32;
            while next / patches == instance && coordinates.len() < 65536 {
                let patch = next;
                next += 1;
                let mut values = [0.0f32; 6];
                for (i, value) in values.iter_mut().take(factor_count).enumerate() {
                    *value = crate::context::half_to_float(unsafe {
                        halves.add(patch as usize * factor_count + i).read_volatile()
                    });
                }
                let mesh = crate::tessellation::mesh(
                    t.patch.domain, t.patch.partition, t.patch.primitive, &values[..factor_count],
                )?;
                for triangle in mesh.indices.chunks_exact(3) {
                    for &corner in triangle {
                        let point = mesh.points[corner as usize];
                        coordinates.extend_from_slice(&[
                            point[0], point[1], f32::from_bits(patch), f32::from_bits(instance),
                        ]);
                    }
                    triangles = triangles.checked_add(1)?;
                }
            }
            if coordinates.is_empty() {
                continue;
            }
            let vertex_count = u32::try_from(coordinates.len() / 4).ok()?;
            let (coordinates_block, coordinates_at) = self.scratch(coordinates.len() * 4)?;
            unsafe {
                std::slice::from_raw_parts_mut((coordinates_block.contents + coordinates_at) as *mut f32, coordinates.len())
                    .copy_from_slice(&coordinates);
            }
            let size = vertex_count as usize * stride * 4;
            let (vertices, vertices_at) = self.scratch(size)?;
            unsafe { std::ptr::write_bytes((vertices.contents + vertices_at) as *mut u8, 0, size) };
            self.handed.places[0] = Some((vertices.clone(), vertices_at));
            self.handed.coordinates = Some((coordinates_block, coordinates_at));
            self.handed.info[0] = stride as u32;
            self.run_part(pipeline, domain, state, [vertex_count as usize, 1])?;
            let one = Vertices {
                count: vertex_count, instances: 1, first: 0, base: 0, first_instance: 0, is_indexed: false,
            };
            self.write_captured(streams, &one, triangles, 3, false, None)?;
        }
        self.changed = true;
        Some(())
    }
}
