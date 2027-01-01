//! The screen, sizes and colours of the system, icons, and message boxes.
use super::messages::callback;
use super::*;
use crate::gdi32::{swap_color, system_color, system_color_brush};

api! {
    GetSystemMetrics GetSystemMetricsForDpi SystemParametersInfoA SystemParametersInfoW GetSysColor GetSysColorBrush
    MonitorFromWindow MonitorFromPoint MonitorFromRect GetMonitorInfoA GetMonitorInfoW EnumDisplayMonitors
    EnumDisplaySettingsA EnumDisplaySettingsW EnumDisplaySettingsExA EnumDisplaySettingsExW
    ChangeDisplaySettingsA ChangeDisplaySettingsW ChangeDisplaySettingsExA ChangeDisplaySettingsExW
    EnumDisplayDevicesA EnumDisplayDevicesW GetDisplayConfigBufferSizes QueryDisplayConfig DisplayConfigGetDeviceInfo
    SetProcessDPIAware IsProcessDPIAware SetProcessDpiAwarenessContext SetThreadDpiAwarenessContext
    GetThreadDpiAwarenessContext GetWindowDpiAwarenessContext AreDpiAwarenessContextsEqual IsValidDpiAwarenessContext
    GetDpiForWindow GetDpiForSystem EnableNonClientDpiScaling GetGuiResources
    RegisterPowerSettingNotification UnregisterPowerSettingNotification
    ChangeWindowMessageFilter ChangeWindowMessageFilterEx
    MessageBoxA MessageBoxW MessageBoxExA MessageBoxExW MessageBeep
    LoadIconA LoadIconW LoadImageA LoadImageW DestroyIcon CreateIcon CreateIconIndirect CreateIconFromResourceEx CopyIcon
    DrawIcon DrawIconEx GetIconInfo
    CopyImage CreateIconFromResource GetDialogBaseUnits
    GetMenuCheckMarkDimensions
    CreateCaret DestroyCaret ShowCaret HideCaret SetCaretPos GetCaretPos GetCaretBlinkTime
    RegisterDeviceNotificationA RegisterDeviceNotificationW UnregisterDeviceNotification
    SetRect SetRectEmpty CopyRect IsRectEmpty PtInRect OffsetRect InflateRect IntersectRect UnionRect EqualRect
    SubtractRect SetProcessDefaultLayout NotifyWinEvent
    CharUpperA CharUpperW CharLowerA CharLowerW CharUpperBuffW CharLowerBuffW CharNextA CharNextW CharPrevW
    IsCharAlphaA IsCharAlphaNumericA IsCharAlphaW IsCharAlphaNumericW IsCharUpperW IsCharLowerW CharUpperBuffA CharLowerBuffA CharToOemA OemToCharA
}

// Functions of shcore.dll.
api! { lookup_shcore:
    GetProcessDpiAwareness SetProcessDpiAwareness GetDpiForMonitor GetScaleFactorForMonitor
}

const ERROR_NOT_SUPPORTED: u32 = 50;
const E_INVALIDARG: u32 = 0x8007_0057;

// --- Metrics ---

unsafe extern "win64" fn GetSystemMetrics(what: i32) -> i32 {
    let screen = cocoa::screen();
    match what {
        0 | 78 => screen.width(),
        1 | 79 => screen.height(),
        2 | 3 | 9 | 10 | 20 | 21 => 17, // scroll bars
        4 => cocoa::caption_height(),
        11..=14 => 32, // icons and cursors
        15 => 20,      // a menu bar
        16 | 61 => cocoa::work_area().width(),
        17 => cocoa::work_area().height() - cocoa::caption_height(),
        62 => cocoa::work_area().height(),
        19 | 75 | 80 | 81 | 91 => 1, // a mouse with wheels, one monitor
        28 | 34 => 136,
        29 | 35 => 39,
        30 | 31 => 36, // buttons in the title bar
        36 | 37 | 68 | 69 => 4,
        43 => 5, // mouse buttons
        45 | 46 => 2,
        49 | 50 => 16,
        51 => 23,
        59 => screen.width(),
        60 => screen.height(),
        _ => 0, // windows have no frames
    }
}
unsafe extern "win64" fn GetSystemMetricsForDpi(what: i32, _dpi: u32) -> i32 {
    GetSystemMetrics(what)
}
/// LOGFONT with the usual font of windows. The size of a character is 1 or 2 bytes.
fn usual_font(char_size: usize) -> Vec<u8> {
    const HEIGHT: i32 = -12;
    const NORMAL: i32 = 400;
    let mut font: Vec<u8> = [HEIGHT, 0, 0, 0, NORMAL].iter().flat_map(|n| n.to_le_bytes()).collect();
    font.extend([0, 0, 0, 1, 0, 0, 5, 0]); // the default character set, and smooth
    let start = font.len();
    font.resize(start + 32 * char_size, 0);
    for (i, letter) in b"Segoe UI".iter().enumerate() {
        font[start + i * char_size] = *letter;
    }
    font
}
/// NONCLIENTMETRICS: the sizes of the parts of a window, with fonts between them.
fn window_metrics(char_size: usize) -> Vec<u8> {
    let font = usual_font(char_size);
    let caption = cocoa::caption_height();
    let mut all = Vec::new();
    let mut add = |numbers: &[i32], fonts: usize| {
        all.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        (0..fonts).for_each(|_| all.extend(&font));
    };
    add(&[0, 1, 17, 17, 36, caption], 1);
    add(&[22, 22], 1); // small title bars
    add(&[19, 19], 3); // menus, then the fonts of menus, status bars and messages
    add(&[0], 0); // more border, which old programs do not know
    all
}
/// Fills a structure that starts with its size, as far as the program knows it.
unsafe fn give_sized(mut data: Vec<u8>, least: usize, value: u32, out: *mut u8) -> Bool {
    let size = if out.is_null() { 0 } else { (out as *const u32).read_unaligned() as usize };
    if size < least || size > data.len() || (value != 0 && value as usize != size) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    data[..4].copy_from_slice(&(size as u32).to_le_bytes());
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, size);
    1
}
unsafe fn system_parameters(what: u32, value: u32, out: *mut u8, char_size: usize) -> Bool {
    let give = |value: u32| (out as *mut u32).write(value);
    match what {
        0x29 => {
            let metrics = window_metrics(char_size);
            let least = metrics.len() - 4;
            return give_sized(metrics, least, value, out);
        }
        // ICONMETRICS: distances, whether titles have several lines, and their font.
        0x2d => {
            let mut metrics: Vec<u8> = [0, 75, 75, 1].iter().flat_map(|n: &i32| n.to_le_bytes()).collect();
            metrics.extend(usual_font(char_size));
            let least = metrics.len();
            return give_sized(metrics, least, value, out);
        }
        0x1f => {
            let font = usual_font(char_size);
            if (value as usize) < font.len() {
                return fail(ERROR_INVALID_PARAMETER, 0);
            }
            std::ptr::copy_nonoverlapping(font.as_ptr(), out, font.len());
        }
        0x42 => return give_sized(vec![0; 16], 16, value, out), // HIGHCONTRAST: off
        0x48 => return give_sized(vec![0; 8], 8, value, out),   // ANIMATIONINFO: none
        0x30 => (out as *mut Rect).write(cocoa::work_area()),
        0x03 => (out as *mut [u32; 3]).write([0, 0, 0]), // mouse speed: no acceleration
        0x68 | 0x6c => give(3),                          // lines and characters per step of the wheel
        0x70 => give(10),
        0x72 => give(0), // No screen saver runs on the Windows desktop.
        0x05 | 0x16 | 0x2006 | 0x200e | 0x2010 => give(1), // borders, the delay of keys, and the caret
        0x0a => give(31),                                  // the speed of keys
        0x62 | 0x64 => give(4),                            // how far the mouse moves while it hovers
        0x66 | 0x6a => give(400),                          // milliseconds until that counts, and for menus
        // Help with the keyboard and the mouse, each with its flags first: all off.
        0x32 => return give_sized(vec![0; 24], 24, value, out),
        0x34 | 0x3a => return give_sized(vec![0; 8], 8, value, out),
        0x36 => return give_sized(vec![0; 28], 28, value, out),
        0x10 | 0x1b | 0x26 | 0x38 | 0x44 | 0x4a | 0x5e | 0x5f | 0x101c | 0x2000 | 0x2004 => give(0),
        // Effects like animations and shadows. We draw none of them.
        0x1000 | 0x1002 | 0x1004 | 0x1006 | 0x1008 | 0x100a | 0x100c | 0x100e | 0x1012 | 0x1014 | 0x1016 | 0x1018
        | 0x101a | 0x1022 | 0x1024 | 0x103e | 0x1042 => give(0),
        // Changes of settings are accepted and ignored.
        0x02 | 0x04 | 0x11 | 0x0f | 0x33 | 0x35 | 0x37 | 0x3b | 0x5d | 0x71 | 0x101d | 0x2001 => {}
        _ => return fail(ERROR_INVALID_PARAMETER, 0),
    }
    1
}
unsafe extern "win64" fn SystemParametersInfoW(what: u32, value: u32, out: *mut u8, _flags: u32) -> Bool {
    system_parameters(what, value, out, 2)
}
unsafe extern "win64" fn SystemParametersInfoA(what: u32, value: u32, out: *mut u8, _flags: u32) -> Bool {
    system_parameters(what, value, out, 1)
}
unsafe extern "win64" fn GetSysColor(index: i32) -> u32 {
    swap_color(system_color(index))
}
unsafe extern "win64" fn GetSysColorBrush(index: i32) -> Handle {
    system_color_brush(index)
}

// --- Monitors. Only the main one is known. ---

pub const MONITOR: Handle = 0x1_0001;
const DEVICE: &str = r"\\.\DISPLAY1";
fn monitor(inside: bool, flags: u32) -> Handle {
    if inside || flags != 0 { MONITOR } else { 0 }
}
unsafe extern "win64" fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> Handle {
    let r = state().on_screen(hwnd);
    monitor(!r.intersect(cocoa::screen()).is_empty(), flags)
}
unsafe extern "win64" fn MonitorFromPoint(p: u64, flags: u32) -> Handle {
    let (x, y) = unpack_point(p);
    monitor(cocoa::screen().contains(x, y), flags)
}
unsafe extern "win64" fn MonitorFromRect(r: *const Rect, flags: u32) -> Handle {
    monitor(!(*r).intersect(cocoa::screen()).is_empty(), flags)
}
#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}
narrow::same!(MonitorInfo);
unsafe fn monitor_info(out: *mut MonitorInfo) -> bool {
    const PRIMARY: u32 = 1;
    let size = (*out).size;
    *out = MonitorInfo { size, monitor: cocoa::screen(), work: cocoa::work_area(), flags: PRIMARY };
    size as usize > size_of::<MonitorInfo>()
}
unsafe extern "win64" fn GetMonitorInfoA(_monitor: Handle, out: *mut MonitorInfo) -> Bool {
    if monitor_info(out) {
        give_text(DEVICE.as_bytes(), out.add(1) as *mut u8, 32);
    }
    1
}
unsafe extern "win64" fn GetMonitorInfoW(_monitor: Handle, out: *mut MonitorInfo) -> Bool {
    if monitor_info(out) {
        give_text(&DEVICE.encode_utf16().collect::<Vec<_>>(), out.add(1) as *mut u16, 32);
    }
    1
}
unsafe extern "win64" fn EnumDisplayMonitors(_dc: Handle, _clip: *const Rect, f: usize, parameter: usize) -> Bool {
    let mut screen = cocoa::screen();
    callback(f, MONITOR, 0, &mut screen as *mut _ as usize, parameter) as Bool
}

/// Sizes that older programs want. Screens of today may not have them, so macOS does not name them.
const OLD_SIZES: [(i32, i32); 6] = [(320, 240), (640, 480), (800, 600), (1024, 768), (1152, 864), (1280, 1024)];
fn old_sizes() -> impl Iterator<Item = (i32, i32)> {
    let (width, height) = cocoa::usual_size();
    OLD_SIZES.into_iter().filter(move |s| s.0 <= width && s.1 <= height)
}
/// The Mac keeps its resolution. Other modes only exist for the program, see `cocoa::set_mode`.
/// `at` has the offsets of the fields from dmSize to dmDisplayFrequency in DEVMODE.
unsafe fn display_mode(mode: u32, out: *mut u8, at: [usize; 6], size: u16) -> Bool {
    const CURRENT: u32 = -1i32 as u32;
    const REGISTRY: u32 = -2i32 as u32;
    // Bits per pixel, width, height, flags and frequency.
    const FIELDS: u32 = 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x20_0000 | 0x40_0000;
    let (screen_width, screen_height) = match mode {
        CURRENT => (cocoa::screen().width(), cocoa::screen().height()),
        REGISTRY => cocoa::usual_size(),
        // Programs count up until there is none left, and asking macOS takes a while.
        _ => {
            static SIZES: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());
            let mut sizes = SIZES.lock().unwrap();
            if mode == 0 {
                *sizes = cocoa::screen_sizes();
                // Newer games show the whole list to the player.
                if narrow::is_on() {
                    sizes.extend(old_sizes());
                    sizes.sort();
                    sizes.dedup();
                }
            }
            let Some(size) = sizes.get(mode as usize) else { return 0 };
            *size
        }
    };
    let [size_at, fields, bits, width, height, frequency] = at;
    (out.add(size_at) as *mut u16).write_unaligned(size);
    for (at, value) in [
        (fields, FIELDS),
        (bits, 32),
        (width, screen_width as u32),
        (height, screen_height as u32),
        (frequency, cocoa::refresh_rate()),
    ] {
        (out.add(at) as *mut u32).write_unaligned(value);
    }
    1
}
unsafe extern "win64" fn EnumDisplaySettingsW(_device: usize, mode: u32, out: *mut u8) -> Bool {
    display_mode(mode, out, [68, 72, 168, 172, 176, 184], 220)
}
unsafe extern "win64" fn EnumDisplaySettingsA(_device: usize, mode: u32, out: *mut u8) -> Bool {
    display_mode(mode, out, [36, 40, 104, 108, 112, 120], 156)
}
unsafe extern "win64" fn EnumDisplaySettingsExW(device: usize, mode: u32, out: *mut u8, _flags: u32) -> Bool {
    EnumDisplaySettingsW(device, mode, out)
}
unsafe extern "win64" fn EnumDisplaySettingsExA(device: usize, mode: u32, out: *mut u8, _flags: u32) -> Bool {
    EnumDisplaySettingsA(device, mode, out)
}
/// Gives the screen another size for the program, or the usual one back.
pub fn set_mode(size: Option<(i32, i32)>) {
    let screen = cocoa::screen();
    let new = size.unwrap_or_else(cocoa::usual_size);
    if new != (screen.width(), screen.height()) {
        cocoa::set_mode(new);
        screen_changed();
    }
}
/// `at` has the offsets of dmFields and dmPelsWidth in DEVMODE. Without a mode, the screen gets the usual one back.
unsafe fn change_mode(mode: *const u8, [fields_at, width_at]: [usize; 2], flags: u32) -> i32 {
    const CDS_TEST: u32 = 2;
    const HAS_WIDTH: u32 = 0x8_0000;
    const HAS_HEIGHT: u32 = 0x10_0000;
    const DISP_CHANGE_SUCCESSFUL: i32 = 0;
    const DISP_CHANGE_BADMODE: i32 = -2;
    let screen = cocoa::screen();
    let old = (screen.width(), screen.height());
    let new = if mode.is_null() {
        cocoa::usual_size()
    } else {
        let fields = (mode.add(fields_at) as *const u32).read_unaligned();
        let [width, height] = (mode.add(width_at) as *const [i32; 2]).read_unaligned();
        (if fields & HAS_WIDTH != 0 { width } else { old.0 }, if fields & HAS_HEIGHT != 0 { height } else { old.1 })
    };
    if new == old {
        return DISP_CHANGE_SUCCESSFUL;
    }
    if !cocoa::screen_sizes().contains(&new) && !old_sizes().any(|s| s == new) {
        return DISP_CHANGE_BADMODE;
    }
    if flags & CDS_TEST == 0 {
        cocoa::set_mode(new);
        screen_changed();
    }
    DISP_CHANGE_SUCCESSFUL
}
unsafe extern "win64" fn ChangeDisplaySettingsW(mode: *const u8, flags: u32) -> i32 {
    change_mode(mode, [72, 172], flags)
}
unsafe extern "win64" fn ChangeDisplaySettingsA(mode: *const u8, flags: u32) -> i32 {
    change_mode(mode, [40, 108], flags)
}
unsafe extern "win64" fn ChangeDisplaySettingsExW(
    _device: usize, mode: *const u8, _hwnd: Hwnd, flags: u32, _parameter: usize,
) -> i32 {
    change_mode(mode, [72, 172], flags)
}
unsafe extern "win64" fn ChangeDisplaySettingsExA(
    _device: usize, mode: *const u8, _hwnd: Hwnd, flags: u32, _parameter: usize,
) -> i32 {
    change_mode(mode, [40, 108], flags)
}
/// DISPLAY_DEVICE: a size, two names of 32 and 128 characters, flags, and more names.
unsafe fn display_device<T: std::marker::Copy + Default>(index: u32, out: *mut u8, text: fn(&str) -> Vec<T>) -> Bool {
    const ATTACHED_AND_PRIMARY: u32 = 1 | 4;
    if index != 0 {
        return 0;
    }
    give_text(&text(DEVICE), out.add(4) as *mut T, 32);
    give_text(&text("Display"), out.add(4 + 32 * size_of::<T>()) as *mut T, 128);
    (out.add(4 + 160 * size_of::<T>()) as *mut u32).write(ATTACHED_AND_PRIMARY);
    1
}
unsafe extern "win64" fn EnumDisplayDevicesA(_device: usize, index: u32, out: *mut u8, _flags: u32) -> Bool {
    display_device(index, out, |s| s.as_bytes().to_vec())
}
// One path connects the desktop to the output that DXGI reports. The two modes describe
// the same pixels, first in desktop coordinates and then as a signal to the monitor.
const DATABASE_CURRENT: u32 = 4;
const INTERNAL: u32 = 0x8000_0000;
const SOURCE: u32 = 0;
const TARGET: u32 = 1;
const ADAPTER_LOW: u32 = gunnlod::LUID as u32;
const ADAPTER_HIGH: u32 = (gunnlod::LUID >> 32) as u32;

/// DISPLAYCONFIG_VIDEO_SIGNAL_INFO. A virtual display has no blanking intervals.
fn signal(w: u32, h: u32, hz: u32) -> [u32; 12] {
    let rate = u64::from(w) * u64::from(h) * u64::from(hz);
    [
        rate as u32, (rate >> 32) as u32, h * hz, 1, hz, 1, // pixel rate and horizontal and vertical frequencies
        w, h, w, h, 0, 1, // active and total size, no video standard, progressive scan
    ]
}

unsafe extern "win64" fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> u32 {
    if paths.is_null() || modes.is_null() || !matches!(flags & 7, 1 | 2 | DATABASE_CURRENT) || flags & !0x77 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    (*paths, *modes) = (1, 2);
    0
}
unsafe extern "win64" fn QueryDisplayConfig(
    flags: u32, paths: *mut u32, path: *mut [u32; 18], modes: *mut u32, list: *mut [u32; 16], topology: *mut u32,
) -> u32 {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    if paths.is_null() || modes.is_null() || path.is_null() || list.is_null()
        || (flags & DATABASE_CURRENT != 0) == topology.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let (space, room) = (*paths, *modes);
    let error = GetDisplayConfigBufferSizes(flags, paths, modes);
    if error != 0 {
        return error;
    }
    if space < *paths || room < *modes {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !topology.is_null() {
        *topology = 1; // DISPLAYCONFIG_TOPOLOGY_INTERNAL
    }
    let screen = cocoa::screen();
    let (w, h, hz) = (screen.width() as u32, screen.height() as u32, cocoa::refresh_rate());
    *path = [
        ADAPTER_LOW, ADAPTER_HIGH, SOURCE, 0, 1, // source in use, mode 0
        ADAPTER_LOW, ADAPTER_HIGH, TARGET, 1, INTERNAL, 1, 1, hz, 1, 1, 1, 1, // mode 1, no rotation or scaling
        1, // DISPLAYCONFIG_PATH_ACTIVE
    ];
    *list = [1, SOURCE, ADAPTER_LOW, ADAPTER_HIGH, w, h, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0]; // 32 bits per pixel
    let target = list.add(1).cast::<u32>();
    *target.cast::<[u32; 4]>() = [2, TARGET, ADAPTER_LOW, ADAPTER_HIGH];
    *target.add(4).cast::<[u32; 12]>() = signal(w, h, hz);
    0
}
unsafe extern "win64" fn DisplayConfigGetDeviceInfo(data: *mut u32) -> u32 {
    if data.is_null() || *data.add(1) < 20 {
        return ERROR_INVALID_PARAMETER;
    }
    let [kind, size, low, high, id] = *data.cast::<[u32; 5]>();
    if (low, high) != (ADAPTER_LOW, ADAPTER_HIGH) {
        return ERROR_INVALID_PARAMETER;
    }
    let out = data.add(5);
    let text = |at: usize, name: &str, room| give_text(&name.encode_utf16().collect::<Vec<_>>(), out.add(at).cast(), room);
    match kind {
        1 if id == SOURCE && size >= 84 => {
            text(0, DEVICE, 32);
        }
        2 if id == TARGET && size >= 420 => {
            std::ptr::write_bytes(out, 0, 100);
            *out.add(1) = INTERNAL;
            text(4, "Display", 64);
            text(36, r"\\?\DISPLAY#Default_Monitor#1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}", 128);
        }
        3 if id == TARGET && size >= 80 => {
            let screen = cocoa::screen();
            let (w, h) = (screen.width() as u32, screen.height() as u32);
            *out.cast::<[u32; 3]>() = [w, h, 0]; // The signal starts at an eight-byte boundary.
            *out.add(3).cast::<[u32; 12]>() = signal(w, h, cocoa::refresh_rate());
        }
        4 if size >= 276 => {
            text(0, r"\\?\PCI#VEN_106B&DEV_0001#1#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}", 128);
        }
        6 if id == TARGET && size >= 24 => *out = INTERNAL,
        7 if id == TARGET && size >= 24 => *out = 1, // No virtual resolutions.
        // Match the eight-bit RGB output of IDXGIOutput6::GetDesc1.
        9 if id == TARGET && size >= 32 => *out.cast::<[u32; 3]>() = [0, 0, 8],
        11 if id == TARGET && size >= 24 => *out = 1000, // SDR reference white at 80 nits.
        1..=4 | 6 | 7 | 9 | 11 => return ERROR_INVALID_PARAMETER,
        _ => {
            gunnlod::once(format!("DisplayConfigGetDeviceInfo does not support request {kind}"));
            return ERROR_NOT_SUPPORTED;
        }
    }
    0
}
unsafe extern "win64" fn EnumDisplayDevicesW(_device: usize, index: u32, out: *mut u8, _flags: u32) -> Bool {
    display_device(index, out, |s| s.encode_utf16().collect::<Vec<u16>>())
}

/// The program can say that it knows about dense screens until it has a window.
fn set_density_known() {
    if !cocoa::knows_density() && !state().windows.values().any(|w| w.native.is_some()) {
        cocoa::set_knows_density();
        input::screen_changed();
    }
}
unsafe extern "win64" fn SetProcessDPIAware() -> Bool {
    set_density_known();
    1
}
unsafe extern "win64" fn IsProcessDPIAware() -> Bool {
    cocoa::knows_density() as Bool
}
const UNAWARE: isize = -1;
const SYSTEM_AWARE: isize = -2;
const UNAWARE_BUT_SHARP_TEXT: isize = -5;
unsafe extern "win64" fn SetProcessDpiAwarenessContext(context: isize) -> Bool {
    if !matches!(context, UNAWARE | UNAWARE_BUT_SHARP_TEXT) {
        set_density_known();
    }
    1
}
/// All threads are alike.
unsafe extern "win64" fn SetThreadDpiAwarenessContext(_context: isize) -> isize {
    GetThreadDpiAwarenessContext()
}
unsafe extern "win64" fn GetThreadDpiAwarenessContext() -> isize {
    if cocoa::knows_density() { SYSTEM_AWARE } else { UNAWARE }
}
unsafe extern "win64" fn GetWindowDpiAwarenessContext(_hwnd: Hwnd) -> isize {
    GetThreadDpiAwarenessContext()
}
unsafe extern "win64" fn AreDpiAwarenessContextsEqual(a: isize, b: isize) -> Bool {
    (a == b) as Bool
}
unsafe extern "win64" fn IsValidDpiAwarenessContext(context: isize) -> Bool {
    (-5..=-1).contains(&context) as Bool
}
unsafe extern "win64" fn GetDpiForWindow(_hwnd: Hwnd) -> u32 {
    cocoa::dpi()
}
unsafe extern "win64" fn GetDpiForSystem() -> u32 {
    cocoa::dpi()
}
/// PROCESS_DPI_UNAWARE or PROCESS_SYSTEM_DPI_AWARE.
unsafe extern "win64" fn GetProcessDpiAwareness(_process: Handle, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = cocoa::knows_density() as u32;
    0
}
unsafe extern "win64" fn SetProcessDpiAwareness(awareness: u32) -> u32 {
    match awareness {
        0 => 0,
        1 | 2 => {
            set_density_known();
            0
        }
        _ => E_INVALIDARG,
    }
}
unsafe extern "win64" fn GetDpiForMonitor(monitor: Handle, kind: u32, x: *mut u32, y: *mut u32) -> u32 {
    if monitor != MONITOR || kind > 2 || x.is_null() || y.is_null() {
        return E_INVALIDARG;
    }
    (*x, *y) = (cocoa::dpi(), cocoa::dpi());
    0
}
unsafe extern "win64" fn GetScaleFactorForMonitor(monitor: Handle, percent: *mut u32) -> u32 {
    if monitor != MONITOR || percent.is_null() {
        return E_INVALIDARG;
    }
    *percent = 100 * cocoa::density() as u32;
    0
}
/// Messages of other programs are never held back.
unsafe extern "win64" fn ChangeWindowMessageFilter(_message: u32, _action: u32) -> Bool {
    1
}
unsafe extern "win64" fn ChangeWindowMessageFilterEx(_hwnd: Hwnd, _message: u32, _action: u32, status: *mut [u32; 2]) -> Bool {
    if let Some(status) = status.as_mut() {
        status[1] = 0;
    }
    1
}
/// Nothing about power ever changes here, so any number serves as the handle.
unsafe extern "win64" fn RegisterPowerSettingNotification(_receiver: Handle, _setting: usize, _flags: u32) -> usize {
    1
}
unsafe extern "win64" fn UnregisterPowerSettingNotification(_handle: usize) -> Bool {
    1
}
/// How many handles are in use, which nobody counts here.
unsafe extern "win64" fn GetGuiResources(_process: Handle, _kind: u32) -> u32 {
    1
}
unsafe extern "win64" fn EnableNonClientDpiScaling(_hwnd: Hwnd) -> Bool {
    1
}

// --- Message boxes ---

pub fn message_box(text: String, title: String, flags: u32) -> i32 {
    const ICON_ERROR: u32 = 0x10;
    let buttons: &[(&str, i32)] = match flags & 15 {
        1 => &[("OK", 1), ("Cancel", 2)],
        2 => &[("Abort", 3), ("Retry", 4), ("Ignore", 5)],
        3 => &[("Yes", 6), ("No", 7), ("Cancel", 2)],
        4 => &[("Yes", 6), ("No", 7)],
        5 => &[("Retry", 4), ("Cancel", 2)],
        6 => &[("Cancel", 2), ("Try Again", 10), ("Continue", 11)],
        _ => &[("OK", 1)],
    };
    let default = (flags >> 8 & 15) as usize;
    let names: Vec<&str> = buttons.iter().map(|b| b.0).collect();
    let default = if default < buttons.len() { default } else { 0 };
    buttons[cocoa::message(title, text, &names, default, flags & 0xf0 == ICON_ERROR)].1
}
unsafe fn title(p: usize, unicode: bool) -> String {
    if p == 0 { "Error".into() } else { string(p, unicode) }
}
unsafe extern "win64" fn MessageBoxA(_owner: Hwnd, text: usize, caption: usize, flags: u32) -> i32 {
    message_box(string(text, false), title(caption, false), flags)
}
unsafe extern "win64" fn MessageBoxW(_owner: Hwnd, text: usize, caption: usize, flags: u32) -> i32 {
    message_box(string(text, true), title(caption, true), flags)
}
unsafe extern "win64" fn MessageBoxExA(owner: Hwnd, text: usize, caption: usize, flags: u32, _language: u16) -> i32 {
    MessageBoxA(owner, text, caption, flags)
}
unsafe extern "win64" fn MessageBoxExW(owner: Hwnd, text: usize, caption: usize, flags: u32, _language: u16) -> i32 {
    MessageBoxW(owner, text, caption, flags)
}
unsafe extern "win64" fn MessageBeep(_kind: u32) -> Bool {
    cocoa::beep();
    1
}

// --- Icons. They are accepted but never drawn. ---

const ICON: Handle = 0x0186_0000;
unsafe extern "win64" fn LoadIconA(_instance: usize, _name: usize) -> Handle {
    ICON
}
unsafe extern "win64" fn LoadIconW(_instance: usize, _name: usize) -> Handle {
    ICON
}
unsafe fn load_image(instance: usize, name: usize, kind: u32, flags: u32, unicode: bool) -> Handle {
    const LR_LOADFROMFILE: u32 = 0x10;
    const IMAGE_BITMAP: u32 = 0;
    const IMAGE_ICON: u32 = 1;
    const IMAGE_CURSOR: u32 = 2;
    const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
    match kind {
        IMAGE_BITMAP if flags & LR_LOADFROMFILE == 0 => dialogs::load_bitmap(instance, name, unicode),
        IMAGE_ICON => ICON,
        IMAGE_CURSOR if flags & LR_LOADFROMFILE != 0 => cursors::load(&string(name, unicode)),
        IMAGE_CURSOR => input::load_cursor(name),
        _ => fail(ERROR_RESOURCE_NAME_NOT_FOUND, 0),
    }
}
unsafe extern "win64" fn LoadImageA(instance: usize, name: usize, kind: u32, _w: i32, _h: i32, flags: u32) -> Handle {
    load_image(instance, name, kind, flags, false)
}
unsafe extern "win64" fn LoadImageW(instance: usize, name: usize, kind: u32, _w: i32, _h: i32, flags: u32) -> Handle {
    load_image(instance, name, kind, flags, true)
}
/// An icon, or a cursor, which then looks like an arrow.
unsafe extern "win64" fn CreateIconIndirect(info: *const Bool) -> Handle {
    const IDC_ARROW: usize = 32512;
    if *info != 0 { ICON } else { input::load_cursor(IDC_ARROW) }
}
unsafe extern "win64" fn CreateIcon(
    _instance: usize, _w: i32, _h: i32, _planes: u8, _bits: u8, _mask: *const u8, _color: *const u8,
) -> Handle {
    ICON
}
unsafe extern "win64" fn CreateIconFromResourceEx(
    _data: usize, _size: u32, _icon: Bool, _version: u32, _w: i32, _h: i32, _flags: u32,
) -> Handle {
    ICON
}
unsafe extern "win64" fn CreateIconFromResource(_data: usize, _size: u32, _icon: Bool, _version: u32) -> Handle {
    ICON
}
/// Icons and cursors never change, so a copy is the same one. Bitmaps are not supported.
unsafe extern "win64" fn CopyImage(image: Handle, kind: u32, _w: i32, _h: i32, _flags: u32) -> Handle {
    const IMAGE_BITMAP: u32 = 0;
    if kind == IMAGE_BITMAP { fail(ERROR_NOT_SUPPORTED, 0) } else { image }
}
unsafe extern "win64" fn CopyIcon(icon: Handle) -> Handle {
    icon
}
unsafe extern "win64" fn DestroyIcon(_icon: Handle) -> Bool {
    1
}
unsafe extern "win64" fn DrawIcon(_dc: Handle, _x: i32, _y: i32, _icon: Handle) -> Bool {
    1
}
unsafe extern "win64" fn DrawIconEx(
    _dc: Handle, _x: i32, _y: i32, _icon: Handle, _w: i32, _h: i32, _step: u32, _brush: Handle, _flags: u32,
) -> Bool {
    1
}
#[repr(C)]
struct IconInfo {
    is_icon: Bool,
    hot_x: u32,
    hot_y: u32,
    mask: Handle,
    color: Handle,
}
narrow::shape!(IconInfo { is_icon: Bool, hot_x: u32, hot_y: u32, mask: Handle, color: Handle });
unsafe extern "win64" fn GetIconInfo(icon: Handle, out: *mut IconInfo) -> Bool {
    if icon == 0 || out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let (is_icon, hot_x, hot_y, width, height, pixels) = match cursors::picture(icon) {
        Some(pic) => {
            let mut bgra = pic.pixels.clone();
            for p in bgra.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            (0, pic.hot.0 as u32, pic.hot.1 as u32, pic.width as i32, pic.height as i32, Some(bgra))
        }
        None if icon == ICON => (1, 16, 16, 32, 32, None),
        None => (0, 0, 0, 32, 32, None),
    };
    let mask = crate::gdi32::CreateBitmap(width, height, 1, 1, std::ptr::null());
    let bits = pixels.as_ref().map_or(std::ptr::null(), Vec::as_ptr);
    let color = crate::gdi32::CreateBitmap(width, height, 1, 32, bits);
    if mask == 0 || color == 0 {
        return 0;
    }
    *out = IconInfo { is_icon, hot_x, hot_y, mask, color };
    1
}

// --- Carets ---

unsafe extern "win64" fn GetDialogBaseUnits() -> u32 {
    16 << 16 | 8
}
unsafe extern "win64" fn GetMenuCheckMarkDimensions() -> u32 {
    15 << 16 | 15
}

unsafe extern "win64" fn CreateCaret(_hwnd: Hwnd, _bitmap: Handle, _w: i32, _h: i32) -> Bool {
    1
}
unsafe extern "win64" fn DestroyCaret() -> Bool {
    1
}
unsafe extern "win64" fn ShowCaret(_hwnd: Hwnd) -> Bool {
    1
}
unsafe extern "win64" fn HideCaret(_hwnd: Hwnd) -> Bool {
    1
}
unsafe extern "win64" fn SetCaretPos(_x: i32, _y: i32) -> Bool {
    1
}
unsafe extern "win64" fn GetCaretPos(out: *mut Point) -> Bool {
    *out = (0, 0);
    1
}
unsafe extern "win64" fn GetCaretBlinkTime() -> u32 {
    530
}
unsafe extern "win64" fn RegisterDeviceNotificationA(_target: Handle, _filter: usize, _flags: u32) -> Handle {
    1 // devices never change
}
unsafe extern "win64" fn RegisterDeviceNotificationW(_target: Handle, _filter: usize, _flags: u32) -> Handle {
    1
}
unsafe extern "win64" fn UnregisterDeviceNotification(_handle: Handle) -> Bool {
    1
}
unsafe extern "win64" fn SetProcessDefaultLayout(_layout: u32) -> Bool {
    1
}
unsafe extern "win64" fn NotifyWinEvent(_event: u32, _hwnd: Hwnd, _object: i32, _child: i32) {}

// --- Rectangles ---

unsafe extern "win64" fn SetRect(r: *mut Rect, left: i32, top: i32, right: i32, bottom: i32) -> Bool {
    *r = Rect::new(left, top, right, bottom);
    1
}
unsafe extern "win64" fn SetRectEmpty(r: *mut Rect) -> Bool {
    *r = Rect::default();
    1
}
unsafe extern "win64" fn CopyRect(to: *mut Rect, from: *const Rect) -> Bool {
    *to = *from;
    1
}
unsafe extern "win64" fn IsRectEmpty(r: *const Rect) -> Bool {
    r.as_ref().is_none_or(|r| r.is_empty()) as Bool
}
unsafe extern "win64" fn PtInRect(r: *const Rect, p: u64) -> Bool {
    let (x, y) = unpack_point(p);
    (*r).contains(x, y) as Bool
}
unsafe extern "win64" fn OffsetRect(r: *mut Rect, x: i32, y: i32) -> Bool {
    *r = (*r).offset(x, y);
    1
}
unsafe extern "win64" fn InflateRect(r: *mut Rect, x: i32, y: i32) -> Bool {
    *r = Rect::new((*r).left - x, (*r).top - y, (*r).right + x, (*r).bottom + y);
    1
}
unsafe extern "win64" fn IntersectRect(out: *mut Rect, a: *const Rect, b: *const Rect) -> Bool {
    *out = (*a).intersect(*b);
    !(*out).is_empty() as Bool
}
unsafe extern "win64" fn UnionRect(out: *mut Rect, a: *const Rect, b: *const Rect) -> Bool {
    *out = (*a).union(*b);
    !(*out).is_empty() as Bool
}
unsafe extern "win64" fn EqualRect(a: *const Rect, b: *const Rect) -> Bool {
    (*a == *b) as Bool
}
/// What is left has to be a rectangle too, so often nothing is taken away.
unsafe extern "win64" fn SubtractRect(out: *mut Rect, a: *const Rect, b: *const Rect) -> Bool {
    let (a, mut rest) = (*a, Region::from(*a));
    rest.subtract_rect(*b);
    *out = match rest.rects() {
        [] => Rect::default(),
        [r] => *r,
        _ => a,
    };
    !(*out).is_empty() as Bool
}

// --- Characters ---

fn change_case(c: char, upper: bool) -> char {
    // Characters that would become several stay as they are.
    let single = |mut chars: Box<dyn Iterator<Item = char>>| match (chars.next(), chars.next()) {
        (Some(new), None) => new,
        _ => c,
    };
    if upper { single(Box::new(c.to_uppercase())) } else { single(Box::new(c.to_lowercase())) }
}
unsafe fn change_units(p: *mut u16, len: usize, upper: bool) {
    for unit in std::slice::from_raw_parts_mut(p, len) {
        if let Some(c) = char::from_u32((*unit).into()) {
            *unit = change_case(c, upper) as u16;
        }
    }
}
/// A small "pointer" is a single character.
unsafe fn change_w(p: usize, upper: bool) -> usize {
    if p < 0x1_0000 {
        let mut unit = p as u16;
        change_units(&mut unit, 1, upper);
        return unit.into();
    }
    let len = (0..).take_while(|i| *(p as *const u16).add(*i) != 0).count();
    change_units(p as *mut u16, len, upper);
    p
}
/// Only for ASCII, since the others have several bytes.
unsafe fn change_a(p: usize, upper: bool) -> usize {
    let change = |b: u8| if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() };
    if p < 0x1_0000 {
        return change(p as u8).into();
    }
    let mut at = p as *mut u8;
    while *at != 0 {
        *at = change(*at);
        at = at.add(1);
    }
    p
}
unsafe extern "win64" fn CharUpperA(p: usize) -> usize {
    change_a(p, true)
}
unsafe extern "win64" fn CharLowerA(p: usize) -> usize {
    change_a(p, false)
}
unsafe extern "win64" fn CharUpperW(p: usize) -> usize {
    change_w(p, true)
}
unsafe extern "win64" fn CharLowerW(p: usize) -> usize {
    change_w(p, false)
}
unsafe extern "win64" fn CharUpperBuffW(p: *mut u16, len: u32) -> u32 {
    change_units(p, len as usize, true);
    len
}
unsafe extern "win64" fn CharLowerBuffW(p: *mut u16, len: u32) -> u32 {
    change_units(p, len as usize, false);
    len
}
/// Only changes ASCII, since others could need another number of bytes.
unsafe extern "win64" fn CharUpperBuffA(p: *mut u8, len: u32) -> u32 {
    std::slice::from_raw_parts_mut(p, len as usize).make_ascii_uppercase();
    len
}
unsafe extern "win64" fn CharLowerBuffA(p: *mut u8, len: u32) -> u32 {
    std::slice::from_raw_parts_mut(p, len as usize).make_ascii_lowercase();
    len
}
// Both kinds of texts are UTF-8 here.
unsafe extern "win64" fn CharToOemA(text: *const u8, out: *mut u8) -> Bool {
    let len = (0..).take_while(|&i| *text.add(i) != 0).count();
    std::ptr::copy(text, out, len + 1);
    1
}
unsafe extern "win64" fn OemToCharA(text: *const u8, out: *mut u8) -> Bool {
    CharToOemA(text, out)
}
unsafe extern "win64" fn CharNextA(p: *const u8) -> *const u8 {
    let mut next = p;
    if *p != 0 {
        next = p.add(1);
        while *next & 0xc0 == 0x80 {
            next = next.add(1); // the rest of a UTF-8 character
        }
    }
    next
}
unsafe extern "win64" fn CharNextW(p: *const u16) -> *const u16 {
    if *p == 0 { p } else { p.add(1) }
}
unsafe extern "win64" fn CharPrevW(start: *const u16, p: *const u16) -> *const u16 {
    if p > start { p.sub(1) } else { start }
}
fn character(unit: u16) -> char {
    char::from_u32(unit.into()).unwrap_or('\0')
}
unsafe extern "win64" fn IsCharAlphaA(c: u8) -> Bool {
    c.is_ascii_alphabetic() as Bool
}
unsafe extern "win64" fn IsCharAlphaNumericA(c: u8) -> Bool {
    c.is_ascii_alphanumeric() as Bool
}
unsafe extern "win64" fn IsCharAlphaW(c: u16) -> Bool {
    character(c).is_alphabetic() as Bool
}
unsafe extern "win64" fn IsCharAlphaNumericW(c: u16) -> Bool {
    character(c).is_alphanumeric() as Bool
}
unsafe extern "win64" fn IsCharUpperW(c: u16) -> Bool {
    character(c).is_uppercase() as Bool
}
unsafe extern "win64" fn IsCharLowerW(c: u16) -> Bool {
    character(c).is_lowercase() as Bool
}
