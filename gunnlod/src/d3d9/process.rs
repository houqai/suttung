//! `ProcessVertices`: moves and lights vertices like for drawing, but writes them to memory.
//!
//! The same vertex shader as for drawing runs, and its outputs go to a buffer with stream output. Then the processor
//! turns them into what the program has described.
use super::device::Device;
use super::draw::{dirty, Inner};
use super::objects::{elements_of, Declaration, VertexElement};
use super::resource::{new_buffer, Buffer, INVALID_CALL};
use super::settings::{rs, tss, Viewport};
use super::shader::{usage, usage_name, Usage, VertexKey};
use crate::com::*;
use crate::context::{Mapped, StreamTarget, GEOMETRY, VERTEX};
use crate::dxbc::Stage;
use crate::metal::Pool;
use crate::state::{Code, Shader, StreamEntry, StreamOutput};
use std::sync::Arc;

/// What a shader gives for each vertex, next to the position: two colours, the fog, and all coordinates.
const OUTPUTS: [Usage; 11] = [
    (usage::COLOR, 0), (usage::COLOR, 1), (usage::FOG, 0), (usage::TEXCOORD, 0), (usage::TEXCOORD, 1), (usage::TEXCOORD, 2),
    (usage::TEXCOORD, 3), (usage::TEXCOORD, 4), (usage::TEXCOORD, 5), (usage::TEXCOORD, 6), (usage::TEXCOORD, 7),
];
const VECTORS: usize = OUTPUTS.len() + 1;
const SIZE: usize = VECTORS * 16;
type Output = [[f32; 4]; VECTORS];

/// Where vertices come from that are not in the buffers of the device.
pub struct Source<'a> {
    pub bytes: &'a [u8],
    pub stride: u32,
}
/// Where they go: the address, the parts of a vertex, and its size.
pub struct Place<'a> {
    pub at: usize,
    pub elements: &'a [VertexElement],
    pub stride: u32,
}
/// A geometry shader that writes all outputs of the vertex shader to one buffer.
fn writer(device: &Device) -> Ref<Shader> {
    let entry = |name: &str, index: u32| StreamEntry { name: name.into(), index, stream: 0, start: 0, count: 4, buffer: 0 };
    let mut entries = vec![entry("SV_POSITION", 0)];
    entries.extend(OUTPUTS.iter().map(|(usage, index)| entry(usage_name(*usage), *index)));
    let streams = StreamOutput { entries, strides: [SIZE as u32, 0, 0, 0], draws: false };
    Shader::with_streams(&device.eleven, Arc::new(Code::new(Stage::Geometry, None)), streams)
}

impl Inner {
    /// Runs the vertex shader, or the fixed pipeline, for some vertices. Returns what it gives.
    fn run_vertices(&mut self, device: &Ref<Device>, start: u32, count: u32, given: Option<Source>) -> Option<Vec<Output>> {
        let _pool = Pool::new();
        let given = match given {
            Some(source) => {
                let (buffer, at) = self.put_vertices(device, source.bytes)?;
                Some((buffer, at as u32, source.stride))
            }
            None => None,
        };
        let key = VertexKey { needed: OUTPUTS.to_vec(), ..VertexKey::default() };
        let shader = self.choose_vertex_shader(device, key)?;
        let buffer = new_buffer(&device.eleven, count * SIZE as u32).ok()?;
        let writer = self.writer.get_or_insert_with(|| writer(device)).clone();
        self.set_vertices(device, given.as_ref(), false);
        self.set_vertex_constants(device);
        self.set_state_constants(device);
        let context = device.eleven.context();
        {
            const POINTS: u32 = 1;
            let mut state = context.change();
            state.bound.stages[VERTEX].shader = Some(shader);
            state.bound.stages[GEOMETRY].shader = Some(writer);
            state.bound.stream_targets[0] = Some(StreamTarget { buffer: buffer.clone(), offset: 0, vertices: 0 });
            state.bound.topology = POINTS;
            state.draw(count, start, 1, 0);
            state.bound.stages[GEOMETRY].shader = None;
            state.bound.stream_targets[0] = None;
        }
        self.dirty = dirty::ALL;
        const READ: u32 = 1;
        let mut mapped = Mapped::default();
        if context.map(&buffer, 0, READ, 0, &mut mapped) != S_OK {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(mapped.memory as *const Output, count as usize) }.to_vec())
    }
    /// The same, and writes the vertices. `copies` is off if the program wants only what has been calculated.
    pub unsafe fn process(
        &mut self, device: &Ref<Device>, start: u32, count: u32, given: Option<Source>, to: Place, copies: bool,
    ) -> Option<()> {
        let from = self.current_declaration(device);
        let has_shader = self.now.vertex.is_some();
        // The fixed pipeline leaves most parts as they are, and those are better copied without a detour.
        let originals: Option<(Vec<u8>, u32)> = match &given {
            Some(source) => Some((source.bytes.to_vec(), source.stride)),
            None => {
                let stream = &self.now.streams[0];
                let first = (stream.offset + start * stream.stride) as usize;
                let len = count as usize * stream.stride as usize;
                let part = |bytes: &[u8]| bytes.get(first..first + len).map(<[u8]>::to_vec);
                stream.buffer.as_ref().and_then(|b| b.bytes(part).flatten()).map(|bytes| (bytes, stream.stride))
            }
        };
        let all = self.run_vertices(device, start, count, given)?;
        let (r, view) = (self.now.render, self.now.viewport);
        let changes_coordinates = |i: usize| has_shader || self.now.stages[i][tss::TRANSFORM] & 7 != 0
            || self.now.stages[i][tss::COORDINATES] != i as u32;
        for (n, output) in all.iter().enumerate() {
            let vertex = to.at + n * to.stride as usize;
            for e in to.elements.iter().filter(|e| e.stream == 0) {
                let at = vertex + usize::from(e.offset);
                let index = usize::from(e.index);
                let values = match u32::from(e.usage) {
                    usage::POSITION | usage::POSITION_T if index == 0 => Some(on_screen(output[0], &view)),
                    usage::COLOR if index == 0 => Some(output[1]),
                    usage::COLOR if index == 1 => {
                        let [r_, g, b, a] = output[2];
                        // The fog of a vertex lies in the alpha of the second colour.
                        Some([r_, g, b, if r[rs::FOG] != 0 { output[3][0] } else { a }])
                    }
                    usage::TEXCOORD if index < 8 && changes_coordinates(index) => Some(output[4 + index]),
                    _ => None,
                };
                if let Some(values) = values {
                    write(at, e, values);
                    continue;
                }
                let Some((bytes, stride)) = originals.as_ref().filter(|_| copies) else { continue };
                let Some(source) = from.find(e.usage.into(), e.index.into()).filter(|s| s.stream == 0) else { continue };
                let size = |e: &VertexElement| e.format().map_or(0, |f| f.1) as usize;
                let first = n * *stride as usize + usize::from(source.offset);
                if let Some(part) = bytes.get(first..first + size(e).min(size(source))) {
                    std::ptr::copy_nonoverlapping(part.as_ptr(), at as *mut u8, part.len());
                }
            }
        }
        Some(())
    }
}
/// Pixels, the depth, and 1 / w.
fn on_screen([x, y, z, w]: [f32; 4], v: &Viewport) -> [f32; 4] {
    let over = if w == 0.0 { 1.0 } else { 1.0 / w };
    let (width, height) = (v.width.max(1) as f32, v.height.max(1) as f32);
    // The shader has moved everything by almost half a pixel, for the centres of Direct3D 11.
    let (x, y) = (x * over - super::draw::HALF / width, y * over + super::draw::HALF / height);
    [
        v.x as f32 + (x + 1.0) * width / 2.0, v.y as f32 + (1.0 - y) * height / 2.0, v.least + z * over * (v.most - v.least), over,
    ]
}
unsafe fn write(at: usize, e: &VertexElement, values: [f32; 4]) {
    const COLOR: u8 = 4;
    match e.kind {
        // So many numbers.
        0..=3 => values.iter().take(usize::from(e.kind) + 1).enumerate().for_each(|(i, f)| {
            ((at + i * 4) as *mut f32).write_unaligned(*f);
        }),
        COLOR => {
            let [r, g, b, a] = values.map(|f| (f.clamp(0.0, 1.0) * 255.0).round() as u8);
            (at as *mut u32).write_unaligned(u32::from_be_bytes([a, r, g, b]));
        }
        other => crate::once(format!("ProcessVertices does not write elements of the kind {other}")),
    }
}
/// For the methods of Direct3D 8 and 9. Without a declaration the contents of the buffer count.
pub unsafe fn process_to_buffer(
    device: &Ref<Device>, start: u32, to: u32, count: u32, buffer: &Buffer, declaration: Option<Ref<Declaration>>, flags: u32,
) -> Hresult {
    const NO_COPIES: u32 = 1;
    let (known, mut stride) = elements_of(buffer.format);
    let elements = match &declaration {
        Some(d) => {
            let end = |e: &VertexElement| u32::from(e.offset) + e.format().map_or(0, |f| f.1);
            stride = d.elements.iter().filter(|e| e.stream == 0).map(end).max().unwrap_or(0);
            &d.elements
        }
        None => &known,
    };
    let fits = (u64::from(to) + u64::from(count)) * u64::from(stride) <= u64::from(buffer.size);
    if stride == 0 || !fits {
        return INVALID_CALL;
    }
    if count == 0 {
        return S_OK;
    }
    let mut inner = device.lock();
    if inner.current_declaration(device).find(usage::POSITION_T, 0).is_some() {
        return INVALID_CALL;
    }
    let Ok(at) = buffer.lock(to * stride, count * stride, 0) else { return INVALID_CALL };
    let done = inner.process(device, start, count, None, Place { at, elements, stride }, flags & NO_COPIES == 0);
    buffer.unlock();
    if done.is_some() { S_OK } else { INVALID_CALL }
}
