//! DXGI: the graphics card, the screen, and swap chains, which show frames in windows.
use crate::com::*;
use crate::context::{layer_format, supports_color_space, COLOR_SPACE_HDR10, COLOR_SPACE_SCRGB, COLOR_SPACE_SRGB};
use crate::d3d12::{Device as Device12, Queue, Resource as Resource12, ID3D12_COMMAND_QUEUE};
use crate::device::Device;
use crate::format;
use crate::metal::{self, Id, Pool};
use crate::screen::{self, Screen};
use crate::resource::{bind, create, create_view, Desc, Dimension, Resource, View, ViewKind};
use crate::HOST;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: Id;
    static kCGColorSpaceExtendedLinearSRGB: Id;
    static kCGColorSpaceITUR_2100_PQ: Id;
    fn CGColorSpaceCreateWithName(name: Id) -> Id;
    fn CGColorSpaceRelease(space: Id);
}

pub const IDXGI_OBJECT: Guid = guid(0xaec22fb8, 0x76f3, 0x4639, 0x9be0_28eb43a67a2e);
pub const IDXGI_DEVICE_SUB_OBJECT: Guid = guid(0x3d3e0379, 0xf9de, 0x4d58, 0xbb6c_18d62992f1a6);
pub const IDXGI_DEVICE: Guid = guid(0x54ec77fa, 0x1377, 0x44e6, 0x8c32_88fd5f44c84c);
pub const IDXGI_DEVICE1: Guid = guid(0x77db970f, 0x6276, 0x48ba, 0xba28_070143b4392c);
pub const IDXGI_DEVICE2: Guid = guid(0x05008617, 0xfbfd, 0x4051, 0xa790_144884b4f6a9);
pub const IDXGI_DEVICE3: Guid = guid(0x6007896c, 0x3244, 0x4afd, 0xbf18_a6d3beda5023);
pub const IDXGI_SURFACE: Guid = guid(0xcafcb56c, 0x6ac3, 0x4889, 0xbf47_9e23bbd260ec);
pub const IDXGI_SURFACE1: Guid = guid(0x4ae63092, 0x6327, 0x4c1b, 0x80ae_bfe12ea32b86);
const IDXGI_ADAPTER: Guid = guid(0x2411e7e1, 0x12ac, 0x4ccf, 0xbd14_9798e8534dc0);
const IDXGI_ADAPTER1: Guid = guid(0x29038f61, 0x3839, 0x4626, 0x91fd_086879011a05);
const IDXGI_ADAPTER2: Guid = guid(0x0aa1ae0a, 0xfa0e, 0x4b84, 0x8644_e05ff8e5acb5);
const IDXGI_ADAPTER3: Guid = guid(0x645967a4, 0x1392, 0x4310, 0xa798_8053ce3e93fd);
const IDXGI_ADAPTER4: Guid = guid(0x3c8d99d1, 0x4fbf, 0x4181, 0xa82c_af66bf7bd24e);
const IDXGI_FACTORY: Guid = guid(0x7b7166ec, 0x21c7, 0x44ae, 0xb21a_c9ae321ae369);
const IDXGI_FACTORY1: Guid = guid(0x770aae78, 0xf26f, 0x4dba, 0xa829_253c83d1b387);
const IDXGI_FACTORY2: Guid = guid(0x50c83a1c, 0xe072, 0x4c48, 0x87b0_3630fa36a6d0);
const IDXGI_FACTORY3: Guid = guid(0x25483823, 0xcd46, 0x4c7d, 0x86ca_47aa95b837bd);
const IDXGI_FACTORY4: Guid = guid(0x1bc6ea02, 0xef36, 0x464f, 0xbf0c_21ca39e5168a);
const IDXGI_FACTORY5: Guid = guid(0x7632e1f5, 0xee65, 0x4dca, 0x87fd_84cd75f8838d);
const IDXGI_FACTORY6: Guid = guid(0xc1b6694f, 0xff09, 0x44a9, 0xb03c_77900a0a1d17);
const IDXGI_OUTPUT: Guid = guid(0xae02eedb, 0xc735, 0x4690, 0x8d52_5a8dc20213aa);
const IDXGI_OUTPUT1: Guid = guid(0x00cddea8, 0x939b, 0x4b83, 0xa340_a685226666cc);
const IDXGI_OUTPUT2: Guid = guid(0x595e39d1, 0x2724, 0x4663, 0x99b1_da969de28364);
const IDXGI_OUTPUT3: Guid = guid(0x8a6bb301, 0x7e7e, 0x41f4, 0xa8e0_5b32f7f99b18);
const IDXGI_OUTPUT4: Guid = guid(0xdc7dca35, 0x2196, 0x414d, 0x9f53_617884032a60);
const IDXGI_OUTPUT5: Guid = guid(0x80a07424, 0xab52, 0x42eb, 0x833c_0c42fd282d98);
const IDXGI_OUTPUT6: Guid = guid(0x068346e8, 0xaaec, 0x4b84, 0xadd7_137f513f77a1);
const IDXGI_SWAP_CHAIN: Guid = guid(0x310d36a0, 0xd2e7, 0x4c0a, 0xaa04_6a9d23b8886a);
const IDXGI_SWAP_CHAIN1: Guid = guid(0x790a45f7, 0x0d42, 0x4876, 0x983a_0a55cfe6f4aa);
const IDXGI_SWAP_CHAIN2: Guid = guid(0xa8be2ac4, 0x199f, 0x4946, 0xb331_79599fb98de7);
const IDXGI_SWAP_CHAIN3: Guid = guid(0x94d99bdb, 0xf1f8, 0x4ab0, 0xb236_7da0170edab1);
const IDXGI_SWAP_CHAIN4: Guid = guid(0x3d585d5a, 0xbd4a, 0x489e, 0xb1f4_3dbcb6452ffb);

const DXGI_ERROR_INVALID_CALL: Hresult = 0x887a_0001;
const DXGI_ERROR_NOT_FOUND: Hresult = 0x887a_0002;
const DXGI_ERROR_MORE_DATA: Hresult = 0x887a_0003;
const DXGI_ERROR_FRAME_STATISTICS_DISJOINT: Hresult = 0x887a_000b;
const DXGI_ERROR_NOT_CURRENTLY_AVAILABLE: Hresult = 0x887a_0022;

// --- The factory ---

pub struct Factory {
    /// The window that MakeWindowAssociation has named.
    window: AtomicU64,
    flags: u32,
}
impl Class for Factory {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Factory, "IDXGIFactory";
            [IDXGI_FACTORY, IDXGI_FACTORY1, IDXGI_FACTORY2, IDXGI_FACTORY3, IDXGI_FACTORY4, IDXGI_FACTORY5, IDXGI_FACTORY6,
             IDXGI_OBJECT] {
                (set_private::<Factory>) (set_private_interface::<Factory>) (get_private::<Factory>) NoParent
                EnumAdapters MakeWindowAssociation GetWindowAssociation CreateSwapChain "CreateSoftwareAdapter"
                EnumAdapters IsCurrent IsWindowedStereoEnabled CreateSwapChainForHwnd "CreateSwapChainForCoreWindow"
                GetSharedResourceAdapterLuid "RegisterStereoStatusWindow" "RegisterStereoStatusEvent" Unregister
                RegisterStatus RegisterStatus Unregister "CreateSwapChainForComposition" GetCreationFlags
                EnumAdapterByLuid "EnumWarpAdapter" CheckFeatureSupport EnumAdapterByGpuPreference
            })
    }
}
unsafe extern "win64" fn NoParent(_this: This<Factory>, _id: *const Guid, out: *mut usize) -> Hresult {
    *out = 0;
    E_NOINTERFACE
}
unsafe extern "win64" fn EnumAdapters(_this: This<Factory>, index: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    *out = 0;
    if index > 0 || metal::device().is_none() {
        return DXGI_ERROR_NOT_FOUND;
    }
    default_adapter().give_to(out);
    S_OK
}
unsafe extern "win64" fn EnumAdapterByGpuPreference(
    _this: This<Factory>, index: u32, _preference: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    if index > 0 || metal::device().is_none() {
        *out = 0;
        return DXGI_ERROR_NOT_FOUND;
    }
    query(from_address::<Adapter>(default_adapter().address()), id, out)
}
unsafe extern "win64" fn EnumAdapterByLuid(_this: This<Factory>, luid: u64, id: *const Guid, out: *mut usize) -> Hresult {
    if luid != LUID {
        *out = 0;
        return DXGI_ERROR_NOT_FOUND;
    }
    query(from_address::<Adapter>(default_adapter().address()), id, out)
}
unsafe extern "win64" fn MakeWindowAssociation(this: This<Factory>, window: u64, _flags: u32) -> Hresult {
    this.window.store(window, SeqCst);
    S_OK
}
unsafe extern "win64" fn GetWindowAssociation(this: This<Factory>, out: *mut u64) -> Hresult {
    *out = this.window.load(SeqCst);
    S_OK
}
unsafe extern "win64" fn IsCurrent(_this: This<Factory>) -> i32 {
    1
}
unsafe extern "win64" fn IsWindowedStereoEnabled(_this: This<Factory>) -> i32 {
    0
}
unsafe extern "win64" fn GetSharedResourceAdapterLuid(_this: This<Factory>, _handle: usize, out: *mut u64) -> Hresult {
    *out = LUID;
    S_OK
}
// Windows are never reported as covered, so there is nothing to tell.
unsafe extern "win64" fn RegisterStatus(_this: This<Factory>, _a: usize, _b: usize, _c: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Unregister(_this: This<Factory>, _cookie: u32) {}
unsafe extern "win64" fn GetCreationFlags(this: This<Factory>) -> u32 {
    this.flags
}
unsafe extern "win64" fn CheckFeatureSupport(_this: This<Factory>, feature: u32, out: *mut u32, len: u32) -> Hresult {
    const ALLOW_TEARING: u32 = 0;
    if feature != ALLOW_TEARING || len != 4 {
        return DXGI_ERROR_INVALID_CALL;
    }
    *out = 1;
    S_OK
}

fn new_factory(flags: u32) -> Ref<Factory> {
    Ref::new(Factory { window: AtomicU64::new(0), flags })
}
pub unsafe extern "win64" fn CreateDXGIFactory2(flags: u32, id: *const Guid, out: *mut usize) -> Hresult {
    query(from_address::<Factory>(new_factory(flags).address()), id, out)
}
pub unsafe extern "win64" fn CreateDXGIFactory(id: *const Guid, out: *mut usize) -> Hresult {
    CreateDXGIFactory2(0, id, out)
}

// --- The graphics card ---

pub const LUID: u64 = 0x5a7e;
pub struct Adapter;
pub fn default_adapter() -> Ref<Adapter> {
    Ref::new(Adapter)
}
impl Class for Adapter {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Adapter, "IDXGIAdapter";
            [IDXGI_ADAPTER, IDXGI_ADAPTER1, IDXGI_ADAPTER2, IDXGI_ADAPTER3, IDXGI_ADAPTER4, IDXGI_OBJECT] {
                (set_private::<Adapter>) (set_private_interface::<Adapter>) (get_private::<Adapter>) GetAdapterParent
                EnumOutputs (GetAdapterDesc::<304>) CheckInterfaceSupport (GetAdapterDesc::<312>) (GetAdapterDesc::<320>)
                "RegisterHardwareContentProtectionTeardownStatusEvent" "UnregisterHardwareContentProtectionTeardownStatus"
                QueryVideoMemoryInfo SetVideoMemoryReservation "RegisterVideoMemoryBudgetChangeNotificationEvent"
                "UnregisterVideoMemoryBudgetChangeNotification" (GetAdapterDesc::<320>)
            })
    }
}
/// DXGI_ADAPTER_DESC3. The older ones are shorter.
#[repr(C)]
struct AdapterDesc {
    name: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    video_memory: usize,
    system_memory: usize,
    shared_memory: usize,
    luid: [u32; 2],
    flags: u32,
    preemption: [u32; 2],
}
narrow::shape!(AdapterDesc { name: [u16; 128], vendor: u32, device: u32, subsystem: u32, revision: u32, video_memory: usize,
    system_memory: usize, shared_memory: usize, luid: [u32; 2], flags: u32, preemption: [u32; 2] });
pub const DRIVER_VERSION: [u16; 4] = [31, 0, 15, 5000];
pub fn adapter_name() -> String {
    let _pool = Pool::new();
    metal::device().map_or(String::new(), |d| metal::text(msg!(d, "name"; Id)))
}
pub fn video_memory() -> usize {
    /// Programs of 32 bits cannot address more, and may take the number as signed.
    const MOST: usize = 0x7fff_0000;
    // For trying out how much a program takes when it is told less.
    static CHOSEN: OnceLock<Option<usize>> = OnceLock::new();
    let chosen = CHOSEN.get_or_init(|| Some(std::env::var("GUNNLOD_VIDEO_MB").ok()?.parse::<usize>().ok()? << 20));
    let all = || metal::device().map_or(0, |d| msg!(d, "recommendedMaxWorkingSetSize"; u64)) as usize;
    let all = chosen.unwrap_or_else(all);
    if narrow::is_on() { all.min(MOST) } else { all }
}
unsafe extern "win64" fn GetAdapterDesc<const LEN: usize>(_this: This<Adapter>, out: *mut u8) -> Hresult {
    const APPLE: u32 = 0x106b;
    let _pool = Pool::new();
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut desc = AdapterDesc {
        name: [0; 128], vendor: APPLE, device: 1, subsystem: 0, revision: 0, video_memory: video_memory(), system_memory: 0,
        shared_memory: video_memory(), luid: [LUID as u32, (LUID >> 32) as u32], flags: 0, preemption: [0; 2],
    };
    let name = adapter_name();
    for (to, from) in desc.name[..127].iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    // Without the padding at the end, a structure of 32 bits misses 4 bytes for each of the three sizes of memory,
    // and the longer ones 4 bytes more.
    let len = match LEN {
        _ if !narrow::is_on() => LEN,
        304 => 292,
        _ => LEN - 16,
    };
    narrow::types::lend(&mut desc, |desc| std::ptr::copy_nonoverlapping(desc as *const u8, out, len));
    S_OK
}
unsafe extern "win64" fn GetAdapterParent(_this: This<Adapter>, id: *const Guid, out: *mut usize) -> Hresult {
    CreateDXGIFactory(id, out)
}
unsafe extern "win64" fn EnumOutputs(_this: This<Adapter>, index: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    if index > 0 {
        return DXGI_ERROR_NOT_FOUND;
    }
    Ref::new(Output).give_to(out);
    S_OK
}
unsafe extern "win64" fn CheckInterfaceSupport(_this: This<Adapter>, _id: *const Guid, version: *mut u64) -> Hresult {
    if !version.is_null() {
        *version = DRIVER_VERSION.iter().fold(0, |all, n| all << 16 | u64::from(*n));
    }
    S_OK
}
unsafe extern "win64" fn QueryVideoMemoryInfo(_this: This<Adapter>, _node: u32, group: u32, out: *mut [u64; 4]) -> Hresult {
    const LOCAL: u32 = 0;
    let used = metal::device().map_or(0, |d| msg!(d, "currentAllocatedSize"; usize)) as u64;
    let budget = video_memory() as u64;
    *out = if group == LOCAL { [budget, used, budget / 2, 0] } else { [0; 4] };
    S_OK
}
unsafe extern "win64" fn SetVideoMemoryReservation(_this: This<Adapter>, _node: u32, _group: u32, _size: u64) -> Hresult {
    S_OK
}

// --- The screen ---

struct Output;
impl Class for Output {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Output, "IDXGIOutput"; [IDXGI_OUTPUT, IDXGI_OUTPUT1, IDXGI_OUTPUT2, IDXGI_OUTPUT3, IDXGI_OUTPUT4,
            IDXGI_OUTPUT5, IDXGI_OUTPUT6, IDXGI_OBJECT] {
            (set_private::<Output>) (set_private_interface::<Output>) (get_private::<Output>) GetOutputParent
            GetOutputDesc (GetDisplayModeList::<7>) (FindClosestMatchingMode::<7>) WaitForVBlank TakeOwnership ReleaseOwnership
            GetGammaControlCapabilities SetGammaControl GetGammaControl "SetDisplaySurface" "GetDisplaySurfaceData"
            GetOutputStatistics (GetDisplayModeList::<8>) (FindClosestMatchingMode::<8>) "GetDisplaySurfaceData1"
            "DuplicateOutput" SupportsOverlays CheckOverlaySupport CheckOverlayColorSpaceSupport "DuplicateOutput1"
            GetOutputDesc1 CheckHardwareCompositionSupport
        })
    }
}
/// Width, height, refresh rate as a fraction, format, scanline order and scaling. The newer
/// one also tells about stereo.
type Mode<const N: usize> = [u32; N];

/// Width, height and refresh rate. Unity asks several times for each frame, and macOS asks another
/// process each time, so an answer is good for a moment.
fn screen() -> (u32, u32, u32) {
    const MOMENT: Duration = Duration::from_millis(250);
    let mut last = LAST_SCREEN.lock().unwrap();
    match *last {
        Some((time, screen)) if time.elapsed() < MOMENT => screen,
        _ => last.insert((Instant::now(), (HOST.get().unwrap().screen)())).1,
    }
}
static LAST_SCREEN: Mutex<Option<(Instant, (u32, u32, u32))>> = Mutex::new(None);

/// In full screen, the screen takes the size of the buffers, or the nearest one that it has. Programs count on that:
/// they take the place of the cursor on the screen for a place in their picture. None gives the usual size back.
fn set_mode(size: Option<(u32, u32)>) {
    let size = size.map(|size| nearest_mode(size, &modes()));
    (HOST.get().unwrap().set_mode)(size);
    *LAST_SCREEN.lock().unwrap() = None;
}
fn nearest_mode(size: (u32, u32), all: &[(u32, u32)]) -> (u32, u32) {
    all.iter().copied().min_by_key(|m| m.0.abs_diff(size.0) + m.1.abs_diff(size.1)).unwrap_or(size)
}
#[test]
fn modes_for_buffers() {
    let all = [(640, 480), (1280, 720), (1344, 840), (2600, 1626)];
    assert_eq!(nearest_mode((1344, 840), &all), (1344, 840));
    assert_eq!(nearest_mode((100, 50), &all), (640, 480));
    assert_eq!(nearest_mode((3840, 2160), &all), (2600, 1626));
}
/// All sizes that the screen can have, and common ones that fit. A smaller size that the program has chosen must not
/// take the larger ones from this list, or it could never go back.
pub fn modes() -> Vec<(u32, u32)> {
    const COMMON: [(u32, u32); 14] = [
        (640, 480), (800, 600), (1024, 768), (1152, 864), (1280, 720), (1280, 800), (1280, 1024), (1366, 768), (1440, 900),
        (1600, 900), (1680, 1050), (1920, 1080), (1920, 1200), (2560, 1440),
    ];
    static LAST: Mutex<Option<(Instant, Vec<(u32, u32)>)>> = Mutex::new(None);
    const MOMENT: Duration = Duration::from_secs(2);
    let mut last = LAST.lock().unwrap();
    if let Some((_, all)) = last.as_ref().filter(|(time, _)| time.elapsed() < MOMENT) {
        return all.clone();
    }
    let mut all = (HOST.get().unwrap().screen_sizes)();
    let widest = all.iter().map(|m| m.0).max().unwrap_or(0);
    let highest = all.iter().map(|m| m.1).max().unwrap_or(0);
    all.extend(COMMON.into_iter().filter(|(w, h)| *w <= widest && *h <= highest));
    all.sort();
    all.dedup();
    last.insert((Instant::now(), all)).1.clone()
}
fn mode<const N: usize>(width: u32, height: u32, format: u32) -> Mode<N> {
    const PROGRESSIVE: u32 = 1;
    let mut mode = [0; N];
    mode[..7].copy_from_slice(&[width, height, screen().2, 1, format, PROGRESSIVE, 0]);
    mode
}
unsafe extern "win64" fn GetOutputParent(_this: This<Output>, id: *const Guid, out: *mut usize) -> Hresult {
    query(from_address::<Adapter>(default_adapter().address()), id, out)
}
/// DXGI_OUTPUT_DESC
#[repr(C)]
struct OutputDesc {
    name: [u16; 32],
    place: [i32; 4],
    attached: i32,
    rotation: u32,
    monitor: usize,
}
narrow::shape!(OutputDesc { name: [u16; 32], place: [i32; 4], attached: i32, rotation: u32, monitor: usize });
unsafe extern "win64" fn GetOutputDesc(_this: This<Output>, out: *mut OutputDesc) -> Hresult {
    const NOT_ROTATED: u32 = 1;
    let (width, height, _) = screen();
    let mut name = [0; 32];
    for (to, from) in name.iter_mut().zip(r"\\.\DISPLAY1".encode_utf16()) {
        *to = from;
    }
    let place = [0, 0, width as i32, height as i32];
    out.write(OutputDesc { name, place, attached: 1, rotation: NOT_ROTATED, monitor: HOST.get().unwrap().monitor });
    S_OK
}
/// DXGI_OUTPUT_DESC1
#[repr(C)]
struct OutputDesc1 {
    basic: OutputDesc,
    bits: u32,
    color_space: u32,
    /// Where red, green, blue and white are in the CIE diagram.
    primaries: [[f32; 2]; 4],
    /// The least and the greatest luminance, and the greatest one of the whole screen, in nits.
    luminance: [f32; 3],
}
narrow::shape!(OutputDesc1 { basic: OutputDesc, bits: u32, color_space: u32, primaries: [[f32; 2]; 4], luminance: [f32; 3] });
/// Describes the screen, with HDR when the screen can show more than SDR brightness.
unsafe extern "win64" fn GetOutputDesc1(this: This<Output>, out: *mut OutputDesc1) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    const SRGB: u32 = 0;
    const HDR10: u32 = 12;
    GetOutputDesc(this, &raw mut (*out).basic);
    let headroom = (HOST.get().unwrap().hdr)();
    if headroom > 1.0 {
        (*out).bits = 10;
        (*out).color_space = HDR10;
        (*out).primaries = [[0.708, 0.292], [0.17, 0.797], [0.131, 0.046], [0.3127, 0.329]];
        (*out).luminance = [0.005, 100.0, 100.0 * headroom];
    } else {
        (*out).bits = 8;
        (*out).color_space = SRGB;
        (*out).primaries = [[0.64, 0.33], [0.3, 0.6], [0.15, 0.06], [0.3127, 0.329]];
        (*out).luminance = [0.5, 270.0, 270.0];
    }
    S_OK
}
unsafe extern "win64" fn SupportsOverlays(_this: This<Output>) -> i32 {
    0
}
unsafe extern "win64" fn CheckOverlaySupport(_this: This<Output>, _format: u32, _device: usize, flags: *mut u32) -> Hresult {
    *flags = 0;
    S_OK
}
unsafe extern "win64" fn CheckOverlayColorSpaceSupport(
    _this: This<Output>, _format: u32, _color_space: u32, _device: usize, flags: *mut u32,
) -> Hresult {
    *flags = 0;
    S_OK
}
unsafe extern "win64" fn CheckHardwareCompositionSupport(_this: This<Output>, flags: *mut u32) -> Hresult {
    *flags = 0;
    S_OK
}
unsafe extern "win64" fn GetDisplayModeList<const N: usize>(
    _this: This<Output>, format: u32, _flags: u32, count: *mut u32, out: *mut Mode<N>,
) -> Hresult {
    if count.is_null() {
        return E_INVALIDARG;
    }
    let modes = if matches!(format, 10 | 24 | 28 | 29 | 87 | 91) { modes() } else { Vec::new() };
    let room = std::mem::replace(&mut *count, modes.len() as u32);
    if out.is_null() {
        return S_OK;
    }
    if (room as usize) < modes.len() {
        *count = room;
        return DXGI_ERROR_MORE_DATA;
    }
    for (i, (width, height)) in modes.into_iter().enumerate() {
        *out.add(i) = mode(width, height, format);
    }
    S_OK
}
unsafe extern "win64" fn FindClosestMatchingMode<const N: usize>(
    _this: This<Output>, wanted: *const Mode<N>, out: *mut Mode<N>, _device: usize,
) -> Hresult {
    let wanted = &*wanted;
    let (mut width, mut height, _) = screen();
    if wanted[0] != 0 && wanted[1] != 0 {
        let distance = |m: &(u32, u32)| m.0.abs_diff(wanted[0]) + m.1.abs_diff(wanted[1]);
        (width, height) = modes().into_iter().min_by_key(distance).unwrap();
    }
    *out = mode(width, height, if wanted[4] == 0 { format::R8G8B8A8_UNORM } else { wanted[4] });
    S_OK
}
unsafe extern "win64" fn WaitForVBlank(_this: This<Output>) -> Hresult {
    let time = std::time::Duration::from_nanos(1_000_000_000 / u64::from(screen().2.max(1)));
    (HOST.get().unwrap().blocking)(&mut || std::thread::sleep(time));
    S_OK
}
unsafe extern "win64" fn TakeOwnership(_this: This<Output>, _device: usize, _exclusive: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn ReleaseOwnership(_this: This<Output>) {}
/// How many points the curves of DXGI_GAMMA_CONTROL have.
const POINTS: usize = 1025;
/// Three factors, three numbers to add, and red, green and blue for each point.
type Gamma = [f32; 6 + POINTS * 3];
static GAMMA: Mutex<Option<Box<Gamma>>> = Mutex::new(None);
/// So that frames only look at the lock if a program uses this at all.
static HAS_GAMMA: AtomicBool = AtomicBool::new(false);

fn ramp_from(gamma: &Gamma) -> screen::Ramp {
    std::array::from_fn(|c| std::array::from_fn(|i| {
        let place = i as f32 / 255.0 * (POINTS - 1) as f32;
        let (first, part) = (place as usize, place.fract());
        let value = |n: usize| gamma[6 + n.min(POINTS - 1) * 3 + c];
        let between = value(first) + (value(first + 1) - value(first)) * part;
        ((between * gamma[c] + gamma[3 + c]).clamp(0.0, 1.0) * 65535.0).round() as u16
    }))
}
/// DXGI_GAMMA_CONTROL_CAPABILITIES: whether factors work, the greatest and the least value, and where the points are.
unsafe extern "win64" fn GetGammaControlCapabilities(_this: This<Output>, out: *mut [f32; 4 + POINTS]) -> Hresult {
    let Some(out) = out.as_mut() else { return E_INVALIDARG };
    out[..4].copy_from_slice(&[f32::from_bits(1), 1.0, 0.0, f32::from_bits(POINTS as u32)]);
    out[4..].iter_mut().enumerate().for_each(|(i, to)| *to = i as f32 / (POINTS - 1) as f32);
    S_OK
}
unsafe extern "win64" fn SetGammaControl(_this: This<Output>, gamma: *const Gamma) -> Hresult {
    let Some(gamma) = gamma.as_ref() else { return E_INVALIDARG };
    *GAMMA.lock().unwrap() = Some(Box::new(*gamma));
    HAS_GAMMA.store(true, Relaxed);
    S_OK
}
unsafe extern "win64" fn GetGammaControl(_this: This<Output>, out: *mut Gamma) -> Hresult {
    let Some(out) = out.as_mut() else { return E_INVALIDARG };
    *out = match &*GAMMA.lock().unwrap() {
        Some(gamma) => **gamma,
        None => std::array::from_fn(|i| match i {
            0..=2 => 1.0,
            3..=5 => 0.0,
            _ => ((i - 6) / 3) as f32 / (POINTS - 1) as f32,
        }),
    };
    S_OK
}
/// Windows that fill the screen get the brightness that the program has set for it.
fn use_gamma(window: usize, is_fullscreen: bool) {
    if HAS_GAMMA.load(Relaxed) {
        let ramp = GAMMA.lock().unwrap().as_ref().filter(|_| is_fullscreen).map(|g| ramp_from(g));
        screen::set_ramp(window, ramp.as_ref());
    }
}
unsafe extern "win64" fn GetOutputStatistics(_this: This<Output>, _out: usize) -> Hresult {
    DXGI_ERROR_FRAME_STATISTICS_DISJOINT
}

// --- Swap chains ---

/// DXGI_SWAP_CHAIN_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SwapDesc {
    mode: Mode<7>,
    samples: [u32; 2],
    usage: u32,
    count: u32,
    window: usize,
    windowed: i32,
    effect: u32,
    flags: u32,
}
narrow::shape!(SwapDesc { mode: Mode<7>, samples: [u32; 2], usage: u32, count: u32, window: usize, windowed: i32,
    effect: u32, flags: u32 });
/// DXGI_SWAP_CHAIN_DESC1
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwapDesc1 {
    width: u32,
    height: u32,
    format: u32,
    stereo: i32,
    samples: [u32; 2],
    usage: u32,
    count: u32,
    scaling: u32,
    effect: u32,
    alpha: u32,
    flags: u32,
}
narrow::same!(SwapDesc1);
/// What the frames are drawn with.
enum Source {
    Eleven(Ref<Device>),
    Twelve(Ref<Queue>),
}
#[derive(Clone)]
enum Buffers {
    /// There is only one, which keeps its contents. Metal has the others.
    Eleven(Ref<Resource>),
    /// Programs count them, and use them one after another.
    Twelve(Vec<Ref<Resource12>>),
}
pub struct Chain {
    source: Source,
    window: usize,
    /// Where the frames go. None if the window is not shown.
    screen: Option<Screen>,
    layer_place: AtomicUsize,
    state: Mutex<ChainState>,
}
impl Drop for Chain {
    fn drop(&mut self) {
        if let Some(screen) = self.screen.take() {
            (HOST.get().unwrap().remove_layer)(screen.layer.clone());
        }
        // Programs should leave full screen before this, but the screen must not stay small if they forget it.
        if self.state.get_mut().unwrap().fullscreen {
            set_mode(None);
        }
    }
}
struct ChainState {
    desc: SwapDesc1,
    color_space: u32,
    refresh: [u32; 2],
    buffers: Buffers,
    /// The buffer that the program draws to, in Direct3D 12.
    current: u32,
    fullscreen: bool,
    presents: u32,
    rotation: u32,
    latency: u32,
    background: [f32; 4],
}
impl Class for Chain {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Chain, "IDXGISwapChain";
            [IDXGI_SWAP_CHAIN, IDXGI_SWAP_CHAIN1, IDXGI_SWAP_CHAIN2, IDXGI_SWAP_CHAIN3, IDXGI_SWAP_CHAIN4,
             IDXGI_DEVICE_SUB_OBJECT, IDXGI_OBJECT] {
                (set_private::<Chain>) (set_private_interface::<Chain>) (get_private::<Chain>) GetChainParent
                GetChainDevice Present GetBuffer SetFullscreenState GetFullscreenState GetDesc ResizeBuffers
                ResizeTarget GetContainingOutput GetFrameStatistics GetLastPresentCount GetDesc1 GetFullscreenDesc GetHwnd
                "GetCoreWindow" Present1 IsTemporaryMonoSupported GetRestrictToOutput SetBackgroundColor GetBackgroundColor
                SetRotation GetRotation "SetSourceSize" GetSourceSize SetChainLatency GetChainLatency
                GetFrameLatencyWaitableObject "SetMatrixTransform" "GetMatrixTransform" GetCurrentBackBufferIndex
                CheckColorSpaceSupport SetColorSpace1 ResizeBuffers1 SetHDRMetaData
            })
    }
}

/// Makes back buffers. A size of zero stands for that of the window.
unsafe fn new_buffers(source: &Source, window: usize, desc: &mut SwapDesc1) -> Result<Buffers, Hresult> {
    if desc.width == 0 || desc.height == 0 {
        let (width, height) = (HOST.get().unwrap().client_size)(window);
        if desc.width == 0 {
            desc.width = width.max(8);
        }
        if desc.height == 0 {
            desc.height = height.max(8);
        }
    }
    const SHADER_INPUT: u32 = 0x10;
    const UNORDERED_ACCESS: u32 = 0x400;
    const SHADER_RESOURCE: u32 = 8;
    let device = match source {
        Source::Eleven(device) => device,
        Source::Twelve(queue) => {
            let can_access = desc.usage & UNORDERED_ACCESS != 0;
            let make = |_| queue.new_buffer(desc.width, desc.height, desc.format, can_access);
            return (0..desc.count.max(1)).map(make).collect::<Result<_, _>>().map(Buffers::Twelve);
        }
    };
    let mut flags = bind::RENDER_TARGET;
    if desc.usage & SHADER_INPUT != 0 {
        flags |= SHADER_RESOURCE;
    }
    if desc.usage & UNORDERED_ACCESS != 0 {
        flags |= bind::UNORDERED_ACCESS;
    }
    let texture = Desc {
        dimension: Dimension::D2, width: desc.width, height: desc.height, depth: 1, mips: 1, array: 1, format: desc.format,
        samples: desc.samples[0].max(1), quality: desc.samples[1], usage: 0, bind: flags, cpu: 0, misc: 0, stride: 0,
    };
    let mut out = 0;
    match create(device, texture, narrow::List(std::ptr::null_mut()), &mut out) {
        S_OK => {
            let buffer = from_address::<Resource>(out);
            let own = buffer.object();
            // Its contents are not defined, but black is expected.
            let mut view = 0;
            create_view(device, ViewKind::RenderTarget, buffer, std::ptr::null(), &mut view);
            if view != 0 {
                let _pool = Pool::new();
                let view = from_address::<View>(view);
                device.context().lock().clear(view.object(), [0.0; 4], None, None);
                release(view);
            }
            release(buffer);
            Ok(Buffers::Eleven(own))
        }
        e => Err(e),
    }
}

/// Tells the layer how the numbers in its pictures should be understood.
unsafe fn set_layer_color_space(layer: &metal::Obj, format: u32, color_space: u32) {
    let is_hdr_format = matches!(format, format::R16G16B16A16_FLOAT | format::R10G10B10A2_UNORM);
    let (name, is_hdr) = if !is_hdr_format {
        (std::ptr::null_mut(), false)
    } else {
        match color_space {
            COLOR_SPACE_SCRGB => (kCGColorSpaceExtendedLinearSRGB, true),
            COLOR_SPACE_HDR10 => (kCGColorSpaceITUR_2100_PQ, true),
            _ => (kCGColorSpaceSRGB, false),
        }
    };
    let space: Id = if name.is_null() { std::ptr::null_mut() } else { CGColorSpaceCreateWithName(name) };
    msg!(layer.0, "setColorspace:", space => Id; ());
    msg!(layer.0, "setWantsExtendedDynamicRangeContent:", is_hdr => bool; ());
    if !space.is_null() {
        CGColorSpaceRelease(space);
    }
}

unsafe fn new_chain(source: Source, window: usize, mut desc: SwapDesc1, refresh: [u32; 2]) -> Result<Ref<Chain>, Hresult> {
    const LAST_EFFECT: u32 = 4;
    let host = HOST.get().unwrap();
    if window == 0 || desc.effect > LAST_EFFECT || desc.count > 16 || desc.stereo != 0 {
        return Err(DXGI_ERROR_INVALID_CALL);
    }
    let _pool = Pool::new();
    let buffers = new_buffers(&source, window, &mut desc)?;
    let layer = if (host.hidden)() { None } else { (host.layer)(window) };
    if let Some(layer) = &layer {
        if let Some(device) = metal::device() {
            msg!(layer.0, "setDevice:", device => Id; ());
        }
        msg!(layer.0, "setPixelFormat:", layer_format(desc.format) => usize; ());
        set_layer_color_space(layer, desc.format, COLOR_SPACE_SRGB);
    }
    // Direct3D 11 has a latency for the device, which counts until the program sets another one.
    let latency = if let Source::Twelve(_) = source { 3 } else { 1 };
    let state = ChainState {
        desc, color_space: COLOR_SPACE_SRGB, refresh, buffers, current: 0, fullscreen: false, presents: 0,
        rotation: 1, latency, background: [0.0; 4],
    };
    Ok(Ref::new(Chain {
        source,
        window,
        screen: layer.map(|layer| Screen { layer, window }),
        layer_place: AtomicUsize::new(0),
        state: Mutex::new(state),
    }))
}
pub unsafe fn new_swap_chain(device: &Ref<Device>, desc: &SwapDesc) -> Result<Ref<Chain>, Hresult> {
    old_chain(Source::Eleven(device.clone()), desc)
}
/// A swap chain that only shows pictures of others, which have their own sizes.
pub fn new_plain_chain(device: &Ref<Device>, window: usize) -> Result<Ref<Chain>, Hresult> {
    const SMALL: u32 = 8;
    let desc = SwapDesc1 {
        width: SMALL, height: SMALL, format: format::B8G8R8A8_UNORM, stereo: 0, samples: [1, 0], usage: 0x20, count: 1, scaling: 0,
        effect: 0, alpha: 0, flags: 0,
    };
    unsafe { new_chain(Source::Eleven(device.clone()), window, desc, [0, 1]) }
}
impl Chain {
    /// Shows a picture that is not one of its own.
    pub fn show(&self, picture: &Ref<Resource>, interval: u32) {
        let Source::Eleven(device) = &self.source else { return };
        if let Some(screen) = &self.screen {
            (HOST.get().unwrap().place_layer)(self.window, &screen.layer, &self.layer_place);
        }
        device.context().present(picture, self.screen.as_ref(), interval, COLOR_SPACE_SRGB);
    }
}
/// Makes a swap chain from the older description.
unsafe fn old_chain(source: Source, desc: &SwapDesc) -> Result<Ref<Chain>, Hresult> {
    let [width, height, rate, base, format, ..] = desc.mode;
    let desc1 = SwapDesc1 {
        width, height, format, stereo: 0, samples: desc.samples, usage: desc.usage, count: desc.count, scaling: 0,
        effect: desc.effect, alpha: 0, flags: desc.flags,
    };
    let chain = new_chain(source, desc.window, desc1, [rate, base])?;
    if desc.windowed == 0 {
        SetFullscreenState(from_address(chain.address()), 1, 0);
    }
    Ok(chain)
}
/// A device of Direct3D 11 or a queue of Direct3D 12, from any of its interfaces.
unsafe fn source_of(object: usize) -> Option<Source> {
    /// Asks for an interface that only this class has.
    unsafe fn ask<T: Class>(object: &Unknown, id: &Guid) -> Option<Ref<T>> {
        let query: unsafe extern "win64" fn(usize, *const Guid, *mut usize) -> Hresult = narrow::method(object.0, 0);
        let mut out = 0;
        if query(object.0, id, &mut out) != S_OK {
            return None;
        }
        let found = from_address::<T>(out);
        let own = found.object();
        release(found);
        Some(own)
    }
    let object = Unknown::new(object)?;
    let eleven = ask(&object, &IDXGI_DEVICE).map(Source::Eleven);
    eleven.or_else(|| ask(&object, &ID3D12_COMMAND_QUEUE).map(Source::Twelve))
}
unsafe extern "win64" fn CreateSwapChain(_this: This<Factory>, device: usize, desc: *const SwapDesc, out: *mut usize) -> Hresult {
    if desc.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    *out = 0;
    let Some(source) = source_of(device) else { return DXGI_ERROR_INVALID_CALL };
    match old_chain(source, &*desc) {
        Ok(chain) => {
            chain.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn CreateSwapChainForHwnd(
    _this: This<Factory>, device: usize, window: usize, desc: *const SwapDesc1, fullscreen: *const [u32; 5], _output: usize,
    out: *mut usize,
) -> Hresult {
    if desc.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    *out = 0;
    let Some(source) = source_of(device) else { return DXGI_ERROR_INVALID_CALL };
    let refresh = fullscreen.as_ref().map_or([0, 1], |f| [f[0], f[1]]);
    match new_chain(source, window, *desc, refresh) {
        Ok(chain) => {
            if fullscreen.as_ref().is_some_and(|f| f[4] == 0) {
                SetFullscreenState(from_address(chain.address()), 1, 0);
            }
            chain.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "win64" fn GetChainParent(_this: This<Chain>, id: *const Guid, out: *mut usize) -> Hresult {
    CreateDXGIFactory(id, out)
}
unsafe extern "win64" fn Present(this: This<Chain>, interval: u32, flags: u32) -> Hresult {
    const TEST: u32 = 1;
    if interval > 4 {
        return DXGI_ERROR_INVALID_CALL;
    }
    if flags & TEST != 0 {
        return S_OK;
    }
    let (buffers, current, latency, color_space) = {
        let mut state = this.state.lock().unwrap();
        state.presents += 1;
        use_gamma(this.window, state.fullscreen);
        let current = state.current;
        state.current = (current + 1) % state.desc.count.max(1);
        (state.buffers.clone(), current as usize, state.latency as usize, state.color_space)
    };
    let screen = this.screen.as_ref();
    if let Some(screen) = screen {
        (HOST.get().unwrap().place_layer)(this.window, &screen.layer, &this.layer_place);
    }
    match (&this.source, &buffers) {
        (Source::Eleven(device), Buffers::Eleven(buffer)) => {
            device.context().present(buffer, screen, interval, color_space)
        }
        (Source::Twelve(queue), Buffers::Twelve(all)) => {
            queue.present(&all[current], screen, interval, latency, color_space)
        }
        _ => {}
    }
    S_OK
}
unsafe extern "win64" fn GetChainDevice(this: This<Chain>, id: *const Guid, out: *mut usize) -> Hresult {
    match &this.source {
        Source::Eleven(device) => query(from_address::<Device>(device.address()), id, out),
        Source::Twelve(queue) => query(from_address::<Device12>(queue.device.get().address()), id, out),
    }
}
unsafe extern "win64" fn Present1(this: This<Chain>, interval: u32, flags: u32, _parameters: usize) -> Hresult {
    Present(this, interval, flags)
}
unsafe extern "win64" fn GetBuffer(this: This<Chain>, index: u32, id: *const Guid, out: *mut usize) -> Hresult {
    let state = this.state.lock().unwrap();
    if index >= state.desc.count.max(1) {
        return DXGI_ERROR_INVALID_CALL;
    }
    let buffers = state.buffers.clone();
    drop(state);
    match &buffers {
        Buffers::Eleven(buffer) => query(from_address::<Resource>(buffer.address()), id, out),
        Buffers::Twelve(all) => query(from_address::<Resource12>(all[index as usize].address()), id, out),
    }
}
unsafe extern "win64" fn ResizeBuffers(this: This<Chain>, count: u32, width: u32, height: u32, format: u32, flags: u32) -> Hresult {
    let mut desc = this.state.lock().unwrap().desc;
    (desc.width, desc.height, desc.flags) = (width, height, flags);
    if format != 0 {
        desc.format = format;
    }
    if count != 0 {
        desc.count = count;
    }
    let buffers = match new_buffers(&this.source, this.window, &mut desc) {
        Ok(buffers) => buffers,
        Err(e) => return e,
    };
    let mut state = this.state.lock().unwrap();
    if !supports_color_space(desc.format, state.color_space) {
        state.color_space = COLOR_SPACE_SRGB;
    }
    state.desc = desc;
    state.current = 0;
    let color_space = state.color_space;
    let old = std::mem::replace(&mut state.buffers, buffers);
    drop(state);
    drop(old);
    if let Some(screen) = &this.screen {
        msg!(screen.layer.0, "setPixelFormat:", layer_format(desc.format) => usize; ());
        set_layer_color_space(&screen.layer, desc.format, color_space);
    }
    S_OK
}
unsafe extern "win64" fn ResizeBuffers1(
    this: This<Chain>, count: u32, width: u32, height: u32, format: u32, flags: u32, _nodes: usize, _queues: usize,
) -> Hresult {
    ResizeBuffers(this, count, width, height, format, flags)
}
unsafe extern "win64" fn ResizeTarget(this: This<Chain>, mode: *const Mode<7>) -> Hresult {
    if mode.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let [width, height, ..] = *mode;
    if width != 0 && height != 0 {
        // The program gets messages about it, so the lock must be free.
        let is_fullscreen = this.state.lock().unwrap().fullscreen;
        let (width, height) = if is_fullscreen {
            set_mode(Some((width, height)));
            let now = screen();
            (now.0, now.1)
        } else {
            (width, height)
        };
        (HOST.get().unwrap().resize)(this.window, width, height);
    }
    S_OK
}
unsafe extern "win64" fn SetFullscreenState(this: This<Chain>, on: i32, target: usize) -> Hresult {
    let on = on != 0;
    if !on && target != 0 {
        return DXGI_ERROR_INVALID_CALL;
    }
    // The program gets messages about it, so the lock must be free.
    let (was, size) = {
        let mut state = this.state.lock().unwrap();
        (std::mem::replace(&mut state.fullscreen, on), (state.desc.width, state.desc.height))
    };
    if was != on {
        set_mode(on.then_some(size));
        (HOST.get().unwrap().set_fullscreen)(this.window, on);
    }
    S_OK
}
unsafe extern "win64" fn GetFullscreenState(this: This<Chain>, on: *mut i32, target: *mut usize) -> Hresult {
    let fullscreen = this.state.lock().unwrap().fullscreen;
    if !on.is_null() {
        *on = fullscreen as i32;
    }
    if !target.is_null() {
        *target = if fullscreen { Ref::new(Output).give() } else { 0 };
    }
    S_OK
}
unsafe extern "win64" fn GetDesc(this: This<Chain>, out: *mut SwapDesc) -> Hresult {
    let state = this.state.lock().unwrap();
    let d = &state.desc;
    out.write(SwapDesc {
        mode: [d.width, d.height, state.refresh[0], state.refresh[1], d.format, 0, 0],
        samples: d.samples,
        usage: d.usage,
        count: d.count,
        window: this.window,
        windowed: !state.fullscreen as i32,
        effect: d.effect,
        flags: d.flags,
    });
    S_OK
}
unsafe extern "win64" fn GetDesc1(this: This<Chain>, out: *mut SwapDesc1) -> Hresult {
    out.write(this.state.lock().unwrap().desc);
    S_OK
}
unsafe extern "win64" fn GetFullscreenDesc(this: This<Chain>, out: *mut [u32; 5]) -> Hresult {
    let state = this.state.lock().unwrap();
    *out = [state.refresh[0], state.refresh[1], 0, 0, !state.fullscreen as u32];
    S_OK
}
unsafe extern "win64" fn GetContainingOutput(_this: This<Chain>, out: *mut usize) -> Hresult {
    Ref::new(Output).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetFrameStatistics(_this: This<Chain>, _out: usize) -> Hresult {
    DXGI_ERROR_FRAME_STATISTICS_DISJOINT
}
unsafe extern "win64" fn GetLastPresentCount(this: This<Chain>, out: *mut u32) -> Hresult {
    *out = this.state.lock().unwrap().presents;
    S_OK
}
unsafe extern "win64" fn GetHwnd(this: This<Chain>, out: *mut usize) -> Hresult {
    *out = this.window;
    S_OK
}
unsafe extern "win64" fn IsTemporaryMonoSupported(_this: This<Chain>) -> i32 {
    0
}
unsafe extern "win64" fn GetRestrictToOutput(_this: This<Chain>, out: *mut usize) -> Hresult {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetBackgroundColor(this: This<Chain>, color: *const [f32; 4]) -> Hresult {
    this.state.lock().unwrap().background = *color;
    S_OK
}
unsafe extern "win64" fn GetBackgroundColor(this: This<Chain>, out: *mut [f32; 4]) -> Hresult {
    *out = this.state.lock().unwrap().background;
    S_OK
}
unsafe extern "win64" fn SetRotation(this: This<Chain>, rotation: u32) -> Hresult {
    const NOT_ROTATED: u32 = 1;
    if rotation > NOT_ROTATED {
        return DXGI_ERROR_INVALID_CALL;
    }
    this.state.lock().unwrap().rotation = rotation;
    S_OK
}
unsafe extern "win64" fn GetRotation(this: This<Chain>, out: *mut u32) -> Hresult {
    *out = this.state.lock().unwrap().rotation;
    S_OK
}
unsafe extern "win64" fn GetSourceSize(this: This<Chain>, width: *mut u32, height: *mut u32) -> Hresult {
    let desc = this.state.lock().unwrap().desc;
    (*width, *height) = (desc.width, desc.height);
    S_OK
}
unsafe extern "win64" fn SetChainLatency(this: This<Chain>, frames: u32) -> Hresult {
    if frames == 0 || frames > 16 {
        return DXGI_ERROR_INVALID_CALL;
    }
    this.state.lock().unwrap().latency = frames;
    if let Source::Eleven(device) = &this.source {
        device.latency.store(frames, SeqCst);
    }
    S_OK
}
unsafe extern "win64" fn GetChainLatency(this: This<Chain>, out: *mut u32) -> Hresult {
    *out = this.state.lock().unwrap().latency;
    S_OK
}
/// `Present` does the waiting, so the program never has to.
unsafe extern "win64" fn GetFrameLatencyWaitableObject(_this: This<Chain>) -> usize {
    (HOST.get().unwrap().set_event)()
}
unsafe extern "win64" fn GetCurrentBackBufferIndex(this: This<Chain>) -> u32 {
    match this.source {
        Source::Eleven(_) => 0,
        Source::Twelve(_) => this.state.lock().unwrap().current,
    }
}
unsafe extern "win64" fn CheckColorSpaceSupport(_this: This<Chain>, space: u32, out: *mut u32) -> Hresult {
    const PRESENT: u32 = 1;
    if out.is_null() {
        return E_INVALIDARG;
    }
    let format = _this.state.lock().unwrap().desc.format;
    *out = if supports_color_space(format, space) { PRESENT } else { 0 };
    S_OK
}
unsafe extern "win64" fn SetColorSpace1(this: This<Chain>, space: u32) -> Hresult {
    let format = {
        let mut state = this.state.lock().unwrap();
        if !supports_color_space(state.desc.format, space) {
            return DXGI_ERROR_NOT_CURRENTLY_AVAILABLE;
        }
        state.color_space = space;
        state.desc.format
    };
    if let Some(screen) = &this.screen {
        set_layer_color_space(&screen.layer, format, space);
    }
    S_OK
}
/// Only describes pictures in a color space for HDR, and there is none here. So it changes nothing.
unsafe extern "win64" fn SetHDRMetaData(_this: This<Chain>, kind: u32, size: u32, data: *const u8) -> Hresult {
    const HDR10: u32 = 1;
    const HDR10_PLUS: u32 = 2;
    match kind {
        0 => S_OK,
        HDR10 if size == 28 && !data.is_null() => S_OK,
        HDR10_PLUS if size == 72 && !data.is_null() => S_OK,
        _ => E_INVALIDARG,
    }
}
