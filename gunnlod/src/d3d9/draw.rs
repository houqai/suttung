//! Turns what a program has set into the state of Direct3D 11, and draws.
//!
//! Settings are only translated when something is drawn. `dirty` says which parts have changed since the last time.
use super::asm;
use super::device::Device;
use super::fixed::{self, at, ColorKey, Combine, Coordinates, FixedPixel, FixedVertex};
use super::formats::{self, color};
use super::objects::{Declaration, Program, VertexElement};
use super::resource::{kind, new_buffer, Texture};
use super::settings::*;
use super::shader::{self, usage, Fog, PixelKey, Usage, VertexKey, BOOLS, FLOATS, INTEGERS, STATE};
use super::swap::SwapChain;
use crate::com::*;
use crate::context::{changed, Constants as BoundConstants, Mapped, VertexBuffer, PIXEL, VERTEX};
use crate::dxbc::Component;
use crate::metal::Pool;
use crate::once;
use crate::resource::Resource;
use crate::state::*;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::Ordering::SeqCst;

/// Parts of the state, as bits.
pub mod dirty {
    pub const TARGETS: u32 = 1;
    /// Which shaders are used, and what vertices look like.
    pub const SHADERS: u32 = 2;
    pub const VERTICES: u32 = 4;
    pub const INDICES: u32 = 8;
    pub const VERTEX_CONSTANTS: u32 = 0x10;
    pub const PIXEL_CONSTANTS: u32 = 0x20;
    /// What shaders get from the device: fog, planes, and the size of the picture.
    pub const STATE: u32 = 0x40;
    /// Blending, depth, and how triangles are filled.
    pub const FIXED: u32 = 0x80;
    pub const TEXTURES: u32 = 0x100;
    pub const VIEWPORT: u32 = 0x200;
    pub const ALL: u32 = !0;
}
/// What depends on a render state.
pub fn dirty_by(state: usize) -> u32 {
    match state {
        rs::ALPHA_REFERENCE | rs::FOG_COLOR | rs::FOG_START | rs::FOG_END | rs::FOG_DENSITY | rs::POINT_SIZE
        | rs::POINT_SIZE_MIN | rs::POINT_SIZE_MAX | rs::POINT_SCALE_A | rs::POINT_SCALE_B | rs::POINT_SCALE_C
            => dirty::STATE | dirty::VERTEX_CONSTANTS,
        rs::TEXTURE_FACTOR => dirty::PIXEL_CONSTANTS,
        rs::AMBIENT => dirty::VERTEX_CONSTANTS,
        rs::SRGB_WRITE => dirty::TARGETS,
        rs::FILL_MODE | rs::Z_WRITE | rs::SOURCE_BLEND | rs::TARGET_BLEND | rs::CULL_MODE | rs::Z_FUNCTION | rs::BLENDS
        | rs::STENCIL..=rs::STENCIL_WRITE_MASK | rs::MULTI_SAMPLE | rs::SAMPLE_MASK | rs::COLOR_WRITE | rs::BLEND_OPERATION
        | rs::SCISSOR | rs::SLOPE_BIAS | rs::TWO_SIDED_STENCIL..=rs::BLEND_FACTOR | rs::DEPTH_BIAS | rs::Z_BIAS
        | rs::SEPARATE_ALPHA..=rs::BLEND_OPERATION_ALPHA => dirty::FIXED,
        rs::Z_ENABLE => dirty::FIXED | dirty::VIEWPORT,
        _ => dirty::SHADERS | dirty::VERTEX_CONSTANTS | dirty::STATE,
    }
}

/// A level that is drawn to.
#[derive(Clone)]
pub struct Target {
    pub texture: Ref<Texture>,
    pub sub: u32,
}
/// What `DrawPrimitiveUP` takes from the memory of the program.
struct Given {
    vertices: Option<(Ref<Resource>, u32, u32)>,
    indices: Option<(Ref<Resource>, u32, bool)>,
}
/// A buffer whose parts are written one after another.
struct Ring {
    buffer: Option<Ref<Resource>>,
    used: usize,
}
pub struct Inner {
    pub now: Settings,
    pub dirty: u32,
    /// Between `BeginStateBlock` and `EndStateBlock`, everything goes here.
    pub recording: Option<(Settings, Vec<Key>)>,
    pub targets: [Option<Target>; 4],
    pub depth: Option<Target>,
    pub chains: Vec<Ref<SwapChain>>,
    pub palettes: HashMap<u32, Box<[[u8; 4]; 256]>>,
    pub palette: u32,
    /// For Direct3D up to version 7: whether a stage leaves out texels without alpha, which have the colour of a key.
    pub keys: [ColorKey; 8],
    /// Of Direct3D 8, which has numbers for shaders and state blocks.
    pub handles: Vec<Option<super::eight::Handle>>,

    vertex: Option<Ref<Shader>>,
    pixel: Option<Ref<Shader>>,
    /// What was drawn last were points.
    drew_points: bool,
    /// The vertices are already in pixels.
    is_on_screen: bool,
    vertices: Ring,
    constants: Ring,
    vertex_shaders: HashMap<(u64, VertexKey), Option<Ref<Shader>>>,
    pixel_shaders: HashMap<(u64, PixelKey), Option<Ref<Shader>>>,
    fixed_vertex: HashMap<FixedVertex, Option<Ref<Shader>>>,
    fixed_pixel: HashMap<FixedPixel, Option<Ref<Shader>>>,
    layouts: HashMap<(u64, u64, [u32; STREAMS], bool), Option<Ref<InputLayout>>>,
    fvfs: HashMap<u32, Ref<Declaration>>,
    blends: HashMap<BlendDesc<TargetBlend>, Option<Ref<Blend>>>,
    depths: HashMap<DepthDesc, Option<Ref<Depth>>>,
    rasters: Vec<(RasterDesc, Option<Ref<Raster>>)>,
    samplers: HashMap<[u32; 10], Option<Ref<Sampler>>>,
    /// Black textures for samplers without one, by shape.
    black: [Option<Ref<Texture>>; 3],
    /// For `ProcessVertices`.
    pub(super) writer: Option<Ref<Shader>>,
    /// Curved surfaces that the program has given a number, and what their vertices contain.
    pub(super) patches: HashMap<u32, super::patches::Patch>,
    pub(super) patch_declarations: Vec<Ref<Declaration>>,
    /// Of `SetNPatchMode`, and whether the triangles that are drawn at the moment come from a curved surface.
    pub(super) round_segments: f32,
    pub(super) is_finished: bool,
}

/// Almost half a pixel. With all of it, edges would go right through the centres, and rounding would decide.
pub(super) const HALF: f32 = 1.0 - 1.0 / 64.0;
/// For vertices that a shader wants and the program does not have. Nothing is ever bound here.
const NOTHING: u32 = 31;
const INSTANCES: u32 = 0x4000_0000;
const PER_INSTANCE: u32 = 0x8000_0000;

fn cached<K: Eq + Hash + Clone, V: Clone>(cache: &mut HashMap<K, V>, key: &K, make: impl FnOnce() -> V) -> V {
    if let Some(value) = cache.get(key) {
        return value.clone();
    }
    let value = make();
    cache.insert(key.clone(), value.clone());
    value
}
fn finished(device: &Device, made: asm::Result<crate::dxbc::Shader>) -> Option<Ref<Shader>> {
    made.map(|s| Shader::from_tokens(&device.eleven, s)).map_err(|e| once(format!("something is not drawn: {e}"))).ok()
}
impl Ring {
    /// Copies something to a new place at a multiple of 256 bytes. Returns the place.
    fn put(&mut self, device: &Device, bytes: &[u8]) -> Option<(Ref<Resource>, usize)> {
        const SIZE: usize = 1 << 20;
        const NO_OVERWRITE: u32 = 5;
        const DISCARD: u32 = 4;
        let room = self.buffer.as_ref().map_or(0, |b| b.desc.width as usize);
        let fits = self.used + bytes.len() <= room;
        if bytes.len() > room {
            self.buffer = Some(new_buffer(&device.eleven, bytes.len().next_multiple_of(SIZE) as u32).ok()?);
        }
        if !fits {
            self.used = 0;
        }
        let buffer = self.buffer.clone()?;
        let mut mapped = Mapped::default();
        let how = if fits { NO_OVERWRITE } else { DISCARD };
        if device.eleven.context().map(&buffer, 0, how, 0, &mut mapped) != S_OK {
            return None;
        }
        let at = self.used;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.memory.add(at), bytes.len()) };
        self.used = (at + bytes.len()).next_multiple_of(256);
        Some((buffer, at))
    }
}
fn bytes_of<T: Copy>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, size_of_val(values)) }
}

// --- Matrices, whose vectors are rows ---

pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|i| a[r][i] * b[i][c]).sum()))
}
fn transposed(m: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c][r]))
}
/// A matrix without an inverse gives one of zeros.
fn inverse(m: &Matrix) -> Matrix {
    let mut a: [[f64; 8]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| {
        if c < 4 { m[r][c] as f64 } else { (c - 4 == r) as u8 as f64 }
    }));
    for i in 0..4 {
        let best = (i..4).max_by(|x, y| a[*x][i].abs().total_cmp(&a[*y][i].abs())).unwrap();
        if a[best][i].abs() < 1e-30 {
            return [[0.0; 4]; 4];
        }
        a.swap(i, best);
        let by = a[i][i];
        a[i].iter_mut().for_each(|n| *n /= by);
        for r in (0..4).filter(|r| *r != i) {
            let (by, row) = (a[r][i], a[i]);
            a[r].iter_mut().zip(row).for_each(|(n, other)| *n -= by * other);
        }
    }
    std::array::from_fn(|r| std::array::from_fn(|c| a[r][c + 4] as f32))
}
fn transform(v: [f32; 4], m: &Matrix) -> [f32; 4] {
    std::array::from_fn(|c| (0..4).map(|i| v[i] * m[i][c]).sum())
}

/// How many vertices primitives have, by D3DPRIMITIVETYPE.
pub fn vertex_count(primitive: u32, count: u32) -> Option<u32> {
    Some(match primitive {
        1 => count,
        2 => count.checked_mul(2)?,
        3 => count.checked_add(1)?,
        4 => count.checked_mul(3)?,
        5 | 6 => count.checked_add(2)?,
        _ => return None,
    })
}
const POINTS: u32 = 1;
const TRIANGLES: u32 = 4;
const STRIP: u32 = 5;
const FAN: u32 = 6;

impl Inner {
    pub fn new(now: Settings) -> Inner {
        let ring = || Ring { buffer: None, used: 0 };
        Inner {
            now, dirty: dirty::ALL, recording: None, targets: Default::default(), depth: None, chains: Vec::new(),
            palettes: HashMap::new(), palette: 0, keys: Default::default(), handles: Vec::new(), vertex: None, pixel: None, drew_points: false, is_on_screen: false,
            vertices: ring(), constants: ring(), vertex_shaders: HashMap::new(), pixel_shaders: HashMap::new(),
            fixed_vertex: HashMap::new(), fixed_pixel: HashMap::new(), layouts: HashMap::new(), fvfs: HashMap::new(),
            blends: HashMap::new(), depths: HashMap::new(), rasters: Vec::new(), samplers: HashMap::new(),
            black: Default::default(), writer: None, patches: HashMap::new(), patch_declarations: Vec::new(),
            round_segments: 0.0, is_finished: false,
        }
    }
    /// The declaration for a code of vertex contents.
    pub fn declaration_of(&mut self, device: &Ref<Device>, fvf: u32) -> Ref<Declaration> {
        cached(&mut self.fvfs, &fvf, || Declaration::new(device, super::objects::elements_of(fvf).0))
    }

    // --- Drawing ---

    pub fn draw(&mut self, device: &Ref<Device>, primitive: u32, start: u32, count: u32) {
        let Some(vertices) = vertex_count(primitive, count).filter(|_| count > 0) else { return };
        if self.is_round(device, primitive) {
            let numbers: Vec<usize> = (start as usize..).take(vertices as usize).collect();
            if self.draw_round(device, primitive, &numbers, None) {
                return;
            }
        }
        match primitive {
            FAN => {
                let corners = (0..count).flat_map(|i| [start + i + 1, start + i + 2, start]);
                self.draw_generated(device, corners.collect(), 0, None);
            }
            _ => self.draw_plain(device, primitive, start, vertices, None),
        }
    }
    fn draw_plain(&mut self, device: &Ref<Device>, primitive: u32, start: u32, vertices: u32, given: Option<Given>) {
        let _pool = Pool::new();
        if self.prepare(device, primitive, given, false).is_none() {
            return;
        }
        let mut state = device.eleven.context().lock();
        if primitive == POINTS {
            state.draw(4, 0, vertices, start);
        } else {
            state.draw(vertices, start, 1, 0);
        }
    }
    /// Draws triangles whose corners are in a list.
    fn draw_generated(&mut self, device: &Ref<Device>, corners: Vec<u32>, base: i32, vertices: Option<(Ref<Resource>, u32, u32)>) {
        let _pool = Pool::new();
        let Some((buffer, at)) = self.vertices.put(device, bytes_of(&corners)) else { return };
        let given = Given { vertices, indices: Some((buffer, at as u32, true)) };
        if self.prepare(device, TRIANGLES, Some(given), true).is_some() {
            let instances = self.instances();
            device.eleven.context().lock().draw_indexed(corners.len() as u32, 0, base, instances, 0);
        }
    }
    pub(super) fn instances(&self) -> u32 {
        match self.now.frequencies[0] {
            f if f & INSTANCES != 0 => f & 0x3fff_ffff,
            _ => 1,
        }
    }
    pub fn draw_indexed(&mut self, device: &Ref<Device>, primitive: u32, base: i32, start: u32, count: u32) {
        let Some(vertices) = vertex_count(primitive, count).filter(|_| count > 0) else { return };
        let is_round = self.is_round(device, primitive);
        if matches!(primitive, FAN | POINTS) || is_round {
            let Some(indices) = self.now.indices.clone() else { return };
            let is_wide = indices.format == formats::INDEX32;
            let list = indices.bytes(|bytes| read_indices(bytes, is_wide, start as usize, vertices as usize)).flatten();
            let Some(list) = list else { return };
            if is_round {
                let numbers: Vec<usize> = list.iter().map(|i| i.wrapping_add_signed(base) as usize).collect();
                if self.draw_round(device, primitive, &numbers, None) {
                    return;
                }
            }
            if matches!(primitive, FAN | POINTS) {
                return self.draw_list(device, primitive, &list, base, None);
            }
        }
        let _pool = Pool::new();
        if self.prepare(device, primitive, None, true).is_some() {
            let instances = self.instances();
            device.eleven.context().lock().draw_indexed(vertices, start, base, instances, 0);
        }
    }
    /// For those that Metal cannot draw with indices, or not at all.
    fn draw_list(
        &mut self, device: &Ref<Device>, primitive: u32, list: &[u32], base: i32, vertices: Option<(Ref<Resource>, u32, u32)>,
    ) {
        if primitive == FAN {
            let corners = (1..list.len().saturating_sub(1)).flat_map(|i| [list[i], list[i + 1], list[0]]);
            return self.draw_generated(device, corners.collect(), base, vertices);
        }
        for index in list {
            let given = vertices.clone().map(|v| Given { vertices: Some(v), indices: None });
            self.draw_plain(device, POINTS, index.wrapping_add_signed(base), 1, given);
        }
    }
    /// Draws vertices, and maybe indices, from the memory of the program.
    pub fn draw_given(
        &mut self, device: &Ref<Device>, primitive: u32, vertices: &[u8], stride: u32, indices: Option<(&[u8], bool)>, count: u32,
    ) {
        let Some(number) = vertex_count(primitive, count).filter(|_| count > 0) else { return };
        if self.is_round(device, primitive) {
            let numbers: Option<Vec<usize>> = match indices {
                Some((bytes, is_wide)) => read_indices(bytes, is_wide, 0, number as usize)
                    .map(|list| list.into_iter().map(|i| i as usize).collect()),
                None => Some((0..number as usize).collect()),
            };
            if numbers.is_some_and(|numbers| self.draw_round(device, primitive, &numbers, Some((vertices, stride)))) {
                return;
            }
        }
        let Some((buffer, at)) = self.vertices.put(device, vertices) else { return };
        let vertices = Some((buffer, at as u32, stride));
        // The data must be the first stream, whatever the program has set there.
        self.dirty |= dirty::VERTICES | dirty::INDICES;
        match (indices, primitive) {
            (None, FAN) => {
                let corners = (0..count).flat_map(|i| [i + 1, i + 2, 0]);
                self.draw_generated(device, corners.collect(), 0, vertices);
            }
            (None, _) => self.draw_plain(device, primitive, 0, number, Some(Given { vertices, indices: None })),
            (Some((bytes, is_wide)), FAN | POINTS) => {
                if let Some(list) = read_indices(bytes, is_wide, 0, number as usize) {
                    self.draw_list(device, primitive, &list, 0, vertices);
                }
            }
            (Some((bytes, is_wide)), _) => {
                let Some((buffer, at)) = self.vertices.put(device, bytes) else { return };
                let given = Given { vertices, indices: Some((buffer, at as u32, is_wide)) };
                let _pool = Pool::new();
                if self.prepare(device, primitive, Some(given), true).is_some() {
                    device.eleven.context().lock().draw_indexed(number, 0, 0, 1, 0);
                }
            }
        }
        self.dirty |= dirty::VERTICES | dirty::INDICES;
    }

    // --- From old to new ---

    fn prepare(&mut self, device: &Ref<Device>, primitive: u32, given: Option<Given>, is_indexed: bool) -> Option<()> {
        let is_points = primitive == POINTS;
        self.upload_textures();
        if self.vertex.as_ref().is_some_and(|_| self.drew_points != is_points) {
            self.dirty |= dirty::SHADERS | dirty::VERTICES;
        }
        self.drew_points = is_points;
        let dirty = self.dirty;
        if dirty & dirty::TARGETS != 0 {
            self.set_targets(device);
        }
        // Textures that need other shaders set that bit too.
        if dirty & (dirty::TARGETS | dirty::SHADERS) != 0 {
            self.set_shaders(device, is_points);
        }
        if self.vertex.is_none() || self.pixel.is_none() {
            return None;
        }
        if dirty & (dirty::TEXTURES | dirty::SHADERS) != 0 {
            self.set_textures(device);
        }
        if dirty & (dirty::VERTICES | dirty::SHADERS) != 0 || given.is_some() {
            self.set_vertices(device, given.as_ref().and_then(|g| g.vertices.as_ref()), is_points);
        }
        if is_indexed && (dirty & dirty::INDICES != 0 || given.is_some()) {
            const R32_UINT: u32 = 42;
            const R16_UINT: u32 = 57;
            let indices = match given.as_ref().and_then(|g| g.indices.clone()) {
                Some((buffer, at, is_wide)) => Some((buffer, if is_wide { R32_UINT } else { R16_UINT }, at)),
                None => self.now.indices.as_ref().map(|b| {
                    (b.resource.clone(), if b.format == formats::INDEX32 { R32_UINT } else { R16_UINT }, 0)
                }),
            };
            device.eleven.context().change_only(0).bound.indices = Some(indices?);
        }
        if dirty & (dirty::VERTEX_CONSTANTS | dirty::SHADERS) != 0 {
            self.set_vertex_constants(device);
        }
        if dirty & (dirty::PIXEL_CONSTANTS | dirty::SHADERS) != 0 {
            self.set_pixel_constants(device);
        }
        if dirty & (dirty::STATE | dirty::SHADERS | dirty::VIEWPORT | dirty::TARGETS) != 0 {
            self.set_state_constants(device);
        }
        if dirty & (dirty::FIXED | dirty::TARGETS) != 0 {
            self.set_fixed(device);
        }
        if dirty & (dirty::VIEWPORT | dirty::SHADERS | dirty::TARGETS) != 0 {
            let v = self.now.viewport;
            // Vertices on the screen have their final depth.
            let [least, most] = if self.is_on_screen { [0.0, 1.0] } else { [v.least, v.most] };
            let mut state = device.eleven.context().change_only(changed::FIXED);
            state.bound.viewports = vec![[v.x as f32, v.y as f32, v.width as f32, v.height as f32, least, most]];
        }
        {
            let topology = if is_points { STRIP } else { primitive };
            let context = device.eleven.context();
            if context.lock().bound.topology != topology {
                context.change_only(changed::PIPELINE).bound.topology = topology;
            }
        }
        for target in self.targets.iter().chain([&self.depth]).flatten() {
            target.texture.was_drawn(target.sub);
        }
        self.dirty = if given.is_some() { dirty::VERTICES | dirty::INDICES } else if is_indexed { 0 } else { dirty & dirty::INDICES };
        Some(())
    }
    /// Programs may have written to textures that are bound.
    fn upload_textures(&mut self) {
        let palette = self.palettes.get(&self.palette).map(|p| &**p);
        for texture in self.now.textures.iter().flatten() {
            texture.ready(palette);
        }
    }

    fn set_targets(&mut self, device: &Device) {
        let is_srgb = self.now.render[rs::SRGB_WRITE] != 0;
        let views = self.targets.each_ref().map(|t| t.as_ref().and_then(|t| t.texture.target(t.sub, is_srgb)));
        let depth = self.depth.as_ref().and_then(|t| t.texture.target(t.sub, false));
        // All pictures of a pass must have the same number of samples, and the depth may not be the smaller one.
        let first = views.iter().flatten().next();
        let fits = |d: &Ref<View11>| first.is_none_or(|f| {
            let (a, b) = (f.resource.desc.size(f.first_level), d.resource.desc.size(d.first_level));
            f.resource.desc.samples == d.resource.desc.samples && a.0 <= b.0 && a.1 <= b.1
        });
        let depth = depth.filter(|d| {
            let fits = fits(d);
            if !fits {
                once("a depth buffer that does not fit the picture is not used".into());
            }
            fits
        });
        let mut state = device.eleven.context().change();
        for (to, view) in state.bound.targets.iter_mut().zip(views.into_iter().chain((0..4).map(|_| None))) {
            *to = view;
        }
        state.bound.depth_target = depth;
        state.targets_change();
    }

    fn fog(&self, has_vertex_shader: bool) -> Fog {
        let r = &self.now.render;
        if r[rs::FOG] == 0 {
            return Fog::None;
        }
        // With a usual projection the real depth counts, and otherwise the one in the picture.
        let p = self.now.transform(PROJECTION);
        let by_depth = [p[0][3], p[1][3], p[2][3], p[3][3]] == [0.0, 0.0, 0.0, 1.0];
        match r[rs::FOG_TABLE] {
            1 => Fog::Exp(by_depth),
            2 => Fog::Exp2(by_depth),
            3 => Fog::Linear(by_depth),
            _ => {
                let _ = has_vertex_shader;
                Fog::Vertex
            }
        }
    }
    fn set_shaders(&mut self, device: &Ref<Device>, is_points: bool) {
        self.is_on_screen = self.current_declaration(device).find(usage::POSITION_T, 0).is_some();
        let program = self.now.vertex.clone().filter(|_| !self.is_on_screen);
        let pixel = self.now.pixel.clone();
        let r = &self.now.render;
        let is_projected = |i: usize| self.now.stages[i][tss::TRANSFORM] & 0x100 != 0;
        let texture = |i: usize| self.now.textures[i].as_ref();
        const FLAT: u32 = 1;
        const ALWAYS: u32 = 8;
        let mut base = PixelKey {
            shapes: std::array::from_fn(|i| texture(i).map_or(0, |t| match t.desc.kind {
                kind::VOLUME_TEXTURE => 1,
                kind::CUBE_TEXTURE => 2,
                _ => 0,
            })),
            shadows: (0..16).filter(|i| texture(*i).is_some_and(|t| t.f.is_depth() && t.desc.format != formats::INTZ))
                .fold(0, |bits, i| bits | 1 << i),
            projected: 0,
            alpha_test: match r[rs::ALPHA_FUNCTION] {
                f if r[rs::ALPHA_TEST] != 0 && f < ALWAYS => f as u8,
                _ => 0,
            },
            fog: self.fog(program.is_some()),
            adds_specular: false,
            is_flat: r[rs::SHADE_MODE] == FLAT,
        };
        let needed: Vec<Usage>;
        let shader = match &pixel {
            Some(pixel) => {
                if pixel.code.version < 0x104 {
                    base.projected = (0..8).filter(|i| is_projected(*i)).fold(0, |bits, i| bits | 1 << i);
                }
                // What the shader does not read should not lead to another one.
                for i in 0..16 {
                    if !pixel.code.samplers.contains_key(&(i as u32)) {
                        base.shapes[i] = 0;
                        base.shadows &= !(1 << i);
                    }
                }
                let mut list = pixel.code.pixel_inputs();
                if base.fog == Fog::Vertex && pixel.code.version < 0x300 {
                    list.push((usage::FOG, 0));
                }
                needed = list;
                cached(&mut self.pixel_shaders, &(pixel.id, base.clone()), || {
                    finished(device, shader::pixel(&pixel.code, &base))
                })
            }
            None => {
                base.projected = (0..8).filter(|i| is_projected(*i)).fold(0, |bits, i| bits | 1 << i);
                base.adds_specular = r[rs::SPECULAR] != 0;
                let key = FixedPixel { stages: self.combines(), keys: self.keys, base };
                needed = key.needed();
                cached(&mut self.fixed_pixel, &key, || finished(device, fixed::pixel(&key)))
            }
        };
        self.pixel = shader;

        let r = &self.now.render;
        let base = VertexKey {
            whole: [0; 2],
            needed,
            planes: if r[rs::CLIPPING] != 0 || program.is_some() { r[rs::CLIP_PLANES] as u8 & 0x3f } else { 0 },
            is_points,
            has_sprites: is_points && r[rs::POINT_SPRITES] != 0,
        };
        self.choose_vertex_shader(device, base);
        let (Some(vertex), Some(pixel)) = (&self.vertex, &self.pixel) else { return };
        let what = changed::PIPELINE | changed::VERTICES | changed::stage(VERTEX) | changed::stage(PIXEL);
        let mut state = device.eleven.context().change_only(what);
        state.bound.stages[VERTEX].shader = Some(vertex.clone());
        state.bound.stages[PIXEL].shader = Some(pixel.clone());
    }
    /// The program's shader, or one for what it has set.
    pub(super) fn choose_vertex_shader(&mut self, device: &Ref<Device>, mut base: VertexKey) -> Option<Ref<Shader>> {
        let declaration = self.current_declaration(device);
        self.is_on_screen = declaration.find(usage::POSITION_T, 0).is_some();
        self.vertex = match self.now.vertex.clone().filter(|_| !self.is_on_screen) {
            Some(program) => {
                for (register, (usage, index)) in program.code.vertex_inputs() {
                    for (bits, is_whole) in base.whole.iter_mut().zip(declaration.find(usage, index).map_or([false; 2], |e| e.is_whole())) {
                        *bits |= (is_whole as u32) << register;
                    }
                }
                cached(&mut self.vertex_shaders, &(program.id, base.clone()), || {
                    finished(device, shader::vertex(&program.code, &base))
                })
            }
            None => {
                let key = self.fixed_vertex_key(&declaration, base);
                cached(&mut self.fixed_vertex, &key, || finished(device, fixed::vertex(&key)))
            }
        };
        self.vertex.clone()
    }
    /// What vertices contain at the moment.
    pub(super) fn current_declaration(&mut self, device: &Ref<Device>) -> Ref<Declaration> {
        match &self.now.declaration {
            Some(d) => d.clone(),
            None => self.declaration_of(device, self.now.fvf),
        }
    }
    pub(super) fn put_vertices(&mut self, device: &Device, bytes: &[u8]) -> Option<(Ref<Resource>, usize)> {
        self.vertices.put(device, bytes)
    }
    /// What the texture stages do, up to the first one that is off.
    fn combines(&self) -> Vec<Combine> {
        const DISABLE: u8 = 1;
        const TEXTURE: u32 = 2;
        const TEMPORARY: u32 = 5;
        let mut list = Vec::new();
        for (i, s) in self.now.stages.iter().enumerate() {
            let has_texture = self.now.textures[i].is_some();
            let wants_texture = [tss::COLOR_1, tss::COLOR_2].iter().any(|n| s[*n] & 15 == TEXTURE);
            let op = s[tss::COLOR_OPERATION];
            if op as u8 == DISABLE || op == 0 {
                break;
            }
            let mut combine = Combine {
                color: [tss::COLOR_OPERATION, tss::COLOR_1, tss::COLOR_2, tss::COLOR_0].map(|n| s[n] as u8),
                alpha: [tss::ALPHA_OPERATION, tss::ALPHA_1, tss::ALPHA_2, tss::ALPHA_0].map(|n| s[n] as u8),
                to_temporary: s[tss::RESULT] == TEMPORARY,
                has_texture,
            };
            if !has_texture && wants_texture {
                // Without its texture a stage hands on what came before it.
                const SELECT_1: u8 = 2;
                const CURRENT: u8 = 1;
                (combine.color, combine.alpha) = ([SELECT_1, CURRENT, 1, 1], [SELECT_1, CURRENT, 1, 1]);
            }
            list.push(combine);
        }
        list
    }
    fn fixed_vertex_key(&self, declaration: &Declaration, base: VertexKey) -> FixedVertex {
        let r = &self.now.render;
        let has = |usage, index| declaration.find(usage, index).is_some();
        let has_color = [has(usage::COLOR, 0), has(usage::COLOR, 1)];
        let count = |usage, index| declaration.find(usage, index).and_then(|e| e.format()).map_or(0, |f| f.2);
        let source = |state: usize| match r[state] {
            n @ 1..=2 if r[rs::COLOR_VERTEX] != 0 && has_color[n as usize - 1] => n as u8,
            _ => 0,
        };
        let is_lit = r[rs::LIGHTING] != 0;
        let mut lights = [0; 8];
        for (to, light) in lights.iter_mut().zip(self.lights_on()) {
            *to = light.kind as u8;
        }
        let blend = r[rs::VERTEX_BLEND];
        const NO_WEIGHTS: u32 = 256;
        let is_blended = matches!(blend, 1..=3 | NO_WEIGHTS);
        FixedVertex {
            is_on_screen: self.is_on_screen, has_normal: has(usage::NORMAL, 0), has_color, has_size: has(usage::POINT_SIZE, 0),
            coordinates: std::array::from_fn(|i| count(usage::TEXCOORD, i as u32)), is_lit,
            lights: if is_lit { lights } else { [0; 8] }, normalizes: r[rs::NORMALIZE] != 0,
            has_near_viewer: r[rs::LOCAL_VIEWER] != 0, has_specular: r[rs::SPECULAR] != 0,
            sources: [rs::DIFFUSE_SOURCE, rs::AMBIENT_SOURCE, rs::SPECULAR_SOURCE, rs::EMISSIVE_SOURCE].map(source),
            stages: std::array::from_fn(|i| {
                let s = &self.now.stages[i];
                let flags = s[tss::TRANSFORM];
                // Later shaders divide themselves.
                let divides = self.now.pixel.as_ref().is_none_or(|p| p.code.version < 0x104);
                Coordinates {
                    from: (s[tss::COORDINATES] >> 16) as u8, set: s[tss::COORDINATES] as u8,
                    transformed: if self.is_on_screen { 0 } else { (flags & 7).min(4) as u8 },
                    is_projected: flags & 0x100 != 0 && divides,
                }
            }),
            weights: if is_blended && blend != NO_WEIGHTS { (blend as u8).min(count(usage::BLEND_WEIGHT, 0)) } else { 0 },
            is_blended, has_indices: is_blended && r[rs::INDEXED_BLEND] != 0 && has(usage::BLEND_INDICES, 0),
            fog: match r[rs::FOG_VERTEX] {
                _ if r[rs::FOG] == 0 || r[rs::FOG_TABLE] != 0 || self.is_on_screen => Fog::None,
                1 => Fog::Exp(false),
                2 => Fog::Exp2(false),
                3 => Fog::Linear(false),
                _ => Fog::None,
            },
            has_range_fog: r[rs::RANGE_FOG] != 0, scales_points: r[rs::POINT_SCALES] != 0, base,
        }
    }
    fn lights_on(&self) -> impl Iterator<Item = &Light> {
        self.now.lights.values().filter(|(light, is_on)| *is_on && (1..=3).contains(&light.kind)).map(|(l, _)| l).take(8)
    }

    pub(super) fn set_vertices(&mut self, device: &Ref<Device>, given: Option<&(Ref<Resource>, u32, u32)>, is_points: bool) {
        let Some(shader) = self.vertex.clone() else { return };
        let declaration = self.current_declaration(device);
        let frequencies = self.now.frequencies;
        let key = (declaration.id, shader.id, frequencies, is_points);
        let layout = cached(&mut self.layouts, &key, || {
            let mut list = Vec::new();
            for input in shader.code.inputs.iter().filter(|e| e.system == 0) {
                let usage = (0..14).find(|u| shader::usage_name(*u) == input.name).unwrap_or(0);
                let found = declaration.find(usage, input.index).and_then(|e| Some((e, e.format()?.0)));
                let step = |e: &VertexElement| match frequencies.get(e.stream as usize) {
                    _ if is_points => Some(1),
                    Some(f) if f & PER_INSTANCE != 0 => Some(f & 0x3fff_ffff),
                    _ => None,
                };
                const FLOATS: u32 = 2;
                const NUMBERS: u32 = 3;
                const BYTES: u32 = 30;
                const COLOR: u32 = 87;
                list.push(match found {
                    // Indices may come as a colour, whose bytes count as numbers then.
                    Some((e, COLOR)) if input.component == Component::Uint => {
                        Attribute::new(&input.name, input.index, BYTES, e.stream.into(), e.offset.into(), step(e))?
                    }
                    Some((e, dxgi)) => Attribute::new(&input.name, input.index, dxgi, e.stream.into(), e.offset.into(), step(e))?,
                    None => {
                        let dxgi = if input.component == Component::Float { FLOATS } else { NUMBERS };
                        Attribute::new(&input.name, input.index, dxgi, NOTHING, 0, None)?
                    }
                });
            }
            Some(InputLayout::from_attributes(&device.eleven, list))
        });
        let mut state = device.eleven.context().change_only(changed::PIPELINE | changed::VERTICES);
        state.bound.layout = layout;
        for (i, stream) in self.now.streams.iter().enumerate() {
            state.bound.vertices[i] = match (given, &stream.buffer) {
                (Some((buffer, offset, stride)), _) if i == 0 => {
                    Some(VertexBuffer { buffer: buffer.clone(), stride: *stride, offset: *offset })
                }
                (_, Some(b)) => Some(VertexBuffer { buffer: b.resource.clone(), stride: stream.stride, offset: stream.offset }),
                _ => None,
            };
        }
    }

    // --- Constants ---

    fn give_constants(&mut self, device: &Device, stage: usize, slot: u32, bytes: &[u8]) {
        let Some((buffer, at)) = self.constants.put(device, bytes) else { return };
        let constants = BoundConstants { buffer, first: at as u32 / 16, count: (bytes.len() as u32).div_ceil(16) };
        device.eleven.context().change_only(changed::constants(stage)).bound.stages[stage].constants[slot as usize] = Some(constants);
    }
    /// The constants of a shader of the program.
    fn give_program_constants(&mut self, device: &Device, program: &Program, stage: usize) {
        let code = &program.code;
        let mut floats: Vec<[f32; 4]> = self.now.constants[stage].floats[..code.constants.max(1)].to_vec();
        if code.has_relative {
            floats = self.now.constants[stage].floats.to_vec();
            for (n, value) in &code.defined {
                if let Some(to) = floats.get_mut(*n as usize) {
                    *to = *value;
                }
            }
        }
        self.give_constants(device, stage, FLOATS, bytes_of(&floats));
        let c = &self.now.constants[stage];
        let mut numbers = [[0i32; 4]; BOOLS as usize + 4];
        numbers[..16].copy_from_slice(&c.integers);
        for (i, value) in c.bools.iter().enumerate() {
            numbers[BOOLS as usize + i / 4][i % 4] = (*value != 0) as i32;
        }
        self.give_constants(device, stage, INTEGERS, bytes_of(&numbers));
    }
    pub(super) fn set_vertex_constants(&mut self, device: &Device) {
        if let Some(program) = self.now.vertex.clone().filter(|_| !self.is_on_screen) {
            return self.give_program_constants(device, &program, VERTEX);
        }
        let now = &self.now;
        let mut c = vec![[0f32; 4]; at::COUNT];
        let view = now.transform(VIEW);
        c[at::PROJECTION..][..4].copy_from_slice(&transposed(&now.transform(PROJECTION)));
        let usual = multiply(&now.transform(WORLD), &view);
        // Rows of the inverse matrix are the columns of the one for normals.
        for (to, row) in c[at::NORMALS..].iter_mut().zip(&inverse(&usual)[..3]) {
            to[..3].copy_from_slice(&row[..3]);
        }
        let worlds = if now.render[rs::VERTEX_BLEND] == 0 { 1 } else { at::MOST_WORLDS };
        for i in 0..worlds {
            let world = now.transforms.get(&(WORLD + i as u32));
            let to_eye = world.map_or(view, |world| multiply(world, &view));
            c[at::WORLDS + i * 4..][..4].copy_from_slice(&transposed(&to_eye));
        }
        let v = now.viewport;
        let (w, h) = (v.width.max(1) as f32, v.height.max(1) as f32);
        c[at::PIXELS] = [2.0 / w, -2.0 / h, -1.0 - 2.0 * v.x as f32 / w, 1.0 + 2.0 * v.y as f32 / h];
        c[at::FOG] = self.fog_numbers();
        c[at::MATERIAL..][..5].copy_from_slice(&now.material);
        c[at::AMBIENT] = color(now.render[rs::AMBIENT]);
        for (i, light) in self.lights_on().enumerate() {
            let [x, y, z] = light.position;
            let [dx, dy, dz] = light.direction;
            let direction = transform([dx, dy, dz, 0.0], &view);
            let len = direction[..3].iter().map(|n| n * n).sum::<f32>().sqrt().max(1e-20);
            let (inner, outer) = ((light.theta / 2.0).cos(), (light.phi / 2.0).cos());
            let [a0, a1, a2] = light.attenuation;
            c[at::LIGHTS + i * at::LIGHT..][..at::LIGHT].copy_from_slice(&[
                light.diffuse, light.specular, light.ambient, transform([x, y, z, 1.0], &view), direction.map(|n| n / len),
                [a0, a1, a2, light.range], [inner, outer, light.falloff, 1.0 / (inner - outer).max(1e-6)],
            ]);
        }
        for i in 0..8 {
            if let Some(m) = now.transforms.get(&(TEXTURE_0 + i as u32)) {
                c[at::TEXTURES + i * 4..][..4].copy_from_slice(&transposed(m));
            } else {
                c[at::TEXTURES + i * 4..][..4].copy_from_slice(&IDENTITY);
            }
        }
        self.give_constants(device, VERTEX, FLOATS, bytes_of(&c));
    }
    fn set_pixel_constants(&mut self, device: &Device) {
        if let Some(program) = self.now.pixel.clone() {
            return self.give_program_constants(device, &program, PIXEL);
        }
        let mut c = [[0f32; 4]; 9];
        c[at::FACTOR] = color(self.now.render[rs::TEXTURE_FACTOR]);
        for (to, stage) in c[at::CONSTANTS..].iter_mut().zip(&self.now.stages) {
            *to = color(stage[tss::CONSTANT]);
        }
        self.give_constants(device, PIXEL, FLOATS, bytes_of(&c));
    }
    fn fog_numbers(&self) -> [f32; 4] {
        let now = &self.now;
        let (start, end) = (now.float(rs::FOG_START), now.float(rs::FOG_END));
        let scale = if start == end { f32::MAX } else { 1.0 / (end - start) };
        [start, end, scale, now.float(rs::FOG_DENSITY)]
    }
    pub(super) fn set_state_constants(&mut self, device: &Device) {
        let now = &self.now;
        let (w, h) = (now.viewport.width.max(1) as f32, now.viewport.height.max(1) as f32);
        let mut c = [[0f32; 4]; 9];
        c[0] = [HALF / w, -HALF / h, 2.0 / w, -2.0 / h];
        let is_fixed = now.vertex.is_none();
        let to_world = is_fixed.then(|| inverse(&multiply(&now.transform(VIEW), &now.transform(PROJECTION))));
        for (to, plane) in c[1..7].iter_mut().zip(now.planes) {
            *to = match &to_world {
                Some(m) => std::array::from_fn(|i| (0..4).map(|j| m[i][j] * plane[j]).sum()),
                None => plane,
            };
        }
        c[7] = [now.float(rs::POINT_SIZE), now.float(rs::POINT_SIZE_MIN), now.float(rs::POINT_SIZE_MAX), 0.0];
        c[8] = [now.float(rs::POINT_SCALE_A), now.float(rs::POINT_SCALE_B), now.float(rs::POINT_SCALE_C), h];
        let mut p = [[0f32; 4]; 19];
        p[0] = color(now.render[rs::FOG_COLOR]);
        p[1] = self.fog_numbers();
        p[2][0] = (now.render[rs::ALPHA_REFERENCE] & 255) as f32 / 255.0;
        for (i, stage) in now.stages.iter().enumerate() {
            p[3 + i * 2] = std::array::from_fn(|n| f32::from_bits(stage[tss::BUMP_MATRIX + n]));
            p[4 + i * 2] = [f32::from_bits(stage[tss::BUMP_SCALE]), f32::from_bits(stage[tss::BUMP_OFFSET]), 0.0, 0.0];
        }
        self.give_constants(device, VERTEX, STATE, bytes_of(&c));
        self.give_constants(device, PIXEL, STATE, bytes_of(&p));
    }

    // --- Blending, depth and filling ---

    fn set_fixed(&mut self, device: &Device) {
        let r = self.now.render;
        // Pictures without alpha count as opaque, but the graphics card keeps some number there.
        let has_alpha = self.targets[0].as_ref().is_none_or(|t| !matches!(t.texture.desc.format, 22 | 24 | 30 | 33));
        let factor = |f: u32, is_alpha: bool| match (f, is_alpha) {
            (7, _) if !has_alpha => 2,
            (8, _) if !has_alpha => 1,
            (3 | 4, true) => f + 2,
            (9 | 10, true) => f - 2,
            (1..=11 | 14..=17, _) => f,
            _ => 2,
        };
        let pair = |source: u32, target: u32| match source {
            12 => (5, 6),
            13 => (6, 5),
            _ => (source, target),
        };
        let op = |n: u32| n.clamp(1, 5);
        let (source, target) = pair(r[rs::SOURCE_BLEND], r[rs::TARGET_BLEND]);
        let color = [factor(source, false), factor(target, false), op(r[rs::BLEND_OPERATION])];
        let alpha = if r[rs::SEPARATE_ALPHA] != 0 {
            let (source, target) = pair(r[rs::SOURCE_BLEND_ALPHA], r[rs::TARGET_BLEND_ALPHA]);
            [factor(source, true), factor(target, true), op(r[rs::BLEND_OPERATION_ALPHA])]
        } else {
            [factor(source, true), factor(target, true), op(r[rs::BLEND_OPERATION])]
        };
        let masks = [rs::COLOR_WRITE, rs::COLOR_WRITE_1, rs::COLOR_WRITE_2, rs::COLOR_WRITE_3];
        let blend = BlendDesc {
            alpha_to_coverage: 0, independent: 1,
            targets: std::array::from_fn(|i| TargetBlend {
                enabled: (r[rs::BLENDS] != 0) as i32, color, alpha, mask: masks.get(i).map_or(15, |m| r[*m] as u8 & 15),
                ..TargetBlend::DEFAULT
            }),
        };
        let front = [r[rs::STENCIL_FAIL], r[rs::STENCIL_Z_FAIL], r[rs::STENCIL_PASS], r[rs::STENCIL_FUNCTION]];
        let back = if r[rs::TWO_SIDED_STENCIL] != 0 {
            [r[rs::BACK_STENCIL_FAIL], r[rs::BACK_STENCIL_Z_FAIL], r[rs::BACK_STENCIL_PASS], r[rs::BACK_STENCIL_FUNCTION]]
        } else {
            front
        };
        let depth = DepthDesc {
            enabled: (r[rs::Z_ENABLE] != 0) as i32, writes: (r[rs::Z_WRITE] != 0) as u32, compare: r[rs::Z_FUNCTION].clamp(1, 8),
            stencil: (r[rs::STENCIL] != 0) as i32, read_mask: r[rs::STENCIL_MASK] as u8, write_mask: r[rs::STENCIL_WRITE_MASK] as u8,
            faces: [front, back].map(|face| face.map(|n| n.clamp(1, 8))),
        };
        // Depth counts in steps of 2^-24 here. Each step of Direct3D 8 is a small distance to the eye.
        const STEPS: f32 = 16_777_216.0;
        const STEP_OF_8: f32 = -0.000005;
        let bias = if device.is_eight { r[rs::Z_BIAS] as f32 * STEP_OF_8 } else { self.now.float(rs::DEPTH_BIAS) };
        let raster = RasterDesc {
            fill: if r[rs::FILL_MODE] == 2 { 2 } else { 3 }, cull: r[rs::CULL_MODE].clamp(1, 3), bias: (bias * STEPS) as i32,
            slope_bias: self.now.float(rs::SLOPE_BIAS), depth_clip: (r[rs::Z_ENABLE] != 0) as i32,
            scissor: (r[rs::SCISSOR] != 0) as i32, multisample: (r[rs::MULTI_SAMPLE] != 0) as i32, ..RasterDesc::DEFAULT
        };
        let eleven = device.eleven.address();
        let blend = cached(&mut self.blends, &blend, || {
            made(|out| unsafe { CreateBlendState1(from_address(eleven), &blend, out) }).ok()
        });
        let depth = cached(&mut self.depths, &depth, || {
            made(|out| unsafe { CreateDepthStencilState(from_address(eleven), &depth, out) }).ok()
        });
        let found = self.rasters.iter().find(|(desc, _)| *desc == raster).map(|(_, state)| state.clone());
        let raster = found.unwrap_or_else(|| {
            let state = made(|out| unsafe { CreateRasterizerState1(from_address(eleven), &raster, out) }).ok();
            self.rasters.push((raster, state.clone()));
            state
        });
        let mut state = device.eleven.context().change_only(changed::PIPELINE | changed::FIXED | changed::stage(PIXEL));
        let b = &mut state.bound;
        (b.blend, b.depth, b.raster) = (blend, depth, raster);
        b.blend_factor = formats::color(r[rs::BLEND_FACTOR]);
        b.stencil_reference = r[rs::STENCIL_REFERENCE] & 255;
        b.sample_mask = r[rs::SAMPLE_MASK];
        b.scissors = vec![self.now.scissor];
    }

    // --- Textures ---

    fn set_textures(&mut self, device: &Ref<Device>) {
        let mut bound = Vec::new();
        for (stage, first, count) in [(PIXEL, 0, 16), (VERTEX, 16, 4)] {
            for n in 0..count {
                let i = first + n;
                let texture = match &self.now.textures[i] {
                    Some(t) => t.clone(),
                    None if stage == PIXEL => match self.black_texture(device, n) {
                        Some(t) => t,
                        None => continue,
                    },
                    None => {
                        bound.push((stage, n, None, None));
                        continue;
                    }
                };
                let s = self.now.samplers[i];
                let is_srgb = s[sampler::SRGB] != 0;
                let view = texture.view(is_srgb);
                bound.push((stage, n, view, self.sampler(device, &s, &texture)));
            }
        }
        let mut state = device.eleven.context().change_only(changed::stage(PIXEL) | changed::stage(VERTEX));
        for (stage, n, view, sampler) in bound {
            state.bound.stages[stage].views[n] = view;
            state.bound.stages[stage].samplers[n] = sampler;
        }
    }
    /// A single black pixel, for shaders that read a texture that nobody has set.
    fn black_texture(&mut self, device: &Ref<Device>, slot: usize) -> Option<Ref<Texture>> {
        let wanted = self.now.pixel.as_ref().and_then(|p| p.code.samplers.get(&(slot as u32)).copied())?;
        let (shape, kind) = match wanted {
            Some(asm::Shape::Cube) => (2, kind::CUBE_TEXTURE),
            Some(asm::Shape::Volume) => (1, kind::VOLUME_TEXTURE),
            _ => (0, kind::TEXTURE),
        };
        if self.black[shape].is_none() {
            let desc = super::resource::TextureDesc {
                kind, width: 1, height: 1, depth: 1, levels: 1, usage: 0, format: formats::A8R8G8B8, pool: super::resource::MANAGED,
                samples: 1,
            };
            let texture = Texture::new(device, desc).ok()?;
            for sub in 0..if kind == kind::CUBE_TEXTURE { 6 } else { 1 } {
                let locked = texture.lock(sub, None, 0).ok()?;
                unsafe { (locked.at as *mut u32).write(0xff00_0000) };
            }
            texture.ready(None);
            self.black[shape] = Some(texture);
        }
        self.black[shape].clone()
    }
    fn sampler(&mut self, device: &Device, s: &[u32; sampler::COUNT], texture: &Texture) -> Option<Ref<Sampler>> {
        const LINEAR: u32 = 2;
        const ANISOTROPIC: u32 = 3;
        let is_shadow = texture.f.is_depth() && texture.desc.format != formats::INTZ;
        let filters = [sampler::MIN_FILTER, sampler::MAG_FILTER, sampler::MIP_FILTER].map(|n| s[n]);
        let mut filter = 0;
        for (value, bit) in filters.into_iter().zip([0x10, 4, 1]) {
            filter |= if value >= LINEAR { bit } else { 0 };
        }
        // Metal has one setting for both directions, so small pictures have to agree.
        if filters[0] == ANISOTROPIC && s[sampler::ANISOTROPY] > 1 {
            filter |= 0x55;
        }
        if is_shadow {
            filter = filter & 0x15 | 0x80;
        }
        let set = texture.lod.load(SeqCst);
        let least = if filters[2] == 0 { set } else { s[sampler::MOST_DETAILED].max(set) };
        // Without a filter for levels, only the first one counts.
        let most = if filters[2] == 0 { least as f32 } else { f32::MAX };
        let key = [
            filter, s[1], s[2], s[3], s[sampler::BORDER], s[sampler::BIAS], s[sampler::ANISOTROPY], least, most.to_bits(), 0,
        ];
        cached(&mut self.samplers, &key, || {
            const LESS_OR_EQUAL: u32 = 4;
            let desc = SamplerDesc {
                filter, address: [s[1], s[2], s[3]].map(|a| a.clamp(1, 5)), bias: f32::from_bits(s[sampler::BIAS]),
                anisotropy: s[sampler::ANISOTROPY].clamp(1, 16), compare: LESS_OR_EQUAL, border: color(s[sampler::BORDER]),
                min_lod: least as f32, max_lod: most,
            };
            made(|out| unsafe { CreateSamplerState(from_address(device.eleven.address()), &desc, out) }).ok()
        })
    }
}
use crate::resource::View as View11;

fn read_indices(bytes: &[u8], is_wide: bool, start: usize, count: usize) -> Option<Vec<u32>> {
    let size = if is_wide { 4 } else { 2 };
    let part = bytes.get(start * size..(start + count) * size)?;
    Some(match is_wide {
        true => part.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect(),
        false => part.chunks_exact(2).map(|b| u16::from_le_bytes(b.try_into().unwrap()).into()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices() {
        let m = [[2.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, -4.0, 0.0, 0.0], [5.0, 6.0, 7.0, 1.0]];
        assert_eq!(multiply(&m, &inverse(&m)), IDENTITY);
        assert_eq!(transform([1.0, 1.0, 1.0, 1.0], &m), [7.0, 2.0, 8.0, 1.0]);
        assert_eq!(inverse(&[[0.0; 4]; 4]), [[0.0; 4]; 4]);
    }
}
