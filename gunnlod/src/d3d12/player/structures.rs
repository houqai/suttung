//! Building acceleration structures, and following rays.
use super::*;
use crate::d3d12::state_object::StateObject;
use crate::d3d12::rays::{descriptor, put_structure, structure, Build, Header, Inputs, RaysDesc, Structure, INSTANCE};

/// `Dispatch` in dxil.rs. The root arguments follow it.
#[repr(C)]
struct Dispatch {
    desc: RaysDesc,
    flags: u32,
    shaders: u64,
    /// The entries of the heap for resources, and the address of its first slot. The same for samplers.
    heaps: [[u64; 2]; 2],
}
/// Where the description of a call is.
pub(super) enum Rays<'a> {
    Here(&'a RaysDesc),
    /// A Metal buffer and the place in it.
    There(Id, usize),
}

impl Player {
    pub(super) fn dispatch_rays(&mut self, object: &StateObject, rays: Rays) -> Option<()> {
        const GROUP: Size = Size { width: 8, height: 4, depth: 1 };
        let pipeline = object.pipeline.as_ref()?;
        if self.order.is_none() {
            self.keep_order()?;
        }
        let mut heaps = [[0; 2]; 2];
        for h in &self.set.heaps {
            if let Some(entries) = h.entries() {
                heaps[h.is_for_samplers() as usize] = [msg!(entries, "gpuAddress"; u64), h.first() as u64];
            }
        }
        let arguments = self.ray_arguments(heaps, &object.local_samplers);
        let (block, at) = self.scratch(size_of::<Dispatch>() + arguments.len() * 4)?;
        let desc = if let Rays::Here(desc) = rays { *desc } else { RaysDesc::default() };
        unsafe {
            let to = (block.contents + at) as *mut Dispatch;
            let shaders = msg!(pipeline.table.0, "gpuResourceID"; u64);
            to.write(Dispatch { desc, flags: pipeline.flags, shaders, heaps });
            std::ptr::copy_nonoverlapping(arguments.as_ptr(), to.add(1) as *mut u32, arguments.len());
        }
        let mut groups = None;
        if let Rays::There(buffer, offset) = rays {
            let counts = self.scratch(12)?;
            self.run_helper("ray_counts", &[(block.buffer.0, at), (counts.0.buffer.0, counts.1), (buffer, offset)], &[], 1);
            groups = Some(counts);
        }
        let e = self.compute();
        msg!(e, "setComputePipelineState:", pipeline.object.0 => Id; ());
        msg!(e, "setBuffer:offset:atIndex:", block.buffer.0 => Id, at => usize, 0 => usize; ());
        match groups {
            Some((counts, at)) => {
                msg!(e, "dispatchThreadgroupsWithIndirectBuffer:indirectBufferOffset:threadsPerThreadgroup:",
                    counts.buffer.0 => Id, at => usize, GROUP => Size; ());
            }
            None => {
                let [width, height, depth] = desc.size.map(|n| n as usize);
                if width * height * depth > 0 {
                    msg!(e, "dispatchThreads:threadsPerThreadgroup:", Size { width, height, depth } => Size, GROUP => Size; ());
                }
            }
        }
        self.told = Told::default();
        self.changed = true;
        Some(())
    }
    /// The root arguments as words, in the order of `Layout::offsets`.
    fn ray_arguments(&self, heaps: [[u64; 2]; 2], locals: &[Ref<RootSignature>]) -> Vec<u32> {
        let root = &self.set.roots[COMPUTE];
        let mut words = Vec::new();
        if let Some(signature) = &root.signature {
            let (offsets, end) = signature.layout.offsets();
            words.resize(end as usize / 4, 0);
            for (offset, argument) in offsets.iter().zip(&root.arguments) {
                let to = &mut words[*offset as usize / 4..];
                let long = match argument {
                    Bound::Numbers(numbers) => {
                        let n = numbers.len().min(to.len());
                        to[..n].copy_from_slice(&numbers[..n]);
                        continue;
                    }
                    Bound::Table(first) => *first as u64,
                    Bound::Address(Some(place)) => place.body.address + place.offset as u64,
                    // Shaders must not read from anywhere.
                    Bound::Address(None) => msg!(self.zeros.buffer.0, "gpuAddress"; u64),
                    Bound::None => heaps[0][1],
                };
                to[..2].copy_from_slice(&[long as u32, (long >> 32) as u32]);
            }
            words.extend(signature.sampler_ids().iter().flat_map(|id| [*id as u32, (id >> 32) as u32]));
        }
        for local in locals {
            words.extend(local.sampler_ids().iter().flat_map(|id| [*id as u32, (id >> 32) as u32]));
        }
        words
    }

    pub(super) fn build(&mut self, build: &Build) {
        if let Err(e) = self.try_build(build) {
            once(format!("something for ray tracing is not built: {e}"));
        }
    }
    fn try_build(&mut self, build: &Build) -> Result<(), String> {
        let device = metal::device().ok_or("no graphics card")?;
        if self.order.is_none() {
            // Metal does not see which structures shaders and other structures use.
            self.keep_order().ok_or("no fence")?;
        }
        let count = match &build.inputs {
            Inputs::Bottom(all) if all.is_empty() => {
                // Instances of this one do not exist.
                return self.write_header(build.to, Header::default());
            }
            Inputs::Bottom(_) => None,
            Inputs::Top { count, .. } => Some(*count),
        };
        // The descriptor only needs some buffer for the sizes, and the right one for building.
        let instances = match count {
            Some(n) => Some(self.scratch(n as usize * INSTANCE).ok_or("no memory")?),
            None => None,
        };
        let d = descriptor(&build.inputs, build.flags, instances.as_ref().map(|(block, at)| (block.buffer.0, *at)))?;
        let sizes = metal::structure_sizes(device, d.0);

        // One that is there already is written over, as in Direct3D. Shared ones are not.
        let old = structure(build.to);
        const OWNERS: usize = 2; // the table and `old`
        let has_room = |s: &&Arc<Structure>| {
            let room = s.contributions.as_ref().map(|c| msg!(c.buffer.0, "length"; usize) / 4);
            s.size >= sizes.structure && Arc::strong_count(s) == OWNERS
                && count.is_none_or(|n| room.is_some_and(|room| room >= n as usize)) && count.is_some() == room.is_some()
        };
        let source = build.from.and_then(structure).filter(|_| count.is_none());
        let new = match old.as_ref().filter(has_room) {
            Some(old) => old.clone(),
            None => Structure::new(sizes.structure, count).ok_or("no memory")?,
        };

        if let (Inputs::Top { address, count, is_indirect }, Some((block, at))) = (&build.inputs, &instances) {
            if *count > 0 {
                let place = find(*address).ok_or("instances are missing")?;
                let (buffer, start) = place.body.buffer().ok_or("instances are missing")?;
                let contributions = new.contributions.as_ref().ok_or("no memory")?.buffer.0;
                let buffers = [(block.buffer.0, *at), (contributions, 0), (buffer, start + place.offset)];
                let name = if *is_indirect { "instances_behind" } else { "instances" };
                self.run_helper(name, &buffers, &[], *count as usize);
            }
        }
        let (scratch, at) = self.scratch(sizes.build.max(sizes.update)).ok_or("no memory")?;
        self.with_structures(|e| {
            if let Some(source) = &source {
                msg!(e, "refitAccelerationStructure:descriptor:destination:scratchBuffer:scratchBufferOffset:",
                    source.object.0 => Id, d.0 => Id, new.object.0 => Id, scratch.buffer.0 => Id, at => usize; ());
            } else {
                msg!(e, "buildAccelerationStructure:descriptor:scratchBuffer:scratchBufferOffset:",
                    new.object.0 => Id, d.0 => Id, scratch.buffer.0 => Id, at => usize; ());
            }
        });
        self.put(build.to, new)
    }
    /// Makes an encoder for commands with structures.
    fn with_structures(&mut self, how: impl FnOnce(Id)) {
        self.end_encoder();
        self.finish_clears();
        let commands = self.commands();
        let e = msg!(commands, "accelerationStructureCommandEncoder"; Id);
        self.started(e, false);
        how(e);
        self.end(e, false);
    }
    fn put(&mut self, address: u64, new: Arc<Structure>) -> Result<(), String> {
        let header = new.header();
        let old = put_structure(address, new.clone()).filter(|old| !Arc::ptr_eq(old, &new));
        if let Some(old) = old {
            // Earlier commands may still need it. These ones keep it until they are done.
            const READ: usize = 1;
            self.with_structures(|e| {
                msg!(e, "useResource:usage:", old.object.0 => Id, READ => usize; ());
                if let Some(c) = &old.contributions {
                    msg!(e, "useResource:usage:", c.buffer.0 => Id, READ => usize; ());
                }
            });
        }
        self.write_header(address, header)
    }
    fn write_header(&mut self, address: u64, header: Header) -> Result<(), String> {
        let to = find(address).ok_or("the memory for a structure does not exist")?;
        let (block, at) = self.scratch(size_of::<Header>()).ok_or("no memory")?;
        unsafe { ((block.contents + at) as *mut Header).write(header) };
        let (buffer, start) = to.body.buffer().ok_or("a structure in a texture")?;
        let blit = self.blit();
        copy_buffer(blit, (block.buffer.0, at), (buffer, start + to.offset), size_of::<Header>());
        Ok(())
    }
    pub(super) fn copy_structure(&mut self, to: u64, from: u64, is_compact: bool) -> Option<()> {
        let source = structure(from)?;
        // Programs copy to save memory, and leave the source alone. The size is the real one, so
        // both can share it.
        let new = if is_compact {
            source
        } else {
            let instances = source.contributions.as_ref().map(|c| msg!(c.buffer.0, "length"; usize) as u32 / 4);
            let new = Structure::new(source.size, instances)?;
            self.with_structures(|e| {
                msg!(e, "copyAccelerationStructure:toAccelerationStructure:", source.object.0 => Id, new.object.0 => Id; ());
            });
            if let (Some(a), Some(b)) = (&new.contributions, &source.contributions) {
                let blit = self.blit();
                copy_buffer(blit, (b.buffer.0, 0), (a.buffer.0, 0), msg!(b.buffer.0, "length"; usize));
            }
            new
        };
        self.put(to, new).map_err(once).ok()
    }
}
