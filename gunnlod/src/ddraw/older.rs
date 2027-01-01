//! Objects that Direct3D had only before version 7: lights, materials, viewports, and buffers with commands.
use super::object::DirectDraw;
use super::scene::{next_of, Handle, Scene};
use super::surface::Surface;
use super::{error, get, get_address, get_float, get_rect, put, put_address, INVALID_PARAMETERS, NOT_FOUND, UNSUPPORTED};
use crate::com::*;
use crate::d3d9::draw::multiply;
use crate::d3d9::settings::{Light, Matrix, IDENTITY};
use crate::once;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;

const LIGHT: Guid = guid(0x4417c142, 0x33ad, 0x11cf, 0x816f_0000c020156e);
const MATERIAL1: Guid = guid(0x4417c144, 0x33ad, 0x11cf, 0x816f_0000c020156e);
const MATERIAL2: Guid = guid(0x93281503, 0x8cf8, 0x11d0, 0x89ab_00a0c9054129);
const MATERIAL3: Guid = guid(0xca9c46f4, 0xd3c5, 0x11d1, 0xb75a_00600852b312);
const VIEWPORT1: Guid = guid(0x4417c146, 0x33ad, 0x11cf, 0x816f_0000c020156e);
const VIEWPORT2: Guid = guid(0x93281500, 0x8cf8, 0x11d0, 0x89ab_00a0c9054129);
const VIEWPORT3: Guid = guid(0xb0ab3b61, 0x33d7, 0x11d1, 0xa981_00c04fd7b174);
const COMMANDS: Guid = guid(0x4417c145, 0x33ad, 0x11cf, 0x816f_0000c020156e);

unsafe extern "win64" fn InitializeOlder<T: Class>(_this: This<T>, _object: usize) -> Hresult {
    error(5) // it is already
}
/// Reads a structure that begins with its size.
unsafe fn read<const N: usize>(at: usize) -> Option<[u32; N]> {
    (at != 0).then(|| {
        let count = (get(at, 0) as usize / 4).min(N);
        std::array::from_fn(|i| if i < count { get(at, i * 4) } else { 0 })
    })
}
unsafe fn write(at: usize, numbers: &[u32]) {
    let count = (get(at, 0) as usize / 4).min(numbers.len());
    (1..count).for_each(|i| put(at, i * 4, numbers[i]));
}

// --- Lights ---

pub struct LightObject {
    /// D3DLIGHT2. The first version has no flags at the end.
    data: Mutex<[u32; 20]>,
}
impl Class for LightObject {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(LightObject, "IDirect3DLight"; [LIGHT] { (InitializeOlder::<LightObject>) SetLight GetLight })
    }
}
impl LightObject {
    pub fn new() -> Ref<LightObject> {
        Ref::new(LightObject { data: Mutex::new([0; 20]) })
    }
    fn light(&self) -> Option<Light> {
        const SECOND_SIZE: u32 = 80;
        const ACTIVE: u32 = 1;
        const NOT_SPECULAR: u32 = 2;
        const DISTANT: u32 = 3;
        const PARALLEL: u32 = 4;
        let d = *self.data.lock().unwrap();
        let flags = if d[0] >= SECOND_SIZE { d[19] } else { ACTIVE };
        if d[0] == 0 || flags & ACTIVE == 0 {
            return None;
        }
        let f = |i: usize| f32::from_bits(d[i]);
        let color: [f32; 4] = std::array::from_fn(|i| f(2 + i));
        let position = [f(6), f(7), f(8)];
        let (kind, direction) = match d[1] {
            // It shines from its place to the origin, everywhere in the same direction.
            PARALLEL => (DISTANT, position.map(|n| -n)),
            n => (n.clamp(1, 3), [f(9), f(10), f(11)]),
        };
        let mut attenuation = [f(14), f(15), f(16)];
        if attenuation == [0.0; 3] {
            attenuation[0] = 1.0;
        }
        Some(Light {
            kind, diffuse: color, specular: if flags & NOT_SPECULAR != 0 { [0.0; 4] } else { color }, ambient: [0.0; 4], position,
            direction, range: f(12), falloff: f(13), attenuation, theta: f(17), phi: f(18),
        })
    }
}
unsafe extern "win64" fn SetLight(this: This<LightObject>, data: usize) -> Hresult {
    let Some(new) = read(data) else { return INVALID_PARAMETERS };
    *this.data.lock().unwrap() = new;
    S_OK
}
unsafe extern "win64" fn GetLight(this: This<LightObject>, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write(out, &*this.data.lock().unwrap());
    S_OK
}

// --- Materials ---

pub struct MaterialObject {
    owner: Ref<DirectDraw>,
    /// D3DMATERIAL
    data: Mutex<[u32; 20]>,
    handle: AtomicU32,
}
impl Class for MaterialObject {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(MaterialObject, "IDirect3DMaterial";
            [MATERIAL1] { (InitializeOlder::<MaterialObject>) SetMaterial GetMaterial GetMaterialHandle Reserve Unreserve }
            [MATERIAL2, MATERIAL3] { SetMaterial GetMaterial GetMaterialHandle }
        )
    }
    fn used(&self, yes: bool) {
        if !yes {
            drop(self.owner.change_handle(self.handle.swap(0, SeqCst), None));
        }
    }
}
impl MaterialObject {
    pub fn new(owner: &Ref<DirectDraw>) -> Ref<MaterialObject> {
        Ref::new(MaterialObject { owner: owner.clone(), data: Mutex::new([0; 20]), handle: AtomicU32::new(0) })
    }
    pub fn id(is_new: bool) -> &'static Guid {
        if is_new { &MATERIAL2 } else { &MATERIAL1 }
    }
    /// Four colours and the power, and the number of a texture.
    pub fn values(&self) -> ([[f32; 4]; 5], u32) {
        const POWER: usize = 17;
        let d = *self.data.lock().unwrap();
        let f = |i: usize| f32::from_bits(d[i]);
        (std::array::from_fn(|n| std::array::from_fn(|c| f(if n < 4 { 1 + n * 4 + c } else { POWER }))), d[18])
    }
}
unsafe extern "win64" fn SetMaterial(this: This<MaterialObject>, data: usize) -> Hresult {
    let Some(new) = read(data) else { return INVALID_PARAMETERS };
    *this.data.lock().unwrap() = new;
    S_OK
}
unsafe extern "win64" fn GetMaterial(this: This<MaterialObject>, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write(out, &*this.data.lock().unwrap());
    S_OK
}
unsafe extern "win64" fn GetMaterialHandle(this: This<MaterialObject>, _device: usize, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    if this.handle.load(SeqCst) == 0 {
        this.handle.store(this.owner.add_handle(Handle::Material(this.object())), SeqCst);
    }
    *out = this.handle.load(SeqCst);
    S_OK
}
unsafe extern "win64" fn Reserve(_this: This<MaterialObject>) -> Hresult {
    UNSUPPORTED
}
unsafe extern "win64" fn Unreserve(_this: This<MaterialObject>) -> Hresult {
    UNSUPPORTED
}

// --- Viewports ---

pub struct Viewport {
    owner: Ref<DirectDraw>,
    state: Mutex<View>,
}
#[derive(Default)]
struct View {
    /// D3DVIEWPORT, or D3DVIEWPORT2, which has other numbers after the first five.
    data: [u32; 11],
    is_second: bool,
    lights: Vec<Ref<LightObject>>,
    /// The number of the material whose colour fills the background.
    background: u32,
    /// What `Clear` copies to the depth buffer.
    background_depth: Option<Ref<Surface>>,
    /// Devices take their name away before they go.
    scene: Option<Back<Scene>>,
}
impl Class for Viewport {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Viewport, "IDirect3DViewport"; [VIEWPORT3, VIEWPORT2, VIEWPORT1] {
            (InitializeOlder::<Viewport>) (GetViewport::<false>) (SetViewport::<false>) TransformVertices LightElements SetBackground
            GetBackground SetBackgroundDepth GetBackgroundDepth ClearViewport AddLight DeleteLight NextLight
            (GetViewport::<true>) (SetViewport::<true>) SetBackgroundDepth GetBackgroundDepth Clear2
        })
    }
}
impl Viewport {
    pub fn new(owner: &Ref<DirectDraw>) -> Ref<Viewport> {
        Ref::new(Viewport { owner: owner.clone(), state: Mutex::default() })
    }
    pub fn belongs_to(&self, scene: Option<&Ref<Scene>>) {
        self.state.lock().unwrap().scene = scene.map(Back::new);
    }
    fn scene(&self) -> Option<Ref<Scene>> {
        self.state.lock().unwrap().scene.as_ref().map(Back::get)
    }
    pub fn apply(&self, scene: &Scene) {
        let (d, is_second) = {
            let state = self.state.lock().unwrap();
            (state.data, state.is_second)
        };
        if d[0] != 0 {
            let f = |i: usize| f32::from_bits(d[i]);
            let part = [d[1], d[2], d[3], d[4]];
            let size = [d[3].max(1) as f32, d[4].max(1) as f32];
            let or_one = |n: f32| if n == 0.0 { 1.0 } else { n };
            let mut m: Matrix = IDENTITY;
            if is_second {
                // A box in front of the eye fills the part of the target.
                let [left, top, width, height, near, far] = [f(5), f(6), or_one(f(7)), or_one(f(8)), f(9), f(10)];
                (m[0][0], m[3][0]) = (2.0 / width, -2.0 * left / width - 1.0);
                (m[1][1], m[3][1]) = (2.0 / height, 1.0 - 2.0 * top / height);
                let depth = or_one(far - near);
                (m[2][2], m[3][2]) = (1.0 / depth, -near / depth);
            } else {
                // How many pixels a unit has.
                let scale = |i: usize, size: f32| if f(i) == 0.0 { 1.0 } else { f(i) * 2.0 / size };
                (m[0][0], m[1][1]) = (scale(5, size[0]), scale(6, size[1]));
            }
            scene.set_view(part, [0.0, 1.0], m);
        }
        self.give_lights(scene);
    }
    /// The lights may have changed since they were added.
    pub fn give_lights(&self, scene: &Scene) {
        const MOST: u32 = 8;
        let lights: Vec<Light> = {
            let state = self.state.lock().unwrap();
            state.lights.iter().filter_map(|l| l.light()).take(MOST as usize).collect()
        };
        for n in 0..MOST {
            let known = scene.engine.now(|s| s.lights.get(&n).copied());
            match (lights.get(n as usize), known) {
                (Some(new), Some((old, true))) if *new == old => {}
                (Some(new), _) => {
                    scene.engine.set_light(n, *new);
                    scene.engine.light_on(n, true);
                }
                (None, Some((_, true))) => scene.engine.light_on(n, false),
                _ => {}
            }
        }
    }
    unsafe fn clear(&self, count: u32, rects: usize, flags: u32, color: Option<u32>, depth: f32, stencil: u32) -> Hresult {
        const NO_DEVICE: Hresult = error(772);
        let Some(scene) = self.scene() else { return NO_DEVICE };
        let rects: Vec<_> = (0..if rects == 0 { 0 } else { count as usize }).filter_map(|i| get_rect(rects + i * 16)).collect();
        let color = color.unwrap_or_else(|| {
            let number = self.state.lock().unwrap().background;
            let Some(Handle::Material(m)) = self.owner.handle(number) else { return 0xff00_0000 };
            let [r, g, b, a] = m.values().0[0].map(|f| (f.clamp(0.0, 1.0) * 255.0).round() as u8);
            u32::from_be_bytes([a, r, g, b])
        });
        self.apply(&scene);
        let result = scene.clear(&rects, flags, color, depth, stencil);
        const DEPTH: u32 = 2;
        let background = self.state.lock().unwrap().background_depth.clone().filter(|_| flags & DEPTH != 0);
        if let Some(background) = background {
            scene.copy_background_depth(&background);
        }
        let current = scene.state().current.clone();
        if let Some(current) = current {
            current.apply(&scene);
        }
        result
    }
}
type V = This<Viewport>;
unsafe extern "win64" fn GetViewport<const SECOND: bool>(this: V, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write(out, &this.state.lock().unwrap().data);
    S_OK
}
unsafe extern "win64" fn SetViewport<const SECOND: bool>(this: V, data: usize) -> Hresult {
    let Some(new) = read(data) else { return INVALID_PARAMETERS };
    {
        let mut state = this.state.lock().unwrap();
        (state.data, state.is_second) = (new, SECOND);
    }
    if let Some(scene) = this.scene() {
        let is_current = scene.state().current.as_ref() == Some(&this.object());
        if is_current {
            this.apply(&scene);
        }
    }
    S_OK
}
/// D3DTRANSFORMDATA has three addresses, for D3DLVERTEX, D3DTLVERTEX and D3DHVERTEX.
unsafe extern "win64" fn TransformVertices(this: V, count: u32, data: usize, flags: u32, offscreen: *mut u32) -> Hresult {
    const CLIPPED: u32 = 1;
    let Some(scene) = this.scene().filter(|_| data != 0) else { return INVALID_PARAMETERS };
    let wide = if narrow::is_on() { 1 } else { 2 };
    let (from, step) = (get_address(data, 4 * wide), get(data, 8 * wide) as usize);
    let (to, to_step) = (get_address(data, 12 * wide), get(data, 16 * wide) as usize);
    let (clip_to, rest) = (get_address(data, 20 * wide), 24 * wide);
    if from == 0 || to == 0 {
        return INVALID_PARAMETERS;
    }
    this.apply(&scene);
    let (mut all, mut any) = (0x3f, 0);
    for i in 0..count as usize {
        let (vertex, out) = (from + i * step, to + i * to_step);
        let (screen, h) = scene.place(std::array::from_fn(|c| get_float(vertex, c * 4)));
        let w = h[3];
        let outside = [h[0] < -w, h[0] > w, h[1] > w, h[1] < -w, h[2] < 0.0, h[2] > w];
        let clip = outside.iter().enumerate().fold(0, |bits, (n, is)| bits | (*is as u32) << n);
        (all, any) = (all & clip, any | clip);
        screen.iter().enumerate().for_each(|(c, f)| put(out, c * 4, f.to_bits()));
        if clip_to != 0 && flags & CLIPPED != 0 {
            put(clip_to, i * 16, clip);
            (0..3).for_each(|c| put(clip_to, i * 16 + 4 + c * 4, h[c].to_bits()));
        }
    }
    put(data, rest + 4, all);
    put(data, rest + 8, any);
    if !offscreen.is_null() {
        *offscreen = if flags & CLIPPED != 0 && count > 0 { all } else { 0 };
    }
    S_OK
}
/// Calculates the two colours of vertices. D3DLIGHTDATA has the address and the size of positions with normals, and the same
/// for D3DTLVERTEX.
unsafe extern "win64" fn LightElements(this: V, count: u32, data: usize) -> Hresult {
    const POSITION_AND_NORMAL: u32 = 0x12;
    const MOVED_WITH_COLORS: u32 = 0xc4;
    const COLORS: usize = 16;
    let Some(scene) = this.scene().filter(|_| data != 0) else { return INVALID_PARAMETERS };
    let wide = if narrow::is_on() { 1 } else { 2 };
    let (from, step) = (get_address(data, 4 * wide), get(data, 8 * wide) as usize);
    let (to, to_step) = (get_address(data, 12 * wide), get(data, 16 * wide) as usize);
    if from == 0 || to == 0 {
        return INVALID_PARAMETERS;
    }
    this.apply(&scene);
    let count = count as usize;
    let elements: Vec<u8> = (0..count).flat_map(|i| ((from + i * step) as *const [u8; 24]).read_unaligned()).collect();
    let mut made = vec![[0u32; 6]; count];
    let result = scene.process(&elements, POSITION_AND_NORMAL, made.as_mut_ptr() as usize, MOVED_WITH_COLORS, count, true);
    if result == S_OK {
        for (i, vertex) in made.iter().enumerate() {
            put(to + i * to_step, COLORS, vertex[4]);
            put(to + i * to_step, COLORS + 4, vertex[5]);
        }
    }
    result
}
unsafe extern "win64" fn SetBackground(this: V, material: u32) -> Hresult {
    this.state.lock().unwrap().background = material;
    S_OK
}
unsafe extern "win64" fn GetBackground(this: V, material: *mut u32, is_set: *mut i32) -> Hresult {
    let background = this.state.lock().unwrap().background;
    if !material.is_null() {
        *material = background;
    }
    if !is_set.is_null() {
        *is_set = (background != 0) as i32;
    }
    S_OK
}
unsafe extern "win64" fn SetBackgroundDepth(this: V, surface: This<Surface>) -> Hresult {
    let old = std::mem::replace(&mut this.state.lock().unwrap().background_depth, surface.get());
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetBackgroundDepth(this: V, out: *mut usize, is_set: *mut i32) -> Hresult {
    let surface = this.state.lock().unwrap().background_depth.clone();
    if !is_set.is_null() {
        *is_set = surface.is_some() as i32;
    }
    if !out.is_null() {
        *out = surface.map_or(0, |s| s.give());
    }
    S_OK
}
unsafe extern "win64" fn ClearViewport(this: V, count: u32, rects: usize, flags: u32) -> Hresult {
    this.clear(count, rects, flags, None, 1.0, 0)
}
unsafe extern "win64" fn Clear2(this: V, count: u32, rects: usize, flags: u32, color: u32, depth: f32, stencil: u32) -> Hresult {
    this.clear(count, rects, flags, Some(color), depth, stencil)
}
unsafe extern "win64" fn AddLight(this: V, light: This<LightObject>) -> Hresult {
    let Some(light) = light.get() else { return INVALID_PARAMETERS };
    let lights = &mut this.state.lock().unwrap().lights;
    if !lights.contains(&light) {
        lights.push(light);
    }
    S_OK
}
unsafe extern "win64" fn DeleteLight(this: V, light: This<LightObject>) -> Hresult {
    let Some(light) = light.get() else { return INVALID_PARAMETERS };
    let mut state = this.state.lock().unwrap();
    let count = state.lights.len();
    state.lights.retain(|l| *l != light);
    if state.lights.len() == count { NOT_FOUND } else { S_OK }
}
unsafe extern "win64" fn NextLight(this: V, after: This<LightObject>, out: *mut usize, flags: u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let next = next_of(&this.state.lock().unwrap().lights, after.get(), flags);
    if let Some(next) = next {
        next.give_to(out);
    }
    S_OK
}

// --- Buffers with commands ---

/// All vertices of the first version have this size.
const VERTEX: usize = 32;
pub struct Commands {
    size: u32,
    /// Where the program writes. It may bring its own memory.
    at: usize,
    _own: Vec<u64>,
    /// D3DEXECUTEDATA says where the vertices and the commands are.
    data: Mutex<[u32; 12]>,
}
impl Class for Commands {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Commands, "IDirect3DExecuteBuffer"; [COMMANDS] {
            InitializeCommands LockCommands UnlockCommands SetExecuteData GetExecuteData Validate Optimize
        })
    }
}
mod op {
    pub const POINTS: u8 = 1;
    pub const LINES: u8 = 2;
    pub const TRIANGLES: u8 = 3;
    pub const LOAD_MATRIX: u8 = 4;
    pub const MULTIPLY: u8 = 5;
    pub const TRANSFORM: u8 = 6;
    pub const LIGHT: u8 = 7;
    pub const RENDER: u8 = 8;
    pub const VERTICES: u8 = 9;
    pub const LOAD_TEXTURE: u8 = 10;
    pub const EXIT: u8 = 11;
    pub const BRANCH: u8 = 12;
    pub const SPANS: u8 = 13;
    pub const STATUS: u8 = 14;
}
impl Commands {
    pub fn new(size: u32, memory: usize) -> Ref<Commands> {
        let own = vec![0u64; if memory == 0 { (size as usize).div_ceil(8) + 1 } else { 0 }];
        let at = if memory == 0 { own.as_ptr() as usize } else { memory };
        Ref::new(Commands { size, at, _own: own, data: Mutex::new([0; 12]) })
    }
    /// Commands have a number, the size of each part that follows, and how many there are. With a place on the target, it
    /// draws nothing and returns the triangles there.
    pub unsafe fn run(&self, scene: &Ref<Scene>, picks: Option<[f32; 2]>) -> Vec<[u32; 3]> {
        let mut found = Vec::new();
        self.follow(scene, picks.map(|place| (place, &mut found)));
        found
    }
    unsafe fn follow(&self, scene: &Ref<Scene>, mut picks: Option<([f32; 2], &mut Vec<[u32; 3]>)>) {
        let data = *self.data.lock().unwrap();
        let (vertices, first, len) = (self.at + data[1] as usize, self.at + data[3] as usize, data[4] as usize);
        let end = first + len;
        // The program refers to copies of its vertices. They stay as they are, and the graphics card moves them.
        let mut made: Vec<[u8; VERTEX]> = Vec::new();
        let mut kinds: Vec<u32> = Vec::new();
        let (mut at, mut status) = (first, 0);
        while at + 4 <= end {
            let head = get(at, 0);
            let (number, size, count) = (head as u8, (head >> 8 & 255) as usize, (head >> 16) as usize);
            let parts = (0..count).map(|i| at + 4 + i * size);
            let half = |at: usize, i: usize| ((at + i * 2) as *const u16).read_unaligned();
            let mut next = at + 4 + count * size;
            match number {
                op::TRIANGLES => match &mut picks {
                    Some((place, found)) => parts.for_each(|p| {
                        let corners = [0, 1, 2].map(|i| on_target(scene, &made, &kinds, half(p, i).into()));
                        if let Some(depth) = depth_at(corners, *place) {
                            found.push([op::TRIANGLES.into(), (p - self.at) as u32, depth.to_bits()]);
                        }
                    }),
                    None => {
                        let all: Vec<u16> = parts.flat_map(|p| [half(p, 0), half(p, 1), half(p, 2)]).collect();
                        draw(scene, 4, &all, &made, &kinds);
                    }
                },
                op::LINES | op::POINTS | op::SPANS if picks.is_some() => {}
                op::LINES => draw(scene, 2, &parts.flat_map(|p| [half(p, 0), half(p, 1)]).collect::<Vec<_>>(), &made, &kinds),
                // A span is a row of points that lie next to each other.
                op::POINTS | op::SPANS => {
                    let all = parts.flat_map(|p| (0..half(p, 0)).map(move |i| half(p, 1).wrapping_add(i)));
                    draw(scene, 1, &all.collect::<Vec<_>>(), &made, &kinds);
                }
                op::RENDER => parts.for_each(|p| scene.set_render_state(get(p, 0), get(p, 4))),
                op::LIGHT => parts.for_each(|p| scene.set_light_state(get(p, 0), get(p, 4))),
                op::TRANSFORM => parts.for_each(|p| {
                    if let Some(Handle::Matrix(m)) = scene.owner.handle(get(p, 4)) {
                        scene.set_transform(get(p, 0), |_| m);
                    }
                }),
                op::LOAD_MATRIX => parts.for_each(|p| {
                    if let Some(Handle::Matrix(m)) = scene.owner.handle(get(p, 4)) {
                        scene.owner.change_handle(get(p, 0), Some(Handle::Matrix(m)));
                    }
                }),
                op::MULTIPLY => parts.for_each(|p| {
                    let found = (scene.owner.handle(get(p, 4)), scene.owner.handle(get(p, 8)));
                    if let (Some(Handle::Matrix(a)), Some(Handle::Matrix(b))) = found {
                        scene.owner.change_handle(get(p, 0), Some(Handle::Matrix(multiply(&a, &b))));
                    }
                }),
                op::LOAD_TEXTURE => parts.for_each(|p| {
                    let found = (scene.owner.handle(get(p, 0)), scene.owner.handle(get(p, 4)));
                    if let (Some(Handle::Texture(to)), Some(Handle::Texture(from))) = found {
                        to.load(&from);
                    }
                }),
                op::VERTICES => parts.for_each(|p| {
                    // Lit and moved, only moved, or ready.
                    let fvf = match get(p, 0) & 7 {
                        0 => 0x112,
                        1 => 0x1e2,
                        _ => 0x1c4,
                    };
                    let (from, to, count) = (half(p, 2) as usize, half(p, 3) as usize, get(p, 8) as usize);
                    if vertices + (from + count) * VERTEX > self.at + self.size as usize {
                        return once("a buffer with commands wants vertices behind its end".into());
                    }
                    if made.len() < to + count {
                        made.resize(to + count, [0; VERTEX]);
                        kinds.resize(to + count, 0x1c4);
                    }
                    for i in 0..count {
                        made[to + i] = ((vertices + (from + i) * VERTEX) as *const [u8; VERTEX]).read_unaligned();
                        kinds[to + i] = fvf;
                    }
                }),
                op::STATUS => parts.for_each(|p| status = get(p, 4)),
                op::BRANCH => {
                    for p in parts {
                        let (mask, value, is_opposite, offset) = (get(p, 0), get(p, 4), get(p, 8) != 0, get(p, 12) as usize);
                        if (status & mask == value) != is_opposite {
                            if offset == 0 {
                                return;
                            }
                            next = at + offset;
                            break;
                        }
                    }
                }
                op::EXIT => return,
                other => return once(format!("a buffer with commands has the unknown command {other}")),
            }
            if next <= at {
                return;
            }
            at = next;
        }
    }
}
/// Where a vertex is on the target: pixels and the depth. None for those behind the eye.
fn on_target(scene: &Scene, made: &[[u8; VERTEX]], kinds: &[u32], i: usize) -> Option<[f32; 3]> {
    const ON_SCREEN: u32 = 4;
    let (vertex, kind) = (made.get(i)?, kinds.get(i)?);
    let f = |i: usize| f32::from_le_bytes(vertex[i * 4..][..4].try_into().unwrap());
    let position = [f(0), f(1), f(2)];
    if kind & 0x400e == ON_SCREEN {
        return Some(position);
    }
    let (screen, clip) = scene.place(position);
    (clip[3] > 0.0).then_some([screen[0], screen[1], screen[2]])
}
/// The depth of a triangle at a place, if it is inside.
fn depth_at(corners: [Option<[f32; 3]>; 3], [x, y]: [f32; 2]) -> Option<f32> {
    let [Some(a), Some(b), Some(c)] = corners else { return None };
    let area = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let flat = |p: [f32; 3]| [p[0], p[1]];
    let all = area(flat(a), flat(b), flat(c));
    if all == 0.0 {
        return None;
    }
    // How near the place is to each of the corners. Together they are 1.
    let parts = [area([x, y], flat(b), flat(c)), area(flat(a), [x, y], flat(c)), area(flat(a), flat(b), [x, y])].map(|n| n / all);
    parts.iter().all(|n| *n >= 0.0).then(|| parts[0] * a[2] + parts[1] * b[2] + parts[2] * c[2])
}
/// Draws vertices of the same kind, and only gives those away that the indices reach.
fn draw(scene: &Ref<Scene>, primitive: u32, indices: &[u16], made: &[[u8; VERTEX]], kinds: &[u32]) {
    let (Some(least), Some(most)) = (indices.iter().min(), indices.iter().max()) else { return };
    let Some(used) = made.get(*least as usize..=*most as usize) else { return };
    let moved: Vec<u16> = indices.iter().map(|i| i - least).collect();
    scene.draw(primitive, kinds[indices[0] as usize], used.as_flattened(), Some(&moved), 0);
}
type C = This<Commands>;
unsafe extern "win64" fn InitializeCommands(_this: C, _device: usize, _desc: usize) -> Hresult {
    error(5) // it is already
}
unsafe extern "win64" fn LockCommands(this: C, out: usize) -> Hresult {
    const ALL_FIELDS: u32 = 7;
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    put(out, 4, ALL_FIELDS);
    put(out, 8, 0);
    put(out, 12, this.size);
    put_address(out, 16, this.at);
    S_OK
}
unsafe extern "win64" fn UnlockCommands(_this: C) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetExecuteData(this: C, data: usize) -> Hresult {
    let Some(new) = read(data) else { return INVALID_PARAMETERS };
    *this.data.lock().unwrap() = new;
    S_OK
}
unsafe extern "win64" fn GetExecuteData(this: C, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    write(out, &*this.data.lock().unwrap());
    S_OK
}
unsafe extern "win64" fn Validate(_this: C, _offset: usize, _function: usize, _context: usize, _reserved: u32) -> Hresult {
    UNSUPPORTED
}
unsafe extern "win64" fn Optimize(_this: C, _reserved: u32) -> Hresult {
    UNSUPPORTED
}
