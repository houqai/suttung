//! The methods of IDirect3DDevice8 that Direct3D 9 does not have in this form.
//!
//! Shaders and blocks of settings are numbers here, not objects.
use super::common::*;
use super::device::Device;
use super::draw::dirty;
use super::objects::{give_code, Declaration, Program, VertexElement};
use super::patches::*;
use super::process::process_to_buffer;
use super::resource::*;
use super::settings::*;
use super::shader::{usage as meaning, Usage};
use super::swap::{self, samples, Parameters8, SwapChain};
use crate::com::*;
use crate::once;
use crate::screen::Ramp;

const DEVICE8: Guid = guid(0x7385e5df, 0x8fe8, 0x41d5, 0x86b6_d7b48547b6cf);

/// What a number stands for.
#[derive(Clone)]
pub enum Handle {
    Vertex(VertexShader),
    Pixel(Ref<Program>),
    Block(Ref<StateBlock>),
}
#[derive(Clone)]
pub struct VertexShader {
    declaration: Ref<Declaration>,
    /// As the program gave it.
    tokens: Vec<u32>,
    /// Without one, only the declaration counts.
    program: Option<Ref<Program>>,
    /// The code without what has been added to it.
    constants: Vec<(u32, [f32; 4])>,
}

pub fn interfaces() -> &'static [Interface] {
    interfaces!(Device, "IDirect3DDevice8"; [DEVICE8] {
        TestCooperativeLevel GetAvailableTextureMem ResourceManagerDiscardBytes GetDirect3D GetCapabilities GetDisplayMode
        GetCreationParameters SetCursorProperties SetCursorPosition ShowCursor CreateAdditionalSwapChain Reset Present
        GetBackBuffer GetRasterStatus SetGammaRamp GetGammaRamp CreateTexture CreateVolumeTexture CreateCubeTexture
        CreateVertexBuffer CreateIndexBuffer CreateRenderTarget CreateDepthStencilSurface CreateImageSurface CopyRects
        UpdateTexture GetFrontBuffer SetRenderTarget GetRenderTarget GetDepthStencilSurface BeginScene EndScene Clear
        SetTransform GetTransform MultiplyTransform SetViewport GetViewport SetMaterial GetMaterial SetLight GetLight
        LightEnable GetLightEnable SetClipPlane GetClipPlane SetRenderState GetRenderState BeginStateBlock EndStateBlock
        ApplyStateBlock CaptureStateBlock DeleteStateBlock CreateStateBlock SetClipStatus GetClipStatus GetTexture SetTexture
        GetTextureStageState SetTextureStageState ValidateDevice GetInfo SetPaletteEntries GetPaletteEntries
        SetCurrentTexturePalette GetCurrentTexturePalette DrawPrimitive DrawIndexedPrimitive DrawPrimitiveUP
        DrawIndexedPrimitiveUP ProcessVertices CreateVertexShader SetVertexShader GetVertexShader DeleteVertexShader
        (SetConstant::<0>) (GetConstant::<0>) GetVertexShaderDeclaration GetVertexShaderFunction SetStreamSource GetStreamSource
        SetIndices GetIndices CreatePixelShader SetPixelShader GetPixelShader DeletePixelShader
        (SetConstant::<1>) (GetConstant::<1>) GetPixelShaderFunction DrawRectPatch DrawTriPatch DeletePatch
    })
}

// --- Numbers for objects ---

/// Numbers of shaders are odd, because codes for the contents of vertices never are.
fn add(device: &Device, handle: Handle) -> u32 {
    let mut inner = device.lock();
    let index = inner.handles.iter().position(Option::is_none).unwrap_or_else(|| {
        inner.handles.push(None);
        inner.handles.len() - 1
    });
    inner.handles[index] = Some(handle);
    index as u32 * 2 + 1
}
fn find(device: &Device, number: u32) -> Option<Handle> {
    if number & 1 == 0 {
        return None;
    }
    device.lock().handles.get(number as usize / 2)?.clone()
}
fn remove(device: &Device, number: u32) -> Hresult {
    if find(device, number).is_none() {
        return INVALID_CALL;
    }
    // What is in use lives on until something else is set.
    let old = device.lock().handles[number as usize / 2].take();
    drop(old);
    S_OK
}
fn number_of(device: &Device, is_it: impl Fn(&Handle) -> bool) -> u32 {
    let inner = device.lock();
    inner.handles.iter().position(|h| h.as_ref().is_some_and(&is_it)).map_or(0, |i| i as u32 * 2 + 1)
}

unsafe extern "win64" fn ResourceManagerDiscardBytes(_this: D, _bytes: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetDisplayMode(_this: D, out: *mut [u32; 4]) -> Hresult {
    super::factory::display_mode(out)
}
unsafe extern "win64" fn CreateAdditionalSwapChain(this: D, p: *mut Parameters8, out: *mut usize) -> Hresult {
    let (Some(p), false) = (p.as_mut(), out.is_null()) else { return INVALID_CALL };
    let mut newer = p.newer();
    if newer.window == 0 {
        newer.window = this.creation.window;
    }
    let chain = match SwapChain::new(&this.object(), &mut newer) {
        Ok(chain) => chain,
        Err(e) => return e,
    };
    p.take(&newer);
    chain.give_to(out);
    S_OK
}
unsafe extern "win64" fn Reset(this: D, p: *mut Parameters8) -> Hresult {
    let Some(p) = p.as_mut() else { return INVALID_CALL };
    let mut newer = p.newer();
    let result = this.object().reset(&mut newer);
    p.take(&newer);
    result
}
unsafe extern "win64" fn Present(this: D, source: *const [i32; 4], target: *const [i32; 4], window: usize, _dirty: usize) -> Hresult {
    let Some(chain) = this.chain(0) else { return INVALID_CALL };
    chain.present(region_of(source), region_of(target), window)
}
unsafe extern "win64" fn GetBackBuffer(this: D, index: u32, kind: u32, out: *mut usize) -> Hresult {
    let Some(chain) = this.chain(0) else { return INVALID_CALL };
    swap::GetBackBuffer(from_address(chain.address()), index, kind, out)
}
unsafe extern "win64" fn GetRasterStatus(_this: D, out: *mut [u32; 2]) -> Hresult {
    swap::raster_status(out)
}
unsafe extern "win64" fn SetGammaRamp(this: D, _flags: u32, ramp: *const Ramp) {
    if let (Some(chain), Some(ramp)) = (this.chain(0), ramp.as_ref()) {
        chain.set_ramp(ramp);
    }
}
unsafe extern "win64" fn GetGammaRamp(this: D, out: *mut Ramp) {
    if let (Some(chain), Some(out)) = (this.chain(0), out.as_mut()) {
        *out = chain.ramp();
    }
}

// --- New objects ---

unsafe extern "win64" fn CreateTexture(
    this: D, width: u32, height: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize,
) -> Hresult {
    this.object().give_texture(desc(kind::TEXTURE, [width, height, 1], levels, usage, format, pool, 1), out)
}
unsafe extern "win64" fn CreateVolumeTexture(
    this: D, width: u32, height: u32, depth: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize,
) -> Hresult {
    this.object().give_texture(desc(kind::VOLUME_TEXTURE, [width, height, depth], levels, usage, format, pool, 1), out)
}
unsafe extern "win64" fn CreateCubeTexture(
    this: D, size: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize,
) -> Hresult {
    this.object().give_texture(desc(kind::CUBE_TEXTURE, [size, size, 1], levels, usage, format, pool, 1), out)
}
unsafe extern "win64" fn CreateVertexBuffer(this: D, size: u32, usage: u32, fvf: u32, pool: u32, out: *mut usize) -> Hresult {
    this.object().give_buffer(false, size, usage, fvf, pool, out)
}
unsafe extern "win64" fn CreateIndexBuffer(this: D, size: u32, usage: u32, format: u32, pool: u32, out: *mut usize) -> Hresult {
    this.object().give_buffer(true, size, usage, format, pool, out)
}
unsafe extern "win64" fn CreateRenderTarget(
    this: D, width: u32, height: u32, format: u32, kind_of_samples: u32, _can_lock: i32, out: *mut usize,
) -> Hresult {
    let Some(samples) = samples(&this, kind_of_samples, 0) else { return INVALID_CALL };
    this.object().give_texture(desc(kind::SURFACE, [width, height, 1], 1, usage::RENDER_TARGET, format, DEFAULT, samples), out)
}
unsafe extern "win64" fn CreateDepthStencilSurface(
    this: D, width: u32, height: u32, format: u32, kind_of_samples: u32, out: *mut usize,
) -> Hresult {
    let Some(samples) = samples(&this, kind_of_samples, 0) else { return INVALID_CALL };
    this.object().give_texture(desc(kind::SURFACE, [width, height, 1], 1, usage::DEPTH_STENCIL, format, DEFAULT, samples), out)
}
unsafe extern "win64" fn CreateImageSurface(this: D, width: u32, height: u32, format: u32, out: *mut usize) -> Hresult {
    this.object().give_texture(desc(kind::SURFACE, [width, height, 1], 1, 0, format, SYSTEM_MEMORY, 1), out)
}
unsafe extern "win64" fn CopyRects(
    this: D, from: This<Surface>, rects: *const [i32; 4], count: u32, to: This<Surface>, points: *const [i32; 2],
) -> Hresult {
    let (Some(from), Some(to)) = (from.get(), to.get()) else { return INVALID_CALL };
    let (texture, target) = (from.texture(), to.texture());
    if texture.desc.format != target.desc.format {
        return INVALID_CALL;
    }
    if rects.is_null() || count == 0 {
        return this.copy(&texture, from.sub, None, &target, to.sub, [0; 2]);
    }
    for i in 0..count as usize {
        let Some(part) = region_of(rects.add(i)) else { return INVALID_CALL };
        // Without points, parts go to where they come from.
        let at = points.as_ref().map_or([part.left, part.top], |_| (*points.add(i)).map(|n| n.max(0) as u32));
        let result = this.copy(&texture, from.sub, Some(part), &target, to.sub, at);
        if result != S_OK {
            return result;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetFrontBuffer(this: D, to: This<Surface>) -> Hresult {
    let (Some(chain), Some(to)) = (this.chain(0), to.get()) else { return INVALID_CALL };
    chain.buffer().copy_to(0, None, &to.texture(), to.sub, [0; 2])
}
unsafe extern "win64" fn SetRenderTarget(this: D, color: This<Surface>, depth: This<Surface>) -> Hresult {
    if let Some(target) = target_of(color) {
        let result = this.set_target(0, Some(target));
        if result != S_OK {
            return result;
        }
    }
    this.set_depth(target_of(depth))
}
unsafe extern "win64" fn GetRenderTarget(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let target = this.lock().targets[0].clone();
    give_target(target, out)
}

// --- Settings ---

unsafe extern "win64" fn EndStateBlock(this: D, out: *mut u32) -> Hresult {
    let (Some(block), false) = (this.object().end_block(), out.is_null()) else { return INVALID_CALL };
    *out = add(&this, Handle::Block(block));
    S_OK
}
unsafe extern "win64" fn CreateStateBlock(this: D, kind: u32, out: *mut u32) -> Hresult {
    let (Some(block), false) = (this.object().new_block(kind), out.is_null()) else { return INVALID_CALL };
    *out = add(&this, Handle::Block(block));
    S_OK
}
unsafe extern "win64" fn ApplyStateBlock(this: D, number: u32) -> Hresult {
    let Some(Handle::Block(block)) = find(&this, number) else { return INVALID_CALL };
    block.apply();
    S_OK
}
unsafe extern "win64" fn CaptureStateBlock(this: D, number: u32) -> Hresult {
    let Some(Handle::Block(block)) = find(&this, number) else { return INVALID_CALL };
    block.capture();
    S_OK
}
unsafe extern "win64" fn DeleteStateBlock(this: D, number: u32) -> Hresult {
    remove(&this, number)
}
/// Settings of samplers belong to the texture stages here.
fn sampler_state(state: u32) -> Option<u32> {
    Some(match state {
        13 => 1,
        14 => 2,
        25 => 3,
        15..=21 => state - 11,
        _ => return None,
    })
}
unsafe extern "win64" fn GetTextureStageState(this: D, stage: u32, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() || stage >= 8 || state as usize >= tss::COUNT {
        return INVALID_CALL;
    }
    *out = this.now(|s| match sampler_state(state) {
        Some(n) => s.samplers[stage as usize][n as usize],
        None => s.stages[stage as usize][state as usize],
    });
    S_OK
}
unsafe extern "win64" fn SetTextureStageState(this: D, stage: u32, state: u32, value: u32) -> Hresult {
    match sampler_state(state) {
        Some(n) if stage < 8 => this.set_sampler(stage as usize, n, value),
        Some(_) => {}
        None => this.set_stage(stage, state, value),
    }
    S_OK
}
unsafe extern "win64" fn GetInfo(_this: D, _kind: u32, _out: usize, _size: u32) -> Hresult {
    S_FALSE
}

// --- Vertices, shaders and drawing ---

unsafe extern "win64" fn DrawIndexedPrimitive(this: D, primitive: u32, _first: u32, _vertices: u32, start: u32, count: u32) -> Hresult {
    let base = this.now(|s| s.base);
    this.object().draw_indexed(primitive, base as i32, start, count)
}
unsafe extern "win64" fn ProcessVertices(this: D, start: u32, to: u32, count: u32, buffer: This<Buffer>, flags: u32) -> Hresult {
    let Some(buffer) = buffer.get() else { return INVALID_CALL };
    process_to_buffer(&this.object(), start, to, count, &buffer, None, flags)
}
/// The meaning of the registers of vertex shaders without declarations.
fn meaning_of(register: u32) -> Option<Usage> {
    Some(match register {
        0 => (meaning::POSITION, 0),
        1 => (meaning::BLEND_WEIGHT, 0),
        2 => (meaning::BLEND_INDICES, 0),
        3 => (meaning::NORMAL, 0),
        4 => (meaning::POINT_SIZE, 0),
        5 | 6 => (meaning::COLOR, register - 5),
        7..=14 => (meaning::TEXCOORD, register - 7),
        15 => (meaning::POSITION, 1),
        16 => (meaning::NORMAL, 1),
        _ => return None,
    })
}
/// Takes the description of vertices apart: what they contain, and constants. Also returns how many tokens it has.
unsafe fn read_declaration(tokens: *const u32) -> Option<(Vec<VertexElement>, Vec<(u32, [f32; 4])>, usize)> {
    const STREAM: u32 = 1;
    const DATA: u32 = 2;
    const TESSELLATOR: u32 = 3;
    const CONSTANTS: u32 = 4;
    const EXTENSION: u32 = 5;
    const END: u32 = 7;
    const MOST: usize = 4096;
    let (mut elements, mut constants) = (Vec::new(), Vec::new());
    let (mut stream, mut offset, mut i) = (0, 0, 0);
    while i < MOST {
        let token = tokens.add(i).read_unaligned();
        i += 1;
        match token >> 29 {
            STREAM => (stream, offset) = (token as u16 & 15, 0),
            DATA if token & 1 << 28 != 0 => offset += (token >> 16 & 15) as u16 * 4,
            DATA => {
                let (usage, index) = meaning_of(token & 31)?;
                let kind = (token >> 16 & 15) as u8;
                let e = VertexElement { stream, offset, kind, method: 0, usage: usage as u8, index: index as u8 };
                offset += e.format()?.1 as u16;
                elements.push(e);
            }
            // For curved surfaces: the place on them, or the normal, which comes from the positions.
            TESSELLATOR => {
                let (usage, index) = meaning_of(token & 31)?;
                let result = VertexElement { stream, offset: 0, kind: 1, method: 4, usage: usage as u8, index: index as u8 };
                if token & 1 << 28 != 0 {
                    elements.push(result);
                } else {
                    let (from, from_index) = meaning_of(token >> 20 & 15)?;
                    let is_source = |e: &&VertexElement| (u32::from(e.usage), u32::from(e.index)) == (from, from_index);
                    if let Some(source) = elements.iter().find(is_source).copied() {
                        elements.push(VertexElement { method: 3, usage: result.usage, index: result.index, ..source });
                    }
                }
            }
            CONSTANTS => {
                let (first, count) = (token & 127, token >> 25 & 15);
                for n in 0..count {
                    let value = (tokens.add(i) as *const [f32; 4]).read_unaligned();
                    constants.push((first + n, value));
                    i += 4;
                }
            }
            EXTENSION => i += (token >> 24 & 31) as usize,
            END => return Some((elements, constants, i)),
            _ => {}
        }
    }
    None
}
unsafe extern "win64" fn CreateVertexShader(this: D, declaration: *const u32, code: *const u32, out: *mut u32, _usage: u32) -> Hresult {
    if declaration.is_null() || out.is_null() {
        return INVALID_CALL;
    }
    let device = this.object();
    let Some((elements, constants, len)) = read_declaration(declaration) else { return INVALID_CALL };
    let program = if code.is_null() {
        None
    } else {
        let Some(len) = super::shader::Program::length(code) else { return INVALID_CALL };
        let words = std::slice::from_raw_parts(code, len);
        let mut parsed = match super::shader::Program::parse(words) {
            Ok(parsed) => parsed,
            Err(e) => {
                once(format!("a vertex shader cannot be read: {e}"));
                return INVALID_CALL;
            }
        };
        let inputs: Vec<(u32, Usage)> = parsed.used_inputs().into_iter().filter_map(|r| Some((r, meaning_of(r)?))).collect();
        parsed.declare_inputs(&inputs);
        Some(Program::from_code(&device, parsed))
    };
    let shader = VertexShader {
        declaration: Declaration::new(&device, elements), tokens: std::slice::from_raw_parts(declaration, len).to_vec(), program,
        constants,
    };
    *out = add(&this, Handle::Vertex(shader));
    S_OK
}
unsafe extern "win64" fn SetVertexShader(this: D, number: u32) -> Hresult {
    let dirty = dirty::SHADERS | dirty::VERTICES | dirty::VERTEX_CONSTANTS | dirty::STATE;
    if number & 1 == 0 {
        if this.now(|s| s.fvf == number && s.vertex.is_none() && s.declaration.is_none()) && this.lock().recording.is_none() {
            return S_OK;
        }
        this.set(Key::Vertex, dirty, |s| s.vertex = None);
        this.set(Key::Declaration, dirty, |s| (s.declaration, s.fvf) = (None, number));
        return S_OK;
    }
    let Some(Handle::Vertex(shader)) = find(&this, number) else { return INVALID_CALL };
    for (n, value) in &shader.constants {
        this.set_floats(0, *n, value, 1);
    }
    this.set(Key::Vertex, dirty, |s| s.vertex = shader.program.clone());
    this.set(Key::Declaration, dirty, |s| (s.declaration, s.fvf) = (Some(shader.declaration.clone()), 0));
    S_OK
}
unsafe extern "win64" fn GetVertexShader(this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let (declaration, fvf) = this.now(|s| (s.declaration.clone(), s.fvf));
    *out = match declaration {
        Some(d) => number_of(&this, |h| matches!(h, Handle::Vertex(v) if v.declaration == d)),
        None => fvf,
    };
    S_OK
}
unsafe extern "win64" fn DeleteVertexShader(this: D, number: u32) -> Hresult {
    remove(&this, number)
}
unsafe extern "win64" fn GetVertexShaderDeclaration(this: D, number: u32, out: *mut u32, size: *mut u32) -> Hresult {
    let Some(Handle::Vertex(shader)) = find(&this, number) else { return INVALID_CALL };
    give_code(&shader.tokens, out, size)
}
unsafe extern "win64" fn GetVertexShaderFunction(this: D, number: u32, out: *mut u32, size: *mut u32) -> Hresult {
    let Some(Handle::Vertex(VertexShader { program: Some(program), .. })) = find(&this, number) else { return INVALID_CALL };
    give_code(program.code.words(), out, size)
}
unsafe extern "win64" fn CreatePixelShader(this: D, code: *const u32, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    match Program::new(&this.object(), code, true) {
        Ok(program) => {
            *out = add(&this, Handle::Pixel(program));
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn SetPixelShader(this: D, number: u32) -> Hresult {
    let new = match find(&this, number) {
        Some(Handle::Pixel(program)) => Some(program),
        None if number == 0 => None,
        _ => return INVALID_CALL,
    };
    this.set(Key::Pixel, dirty::SHADERS | dirty::PIXEL_CONSTANTS | dirty::TEXTURES, |s| s.pixel = new);
    S_OK
}
unsafe extern "win64" fn GetPixelShader(this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let pixel = this.now(|s| s.pixel.clone());
    *out = pixel.map_or(0, |p| number_of(&this, |h| matches!(h, Handle::Pixel(q) if *q == p)));
    S_OK
}
unsafe extern "win64" fn DeletePixelShader(this: D, number: u32) -> Hresult {
    remove(&this, number)
}
unsafe extern "win64" fn GetPixelShaderFunction(this: D, number: u32, out: *mut u32, size: *mut u32) -> Hresult {
    let Some(Handle::Pixel(program)) = find(&this, number) else { return INVALID_CALL };
    give_code(program.code.words(), out, size)
}
unsafe extern "win64" fn SetConstant<const STAGE: usize>(this: D, start: u32, data: *const [f32; 4], count: u32) -> Hresult {
    this.set_floats(STAGE, start, data, count)
}
unsafe extern "win64" fn GetConstant<const STAGE: usize>(this: D, start: u32, out: *mut [f32; 4], count: u32) -> Hresult {
    this.get_floats(STAGE, start, out, count)
}
unsafe extern "win64" fn SetStreamSource(this: D, n: u32, buffer: This<Buffer>, stride: u32) -> Hresult {
    if n as usize >= STREAMS {
        return INVALID_CALL;
    }
    let buffer = buffer.get();
    this.set(Key::Stream(n as usize), dirty::VERTICES, |s| s.streams[n as usize] = Stream { buffer, offset: 0, stride });
    S_OK
}
unsafe extern "win64" fn GetStreamSource(this: D, n: u32, out: *mut usize, stride: *mut u32) -> Hresult {
    if n as usize >= STREAMS || out.is_null() {
        return INVALID_CALL;
    }
    let stream = this.now(|s| s.streams[n as usize].clone());
    if let Some(stride) = stride.as_mut() {
        *stride = stream.stride;
    }
    *out = stream.buffer.map_or(0, |b| b.give());
    S_OK
}
unsafe extern "win64" fn SetIndices(this: D, buffer: This<Buffer>, base: u32) -> Hresult {
    let buffer = buffer.get();
    this.set(Key::Indices, dirty::INDICES, |s| (s.indices, s.base) = (buffer, base));
    S_OK
}
unsafe extern "win64" fn GetIndices(this: D, out: *mut usize, base: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let (buffer, first) = this.now(|s| (s.indices.clone(), s.base));
    if let Some(base) = base.as_mut() {
        *base = first;
    }
    *out = buffer.map_or(0, |b| b.give());
    S_OK
}
