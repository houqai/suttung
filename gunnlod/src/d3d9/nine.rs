//! The methods of IDirect3DDevice9 and IDirect3DDevice9Ex that Direct3D 8 does not have in this form.
use super::blit;
use super::common::*;
use super::device::{constants_of, Device};
use super::draw::dirty;
use super::objects::{Declaration, Program, Query, VertexElement};
use super::patches::*;
use super::process::process_to_buffer;
use super::resource::{self, *};
use super::settings::*;
use super::swap::{self, samples, Parameters, SwapChain};
use crate::com::*;
use crate::screen::Ramp;

const DEVICE9: Guid = guid(0xd0223b96, 0xbf7a, 0x43fd, 0x92bd_a43b0d82b9eb);
const DEVICE9_EX: Guid = guid(0xb18b10ce, 0x2649, 0x405a, 0x870f_95f777d4313a);

pub fn interfaces(is_ex: bool) -> &'static [Interface] {
    macro_rules! nine {
        ($($id:expr),*) => {
            interfaces!(Device, "IDirect3DDevice9"; [$($id),*] {
                TestCooperativeLevel GetAvailableTextureMem EvictManagedResources GetDirect3D GetCapabilities GetDisplayMode
                GetCreationParameters SetCursorProperties SetCursorPosition ShowCursor CreateAdditionalSwapChain GetSwapChain
                GetNumberOfSwapChains Reset Present GetBackBuffer GetRasterStatus SetDialogBoxMode SetGammaRamp GetGammaRamp
                CreateTexture CreateVolumeTexture CreateCubeTexture CreateVertexBuffer CreateIndexBuffer CreateRenderTarget
                CreateDepthStencilSurface UpdateSurface UpdateTexture GetRenderTargetData GetFrontBufferData StretchRect ColorFill
                CreateOffscreenPlainSurface SetRenderTarget GetRenderTarget SetDepthStencilSurface GetDepthStencilSurface
                BeginScene EndScene Clear SetTransform GetTransform MultiplyTransform SetViewport GetViewport SetMaterial
                GetMaterial SetLight GetLight LightEnable GetLightEnable SetClipPlane GetClipPlane SetRenderState GetRenderState
                CreateStateBlock BeginStateBlock EndStateBlock SetClipStatus GetClipStatus GetTexture SetTexture
                GetTextureStageState SetTextureStageState GetSamplerState SetSamplerState ValidateDevice SetPaletteEntries
                GetPaletteEntries SetCurrentTexturePalette GetCurrentTexturePalette SetScissorRect GetScissorRect
                SetSoftwareVertexProcessing GetSoftwareVertexProcessing SetNPatchMode GetNPatchMode DrawPrimitive
                DrawIndexedPrimitive DrawPrimitiveUP DrawIndexedPrimitiveUP ProcessVertices CreateVertexDeclaration
                SetVertexDeclaration GetVertexDeclaration SetFVF GetFVF CreateVertexShader SetVertexShader GetVertexShader
                (SetFloats::<0>) (GetFloats::<0>) (SetIntegers::<0>) (GetIntegers::<0>) (SetBools::<0>) (GetBools::<0>)
                SetStreamSource GetStreamSource SetStreamSourceFreq GetStreamSourceFreq SetIndices GetIndices CreatePixelShader
                SetPixelShader GetPixelShader
                (SetFloats::<1>) (GetFloats::<1>) (SetIntegers::<1>) (GetIntegers::<1>) (SetBools::<1>) (GetBools::<1>)
                DrawRectPatch DrawTriPatch DeletePatch CreateQuery
                "SetConvolutionMonoKernel@20" "ComposeRects@36" PresentEx GetGPUThreadPriority SetGPUThreadPriority WaitForVBlank
                CheckResourceResidency SetMaximumFrameLatency GetMaximumFrameLatency CheckDeviceState CreateRenderTargetEx
                CreateOffscreenPlainSurfaceEx CreateDepthStencilSurfaceEx ResetEx GetDisplayModeEx
            })
        };
    }
    if is_ex { nine!(DEVICE9, DEVICE9_EX) } else { nine!(DEVICE9) }
}

unsafe extern "win64" fn EvictManagedResources(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetDisplayMode(_this: D, _chain: u32, out: *mut [u32; 4]) -> Hresult {
    super::factory::display_mode(out)
}
unsafe extern "win64" fn CreateAdditionalSwapChain(this: D, p: *mut Parameters, out: *mut usize) -> Hresult {
    let (Some(p), false) = (p.as_mut(), out.is_null()) else { return INVALID_CALL };
    *out = 0;
    if p.window == 0 {
        p.window = this.creation.window;
    }
    match SwapChain::new(&this.object(), p) {
        Ok(chain) => {
            chain.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn GetSwapChain(this: D, index: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let Some(chain) = this.chain(index) else { return INVALID_CALL };
    chain.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetNumberOfSwapChains(this: D) -> u32 {
    this.lock().chains.len() as u32
}
unsafe extern "win64" fn Reset(this: D, p: *mut Parameters) -> Hresult {
    p.as_mut().map_or(INVALID_CALL, |p| this.object().reset(p))
}
unsafe extern "win64" fn ResetEx(this: D, p: *mut Parameters, _mode: usize) -> Hresult {
    Reset(this, p)
}
unsafe extern "win64" fn Present(this: D, source: *const [i32; 4], target: *const [i32; 4], window: usize, _dirty: usize) -> Hresult {
    let Some(chain) = this.chain(0) else { return INVALID_CALL };
    chain.present(region_of(source), region_of(target), window)
}
unsafe extern "win64" fn PresentEx(
    this: D, source: *const [i32; 4], target: *const [i32; 4], window: usize, dirty: usize, _flags: u32,
) -> Hresult {
    Present(this, source, target, window, dirty)
}
unsafe extern "win64" fn GetBackBuffer(this: D, chain: u32, index: u32, kind: u32, out: *mut usize) -> Hresult {
    let Some(chain) = this.chain(chain) else { return INVALID_CALL };
    swap::GetBackBuffer(from_address(chain.address()), index, kind, out)
}
unsafe extern "win64" fn GetRasterStatus(_this: D, _chain: u32, out: *mut [u32; 2]) -> Hresult {
    swap::raster_status(out)
}
unsafe extern "win64" fn SetDialogBoxMode(_this: D, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetGammaRamp(this: D, chain: u32, _flags: u32, ramp: *const Ramp) {
    if let (Some(chain), Some(ramp)) = (this.chain(chain), ramp.as_ref()) {
        chain.set_ramp(ramp);
    }
}
unsafe extern "win64" fn GetGammaRamp(this: D, chain: u32, out: *mut Ramp) {
    if let (Some(chain), Some(out)) = (this.chain(chain), out.as_mut()) {
        *out = chain.ramp();
    }
}

// --- New objects ---

unsafe extern "win64" fn CreateTexture(
    this: D, width: u32, height: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    this.object().give_shared_texture(desc(kind::TEXTURE, [width, height, 1], levels, usage, format, pool, 1), out, shared)
}
unsafe extern "win64" fn CreateVolumeTexture(
    this: D, width: u32, height: u32, depth: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize,
    shared: *mut usize,
) -> Hresult {
    this.object().give_shared_texture(desc(kind::VOLUME_TEXTURE, [width, height, depth], levels, usage, format, pool, 1), out, shared)
}
unsafe extern "win64" fn CreateCubeTexture(
    this: D, size: u32, levels: u32, usage: u32, format: u32, pool: u32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    this.object().give_shared_texture(desc(kind::CUBE_TEXTURE, [size, size, 1], levels, usage, format, pool, 1), out, shared)
}
/// The buffers of a device are in the memory of the program, and only go to the graphics card when it draws.
fn no_shared_buffers(shared: usize) -> bool {
    if shared != 0 {
        crate::once("Direct3D 9Ex: shared buffers are not supported".into());
    }
    shared != 0
}
unsafe extern "win64" fn CreateVertexBuffer(
    this: D, size: u32, usage: u32, fvf: u32, pool: u32, out: *mut usize, shared: usize,
) -> Hresult {
    if no_shared_buffers(shared) {
        return INVALID_CALL;
    }
    this.object().give_buffer(false, size, usage, fvf, pool, out)
}
unsafe extern "win64" fn CreateIndexBuffer(
    this: D, size: u32, usage: u32, format: u32, pool: u32, out: *mut usize, shared: usize,
) -> Hresult {
    if no_shared_buffers(shared) {
        return INVALID_CALL;
    }
    this.object().give_buffer(true, size, usage, format, pool, out)
}
unsafe fn new_target(
    this: D, size: [u32; 2], format: u32, sampling: [u32; 2], usage: u32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    let Some(samples) = samples(&this, sampling[0], sampling[1]) else { return INVALID_CALL };
    let desc = desc(kind::SURFACE, [size[0], size[1], 1], 1, usage, format, DEFAULT, samples);
    this.object().give_shared_texture(desc, out, shared)
}
unsafe extern "win64" fn CreateRenderTarget(
    this: D, width: u32, height: u32, format: u32, samples: u32, quality: u32, _can_lock: i32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    new_target(this, [width, height], format, [samples, quality], usage::RENDER_TARGET, out, shared)
}
unsafe extern "win64" fn CreateRenderTargetEx(
    this: D, width: u32, height: u32, format: u32, samples: u32, quality: u32, _can_lock: i32, out: *mut usize, shared: *mut usize,
    _usage: u32,
) -> Hresult {
    new_target(this, [width, height], format, [samples, quality], usage::RENDER_TARGET, out, shared)
}
unsafe extern "win64" fn CreateDepthStencilSurface(
    this: D, width: u32, height: u32, format: u32, samples: u32, quality: u32, _discard: i32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    new_target(this, [width, height], format, [samples, quality], usage::DEPTH_STENCIL, out, shared)
}
unsafe extern "win64" fn CreateDepthStencilSurfaceEx(
    this: D, width: u32, height: u32, format: u32, samples: u32, quality: u32, _discard: i32, out: *mut usize, shared: *mut usize,
    _usage: u32,
) -> Hresult {
    new_target(this, [width, height], format, [samples, quality], usage::DEPTH_STENCIL, out, shared)
}
unsafe extern "win64" fn CreateOffscreenPlainSurface(
    this: D, width: u32, height: u32, format: u32, pool: u32, out: *mut usize, shared: *mut usize,
) -> Hresult {
    this.object().give_shared_texture(desc(kind::SURFACE, [width, height, 1], 1, 0, format, pool, 1), out, shared)
}
unsafe extern "win64" fn CreateOffscreenPlainSurfaceEx(
    this: D, width: u32, height: u32, format: u32, pool: u32, out: *mut usize, shared: *mut usize, _usage: u32,
) -> Hresult {
    CreateOffscreenPlainSurface(this, width, height, format, pool, out, shared)
}
unsafe extern "win64" fn CreateQuery(this: D, kind: u32, out: *mut usize) -> Hresult {
    let Some(query) = Query::new(&this.object(), kind) else { return NOT_AVAILABLE };
    // A program without a place for it only wants to know whether it exists.
    query.give_to(out);
    S_OK
}

// --- Copies ---

unsafe extern "win64" fn UpdateSurface(
    this: D, from: This<Surface>, part: *const [i32; 4], to: This<Surface>, at: *const [i32; 2],
) -> Hresult {
    let (Some(from), Some(to)) = (from.get(), to.get()) else { return INVALID_CALL };
    let at = at.as_ref().map_or([0; 2], |p| p.map(|n| n.max(0) as u32));
    this.copy(&from.texture(), from.sub, region_of(part), &to.texture(), to.sub, at)
}
unsafe extern "win64" fn GetRenderTargetData(_this: D, from: This<Surface>, to: This<Surface>) -> Hresult {
    let (Some(from), Some(to)) = (from.get(), to.get()) else { return INVALID_CALL };
    from.texture().copy_to(from.sub, None, &to.texture(), to.sub, [0; 2])
}
unsafe extern "win64" fn GetFrontBufferData(this: D, chain: u32, to: This<Surface>) -> Hresult {
    let (Some(chain), Some(to)) = (this.chain(chain), to.get()) else { return INVALID_CALL };
    chain.buffer().copy_to(0, None, &to.texture(), to.sub, [0; 2])
}
unsafe extern "win64" fn StretchRect(
    this: D, from: This<Surface>, source: *const [i32; 4], to: This<Surface>, target: *const [i32; 4], filter: u32,
) -> Hresult {
    const LINEAR: u32 = 2;
    let (Some(from), Some(to)) = (from.get(), to.get()) else { return INVALID_CALL };
    let (texture, target_texture) = (from.texture(), to.texture());
    if texture.desc.pool != DEFAULT || target_texture.desc.pool != DEFAULT {
        return INVALID_CALL;
    }
    let (source, target) = (region_of(source), region_of(target));
    let done = blit::stretch(&this, &texture, from.sub, source, &target_texture, to.sub, target, filter >= LINEAR);
    if done { S_OK } else { INVALID_CALL }
}
unsafe extern "win64" fn ColorFill(this: D, surface: This<Surface>, part: *const [i32; 4], color: u32) -> Hresult {
    let Some(surface) = surface.get() else { return INVALID_CALL };
    let _pool = crate::metal::Pool::new();
    blit::fill(&this, &surface.texture(), surface.sub, region_of(part), color)
}
unsafe extern "win64" fn SetRenderTarget(this: D, index: u32, surface: This<Surface>) -> Hresult {
    this.set_target(index as usize, target_of(surface))
}
unsafe extern "win64" fn GetRenderTarget(this: D, index: u32, out: *mut usize) -> Hresult {
    if out.is_null() || index >= 4 {
        return INVALID_CALL;
    }
    *out = 0;
    let target = this.lock().targets[index as usize].clone();
    give_target(target, out)
}
unsafe extern "win64" fn SetDepthStencilSurface(this: D, surface: This<Surface>) -> Hresult {
    this.set_depth(target_of(surface))
}

// --- Settings ---

unsafe extern "win64" fn CreateStateBlock(this: D, kind: u32, out: *mut usize) -> Hresult {
    let (Some(block), false) = (this.object().new_block(kind), out.is_null()) else { return INVALID_CALL };
    block.give_to(out);
    S_OK
}
unsafe extern "win64" fn EndStateBlock(this: D, out: *mut usize) -> Hresult {
    let (Some(block), false) = (this.object().end_block(), out.is_null()) else { return INVALID_CALL };
    block.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetTextureStageState(this: D, stage: u32, state: u32, out: *mut u32) -> Hresult {
    if out.is_null() || stage >= 8 || state as usize >= tss::COUNT {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.stages[stage as usize][state as usize]);
    S_OK
}
unsafe extern "win64" fn SetTextureStageState(this: D, stage: u32, state: u32, value: u32) -> Hresult {
    this.set_stage(stage, state, value);
    S_OK
}
unsafe extern "win64" fn GetSamplerState(this: D, slot: u32, state: u32, out: *mut u32) -> Hresult {
    let Some(slot) = Device::sampler_slot(slot).filter(|_| !out.is_null() && (state as usize) < sampler::COUNT) else {
        return INVALID_CALL;
    };
    *out = this.now(|s| s.samplers[slot][state as usize]);
    S_OK
}
unsafe extern "win64" fn SetSamplerState(this: D, slot: u32, state: u32, value: u32) -> Hresult {
    if let Some(slot) = Device::sampler_slot(slot) {
        this.set_sampler(slot, state, value);
    }
    S_OK
}
unsafe extern "win64" fn SetScissorRect(this: D, rect: *const [i32; 4]) -> Hresult {
    let Some(rect) = rect.as_ref().copied() else { return INVALID_CALL };
    this.set(Key::Scissor, dirty::FIXED, |s| s.scissor = rect);
    S_OK
}
unsafe extern "win64" fn GetScissorRect(this: D, out: *mut [i32; 4]) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.scissor);
    S_OK
}
unsafe extern "win64" fn SetSoftwareVertexProcessing(_this: D, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetSoftwareVertexProcessing(_this: D) -> i32 {
    0
}
unsafe extern "win64" fn SetNPatchMode(this: D, segments: f32) -> Hresult {
    this.lock().round_segments = segments;
    S_OK
}
unsafe extern "win64" fn GetNPatchMode(this: D) -> f32 {
    this.lock().round_segments
}

// --- Vertices, shaders and drawing ---

unsafe extern "win64" fn DrawIndexedPrimitive(
    this: D, primitive: u32, base: i32, _first: u32, _vertices: u32, start: u32, count: u32,
) -> Hresult {
    this.object().draw_indexed(primitive, base, start, count)
}
unsafe extern "win64" fn ProcessVertices(
    this: D, start: u32, to: u32, count: u32, buffer: This<resource::Buffer>, declaration: This<Declaration>, flags: u32,
) -> Hresult {
    let Some(buffer) = buffer.get() else { return INVALID_CALL };
    process_to_buffer(&this.object(), start, to, count, &buffer, declaration.get(), flags)
}
unsafe extern "win64" fn CreateVertexDeclaration(this: D, elements: *const VertexElement, out: *mut usize) -> Hresult {
    let (Some(elements), false) = (Declaration::read(elements), out.is_null()) else { return INVALID_CALL };
    Declaration::new(&this.object(), elements).give_to(out);
    S_OK
}
unsafe extern "win64" fn SetVertexDeclaration(this: D, declaration: This<Declaration>) -> Hresult {
    let new = declaration.get();
    this.set(Key::Declaration, dirty::SHADERS | dirty::VERTICES, |s| (s.declaration, s.fvf) = (new, 0));
    S_OK
}
unsafe extern "win64" fn GetVertexDeclaration(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let (declaration, fvf) = this.now(|s| (s.declaration.clone(), s.fvf));
    let device = this.object();
    let declaration = declaration.or_else(|| (fvf != 0).then(|| device.lock().declaration_of(&device, fvf)));
    if let Some(d) = declaration {
        d.give_to(out);
    }
    S_OK
}
unsafe extern "win64" fn SetFVF(this: D, fvf: u32) -> Hresult {
    if fvf != 0 && this.now(|s| s.fvf != fvf || s.declaration.is_some()) || this.lock().recording.is_some() {
        this.set(Key::Declaration, dirty::SHADERS | dirty::VERTICES, |s| (s.declaration, s.fvf) = (None, fvf));
    }
    S_OK
}
unsafe extern "win64" fn GetFVF(this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.fvf);
    S_OK
}
unsafe fn create_shader(this: D, code: *const u32, out: *mut usize, is_pixel: bool) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    match Program::new(&this.object(), code, is_pixel) {
        Ok(program) => {
            program.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn CreateVertexShader(this: D, code: *const u32, out: *mut usize) -> Hresult {
    create_shader(this, code, out, false)
}
unsafe extern "win64" fn CreatePixelShader(this: D, code: *const u32, out: *mut usize) -> Hresult {
    create_shader(this, code, out, true)
}
unsafe extern "win64" fn SetVertexShader(this: D, shader: This<Program>) -> Hresult {
    let new = shader.get();
    if this.now(|s| s.vertex != new) || this.lock().recording.is_some() {
        let dirty = dirty::SHADERS | dirty::VERTICES | dirty::VERTEX_CONSTANTS | dirty::STATE;
        this.set(Key::Vertex, dirty, |s| s.vertex = new);
    }
    S_OK
}
unsafe extern "win64" fn SetPixelShader(this: D, shader: This<Program>) -> Hresult {
    let new = shader.get();
    if this.now(|s| s.pixel != new) || this.lock().recording.is_some() {
        this.set(Key::Pixel, dirty::SHADERS | dirty::PIXEL_CONSTANTS | dirty::TEXTURES, |s| s.pixel = new);
    }
    S_OK
}
unsafe fn give<T: Class>(object: Option<Ref<T>>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = object.map_or(0, |o| o.give());
    S_OK
}
unsafe extern "win64" fn GetVertexShader(this: D, out: *mut usize) -> Hresult {
    give(this.now(|s| s.vertex.clone()), out)
}
unsafe extern "win64" fn GetPixelShader(this: D, out: *mut usize) -> Hresult {
    give(this.now(|s| s.pixel.clone()), out)
}
unsafe extern "win64" fn SetFloats<const STAGE: usize>(this: D, start: u32, data: *const [f32; 4], count: u32) -> Hresult {
    this.set_floats(STAGE, start, data, count)
}
unsafe extern "win64" fn GetFloats<const STAGE: usize>(this: D, start: u32, out: *mut [f32; 4], count: u32) -> Hresult {
    this.get_floats(STAGE, start, out, count)
}
fn is_in_range(start: u32, count: u32) -> bool {
    start.checked_add(count).is_some_and(|end| end <= 16)
}
unsafe extern "win64" fn SetIntegers<const STAGE: usize>(this: D, start: u32, data: *const [i32; 4], count: u32) -> Hresult {
    if data.is_null() || !is_in_range(start, count) {
        return INVALID_CALL;
    }
    for i in 0..count as usize {
        let (n, value) = (start as usize + i, data.add(i).read_unaligned());
        this.set(Key::Integer(STAGE, n), constants_of(STAGE), |s| s.constants[STAGE].integers[n] = value);
    }
    S_OK
}
unsafe extern "win64" fn GetIntegers<const STAGE: usize>(this: D, start: u32, out: *mut [i32; 4], count: u32) -> Hresult {
    if out.is_null() || !is_in_range(start, count) {
        return INVALID_CALL;
    }
    this.now(|s| std::ptr::copy_nonoverlapping(s.constants[STAGE].integers[start as usize..].as_ptr(), out, count as usize));
    S_OK
}
unsafe extern "win64" fn SetBools<const STAGE: usize>(this: D, start: u32, data: *const u32, count: u32) -> Hresult {
    if data.is_null() || !is_in_range(start, count) {
        return INVALID_CALL;
    }
    for i in 0..count as usize {
        let (n, value) = (start as usize + i, data.add(i).read_unaligned());
        this.set(Key::Bool(STAGE, n), constants_of(STAGE), |s| s.constants[STAGE].bools[n] = value);
    }
    S_OK
}
unsafe extern "win64" fn GetBools<const STAGE: usize>(this: D, start: u32, out: *mut u32, count: u32) -> Hresult {
    if out.is_null() || !is_in_range(start, count) {
        return INVALID_CALL;
    }
    this.now(|s| std::ptr::copy_nonoverlapping(s.constants[STAGE].bools[start as usize..].as_ptr(), out, count as usize));
    S_OK
}
unsafe extern "win64" fn SetStreamSource(this: D, n: u32, buffer: This<resource::Buffer>, offset: u32, stride: u32) -> Hresult {
    if n as usize >= STREAMS {
        return INVALID_CALL;
    }
    let buffer = buffer.get();
    this.set(Key::Stream(n as usize), dirty::VERTICES, |s| s.streams[n as usize] = Stream { buffer, offset, stride });
    S_OK
}
unsafe extern "win64" fn GetStreamSource(this: D, n: u32, out: *mut usize, offset: *mut u32, stride: *mut u32) -> Hresult {
    if n as usize >= STREAMS {
        return INVALID_CALL;
    }
    let stream = this.now(|s| s.streams[n as usize].clone());
    if let Some(offset) = offset.as_mut() {
        *offset = stream.offset;
    }
    if let Some(stride) = stride.as_mut() {
        *stride = stream.stride;
    }
    give(stream.buffer, out)
}
unsafe extern "win64" fn SetStreamSourceFreq(this: D, n: u32, value: u32) -> Hresult {
    if n as usize >= STREAMS || value == 0 {
        return INVALID_CALL;
    }
    this.set(Key::Frequency(n as usize), dirty::VERTICES, |s| s.frequencies[n as usize] = value);
    S_OK
}
unsafe extern "win64" fn GetStreamSourceFreq(this: D, n: u32, out: *mut u32) -> Hresult {
    if n as usize >= STREAMS || out.is_null() {
        return INVALID_CALL;
    }
    *out = this.now(|s| s.frequencies[n as usize]);
    S_OK
}
unsafe extern "win64" fn SetIndices(this: D, buffer: This<resource::Buffer>) -> Hresult {
    let buffer = buffer.get();
    this.set(Key::Indices, dirty::INDICES, |s| s.indices = buffer);
    S_OK
}
unsafe extern "win64" fn GetIndices(this: D, out: *mut usize) -> Hresult {
    give(this.now(|s| s.indices.clone()), out)
}

// --- IDirect3DDevice9Ex ---

unsafe extern "win64" fn GetGPUThreadPriority(_this: D, out: *mut i32) -> Hresult {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetGPUThreadPriority(_this: D, _priority: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn WaitForVBlank(_this: D, _chain: u32) -> Hresult {
    std::thread::sleep(std::time::Duration::from_millis(8));
    S_OK
}
unsafe extern "win64" fn CheckResourceResidency(_this: D, _resources: usize, _count: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetMaximumFrameLatency(this: D, frames: u32) -> Hresult {
    const USUAL: u32 = 3;
    this.eleven.latency.store(if frames == 0 { USUAL } else { frames.min(20) }, std::sync::atomic::Ordering::SeqCst);
    S_OK
}
unsafe extern "win64" fn GetMaximumFrameLatency(this: D, out: *mut u32) -> Hresult {
    *out = this.eleven.latency.load(std::sync::atomic::Ordering::SeqCst);
    S_OK
}
unsafe extern "win64" fn CheckDeviceState(_this: D, _window: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetDisplayModeEx(_this: D, _chain: u32, out: *mut [u32; 6], rotation: *mut u32) -> Hresult {
    super::factory::display_mode_ex(out, rotation)
}
