//! ddraw.dll, d3d8.dll, d3d9.dll, d3d11.dll, d3d12.dll, dxgi.dll, and what d3dcompiler_47.dll has for compiled shaders. The work is done by Gunnlod, which gets its windows from here.
#![allow(non_snake_case)]
use crate::modules::api;
use crate::thread::{self, Blocking};
use crate::{cocoa, gdi32, kernel32, sync, user32};
use gunnlod::{CreateDXGIFactory, CreateDXGIFactory as CreateDXGIFactory1, CreateDXGIFactory2};
use gunnlod::{D3D11CreateDevice, D3D11CreateDeviceAndSwapChain, Host};
use gunnlod::{D3D12CreateDevice, D3D12GetDebugInterface, D3D12SerializeRootSignature, D3D12SerializeVersionedRootSignature};

use gunnlod::d3d9::{Direct3DCreate8, Direct3DCreate9, Direct3DCreate9Ex};
api! { lookup_d3d8: Direct3DCreate8 }
use gunnlod::ddraw::{
    DirectDrawCreate, DirectDrawCreateClipper, DirectDrawCreateEx, DirectDrawEnumerateA, DirectDrawEnumerateExA,
    DirectDrawEnumerateExW, DirectDrawEnumerateW,
};
api! {
    lookup_ddraw: DirectDrawCreate DirectDrawCreateClipper DirectDrawCreateEx DirectDrawEnumerateA DirectDrawEnumerateExA
    DirectDrawEnumerateExW DirectDrawEnumerateW
}
api! {
    lookup_d3d9: Direct3DCreate9 Direct3DCreate9Ex D3DPERF_BeginEvent D3DPERF_EndEvent D3DPERF_SetMarker D3DPERF_SetRegion
    D3DPERF_GetStatus D3DPERF_SetOptions D3DPERF_QueryRepeatFrame Direct3DShaderValidatorCreate9
}
// Names for parts of a frame, which only debuggers want.
unsafe extern "win64" fn D3DPERF_BeginEvent(_color: u32, _name: usize) -> i32 {
    0
}
unsafe extern "win64" fn D3DPERF_EndEvent() -> i32 {
    0
}
unsafe extern "win64" fn D3DPERF_SetMarker(_color: u32, _name: usize) {}
unsafe extern "win64" fn D3DPERF_SetRegion(_color: u32, _name: usize) {}
unsafe extern "win64" fn D3DPERF_GetStatus() -> u32 {
    0
}
unsafe extern "win64" fn D3DPERF_SetOptions(_options: u32) {}
unsafe extern "win64" fn D3DPERF_QueryRepeatFrame() -> i32 {
    0
}
unsafe extern "win64" fn Direct3DShaderValidatorCreate9() -> usize {
    0
}
use gunnlod::{D3D10CreateDevice, D3D10CreateDevice1, D3D10CreateDeviceAndSwapChain, D3D10CreateDeviceAndSwapChain1};
use gunnlod::{
    D3DCreateBlob as D3D10CreateBlob, D3DGetInputAndOutputSignatureBlob as D3D10GetInputAndOutputSignatureBlob,
    D3DGetInputSignatureBlob as D3D10GetInputSignatureBlob, D3DGetOutputSignatureBlob as D3D10GetOutputSignatureBlob,
};
// parameters: 6 D3D10CreateDevice
// parameters: 7 D3D10CreateDevice1
// parameters: 8 D3D10CreateDeviceAndSwapChain
// parameters: 9 D3D10CreateDeviceAndSwapChain1
// parameters: 2 D3D10CreateBlob
use gunnlod::{
    D3D10CreateEffectFromMemory, D3D10CreateEffectPoolFromMemory, D3D10CreateStateBlock, D3D10ReflectShader,
    D3D10StateBlockMaskDifference, D3D10StateBlockMaskDisableAll, D3D10StateBlockMaskDisableCapture, D3D10StateBlockMaskEnableAll,
    D3D10StateBlockMaskEnableCapture, D3D10StateBlockMaskGetSetting, D3D10StateBlockMaskIntersect, D3D10StateBlockMaskUnion,
};
// parameters: 3 D3D10GetInputAndOutputSignatureBlob D3D10GetInputSignatureBlob D3D10GetOutputSignatureBlob
// parameters: 3 D3D10CreateStateBlock D3D10ReflectShader D3D10StateBlockMaskDifference D3D10StateBlockMaskGetSetting
// parameters: 3 D3D10StateBlockMaskIntersect D3D10StateBlockMaskUnion
// parameters: 1 D3D10StateBlockMaskDisableAll D3D10StateBlockMaskEnableAll
// parameters: 4 D3D10StateBlockMaskDisableCapture D3D10StateBlockMaskEnableCapture
// parameters: 5 D3D10CreateEffectPoolFromMemory
// parameters: 6 D3D10CreateEffectFromMemory
api! {
    lookup_d3d10: D3D10CreateEffectFromMemory D3D10CreateEffectPoolFromMemory D3D10CreateStateBlock D3D10ReflectShader
    D3D10StateBlockMaskDifference D3D10StateBlockMaskDisableAll D3D10StateBlockMaskDisableCapture D3D10StateBlockMaskEnableAll
    D3D10StateBlockMaskEnableCapture D3D10StateBlockMaskGetSetting D3D10StateBlockMaskIntersect D3D10StateBlockMaskUnion
D3D10CreateDevice D3D10CreateDevice1 D3D10CreateDeviceAndSwapChain D3D10CreateDeviceAndSwapChain1
    D3D10CreateBlob D3D10GetInputAndOutputSignatureBlob D3D10GetInputSignatureBlob D3D10GetOutputSignatureBlob
    D3D10GetVertexShaderProfile D3D10GetGeometryShaderProfile D3D10GetPixelShaderProfile
}
/// The newest shaders that the device can use.
unsafe extern "win64" fn D3D10GetVertexShaderProfile(_device: usize) -> *const u8 {
    c"vs_4_0".as_ptr().cast()
}
unsafe extern "win64" fn D3D10GetGeometryShaderProfile(_device: usize) -> *const u8 {
    c"gs_4_0".as_ptr().cast()
}
unsafe extern "win64" fn D3D10GetPixelShaderProfile(_device: usize) -> *const u8 {
    c"ps_4_0".as_ptr().cast()
}
api! { lookup_d3d11: D3D11CreateDevice D3D11CreateDeviceAndSwapChain }
api! {
    lookup_d3d12: D3D12CreateDevice D3D12GetDebugInterface D3D12SerializeRootSignature D3D12SerializeVersionedRootSignature
}
pub const D3D12_ORDINALS: &[(u16, &str)] = &[(101, "D3D12CreateDevice"), (102, "D3D12GetDebugInterface")];
api! { lookup_dxgi: CreateDXGIFactory CreateDXGIFactory1 CreateDXGIFactory2 }

use gunnlod::{D3DCreateBlob, D3DGetInputAndOutputSignatureBlob, D3DGetInputSignatureBlob, D3DGetOutputSignatureBlob, D3DReflect};
api! {
    lookup_compiler: D3DCreateBlob D3DGetInputAndOutputSignatureBlob D3DGetInputSignatureBlob D3DGetOutputSignatureBlob D3DReflect
}

// parameters: 1 Direct3DCreate8 Direct3DCreate9
// parameters: 2 DirectDrawEnumerateA DirectDrawEnumerateW
// parameters: 3 DirectDrawCreate DirectDrawCreateClipper DirectDrawEnumerateExA DirectDrawEnumerateExW
// parameters: 4 DirectDrawCreateEx
// parameters: 2 Direct3DCreate9Ex
// parameters: 2 CreateDXGIFactory CreateDXGIFactory1 D3D12GetDebugInterface D3DCreateBlob
// parameters: 3 CreateDXGIFactory2 D3DGetInputAndOutputSignatureBlob D3DGetInputSignatureBlob D3DGetOutputSignatureBlob
// parameters: 3 D3D12SerializeVersionedRootSignature
// parameters: 4 D3D12CreateDevice D3D12SerializeRootSignature D3DReflect
// parameters: 10 D3D11CreateDevice
// parameters: 12 D3D11CreateDeviceAndSwapChain
pub fn init() {
    gunnlod::com::init(thread::returns::ENTRY_OFFSET);
    gunnlod::init(Host {
        hidden: cocoa::hidden,
        layer: user32::graphics::add_layer,
        place_layer: user32::graphics::place_layer,
        cursor: user32::input::frame_cursor,
        remove_layer: |layer| {
            user32::input::release_cursor(layer.id() as usize);
            cocoa::remove_layer(layer);
        },
        client_size: user32::graphics::client_size,
        client_origin: user32::graphics::client_origin,
        resize: user32::graphics::resize,
        set_fullscreen: user32::graphics::set_fullscreen,
        screen: || {
            let screen = cocoa::screen();
            ((screen.right - screen.left) as u32, (screen.bottom - screen.top) as u32, cocoa::refresh_rate())
        },
        screen_sizes: || cocoa::screen_sizes().into_iter().map(|(w, h)| (w as u32, h as u32)).collect(),
        set_mode: |size| user32::system::set_mode(size.map(|(w, h)| (w as i32, h as i32))),
        monitor: user32::graphics::MONITOR,
        set_cursor: user32::input::set_device_cursor,
        move_cursor: user32::input::move_device_cursor,
        show_cursor: user32::input::show_device_cursor,
        new_dc: gdi32::dc_with_pixels,
        end_dc: gdi32::end_dc_with_pixels,
        hdr: cocoa::hdr_headroom,
        set_event: || sync::new_event(true),
        signal: |event| {
            sync::set_event(event, true);
        },
        share: sync::share,
        shared: sync::any,
        shared_by_name: sync::any_by_name,
        clock: kernel32::performance_counter,
        allocation: kernel32::allocation,
        view: |mapping| {
            const READ_AND_WRITE: u32 = 2 | 4;
            Some(unsafe { kernel32::files::MapViewOfFileEx(mapping, READ_AND_WRITE, 0, 0, 0, 0) }).filter(|at| *at != 0)
        },
        blocking: |f| {
            let _blocking = Blocking::enter();
            f();
        },
        enter_host: thread::fibers::enter_host,
        leave_host: thread::fibers::leave_host,
        trace: crate::trace::wrap,
    });
}
