//! The device, which makes all other objects.
use crate::calls::ten;
use crate::com::*;
use crate::context::Context;
use crate::dxgi::{self, Adapter};
use crate::format::{self, format};
use crate::memory::Gpu;
use crate::metal::{self, Id, Pool};
use crate::resource::{self, create, Data, Desc, Dimension};
use crate::shared;
use crate::state::*;
use crate::once;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};

const ID3D11_DEVICE: Guid = guid(0xdb6f6ddb, 0xac77, 0x4e88, 0x8253_819df9bbf140);
const ID3D11_DEVICE1: Guid = guid(0xa04bfb29, 0x08ef, 0x43d6, 0xa49c_a9bdbdcbe686);
pub const ID3D11_MULTITHREAD: Guid = guid(0x9b7e4e00, 0x342c, 0x4106, 0xa19f_4f2704f689f0);

const DXGI_ERROR_UNSUPPORTED: Hresult = 0x887a_0004;

pub struct Device {
    pub gpu: Arc<Gpu>,
    level: u32,
    flags: u32,
    pub is_ten: bool,
    context: OnceLock<Ref<Context>>,
    pub adapter: Ref<Adapter>,
    /// How many frames the program may be ahead of the screen.
    pub latency: AtomicU32,
    exception_mode: AtomicU32,
}
/// The device of an object that belongs to it.
pub struct Owner(Back<Device>);
impl Owner {
    pub fn new(device: &Ref<Device>) -> Owner {
        Owner(Back::new(device))
    }
    pub fn used(&self, yes: bool) {
        self.0.used(yes);
    }
    pub fn device(&self) -> Ref<Device> {
        self.0.get()
    }
}

impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        use crate::context::{PIXEL as PS, VERTEX as VS};
        const GS: usize = 2;
        let all = interfaces!(Device, "ID3D11Device";
            [ID3D11_DEVICE, ID3D11_DEVICE1] {
                CreateBuffer CreateTexture1D CreateTexture2D CreateTexture3D
                (resource::CreateShaderResourceView) (resource::CreateUnorderedAccessView)
                (resource::CreateRenderTargetView) (resource::CreateDepthStencilView)
                CreateInputLayout CreateVertexShader CreateGeometryShader CreateGeometryShaderWithStreamOutput
                CreatePixelShader CreateHullShader CreateDomainShader CreateComputeShader "CreateClassLinkage"
                CreateBlendState CreateDepthStencilState CreateRasterizerState CreateSamplerState
                CreateQuery CreatePredicate CreateCounter CreateDeferredContext (shared::OpenSharedResource)
                CheckFormatSupport CheckMultisampleQualityLevels CheckCounterInfo CheckCounter CheckFeatureSupport
                (get_private::<Device>) (set_private::<Device>) (set_private_interface::<Device>)
                GetFeatureLevel GetCreationFlags GetDeviceRemovedReason GetImmediateContext SetExceptionMode GetExceptionMode
                (GetImmediateContext) CreateDeferredContext1 CreateBlendState1 CreateRasterizerState1
                "CreateDeviceContextState" (shared::OpenSharedResource1) (shared::OpenSharedResourceByName)
            }
            [dxgi::IDXGI_DEVICE, dxgi::IDXGI_DEVICE1, dxgi::IDXGI_DEVICE2, dxgi::IDXGI_DEVICE3, dxgi::IDXGI_OBJECT] {
                (set_private::<Device>) (set_private_interface::<Device>) (get_private::<Device>) GetParent GetAdapter
                "CreateSurface" "QueryResourceResidency" SetGPUThreadPriority GetGPUThreadPriority
                SetMaximumFrameLatency GetMaximumFrameLatency OfferResources ReclaimResources "EnqueueSetEvent" Trim
            }
            [ID3D11_MULTITHREAD] {
                (Nothing::<Device>) (Nothing::<Device>) (SetMultithreadProtected::<Device>)
                (GetMultithreadProtected::<Device>)
            }
            [ten::ID3D10_DEVICE, ten::ID3D10_DEVICE1] {
                (ten::SetConstantBuffers10::<VS>) (ten::SetShaderResources10::<PS>) (ten::SetShader10::<PS>)
                (ten::SetSamplers10::<PS>) (ten::SetShader10::<VS>) (ten::DrawIndexed10) (ten::Draw10)
                (ten::SetConstantBuffers10::<PS>) (ten::SetInputLayout10) (ten::SetVertexBuffers10) (ten::SetIndexBuffer10)
                (ten::DrawIndexedInstanced10) (ten::DrawInstanced10) (ten::SetConstantBuffers10::<GS>)
                (ten::SetShader10::<GS>) (ten::SetTopology10) (ten::SetShaderResources10::<VS>) (ten::SetSamplers10::<VS>)
                (ten::SetPredication10) (ten::SetShaderResources10::<GS>) (ten::SetSamplers10::<GS>)
                (ten::SetRenderTargets10) (ten::SetBlendState10) (ten::SetDepthStencilState10) (ten::SetStreamTargets10)
                (ten::DrawAuto10) (ten::SetRasterizer10) (ten::SetViewports10) (ten::SetScissorRects10)
                (ten::CopySubresourceRegion10) (ten::CopyResource10) (ten::UpdateSubresource10)
                (ten::ClearRenderTargetView10) (ten::ClearDepthStencilView10) (ten::GenerateMips10)
                (ten::ResolveSubresource10) (ten::GetConstantBuffers10::<VS>) (ten::GetShaderResources10::<PS>)
                (ten::GetShader10::<PS>) (ten::GetSamplers10::<PS>) (ten::GetShader10::<VS>)
                (ten::GetConstantBuffers10::<PS>) (ten::GetInputLayout10) (ten::GetVertexBuffers10) (ten::GetIndexBuffer10)
                (ten::GetConstantBuffers10::<GS>) (ten::GetShader10::<GS>) (ten::GetTopology10)
                (ten::GetShaderResources10::<VS>) (ten::GetSamplers10::<VS>) (ten::GetPredication10)
                (ten::GetShaderResources10::<GS>) (ten::GetSamplers10::<GS>) (ten::GetRenderTargets10)
                (ten::GetBlendState10) (ten::GetDepthStencilState10) (ten::GetStreamTargets10) (ten::GetRasterizer10)
                (ten::GetViewports10) (ten::GetScissorRects10) GetDeviceRemovedReason SetExceptionMode GetExceptionMode
                (get_private::<Device>) (set_private::<Device>) (set_private_interface::<Device>)
                (ten::ClearState10) (ten::Flush10) (ten::CreateBuffer10) (ten::CreateTexture1D10) (ten::CreateTexture2D10)
                (ten::CreateTexture3D10) (ten::CreateShaderResourceView10) (ten::CreateRenderTargetView10)
                (ten::CreateDepthStencilView10) (ten::CreateInputLayout10) (ten::CreateVertexShader10)
                (ten::CreateGeometryShader10) (ten::CreateGeometryShaderWithStreamOutput10) (ten::CreatePixelShader10)
                (ten::CreateBlendState10) (ten::CreateDepthStencilState10) (ten::CreateRasterizerState10)
                (ten::CreateSamplerState10) (ten::CreateQuery10) (ten::CreateQuery10) CreateCounter
                (ten::CheckFormatSupport10) CheckMultisampleQualityLevels CheckCounterInfo CheckCounter
                GetCreationFlags (shared::OpenSharedResource) (ten::SetTextFilterSize) (ten::GetTextFilterSize)
                (ten::CreateShaderResourceView10) (ten::CreateBlendState101) GetFeatureLevel
            });
        if self.is_ten { all } else { &all[..all.len() - 1] }
    }
}
impl Device {
    /// `levels` are the feature levels that the program wants, the best one first.
    /// Only programs that ask for Direct3D 10 see its interface.
    pub fn new(adapter: Ref<Adapter>, levels: &[u32], flags: u32, is_ten: bool) -> Result<Ref<Device>, Hresult> {
        const LEVEL_11_0: u32 = 0xb000;
        const LEVEL_9_1: u32 = 0x9100;
        let level = levels.iter().copied().find(|l| (LEVEL_9_1..=LEVEL_11_0).contains(l));
        let level = if levels.is_empty() { LEVEL_11_0 } else { level.ok_or(DXGI_ERROR_UNSUPPORTED)? };
        let gpu = metal::device().and_then(Gpu::new).ok_or(DXGI_ERROR_UNSUPPORTED)?;
        let device = Ref::new(Device {
            gpu,
            level,
            flags,
            is_ten,
            context: OnceLock::new(),
            adapter,
            latency: AtomicU32::new(3),
            exception_mode: AtomicU32::new(0),
        });
        let context = Context::new(Owner::new(&device), &device, false).ok_or(E_FAIL)?;
        let _ = device.context.set(Ref::new(context));
        Ok(device)
    }
    pub fn context(&self) -> &Ref<Context> {
        self.context.get().unwrap()
    }
    pub fn has_samples(&self, count: u32) -> bool {
        has_samples(self.gpu.device, count)
    }
}
pub fn has_samples(device: Id, count: u32) -> bool {
    msg!(device, "supportsTextureSampleCount:", count as usize => usize; bool)
}

pub unsafe extern "win64" fn Nothing<T: Class>(_this: This<T>) {}
/// Every call takes a lock anyway.
pub unsafe extern "win64" fn SetMultithreadProtected<T: Class>(_this: This<T>, _on: i32) -> i32 {
    1
}
pub unsafe extern "win64" fn GetMultithreadProtected<T: Class>(_this: This<T>) -> i32 {
    1
}

// --- Resources ---

unsafe extern "win64" fn CreateBuffer(this: This<Device>, desc: *const [u32; 6], data: narrow::List<Data>, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let [width, usage, bind, cpu, misc, stride] = *desc;
    let desc = Desc {
        dimension: Dimension::Buffer, width, height: 1, depth: 1, mips: 1, array: 1, format: 0, samples: 1, quality: 0,
        usage, bind, cpu, misc, stride,
    };
    create(&this.object(), desc, data, out)
}
unsafe extern "win64" fn CreateTexture1D(this: This<Device>, desc: *const [u32; 8], data: narrow::List<Data>, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let [width, mips, array, format, usage, bind, cpu, misc] = *desc;
    let desc = Desc {
        dimension: Dimension::D1, width, height: 1, depth: 1, mips, array, format, samples: 1, quality: 0, usage, bind, cpu,
        misc, stride: 0,
    };
    create(&this.object(), desc, data, out)
}
unsafe extern "win64" fn CreateTexture2D(this: This<Device>, desc: *const [u32; 11], data: narrow::List<Data>, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let [width, height, mips, array, format, samples, quality, usage, bind, cpu, misc] = *desc;
    let desc = Desc {
        dimension: Dimension::D2, width, height, depth: 1, mips, array, format, samples: samples.max(1), quality, usage, bind,
        cpu, misc, stride: 0,
    };
    create(&this.object(), desc, data, out)
}
unsafe extern "win64" fn CreateTexture3D(this: This<Device>, desc: *const [u32; 9], data: narrow::List<Data>, out: *mut usize) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let [width, height, depth, mips, format, usage, bind, cpu, misc] = *desc;
    let desc = Desc {
        dimension: Dimension::D3, width, height, depth, mips, array: 1, format, samples: 1, quality: 0, usage, bind, cpu,
        misc, stride: 0,
    };
    create(&this.object(), desc, data, out)
}
unsafe extern "win64" fn CreatePredicate(this: This<Device>, desc: *const [u32; 2], out: *mut usize) -> Hresult {
    CreateQuery(this, desc, out)
}
/// A context of the program's own that records what it is asked to do, so that the immediate
/// context can do all of it later, in one go.
unsafe extern "win64" fn CreateDeferredContext(this: This<Device>, _flags: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let device = this.object();
    let Some(context) = Context::new(Owner::new(&device), &device, true) else { return E_OUTOFMEMORY };
    Ref::new(context).give_to(out);
    S_OK
}
unsafe extern "win64" fn CreateDeferredContext1(this: This<Device>, flags: u32, out: *mut usize) -> Hresult {
    CreateDeferredContext(this, flags, out)
}

// --- What the device can do ---

unsafe extern "win64" fn CheckFormatSupport(this: This<Device>, dxgi: u32, out: *mut u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = support(this.gpu.device, dxgi).0;
    if *out == 0 { E_FAIL } else { S_OK }
}
/// D3D11_FORMAT_SUPPORT and D3D11_FORMAT_SUPPORT2, which are the same in Direct3D 12.
pub fn support(device: Id, dxgi: u32) -> (u32, u32) {
    const BUFFER: u32 = 1;
    const VERTEX: u32 = 2;
    const INDEX: u32 = 4;
    const TEXTURES: u32 = 0x10 | 0x20 | 0x40 | 0x80;
    const TEXTURE_2D: u32 = 0x20;
    const LOAD: u32 = 0x100;
    const SAMPLE: u32 = 0x200 | 0x80_0000;
    const COMPARE: u32 = 0x400 | 0x400_0000;
    const MIPS: u32 = 0x1000;
    const TARGET: u32 = 0x4000 | 0x2000 | 0x10_0000;
    const BLEND: u32 = 0x8000;
    const DEPTH: u32 = 0x1_0000;
    const LOCK: u32 = 0x2_0000;
    const MULTI: u32 = 0x4_0000 | 0x20_0000 | 0x40_0000;
    const DISPLAY: u32 = 0x8_0000 | 0x100_0000;
    const UAV: u32 = 0x200_0000;
    let Some(f) = format(dxgi) else { return (0, 0) };
    if dxgi == format::NV12 {
        return (TEXTURE_2D | LOAD | SAMPLE | LOCK, 0);
    }
    let mut all = LOCK;
    if f.vertex != 0 {
        all |= VERTEX;
    }
    if matches!(dxgi, format::R16_UINT | format::R32_UINT) {
        all |= INDEX;
    }
    if f.pixel == 0 {
        if f.in_buffer().is_some() {
            all |= BUFFER | LOAD;
        }
        return (all, 0);
    }
    all |= TEXTURES | MIPS | LOAD;
    if format::is_depth(f.pixel) {
        if format::depth(dxgi).is_some() && !format::is_typeless(dxgi) {
            all |= DEPTH | MULTI;
        }
        return (all | SAMPLE | COMPARE, 0);
    }
    if f.kind == format::Kind::Float {
        all |= SAMPLE;
    }
    if dxgi == 41 {
        all |= COMPARE;
    }
    let is_target = f.block == 1 && dxgi != 67 && f.swizzle.is_none_or(|_| dxgi != 115);
    let is_srgb = format::is_srgb(f.pixel);
    let mut uav = 0;
    if is_target {
        all |= TARGET;
        if f.kind == format::Kind::Float {
            all |= BLEND;
        }
        if has_samples(device, 4) {
            all |= MULTI;
        }
        if !is_srgb && !matches!(dxgi, 85 | 86) {
            const STORE: u32 = 0x80;
            const LOAD: u32 = 0x40;
            const ATOMICS: u32 = 0x3f;
            all |= UAV | BUFFER;
            uav = STORE | LOAD | if matches!(dxgi, 42 | 43) { ATOMICS } else { 0 };
        }
    }
    if matches!(dxgi, 10 | 24 | 28 | 29 | 87 | 91) {
        all |= DISPLAY;
    }
    (all, uav)
}
unsafe extern "win64" fn CheckMultisampleQualityLevels(this: This<Device>, dxgi: u32, samples: u32, out: *mut u32) -> Hresult {
    if out.is_null() || samples == 0 {
        return E_INVALIDARG;
    }
    *out = supports_samples(this.gpu.device, dxgi, samples) as u32;
    S_OK
}
pub fn supports_samples(device: Id, dxgi: u32, samples: u32) -> bool {
    const MULTI: u32 = 0x20_0000;
    // A depth buffer without a type is asked about, too: it gets one in its views.
    let is_depth = || format(dxgi).is_some_and(|f| format::is_depth(f.pixel));
    let can = || support(device, dxgi).0 & MULTI != 0 || is_depth();
    samples == 1 || (samples <= 32 && can() && has_samples(device, samples))
}
// Counters depend on the graphics card, and programs must do without them if there are none. Here is none: what Metal
// counts has no fixed meaning that could be given to a program.
unsafe extern "win64" fn CheckCounterInfo(_this: This<Device>, out: *mut [u32; 3]) {
    *out = [0; 3];
}
/// D3D10_COUNTER knows some counters by number. All others belong to the graphics card and begin here.
const FIRST_OF_THE_CARD: u32 = 0x4000_0000;
const KNOWN_COUNTERS: u32 = 19;
unsafe extern "win64" fn CreateCounter(this: This<Device>, desc: *const [u32; 2], out: *mut usize) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    match desc.as_ref() {
        Some([counter, _]) => no_counter(this, *counter),
        None => E_INVALIDARG,
    }
}
fn no_counter(this: This<Device>, counter: u32) -> Hresult {
    let is_known = counter >= FIRST_OF_THE_CARD || (this.is_ten && counter < KNOWN_COUNTERS);
    if is_known { DXGI_ERROR_UNSUPPORTED } else { E_INVALIDARG }
}
unsafe extern "win64" fn CheckCounter(
    this: This<Device>, desc: *const [u32; 2], _kind: *mut u32, _active: *mut u32, _name: *mut u8, _name_len: *mut u32,
    _units: *mut u8, _units_len: *mut u32, _about: *mut u8, _about_len: *mut u32,
) -> Hresult {
    desc.as_ref().map_or(E_INVALIDARG, |[counter, _]| no_counter(this, *counter))
}
unsafe extern "win64" fn CheckFeatureSupport(this: This<Device>, feature: u32, out: *mut u32, len: u32) -> Hresult {
    if feature == 2 || feature == 3 {
        if len != 8 {
            return E_INVALIDARG;
        }
        let (first, second) = support(this.gpu.device, *out);
        *out.add(1) = if feature == 2 { first } else { second };
        return if first == 0 { E_FAIL } else { S_OK };
    }
    // Structures of numbers, in the order of the headers.
    let answer: &[u32] = match feature {
        0 => &[1, 1],                                        // creating objects on other threads, command lists
        1 => &[1],                                           // double precision
        4 => &[1],                                           // compute shaders of model 4
        5 => &[0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 0, 0, 1, 0],    // partial updates and offsets of constants, more for double
        6 => &[0],                                           // drawing in tiles
        7 => &[1],                                           // textures of any size
        8 => &[0, 0],                                        // low precision
        9 => &[1],
        10 => &[0, 0, 0, 0],
        11 => &[1],
        12 => &[0],
        13 => &[1, 1, 1, 0],
        14 => &[0; 8],
        15 => &[0],
        16 => &[48, 48],
        17 => &[0],
        18 => &[0],
        19 => &[0],
        _ => return E_INVALIDARG,
    };
    if len as usize != answer.len() * 4 {
        return E_INVALIDARG;
    }
    std::ptr::copy_nonoverlapping(answer.as_ptr(), out, answer.len());
    S_OK
}

// --- Others ---

unsafe extern "win64" fn GetFeatureLevel(this: This<Device>) -> u32 {
    this.level
}
unsafe extern "win64" fn GetCreationFlags(this: This<Device>) -> u32 {
    this.flags
}
unsafe extern "win64" fn GetDeviceRemovedReason(_this: This<Device>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetImmediateContext(this: This<Device>, out: *mut usize) {
    this.context().give_to(out);
}
unsafe extern "win64" fn SetExceptionMode(this: This<Device>, mode: u32) -> Hresult {
    this.exception_mode.store(mode, SeqCst);
    S_OK
}
unsafe extern "win64" fn GetExceptionMode(this: This<Device>) -> u32 {
    this.exception_mode.load(SeqCst)
}

unsafe extern "win64" fn GetParent(this: This<Device>, id: *const Guid, out: *mut usize) -> Hresult {
    query(from_address::<Adapter>(this.adapter.address()), id, out)
}
unsafe extern "win64" fn GetAdapter(this: This<Device>, out: *mut usize) -> Hresult {
    this.adapter.give_to(out);
    S_OK
}
unsafe extern "win64" fn SetGPUThreadPriority(_this: This<Device>, _priority: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetGPUThreadPriority(_this: This<Device>, out: *mut i32) -> Hresult {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetMaximumFrameLatency(this: This<Device>, frames: u32) -> Hresult {
    if frames > 16 {
        return 0x887a_0001; // DXGI_ERROR_INVALID_CALL
    }
    this.latency.store(if frames == 0 { 3 } else { frames }, SeqCst);
    S_OK
}
unsafe extern "win64" fn GetMaximumFrameLatency(this: This<Device>, out: *mut u32) -> Hresult {
    *out = this.latency.load(SeqCst);
    S_OK
}
// Nothing is ever thrown away.
unsafe extern "win64" fn OfferResources(_this: This<Device>, _count: u32, _resources: usize, _priority: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn ReclaimResources(_this: This<Device>, count: u32, _resources: usize, discarded: *mut i32) -> Hresult {
    if !discarded.is_null() {
        discarded.write_bytes(0, count as usize);
    }
    S_OK
}
unsafe extern "win64" fn Trim(_this: This<Device>) {}

// --- Functions of d3d11.dll ---

pub unsafe extern "win64" fn D3D11CreateDeviceAndSwapChain(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, levels: *const u32, count: u32, _version: u32,
    swap_desc: *const dxgi::SwapDesc, swap_out: *mut usize, device_out: *mut usize, level_out: *mut u32, context_out: *mut usize,
) -> Hresult {
    let levels = if levels.is_null() { &[] } else { std::slice::from_raw_parts(levels, count as usize) };
    create_device(false, adapter, driver, software, flags, levels, swap_desc, swap_out, device_out, level_out, context_out)
}
/// The same for Direct3D 10.
pub unsafe fn create_device(
    is_ten: bool, adapter: This<Adapter>, driver: u32, _software: usize, flags: u32, levels: &[u32],
    swap_desc: *const dxgi::SwapDesc, swap_out: *mut usize, device_out: *mut usize, level_out: *mut u32, context_out: *mut usize,
) -> Hresult {
    let _pool = Pool::new();
    for out in [swap_out, device_out, context_out] {
        if !out.is_null() {
            *out = 0;
        }
    }
    const UNKNOWN: u32 = 0;
    const REFERENCE: u32 = 2;
    const NULL: u32 = 3;
    if matches!(driver, REFERENCE | NULL) {
        return DXGI_ERROR_UNSUPPORTED;
    }
    let adapter = adapter.get();
    if adapter.is_some() != (driver == UNKNOWN) {
        return E_INVALIDARG;
    }
    let adapter = adapter.unwrap_or_else(dxgi::default_adapter);
    let device = match Device::new(adapter, levels, flags, is_ten) {
        Ok(device) => device,
        Err(e) => {
            once("there is no graphics card for Metal, or the program wants a feature level that is missing".into());
            return e;
        }
    };
    if !swap_desc.is_null() && !swap_out.is_null() {
        match dxgi::new_swap_chain(&device, &*swap_desc) {
            Ok(chain) => chain.give_to(swap_out),
            Err(e) => return e,
        }
    }
    if !level_out.is_null() {
        *level_out = device.level;
    }
    device.give_to(device_out);
    device.context().give_to(context_out);
    if device_out.is_null() && context_out.is_null() { S_FALSE } else { S_OK }
}
pub unsafe extern "win64" fn D3D11CreateDevice(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, levels: *const u32, count: u32, version: u32,
    device: *mut usize, level: *mut u32, context: *mut usize,
) -> Hresult {
    let null = std::ptr::null_mut();
    D3D11CreateDeviceAndSwapChain(
        adapter, driver, software, flags, levels, count, version, std::ptr::null(), null, device, level, context,
    )
}
