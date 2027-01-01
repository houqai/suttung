//! Methods of devices that are the same in Direct3D 8 and 9.
use super::device::Device;
use super::draw::{dirty, Target};
use super::formats;
use super::resource::*;
use super::settings::*;
use crate::com::*;
use crate::{once, HOST};

pub type D = This<Device>;

pub unsafe extern "win64" fn TestCooperativeLevel(_this: D) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn GetAvailableTextureMem(_this: D) -> u32 {
    // Some programs take the number for one with a sign.
    const MOST: u64 = 0x7ff0_0000;
    crate::dxgi::video_memory().min(MOST as usize) as u32
}
pub unsafe extern "win64" fn GetDirect3D(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    this.factory.give_to(out);
    S_OK
}
pub unsafe extern "win64" fn GetCapabilities(this: D, out: *mut u32) -> Hresult {
    super::factory::give_capabilities(out, this.is_eight)
}
pub unsafe extern "win64" fn GetCreationParameters(this: D, out: *mut super::device::Creation) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    out.write(this.creation);
    S_OK
}
pub unsafe extern "win64" fn SetCursorProperties(this: D, hot_x: u32, hot_y: u32, surface: This<Surface>) -> Hresult {
    let Some(surface) = surface.get() else { return INVALID_CALL };
    let texture = surface.texture();
    if texture.desc.format != formats::A8R8G8B8 {
        return INVALID_CALL;
    }
    let [width, height, _] = texture.size(surface.sub);
    let _ = this;
    texture.read(surface.sub, |bytes, row, _| {
        let rows = bytes.chunks(row).flat_map(|r| &r[..width as usize * 4]).copied().collect::<Vec<u8>>();
        (HOST.get().unwrap().set_cursor)(&rows, width, height, hot_x, hot_y);
    });
    S_OK
}
pub unsafe extern "win64" fn SetCursorPosition(_this: D, x: i32, y: i32, _flags: u32) {
    (HOST.get().unwrap().move_cursor)(x, y);
}
pub unsafe extern "win64" fn ShowCursor(_this: D, on: i32) -> i32 {
    (HOST.get().unwrap().show_cursor)(on != 0) as i32
}
pub unsafe extern "win64" fn BeginScene(_this: D) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn EndScene(_this: D) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn Clear(
    this: D, count: u32, rects: *const [i32; 4], flags: u32, color: u32, depth: f32, stencil: u32,
) -> Hresult {
    this.clear(count, rects, flags, color, depth, stencil)
}
pub unsafe extern "win64" fn UpdateTexture(_this: D, from: This<Texture>, to: This<Texture>) -> Hresult {
    let (Some(from), Some(to)) = (from.get(), to.get()) else { return INVALID_CALL };
    if from.desc.kind != to.desc.kind || from.desc.format != to.desc.format {
        return INVALID_CALL;
    }
    let _pool = crate::metal::Pool::new();
    if to.update_all(&from).is_some() { S_OK } else { INVALID_CALL }
}
pub unsafe extern "win64" fn GetDepthStencilSurface(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let depth = this.lock().depth.clone();
    give_target(depth, out)
}
pub unsafe fn give_target(target: Option<Target>, out: *mut usize) -> Hresult {
    match target {
        Some(t) => {
            t.texture.surface(t.sub).unwrap().give_to(out);
            S_OK
        }
        None => NOT_FOUND,
    }
}
pub fn target_of(surface: This<Surface>) -> Option<Target> {
    surface.get().map(|s| Target { texture: s.texture(), sub: s.sub })
}

// --- Settings ---

pub unsafe extern "win64" fn SetTransform(this: D, which: u32, m: *const Matrix) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_CALL };
    this.set_transform(which, |_| *m);
    S_OK
}
pub unsafe extern "win64" fn GetTransform(this: D, which: u32, out: *mut Matrix) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.transform(which));
    S_OK
}
pub unsafe extern "win64" fn MultiplyTransform(this: D, which: u32, m: *const Matrix) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_CALL };
    this.set_transform(which, |old| super::draw::multiply(m, &old));
    S_OK
}
/// D3DVIEWPORT9
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ViewportData {
    numbers: [u32; 4],
    depths: [f32; 2],
}
narrow::same!(ViewportData);
pub unsafe extern "win64" fn SetViewport(this: D, v: *const ViewportData) -> Hresult {
    let Some(ViewportData { numbers: [x, y, width, height], depths: [least, most] }) = v.as_ref().copied() else {
        return INVALID_CALL;
    };
    let dirty = dirty::VIEWPORT | dirty::STATE | dirty::VERTEX_CONSTANTS;
    this.set(Key::Viewport, dirty, |s| s.viewport = Viewport { x, y, width, height, least, most });
    S_OK
}
pub unsafe extern "win64" fn GetViewport(this: D, out: *mut ViewportData) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let v = this.now(|s| s.viewport);
    out.write(ViewportData { numbers: [v.x, v.y, v.width, v.height], depths: [v.least, v.most] });
    S_OK
}
/// D3DMATERIAL9
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Material {
    colors: [[f32; 4]; 4],
    power: f32,
}
narrow::same!(Material);
pub unsafe extern "win64" fn SetMaterial(this: D, m: *const Material) -> Hresult {
    let Some(m) = m.as_ref() else { return INVALID_CALL };
    let [a, b, c, d] = m.colors;
    this.set(Key::Material, dirty::VERTEX_CONSTANTS, |s| s.material = [a, b, c, d, [m.power; 4]]);
    S_OK
}
pub unsafe extern "win64" fn GetMaterial(this: D, out: *mut Material) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let [a, b, c, d, power] = this.now(|s| s.material);
    out.write(Material { colors: [a, b, c, d], power: power[0] });
    S_OK
}
pub unsafe extern "win64" fn SetLight(this: D, n: u32, light: *const Light) -> Hresult {
    light.as_ref().map_or(INVALID_CALL, |l| this.set_light(n, *l))
}
pub unsafe extern "win64" fn GetLight(this: D, n: u32, out: *mut Light) -> Hresult {
    match this.now(|s| s.lights.get(&n).copied()) {
        Some((light, _)) if !out.is_null() => {
            out.write(light);
            S_OK
        }
        _ => INVALID_CALL,
    }
}
pub unsafe extern "win64" fn LightEnable(this: D, n: u32, on: i32) -> Hresult {
    this.light_on(n, on != 0);
    S_OK
}
pub unsafe extern "win64" fn GetLightEnable(this: D, n: u32, out: *mut i32) -> Hresult {
    const ON: i32 = 128;
    match this.now(|s| s.lights.get(&n).copied()) {
        Some((_, on)) if !out.is_null() => {
            *out = if on { ON } else { 0 };
            S_OK
        }
        _ => INVALID_CALL,
    }
}
pub unsafe extern "win64" fn SetClipPlane(this: D, n: u32, plane: *const [f32; 4]) -> Hresult {
    if n >= 6 || plane.is_null() {
        return INVALID_CALL;
    }
    let plane = *plane;
    this.set(Key::Plane(n as usize), dirty::STATE, |s| s.planes[n as usize] = plane);
    S_OK
}
pub unsafe extern "win64" fn GetClipPlane(this: D, n: u32, out: *mut [f32; 4]) -> Hresult {
    if n >= 6 || out.is_null() {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.planes[n as usize]);
    S_OK
}
pub unsafe extern "win64" fn SetRenderState(this: D, state: u32, value: u32) -> Hresult {
    this.set_render(state, value);
    S_OK
}
pub unsafe extern "win64" fn GetRenderState(this: D, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() || state as usize >= rs::COUNT {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.render[state as usize]);
    S_OK
}
pub unsafe extern "win64" fn BeginStateBlock(this: D) -> Hresult {
    this.begin_block()
}
pub unsafe extern "win64" fn SetClipStatus(_this: D, _status: *const [u32; 2]) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn GetClipStatus(_this: D, out: *mut [u32; 2]) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = [0, 0];
    S_OK
}
pub unsafe extern "win64" fn GetTexture(this: D, slot: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let Some(slot) = Device::sampler_slot(slot) else { return INVALID_CALL };
    if let Some(texture) = this.now(|s| s.textures[slot].clone()) {
        texture.give_to(out);
    }
    S_OK
}
pub unsafe extern "win64" fn SetTexture(this: D, slot: u32, texture: This<Texture>) -> Hresult {
    let Some(slot) = Device::sampler_slot(slot) else { return INVALID_CALL };
    this.set_texture(slot, texture.get());
    S_OK
}
pub unsafe extern "win64" fn ValidateDevice(_this: D, passes: *mut u32) -> Hresult {
    if let Some(passes) = passes.as_mut() {
        *passes = 1;
    }
    S_OK
}
pub unsafe extern "win64" fn SetPaletteEntries(this: D, n: u32, entries: *const [[u8; 4]; 256]) -> Hresult {
    if entries.is_null() {
        return INVALID_CALL;
    }
    this.set_palette(n, *entries);
    S_OK
}
pub unsafe extern "win64" fn GetPaletteEntries(this: D, n: u32, out: *mut [[u8; 4]; 256]) -> Hresult {
    match this.lock().palettes.get(&n) {
        Some(palette) if !out.is_null() => {
            *out = **palette;
            S_OK
        }
        _ => INVALID_CALL,
    }
}
pub unsafe extern "win64" fn SetCurrentTexturePalette(this: D, n: u32) -> Hresult {
    this.lock().palette = n;
    S_OK
}
pub unsafe extern "win64" fn GetCurrentTexturePalette(this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = this.lock().palette;
    S_OK
}

// --- Drawing ---

pub unsafe extern "win64" fn DrawPrimitive(this: D, primitive: u32, start: u32, count: u32) -> Hresult {
    this.object().draw(primitive, start, count)
}
pub unsafe extern "win64" fn DrawPrimitiveUP(this: D, primitive: u32, count: u32, data: *const u8, stride: u32) -> Hresult {
    this.object().draw_given(primitive, count, data, stride)
}
pub unsafe extern "win64" fn DrawIndexedPrimitiveUP(
    this: D, primitive: u32, first: u32, vertices: u32, count: u32, indices: *const u8, format: u32, data: *const u8, stride: u32,
) -> Hresult {
    this.object().draw_given_indexed(primitive, first, vertices, count, indices, format, data, stride)
}
unsafe fn no_patches() -> Hresult {
    once("curved surfaces are not supported".into());
    INVALID_CALL
}
pub unsafe extern "win64" fn DrawRectPatch(_this: D, _handle: u32, _segments: usize, _info: usize) -> Hresult {
    no_patches()
}
pub unsafe extern "win64" fn DrawTriPatch(_this: D, _handle: u32, _segments: usize, _info: usize) -> Hresult {
    no_patches()
}
pub unsafe extern "win64" fn DeletePatch(_this: D, _handle: u32) -> Hresult {
    INVALID_CALL
}
pub fn desc(
    kind: u32, [width, height, depth]: [u32; 3], levels: u32, usage: u32, format: u32, pool: u32, samples: u32,
) -> TextureDesc {
    TextureDesc { kind, width, height, depth, levels, usage, format, pool, samples }
}
/// Straight lines from dark to bright. The screen does not take others.
pub unsafe fn usual_ramp(out: *mut [[u16; 256]; 3]) {
    if let Some(out) = out.as_mut() {
        *out = [std::array::from_fn(|i| i as u16 * 0x101); 3];
    }
}
