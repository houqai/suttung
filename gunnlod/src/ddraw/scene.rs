//! Direct3D up to version 7: the questions about the graphics card, and the device that draws.
//!
//! The device of Direct3D 8 does the work, and keeps all settings that it knows. The versions before 7 had viewports,
//! lights and materials as objects, and textures as numbers. All of that ends up in the same settings.
use super::object::{surface_id, DirectDraw};
use super::older::{Commands, LightObject, MaterialObject, Viewport};
use super::pixels::{self, *};
use super::surface::{Surface, TEXTURE2};
use super::{
    caps, error, get, get_address, get_float, get_rect, has, put, Desc, INVALID_PARAMETERS, NOT_FOUND,
};
use crate::com::*;
use crate::d3d9::device::Device;
use crate::d3d9::draw::{dirty, multiply};
use crate::d3d9::fixed::ColorKey;
use crate::d3d9::formats::{code, A1R5G5B5, A8R8G8B8, INDEX16, P8, R5G6B5, X1R5G5B5, X8R8G8B8};
use crate::d3d9::objects::elements_of;
use crate::d3d9::process::{Place, Source};
use crate::d3d9::settings::{self, rs, tss, Key, Light, Matrix, Settings, StateBlock, IDENTITY, PROJECTION, VIEW, WORLD};
use crate::metal::Pool;
use crate::once;
use std::sync::{Mutex, MutexGuard};

pub const DIRECT3D1: Guid = guid(0x3bba0080, 0x2421, 0x11cf, 0xa31a_00aa00b93356);
pub const DIRECT3D2: Guid = guid(0x6aae1ec1, 0x662a, 0x11d0, 0x889d_00aa00bbb76a);
pub const DIRECT3D3: Guid = guid(0xbb223240, 0xe72b, 0x11d0, 0xa9b4_00aa00c0993e);
pub const DIRECT3D7: Guid = guid(0xf5049e77, 0x4861, 0x11d2, 0xa407_00a0c90629a8);
const DEVICE1: Guid = guid(0x64108800, 0x957d, 0x11d0, 0x89ab_00a0c9054129);
const DEVICE2: Guid = guid(0x93281501, 0x8cf8, 0x11d0, 0x89ab_00a0c9054129);
const DEVICE3: Guid = guid(0xb0ab3b60, 0x33d7, 0x11d1, 0xa981_00c04fd7b174);
const DEVICE7: Guid = guid(0xf5049e79, 0x4861, 0x11d2, 0xa407_00a0c90629a8);
/// Kinds of devices: two that calculate on the processor, the graphics card, and one that also moves vertices there.
const RAMP: Guid = guid(0xf2086b20, 0x259f, 0x11cf, 0xa31a_00aa00b93356);
const SOFTWARE: Guid = guid(0xa4665c60, 0x2673, 0x11cf, 0xa31a_00aa00b93356);
const SOFTWARE_MMX: Guid = guid(0x881949a1, 0xd6f3, 0x11d0, 0x89ab_00a0c9054129);
const HARDWARE: Guid = guid(0x84e63de0, 0x46aa, 0x11cf, 0x816f_0000c020156e);
const HARDWARE_FULL: Guid = guid(0xf5049e78, 0x4861, 0x11d2, 0xa407_00a0c90629a8);
const VERTEX_BUFFER: Guid = guid(0x7a503555, 0x4a83, 0x11d1, 0xa5db_00a0c90367f8);
const VERTEX_BUFFER7: Guid = guid(0xf5049e7d, 0x4861, 0x11d2, 0xa407_00a0c90629a8);

/// What programs know by a number.
#[derive(Clone)]
pub enum Handle {
    Texture(Ref<Surface>),
    Material(Ref<MaterialObject>),
    Matrix(Matrix),
}

// --- What the graphics card can do ---

/// D3DPRIMCAPS, for triangles as well as for lines.
const PRIMITIVES: [u32; 14] = [56, 0x72, 0x33_61b1, 0xff, 0x1fff, 0x1fff, 0xff, 0xc_53cf, 0xc5d, 0x0303_073f, 0xcf, 0x1f, 0, 0];
const LARGEST: u32 = 8192;
/// Depths of 16 and 32 bits, and of 16, 24 and 32 bits.
const COLOR_BITS: u32 = 0x400 | 0x100;
const DEPTH_BITS: u32 = 0x400 | 0x200 | 0x100;
const DEVICE: u32 = 0x8_afd1;
const MOVES_VERTICES: u32 = 0x1_0000;
const RASTERIZES: u32 = 0x8_0000;
/// D3DDEVICEDESC, all but the last numbers that came later.
fn older_description(is_hardware: bool) -> [u32; 63] {
    const SIZE: u32 = 252;
    const ALL_FIELDS: u32 = 0x7ff;
    const RGB: u32 = 2;
    let mut d = [0; 63];
    d[..4].copy_from_slice(&[SIZE, ALL_FIELDS, RGB, DEVICE & if is_hardware { !0 } else { !RASTERIZES }]);
    // Transforms with clipping, and lights of all kinds.
    d[4..11].copy_from_slice(&[8, 1, 1, 16, 7, 1, 8]);
    d[11..25].copy_from_slice(&PRIMITIVES);
    d[25..39].copy_from_slice(&PRIMITIVES);
    let far = 32768f32.to_bits();
    d[39..63].copy_from_slice(&[
        COLOR_BITS, DEPTH_BITS, 0, 65535, 1, 1, LARGEST, LARGEST, 1, 32, 1, 32, LARGEST, LARGEST, 16,
        far | 1 << 31, far | 1 << 31, far, far, 0, 0xff, 8, 0xff_ffff, 8 | 8 << 16,
    ]);
    d
}
/// D3DDEVICEDESC7
fn newer_description(kind: &Guid) -> [u32; 59] {
    let mut d = [0; 59];
    d[0] = match *kind {
        HARDWARE_FULL => DEVICE | MOVES_VERTICES,
        HARDWARE => DEVICE,
        _ => DEVICE & !RASTERIZES,
    };
    d[1..15].copy_from_slice(&PRIMITIVES);
    d[15..29].copy_from_slice(&PRIMITIVES);
    let far = 32768f32.to_bits();
    d[29..49].copy_from_slice(&[
        COLOR_BITS, DEPTH_BITS, 1, 1, LARGEST, LARGEST, LARGEST, LARGEST, 16, far | 1 << 31, far | 1 << 31, far, far, 0, 0xff, 8,
        0xff_ffff, 8 | 8 << 16, 8, 1e10f32.to_bits(),
    ]);
    for (to, from) in d[49..53].iter_mut().zip(kind.chunks_exact(4)) {
        *to = u32::from_le_bytes(from.try_into().unwrap());
    }
    // Planes and matrices, and generated coordinates, all lights, and the eye anywhere.
    d[53..55].copy_from_slice(&[6 | 4 << 16, 0x3b]);
    d
}
unsafe fn write_all(out: usize, numbers: &[u32]) {
    numbers.iter().enumerate().for_each(|(i, n)| put(out, i * 4, *n));
}
const DEVICES: [(Guid, &std::ffi::CStr, &std::ffi::CStr); 3] = [
    (SOFTWARE, c"Microsoft Direct3D RGB Software Emulation", c"RGB Emulation"),
    (HARDWARE, c"Microsoft Direct3D Hardware acceleration through Direct3D HAL", c"Direct3D HAL"),
    (HARDWARE_FULL, c"Microsoft Direct3D Hardware Transform and Lighting acceleration capable device", c"Direct3D T&L HAL"),
];

pub type O = This<DirectDraw>;
pub unsafe extern "win64" fn InitializeDirect3D(_this: O, _id: usize) -> Hresult {
    error(5) // it is already
}
pub unsafe extern "win64" fn EnumDevices(_this: O, function: usize, context: usize) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize, usize, usize, usize) -> i32>(function);
    for (id, long, short) in &DEVICES[..2] {
        // In memory that the program can read.
        let (id, mut card, mut software) = (Box::new(*id), vec![0; 63], vec![0; 63]);
        let is_hardware = *id == HARDWARE;
        if is_hardware {
            card.copy_from_slice(&older_description(true));
        } else {
            software.copy_from_slice(&older_description(false));
        }
        (card[0], software[0]) = (252, 252);
        let a = |p: &[u32]| p.as_ptr() as usize;
        if f(id.as_ptr() as usize, long.as_ptr() as usize, short.as_ptr() as usize, a(&card), a(&software), context) == 0 {
            break;
        }
    }
    S_OK
}
pub unsafe extern "win64" fn EnumDevices7(_this: O, function: usize, context: usize) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize, usize) -> i32>(function);
    for (id, long, short) in &DEVICES {
        let desc = newer_description(id).to_vec();
        if f(long.as_ptr() as usize, short.as_ptr() as usize, desc.as_ptr() as usize, context) == 0 {
            break;
        }
    }
    S_OK
}
/// Searches by the kind or by whether it is hardware. D3DFINDDEVICESEARCH and D3DFINDDEVICERESULT.
pub unsafe extern "win64" fn FindDevice(_this: O, search: usize, out: usize) -> Hresult {
    const BY_ID: u32 = 2;
    const BY_HARDWARE: u32 = 4;
    if search == 0 || out == 0 {
        return INVALID_PARAMETERS;
    }
    let flags = get(search, 4);
    let wanted = ((search + 16) as *const Guid).read_unaligned();
    let id = match flags {
        f if f & BY_ID != 0 => wanted,
        f if f & BY_HARDWARE != 0 && get(search, 8) == 0 => SOFTWARE,
        _ => HARDWARE,
    };
    if ![RAMP, SOFTWARE, SOFTWARE_MMX, HARDWARE].contains(&id) {
        return NOT_FOUND;
    }
    ((out + 4) as *mut Guid).write_unaligned(id);
    write_all(out + 20, &if id == HARDWARE { older_description(true) } else { [0; 63] });
    write_all(out + 272, &older_description(false));
    S_OK
}
pub unsafe extern "win64" fn EnumZBufferFormats(_this: O, _kind: usize, function: usize, context: usize) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    tell_formats(&[D16, D24X8, D24S8, D32], function, context);
    S_OK
}
unsafe fn tell_formats(all: &[u32], function: usize, context: usize) {
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize) -> i32>(function);
    for format in all {
        let description = pixels::description(*format).to_vec();
        if f(description.as_ptr() as usize, context) == 0 {
            break;
        }
    }
}
pub unsafe extern "win64" fn EvictManagedTextures(_this: O) -> Hresult {
    S_OK
}
unsafe fn hand_out<T: Class>(object: Ref<T>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    object.give_to(out);
    S_OK
}
pub unsafe extern "win64" fn CreateLight(_this: O, out: *mut usize, _outer: usize) -> Hresult {
    hand_out(LightObject::new(), out)
}
pub unsafe extern "win64" fn CreateMaterial<const NEW: bool>(this: O, out: *mut usize, _outer: usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    MaterialObject::new(&this.object()).give_as(MaterialObject::id(NEW), out);
    S_OK
}
pub unsafe extern "win64" fn CreateViewport(this: O, out: *mut usize, _outer: usize) -> Hresult {
    hand_out(Viewport::new(&this.object()), out)
}
unsafe fn create_device(this: O, surface: This<Surface>, out: *mut usize, version: u32) -> Hresult {
    let Some(surface) = surface.get().filter(|_| !out.is_null()) else { return INVALID_PARAMETERS };
    *out = 0;
    match Scene::new(&this.object(), &surface, version) {
        Ok(scene) => {
            scene.give_as(Scene::id(version), out);
            S_OK
        }
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn CreateDevice2(this: O, _kind: usize, surface: This<Surface>, out: *mut usize) -> Hresult {
    create_device(this, surface, out, 2)
}
pub unsafe extern "win64" fn CreateDevice3(this: O, _kind: usize, surface: This<Surface>, out: *mut usize, _outer: usize) -> Hresult {
    create_device(this, surface, out, 3)
}
pub unsafe extern "win64" fn CreateDevice7(this: O, _kind: usize, surface: This<Surface>, out: *mut usize) -> Hresult {
    create_device(this, surface, out, 7)
}
/// The first version has no function for new devices: programs ask the surface for an interface.
pub unsafe fn from_surface(surface: &Ref<Surface>, id: &Guid, out: *mut usize) -> Option<Hresult> {
    if ![RAMP, SOFTWARE, SOFTWARE_MMX, HARDWARE, DEVICE1].contains(id) {
        return None;
    }
    Some(match Scene::new(&surface.owner, surface, 1) {
        Ok(scene) => {
            scene.give_as(&DEVICE1, out);
            S_OK
        }
        Err(e) => e,
    })
}

// --- Vertex buffers ---

pub struct Vertices {
    fvf: u32,
    stride: u32,
    count: u32,
    caps: u32,
    /// Only the program and we when something is drawn use it.
    memory: Mutex<Vec<u64>>,
}
impl Class for Vertices {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Vertices, "IDirect3DVertexBuffer";
            [VERTEX_BUFFER] { LockVertices UnlockVertices ProcessVertices GetVertexBufferDesc OptimizeVertices }
            [VERTEX_BUFFER7] {
                LockVertices UnlockVertices ProcessVertices GetVertexBufferDesc OptimizeVertices ProcessVerticesStrided
            }
        )
    }
}
impl Vertices {
    fn address(&self) -> usize {
        self.memory.lock().unwrap().as_ptr() as usize
    }
    /// The vertices from one on. None if there are fewer.
    unsafe fn bytes(&self, first: u32, count: u32) -> Option<&[u8]> {
        let end = first.checked_add(count)?;
        let at = self.address() + first as usize * self.stride as usize;
        (end <= self.count).then(|| std::slice::from_raw_parts(at as *const u8, count as usize * self.stride as usize))
    }
}
/// D3DVERTEXBUFFERDESC: its size, what the buffer is for, the contents of a vertex, and how many there are.
unsafe fn create_vertices(desc: usize, out: *mut usize, id: &Guid) -> Hresult {
    if desc == 0 || out.is_null() {
        return INVALID_PARAMETERS;
    }
    let (caps, fvf, count) = (get(desc, 4), get(desc, 8), get(desc, 12));
    let stride = elements_of(fvf).1;
    if stride == 0 || !(1..=65536).contains(&count) {
        return INVALID_PARAMETERS;
    }
    let memory = vec![0; (stride as usize * count as usize).div_ceil(8) + 1];
    Ref::new(Vertices { fvf, stride, count, caps, memory: Mutex::new(memory) }).give_as(id, out);
    S_OK
}
pub unsafe extern "win64" fn CreateVertexBuffer3(_this: O, desc: usize, out: *mut usize, _flags: u32, _outer: usize) -> Hresult {
    create_vertices(desc, out, &VERTEX_BUFFER)
}
pub unsafe extern "win64" fn CreateVertexBuffer7(_this: O, desc: usize, out: *mut usize, _flags: u32) -> Hresult {
    create_vertices(desc, out, &VERTEX_BUFFER7)
}
unsafe extern "win64" fn LockVertices(this: This<Vertices>, _flags: u32, out: *mut usize, size: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.address();
    if !size.is_null() {
        *size = this.stride * this.count;
    }
    S_OK
}
unsafe extern "win64" fn UnlockVertices(_this: This<Vertices>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetVertexBufferDesc(this: This<Vertices>, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write_all(out, &[16, this.caps, this.fvf, this.count]);
    S_OK
}
unsafe extern "win64" fn OptimizeVertices(_this: This<Vertices>, _device: usize, _flags: u32) -> Hresult {
    S_OK
}
/// A flag of the operation, D3DVOP.
const WITH_LIGHTS: u32 = 0x400;
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ProcessVertices(
    this: This<Vertices>, operation: u32, to: u32, count: u32, from: This<Vertices>, first: u32, scene: This<Scene>, _flags: u32,
) -> Hresult {
    let (Some(from), Some(scene)) = (from.get(), scene.get()) else { return INVALID_PARAMETERS };
    let (Some(source), Some(_)) = (from.bytes(first, count), this.bytes(to, count)) else { return INVALID_PARAMETERS };
    let target = this.address() + to as usize * this.stride as usize;
    scene.process(source, from.fvf, target, this.fvf, count as usize, operation & WITH_LIGHTS != 0)
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ProcessVerticesStrided(
    this: This<Vertices>, operation: u32, to: u32, count: u32, data: usize, fvf: u32, scene: This<Scene>, _flags: u32,
) -> Hresult {
    let Some(scene) = scene.get().filter(|_| data != 0 && this.bytes(to, count).is_some()) else { return INVALID_PARAMETERS };
    let target = this.address() + to as usize * this.stride as usize;
    scene.process(&gathered(data, fvf, count as usize), fvf, target, this.fvf, count as usize, operation & WITH_LIGHTS != 0)
}
/// Vertices whose parts are in several places, D3DDRAWPRIMITIVESTRIDEDDATA, one after another.
unsafe fn gathered(data: usize, fvf: u32, count: usize) -> Vec<u8> {
    use crate::d3d9::shader::usage;
    let (elements, stride) = elements_of(fvf);
    let mut all = vec![0; stride as usize * count];
    let entry = if narrow::is_on() { 8 } else { 16 };
    for (i, e) in elements.iter().enumerate() {
        let number = match u32::from(e.usage) {
            usage::NORMAL => 1,
            usage::COLOR => 2 + usize::from(e.index),
            usage::TEXCOORD => 4 + usize::from(e.index),
            usage::POSITION | usage::POSITION_T | usage::BLEND_WEIGHT | usage::BLEND_INDICES => 0,
            _ => continue,
        };
        let (from, step) = (get_address(data, number * entry), get(data, number * entry + entry / 2) as usize);
        if from == 0 {
            continue;
        }
        // Weights follow the position in the same place.
        let offset = if number == 0 { usize::from(e.offset) } else { 0 };
        let end = elements.get(i + 1).map_or(stride as usize, |e| usize::from(e.offset));
        let len = end - usize::from(e.offset);
        for (n, vertex) in all.chunks_exact_mut(stride as usize).enumerate() {
            let from = (from + n * step + offset) as *const u8;
            std::ptr::copy_nonoverlapping(from, vertex[usize::from(e.offset)..].as_mut_ptr(), len);
        }
    }
    all
}

// --- The device ---

pub struct Scene {
    pub owner: Ref<DirectDraw>,
    pub engine: Ref<Device>,
    /// The version of Direct3D that it was made with.
    pub version: u32,
    state: Mutex<State>,
}
pub struct State {
    target: Ref<Surface>,
    textures: [Option<Ref<Surface>>; 8],
    /// Blocks of settings, with the textures that belong to them.
    blocks: Vec<Option<Block>>,
    recording: Option<Vec<(usize, Option<Ref<Surface>>)>>,
    /// The part of the target, and the matrix that fits old viewports to it.
    viewport: ([u32; 4], [f32; 2]),
    volume: Matrix,
    projection: Matrix,
    pub viewports: Vec<Ref<Viewport>>,
    pub current: Option<Ref<Viewport>>,
    /// D3DLIGHTSTATETYPE
    lights: [u32; 9],
    /// How the older versions combine a texture with the colours, unless the program sets the stages.
    blend: Option<u32>,
    /// Between `Begin` and `End`.
    begun: Option<Begun>,
    /// What `Pick` has found.
    picked: Vec<[u32; 3]>,
}
struct Block {
    settings: Ref<StateBlock>,
    textures: Vec<(usize, Option<Ref<Surface>>)>,
}
struct Begun {
    primitive: u32,
    fvf: u32,
    vertices: Vec<u8>,
    indices: Option<Vec<u16>>,
}
mod light_state {
    pub const MATERIAL: usize = 1;
    pub const AMBIENT: usize = 2;
    pub const FOG_MODE: usize = 4;
    pub const FOG_DENSITY: usize = 7;
    pub const COLOR_VERTEX: usize = 8;
}
/// Render states that Direct3D 8 does not have any more.
mod old {
    pub const TEXTURE: u32 = 1;
    pub const ADDRESS: u32 = 3;
    pub const MAG_FILTER: u32 = 17;
    pub const MIN_FILTER: u32 = 18;
    pub const BLEND: u32 = 21;
    pub const COLOR_KEY: u32 = 41;
    pub const BORDER: u32 = 43;
    pub const ADDRESS_U: u32 = 44;
    pub const ADDRESS_V: u32 = 45;
    pub const LOD_BIAS: u32 = 46;
    pub const ANISOTROPY: u32 = 49;
    pub const WRAP_0: u32 = 128;
}
/// Each of these stands for a structure of the first versions: D3DVERTEX, D3DLVERTEX and D3DTLVERTEX.
pub fn contents_of(kind: u32) -> Option<u32> {
    [0x112, 0x1e2, 0x1c4].get((kind as usize).checked_sub(1)?).copied()
}
/// How many lines, triangles or points some vertices make.
fn count_of(primitive: u32, vertices: u32) -> u32 {
    match primitive {
        1 => vertices,
        2 => vertices / 2,
        3 => vertices.saturating_sub(1),
        4 => vertices / 3,
        5 | 6 => vertices.saturating_sub(2),
        _ => 0,
    }
}

impl Class for Scene {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Scene, "IDirect3DDevice";
            [DEVICE7] {
                GetCaps7 (EnumTextureFormats::<true>) BeginScene EndScene (GetDirect3D::<7>) SetRenderTarget
                (GetRenderTarget::<true>) Clear SetTransform GetTransform SetViewport MultiplyTransform GetViewport SetMaterial
                GetMaterial SetLight GetLight SetRenderState GetRenderState BeginStateBlock EndStateBlock PreLoadTexture
                (DrawPrimitive::<true>) (DrawIndexedPrimitive::<true>) SetClipStatus GetClipStatus DrawPrimitiveStrided
                DrawIndexedPrimitiveStrided DrawPrimitiveVB DrawIndexedPrimitiveVB7 ComputeSphereVisibility
                (GetTexture::<true>) SetTexture GetTextureStageState SetTextureStageState ValidateDevice ApplyStateBlock
                CaptureStateBlock DeleteStateBlock CreateStateBlock LoadTexture LightEnable GetLightEnable SetClipPlane
                GetClipPlane GetInfo
            }
            [DEVICE3] {
                GetCaps3 GetStats AddViewport DeleteViewport NextViewport (EnumTextureFormats::<true>) BeginScene EndScene
                (GetDirect3D::<3>) SetCurrentViewport GetCurrentViewport SetRenderTarget (GetRenderTarget::<true>)
                (Begin::<true>) (BeginIndexed::<true>) Vertex Index End GetRenderState SetRenderState GetLightState SetLightState
                SetTransform GetTransform MultiplyTransform (DrawPrimitive::<true>) (DrawIndexedPrimitive::<true>)
                SetClipStatus GetClipStatus DrawPrimitiveStrided DrawIndexedPrimitiveStrided DrawPrimitiveVB
                DrawIndexedPrimitiveVB ComputeSphereVisibility (GetTexture::<false>) SetTexture GetTextureStageState
                SetTextureStageState ValidateDevice
            }
            [DEVICE2] {
                GetCaps3 SwapTextureHandles GetStats AddViewport DeleteViewport NextViewport (EnumTextureFormats::<false>)
                BeginScene EndScene (GetDirect3D::<2>) SetCurrentViewport GetCurrentViewport SetRenderTarget
                (GetRenderTarget::<false>) (Begin::<false>) (BeginIndexed::<false>) Vertex Index End GetRenderState SetRenderState
                GetLightState SetLightState SetTransform GetTransform MultiplyTransform (DrawPrimitive::<false>)
                (DrawIndexedPrimitive::<false>) SetClipStatus GetClipStatus
            }
            [DEVICE1] {
                InitializeDevice GetCaps3 SwapTextureHandles CreateExecuteBuffer GetStats Execute AddViewport DeleteViewport
                NextViewport Pick GetPickRecords (EnumTextureFormats::<false>) CreateMatrix SetMatrix GetMatrix DeleteMatrix
                BeginScene EndScene (GetDirect3D::<1>)
            }
        )
    }
}
impl Scene {
    fn id(version: u32) -> &'static Guid {
        match version {
            1 => &DEVICE1,
            2 => &DEVICE2,
            3 => &DEVICE3,
            _ => &DEVICE7,
        }
    }
    fn new(owner: &Ref<DirectDraw>, target: &Ref<Surface>, version: u32) -> Result<Ref<Scene>, Hresult> {
        const NO_TARGET: Hresult = error(699);
        const NO_CARD: Hresult = error(170);
        if target.caps[0] & caps::TARGET == 0 && version > 1 {
            return Err(NO_TARGET);
        }
        if !target.can_be_drawn() {
            return Err(error(145));
        }
        let engine = owner.engine().ok_or(NO_CARD)?;
        {
            let mut inner = engine.lock();
            inner.now = Settings::new(true, target.depth().is_some(), target.width, target.height);
            (inner.targets, inner.depth, inner.keys) = (Default::default(), None, Default::default());
            inner.recording = None;
            inner.dirty = dirty::ALL;
        }
        let scene = Ref::new(Scene {
            owner: owner.clone(), engine, version,
            state: Mutex::new(State {
                target: target.clone(), textures: Default::default(), blocks: Vec::new(), recording: None,
                viewport: ([0, 0, target.width, target.height], [0.0, 1.0]), volume: IDENTITY, projection: IDENTITY,
                viewports: Vec::new(), current: None, lights: [0; 9], blend: (version < 3).then_some(2), begun: None,
                picked: Vec::new(),
            }),
        });
        if version < 7 {
            scene.engine.set_render(rs::SPECULAR as u32, 1);
            scene.engine.set_render(rs::NORMALIZE as u32, 1);
        }
        if version == 1 {
            // There was no switch for it yet.
            scene.engine.set_render(old::COLOR_KEY, 1);
        }
        Ok(scene)
    }
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    // --- Settings ---

    pub fn render_state(&self, state: u32) -> u32 {
        match state {
            old::TEXTURE => self.state().textures[0].as_ref().map_or(0, |t| t.number()),
            old::BLEND => self.state().blend.unwrap_or(2),
            _ => self.engine.now(|s| s.render.get(state as usize).copied().unwrap_or(0)),
        }
    }
    pub fn set_render_state(&self, state: u32, value: u32) {
        const LINEAR: u32 = 2;
        match state {
            old::TEXTURE => {
                let texture = match self.owner.handle(value) {
                    Some(Handle::Texture(t)) => Some(t),
                    _ => None,
                };
                self.set_texture(0, texture);
                return;
            }
            old::BLEND => {
                self.state().blend = Some(value);
                return;
            }
            old::ADDRESS => {
                self.engine.set_sampler(0, 1, value);
                self.engine.set_sampler(0, 2, value);
            }
            old::ADDRESS_U | old::ADDRESS_V => self.engine.set_sampler(0, state - old::ADDRESS_U + 1, value),
            old::BORDER => self.engine.set_sampler(0, settings::sampler::BORDER as u32, value),
            old::LOD_BIAS => self.engine.set_sampler(0, settings::sampler::BIAS as u32, value),
            old::ANISOTROPY => self.engine.set_sampler(0, settings::sampler::ANISOTROPY as u32, value),
            old::MAG_FILTER => self.engine.set_sampler(0, settings::sampler::MAG_FILTER as u32, value.clamp(1, LINEAR)),
            old::MIN_FILTER => {
                // The filter inside of a level, and the one between them: nearest, linear, and both with each kind of levels.
                let (inside, between) = match value {
                    2 => (2, 0),
                    3 => (1, 1),
                    4 => (2, 1),
                    5 => (1, 2),
                    6 => (2, 2),
                    _ => (1, 0),
                };
                self.engine.set_sampler(0, settings::sampler::MIN_FILTER as u32, inside);
                self.engine.set_sampler(0, settings::sampler::MIP_FILTER as u32, between);
            }
            _ => {}
        }
        // Programs may ask for the value later. The device of Direct3D 8 ignores numbers that it does not know.
        if state < old::WRAP_0 + 32 {
            self.engine.set_render(state, value);
        }
    }
    fn set_texture(&self, stage: usize, texture: Option<Ref<Surface>>) {
        let mut state = self.state();
        let old = match &mut state.recording {
            Some(list) => {
                list.push((stage, texture));
                None
            }
            None => std::mem::replace(&mut state.textures[stage], texture),
        };
        drop(state);
        drop(old);
    }
    pub fn set_transform(&self, which: u32, change: impl FnOnce(Matrix) -> Matrix) {
        // Numbers of the older versions: the world is the first one.
        const OLD_WORLDS: std::ops::RangeInclusive<u32> = 4..=6;
        let which = match which {
            1 => WORLD,
            n if OLD_WORLDS.contains(&n) => WORLD + n - 3,
            n => n,
        };
        if which == PROJECTION {
            let all = {
                let mut state = self.state();
                state.projection = change(state.projection);
                multiply(&state.projection, &state.volume)
            };
            return self.engine.set_transform(PROJECTION, |_| all);
        }
        self.engine.set_transform(which, change);
    }
    pub fn transform(&self, which: u32) -> Matrix {
        match which {
            PROJECTION => self.state().projection,
            1 => self.engine.now(|s| s.transform(WORLD)),
            n @ 4..=6 => self.engine.now(|s| s.transform(WORLD + n - 3)),
            n => self.engine.now(|s| s.transform(n)),
        }
    }
    /// Chooses the part of the target, and what the older versions do after the projection.
    pub fn set_view(&self, part: [u32; 4], depths: [f32; 2], volume: Matrix) {
        let all = {
            let mut state = self.state();
            (state.viewport, state.volume) = ((part, depths), volume);
            multiply(&state.projection, &volume)
        };
        self.engine.set_transform(PROJECTION, |_| all);
        self.give_viewport();
    }
    fn give_viewport(&self) {
        let ([x, y, width, height], [least, most]) = self.state().viewport;
        let v = settings::Viewport { x, y, width, height, least, most };
        if self.engine.now(|s| s.viewport) != v {
            self.engine.set(Key::Viewport, dirty::VIEWPORT | dirty::STATE | dirty::VERTEX_CONSTANTS, |s| s.viewport = v);
        }
    }
    pub fn set_light_state(&self, state: u32, value: u32) {
        let n = state as usize;
        if n >= 9 {
            return;
        }
        self.state().lights[n] = value;
        match n {
            light_state::MATERIAL => self.use_material(value),
            light_state::AMBIENT => self.engine.set_render(rs::AMBIENT as u32, value),
            light_state::FOG_MODE => self.engine.set_render(rs::FOG_VERTEX as u32, value),
            light_state::COLOR_VERTEX => self.engine.set_render(rs::COLOR_VERTEX as u32, value),
            5..=light_state::FOG_DENSITY => self.engine.set_render(rs::FOG_START as u32 + state - 5, value),
            _ => {}
        }
    }
    fn use_material(&self, number: u32) {
        if let Some(Handle::Material(m)) = self.owner.handle(number) {
            let (colors, texture) = m.values();
            self.engine.set(Key::Material, dirty::VERTEX_CONSTANTS, |s| s.material = colors);
            if let Some(Handle::Texture(t)) = self.owner.handle(texture) {
                self.set_texture(0, Some(t));
            }
        }
    }
    /// The program may have changed its material and its lights since it chose them.
    fn refresh_lights(&self) {
        let (number, viewport) = {
            let state = self.state();
            (state.lights[light_state::MATERIAL], state.current.clone())
        };
        if let Some(Handle::Material(m)) = self.owner.handle(number) {
            let colors = m.values().0;
            if self.engine.now(|s| s.material) != colors {
                self.engine.set(Key::Material, dirty::VERTEX_CONSTANTS, |s| s.material = colors);
            }
        }
        if let Some(viewport) = viewport {
            viewport.give_lights(self);
        }
    }

    // --- Drawing ---

    /// Brings the target, its depth buffer and the textures to the graphics card.
    fn prepare(&self) -> Option<()> {
        let (target, textures, blend) = {
            let state = self.state();
            (state.target.clone(), state.textures.clone(), state.blend)
        };
        let depth = target.depth().filter(|d| d.width >= target.width && d.height >= target.height);
        let (to, depth_to) = (target.for_drawing()?, depth.as_ref().and_then(|d| d.for_drawing()));
        let (is_new, is_new_depth) = {
            let inner = self.engine.lock();
            let is = |old: &Option<crate::d3d9::draw::Target>, new: Option<&crate::d3d9::draw::Target>| match (old, new) {
                (Some(a), Some(b)) => a.texture == b.texture && a.sub == b.sub,
                (None, None) => true,
                _ => false,
            };
            (!is(&inner.targets[0], Some(&to)), !is(&inner.depth, depth_to.as_ref()))
        };
        if is_new {
            self.engine.set_target(0, Some(to));
            self.give_viewport();
        }
        if is_new_depth {
            self.engine.set_depth(depth_to);
        }
        let uses_key = self.engine.now(|s| s.render[old::COLOR_KEY as usize]) != 0;
        let mut keys = [ColorKey::None; 8];
        for (i, surface) in textures.iter().enumerate() {
            let key = surface.as_ref().and_then(|s| s.source_key()).filter(|_| uses_key);
            let texture = surface.as_ref().and_then(|s| s.for_reading(key));
            if let (Some(_), Some(surface)) = (key, surface) {
                keys[i] = if pixels::has_alpha(surface.format) { ColorKey::WithAlpha } else { ColorKey::Opaque };
            }
            self.engine.set_texture(i, texture);
        }
        {
            let mut inner = self.engine.lock();
            if inner.keys != keys {
                inner.keys = keys;
                inner.dirty |= dirty::SHADERS;
            }
        }
        if let Some(blend) = blend {
            self.combine(blend, textures[0].as_ref());
        }
        Some(())
    }
    /// The first stage as the older versions describe it with one number, D3DTEXTUREBLEND.
    fn combine(&self, blend: u32, texture: Option<&Ref<Surface>>) {
        const SELECT_1: u32 = 2;
        const SELECT_2: u32 = 3;
        const MODULATE: u32 = 4;
        const ADD: u32 = 7;
        const BLEND_BY_TEXTURE: u32 = 13;
        let has_alpha = texture.is_some_and(|t| pixels::has_alpha(t.format));
        let (color, alpha) = match blend {
            _ if texture.is_none() => (SELECT_2, SELECT_2),
            1 | 7 => (SELECT_1, SELECT_1),
            3 => (BLEND_BY_TEXTURE, SELECT_2),
            4 => (MODULATE, MODULATE),
            8 => (ADD, SELECT_2),
            _ => (MODULATE, if has_alpha { SELECT_1 } else { SELECT_2 }),
        };
        let first = [
            (tss::COLOR_OPERATION, color), (tss::COLOR_1, 2), (tss::COLOR_2, 0), (tss::ALPHA_OPERATION, alpha), (tss::ALPHA_1, 2),
            (tss::ALPHA_2, 0),
        ];
        first.into_iter().for_each(|(state, value)| self.engine.set_stage(0, state as u32, value));
    }
    fn drawn(&self) {
        let target = self.state().target.clone();
        target.drawn([0, 0, target.width as i32, target.height as i32]);
        if let Some(depth) = target.depth() {
            depth.drawn([0; 4]);
        }
    }
    pub fn clear(&self, rects: &[[i32; 4]], flags: u32, color: u32, depth: f32, stencil: u32) -> Hresult {
        const NEEDS_DEPTH: u32 = 2 | 4;
        if self.prepare().is_none() {
            return E_FAIL;
        }
        let has_depth = self.engine.lock().depth.is_some();
        let flags = if has_depth { flags } else { flags & !NEEDS_DEPTH };
        let result = unsafe { self.engine.clear(rects.len() as u32, rects.as_ptr(), flags, color, depth, stencil) };
        self.drawn();
        result
    }
    pub fn copy_background_depth(&self, from: &Ref<Surface>) {
        let depth = self.state().target.depth();
        if depth.is_some_and(|to| to.copy_depth(from).is_none()) {
            once("a background depth must have the size and the format of the depth buffer".into());
        }
    }
    /// Draws vertices from the memory of the program. Without `indices` one after another.
    pub fn draw(&self, primitive: u32, fvf: u32, vertices: &[u8], indices: Option<&[u16]>, flags: u32) -> Hresult {
        const NOT_LIT: u32 = 0x10;
        const NORMAL: u32 = 0x10;
        let stride = elements_of(fvf).1;
        let number = indices.map_or(vertices.len() / stride.max(1) as usize, <[u16]>::len) as u32;
        let count = count_of(primitive, number);
        if stride == 0 || count == 0 {
            return if stride == 0 { INVALID_PARAMETERS } else { S_OK };
        }
        let _pool = Pool::new();
        if self.prepare().is_none() {
            return E_FAIL;
        }
        let engine = &self.engine;
        if self.version < 7 {
            // There was no switch for it, but vertices with a normal and a material are lit.
            let has_material = self.state().lights[light_state::MATERIAL] != 0;
            let is_lit = fvf & NORMAL != 0 && flags & NOT_LIT == 0 && has_material;
            engine.set_render(rs::LIGHTING as u32, is_lit as u32);
            if is_lit {
                self.refresh_lights();
            }
        }
        self.set_contents(fvf);
        let vertex_count = (vertices.len() / stride as usize) as u32;
        let result = unsafe {
            match indices {
                Some(list) => {
                    let list = list.as_ptr() as *const u8;
                    engine.draw_given_indexed(primitive, 0, vertex_count, count, list, INDEX16, vertices.as_ptr(), stride)
                }
                None => engine.draw_given(primitive, count, vertices.as_ptr(), stride),
            }
        };
        self.drawn();
        result
    }
    /// Where vertices end up on the target: pixels, the depth, and 1 / w.
    pub fn place(&self, [x, y, z]: [f32; 3]) -> ([f32; 4], [f32; 4]) {
        let (view, all) = {
            let state = self.state();
            (state.viewport, multiply(&state.projection, &state.volume))
        };
        let m = self.engine.now(|s| multiply(&multiply(&s.transform(WORLD), &s.transform(VIEW)), &all));
        let h: [f32; 4] = std::array::from_fn(|c| x * m[0][c] + y * m[1][c] + z * m[2][c] + m[3][c]);
        let over = if h[3] == 0.0 { 1.0 } else { 1.0 / h[3] };
        let ([left, top, width, height], [least, most]) = view;
        let screen = [
            left as f32 + (h[0] * over + 1.0) * width as f32 / 2.0, top as f32 + (1.0 - h[1] * over) * height as f32 / 2.0,
            least + h[2] * over * (most - least), over,
        ];
        (screen, h)
    }
    /// Writes vertices that are in their place on the target already, and maybe lit. Other parts are copied.
    pub unsafe fn process(&self, from: &[u8], fvf: u32, to: usize, to_fvf: u32, count: usize, is_lit: bool) -> Hresult {
        const ON_SCREEN: u32 = 4;
        const NORMAL: u32 = 0x10;
        let (stride, (elements, to_stride)) = (elements_of(fvf).1, elements_of(to_fvf));
        if fvf & 0x400e == ON_SCREEN || stride == 0 {
            return INVALID_PARAMETERS;
        }
        if count == 0 {
            return S_OK;
        }
        let engine = &self.engine;
        let is_lit = is_lit && fvf & NORMAL != 0;
        if is_lit && self.version < 7 {
            self.refresh_lights();
        }
        self.give_viewport();
        self.set_contents(fvf);
        let was_lit = engine.now(|s| s.render[rs::LIGHTING]);
        engine.set_render(rs::LIGHTING as u32, is_lit as u32);
        let (source, place) = (Source { bytes: from, stride }, Place { at: to, elements: &elements, stride: to_stride });
        let done = engine.lock().process(engine, 0, count as u32, Some(source), place, true);
        engine.set_render(rs::LIGHTING as u32, was_lit);
        if done.is_some() { S_OK } else { E_FAIL }
    }
    /// What the next vertices contain.
    fn set_contents(&self, fvf: u32) {
        if self.engine.now(|s| s.fvf != fvf || s.declaration.is_some()) {
            let dirty = dirty::SHADERS | dirty::VERTICES | dirty::VERTEX_CONSTANTS | dirty::STATE;
            self.engine.set(Key::Declaration, dirty, |s| (s.declaration, s.fvf) = (None, fvf));
        }
    }
    /// The lights and the part of the target of an old viewport.
    pub fn use_viewport(&self, viewport: &Ref<Viewport>) {
        self.state().current = Some(viewport.clone());
        viewport.apply(self);
    }
}

type D = This<Scene>;
unsafe extern "win64" fn InitializeDevice(_this: D, _object: usize, _id: usize, _desc: usize) -> Hresult {
    error(5) // it is already
}
unsafe extern "win64" fn GetCaps7(_this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write_all(out, &newer_description(&HARDWARE_FULL));
    S_OK
}
/// The structures were shorter at first, and programs say how long theirs are.
unsafe extern "win64" fn GetCaps3(_this: D, card: usize, software: usize) -> Hresult {
    for (at, desc) in [(card, older_description(true)), (software, older_description(false))].into_iter().filter(|(at, _)| *at != 0) {
        let size = get(at, 0);
        if !(172..=252).contains(&size) {
            return INVALID_PARAMETERS;
        }
        write_all(at + 4, &desc[1..size as usize / 4]);
    }
    S_OK
}
unsafe extern "win64" fn EnumTextureFormats<const NEW: bool>(_this: D, function: usize, context: usize) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    let codes = [b"DXT1", b"DXT2", b"DXT3", b"DXT4", b"DXT5"].map(code);
    let usual = [R5G6B5, X1R5G5B5, A1R5G5B5, A4R4G4B4, X8R8G8B8, A8R8G8B8, P8, L8, A8L8, V8U8];
    if NEW {
        tell_formats(&[&usual[..], &codes].concat(), function, context);
        return S_OK;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize) -> i32>(function);
    for format in &usual[..7] {
        let desc = Desc {
            has: has::CAPS | has::FORMAT, caps: [caps::TEXTURE, 0, 0, 0], format: pixels::description(*format), ..Desc::default()
        };
        if desc.lend(false, |at| f(at, context)) == 0 {
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetDirect3D<const VERSION: u32>(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    let id = match VERSION {
        1 => &DIRECT3D1,
        2 => &DIRECT3D2,
        3 => &DIRECT3D3,
        _ => &DIRECT3D7,
    };
    this.owner.give_as(id, out);
    S_OK
}
unsafe extern "win64" fn GetStats(_this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write_all(out, &[24, 0, 0, 0, 0, 0]);
    S_OK
}
unsafe extern "win64" fn GetInfo(_this: D, _kind: u32, _out: usize, _size: u32) -> Hresult {
    S_FALSE
}
unsafe extern "win64" fn ValidateDevice(_this: D, passes: *mut u32) -> Hresult {
    if !passes.is_null() {
        *passes = 1;
    }
    S_OK
}
unsafe extern "win64" fn BeginScene(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn EndScene(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetRenderTarget(this: D, surface: This<Surface>, _flags: u32) -> Hresult {
    let Some(surface) = surface.get().filter(|s| s.can_be_drawn() && !s.is_depth()) else { return INVALID_PARAMETERS };
    let part = [0, 0, surface.width, surface.height];
    let old = std::mem::replace(&mut this.state().target, surface);
    drop(old);
    if this.version == 7 {
        this.set_view(part, [0.0, 1.0], IDENTITY);
    }
    S_OK
}
unsafe extern "win64" fn GetRenderTarget<const NEW: bool>(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    let target = this.state().target.clone();
    target.give_as(surface_id(NEW), out);
    S_OK
}
unsafe extern "win64" fn Clear(this: D, count: u32, rects: usize, flags: u32, color: u32, depth: f32, stencil: u32) -> Hresult {
    let rects: Vec<_> = (0..if rects == 0 { 0 } else { count as usize }).filter_map(|i| get_rect(rects + i * 16)).collect();
    this.clear(&rects, flags, color, depth, stencil)
}

// --- Settings ---

unsafe extern "win64" fn SetTransform(this: D, which: u32, m: *const Matrix) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_PARAMETERS };
    this.set_transform(which, |_| *m);
    S_OK
}
unsafe extern "win64" fn GetTransform(this: D, which: u32, out: *mut Matrix) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.transform(which);
    S_OK
}
unsafe extern "win64" fn MultiplyTransform(this: D, which: u32, m: *const Matrix) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_PARAMETERS };
    this.set_transform(which, |old| multiply(m, &old));
    S_OK
}
unsafe extern "win64" fn SetViewport(this: D, v: usize) -> Hresult {
    if v == 0 {
        return INVALID_PARAMETERS;
    }
    this.set_view(std::array::from_fn(|i| get(v, i * 4)), [get_float(v, 16), get_float(v, 20)], IDENTITY);
    S_OK
}
unsafe extern "win64" fn GetViewport(this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    let (part, depths) = this.state().viewport;
    write_all(out, &part);
    write_all(out + 16, &depths.map(f32::to_bits));
    S_OK
}
unsafe extern "win64" fn SetMaterial(this: D, m: *const [f32; 17]) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_PARAMETERS };
    let material = std::array::from_fn(|i| std::array::from_fn(|c| if i < 4 { m[i * 4 + c] } else { m[16] }));
    this.engine.set(Key::Material, dirty::VERTEX_CONSTANTS, |s| s.material = material);
    S_OK
}
unsafe extern "win64" fn GetMaterial(this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    let m = this.engine.now(|s| s.material);
    m.as_flattened()[..17].iter().enumerate().for_each(|(i, f)| put(out, i * 4, f.to_bits()));
    S_OK
}
unsafe extern "win64" fn SetLight(this: D, n: u32, light: *const Light) -> Hresult {
    light.as_ref().map_or(INVALID_PARAMETERS, |l| this.engine.set_light(n, *l))
}
unsafe extern "win64" fn GetLight(this: D, n: u32, out: *mut Light) -> Hresult {
    match this.engine.now(|s| s.lights.get(&n).copied()) {
        Some((light, _)) if !out.is_null() => {
            out.write(light);
            S_OK
        }
        _ => INVALID_PARAMETERS,
    }
}
unsafe extern "win64" fn LightEnable(this: D, n: u32, on: i32) -> Hresult {
    this.engine.light_on(n, on != 0);
    S_OK
}
unsafe extern "win64" fn GetLightEnable(this: D, n: u32, out: *mut i32) -> Hresult {
    match this.engine.now(|s| s.lights.get(&n).copied()) {
        Some((_, on)) if !out.is_null() => {
            *out = on as i32;
            S_OK
        }
        _ => INVALID_PARAMETERS,
    }
}
unsafe extern "win64" fn SetClipPlane(this: D, n: u32, plane: *const [f32; 4]) -> Hresult {
    if n >= 6 || plane.is_null() {
        return INVALID_PARAMETERS;
    }
    let plane = *plane;
    this.engine.set(Key::Plane(n as usize), dirty::STATE, |s| s.planes[n as usize] = plane);
    S_OK
}
unsafe extern "win64" fn GetClipPlane(this: D, n: u32, out: *mut [f32; 4]) -> Hresult {
    if n >= 6 || out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.engine.now(|s| s.planes[n as usize]);
    S_OK
}
unsafe extern "win64" fn SetRenderState(this: D, state: u32, value: u32) -> Hresult {
    this.set_render_state(state, value);
    S_OK
}
unsafe extern "win64" fn GetRenderState(this: D, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.render_state(state);
    S_OK
}
unsafe extern "win64" fn SetLightState(this: D, state: u32, value: u32) -> Hresult {
    if !(1..=8).contains(&state) {
        return INVALID_PARAMETERS;
    }
    this.set_light_state(state, value);
    S_OK
}
unsafe extern "win64" fn GetLightState(this: D, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() || !(1..=8).contains(&state) {
        return INVALID_PARAMETERS;
    }
    *out = this.state().lights[state as usize];
    S_OK
}
unsafe extern "win64" fn SetClipStatus(_this: D, _status: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetClipStatus(_this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write_all(out, &[0; 8]);
    S_OK
}
unsafe extern "win64" fn ComputeSphereVisibility(
    _this: D, _centers: usize, _sizes: usize, count: u32, _flags: u32, out: usize,
) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    // Everything may be visible, so nothing gets lost.
    (0..count as usize).for_each(|i| put(out, i * 4, 0));
    S_OK
}

// --- Textures ---

unsafe extern "win64" fn GetTexture<const NEW: bool>(this: D, stage: u32, out: *mut usize) -> Hresult {
    if out.is_null() || stage >= 8 {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let texture = this.state().textures[stage as usize].clone();
    if let Some(texture) = texture {
        texture.give_as(if NEW { surface_id(true) } else { &TEXTURE2 }, out);
    }
    S_OK
}
unsafe extern "win64" fn SetTexture(this: D, stage: u32, texture: This<Surface>) -> Hresult {
    if stage >= 8 {
        return INVALID_PARAMETERS;
    }
    this.set_texture(stage as usize, texture.get());
    S_OK
}
/// The states of a stage that Direct3D 8 and 9 have for samplers. Both directions have a common one as well.
fn sampler_state(state: u32) -> Option<u32> {
    Some(match state {
        12 | 13 => 1,
        14 => 2,
        15..=21 => state - 11,
        _ => return None,
    })
}
unsafe extern "win64" fn GetTextureStageState(this: D, stage: u32, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() || stage >= 8 || state as usize >= tss::COUNT {
        return INVALID_PARAMETERS;
    }
    *out = this.engine.now(|s| match sampler_state(state) {
        Some(n) => s.samplers[stage as usize][n as usize] + (n as usize == settings::sampler::MIP_FILTER) as u32,
        None => s.stages[stage as usize][state as usize],
    });
    S_OK
}
unsafe extern "win64" fn SetTextureStageState(this: D, stage: u32, state: u32, value: u32) -> Hresult {
    const BOTH_DIRECTIONS: u32 = 12;
    const LINEAR: u32 = 2;
    let Some(n) = sampler_state(state) else {
        if stage == 0 && (1..=6).contains(&state) {
            this.state().blend = None;
        }
        this.engine.set_stage(stage, state, value);
        return S_OK;
    };
    if stage >= 8 {
        return S_OK;
    }
    let value = match n as usize {
        // No filter was 1 and not 0. Three kinds of smooth magnification have no successors.
        settings::sampler::MIP_FILTER => value.saturating_sub(1),
        settings::sampler::MAG_FILTER => value.clamp(1, LINEAR),
        _ => value,
    };
    this.engine.set_sampler(stage as usize, n, value);
    if state == BOTH_DIRECTIONS {
        this.engine.set_sampler(stage as usize, 2, value);
    }
    S_OK
}
unsafe extern "win64" fn PreLoadTexture(_this: D, _surface: usize) -> Hresult {
    S_OK
}
/// Copies all levels, or a part of each.
unsafe extern "win64" fn LoadTexture(
    _this: D, to: This<Surface>, place: *const [i32; 2], from: This<Surface>, part: usize, _flags: u32,
) -> Hresult {
    let (Some(to), Some(from)) = (to.get(), from.get()) else { return INVALID_PARAMETERS };
    if !place.is_null() || part != 0 {
        once("IDirect3DDevice7::Load always copies whole textures".into());
    }
    to.load(&from);
    S_OK
}
unsafe extern "win64" fn SwapTextureHandles(this: D, a: This<Surface>, b: This<Surface>) -> Hresult {
    let (Some(a), Some(b)) = (a.get(), b.get()) else { return INVALID_PARAMETERS };
    a.swap_number(&b);
    let _ = this;
    S_OK
}

// --- Blocks of settings ---

fn add_block(scene: &Scene, block: Block) -> u32 {
    let blocks = &mut scene.state().blocks;
    let free = blocks.iter().position(Option::is_none).unwrap_or_else(|| {
        blocks.push(None);
        blocks.len() - 1
    });
    blocks[free] = Some(block);
    free as u32 + 1
}
const INVALID_BLOCK: Hresult = error(2110);
unsafe extern "win64" fn BeginStateBlock(this: D) -> Hresult {
    if this.engine.begin_block() != S_OK {
        return INVALID_BLOCK;
    }
    this.state().recording = Some(Vec::new());
    S_OK
}
unsafe extern "win64" fn EndStateBlock(this: D, out: *mut u32) -> Hresult {
    let textures = this.state().recording.take();
    let (Some(settings), Some(textures)) = (this.engine.end_block(), textures) else { return INVALID_BLOCK };
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = add_block(&this, Block { settings, textures });
    S_OK
}
unsafe extern "win64" fn CreateStateBlock(this: D, kind: u32, out: *mut u32) -> Hresult {
    const ALL: u32 = 1;
    let Some(settings) = this.engine.new_block(kind).filter(|_| !out.is_null()) else { return INVALID_PARAMETERS };
    let textures = if kind == ALL { this.state().textures.iter().cloned().enumerate().collect() } else { Vec::new() };
    *out = add_block(&this, Block { settings, textures });
    S_OK
}
unsafe extern "win64" fn ApplyStateBlock(this: D, number: u32) -> Hresult {
    let found = {
        let state = this.state();
        let block = (number as usize).checked_sub(1).and_then(|n| state.blocks.get(n)?.as_ref());
        block.map(|b| (b.settings.clone(), b.textures.clone()))
    };
    let Some((settings, textures)) = found else { return INVALID_BLOCK };
    settings.apply();
    // Its viewport and its projection count from now on.
    let (v, projection) = this.engine.now(|s| (s.viewport, s.transform(PROJECTION)));
    {
        let mut state = this.state();
        state.viewport = ([v.x, v.y, v.width, v.height], [v.least, v.most]);
        state.projection = projection;
    }
    textures.into_iter().for_each(|(stage, t)| this.set_texture(stage, t));
    S_OK
}
unsafe extern "win64" fn CaptureStateBlock(this: D, number: u32) -> Hresult {
    let mut state = this.state();
    let state = &mut *state;
    let Some(block) = (number as usize).checked_sub(1).and_then(|n| state.blocks.get_mut(n)?.as_mut()) else { return INVALID_BLOCK };
    block.settings.capture();
    block.textures.iter_mut().for_each(|(stage, t)| *t = state.textures[*stage].clone());
    S_OK
}
unsafe extern "win64" fn DeleteStateBlock(this: D, number: u32) -> Hresult {
    let removed = (number as usize).checked_sub(1).and_then(|n| this.state().blocks.get_mut(n)?.take());
    if removed.is_some() { S_OK } else { INVALID_BLOCK }
}

// --- Drawing ---

/// Programs of the first versions name a structure, and later ones describe what vertices contain.
fn contents<const NEW: bool>(kind: u32) -> Option<u32> {
    if NEW { Some(kind) } else { contents_of(kind) }
}
unsafe fn slice<'a, T>(at: usize, count: u32) -> Option<&'a [T]> {
    (at != 0).then(|| std::slice::from_raw_parts(at as *const T, count as usize))
}
unsafe extern "win64" fn DrawPrimitive<const NEW: bool>(
    this: D, primitive: u32, kind: u32, vertices: usize, count: u32, flags: u32,
) -> Hresult {
    let Some(fvf) = contents::<NEW>(kind) else { return INVALID_PARAMETERS };
    let Some(bytes) = slice(vertices, count * elements_of(fvf).1) else { return INVALID_PARAMETERS };
    this.draw(primitive, fvf, bytes, None, flags)
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn DrawIndexedPrimitive<const NEW: bool>(
    this: D, primitive: u32, kind: u32, vertices: usize, count: u32, indices: usize, number: u32, flags: u32,
) -> Hresult {
    let Some(fvf) = contents::<NEW>(kind) else { return INVALID_PARAMETERS };
    let (Some(bytes), Some(list)) = (slice(vertices, count * elements_of(fvf).1), slice(indices, number)) else {
        return INVALID_PARAMETERS;
    };
    this.draw(primitive, fvf, bytes, Some(list), flags)
}
unsafe extern "win64" fn DrawPrimitiveStrided(this: D, primitive: u32, fvf: u32, data: usize, count: u32, flags: u32) -> Hresult {
    if data == 0 {
        return INVALID_PARAMETERS;
    }
    this.draw(primitive, fvf, &gathered(data, fvf, count as usize), None, flags)
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn DrawIndexedPrimitiveStrided(
    this: D, primitive: u32, fvf: u32, data: usize, count: u32, indices: usize, number: u32, flags: u32,
) -> Hresult {
    let Some(list) = slice(indices, number).filter(|_| data != 0) else { return INVALID_PARAMETERS };
    this.draw(primitive, fvf, &gathered(data, fvf, count as usize), Some(list), flags)
}
unsafe extern "win64" fn DrawPrimitiveVB(this: D, primitive: u32, buffer: This<Vertices>, first: u32, count: u32, flags: u32) -> Hresult {
    let Some(buffer) = buffer.get() else { return INVALID_PARAMETERS };
    match buffer.bytes(first, count) {
        Some(bytes) => this.draw(primitive, buffer.fvf, bytes, None, flags),
        None => INVALID_PARAMETERS,
    }
}
unsafe extern "win64" fn DrawIndexedPrimitiveVB(
    this: D, primitive: u32, buffer: This<Vertices>, indices: usize, number: u32, flags: u32,
) -> Hresult {
    let count = buffer.get().map_or(0, |b| b.count);
    DrawIndexedPrimitiveVB7(this, primitive, buffer, 0, count, indices, number, flags)
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn DrawIndexedPrimitiveVB7(
    this: D, primitive: u32, buffer: This<Vertices>, first: u32, count: u32, indices: usize, number: u32, flags: u32,
) -> Hresult {
    let (Some(buffer), Some(list)) = (buffer.get(), slice::<u16>(indices, number)) else { return INVALID_PARAMETERS };
    // Only what the indices reach goes to the graphics card.
    let used = list.iter().max().map_or(0, |n| u32::from(*n) + 1).min(count.max(1));
    match buffer.bytes(first, used.min(buffer.count.saturating_sub(first))) {
        Some(bytes) => this.draw(primitive, buffer.fvf, bytes, Some(list), flags),
        None => INVALID_PARAMETERS,
    }
}
const NOT_BEGUN: Hresult = error(2102);
unsafe extern "win64" fn Begin<const NEW: bool>(this: D, primitive: u32, kind: u32, _flags: u32) -> Hresult {
    let Some(fvf) = contents::<NEW>(kind) else { return INVALID_PARAMETERS };
    this.state().begun = Some(Begun { primitive, fvf, vertices: Vec::new(), indices: None });
    S_OK
}
unsafe extern "win64" fn BeginIndexed<const NEW: bool>(
    this: D, primitive: u32, kind: u32, vertices: usize, count: u32, _flags: u32,
) -> Hresult {
    let Some(fvf) = contents::<NEW>(kind) else { return INVALID_PARAMETERS };
    let Some(bytes) = slice::<u8>(vertices, count * elements_of(fvf).1) else { return INVALID_PARAMETERS };
    this.state().begun = Some(Begun { primitive, fvf, vertices: bytes.to_vec(), indices: Some(Vec::new()) });
    S_OK
}
unsafe extern "win64" fn Vertex(this: D, vertex: usize) -> Hresult {
    let mut state = this.state();
    let Some(begun) = &mut state.begun else { return NOT_BEGUN };
    let Some(bytes) = slice::<u8>(vertex, elements_of(begun.fvf).1) else { return INVALID_PARAMETERS };
    begun.vertices.extend(bytes);
    S_OK
}
unsafe extern "win64" fn Index(this: D, index: u32) -> Hresult {
    match &mut this.state().begun {
        Some(Begun { indices: Some(list), .. }) => {
            list.push(index as u16);
            S_OK
        }
        _ => NOT_BEGUN,
    }
}
unsafe extern "win64" fn End(this: D, flags: u32) -> Hresult {
    let Some(b) = this.state().begun.take() else { return NOT_BEGUN };
    this.draw(b.primitive, b.fvf, &b.vertices, b.indices.as_deref(), flags)
}

// --- Viewports ---

unsafe extern "win64" fn AddViewport(this: D, viewport: This<Viewport>) -> Hresult {
    let Some(viewport) = viewport.get() else { return INVALID_PARAMETERS };
    viewport.belongs_to(Some(&this.object()));
    let all = &mut this.state().viewports;
    if !all.contains(&viewport) {
        all.push(viewport);
    }
    S_OK
}
unsafe extern "win64" fn DeleteViewport(this: D, viewport: This<Viewport>) -> Hresult {
    let Some(viewport) = viewport.get() else { return INVALID_PARAMETERS };
    viewport.belongs_to(None);
    let mut state = this.state();
    state.viewports.retain(|v| *v != viewport);
    if state.current.as_ref() == Some(&viewport) {
        state.current = None;
    }
    drop(state);
    S_OK
}
/// Which one of a list follows: the first, the last, or the one after another.
pub fn next_of<T: Class>(all: &[Ref<T>], after: Option<Ref<T>>, flags: u32) -> Option<Ref<T>> {
    const NEXT: u32 = 1;
    const FIRST: u32 = 2;
    match flags {
        NEXT => all.get(all.iter().position(|v| Some(v) == after.as_ref())? + 1).cloned(),
        FIRST => all.first().cloned(),
        _ => all.last().cloned(),
    }
}
unsafe extern "win64" fn NextViewport(this: D, after: This<Viewport>, out: *mut usize, flags: u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let next = next_of(&this.state().viewports, after.get(), flags);
    if let Some(next) = next {
        next.give_to(out);
    }
    S_OK
}
unsafe extern "win64" fn SetCurrentViewport(this: D, viewport: This<Viewport>) -> Hresult {
    let Some(viewport) = viewport.get() else { return INVALID_PARAMETERS };
    this.use_viewport(&viewport);
    S_OK
}
unsafe extern "win64" fn GetCurrentViewport(this: D, out: *mut usize) -> Hresult {
    const NONE: Hresult = error(773);
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    match this.state().current.clone() {
        Some(v) => {
            v.give_to(out);
            S_OK
        }
        None => NONE,
    }
}

// --- Buffers with commands, and matrices with numbers ---

unsafe extern "win64" fn CreateExecuteBuffer(_this: D, desc: usize, out: *mut usize, _outer: usize) -> Hresult {
    // D3DEXECUTEBUFFERDESC: its size, which fields count, what the buffer is for, its length and its memory.
    const HAS_MEMORY: u32 = 4;
    if desc == 0 {
        return INVALID_PARAMETERS;
    }
    let memory = if get(desc, 4) & HAS_MEMORY != 0 { get_address(desc, 16) } else { 0 };
    hand_out(Commands::new(get(desc, 12), memory), out)
}
unsafe fn execute(this: D, commands: This<Commands>, viewport: This<Viewport>, picks: Option<[f32; 2]>) -> Hresult {
    let (Some(commands), Some(viewport)) = (commands.get(), viewport.get()) else { return INVALID_PARAMETERS };
    let this = this.object();
    if !this.state().viewports.contains(&viewport) {
        this.state().viewports.push(viewport.clone());
    }
    viewport.belongs_to(Some(&this));
    this.use_viewport(&viewport);
    let found = commands.run(&this, picks);
    if picks.is_some() {
        this.state().picked = found;
    }
    S_OK
}
unsafe extern "win64" fn Execute(this: D, commands: This<Commands>, viewport: This<Viewport>, _flags: u32) -> Hresult {
    execute(this, commands, viewport, None)
}
/// Looks for triangles at a place of the target, and draws nothing. Only the first corner of the rectangle counts.
unsafe extern "win64" fn Pick(this: D, commands: This<Commands>, viewport: This<Viewport>, _flags: u32, part: usize) -> Hresult {
    let Some([x, y, ..]) = get_rect(part) else { return INVALID_PARAMETERS };
    execute(this, commands, viewport, Some([x as f32, y as f32]))
}
/// D3DPICKRECORD: the command, where its data is in the buffer, and the depth.
unsafe extern "win64" fn GetPickRecords(this: D, count: *mut u32, out: usize) -> Hresult {
    if count.is_null() {
        return INVALID_PARAMETERS;
    }
    let found = this.state().picked.clone();
    let room = std::mem::replace(&mut *count, found.len() as u32) as usize;
    if out != 0 {
        found.iter().take(room).enumerate().for_each(|(i, record)| write_all(out + i * 12, record));
    }
    S_OK
}
unsafe extern "win64" fn CreateMatrix(this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.owner.add_handle(Handle::Matrix(IDENTITY));
    S_OK
}
unsafe extern "win64" fn SetMatrix(this: D, number: u32, m: *const Matrix) -> Hresult {
    let (Some(m), Some(Handle::Matrix(_))) = (m.as_ref(), this.owner.handle(number)) else { return INVALID_PARAMETERS };
    this.owner.change_handle(number, Some(Handle::Matrix(*m)));
    S_OK
}
unsafe extern "win64" fn GetMatrix(this: D, number: u32, out: *mut Matrix) -> Hresult {
    match this.owner.handle(number) {
        Some(Handle::Matrix(m)) if !out.is_null() => {
            *out = m;
            S_OK
        }
        _ => INVALID_PARAMETERS,
    }
}
unsafe extern "win64" fn DeleteMatrix(this: D, number: u32) -> Hresult {
    match this.owner.handle(number) {
        Some(Handle::Matrix(_)) => {
            this.owner.change_handle(number, None);
            S_OK
        }
        _ => INVALID_PARAMETERS,
    }
}
/// Viewports must not ask a device that is gone.
impl Drop for Scene {
    fn drop(&mut self) {
        self.state.get_mut().unwrap().viewports.iter().for_each(|v| v.belongs_to(None));
    }
}
