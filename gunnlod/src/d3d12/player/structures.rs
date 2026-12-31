//! Building acceleration structures, and following rays.
use super::*;
use crate::d3d12::state_object::StateObject;
use crate::d3d12::rays::{
    children, descriptor, deserialize, keeps_inputs, pending_structures, put_structure, serialization_info, serialize, structure,
    Build, Header, Inputs, RaysDesc, Structure, INSTANCE, SIZE,
};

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
        self.split();
        crate::watch::note(|| "rays".into());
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
        if let Err(e) = self.try_build(build, None) {
            once(format!("something for ray tracing is not built: {e}"));
        }
        self.materialize_pending();
    }
    fn try_build(&mut self, build: &Build, saved: Option<Vec<Arc<Body>>>) -> Result<(), String> {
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
        new.set_pending(false);
        new.forget_inputs();
        // Loaded structures own their inputs already. The program may change or release those of others.
        let kept = match saved {
            Some(owned) => Some((build.inputs.clone(), owned)),
            None if keeps_inputs() => self.keep_inputs(&build.inputs)
                .map_err(|e| once(format!("a structure for ray tracing cannot be stored: {e}"))).ok(),
            None => None,
        };
        if let Some((inputs, owned)) = kept {
            new.remember(inputs, build.flags);
            new.set_owned(owned);
        }
        self.put(build.to, new)
    }
    /// Copies what a structure is built from, so that it can be stored later.
    fn keep_inputs(&mut self, inputs: &Inputs) -> Result<(Inputs, Vec<Arc<Body>>), String> {
        let mut inputs = inputs.clone();
        let mut owned = Vec::new();
        inputs.snapshot(|address, len, indirect| {
            if len == 0 {
                return Ok(0);
            }
            let source = find(address).ok_or("missing build input")?;
            let bytes = if indirect { len / 64 * 8 } else { len };
            if bytes > source.body.size() - source.offset {
                return Err("short build input".into());
            }
            let block = Block::new(len).ok_or("no memory for build inputs")?;
            let body = Body::listed(block.clone(), len);
            if indirect {
                let (buffer, at) = source.body.buffer().ok_or("missing instances")?;
                self.helper("gather_instances").ok_or("cannot gather instance descriptors")?;
                self.run_helper("gather_instances", &[(block.buffer.0, 0), (buffer, at + source.offset)], &[], len / 64);
            } else {
                self.copy_bytes(&(body.clone(), 0), &(source.body, source.offset as u64), len);
            }
            let address = body.address;
            owned.push(body);
            Ok(address)
        })?;
        Ok((inputs, owned))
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
    /// Copies a structure, compacts it, or stores and loads it.
    pub(super) fn copy_structure(&mut self, to: u64, from: u64, mode: u32) -> Option<()> {
        const CLONE: u32 = 0;
        const COMPACT: u32 = 1;
        const SERIALIZE: u32 = 3;
        const DESERIALIZE: u32 = 4;
        let result = match mode {
            CLONE | COMPACT => {
                let source = structure(from)?;
                // Programs copy to save memory, and leave the source alone. The size is the real one,
                // so both can share it.
                let new = if mode == COMPACT {
                    source
                } else {
                    let instances = source.contributions.as_ref().map(|c| msg!(c.buffer.0, "length"; usize) as u32 / 4);
                    let new = Structure::new(source.size, instances)?;
                    if let Some(definition) = source.definition() {
                        new.remember(definition.inputs, definition.flags);
                    }
                    new.set_owned(source.owned());
                    new.set_pending(source.is_pending());
                    self.with_structures(|e| {
                        msg!(e, "copyAccelerationStructure:toAccelerationStructure:", source.object.0 => Id,
                            new.object.0 => Id; ());
                    });
                    if let (Some(a), Some(b)) = (&new.contributions, &source.contributions) {
                        let blit = self.blit();
                        copy_buffer(blit, (b.buffer.0, 0), (a.buffer.0, 0), msg!(b.buffer.0, "length"; usize));
                    }
                    new
                };
                self.put(to, new).map_err(once).ok()
            }
            SERIALIZE => {
                let source = structure(from)?;
                self.wait_for_indirect();
                let bytes = serialize(&source).map_err(once).ok()?;
                self.write_stored(to, &bytes).map_err(once).ok()?;
                Some(())
            }
            DESERIALIZE => {
                self.wait_for_indirect();
                let loaded = deserialize(from).map_err(once).ok()?;
                self.load_stored(to, loaded)
            }
            _ => {
                once("storing structures for ray tracing is not supported".into());
                None
            }
        };
        self.materialize_pending();
        result
    }
    /// Writes bytes that hold a structure into a buffer.
    fn write_stored(&mut self, to: u64, bytes: &[u8]) -> Result<(), String> {
        let place = find(to).ok_or("the memory for a stored structure is missing")?;
        if place.offset.checked_add(bytes.len()).is_none_or(|end| end > place.body.size()) {
            return Err("the memory for a stored structure is too short".into());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let block = Block::new(bytes.len()).ok_or("no memory for a stored structure")?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), block.contents as *mut u8, bytes.len()) };
        let from = Body::hidden(block, bytes.len());
        self.copy_bytes(&(place.body, place.offset as u64), &(from, 0), bytes.len());
        Ok(())
    }
    /// Builds a structure that was read from a buffer.
    fn load_stored(&mut self, to: u64, loaded: crate::d3d12::rays::Loaded) -> Option<()> {
        let ready = loaded.children.iter().all(|address| {
            *address == 0 || structure(*address).is_some_and(|s| !s.is_pending())
        });
        if !ready {
            // A top-level structure may be read before the bottom-level ones that it names. It is
            // built when they are there.
            let count = match &loaded.inputs {
                Inputs::Top { count, .. } => Some(*count),
                Inputs::Bottom(_) => None,
            };
            let placeholder = Structure::new(SIZE as usize, count)?;
            placeholder.remember(loaded.inputs, loaded.flags);
            placeholder.set_owned(loaded.owned);
            placeholder.set_pending(true);
            self.put(to, placeholder).map_err(once).ok()?;
            return Some(());
        }
        let build = Build { to, from: None, inputs: loaded.inputs, flags: loaded.flags };
        if let Err(e) = self.try_build(&build, Some(loaded.owned)) {
            once(format!("something for ray tracing is not built: {e}"));
            return None;
        }
        Some(())
    }
    /// Builds top-level structures that waited for their bottom-level structures.
    pub(super) fn materialize_pending(&mut self) {
        loop {
            let pending = pending_structures();
            if pending.is_empty() {
                break;
            }
            let mut progress = false;
            for (address, old) in pending {
                let Some(definition) = old.definition() else { continue };
                if !matches!(definition.inputs, Inputs::Top { .. }) {
                    continue;
                }
                let children = children(&definition.inputs).unwrap_or_default();
                let ready = children.iter().all(|address| {
                    *address == 0 || structure(*address).is_some_and(|s| !s.is_pending())
                });
                if !ready {
                    continue;
                }
                let owned = old.owned();
                let build = Build { to: address, from: None, inputs: definition.inputs, flags: definition.flags };
                match self.try_build(&build, Some(owned)) {
                    Ok(()) => progress = true,
                    Err(e) => once(format!("something for ray tracing is not built: {e}")),
                }
            }
            if !progress {
                break;
            }
        }
    }
    /// Writes what programs ask about finished structures.
    pub(super) fn structure_info(&mut self, to: u64, kind: u32, structures: &[u64]) {
        const COMPACTED_SIZE: u32 = 0;
        const SERIALIZATION: u32 = 2;
        const CURRENT_SIZE: u32 = 3;
        let bytes_per = match kind {
            COMPACTED_SIZE | CURRENT_SIZE => 8,
            SERIALIZATION => 16,
            _ => {
                once("this information about structures for ray tracing is not supported".into());
                return;
            }
        };
        if structures.is_empty() {
            return;
        }
        if kind == SERIALIZATION {
            // The current instance data of a structure may have been written by the card.
            self.wait_for_indirect();
        }
        let mut bytes = Vec::with_capacity(structures.len() * bytes_per);
        for address in structures {
            if kind == SERIALIZATION {
                let (size, bottom) = match structure(*address) {
                    Some(structure) => serialization_info(&structure).map_err(once).unwrap_or_default(),
                    None => (0, 0),
                };
                bytes.extend(size.to_le_bytes());
                bytes.extend(bottom.to_le_bytes());
            } else {
                bytes.extend((SIZE as u64).to_le_bytes());
            }
        }
        if let Err(e) = self.write_stored(to, &bytes) {
            once(format!("something for ray tracing is not written: {e}"));
        }
    }
}
