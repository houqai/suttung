//! Where programs begin: what the graphics card can do, the sizes of the screen, and new devices.
use super::device::{Creation, Device};
use super::formats;
use super::resource::{kind, usage, INVALID_CALL, NOT_AVAILABLE};
use super::swap::{Parameters, Parameters8};
use crate::com::*;
use crate::device::{has_samples, support};
use crate::metal::{self, Pool};
use crate::{dxgi, HOST};

const DIRECT3D9: Guid = guid(0x81bdcbca, 0x64d4, 0x426d, 0xae8d_ad0147f4275c);
const DIRECT3D9_EX: Guid = guid(0x02177241, 0x69fc, 0x400c, 0x8ff1_93a44df6861d);
const DIRECT3D8: Guid = guid(0x1dd9e8da, 0x1c77, 0x4d40, 0xb0cf_98fefdff9512);

pub struct Factory {
    pub is_eight: bool,
    pub is_ex: bool,
}
impl Class for Factory {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! nine {
            ($($id:expr),*) => {
                interfaces!(Factory, "IDirect3D9"; [$($id),*] {
                    RegisterSoftwareDevice GetAdapterCount GetAdapterIdentifier GetAdapterModeCount EnumAdapterModes
                    GetAdapterDisplayMode CheckDeviceType CheckDeviceFormat CheckDeviceMultiSampleType CheckDepthStencilMatch
                    CheckDeviceFormatConversion GetDeviceCaps GetAdapterMonitor CreateDevice GetAdapterModeCountEx
                    EnumAdapterModesEx GetAdapterDisplayModeEx CreateDeviceEx GetAdapterLUID
                })
            };
        }
        match (self.is_eight, self.is_ex) {
            (true, _) => interfaces!(Factory, "IDirect3D8"; [DIRECT3D8] {
                RegisterSoftwareDevice GetAdapterCount GetAdapterIdentifier8 GetAdapterModeCount8 EnumAdapterModes8
                GetAdapterDisplayMode CheckDeviceType CheckDeviceFormat CheckDeviceMultiSampleType8 CheckDepthStencilMatch
                GetDeviceCaps GetAdapterMonitor CreateDevice8
            }),
            (_, true) => nine!(DIRECT3D9, DIRECT3D9_EX),
            _ => nine!(DIRECT3D9),
        }
    }
}
pub unsafe extern "win64" fn Direct3DCreate9(_version: u32) -> usize {
    Ref::new(Factory { is_eight: false, is_ex: false }).give()
}
pub unsafe extern "win64" fn Direct3DCreate9Ex(_version: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    Ref::new(Factory { is_eight: false, is_ex: true }).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn Direct3DCreate8(_version: u32) -> usize {
    Ref::new(Factory { is_eight: true, is_ex: false }).give()
}
unsafe extern "win64" fn RegisterSoftwareDevice(_this: This<Factory>, _function: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetAdapterCount(_this: This<Factory>) -> u32 {
    1
}

// --- The graphics card ---

/// D3DADAPTER_IDENTIFIER9. Direct3D 8 has no name of the screen.
pub fn identifier(with_screen: bool) -> Vec<u8> {
    const APPLE: u32 = 0x106b;
    const VERSION: u64 = 0x0009_0000_0001_0000;
    let _pool = Pool::new();
    let name = metal::device().map_or(String::new(), |d| metal::text(msg!(d, "name"; Id)));
    let mut all = Vec::new();
    let mut text = |text: &str, room: usize| {
        let start = all.len();
        all.extend(text.bytes().take(room - 1));
        all.resize(start + room, 0);
    };
    text("gunnlod.dll", 512);
    text(&name, 512);
    if with_screen {
        text(r"\\.\DISPLAY1", 32);
    }
    all.extend(VERSION.to_le_bytes());
    for number in [APPLE, 1, 0, 0] {
        all.extend(number.to_le_bytes());
    }
    all.extend(guid(0x7a1f_3c52, 0x90b4, 0x4d6e, 0xa3c8_15e6_02d9_47fb));
    all.extend(1u32.to_le_bytes());
    all
}
use crate::metal::Id;

unsafe fn give_identifier(adapter: u32, out: *mut u8, with_screen: bool) -> Hresult {
    if adapter != 0 || out.is_null() {
        return INVALID_CALL;
    }
    let all = identifier(with_screen);
    std::ptr::copy_nonoverlapping(all.as_ptr(), out, all.len());
    S_OK
}
unsafe extern "win64" fn GetAdapterIdentifier(_this: This<Factory>, adapter: u32, _flags: u32, out: *mut u8) -> Hresult {
    give_identifier(adapter, out, true)
}
unsafe extern "win64" fn GetAdapterIdentifier8(_this: This<Factory>, adapter: u32, _flags: u32, out: *mut u8) -> Hresult {
    give_identifier(adapter, out, false)
}
unsafe extern "win64" fn GetAdapterMonitor(_this: This<Factory>, adapter: u32) -> usize {
    if adapter == 0 { HOST.get().unwrap().monitor } else { 0 }
}
unsafe extern "win64" fn GetAdapterLUID(_this: This<Factory>, adapter: u32, out: *mut u32) -> Hresult {
    if adapter != 0 || out.is_null() {
        return INVALID_CALL;
    }
    std::ptr::copy_nonoverlapping(&dxgi::LUID as *const u64 as *const u32, out, 2);
    S_OK
}

// --- Sizes of the screen ---

/// Formats that the screen can have.
fn is_screen_format(format: u32) -> bool {
    matches!(format, formats::X8R8G8B8 | formats::R5G6B5 | formats::A8R8G8B8)
}
/// D3DDISPLAYMODE
pub unsafe fn display_mode(out: *mut [u32; 4]) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let (width, height, rate) = (HOST.get().unwrap().screen)();
    *out = [width, height, rate, formats::X8R8G8B8];
    S_OK
}
/// D3DDISPLAYMODEEX
pub unsafe fn display_mode_ex(out: *mut [u32; 6], rotation: *mut u32) -> Hresult {
    if let Some(out) = out.as_mut() {
        let (width, height, rate) = (HOST.get().unwrap().screen)();
        *out = mode_ex(width, height, rate, formats::X8R8G8B8);
    }
    if let Some(rotation) = rotation.as_mut() {
        *rotation = 1;
    }
    S_OK
}
fn mode_ex(width: u32, height: u32, rate: u32, format: u32) -> [u32; 6] {
    const PROGRESSIVE: u32 = 1;
    [24, width, height, rate, format, PROGRESSIVE]
}
unsafe extern "win64" fn GetAdapterModeCount(_this: This<Factory>, adapter: u32, format: u32) -> u32 {
    if adapter == 0 && is_screen_format(format) { dxgi::modes().len() as u32 } else { 0 }
}
unsafe extern "win64" fn EnumAdapterModes(_this: This<Factory>, adapter: u32, format: u32, index: u32, out: *mut [u32; 4]) -> Hresult {
    let modes = dxgi::modes();
    let Some((width, height)) = modes.get(index as usize).filter(|_| adapter == 0 && is_screen_format(format)) else {
        return INVALID_CALL;
    };
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = [*width, *height, (HOST.get().unwrap().screen)().2, format];
    S_OK
}
/// Direct3D 8 lists all formats one after another.
const FORMATS8: [u32; 2] = [formats::X8R8G8B8, formats::R5G6B5];
unsafe extern "win64" fn GetAdapterModeCount8(_this: This<Factory>, adapter: u32) -> u32 {
    if adapter == 0 { (dxgi::modes().len() * FORMATS8.len()) as u32 } else { 0 }
}
unsafe extern "win64" fn EnumAdapterModes8(this: This<Factory>, adapter: u32, index: u32, out: *mut [u32; 4]) -> Hresult {
    let count = dxgi::modes().len() as u32;
    let Some(format) = FORMATS8.get((index / count) as usize) else { return INVALID_CALL };
    EnumAdapterModes(this, adapter, *format, index % count, out)
}
unsafe extern "win64" fn GetAdapterDisplayMode(_this: This<Factory>, adapter: u32, out: *mut [u32; 4]) -> Hresult {
    if adapter == 0 { display_mode(out) } else { INVALID_CALL }
}
/// D3DDISPLAYMODEFILTER
unsafe fn filter_format(filter: *const [u32; 3]) -> u32 {
    filter.as_ref().map_or(formats::X8R8G8B8, |f| if f[1] == 0 { formats::X8R8G8B8 } else { f[1] })
}
unsafe extern "win64" fn GetAdapterModeCountEx(this: This<Factory>, adapter: u32, filter: *const [u32; 3]) -> u32 {
    GetAdapterModeCount(this, adapter, filter_format(filter))
}
unsafe extern "win64" fn EnumAdapterModesEx(
    this: This<Factory>, adapter: u32, filter: *const [u32; 3], index: u32, out: *mut [u32; 6],
) -> Hresult {
    let mut mode = [0; 4];
    let result = EnumAdapterModes(this, adapter, filter_format(filter), index, &mut mode);
    if result == S_OK && !out.is_null() {
        *out = mode_ex(mode[0], mode[1], mode[2], mode[3]);
    }
    result
}
unsafe extern "win64" fn GetAdapterDisplayModeEx(_this: This<Factory>, adapter: u32, out: *mut [u32; 6], rotation: *mut u32) -> Hresult {
    if adapter == 0 { display_mode_ex(out, rotation) } else { INVALID_CALL }
}

// --- What works ---

unsafe extern "win64" fn CheckDeviceType(
    _this: This<Factory>, adapter: u32, _kind: u32, screen: u32, back: u32, windowed: i32,
) -> Hresult {
    if adapter != 0 {
        return INVALID_CALL;
    }
    let back = if back == 0 { screen } else { back };
    let is_known = matches!(back, formats::A8R8G8B8 | formats::X8R8G8B8 | formats::R5G6B5 | formats::A1R5G5B5 | formats::X1R5G5B5 | 35);
    if (is_screen_format(screen) || windowed != 0) && is_known { S_OK } else { NOT_AVAILABLE }
}
unsafe extern "win64" fn CheckDeviceFormat(
    _this: This<Factory>, adapter: u32, _kind: u32, _screen: u32, wanted: u32, resource: u32, format: u32,
) -> Hresult {
    const MAKES_MIPS_NOT: Hresult = 0x0876_086f;
    const QUERY_FILTER: u32 = 0x2_0000;
    const QUERY_SRGB: u32 = 0x1_0000 | 0x4_0000;
    const QUERY_BLENDING: u32 = 0x8_0000;
    const SAMPLES: u32 = 0x200;
    const TARGET: u32 = 0x4000;
    const BLENDS: u32 = 0x8000;
    if adapter != 0 {
        return INVALID_CALL;
    }
    if resource == kind::INDEX_BUFFER || resource == kind::VERTEX_BUFFER {
        return if matches!(format, formats::INDEX16 | formats::INDEX32 | formats::VERTEX_DATA) { S_OK } else { NOT_AVAILABLE };
    }
    let Some(f) = formats::of(format) else { return NOT_AVAILABLE };
    let can = metal::device().map_or(0, |d| support(d, f.dxgi).0);
    let is_plain = resource == kind::SURFACE && wanted & (usage::RENDER_TARGET | usage::DEPTH_STENCIL) == 0;
    // Graphics cards do not have textures of these, and programs bring others if they are told.
    let is_odd = matches!(format, formats::R8G8B8 | 27 | 29 | 40 | formats::P8)
        || matches!(f.change, Some(formats::Change::Yuy2 | formats::Change::Uyvy));
    let is_target = f.is_target() || format == formats::NULL;
    let is_wrong = is_odd && !is_plain
        || format == formats::NULL && wanted & usage::RENDER_TARGET == 0
        || wanted & usage::RENDER_TARGET != 0 && (!is_target || can & TARGET == 0)
        || wanted & usage::DEPTH_STENCIL != 0 && !f.is_depth()
        || f.is_depth() && (wanted & usage::DEPTH_STENCIL == 0 || !matches!(resource, kind::SURFACE | kind::TEXTURE))
        || wanted & QUERY_FILTER != 0 && can & SAMPLES == 0
        || wanted & QUERY_BLENDING != 0 && can & BLENDS == 0
        || wanted & QUERY_SRGB != 0 && f.srgb == f.dxgi;
    if is_wrong {
        return NOT_AVAILABLE;
    }
    if wanted & usage::MAKES_MIPS != 0 && !f.is_target() { MAKES_MIPS_NOT } else { S_OK }
}
unsafe extern "win64" fn CheckDeviceMultiSampleType(
    _this: This<Factory>, adapter: u32, _kind: u32, format: u32, _windowed: i32, samples: u32, levels: *mut u32,
) -> Hresult {
    if adapter != 0 || samples > 16 {
        return INVALID_CALL;
    }
    if let Some(levels) = levels.as_mut() {
        *levels = 1;
    }
    let Some(f) = formats::of(format).filter(|f| f.is_target() || f.is_depth()) else { return NOT_AVAILABLE };
    let Some(device) = metal::device() else { return NOT_AVAILABLE };
    const NOT_MASKABLE: u32 = 1;
    match samples {
        0 => S_OK,
        _ if f.dxgi == 0 => NOT_AVAILABLE,
        NOT_MASKABLE => {
            if let Some(levels) = levels.as_mut() {
                // 1, 2, 4 and 8 samples.
                *levels = 1 + [2, 4, 8].into_iter().take_while(|n| has_samples(device, *n)).count() as u32;
            }
            S_OK
        }
        n if n.is_power_of_two() && has_samples(device, n) => S_OK,
        _ => NOT_AVAILABLE,
    }
}
unsafe extern "win64" fn CheckDeviceMultiSampleType8(
    this: This<Factory>, adapter: u32, kind: u32, format: u32, windowed: i32, samples: u32,
) -> Hresult {
    CheckDeviceMultiSampleType(this, adapter, kind, format, windowed, samples, std::ptr::null_mut())
}
unsafe extern "win64" fn CheckDepthStencilMatch(
    _this: This<Factory>, adapter: u32, _kind: u32, _screen: u32, _target: u32, depth: u32,
) -> Hresult {
    if adapter != 0 {
        return INVALID_CALL;
    }
    if formats::of(depth).is_some_and(|f| f.is_depth()) { S_OK } else { NOT_AVAILABLE }
}
unsafe extern "win64" fn CheckDeviceFormatConversion(_this: This<Factory>, adapter: u32, _kind: u32, from: u32, to: u32) -> Hresult {
    let is_known = |f| formats::of(f).is_some();
    if adapter == 0 && is_known(from) && is_known(to) { S_OK } else { NOT_AVAILABLE }
}

/// D3DCAPS9. The first 53 numbers are those of Direct3D 8.
pub fn capabilities(is_eight: bool) -> [u32; 76] {
    const FILTERS: u32 = 0x0703_0700;
    const SIZE: u32 = 16384;
    let f = f32::to_bits;
    let mut c = [0; 76];
    c[..53].copy_from_slice(&[
        1, 0, // real hardware, the first one
        // The highest bits of the device are for curved surfaces and round triangles.
        0x2_0000, 0x7002_0000, 0x3a0, 0x8000_000f, 1, 0x1fb_bff0, 0x1e_cff2,
        if is_eight { 0x0073_6191 } else { 0x0f73_2191 },
        0xff, 0x3fff, 0x3fff, 0xff, 0x8_4208, 0x1_ecc5, FILTERS, FILTERS, FILTERS, 0x3f, 0x3f, 0x1f,
        SIZE, SIZE, 2048, 8192, SIZE, 16, f(1e10), f(-32768.0), f(-32768.0), f(32768.0), f(32768.0), 0, 0x1ff,
        0x10_0008, 0x03fe_ffff, 8, 8, 0x13b, 8, 6, 4, 31, f(256.0), 0x55_5555, 0xff_ffff, 16, 508,
        if is_eight { 0xfffe_0101 } else { 0xfffe_0300 }, 256, if is_eight { 0xffff_0104 } else { 0xffff_0300 }, f(65504.0),
    ]);
    if !is_eight {
        const PREDICATION: u32 = 1;
        c[53..].copy_from_slice(&[
            0x51, f(8.0), 0, 0, 0, 1, 0x3ff, 4, 0x0300_0300,
            PREDICATION, 24, 32, 4,
            0x1f, 24, 32, 4, 512,
            0x0300_0300, 65535, 65535, 32768, 32768,
        ]);
    }
    c
}
pub unsafe fn give_capabilities(out: *mut u32, is_eight: bool) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let c = capabilities(is_eight);
    std::ptr::copy_nonoverlapping(c.as_ptr(), out, if is_eight { 53 } else { 76 });
    S_OK
}
unsafe extern "win64" fn GetDeviceCaps(this: This<Factory>, adapter: u32, _kind: u32, out: *mut u32) -> Hresult {
    if adapter == 0 { give_capabilities(out, this.is_eight) } else { INVALID_CALL }
}

// --- Devices ---

unsafe fn new_device(this: This<Factory>, creation: Creation, p: &mut Parameters, out: *mut usize) -> Hresult {
    if out.is_null() || creation.adapter != 0 {
        return INVALID_CALL;
    }
    *out = 0;
    match Device::new(&this.object(), creation, p) {
        Ok(device) => {
            device.give_to(out);
            S_OK
        }
        Err(e) => {
            crate::once(format!("a device cannot be made with {p:?}"));
            e
        }
    }
}
unsafe extern "win64" fn CreateDevice(
    this: This<Factory>, adapter: u32, kind: u32, window: usize, flags: u32, p: *mut Parameters, out: *mut usize,
) -> Hresult {
    match p.as_mut() {
        Some(p) => new_device(this, Creation { adapter, kind, window, flags }, p, out),
        None => INVALID_CALL,
    }
}
unsafe extern "win64" fn CreateDeviceEx(
    this: This<Factory>, adapter: u32, kind: u32, window: usize, flags: u32, p: *mut Parameters, _mode: usize, out: *mut usize,
) -> Hresult {
    CreateDevice(this, adapter, kind, window, flags, p, out)
}
unsafe extern "win64" fn CreateDevice8(
    this: This<Factory>, adapter: u32, kind: u32, window: usize, flags: u32, p: *mut Parameters8, out: *mut usize,
) -> Hresult {
    let Some(p) = p.as_mut() else { return INVALID_CALL };
    let mut newer = p.newer();
    let result = new_device(this, Creation { adapter, kind, window, flags }, &mut newer, out);
    p.take(&newer);
    result
}
