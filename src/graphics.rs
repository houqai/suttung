//! d3d11.dll and dxgi.dll. The work is done by Gunnlod, which gets its windows from here.
#![allow(non_snake_case)]
use crate::modules::api;
use crate::thread::{self, Blocking};
use crate::{cocoa, sync, user32};
use gunnlod::{CreateDXGIFactory, CreateDXGIFactory as CreateDXGIFactory1, CreateDXGIFactory2};
use gunnlod::{D3D11CreateDevice, D3D11CreateDeviceAndSwapChain, Host};

api! { lookup_d3d11: D3D11CreateDevice D3D11CreateDeviceAndSwapChain }
api! { lookup_dxgi: CreateDXGIFactory CreateDXGIFactory1 CreateDXGIFactory2 }

pub fn init() {
    gunnlod::com::init(thread::returns::ENTRY_OFFSET);
    gunnlod::init(Host {
        hidden: cocoa::hidden,
        layer: user32::graphics::add_layer,
        place_layer: user32::graphics::place_layer,
        remove_layer: cocoa::remove_layer,
        client_size: user32::graphics::client_size,
        resize: user32::graphics::resize,
        set_fullscreen: user32::graphics::set_fullscreen,
        screen: || {
            let screen = cocoa::screen();
            ((screen.right - screen.left) as u32, (screen.bottom - screen.top) as u32, cocoa::refresh_rate())
        },
        monitor: user32::graphics::MONITOR,
        set_event: || sync::new_event(true),
        blocking: |f| {
            let _blocking = Blocking::enter();
            f();
        },
    });
}
