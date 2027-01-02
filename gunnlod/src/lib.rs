//! Gunnlod: Direct3D 11 and 12 on top of Metal, and the COM objects that Suttung uses elsewhere too.
#![allow(clippy::missing_safety_doc, non_snake_case)]
use std::any::Any;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

#[macro_use]
pub mod com;
#[macro_use]
pub mod metal;
mod bitcode;
mod calls;
mod commands;
mod context;
mod d3d12;
pub mod d3d9;
pub mod ddraw;
mod device;
mod doubles;
mod dxbc;
mod dxgi;
mod dxil;
mod format;
mod global;
mod heat;
pub mod hlsl;
mod effects;
mod hud;
mod memory;
mod msl;
mod op;
pub mod quick;
mod reflect;
mod resource;
mod screen;
mod shared;
mod state;
mod statistics;
mod tessellation;
mod usage;
mod watch;
mod work;

pub use d3d12::{
    D3D12CreateDevice, D3D12GetDebugInterface, D3D12SerializeRootSignature, D3D12SerializeVersionedRootSignature,
};

pub use calls::ten::{D3D10CreateDevice, D3D10CreateDevice1, D3D10CreateDeviceAndSwapChain, D3D10CreateDeviceAndSwapChain1};
pub use calls::blocks::{
    D3D10CreateStateBlock, D3D10StateBlockMaskDifference, D3D10StateBlockMaskDisableAll, D3D10StateBlockMaskDisableCapture,
    D3D10StateBlockMaskEnableAll, D3D10StateBlockMaskEnableCapture, D3D10StateBlockMaskGetSetting, D3D10StateBlockMaskIntersect,
    D3D10StateBlockMaskUnion,
};
pub use effects::{D3D10CreateEffectFromMemory, D3D10CreateEffectPoolFromMemory};
pub use device::{D3D11CreateDevice, D3D11CreateDeviceAndSwapChain};
pub use dxgi::{adapter_name, CreateDXGIFactory, CreateDXGIFactory2, DRIVER_VERSION, LUID};
pub use reflect::{
    D3D10ReflectShader, D3DCreateBlob, D3DGetInputAndOutputSignatureBlob, D3DGetInputSignatureBlob, D3DGetOutputSignatureBlob, D3DReflect,
};
pub use shared::handle_elsewhere;
pub use hud::{frame_time, toggle_hud};

/// A premultiplied RGBA cursor. The rectangle is in fractions of the client area.
pub struct Cursor {
    pub pixels: &'static [u8],
    pub width: usize,
    pub height: usize,
    pub place: [f32; 4],
}

/// What Gunnlod needs from the rest of the system. Windows are handles as numbers.
pub struct Host {
    /// Windows are never shown.
    pub hidden: fn() -> bool,
    /// Puts a CAMetalLayer over the client area of a window.
    pub layer: fn(window: usize) -> Option<metal::Obj>,
    /// Moves the layer if its window has changed since the last call. The number belongs to the layer.
    pub place_layer: fn(window: usize, layer: &metal::Obj, seen: &AtomicUsize),
    pub remove_layer: fn(layer: metal::Obj),
    pub cursor: fn(window: usize, layer: usize, can_draw: bool) -> Option<Cursor>,
    pub client_size: fn(window: usize) -> (u32, u32),
    /// Where the client area begins on the screen.
    pub client_origin: fn(window: usize) -> (i32, i32),
    /// Changes the size of the client area.
    pub resize: fn(window: usize, width: u32, height: u32),
    pub set_fullscreen: fn(window: usize, on: bool),
    /// Width, height and refresh rate.
    pub screen: fn() -> (u32, u32, u32),
    /// All sizes that the screen can have, no matter which one the program has chosen.
    pub screen_sizes: fn() -> Vec<(u32, u32)>,
    /// Gives the screen another size for the program, or the usual one back.
    pub set_mode: fn(Option<(u32, u32)>),
    pub monitor: usize,
    /// Sets a cursor from pixels with blue first, and the point of it that counts.
    pub set_cursor: fn(pixels: &[u8], width: u32, height: u32, hot_x: u32, hot_y: u32),
    pub move_cursor: fn(x: i32, y: i32),
    /// Returns whether it was shown before.
    pub show_cursor: fn(on: bool) -> bool,
    /// A device context of GDI with a copy of these rows, which have 16, 24 or 32 bits for each pixel.
    pub new_dc: fn(pixels: &[u8], width: u32, height: u32, bits: u32, is_565: bool) -> usize,
    /// Gives the pixels back and deletes the device context.
    pub end_dc: fn(dc: usize, pixels: &mut [u8]),
    /// The greatest multiple of SDR brightness that the screen can show.
    pub hdr: fn() -> f32,
    /// Makes an event object that stays set.
    pub set_event: fn() -> usize,
    /// Sets an event object of the program. May be called on any thread.
    pub signal: fn(event: usize),
    /// Makes a handle for something that other parts of the program may open, maybe with a name. None if the name is taken.
    pub share: fn(Arc<dyn Any + Send + Sync>, name: Option<String>) -> Option<usize>,
    pub shared: fn(handle: usize) -> Option<Arc<dyn Any + Send + Sync>>,
    pub shared_by_name: fn(name: &str) -> Option<Arc<dyn Any + Send + Sync>>,
    /// The clock of the program, which counts units of 100 ns.
    pub clock: fn() -> u64,
    /// The start and the size of the memory that the program has allocated around an address.
    pub allocation: fn(address: usize) -> Option<(usize, usize)>,
    /// Makes all of a file mapping visible in memory.
    pub view: fn(mapping: usize) -> Option<usize>,
    /// Runs something that waits.
    pub blocking: fn(&mut dyn FnMut()),
    /// Temporarily restores macOS's gs:0x20 QoS slot while a fiber calls macOS frameworks.
    pub enter_host: fn() -> usize,
    pub leave_host: fn(usize),
    /// Returns the function itself, or code that prints its calls. For looking into problems.
    pub trace: fn(name: &str, function: usize) -> usize,
}
static HOST: OnceLock<Host> = OnceLock::new();
pub fn init(host: Host) {
    let _ = HOST.set(host);
}
pub struct HostQos(usize);
impl Drop for HostQos {
    fn drop(&mut self) {
        if self.0 != 0 {
            if let Some(host) = HOST.get() {
                (host.leave_host)(self.0);
            }
        }
    }
}
/// Set before the first thread becomes a fiber. Until then nothing has to be restored, and each call of Metal asks.
pub static HAS_FIBERS: AtomicBool = AtomicBool::new(false);
#[inline]
pub fn host_qos() -> HostQos {
    if !HAS_FIBERS.load(Relaxed) {
        return HostQos(0);
    }
    HostQos(HOST.get().map_or(0, |host| (host.enter_host)()))
}

/// Reports something that is missing, but only the first time.
pub fn once(text: String) {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    if SEEN.lock().unwrap().get_or_insert_default().insert(text.clone()) {
        eprintln!("gunnlod: {text}");
    }
}

/// For looking into problems: with GUNNLOD_TIMES, what takes long is reported.
fn reports_times() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| std::env::var_os("GUNNLOD_TIMES").is_some())
}
static LAST_FRAME: Mutex<Option<std::time::Instant>> = Mutex::new(None);
fn restart_frame_time() {
    hud::skip_time();
    *LAST_FRAME.lock().unwrap() = Some(std::time::Instant::now());
}
/// Called for each frame. Reports those that come late.
fn time_frame() {
    watch::frame(hud::draws());
    hud::frame();
    if !reports_times() {
        return;
    }
    let now = std::time::Instant::now();
    if let Some(last) = LAST_FRAME.lock().unwrap().replace(now) {
        let ms = (now - last).as_secs_f64() * 1000.0;
        if ms > 33.0 {
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            eprintln!("gunnlod: a frame took {ms:.0} ms until {:.3}", time.as_secs_f64());
        }
    }
}
/// Runs `f`, and reports it if it takes long.
fn timed<T>(name: &str, f: impl FnOnce() -> T) -> T {
    if !reports_times() {
        return f();
    }
    let start = std::time::Instant::now();
    let result = f();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    if ms > 3.0 {
        eprintln!("gunnlod: {name} took {ms:.1} ms on {:?}", std::thread::current().id());
    }
    result
}

#[cfg(test)]
mod tests {
    /// Translates the compiled shaders that GUNNLOD_SHADERS lists, separated by colons.
    #[test]
    fn shaders_from_files() {
        for path in std::env::var("GUNNLOD_SHADERS").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            let shader = crate::dxbc::parse(&std::fs::read(path).unwrap()).unwrap();
            let phases: Vec<_> = if shader.stage == crate::dxbc::Stage::Hull {
                crate::dxbc::hull_phases(&shader).unwrap()
            } else {
                vec![shader.clone()]
            };
            for phase in &phases {
                let role = if matches!(phase.hull_phase, Some(crate::dxbc::HullPhase::Fork(_) | crate::dxbc::HullPhase::Join(_))) {
                    crate::msl::Role::Patch
                } else {
                    crate::msl::Role::Usual
                };
                let translated = crate::msl::translate(phase, role, 0).unwrap();
                println!("--- {path}\n{}\n{:?}", translated.source, translated.bindings);
                crate::metal::compile(&translated.source, crate::msl::ENTRY).unwrap();
            }
        }
    }
}
