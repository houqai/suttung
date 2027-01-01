//! Everything that a program can set for drawing, and blocks that remember a part of it.
use super::device::Device;
use super::objects::{Declaration, Program};
use super::resource::{owned, Buffer, GetDevice, Owned, Texture};
use crate::com::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub type Matrix = [[f32; 4]; 4];
pub const IDENTITY: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// D3DRENDERSTATETYPE
pub mod rs {
    pub const Z_ENABLE: usize = 7;
    pub const FILL_MODE: usize = 8;
    pub const SHADE_MODE: usize = 9;
    pub const Z_WRITE: usize = 14;
    pub const ALPHA_TEST: usize = 15;
    pub const SOURCE_BLEND: usize = 19;
    pub const TARGET_BLEND: usize = 20;
    pub const CULL_MODE: usize = 22;
    pub const Z_FUNCTION: usize = 23;
    pub const ALPHA_REFERENCE: usize = 24;
    pub const ALPHA_FUNCTION: usize = 25;
    pub const BLENDS: usize = 27;
    pub const FOG: usize = 28;
    pub const SPECULAR: usize = 29;
    pub const FOG_COLOR: usize = 34;
    pub const FOG_TABLE: usize = 35;
    pub const FOG_START: usize = 36;
    pub const FOG_END: usize = 37;
    pub const FOG_DENSITY: usize = 38;
    /// Only in Direct3D 8, from 0 to 16.
    pub const Z_BIAS: usize = 47;
    pub const RANGE_FOG: usize = 48;
    pub const STENCIL: usize = 52;
    pub const STENCIL_FAIL: usize = 53;
    pub const STENCIL_Z_FAIL: usize = 54;
    pub const STENCIL_PASS: usize = 55;
    pub const STENCIL_FUNCTION: usize = 56;
    pub const STENCIL_REFERENCE: usize = 57;
    pub const STENCIL_MASK: usize = 58;
    pub const STENCIL_WRITE_MASK: usize = 59;
    pub const TEXTURE_FACTOR: usize = 60;
    pub const CLIPPING: usize = 136;
    pub const LIGHTING: usize = 137;
    pub const AMBIENT: usize = 139;
    pub const FOG_VERTEX: usize = 140;
    pub const COLOR_VERTEX: usize = 141;
    pub const LOCAL_VIEWER: usize = 142;
    pub const NORMALIZE: usize = 143;
    pub const DIFFUSE_SOURCE: usize = 145;
    pub const SPECULAR_SOURCE: usize = 146;
    pub const AMBIENT_SOURCE: usize = 147;
    pub const EMISSIVE_SOURCE: usize = 148;
    pub const VERTEX_BLEND: usize = 151;
    pub const CLIP_PLANES: usize = 152;
    pub const POINT_SIZE: usize = 154;
    pub const POINT_SIZE_MIN: usize = 155;
    pub const POINT_SPRITES: usize = 156;
    pub const POINT_SCALES: usize = 157;
    pub const POINT_SCALE_A: usize = 158;
    pub const POINT_SCALE_B: usize = 159;
    pub const POINT_SCALE_C: usize = 160;
    pub const MULTI_SAMPLE: usize = 161;
    pub const SAMPLE_MASK: usize = 162;
    pub const POINT_SIZE_MAX: usize = 166;
    pub const INDEXED_BLEND: usize = 167;
    pub const COLOR_WRITE: usize = 168;
    pub const BLEND_OPERATION: usize = 171;
    pub const SCISSOR: usize = 174;
    pub const SLOPE_BIAS: usize = 175;
    pub const TWO_SIDED_STENCIL: usize = 185;
    pub const BACK_STENCIL_FAIL: usize = 186;
    pub const BACK_STENCIL_Z_FAIL: usize = 187;
    pub const BACK_STENCIL_PASS: usize = 188;
    pub const BACK_STENCIL_FUNCTION: usize = 189;
    pub const COLOR_WRITE_1: usize = 190;
    pub const COLOR_WRITE_2: usize = 191;
    pub const COLOR_WRITE_3: usize = 192;
    pub const BLEND_FACTOR: usize = 193;
    pub const SRGB_WRITE: usize = 194;
    pub const DEPTH_BIAS: usize = 195;
    pub const SEPARATE_ALPHA: usize = 206;
    pub const SOURCE_BLEND_ALPHA: usize = 207;
    pub const TARGET_BLEND_ALPHA: usize = 208;
    pub const BLEND_OPERATION_ALPHA: usize = 209;
    pub const COUNT: usize = 256;
}
/// D3DTEXTURESTAGESTATETYPE
pub mod tss {
    pub const COLOR_OPERATION: usize = 1;
    pub const COLOR_1: usize = 2;
    pub const COLOR_2: usize = 3;
    pub const ALPHA_OPERATION: usize = 4;
    pub const ALPHA_1: usize = 5;
    pub const ALPHA_2: usize = 6;
    pub const BUMP_MATRIX: usize = 7;
    pub const COORDINATES: usize = 11;
    pub const BUMP_SCALE: usize = 22;
    pub const BUMP_OFFSET: usize = 23;
    pub const TRANSFORM: usize = 24;
    pub const COLOR_0: usize = 26;
    pub const ALPHA_0: usize = 27;
    pub const RESULT: usize = 28;
    pub const CONSTANT: usize = 32;
    pub const COUNT: usize = 33;
}
/// D3DSAMPLERSTATETYPE
pub mod sampler {
    pub const BORDER: usize = 4;
    pub const MAG_FILTER: usize = 5;
    pub const MIN_FILTER: usize = 6;
    pub const MIP_FILTER: usize = 7;
    pub const BIAS: usize = 8;
    pub const MOST_DETAILED: usize = 9;
    pub const ANISOTROPY: usize = 10;
    pub const SRGB: usize = 11;
    pub const COUNT: usize = 14;
}
/// 16 for the pixel shader, and 4 for the vertex shader.
pub const SAMPLERS: usize = 20;
pub const STREAMS: usize = 16;
pub const VIEW: u32 = 2;
pub const PROJECTION: u32 = 3;
pub const TEXTURE_0: u32 = 16;
pub const WORLD: u32 = 256;

/// D3DLIGHT9
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Light {
    /// Points, spots, and those that are far away.
    pub kind: u32,
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub ambient: [f32; 4],
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub falloff: f32,
    pub attenuation: [f32; 3],
    pub theta: f32,
    pub phi: f32,
}
narrow::same!(Light);
impl Light {
    /// What counts for a light that is switched on without being described.
    pub const DEFAULT: Light = Light {
        kind: 3, diffuse: [1.0, 1.0, 1.0, 0.0], specular: [0.0; 4], ambient: [0.0; 4], position: [0.0; 3],
        direction: [0.0, 0.0, 1.0], range: 0.0, falloff: 0.0, attenuation: [0.0; 3], theta: 0.0, phi: 0.0,
    };
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub least: f32,
    pub most: f32,
}
#[derive(Clone)]
pub struct Stream {
    pub buffer: Option<Ref<Buffer>>,
    pub offset: u32,
    pub stride: u32,
}
/// Constants for one kind of shader.
#[derive(Clone)]
pub struct Constants {
    pub floats: Box<[[f32; 4]; 256]>,
    pub integers: [[i32; 4]; 16],
    pub bools: [u32; 16],
}
#[derive(Clone)]
pub struct Settings {
    pub render: [u32; rs::COUNT],
    pub stages: [[u32; tss::COUNT]; 8],
    pub samplers: [[u32; sampler::COUNT]; SAMPLERS],
    pub textures: [Option<Ref<Texture>>; SAMPLERS],
    pub transforms: BTreeMap<u32, Matrix>,
    /// Diffuse, ambient, specular and emissive colour, and the power.
    pub material: [[f32; 4]; 5],
    pub lights: BTreeMap<u32, (Light, bool)>,
    pub planes: [[f32; 4]; 6],
    pub viewport: Viewport,
    pub scissor: [i32; 4],
    pub vertex: Option<Ref<Program>>,
    pub pixel: Option<Ref<Program>>,
    pub declaration: Option<Ref<Declaration>>,
    /// The code for the contents of vertices, or 0 if the program has described them in another way.
    pub fvf: u32,
    pub streams: [Stream; STREAMS],
    pub frequencies: [u32; STREAMS],
    pub indices: Option<Ref<Buffer>>,
    /// Added to all indices, in Direct3D 8.
    pub base: u32,
    /// For vertex shaders, and for pixel shaders.
    pub constants: [Constants; 2],
}
impl Settings {
    /// What a new device starts with. The viewport and the depth test depend on its pictures.
    pub fn new(is_eight: bool, has_depth: bool, width: u32, height: u32) -> Settings {
        let one = 1f32.to_bits();
        let mut render = [0; rs::COUNT];
        for (i, value) in [
            (rs::Z_ENABLE, has_depth as u32), (rs::FILL_MODE, 3), (rs::SHADE_MODE, 2), (rs::Z_WRITE, 1), (16, 1),
            (rs::SOURCE_BLEND, 2), (rs::TARGET_BLEND, 1), (rs::CULL_MODE, 3), (rs::Z_FUNCTION, 4), (rs::ALPHA_FUNCTION, 8),
            (rs::FOG_END, one), (rs::FOG_DENSITY, one), (rs::STENCIL_FAIL, 1), (rs::STENCIL_Z_FAIL, 1), (rs::STENCIL_PASS, 1),
            (rs::STENCIL_FUNCTION, 8), (rs::STENCIL_MASK, !0), (rs::STENCIL_WRITE_MASK, !0), (rs::TEXTURE_FACTOR, !0),
            (rs::CLIPPING, 1), (rs::LIGHTING, 1), (rs::COLOR_VERTEX, 1), (rs::LOCAL_VIEWER, 1), (rs::DIFFUSE_SOURCE, 1),
            (rs::SPECULAR_SOURCE, 2), (rs::POINT_SIZE, one), (rs::POINT_SIZE_MIN, if is_eight { 0 } else { one }),
            (rs::POINT_SCALE_A, one), (rs::MULTI_SAMPLE, 1), (rs::SAMPLE_MASK, !0), (165, 0),
            (rs::POINT_SIZE_MAX, 256f32.to_bits()), (rs::COLOR_WRITE, 15), (rs::BLEND_OPERATION, 1), (172, 3), (173, 1),
            (178, one), (179, one), (182, one), (rs::BACK_STENCIL_FAIL, 1), (rs::BACK_STENCIL_Z_FAIL, 1),
            (rs::BACK_STENCIL_PASS, 1), (rs::BACK_STENCIL_FUNCTION, 8), (rs::COLOR_WRITE_1, 15), (rs::COLOR_WRITE_2, 15),
            (rs::COLOR_WRITE_3, 15), (rs::BLEND_FACTOR, !0), (rs::SOURCE_BLEND_ALPHA, 2), (rs::TARGET_BLEND_ALPHA, 1),
            (rs::BLEND_OPERATION_ALPHA, 1),
        ] {
            render[i] = value;
        }
        let stage = |i: usize| {
            let mut s = [0; tss::COUNT];
            const DISABLE: u32 = 1;
            const SELECT_1: u32 = 2;
            const MODULATE: u32 = 4;
            s[tss::COLOR_OPERATION] = if i == 0 { MODULATE } else { DISABLE };
            s[tss::ALPHA_OPERATION] = if i == 0 { SELECT_1 } else { DISABLE };
            (s[tss::COLOR_1], s[tss::COLOR_2], s[tss::ALPHA_1], s[tss::ALPHA_2]) = (2, 1, 2, 1);
            (s[tss::COLOR_0], s[tss::ALPHA_0], s[tss::RESULT], s[tss::COORDINATES]) = (1, 1, 1, i as u32);
            s
        };
        let mut one_sampler = [0; sampler::COUNT];
        one_sampler[1..4].fill(1);
        (one_sampler[sampler::MAG_FILTER], one_sampler[sampler::MIN_FILTER], one_sampler[sampler::ANISOTROPY]) = (1, 1, 1);
        let constants = Constants { floats: Box::new([[0.0; 4]; 256]), integers: [[0; 4]; 16], bools: [0; 16] };
        Settings {
            render, stages: std::array::from_fn(stage), samplers: [one_sampler; SAMPLERS], textures: Default::default(),
            transforms: BTreeMap::new(), material: [[0.0; 4]; 5], lights: BTreeMap::new(), planes: [[0.0; 4]; 6],
            viewport: Viewport { x: 0, y: 0, width, height, least: 0.0, most: 1.0 },
            scissor: [0, 0, width as i32, height as i32], vertex: None, pixel: None, declaration: None, fvf: 0,
            streams: std::array::from_fn(|_| Stream { buffer: None, offset: 0, stride: 0 }), frequencies: [1; STREAMS],
            indices: None, base: 0, constants: [constants.clone(), constants],
        }
    }
    pub fn float(&self, state: usize) -> f32 {
        f32::from_bits(self.render[state])
    }
    pub fn transform(&self, which: u32) -> Matrix {
        self.transforms.get(&which).copied().unwrap_or(IDENTITY)
    }
    /// Takes over one thing from other settings.
    fn take(&mut self, key: Key, from: &Settings) {
        fn entry<V: Clone>(to: &mut BTreeMap<u32, V>, from: &BTreeMap<u32, V>, key: u32) {
            match from.get(&key) {
                Some(value) => _ = to.insert(key, value.clone()),
                None => _ = to.remove(&key),
            }
        }
        match key {
            Key::Render(n) => self.render[n] = from.render[n],
            Key::Stage(i, n) => self.stages[i][n] = from.stages[i][n],
            Key::Sampler(i, n) => self.samplers[i][n] = from.samplers[i][n],
            Key::Texture(n) => self.textures[n] = from.textures[n].clone(),
            Key::Transform(n) => entry(&mut self.transforms, &from.transforms, n),
            Key::Material => self.material = from.material,
            Key::Light(n) => entry(&mut self.lights, &from.lights, n),
            Key::Plane(n) => self.planes[n] = from.planes[n],
            Key::Viewport => self.viewport = from.viewport,
            Key::Scissor => self.scissor = from.scissor,
            Key::Vertex => self.vertex = from.vertex.clone(),
            Key::Pixel => self.pixel = from.pixel.clone(),
            Key::Declaration => (self.declaration, self.fvf) = (from.declaration.clone(), from.fvf),
            Key::Stream(n) => self.streams[n] = from.streams[n].clone(),
            Key::Frequency(n) => self.frequencies[n] = from.frequencies[n],
            Key::Indices => (self.indices, self.base) = (from.indices.clone(), from.base),
            Key::Float(stage, n) => self.constants[stage].floats[n] = from.constants[stage].floats[n],
            Key::Integer(stage, n) => self.constants[stage].integers[n] = from.constants[stage].integers[n],
            Key::Bool(stage, n) => self.constants[stage].bools[n] = from.constants[stage].bools[n],
        }
    }
}
/// Names one thing in `Settings`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Key {
    Render(usize),
    Stage(usize, usize),
    Sampler(usize, usize),
    Texture(usize),
    Transform(u32),
    Material,
    Light(u32),
    Plane(usize),
    Viewport,
    Scissor,
    Vertex,
    Pixel,
    Declaration,
    Stream(usize),
    Frequency(usize),
    Indices,
    Float(usize, usize),
    Integer(usize, usize),
    Bool(usize, usize),
}

// --- State blocks ---

const STATE_BLOCK9: Guid = guid(0xb07c4fe5, 0x310d, 0x4ba8, 0xa23c_4f0f206f218b);

pub struct StateBlock {
    owner: Back<Device>,
    keys: Vec<Key>,
    values: Mutex<Settings>,
}
owned!(StateBlock);
impl Class for StateBlock {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(StateBlock, "IDirect3DStateBlock9"; [STATE_BLOCK9] { (GetDevice::<StateBlock>) Capture Apply })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl StateBlock {
    pub fn new(device: &Ref<Device>, mut keys: Vec<Key>, values: Settings) -> Ref<StateBlock> {
        keys.sort_unstable();
        keys.dedup();
        Ref::new(StateBlock { owner: Back::new(device), keys, values: Mutex::new(values) })
    }
    /// The things that belong to a kind of block: everything, or what one kind of shader needs.
    pub fn keys_of(kind: u32, now: &Settings) -> Option<Vec<Key>> {
        const ALL: u32 = 1;
        const PIXEL: u32 = 2;
        const VERTEX: u32 = 3;
        if !(ALL..=VERTEX).contains(&kind) {
            return None;
        }
        let mut keys = Vec::new();
        if kind != VERTEX {
            let states = (0..rs::COUNT).filter(|n| !matches!(n, 128.. ) || matches!(n, 161..=176 | 185..=195 | 198..=209 | 128..=135));
            keys.extend(states.filter(|n| !matches!(*n, rs::SPECULAR | rs::RANGE_FOG)).map(Key::Render));
            keys.extend((0..8).flat_map(|i| (1..tss::COUNT).map(move |n| Key::Stage(i, n))));
            keys.extend((0..16).flat_map(|i| (1..sampler::COUNT).map(move |n| Key::Sampler(i, n))));
            keys.push(Key::Pixel);
            keys.extend((0..256).map(|n| Key::Float(1, n)));
            keys.extend((0..16).flat_map(|n| [Key::Integer(1, n), Key::Bool(1, n)]));
        }
        if kind != PIXEL {
            let states = [rs::FOG, rs::SPECULAR, rs::FOG_COLOR, rs::FOG_TABLE, rs::FOG_START, rs::FOG_END, rs::FOG_DENSITY,
                rs::RANGE_FOG, rs::SHADE_MODE, rs::CULL_MODE, rs::MULTI_SAMPLE, rs::SAMPLE_MASK];
            keys.extend(states.into_iter().chain(rs::CLIPPING..=rs::POINT_SCALE_C).chain(163..=167).chain([170, 172, 173]).map(Key::Render));
            keys.extend((0..8).flat_map(|i| [Key::Stage(i, tss::COORDINATES), Key::Stage(i, tss::TRANSFORM)]));
            keys.extend((16..SAMPLERS).flat_map(|i| (1..sampler::COUNT).map(move |n| Key::Sampler(i, n))));
            keys.extend([Key::Vertex, Key::Declaration]);
            keys.extend((0..STREAMS).map(Key::Frequency));
            keys.extend((0..256).map(|n| Key::Float(0, n)));
            keys.extend((0..16).flat_map(|n| [Key::Integer(0, n), Key::Bool(0, n)]));
            keys.extend(now.lights.keys().map(|n| Key::Light(*n)));
        }
        if kind == ALL {
            keys.extend((0..SAMPLERS).map(Key::Texture));
            keys.extend((0..STREAMS).map(Key::Stream));
            keys.extend((0..6).map(Key::Plane));
            keys.extend([Key::Material, Key::Viewport, Key::Scissor, Key::Indices, Key::Transform(VIEW), Key::Transform(PROJECTION)]);
            keys.extend((TEXTURE_0..TEXTURE_0 + 8).chain(WORLD..WORLD + 4).map(Key::Transform));
        }
        Some(keys)
    }
    pub fn capture(&self) {
        let device = self.owner.get();
        let inner = device.lock();
        let mut values = self.values.lock().unwrap();
        self.keys.iter().for_each(|key| values.take(*key, &inner.now));
    }
    pub fn apply(&self) {
        let device = self.owner.get();
        let mut inner = device.lock();
        let values = self.values.lock().unwrap();
        for key in &self.keys {
            inner.now.take(*key, &values);
        }
        inner.dirty = super::draw::dirty::ALL;
    }
}
unsafe extern "win64" fn Capture(this: This<StateBlock>) -> Hresult {
    this.capture();
    S_OK
}
unsafe extern "win64" fn Apply(this: This<StateBlock>) -> Hresult {
    this.apply();
    S_OK
}
