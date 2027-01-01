//! d3d11.dll, d3d12.dll, dxgi.dll, and what d3dcompiler_47.dll has for compiled shaders. The work is done by Gunnlod, which gets its windows from here.
#![allow(non_snake_case)]
use crate::modules::api;
use crate::thread::{self, Blocking};
use crate::{cocoa, kernel32, sync, user32};
use gunnlod::{CreateDXGIFactory, CreateDXGIFactory as CreateDXGIFactory1, CreateDXGIFactory2};
use gunnlod::{D3D11CreateDevice, D3D11CreateDeviceAndSwapChain, Host};
use gunnlod::{D3D12CreateDevice, D3D12GetDebugInterface, D3D12SerializeRootSignature, D3D12SerializeVersionedRootSignature};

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
        resize: user32::graphics::resize,
        set_fullscreen: user32::graphics::set_fullscreen,
        screen: || {
            let screen = cocoa::screen();
            ((screen.right - screen.left) as u32, (screen.bottom - screen.top) as u32, cocoa::refresh_rate())
        },
        screen_sizes: || cocoa::screen_sizes().into_iter().map(|(w, h)| (w as u32, h as u32)).collect(),
        monitor: user32::graphics::MONITOR,
        hdr: cocoa::hdr_headroom,
        set_event: || sync::new_event(true),
        signal: |event| {
            sync::set_event(event, true);
        },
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
