//! Direct3D 10 and 10.1, as other interfaces of the objects of Direct3D 11.
//!
//! Direct3D 10 has no context, its device does the drawing. Nearly all methods have the same parameters in both
//! versions, and only the pointers that they hand out must be those of the other interface.
use super::*;
use crate::device::{self, Device};
use crate::dxgi::{self, Adapter};
use crate::resource::{self, create, Data, Desc, Dimension, View, ViewKind};
use crate::state::{self, StreamDecl};
use std::ffi::{c_char, CStr, CString};

pub const ID3D10_DEVICE: Guid = guid(0x9b7e4c0f, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_DEVICE1: Guid = guid(0x9b7e4c8f, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_DEVICE_CHILD: Guid = guid(0x9b7e4c00, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_RESOURCE: Guid = guid(0x9b7e4c01, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_BUFFER: Guid = guid(0x9b7e4c02, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_TEXTURE1D: Guid = guid(0x9b7e4c03, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_TEXTURE2D: Guid = guid(0x9b7e4c04, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_TEXTURE3D: Guid = guid(0x9b7e4c05, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_VIEW: Guid = guid(0xc902b03f, 0x60a7, 0x49ba, 0x9936_2a3ab37a7e33);
pub const ID3D10_SHADER_RESOURCE_VIEW: Guid = guid(0x9b7e4c07, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_SHADER_RESOURCE_VIEW1: Guid = guid(0x9b7e4c87, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_RENDER_TARGET_VIEW: Guid = guid(0x9b7e4c08, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_DEPTH_STENCIL_VIEW: Guid = guid(0x9b7e4c09, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_VERTEX_SHADER: Guid = guid(0x9b7e4c0a, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_GEOMETRY_SHADER: Guid = guid(0x6316be88, 0x54cd, 0x4040, 0xab44_20461bc81f68);
pub const ID3D10_PIXEL_SHADER: Guid = guid(0x4968b601, 0x9d00, 0x4cde, 0x8346_8e7f675819b6);
pub const ID3D10_INPUT_LAYOUT: Guid = guid(0x9b7e4c0b, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_BLEND_STATE: Guid = guid(0xedad8d19, 0x8a35, 0x4d6d, 0x8566_2ea276cde161);
pub const ID3D10_BLEND_STATE1: Guid = guid(0xedad8d99, 0x8a35, 0x4d6d, 0x8566_2ea276cde161);
pub const ID3D10_DEPTH_STENCIL_STATE: Guid = guid(0x2b4b1cc8, 0xa4ad, 0x41f8, 0x8322_ca86fc3ec675);
pub const ID3D10_RASTERIZER_STATE: Guid = guid(0xa2a07292, 0x89af, 0x4345, 0xbe2e_c53d9fbb6e9f);
pub const ID3D10_SAMPLER_STATE: Guid = guid(0x9b7e4c0c, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_ASYNCHRONOUS: Guid = guid(0x9b7e4c0d, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_QUERY: Guid = guid(0x9b7e4c0e, 0x342c, 0x4106, 0xa19f_4f2704f689f0);
pub const ID3D10_PREDICATE: Guid = guid(0x9b7e4c10, 0x342c, 0x4106, 0xa19f_4f2704f689f0);

type D = This<Device>;

/// The context that does the work of this device.
unsafe fn context(this: D) -> C {
    from_address(this.context().address())
}

// --- Pointers to the interfaces of Direct3D 10 ---

/// The same object and the same reference, but the interface of Direct3D 10.
unsafe fn turned<T: Class>(address: usize) -> usize {
    from_address::<T>(address).get().and_then(|object| object.address_of(&ID3D10_DEVICE_CHILD)).unwrap_or(0)
}
unsafe fn turn<T: Class>(out: *mut usize) {
    if !out.is_null() {
        *out = turned::<T>(*out);
    }
}
unsafe fn turn_all<T: Class>(out: List<usize>, count: u32) {
    for i in 0..if out.is_null() { 0 } else { count as usize } {
        out.set(i, turned::<T>(out.get(i)));
    }
}
/// Runs a function that makes an object.
unsafe fn make<T: Class>(out: *mut usize, make: impl FnOnce(*mut usize) -> Hresult) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    let result = make(out);
    turn::<T>(out);
    result
}
pub unsafe extern "win64" fn GetDevice10<T: Class + HasOwner>(this: This<T>, out: *mut usize) {
    let device = this.owner().device();
    device.give_to(out);
    if !out.is_null() {
        // The device may belong to Direct3D 11, if the program mixes both.
        *out = device.address_of(&ID3D10_DEVICE).unwrap_or(*out);
    }
}

// --- Shaders and what they read ---

pub unsafe extern "win64" fn SetShader10<const S: usize>(this: D, shader: This<Shader>) {
    SetShader::<S>(context(this), shader, 0, 0);
}
pub unsafe extern "win64" fn GetShader10<const S: usize>(this: D, out: *mut usize) {
    GetShader::<S>(context(this), out, 0, std::ptr::null_mut());
    turn::<Shader>(out);
}
pub unsafe extern "win64" fn SetConstantBuffers10<const S: usize>(this: D, start: u32, count: u32, buffers: List<This<Resource>>) {
    SetConstantBuffers::<S>(context(this), start, count, buffers);
}
pub unsafe extern "win64" fn GetConstantBuffers10<const S: usize>(this: D, start: u32, count: u32, out: List<usize>) {
    GetConstantBuffers::<S>(context(this), start, count, out);
    turn_all::<Resource>(out, count);
}
pub unsafe extern "win64" fn SetShaderResources10<const S: usize>(this: D, start: u32, count: u32, views: List<This<View>>) {
    SetShaderResources::<S>(context(this), start, count, views);
}
pub unsafe extern "win64" fn GetShaderResources10<const S: usize>(this: D, start: u32, count: u32, out: List<usize>) {
    GetShaderResources::<S>(context(this), start, count, out);
    turn_all::<View>(out, count);
}
pub unsafe extern "win64" fn SetSamplers10<const S: usize>(this: D, start: u32, count: u32, samplers: List<This<Sampler>>) {
    SetSamplers::<S>(context(this), start, count, samplers);
}
pub unsafe extern "win64" fn GetSamplers10<const S: usize>(this: D, start: u32, count: u32, out: List<usize>) {
    GetSamplers::<S>(context(this), start, count, out);
    turn_all::<Sampler>(out, count);
}

// --- Vertices ---

pub unsafe extern "win64" fn SetInputLayout10(this: D, layout: This<InputLayout>) {
    IASetInputLayout(context(this), layout);
}
pub unsafe extern "win64" fn GetInputLayout10(this: D, out: *mut usize) {
    IAGetInputLayout(context(this), out);
    turn::<InputLayout>(out);
}
pub unsafe extern "win64" fn SetVertexBuffers10(
    this: D, start: u32, count: u32, buffers: List<This<Resource>>, strides: *const u32, offsets: *const u32,
) {
    IASetVertexBuffers(context(this), start, count, buffers, strides, offsets);
}
pub unsafe extern "win64" fn GetVertexBuffers10(
    this: D, start: u32, count: u32, out: List<usize>, strides: *mut u32, offsets: *mut u32,
) {
    IAGetVertexBuffers(context(this), start, count, out, strides, offsets);
    turn_all::<Resource>(out, count);
}
pub unsafe extern "win64" fn SetIndexBuffer10(this: D, buffer: This<Resource>, format: u32, offset: u32) {
    IASetIndexBuffer(context(this), buffer, format, offset);
}
pub unsafe extern "win64" fn GetIndexBuffer10(this: D, out: *mut usize, format: *mut u32, offset: *mut u32) {
    IAGetIndexBuffer(context(this), out, format, offset);
    turn::<Resource>(out);
}
pub unsafe extern "win64" fn SetTopology10(this: D, topology: u32) {
    IASetPrimitiveTopology(context(this), topology);
}
pub unsafe extern "win64" fn GetTopology10(this: D, out: *mut u32) {
    IAGetPrimitiveTopology(context(this), out);
}
pub unsafe extern "win64" fn SetStreamTargets10(this: D, count: u32, buffers: List<This<Resource>>, offsets: *const u32) {
    SOSetTargets(context(this), count, buffers, offsets);
}
pub unsafe extern "win64" fn GetStreamTargets10(this: D, count: u32, out: List<usize>, offsets: *mut u32) {
    SOGetTargets(context(this), count, out);
    turn_all::<Resource>(out, count);
    if !offsets.is_null() {
        let state = this.context().lock();
        for i in 0..count as usize {
            *offsets.add(i) = state.bound.stream_targets.get(i).and_then(Option::as_ref).map_or(0, |t| t.offset);
        }
    }
}

// --- Drawing ---

pub unsafe extern "win64" fn Draw10(this: D, count: u32, first: u32) {
    Draw(context(this), count, first);
}
pub unsafe extern "win64" fn DrawIndexed10(this: D, count: u32, first: u32, base: i32) {
    DrawIndexed(context(this), count, first, base);
}
pub unsafe extern "win64" fn DrawInstanced10(this: D, count: u32, instances: u32, first: u32, first_instance: u32) {
    DrawInstanced(context(this), count, instances, first, first_instance);
}
pub unsafe extern "win64" fn DrawIndexedInstanced10(
    this: D, count: u32, instances: u32, first: u32, base: i32, first_instance: u32,
) {
    DrawIndexedInstanced(context(this), count, instances, first, base, first_instance);
}
pub unsafe extern "win64" fn DrawAuto10(this: D) {
    DrawAuto(context(this));
}
pub unsafe extern "win64" fn SetPredication10(this: D, query: This<Query>, value: i32) {
    SetPredication(context(this), query, value);
}
pub unsafe extern "win64" fn GetPredication10(this: D, out: *mut usize, value: *mut i32) {
    GetPredication(context(this), out, value);
    turn::<Query>(out);
}

// --- Targets and fixed states ---

pub unsafe extern "win64" fn SetRenderTargets10(this: D, count: u32, targets: List<This<View>>, depth: This<View>) {
    OMSetRenderTargets(context(this), count, targets, depth);
}
pub unsafe extern "win64" fn GetRenderTargets10(this: D, count: u32, targets: List<usize>, depth: *mut usize) {
    OMGetRenderTargets(context(this), count, targets, depth);
    turn_all::<View>(targets, count);
    turn::<View>(depth);
}
pub unsafe extern "win64" fn SetBlendState10(this: D, blend: This<Blend>, factor: *const [f32; 4], mask: u32) {
    OMSetBlendState(context(this), blend, factor, mask);
}
pub unsafe extern "win64" fn GetBlendState10(this: D, out: *mut usize, factor: *mut [f32; 4], mask: *mut u32) {
    OMGetBlendState(context(this), out, factor, mask);
    turn::<Blend>(out);
}
pub unsafe extern "win64" fn SetDepthStencilState10(this: D, depth: This<Depth>, reference: u32) {
    OMSetDepthStencilState(context(this), depth, reference);
}
pub unsafe extern "win64" fn GetDepthStencilState10(this: D, out: *mut usize, reference: *mut u32) {
    OMGetDepthStencilState(context(this), out, reference);
    turn::<Depth>(out);
}
pub unsafe extern "win64" fn SetRasterizer10(this: D, raster: This<Raster>) {
    RSSetState(context(this), raster);
}
pub unsafe extern "win64" fn GetRasterizer10(this: D, out: *mut usize) {
    RSGetState(context(this), out);
    turn::<Raster>(out);
}
/// D3D10_VIEWPORT, whose place and size are whole numbers.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Viewport {
    place: [i32; 2],
    size: [u32; 2],
    depth: [f32; 2],
}
narrow::same!(Viewport);
pub unsafe extern "win64" fn SetViewports10(this: D, count: u32, viewports: *const Viewport) {
    let mut given = Vec::new();
    copy_in(&mut given, viewports, count);
    let all: Vec<[f32; 6]> = given.iter()
        .map(|v| [v.place[0] as f32, v.place[1] as f32, v.size[0] as f32, v.size[1] as f32, v.depth[0], v.depth[1]])
        .collect();
    RSSetViewports(context(this), all.len() as u32, all.as_ptr());
}
pub unsafe extern "win64" fn GetViewports10(this: D, count: *mut u32, out: *mut Viewport) {
    let all: Vec<Viewport> = this.context().lock().bound.viewports.iter()
        .map(|v| Viewport { place: [v[0] as i32, v[1] as i32], size: [v[2] as u32, v[3] as u32], depth: [v[4], v[5]] })
        .collect();
    copy_out(&all, count, out, Viewport { place: [0; 2], size: [0; 2], depth: [0.0; 2] });
}
pub unsafe extern "win64" fn SetScissorRects10(this: D, count: u32, rects: *const [i32; 4]) {
    RSSetScissorRects(context(this), count, rects);
}
pub unsafe extern "win64" fn GetScissorRects10(this: D, count: *mut u32, out: *mut [i32; 4]) {
    RSGetScissorRects(context(this), count, out);
}

// --- Copies ---

pub unsafe extern "win64" fn CopySubresourceRegion10(
    this: D, to: This<Resource>, to_sub: u32, x: u32, y: u32, z: u32, from: This<Resource>, from_sub: u32, region: *const Region,
) {
    CopySubresourceRegion(context(this), to, to_sub, x, y, z, from, from_sub, region);
}
pub unsafe extern "win64" fn CopyResource10(this: D, to: This<Resource>, from: This<Resource>) {
    CopyResource(context(this), to, from);
}
pub unsafe extern "win64" fn UpdateSubresource10(
    this: D, resource: This<Resource>, sub: u32, region: *const Region, data: *const u8, row: u32, slice: u32,
) {
    UpdateSubresource(context(this), resource, sub, region, data, row, slice);
}
pub unsafe extern "win64" fn ClearRenderTargetView10(this: D, view: This<View>, color: *const [f32; 4]) {
    ClearRenderTargetView(context(this), view, color);
}
pub unsafe extern "win64" fn ClearDepthStencilView10(this: D, view: This<View>, flags: u32, depth: f32, stencil: u8) {
    ClearDepthStencilView(context(this), view, flags, depth, stencil);
}
pub unsafe extern "win64" fn GenerateMips10(this: D, view: This<View>) {
    GenerateMips(context(this), view);
}
pub unsafe extern "win64" fn ResolveSubresource10(
    this: D, to: This<Resource>, to_sub: u32, from: This<Resource>, from_sub: u32, format: u32,
) {
    ResolveSubresource(context(this), to, to_sub, from, from_sub, format);
}
pub unsafe extern "win64" fn ClearState10(this: D) {
    ClearState(context(this));
}
pub unsafe extern "win64" fn Flush10(this: D) {
    Flush(context(this));
}

// --- Making objects ---

/// Two flags have other numbers in the two versions.
fn misc_to_eleven(flags: u32) -> u32 {
    flags & 7 | (flags & 0x30) << 4
}
fn misc_to_ten(flags: u32) -> u32 {
    flags & 7 | flags >> 4 & 0x30
}
pub unsafe extern "win64" fn CreateBuffer10(this: D, desc: *const [u32; 5], data: List<Data>, out: *mut usize) -> Hresult {
    let Some(&[width, usage, bind, cpu, misc]) = desc.as_ref() else { return E_INVALIDARG };
    let desc = Desc {
        dimension: Dimension::Buffer, width, height: 1, depth: 1, mips: 1, array: 1, format: 0, samples: 1, quality: 0,
        usage, bind, cpu, misc: misc_to_eleven(misc), stride: 0,
    };
    make::<Resource>(out, |out| create(&this.object(), desc, data, out))
}
pub unsafe extern "win64" fn CreateTexture1D10(this: D, desc: *const [u32; 8], data: List<Data>, out: *mut usize) -> Hresult {
    let Some(&[width, mips, array, format, usage, bind, cpu, misc]) = desc.as_ref() else { return E_INVALIDARG };
    let desc = Desc {
        dimension: Dimension::D1, width, height: 1, depth: 1, mips, array, format, samples: 1, quality: 0,
        usage, bind, cpu, misc: misc_to_eleven(misc), stride: 0,
    };
    make::<Resource>(out, |out| create(&this.object(), desc, data, out))
}
pub unsafe extern "win64" fn CreateTexture2D10(this: D, desc: *const [u32; 11], data: List<Data>, out: *mut usize) -> Hresult {
    let Some(&[width, height, mips, array, format, samples, quality, usage, bind, cpu, misc]) = desc.as_ref() else {
        return E_INVALIDARG;
    };
    let desc = Desc {
        dimension: Dimension::D2, width, height, depth: 1, mips, array, format, samples: samples.max(1), quality,
        usage, bind, cpu, misc: misc_to_eleven(misc), stride: 0,
    };
    make::<Resource>(out, |out| create(&this.object(), desc, data, out))
}
pub unsafe extern "win64" fn CreateTexture3D10(this: D, desc: *const [u32; 9], data: List<Data>, out: *mut usize) -> Hresult {
    let Some(&[width, height, depth, mips, format, usage, bind, cpu, misc]) = desc.as_ref() else { return E_INVALIDARG };
    let desc = Desc {
        dimension: Dimension::D3, width, height, depth, mips, array: 1, format, samples: 1, quality: 0,
        usage, bind, cpu, misc: misc_to_eleven(misc), stride: 0,
    };
    make::<Resource>(out, |out| create(&this.object(), desc, data, out))
}
pub unsafe extern "win64" fn CreateShaderResourceView10(
    this: D, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    make::<View>(out, |out| resource::CreateShaderResourceView(this, resource, desc, out))
}
pub unsafe extern "win64" fn CreateRenderTargetView10(
    this: D, resource: This<Resource>, desc: *const u32, out: *mut usize,
) -> Hresult {
    make::<View>(out, |out| resource::CreateRenderTargetView(this, resource, desc, out))
}
pub unsafe extern "win64" fn CreateDepthStencilView10(
    this: D, resource: This<Resource>, desc: *const [u32; 5], out: *mut usize,
) -> Hresult {
    // Direct3D 11 has flags in the middle.
    let desc = desc.as_ref().map(|d| [d[0], d[1], 0, d[2], d[3], d[4]]);
    let desc = desc.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    make::<View>(out, |out| resource::create_view(&this.object(), ViewKind::DepthStencil, resource, desc, out))
}
pub unsafe extern "win64" fn CreateInputLayout10(
    this: D, elements: List<InputElement>, count: u32, code: *const u8, len: usize, out: *mut usize,
) -> Hresult {
    make::<InputLayout>(out, |out| CreateInputLayout(this, elements, count, code, len, out))
}
pub unsafe extern "win64" fn CreateVertexShader10(this: D, code: *const u8, len: usize, out: *mut usize) -> Hresult {
    make::<Shader>(out, |out| CreateVertexShader(this, code, len, 0, out))
}
pub unsafe extern "win64" fn CreateGeometryShader10(this: D, code: *const u8, len: usize, out: *mut usize) -> Hresult {
    make::<Shader>(out, |out| CreateGeometryShader(this, code, len, 0, out))
}
pub unsafe extern "win64" fn CreatePixelShader10(this: D, code: *const u8, len: usize, out: *mut usize) -> Hresult {
    make::<Shader>(out, |out| CreatePixelShader(this, code, len, 0, out))
}
/// D3D10_SO_DECLARATION_ENTRY
#[repr(C)]
pub struct StreamDecl10 {
    name: *const c_char,
    index: u32,
    start: u8,
    count: u8,
    buffer: u8,
}
narrow::shape!(StreamDecl10 { name: *const c_char, index: u32, start: u8, count: u8, buffer: u8 });
pub unsafe extern "win64" fn CreateGeometryShaderWithStreamOutput10(
    this: D, code: *const u8, len: usize, decl: List<StreamDecl10>, count: u32, stride: u32, out: *mut usize,
) -> Hresult {
    if count > 128 || decl.is_null() && count != 0 {
        return E_INVALIDARG;
    }
    let entries: Vec<StreamDecl> = decl.to_vec(count as usize).into_iter()
        .map(|e| StreamDecl { stream: 0, name: e.name, index: e.index, start: e.start, count: e.count, buffer: e.buffer })
        .collect();
    // With several buffers each one has a single element, and the stride is not used.
    let mut strides = [0; 4];
    for e in &entries {
        let Some(own) = strides.get_mut(e.buffer as usize) else { return E_INVALIDARG };
        *own += e.count as u32 * 4;
    }
    let buffers = strides.iter().rposition(|s| *s != 0).map_or(0, |last| last + 1);
    if buffers == 1 && stride != 0 {
        strides[0] = stride;
    }
    make::<Shader>(out, |out| {
        state::create_stream_output(&this.object(), code, len, &entries, &strides[..buffers], 0, out)
    })
}
/// D3D10_BLEND_DESC, with the same blending for all targets.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BlendDesc10 {
    alpha_to_coverage: i32,
    enabled: [i32; 8],
    color: [u32; 3],
    alpha: [u32; 3],
    masks: [u8; 8],
}
narrow::same!(BlendDesc10);
pub unsafe extern "win64" fn CreateBlendState10(this: D, desc: *const BlendDesc10, out: *mut usize) -> Hresult {
    let Some(d) = desc.as_ref() else { return E_INVALIDARG };
    let targets = std::array::from_fn(|i| TargetBlend {
        enabled: d.enabled[i], color: d.color, alpha: d.alpha, mask: d.masks[i], ..TargetBlend::DEFAULT
    });
    let all = BlendDesc { alpha_to_coverage: d.alpha_to_coverage, independent: 1, targets };
    make::<Blend>(out, |out| CreateBlendState1(this, &all, out))
}
/// The one of Direct3D 10.1 has the same description as Direct3D 11.
pub unsafe extern "win64" fn CreateBlendState101(this: D, desc: *const u32, out: *mut usize) -> Hresult {
    make::<Blend>(out, |out| CreateBlendState(this, desc, out))
}
pub unsafe extern "win64" fn GetBlendDesc10(this: This<Blend>, out: *mut BlendDesc10) {
    out.write(blend_desc_10(&this.desc));
}
pub fn blend_desc_10(d: &BlendDesc<TargetBlend>) -> BlendDesc10 {
    let first = d.target(0);
    BlendDesc10 {
        alpha_to_coverage: d.alpha_to_coverage,
        enabled: std::array::from_fn(|i| d.target(i).enabled),
        color: first.color,
        alpha: first.alpha,
        masks: std::array::from_fn(|i| d.target(i).mask),
    }
}
pub unsafe extern "win64" fn CreateDepthStencilState10(this: D, desc: *const DepthDesc, out: *mut usize) -> Hresult {
    make::<Depth>(out, |out| CreateDepthStencilState(this, desc, out))
}
pub unsafe extern "win64" fn CreateRasterizerState10(this: D, desc: *const u8, out: *mut usize) -> Hresult {
    make::<Raster>(out, |out| CreateRasterizerState(this, desc, out))
}
pub unsafe extern "win64" fn CreateSamplerState10(this: D, desc: *const SamplerDesc, out: *mut usize) -> Hresult {
    make::<Sampler>(out, |out| CreateSamplerState(this, desc, out))
}
pub unsafe extern "win64" fn CreateQuery10(this: D, desc: *const [u32; 2], out: *mut usize) -> Hresult {
    make::<Query>(out, |out| CreateQuery(this, desc, out))
}

// --- The same for effects, which make their objects themselves ---

/// `streams` lists what goes to buffers, like `SV_Position.xyzw; 1:TEXCOORD0.xy`, and is empty for usual shaders.
pub unsafe fn new_shader(device: &Ref<Device>, stage: usize, code: &[u8], streams: &CStr) -> Option<Ref<Shader>> {
    let this = from_address::<Device>(device.address());
    let (code, len) = (code.as_ptr(), code.len());
    if streams.is_empty() {
        return made(|out| match stage {
            VERTEX => CreateVertexShader(this, code, len, 0, out),
            PIXEL => CreatePixelShader(this, code, len, 0, out),
            _ => CreateGeometryShader(this, code, len, 0, out),
        }).ok();
    }
    let streams = streams.to_string_lossy();
    let parts: Vec<(CString, u32, u32, &str)> = streams.split(';').map(str::trim).filter(|p| !p.is_empty()).filter_map(stream_part).collect();
    let mut strides = [0; 4];
    let entries: Vec<StreamDecl> = parts.iter().map(|(name, index, buffer, mask)| {
        let start = "xyzw".find(&mask[..1]).or("rgba".find(&mask[..1])).unwrap_or(0);
        strides[*buffer as usize] += mask.len() as u32 * 4;
        // A gap has no name.
        let name = if name.as_bytes() == b"$SKIP" { std::ptr::null() } else { name.as_ptr() };
        StreamDecl { stream: 0, name, index: *index, start: start as u8, count: mask.len() as u8, buffer: *buffer as u8 }
    }).collect();
    let buffers = strides.iter().rposition(|s| *s != 0).map_or(0, |last| last + 1);
    made(|out| state::create_stream_output(device, code, len, &entries, &strides[..buffers], 0, out)).ok()
}
/// The name, its number, the buffer, and the parts of the vector.
fn stream_part(text: &str) -> Option<(CString, u32, u32, &str)> {
    let (buffer, rest) = match text.split_once(':') {
        Some((buffer, rest)) => (buffer.trim().parse().ok().filter(|b| *b < 4)?, rest.trim()),
        None => (0, text),
    };
    let (name, mask) = rest.split_once('.').unwrap_or((rest, "xyzw"));
    let mask = mask.trim();
    let letters = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let index = name[letters.len()..].parse().unwrap_or(0);
    (1..=4).contains(&mask.len()).then(|| Some((CString::new(letters).ok()?, index, buffer, mask)))?
}
#[cfg(test)]
#[test]
fn reads_stream_outputs() {
    let part = |text| stream_part(text).map(|(name, index, buffer, mask)| (name.into_string().unwrap(), index, buffer, mask));
    assert_eq!(part("SV_Position.xyz"), Some(("SV_Position".into(), 0, 0, "xyz")));
    assert_eq!(part("1: TEXCOORD12.y"), Some(("TEXCOORD".into(), 12, 1, "y")));
    assert_eq!((part("COLOR"), part("9:A.x"), part("A.")), (Some(("COLOR".into(), 0, 0, "xyzw")), None, None));
}
pub unsafe fn new_blend(device: &Ref<Device>, desc: &BlendDesc<TargetBlend>) -> Result<Ref<Blend>, Hresult> {
    made(|out| CreateBlendState1(from_address(device.address()), desc, out))
}
pub unsafe fn new_depth(device: &Ref<Device>, desc: &DepthDesc) -> Result<Ref<Depth>, Hresult> {
    made(|out| CreateDepthStencilState(from_address(device.address()), desc, out))
}
pub unsafe fn new_raster(device: &Ref<Device>, desc: &RasterDesc) -> Result<Ref<Raster>, Hresult> {
    made(|out| CreateRasterizerState1(from_address(device.address()), desc, out))
}
pub unsafe fn new_sampler(device: &Ref<Device>, desc: &SamplerDesc) -> Result<Ref<Sampler>, Hresult> {
    made(|out| CreateSamplerState(from_address(device.address()), desc, out))
}

// --- Other methods of the device ---

pub unsafe extern "win64" fn CheckFormatSupport10(this: D, dxgi: u32, out: *mut u32) -> Hresult {
    /// The flags that came later begin here.
    const ELEVEN: u32 = 0x200_0000;
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = device::support(this.gpu.device, dxgi).0 & (ELEVEN - 1);
    if *out == 0 { E_FAIL } else { S_OK }
}
pub unsafe extern "win64" fn SetTextFilterSize(_this: D, _width: u32, _height: u32) {}
pub unsafe extern "win64" fn GetTextFilterSize(_this: D, width: *mut u32, height: *mut u32) {
    for out in [width, height] {
        if !out.is_null() {
            *out = 1;
        }
    }
}

// --- Resources, which Direct3D 10 maps themselves ---

unsafe fn map(this: This<Resource>, sub: u32, how: u32, flags: u32) -> Result<Mapped, Hresult> {
    let mut mapped = Mapped::default();
    match this.owner.device().context().map(&this.object(), sub, how, flags, &mut mapped) {
        S_OK => Ok(mapped),
        error => Err(error),
    }
}
pub unsafe extern "win64" fn MapBuffer10(this: This<Resource>, how: u32, flags: u32, out: *mut usize) -> Hresult {
    MapTexture1D10(this, 0, how, flags, out)
}
pub unsafe extern "win64" fn UnmapBuffer10(this: This<Resource>) {
    UnmapTexture10(this, 0);
}
pub unsafe extern "win64" fn MapTexture1D10(this: This<Resource>, sub: u32, how: u32, flags: u32, out: *mut usize) -> Hresult {
    let result = map(this, sub, how, flags);
    if !out.is_null() {
        *out = result.map_or(0, |m| m.memory as usize);
    }
    result.err().unwrap_or(S_OK)
}
/// D3D10_MAPPED_TEXTURE2D
#[repr(C)]
pub struct Mapped2D {
    memory: *mut u8,
    row: u32,
}
narrow::shape!(Mapped2D { memory: *mut u8, row: u32 });
pub unsafe extern "win64" fn MapTexture2D10(this: This<Resource>, sub: u32, how: u32, flags: u32, out: *mut Mapped2D) -> Hresult {
    let result = map(this, sub, how, flags);
    if let (Ok(m), false) = (result, out.is_null()) {
        out.write(Mapped2D { memory: m.memory, row: m.row });
    }
    result.err().unwrap_or(S_OK)
}
pub unsafe extern "win64" fn MapTexture3D10(this: This<Resource>, sub: u32, how: u32, flags: u32, out: *mut Mapped) -> Hresult {
    let result = map(this, sub, how, flags);
    if let (Ok(m), false) = (result, out.is_null()) {
        out.write(m);
    }
    result.err().unwrap_or(S_OK)
}
pub unsafe extern "win64" fn UnmapTexture10(this: This<Resource>, sub: u32) {
    this.owner.device().context().unmap(&this.object(), sub);
}
pub unsafe extern "win64" fn GetBufferDesc10(this: This<Resource>, out: *mut [u32; 5]) {
    let d = &this.desc;
    *out = [d.width, d.usage, d.bind, d.cpu, misc_to_ten(d.misc)];
}
pub unsafe extern "win64" fn GetDesc1D10(this: This<Resource>, out: *mut [u32; 8]) {
    let d = &this.desc;
    *out = [d.width, d.mips, d.array, d.format, d.usage, d.bind, d.cpu, misc_to_ten(d.misc)];
}
pub unsafe extern "win64" fn GetDesc2D10(this: This<Resource>, out: *mut [u32; 11]) {
    let d = &this.desc;
    let misc = misc_to_ten(d.misc);
    *out = [d.width, d.height, d.mips, d.array, d.format, d.samples, d.quality, d.usage, d.bind, d.cpu, misc];
}
pub unsafe extern "win64" fn GetDesc3D10(this: This<Resource>, out: *mut [u32; 9]) {
    let d = &this.desc;
    *out = [d.width, d.height, d.depth, d.mips, d.format, d.usage, d.bind, d.cpu, misc_to_ten(d.misc)];
}
pub unsafe extern "win64" fn GetResource10(this: This<View>, out: *mut usize) {
    this.resource.give_to(out);
    turn::<Resource>(out);
}

// --- Queries, which Direct3D 10 starts and ends themselves ---

unsafe fn context_of(query: This<Query>) -> C {
    from_address(query.owner().device().context().address())
}
pub unsafe extern "win64" fn Begin10(this: This<Query>) {
    Begin(context_of(this), this);
}
pub unsafe extern "win64" fn End10(this: This<Query>) {
    End(context_of(this), this);
}
pub unsafe extern "win64" fn GetData10(this: This<Query>, out: *mut u8, len: u32, flags: u32) -> Hresult {
    GetData(context_of(this), this, out, len, flags)
}

// --- Functions of d3d10.dll and d3d10_1.dll ---

const LEVEL_10_0: u32 = 0xa000;

pub unsafe extern "win64" fn D3D10CreateDeviceAndSwapChain1(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, level: u32, _version: u32,
    swap_desc: *const dxgi::SwapDesc, swap_out: *mut usize, device_out: *mut usize,
) -> Hresult {
    const UNKNOWN: u32 = 0;
    const WARP: u32 = 5;
    // Direct3D 11 wants no kind of driver if there is an adapter, and has put that kind in front of the others.
    let driver = match driver {
        _ if adapter.get().is_some() => UNKNOWN,
        WARP => WARP,
        other => other + 1,
    };
    let (no_level, no_context) = (std::ptr::null_mut(), std::ptr::null_mut());
    let result = device::create_device(
        true, adapter, driver, software, flags, &[level], swap_desc, swap_out, device_out, no_level, no_context,
    );
    if !device_out.is_null() && *device_out != 0 {
        *device_out = from_address::<Device>(*device_out).object().address_of(&ID3D10_DEVICE).unwrap_or(0);
    }
    result
}
pub unsafe extern "win64" fn D3D10CreateDeviceAndSwapChain(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, version: u32, swap_desc: *const dxgi::SwapDesc,
    swap_out: *mut usize, device_out: *mut usize,
) -> Hresult {
    D3D10CreateDeviceAndSwapChain1(adapter, driver, software, flags, LEVEL_10_0, version, swap_desc, swap_out, device_out)
}
pub unsafe extern "win64" fn D3D10CreateDevice1(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, level: u32, version: u32, device_out: *mut usize,
) -> Hresult {
    let (no_desc, no_chain) = (std::ptr::null(), std::ptr::null_mut());
    D3D10CreateDeviceAndSwapChain1(adapter, driver, software, flags, level, version, no_desc, no_chain, device_out)
}
pub unsafe extern "win64" fn D3D10CreateDevice(
    adapter: This<Adapter>, driver: u32, software: usize, flags: u32, version: u32, device_out: *mut usize,
) -> Hresult {
    D3D10CreateDevice1(adapter, driver, software, flags, LEVEL_10_0, version, device_out)
}
