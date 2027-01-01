//! Windows, input and dialogs of macOS, through the Objective-C runtime.
//!
//! AppKit only works on the first thread of the process. That thread stays in `serve`, and
//! the threads of the program send it work with `on_main` and `on_main_sync`. It never
//! waits for them in turn: input goes into the message queues of `user32`.
//!
//! All coordinates here are as on Windows, with the origin at the top left of the screen.
mod keys;
mod presses;

use crate::thread::Blocking;
use crate::user32::input::{deliver, Button, Event, Key};
use crate::user32::{Hwnd, Rect};
use gunnlod::metal::Obj;
use presses::{Later, Presses};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Id = *mut c_void;
type Sel = *const c_void;
type Class = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct CgPoint {
    pub x: f64,
    pub y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct CgRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[link(name = "AppKit", kind = "framework")]
#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn objc_msgSend();
    fn objc_msgSend_stret();
    fn objc_msgSendSuper_stret();
    fn objc_getClass(name: *const c_char) -> Class;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_allocateClassPair(parent: Class, name: *const c_char, extra: usize) -> Class;
    fn objc_registerClassPair(class: Class);
    fn class_addMethod(class: Class, name: Sel, f: *const c_void, types: *const c_char) -> bool;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);

    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, f: extern "C" fn(*mut c_void));
    fn dispatch_after_f(when: u64, queue: *const c_void, context: *mut c_void, f: extern "C" fn(*mut c_void));
    fn dispatch_time(from: u64, nanoseconds: i64) -> u64;
    fn dispatch_sync_f(queue: *const c_void, context: *mut c_void, f: extern "C" fn(*mut c_void));

    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    fn CGDisplayCopyAllDisplayModes(display: u32, options: *const c_void) -> *const c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetHeight(mode: *const c_void) -> usize;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CGDisplayModeGetRefreshRate(mode: *const c_void) -> f64;
    fn CGEventCreate(source: *const c_void) -> *const c_void;
    fn CGEventGetLocation(event: *const c_void) -> CgPoint;
    fn CGWarpMouseCursorPosition(at: CgPoint) -> c_int;
    fn CGAssociateMouseAndMouseCursorPosition(connected: c_int) -> c_int;
    fn CGSetLocalEventsSuppressionInterval(seconds: f64) -> c_int;
    fn CGColorSpaceCreateDeviceRGB() -> *const c_void;
    fn CGBitmapContextCreate(
        data: *mut u8, width: usize, height: usize, bits: usize, stride: usize, space: *const c_void, info: u32,
    ) -> *const c_void;
    fn CGBitmapContextCreateImage(context: *const c_void) -> *const c_void;
    fn CGDataProviderCreateWithCFData(data: *const c_void) -> *const c_void;
    fn CGImageCreate(
        width: usize, height: usize, bits: usize, pixel_bits: usize, stride: usize, space: *const c_void, info: u32,
        provider: *const c_void, decode: *const f64, interpolate: bool, intent: c_int,
    ) -> *const c_void;
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
    pub fn CFRelease(object: *const c_void);
}

/// Sends an Objective-C message: `send!(object, "name:with:", a: Type, b: Type => Result)`.
macro_rules! send {
    ($object:expr, $name:literal $(, $a:expr => $t:ty)*; $r:ty) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $r = std::mem::transmute(objc_msgSend as *const ());
        f($object, selector(concat!($name, "\0")) $(, $a)*)
    }};
    ($object:expr, $name:literal $(, $a:expr => $t:ty)*) => { send!($object, $name $(, $a => $t)*; Id) };
}
fn selector(name: &'static str) -> Sel {
    unsafe { sel_registerName(name.as_ptr() as *const c_char) }
}
fn class(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}
unsafe fn string(text: &str) -> Id {
    let text = CString::new(text.replace('\0', "")).unwrap();
    send!(class(c"NSString"), "stringWithUTF8String:", text.as_ptr() => *const c_char)
}
unsafe fn units(string: Id) -> Vec<u16> {
    if string.is_null() {
        return Vec::new();
    }
    let text = send!(string, "UTF8String"; *const c_char);
    if text.is_null() { Vec::new() } else { CStr::from_ptr(text).to_string_lossy().encode_utf16().collect() }
}

// --- The main thread ---

static WANTED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// With this variable set, windows exist but are never shown. Meant for tests.
pub fn hidden() -> bool {
    static HIDDEN: OnceLock<bool> = OnceLock::new();
    *HIDDEN.get_or_init(|| std::env::var_os("SUTTUNG_HIDDEN").is_some())
}

/// Runs on the first thread of the process for ever. AppKit is only started when it is needed.
pub fn serve() -> ! {
    let (lock, changed) = &WANTED;
    let mut wanted = lock.lock().unwrap();
    while !*wanted {
        wanted = changed.wait(wanted).unwrap();
    }
    drop(wanted);
    unsafe {
        let _pool = objc_autoreleasePoolPush();
        // After a crash, macOS would ask whether to open the windows of a program again.
        let yes = send!(class(c"NSNumber"), "numberWithBool:", true => bool);
        let ignore = send!(class(c"NSDictionary"), "dictionaryWithObject:forKey:", yes => Id, string("ApplePersistenceIgnoreState") => Id);
        send!(send!(class(c"NSUserDefaults"), "standardUserDefaults"), "registerDefaults:", ignore => Id; ());
        let app = send!(class(c"NSApplication"), "sharedApplication");
        const REGULAR: isize = 0;
        const PROHIBITED: isize = 2;
        let policy = if hidden() { PROHIBITED } else { REGULAR };
        send!(app, "setActivationPolicy:", policy => isize; bool);
        register_classes();
        if !hidden() {
            send!(app, "activateIgnoringOtherApps:", true => bool; ());
        }
        loop {
            send!(app, "run"; ());
        }
    }
}
fn want_main_thread() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        *WANTED.0.lock().unwrap() = true;
        WANTED.1.notify_all();
    });
}

/// Runs a function on the main thread some time later.
fn on_main<F: FnOnce() + Send + 'static>(f: F) {
    extern "C" fn call<F: FnOnce()>(context: *mut c_void) {
        let f = unsafe { Box::from_raw(context as *mut F) };
        let pool = unsafe { objc_autoreleasePoolPush() };
        f();
        unsafe { objc_autoreleasePoolPop(pool) };
    }
    want_main_thread();
    let _qos = crate::thread::fibers::host_qos();
    unsafe { dispatch_async_f(&_dispatch_main_q, Box::into_raw(Box::new(f)) as *mut c_void, call::<F>) }
}
/// Runs a function on the main thread and waits for its result.
fn on_main_sync<R, F: FnOnce() -> R>(f: F) -> R {
    struct Call<R, F>(Option<F>, Option<R>);
    extern "C" fn call<R, F: FnOnce() -> R>(context: *mut c_void) {
        let context = unsafe { &mut *(context as *mut Call<R, F>) };
        let pool = unsafe { objc_autoreleasePoolPush() };
        context.1 = context.0.take().map(|f| f());
        unsafe { objc_autoreleasePoolPop(pool) };
    }
    want_main_thread();
    let _blocking = Blocking::enter();
    let _qos = crate::thread::fibers::host_qos();
    let mut context = Call(Some(f), None);
    unsafe { dispatch_sync_f(&_dispatch_main_q, &mut context as *mut _ as *mut c_void, call::<R, F>) };
    context.1.unwrap()
}

// --- Windows ---

/// A macOS window with its view, as addresses. Only the main thread uses the objects.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Native {
    window: usize,
    view: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Frame {
    pub caption: bool,
    pub resizable: bool,
    pub minimizable: bool,
    pub topmost: bool,
}
/// Bits of an AppKit style mask.
const STYLE_TITLED: usize = 1;
const STYLE_CLOSABLE: usize = 2;
const STYLE_MINIMIZABLE: usize = 4;
const STYLE_RESIZABLE: usize = 8;
const STYLE_FULL_SCREEN: usize = 1 << 14;
/// A window that may go to its own full-screen space.
const BEHAVIOR_FULL_SCREEN_PRIMARY: usize = 1 << 7;

impl Frame {
    fn mask(self) -> usize {
        if !self.caption {
            return 0;
        }
        STYLE_TITLED | STYLE_CLOSABLE | if self.minimizable { STYLE_MINIMIZABLE } else { 0 }
            | if self.resizable { STYLE_RESIZABLE } else { 0 }
    }
}
/// Native full screen needs a resizable window, even when Windows made it a borderless popup.
fn style_for(frame: Frame, client: Rect, current: usize) -> usize {
    style_for_screen(frame, client, current, shown())
}
fn style_for_screen(frame: Frame, client: Rect, current: usize, screen: Rect) -> usize {
    let mut mask = frame.mask() | current & STYLE_RESIZABLE;
    if !frame.caption && (covers(client, screen) || current & STYLE_FULL_SCREEN != 0) {
        mask |= STYLE_RESIZABLE;
    }
    mask
}

#[derive(Default)]
struct FullState {
    /// A windowed frame the program asked for while its window was in full screen.
    after: Option<(Rect, Frame)>,
    /// The user left full screen and the program still asks for the whole screen.
    stays: bool,
}
/// Native full screen of each window, by its address.
static FULL: Mutex<Option<HashMap<usize, FullState>>> = Mutex::new(None);

/// Which Windows window a macOS view belongs to.
static OWNERS: Mutex<Option<HashMap<usize, Hwnd>>> = Mutex::new(None);
fn owner(view: Id) -> Option<Hwnd> {
    OWNERS.lock().unwrap().as_ref().and_then(|o| o.get(&(view as usize)).copied())
}

/// The size of the screen that the program has chosen, if it is not the usual one. The Mac keeps its own
/// one: everything is stretched instead, so other programs do not notice.
static MODE: Mutex<Option<(i32, i32)>> = Mutex::new(None);

/// The main screen in points of macOS.
fn desktop() -> CgRect {
    let _qos = crate::thread::fibers::host_qos();
    unsafe { CGDisplayBounds(CGMainDisplayID()) }
}
/// Whether the program has said that it knows about dense screens. As on Windows, it gets the real pixels of a
/// Retina screen then, and all others get the points of macOS, stretched.
static KNOWS_DENSITY: AtomicBool = AtomicBool::new(false);
pub fn knows_density() -> bool {
    static IN_MANIFEST: OnceLock<bool> = OnceLock::new();
    KNOWS_DENSITY.load(SeqCst) || *IN_MANIFEST.get_or_init(|| tells_density(&crate::loader::manifest()))
}
/// A manifest has `<dpiAware xmlns="...">true/pm</dpiAware>`, or the newer `<dpiAwareness>` with a list.
fn tells_density(manifest: &str) -> bool {
    let text = manifest.to_lowercase();
    let value = |name: &str| {
        let rest = &text[text.find(name)?..];
        let rest = &rest[rest.find('>')? + 1..];
        Some(rest[..rest.find('<')?].trim().to_owned())
    };
    let newer = value("dpiawareness").unwrap_or_default();
    let older = value("dpiaware ").or_else(|| value("dpiaware>")).unwrap_or_default();
    newer.contains("permonitor") || newer.contains("system") || older.contains("true") || older.contains("per monitor")
}
/// Only before there are windows.
pub fn set_knows_density() {
    KNOWS_DENSITY.store(true, SeqCst);
}
/// How many pixels the usual size has for each point.
pub fn density() -> i32 {
    static DENSITY: OnceLock<i32> = OnceLock::new();
    if !knows_density() {
        return 1;
    }
    *DENSITY.get_or_init(|| unsafe {
        // For slow Macs, and for programs that only say so.
        if std::env::var_os("SUTTUNG_RETINA").is_some_and(|v| v == "0") {
            return 1;
        }
        let _qos = crate::thread::fibers::host_qos();
        let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
        if mode.is_null() {
            return 1;
        }
        let density = CGDisplayModeGetPixelWidth(mode) / CGDisplayModeGetWidth(mode).max(1);
        CFRelease(mode);
        density.max(1) as i32
    })
}
/// Pixels per inch, where Windows counts 96 on a usual screen.
pub fn dpi() -> u32 {
    96 * density() as u32
}
/// The size of the screen until the program chooses another one.
pub fn usual_size() -> (i32, i32) {
    let r = desktop();
    (r.width as i32 * density(), r.height as i32 * density())
}
/// The windows have to be placed again after this.
pub fn set_mode(size: (i32, i32)) {
    *MODE.lock().unwrap() = Some(size).filter(|s| *s != usual_size());
}
/// The main screen in pixels of the program, as all places in the other parts of this program.
pub fn screen() -> Rect {
    let (width, height) = MODE.lock().unwrap().unwrap_or_else(usual_size);
    Rect::new(0, 0, width, height)
}
/// The size of a borderless window that is stretched over the whole screen, although the program has not changed the size
/// of the screen. It must not notice, so `screen` still tells the old size.
static STRETCHED: Mutex<Option<(i32, i32)>> = Mutex::new(None);
/// Returns whether this is new. The windows have to be placed again then.
pub fn stretch(size: Option<(i32, i32)>) -> bool {
    std::mem::replace(&mut *STRETCHED.lock().unwrap(), size) != size
}
/// The pixels of the program that the screen really shows.
pub fn shown() -> Rect {
    let stretched = *STRETCHED.lock().unwrap();
    stretched.map_or_else(screen, |(width, height)| Rect::new(0, 0, width, height))
}
/// How many pixels of the program are in one point of macOS.
pub fn scale() -> (f64, f64) {
    scale_of(shown())
}
fn scale_of(shown: Rect) -> (f64, f64) {
    if (shown.width(), shown.height()) == usual_size() {
        return (density().into(), density().into());
    }
    let r = desktop();
    (f64::from(shown.width()) / r.width, f64::from(shown.height()) / r.height)
}
/// Points can be too coarse to give back the place that a program has set.
pub fn is_same_place(a: Rect, b: Rect) -> bool {
    let most = if scale() == (1.0, 1.0) { 0 } else { scale().0.max(scale().1).ceil() as i32 };
    [(a.left, b.left), (a.top, b.top), (a.right, b.right), (a.bottom, b.bottom)].iter().all(|(a, b)| (a - b).abs() <= most)
}
/// The sizes that the main screen can have: the usual one, and those of macOS with the same shape that
/// are round or the largest. macOS offers many more in between, which would only fill the lists of games.
pub fn screen_sizes() -> Vec<(i32, i32)> {
    const LARGEST: usize = 3;
    let usual = usual_size();
    let mut all = Vec::new();
    let _qos = crate::thread::fibers::host_qos();
    unsafe {
        let modes = CGDisplayCopyAllDisplayModes(CGMainDisplayID(), std::ptr::null());
        if !modes.is_null() {
            for i in 0..CFArrayGetCount(modes) {
                let mode = CFArrayGetValueAtIndex(modes, i);
                all.push((CGDisplayModeGetWidth(mode) as i32, CGDisplayModeGetHeight(mode) as i32));
            }
            CFRelease(modes);
        }
    }
    let shape = |(w, h): (i32, i32)| f64::from(w) / f64::from(h);
    all.retain(|size| size.0 >= 1024 && (shape(*size) / shape(usual) - 1.0).abs() < 0.01);
    all.sort();
    all.dedup();
    let first_large = all.len().saturating_sub(LARGEST);
    let is_round = |(w, h): (i32, i32)| w % 64 == 0 && h % 4 == 0;
    let mut chosen: Vec<_> = all.iter().enumerate().filter(|(i, s)| *i >= first_large || is_round(**s)).map(|(_, s)| *s).collect();
    chosen.push(usual);
    chosen.sort();
    chosen.dedup();
    chosen
}
fn to_cocoa(r: Rect) -> CgRect {
    let (x, y) = scale();
    let bottom = desktop().height - f64::from(r.bottom) / y;
    CgRect { x: f64::from(r.left) / x, y: bottom, width: f64::from(r.width()) / x, height: f64::from(r.height()) / y }
}
fn from_cocoa(r: CgRect) -> Rect {
    from_cocoa_at(r, scale())
}
fn from_cocoa_at(r: CgRect, (x, y): (f64, f64)) -> Rect {
    let top = desktop().height - r.y - r.height;
    let round = |v: f64| v.round() as i32;
    Rect::new(round(r.x * x), round(top * y), round((r.x + r.width) * x), round((top + r.height) * y))
}
/// The pixel of the program at a point of the screen.
fn pixel_at(at: CgPoint) -> (i32, i32) {
    let (x, y) = scale();
    ((at.x * x).floor() as i32, (at.y * y).floor() as i32)
}
/// The screen without the menu bar and the Dock.
pub fn work_area() -> Rect {
    on_main_sync(|| unsafe {
        let f: unsafe extern "C" fn(Id, Sel) -> CgRect = std::mem::transmute(objc_msgSend_stret as *const ());
        // The first screen is the main one.
        let screens = send!(class(c"NSScreen"), "screens");
        if send!(screens, "count"; usize) == 0 {
            return screen();
        }
        from_cocoa_at(f(send!(screens, "objectAtIndex:", 0 => usize), selector("visibleFrame\0")), scale_of(screen()))
    })
}
/// The greatest multiple of SDR brightness that the screen can show.
pub fn hdr_headroom() -> f32 {
    on_main_sync(|| unsafe {
        let screen = send!(class(c"NSScreen"), "mainScreen");
        if screen.is_null() {
            1.0
        } else {
            send!(screen, "maximumPotentialExtendedDynamicRangeColorComponentValue"; f64) as f32
        }
    })
}
/// In images per second.
pub fn refresh_rate() -> u32 {
    let rate = unsafe {
        let _qos = crate::thread::fibers::host_qos();
        let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
        if mode.is_null() {
            return 60;
        }
        let rate = CGDisplayModeGetRefreshRate(mode);
        CFRelease(mode);
        rate
    };
    // Built-in screens do not tell.
    if rate > 0.0 { rate.round() as u32 } else { 60 }
}
fn is_whole_screen(r: Rect) -> bool {
    covers(r, shown())
}
fn covers(r: Rect, s: Rect) -> bool {
    r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
}
/// Puts a borderless window that covers the screen into native full screen. The program asked for
/// a full-screen window in the Windows way; macOS gives it a space of its own instead.
unsafe fn enter_full_screen_if_asked(window: Id) {
    if hidden() || send!(window, "isMiniaturized"; bool) {
        return;
    }
    let style = send!(window, "styleMask"; usize);
    if style & (STYLE_TITLED | STYLE_FULL_SCREEN) != 0 {
        return;
    }
    if !send!(window, "isVisible"; bool) || !send!(window, "isKeyWindow"; bool) {
        return;
    }
    if !is_whole_screen(client_of(window)) {
        return;
    }
    let blocked = {
        let mut all = FULL.lock().unwrap();
        let state = all.get_or_insert_default().entry(window as usize).or_default();
        state.stays || state.after.is_some()
    };
    if blocked {
        return;
    }
    if style & STYLE_RESIZABLE == 0 {
        send!(window, "setStyleMask:", style | STYLE_RESIZABLE => usize; ());
    }
    let behavior = send!(window, "collectionBehavior"; usize);
    if behavior & BEHAVIOR_FULL_SCREEN_PRIMARY == 0 {
        send!(window, "setCollectionBehavior:", behavior | BEHAVIOR_FULL_SCREEN_PRIMARY => usize; ());
    }
    send!(window, "toggleFullScreen:", std::ptr::null_mut() => Id; ());
}

/// The height of a title bar.
pub fn caption_height() -> i32 {
    static HEIGHT: OnceLock<f64> = OnceLock::new();
    let points = *HEIGHT.get_or_init(|| {
        on_main_sync(|| unsafe {
            let f: unsafe extern "C" fn(Id, Sel, CgRect, usize) -> CgRect =
                std::mem::transmute(objc_msgSend_stret as *const ());
            let content = CgRect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };
            let frame = f(class(c"NSWindow"), selector("frameRectForContentRect:styleMask:\0"), content, 1);
            frame.height - content.height
        })
    });
    (points * scale().1).round() as i32
}

/// Asks for movements of the mouse, and for when it leaves. The area follows the size of the view.
unsafe fn watch_mouse(view: Id) {
    const ENTERED_MOVED_ALWAYS_VISIBLE_RECT: usize = 1 | 2 | 0x80 | 0x200;
    let old = send!(view, "trackingAreas");
    for i in (0..send!(old, "count"; usize)).rev() {
        send!(view, "removeTrackingArea:", send!(old, "objectAtIndex:", i => usize) => Id; ());
    }
    let none = std::ptr::null_mut();
    let area = send!(class(c"NSTrackingArea"), "alloc");
    let area = send!(area, "initWithRect:options:owner:userInfo:", CgRect::default() => CgRect,
        ENTERED_MOVED_ALWAYS_VISIBLE_RECT => usize, view => Id, none => Id);
    send!(view, "addTrackingArea:", area => Id; ());
    send!(area, "release"; ());
}

/// Creates a hidden window. `client` is the area without the title bar.
pub fn create(hwnd: Hwnd, client: Rect, frame: Frame, title: String) -> Native {
    on_main_sync(|| unsafe {
        const BUFFERED: usize = 2;
        let rect = to_cocoa(client);
        let window = send!(class(c"SuttungWindow"), "alloc");
        let window = send!(window, "initWithContentRect:styleMask:backing:defer:",
            rect => CgRect, style_for(frame, client, 0) => usize, BUFFERED => usize, false => bool);
        let view = send!(class(c"SuttungView"), "alloc");
        let view = send!(view, "initWithFrame:", CgRect { x: 0.0, y: 0.0, ..rect } => CgRect);
        OWNERS.lock().unwrap().get_or_insert_default().insert(view as usize, hwnd);

        send!(view, "setWantsLayer:", true => bool; ());
        const NEVER: isize = 0;
        send!(view, "setLayerContentsRedrawPolicy:", NEVER => isize; ());
        let layer = send!(view, "layer");
        // One pixel of the program is one point, and nothing is stretched while the size changes.
        // The coordinates are flipped, so this is the top left.
        send!(layer, "setContentsGravity:", string("bottomLeft") => Id; ());
        send!(layer, "setContentsScale:", scale().0 => f64; ());

        send!(window, "setReleasedWhenClosed:", false => bool; ());
        send!(window, "setCollectionBehavior:", BEHAVIOR_FULL_SCREEN_PRIMARY => usize; ());
        send!(window, "setContentView:", view => Id; ());
        send!(window, "setDelegate:", view => Id; ());
        send!(window, "makeFirstResponder:", view => Id; bool);
        send!(window, "setLevel:", level(client, frame) => isize; ());
        watch_mouse(view);
        send!(window, "setTitle:", string(&title) => Id; ());
        Native { window: window as usize, view: view as usize }
    })
}
pub fn destroy(native: Native) {
    OWNERS.lock().unwrap().get_or_insert_default().remove(&native.view);
    if let Some(all) = FULL.lock().unwrap().as_mut() {
        all.remove(&native.window);
    }
    if let Some(image) = IMAGES.lock().unwrap().get_or_insert_default().remove(&native) {
        unsafe { CFRelease(image as *const c_void) };
    }
    on_main(move || unsafe {
        let (window, view) = (native.window as Id, native.view as Id);
        send!(window, "setDelegate:", std::ptr::null_mut() => Id; ());
        send!(window, "close"; ());
        send!(view, "release"; ());
        send!(window, "release"; ());
    });
}
pub fn set_title(native: Native, title: String) {
    on_main(move || unsafe { send!(native.window as Id, "setTitle:", string(&title) => Id; ()) });
}
pub fn show(native: Native, visible: bool, activate: bool) {
    if hidden() {
        return;
    }
    on_main(move || unsafe {
        let window = native.window as Id;
        let none = std::ptr::null_mut();
        match (visible, activate) {
            (true, true) => {
                let app = send!(class(c"NSApplication"), "sharedApplication");
                send!(app, "activateIgnoringOtherApps:", true => bool; ());
                send!(window, "makeKeyAndOrderFront:", none => Id; ());
            }
            (true, false) => send!(window, "orderFront:", none => Id; ()),
            (false, _) => send!(window, "orderOut:", none => Id; ()),
        }
        if visible {
            enter_full_screen_if_asked(window);
        }
    });
}
pub fn minimize(native: Native, on: bool) {
    if hidden() {
        return;
    }
    on_main(move || unsafe {
        let none = std::ptr::null_mut();
        if on {
            send!(native.window as Id, "miniaturize:", none => Id; ())
        } else {
            send!(native.window as Id, "deminiaturize:", none => Id; ())
        }
    });
}
/// How far in front a window is. Whole-screen games use a native full-screen space instead.
fn level(client: Rect, frame: Frame) -> isize {
    level_for(client, frame, shown())
}
fn level_for(client: Rect, frame: Frame, screen: Rect) -> isize {
    const FLOATING: isize = 3;
    if !frame.caption && covers(client, screen) { 0 } else if frame.topmost { FLOATING } else { 0 }
}
/// Brings a visible window in front of the others.
pub fn raise(native: Native) {
    if !hidden() {
        on_main(move || unsafe {
            if send!(native.window as Id, "isVisible"; bool) {
                send!(native.window as Id, "orderFront:", std::ptr::null_mut() => Id; ())
            }
        });
    }
}
pub fn set_alpha(native: Native, alpha: f64) {
    on_main(move || unsafe { send!(native.window as Id, "setAlphaValue:", alpha => f64; ()) });
}
/// Moves the window, and changes its frame.
pub fn place(native: Native, client: Rect, frame: Frame) {
    on_main_sync(|| unsafe { place_window(native, client, frame) });
}
/// The body of `place`, also used after the user leaves full screen.
unsafe fn place_window(native: Native, client: Rect, frame: Frame) {
    let window = native.window as Id;
    let style = send!(window, "styleMask"; usize);
    let whole = is_whole_screen(client);
    if !whole {
        let mut all = FULL.lock().unwrap();
        if let Some(state) = all.as_mut().and_then(|m| m.get_mut(&(window as usize))) {
            state.stays = false;
        }
    }
    if style & STYLE_FULL_SCREEN != 0 {
        // A borderless full-screen window that asks for a normal window again has to leave full
        // screen before its new frame can take effect. A window with a title bar belongs to the
        // user's full-screen choice, and is left alone.
        if style & STYLE_TITLED == 0 && (frame.caption || !whole) {
            let mut all = FULL.lock().unwrap();
            let state = all.get_or_insert_default().entry(window as usize).or_default();
            let leaving = state.after.is_some();
            state.after = Some((client, frame));
            drop(all);
            if !leaving {
                send!(window, "toggleFullScreen:", std::ptr::null_mut() => Id; ());
            }
        }
        return;
    }
    let desired = style_for(frame, client, style);
    let has_new_frame = style != desired;
    if has_new_frame {
        send!(window, "setStyleMask:", desired => usize; ());
        send!(window, "makeFirstResponder:", native.view as Id => Id; bool);
    }
    send!(window, "setLevel:", level(client, frame) => isize; ());
    let f: unsafe extern "C" fn(Id, Sel, CgRect) -> CgRect = std::mem::transmute(objc_msgSend_stret as *const ());
    let outer = f(window, selector("frameRectForContentRect:\0"), to_cocoa(client));
    send!(window, "setFrame:display:", outer => CgRect, false => bool; ());
    if has_new_frame {
        // Otherwise no movements arrive after a click has changed the frame, until the user goes to another
        // window and back.
        watch_mouse(native.view as Id);
    }
    send!(send!(native.view as Id, "layer"), "setContentsScale:", scale().0 => f64; ());
    if !frame.caption {
        enter_full_screen_if_asked(window);
    }
}

/// Images that wait to be shown. The main thread takes the latest one for each window.
static IMAGES: Mutex<Option<HashMap<Native, usize>>> = Mutex::new(None);

/// Shows pixels, given as rows of 0x00RRGGBB values from top to bottom.
pub fn present(native: Native, width: usize, height: usize, pixels: &[u8]) {
    if hidden() || width == 0 || height == 0 {
        return;
    }
    let image = unsafe {
        const NO_ALPHA_FIRST_LITTLE_ENDIAN: u32 = 6 | 2 << 12;
        static SPACE: OnceLock<usize> = OnceLock::new();
        let space = *SPACE.get_or_init(|| CGColorSpaceCreateDeviceRGB() as usize) as *const c_void;
        let data = CFDataCreate(std::ptr::null(), pixels.as_ptr(), pixels.len() as isize);
        let provider = CGDataProviderCreateWithCFData(data);
        let image = CGImageCreate(
            width, height, 8, 32, width * 4, space, NO_ALPHA_FIRST_LITTLE_ENDIAN, provider, std::ptr::null(), false, 0,
        );
        CFRelease(provider);
        CFRelease(data);
        image as usize
    };
    let replaced = IMAGES.lock().unwrap().get_or_insert_default().insert(native, image);
    if let Some(old) = replaced {
        // The main thread has not come round to it, and will find the new one.
        return unsafe { CFRelease(old as *const c_void) };
    }
    on_main(move || {
        let Some(image) = IMAGES.lock().unwrap().get_or_insert_default().remove(&native) else { return };
        unsafe {
            let layer = send!(native.view as Id, "layer");
            send!(layer, "setContents:", image as Id => Id; ());
            CFRelease(image as *const c_void);
        }
    });
}

// --- Layers for Metal ---

fn layer_frame(r: Rect) -> CgRect {
    let (x, y) = scale();
    CgRect {
        x: f64::from(r.left) / x, y: f64::from(r.top) / y,
        width: f64::from(r.width()) / x, height: f64::from(r.height()) / y,
    }
}
/// Runs something without the animations that layers have otherwise.
unsafe fn at_once(f: impl FnOnce()) {
    send!(class(c"CATransaction"), "begin"; ());
    send!(class(c"CATransaction"), "setDisableActions:", true => bool; ());
    f();
    send!(class(c"CATransaction"), "commit"; ());
}
/// Puts a CAMetalLayer over a part of a window.
pub fn add_layer(native: Native, place: Rect) -> Option<Obj> {
    let layer = on_main_sync(|| unsafe {
        let layer = send!(class(c"CAMetalLayer"), "new");
        at_once(|| {
            send!(layer, "setFrame:", layer_frame(place) => CgRect; ());
            send!(layer, "setOpaque:", true => bool; ());
            send!(send!(native.view as Id, "layer"), "addSublayer:", layer => Id; ());
        });
        layer as usize
    });
    Obj::owned(layer as Id)
}
pub fn place_layer(layer: &Obj, place: Rect) {
    let layer = layer.clone();
    on_main(move || unsafe { at_once(|| send!(layer.id(), "setFrame:", layer_frame(place) => CgRect; ())) });
}
pub fn remove_layer(layer: Obj) {
    on_main(move || unsafe { at_once(|| send!(layer.id(), "removeFromSuperlayer"; ())) });
}

// --- Cursor ---

/// The current NSCursor, or 0 if it is hidden.
static CURSOR: AtomicUsize = AtomicUsize::new(0);
static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
pub enum Cursor {
    /// The name of a method of NSCursor, with a NUL.
    System(&'static str),
    Picture(&'static Picture),
}
/// A cursor of the program.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// The point that clicks.
    pub hot: (usize, usize),
    /// Red, green, blue and alpha, from the top left. The colors are multiplied by alpha.
    pub pixels: Vec<u8>,
    /// Its NSCursor, once it was needed.
    made: OnceLock<usize>,
}
impl PartialEq for Picture {
    fn eq(&self, other: &Picture) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Picture {
    pub fn new(width: usize, height: usize, hot: (usize, usize), pixels: Vec<u8>) -> Picture {
        assert_eq!(pixels.len(), width * height * 4);
        Picture { width, height, hot, pixels, made: OnceLock::new() }
    }
    pub fn has_same_look(&self, other: &Picture) -> bool {
        (self.width, self.height, self.hot) == (other.width, other.height, other.hot) && self.pixels == other.pixels
    }
    /// None if macOS cannot make it.
    unsafe fn cursor(&self) -> Option<Id> {
        let made = *self.made.get_or_init(|| {
            const PREMULTIPLIED_LAST: u32 = 1;
            let space = CGColorSpaceCreateDeviceRGB();
            // The image gets a copy of the pixels, which are only read.
            let bytes = self.pixels.as_ptr() as *mut u8;
            let context = CGBitmapContextCreate(bytes, self.width, self.height, 8, self.width * 4, space, PREMULTIPLIED_LAST);
            CFRelease(space);
            if context.is_null() {
                return 0;
            }
            let image = CGBitmapContextCreateImage(context);
            CFRelease(context);
            if image.is_null() {
                return 0;
            }
            let size = CgPoint { x: self.width as f64, y: self.height as f64 };
            let picture = send!(class(c"NSImage"), "alloc");
            let picture = send!(picture, "initWithCGImage:size:", image => *const c_void, size => CgPoint);
            CFRelease(image);
            let hot = CgPoint { x: self.hot.0 as f64, y: self.hot.1 as f64 };
            let cursor = send!(send!(class(c"NSCursor"), "alloc"), "initWithImage:hotSpot:", picture => Id, hot => CgPoint);
            send!(picture, "release"; ());
            cursor as usize
        });
        (made != 0).then_some(made as Id)
    }
}

/// Sets the cursor, or hides it.
pub fn set_cursor(shape: Option<Cursor>) {
    if hidden() {
        return;
    }
    on_main(move || unsafe {
        let hide = shape.is_none();
        let cursors = class(c"NSCursor");
        if let Some(shape) = shape {
            let f: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let system = |name| f(cursors, selector(name));
            let cursor = match shape {
                Cursor::System(name) => system(name),
                Cursor::Picture(picture) => picture.cursor().unwrap_or_else(|| system("arrowCursor\0")),
            };
            CURSOR.store(cursor as usize, SeqCst);
            send!(cursor, "set"; ());
        } else {
            CURSOR.store(0, SeqCst);
        }
        // macOS counts these calls, so they must alternate.
        if CURSOR_HIDDEN.swap(hide, SeqCst) != hide {
            if hide { send!(cursors, "hide"; ()) } else { send!(cursors, "unhide"; ()) }
        }
    });
}
pub fn cursor_position() -> (i32, i32) {
    let _qos = crate::thread::fibers::host_qos();
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        let at = CGEventGetLocation(event);
        CFRelease(event);
        pixel_at(at)
    }
}
pub fn move_cursor(x: i32, y: i32) {
    if hidden() {
        return;
    }
    let _qos = crate::thread::fibers::host_qos();
    unsafe {
        // A little inside of the pixel, so that rounding does not lead to the one before.
        let (scale_x, scale_y) = scale();
        let inside = |v: i32, scale: f64| if scale == 1.0 { v.into() } else { (f64::from(v) + 0.5) / scale };
        CGWarpMouseCursorPosition(CgPoint { x: inside(x, scale_x), y: inside(y, scale_y) });
        if !HELD.load(SeqCst) {
            CGAssociateMouseAndMouseCursorPosition(1); // ends the pause that follows
        }
    }
}
static HELD: AtomicBool = AtomicBool::new(false);
/// Takes the cursor away from the mouse, or gives it back. While it is held, movements are still
/// reported, but only `move_cursor` moves the cursor. So it cannot leave the window.
pub fn hold_cursor(on: bool) {
    if hidden() || HELD.swap(on, SeqCst) == on {
        return;
    }
    let _qos = crate::thread::fibers::host_qos();
    unsafe {
        // Otherwise macOS ignores the mouse for a moment after each call of `move_cursor`.
        CGSetLocalEventsSuppressionInterval(if on { 0.0 } else { 0.25 });
        CGAssociateMouseAndMouseCursorPosition(!on as c_int);
    }
}

/// Lets macOS keep the cursor in a part of the screen while this window has the keyboard, or no longer.
pub fn confine_cursor(native: Native, area: Option<Rect>) {
    static LAST: Mutex<Option<(Native, Option<Rect>, Rect, Rect)>> = Mutex::new(None);
    if hidden() {
        return;
    }
    on_main(move || unsafe {
        let window = native.window as Id;
        // Since macOS 13.2. Without it, `deliver` brings a cursor back that has left the area.
        if !send!(window, "respondsToSelector:", selector("setMouseConfinementRect:\0") => Sel; bool) {
            return;
        }
        // Programs ask for the same area again and again.
        let client = client_of(window);
        let wanted = Some((native, area, client, shown()));
        if std::mem::replace(&mut *LAST.lock().unwrap(), wanted) == wanted {
            return;
        }
        // In the coordinates of the window, which start at the bottom left. The cursor cannot leave the screen anyway.
        let inside = area.filter(|a| !is_whole_screen(*a)).map_or(CgRect::default(), |a| {
            let (area, client) = (to_cocoa(a), to_cocoa(client));
            CgRect { x: area.x - client.x, y: area.y - client.y, ..area }
        });
        send!(window, "setMouseConfinementRect:", inside => CgRect; ());
    });
}

// --- Dialogs ---

/// Shows a message and returns the index of the chosen button.
pub fn message(title: String, text: String, buttons: &[&str], default: usize, critical: bool) -> usize {
    if hidden() {
        eprintln!("suttung: message \"{title}\": {text}");
        return default;
    }
    on_main_sync(|| unsafe {
        let alert = send!(send!(class(c"NSAlert"), "alloc"), "init");
        send!(alert, "setMessageText:", string(&title) => Id; ());
        send!(alert, "setInformativeText:", string(&text) => Id; ());
        if critical {
            send!(alert, "setAlertStyle:", 2 => usize; ());
        }
        for (i, name) in buttons.iter().enumerate() {
            let button = send!(alert, "addButtonWithTitle:", string(name) => Id);
            let key = if i == default { "\r" } else if *name == "Cancel" { "\x1b" } else { "" };
            send!(button, "setKeyEquivalent:", string(key) => Id; ());
        }
        let app = send!(class(c"NSApplication"), "sharedApplication");
        send!(app, "activateIgnoringOtherApps:", true => bool; ());
        const FIRST_BUTTON: isize = 1000;
        let answer = send!(alert, "runModal"; isize);
        send!(alert, "release"; ());
        usize::try_from(answer - FIRST_BUTTON).unwrap_or(default)
    })
}

// --- The clipboard ---

/// Replaces the clipboard of macOS in hidden mode, so that tests leave the real one alone.
static HIDDEN_CLIPBOARD: Mutex<(isize, Option<String>)> = Mutex::new((1, None));

unsafe fn pasteboard() -> Id {
    send!(class(c"NSPasteboard"), "generalPasteboard")
}
const TEXT_TYPE: &str = "public.utf8-plain-text";

/// Changes whenever any program changes the clipboard.
pub fn clipboard_count() -> isize {
    if hidden() {
        return HIDDEN_CLIPBOARD.lock().unwrap().0;
    }
    on_main_sync(|| unsafe { send!(pasteboard(), "changeCount"; isize) })
}
pub fn clipboard_text() -> Option<String> {
    if hidden() {
        return HIDDEN_CLIPBOARD.lock().unwrap().1.clone();
    }
    on_main_sync(|| unsafe {
        let text = send!(pasteboard(), "stringForType:", string(TEXT_TYPE) => Id);
        (!text.is_null()).then(|| String::from_utf16_lossy(&units(text)))
    })
}
/// Replaces everything, and returns the new count.
pub fn set_clipboard_text(text: Option<String>) -> isize {
    if hidden() {
        let mut clipboard = HIDDEN_CLIPBOARD.lock().unwrap();
        *clipboard = (clipboard.0 + 1, text);
        return clipboard.0;
    }
    on_main_sync(|| unsafe {
        send!(pasteboard(), "clearContents"; isize);
        if let Some(text) = &text {
            send!(pasteboard(), "setString:forType:", string(text) => Id, string(TEXT_TYPE) => Id; bool);
        }
        send!(pasteboard(), "changeCount"; isize)
    })
}

pub fn beep() {
    #[link(name = "AppKit", kind = "framework")]
    extern "C" {
        fn NSBeep();
    }
    if !hidden() {
        on_main(|| unsafe { NSBeep() });
    }
}

// --- Events ---

unsafe fn register_classes() {
    let add = |class: Class, name: &'static str, f: *const (), types: &CStr| {
        class_addMethod(class, selector(name), f as *const c_void, types.as_ptr());
    };
    let window = objc_allocateClassPair(class(c"NSWindow"), c"SuttungWindow".as_ptr(), 0);
    add(window, "canBecomeKeyWindow\0", yes as *const (), c"c@:");
    add(window, "canBecomeMainWindow\0", yes as *const (), c"c@:");
    let types = c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{CGRect={CGPoint=dd}{CGSize=dd}}@";
    add(window, "constrainFrameRect:toScreen:\0", constrain as *const (), types);
    objc_registerClassPair(window);

    let view = objc_allocateClassPair(class(c"NSView"), c"SuttungView".as_ptr(), 0);
    for name in ["isFlipped\0", "acceptsFirstResponder\0", "wantsUpdateLayer\0"] {
        add(view, name, yes as *const (), c"c@:");
    }
    add(view, "acceptsFirstMouse:\0", yes as *const (), c"c@:@");
    add(view, "updateLayer\0", nothing as *const (), c"v@:");
    for name in ["keyDown:\0", "keyUp:\0"] {
        add(view, name, on_key as *const (), c"v@:@");
    }
    add(view, "flagsChanged:\0", on_modifiers as *const (), c"v@:@");
    for name in [
        "mouseDown:\0", "mouseUp:\0", "mouseMoved:\0", "mouseDragged:\0", "rightMouseDown:\0", "rightMouseUp:\0",
        "rightMouseDragged:\0", "otherMouseDown:\0", "otherMouseUp:\0", "otherMouseDragged:\0", "scrollWheel:\0",
    ] {
        add(view, name, on_mouse as *const (), c"v@:@");
    }
    add(view, "mouseEntered:\0", on_mouse as *const (), c"v@:@");
    add(view, "mouseExited:\0", on_leave as *const (), c"v@:@");
    // The view is also the delegate of its window.
    add(view, "windowShouldClose:\0", on_close as *const (), c"c@:@");
    add(view, "windowDidResize:\0", on_place as *const (), c"v@:@");
    add(view, "windowDidMove:\0", on_place as *const (), c"v@:@");
    add(view, "windowDidBecomeKey:\0", on_activate as *const (), c"v@:@");
    add(view, "windowDidResignKey:\0", on_deactivate as *const (), c"v@:@");
    add(view, "windowDidMiniaturize:\0", on_minimize as *const (), c"v@:@");
    add(view, "windowDidDeminiaturize:\0", on_restore as *const (), c"v@:@");
    add(view, "windowDidEnterFullScreen:\0", on_enter_fullscreen as *const (), c"v@:@");
    add(view, "windowDidExitFullScreen:\0", on_exit_fullscreen as *const (), c"v@:@");
    add(view, "window:willUseFullScreenPresentationOptions:\0", full_screen_options as *const (), c"Q@:@Q");
    objc_registerClassPair(view);
}

/// By default the menu bar and the title bar slide in when the mouse touches the upper edge of the screen. Games have
/// buttons there, and turn the camera at it, so both stay away. Control+Command+F still leaves full screen.
extern "C" fn full_screen_options(_this: Id, _: Sel, _window: Id, _proposed: usize) -> usize {
    const HIDE_DOCK: usize = 1 << 1; // macOS demands it together with the next one
    const HIDE_MENU_BAR: usize = 1 << 3;
    const FULL_SCREEN: usize = 1 << 10;
    FULL_SCREEN | HIDE_DOCK | HIDE_MENU_BAR
}

extern "C" fn yes(_this: Id, _: Sel) -> bool {
    true
}
/// macOS moves windows below the menu bar. Those without a title bar may cover it.
extern "C" fn constrain(this: Id, name: Sel, frame: CgRect, screen: Id) -> CgRect {
    const TITLED: usize = 1;
    #[repr(C)]
    struct Super {
        object: Id,
        class: Class,
    }
    unsafe {
        if send!(this, "styleMask"; usize) & TITLED == 0 {
            return frame;
        }
        let f: unsafe extern "C" fn(*const Super, Sel, CgRect, Id) -> CgRect =
            std::mem::transmute(objc_msgSendSuper_stret as *const ());
        f(&Super { object: this, class: class(c"NSWindow") }, name, frame, screen)
    }
}
extern "C" fn nothing(_this: Id, _: Sel) {}

/// The releases that wait are only touched by the main thread.
static PRESSES: Mutex<Presses> = Mutex::new(Presses::new());

fn report(view: Id, event: Event) {
    /// Without this limit, a key would seem to be held after a long pause.
    const MOST: Duration = Duration::from_millis(150);
    let Some(hwnd) = owner(view) else { return };
    // Only a release needs the frame time. Mouse motion must not wait for the HUD lock.
    let least = match event {
        Event::Key { down: false, .. } | Event::Button { down: false, .. } => gunnlod::frame_time().min(MOST),
        _ => Duration::ZERO,
    };
    let (now, later) = PRESSES.lock().unwrap().take(hwnd, event, Instant::now(), least);
    for (hwnd, event) in now {
        deliver(hwnd, event);
    }
    if let Some(later) = later {
        extern "C" fn call(context: *mut c_void) {
            let later = *unsafe { Box::from_raw(context as *mut Later) };
            let release = PRESSES.lock().unwrap().due(later);
            if let Some((hwnd, event)) = release {
                deliver(hwnd, event);
            }
        }
        unsafe {
            let when = dispatch_time(0, later.wait.as_nanos() as i64);
            dispatch_after_f(when, &_dispatch_main_q, Box::into_raw(Box::new(later)) as *mut c_void, call);
        }
    }
}
extern "C" fn on_close(this: Id, _: Sel, _window: Id) -> bool {
    report(this, Event::Close);
    false // the program decides
}
extern "C" fn on_place(this: Id, _: Sel, _: Id) {
    unsafe {
        let window = send!(this, "window");
        if window.is_null() {
            return;
        }
        report(this, Event::Place(client_of(window)));
    }
}
/// The area of a window on the screen, without the title bar.
unsafe fn client_of(window: Id) -> Rect {
    let f: unsafe extern "C" fn(Id, Sel) -> CgRect = std::mem::transmute(objc_msgSend_stret as *const ());
    let outer = f(window, selector("frame\0"));
    let f: unsafe extern "C" fn(Id, Sel, CgRect) -> CgRect = std::mem::transmute(objc_msgSend_stret as *const ());
    from_cocoa(f(window, selector("contentRectForFrameRect:\0"), outer))
}
extern "C" fn on_activate(this: Id, _: Sel, _: Id) {
    unsafe {
        enter_full_screen_if_asked(send!(this, "window"));
    }
    report(this, Event::Active(true));
}
extern "C" fn on_deactivate(this: Id, _: Sel, _: Id) {
    report(this, Event::Active(false));
}
extern "C" fn on_minimize(this: Id, _: Sel, _: Id) {
    report(this, Event::Minimized(true));
}
extern "C" fn on_restore(this: Id, _: Sel, _: Id) {
    report(this, Event::Minimized(false));
}
extern "C" fn on_enter_fullscreen(this: Id, _: Sel, _: Id) {
    unsafe {
        let window = send!(this, "window");
        let mut all = FULL.lock().unwrap();
        if let Some(state) = all.as_mut().and_then(|m| m.get_mut(&(window as usize))) {
            state.stays = false;
        }
    }
}
extern "C" fn on_exit_fullscreen(this: Id, _: Sel, _: Id) {
    unsafe {
        let window = send!(this, "window");
        let after = {
            let mut all = FULL.lock().unwrap();
            all.as_mut().and_then(|m| m.get_mut(&(window as usize))).and_then(|state| state.after.take())
        };
        if let Some((client, frame)) = after {
            place_window(Native { window: window as usize, view: this as usize }, client, frame);
        } else {
            // The user left full screen. Do not put a game straight back while it still asks for
            // a window of the whole screen.
            let stays = is_whole_screen(client_of(window));
            let mut all = FULL.lock().unwrap();
            all.get_or_insert_default().entry(window as usize).or_default().stays = stays;
        }
    }
}

extern "C" fn on_key(this: Id, _: Sel, event: Id) {
    const KEY_DOWN: usize = 10;
    const CONTROL: usize = 1 << 18;
    const OPTION: usize = 1 << 19;
    const COMMAND: usize = 1 << 20;
    unsafe {
        // Option+Command+1 is for Gunnlod. The key is the same one in every keyboard layout.
        const ONE: u16 = 18;
        const BOTH: usize = OPTION | COMMAND;
        if send!(event, "keyCode"; u16) == ONE && send!(event, "modifierFlags"; usize) & BOTH == BOTH {
            if send!(event, "type"; usize) == KEY_DOWN && !send!(event, "isARepeat"; bool) {
                gunnlod::toggle_hud();
            }
            return;
        }
        // Control+Command+F is the usual shortcut for changing a window's full-screen mode.
        const F: u16 = 3;
        if send!(event, "keyCode"; u16) == F
            && send!(event, "modifierFlags"; usize) & (CONTROL | COMMAND) == CONTROL | COMMAND
        {
            if send!(event, "type"; usize) == KEY_DOWN && !send!(event, "isARepeat"; bool) {
                let window = send!(this, "window");
                if window.is_null() {
                    return;
                }
                let style = send!(window, "styleMask"; usize);
                if style & STYLE_RESIZABLE == 0 {
                    send!(window, "setStyleMask:", style | STYLE_RESIZABLE => usize; ());
                }
                let behavior = send!(window, "collectionBehavior"; usize);
                if behavior & BEHAVIOR_FULL_SCREEN_PRIMARY == 0 {
                    send!(window, "setCollectionBehavior:", behavior | BEHAVIOR_FULL_SCREEN_PRIMARY => usize; ());
                }
                let mut all = FULL.lock().unwrap();
                if let Some(state) = all.as_mut().and_then(|m| m.get_mut(&(window as usize))) {
                    state.stays = false;
                }
                drop(all);
                send!(window, "toggleFullScreen:", std::ptr::null_mut() => Id; ());
            }
            return;
        }
        let Some(key) = keys::from_mac(send!(event, "keyCode"; u16)) else { return };
        // With Alt held, macOS types special characters, while Windows wants the plain ones.
        let flags = send!(event, "modifierFlags"; usize);
        let text = if flags & OPTION != 0 {
            send!(event, "charactersIgnoringModifiers")
        } else {
            send!(event, "characters")
        };
        let down = send!(event, "type"; usize) == KEY_DOWN;
        let repeated = send!(event, "isARepeat"; bool);
        // Arrows and function keys have codes in the private area.
        let mut text: Vec<u16> = units(text).into_iter().filter(|u| !(0xe000..0xf900).contains(u)).collect();
        if flags & COMMAND != 0 && down && matches!(text[..], [q] if q == u16::from(b'q')) {
            return report(this, Event::Close);
        }
        match key.code {
            0x0d => text = vec![0x0d], // the keypad types something else
            0x09 => text = vec![0x09], // so does Shift+Tab
            0x08 => text = vec![0x08],
            0x2e => text.clear(), // Delete types nothing
            _ => {}
        }
        report(this, Event::Key { key, down, repeated, text: Some(text) });
    }
}
/// Shift, Control, Alt and the like only report that something has changed.
extern "C" fn on_modifiers(this: Id, _: Sel, event: Id) {
    unsafe {
        let code = send!(event, "keyCode"; u16);
        let flags = send!(event, "modifierFlags"; usize);
        let Some(key) = keys::from_mac(code) else { return };
        let bit = match code {
            56 => 0x2,
            60 => 0x4,
            59 => 0x1,
            62 => 0x2000,
            58 => 0x20,
            61 => 0x40,
            55 => 0x8,
            54 => 0x10,
            57 => {
                // Caps Lock is a press and a release on Windows each time.
                report(this, Event::Key { key, down: true, repeated: false, text: None });
                return report(this, Event::Key { key, down: false, repeated: false, text: None });
            }
            _ => return,
        };
        report(this, Event::Key { key, down: flags & bit != 0, repeated: false, text: None });
    }
}
extern "C" fn on_leave(this: Id, _: Sel, _: Id) {
    report(this, Event::Leave);
}
extern "C" fn on_mouse(this: Id, _: Sel, event: Id) {
    unsafe {
        let cursor = CURSOR.load(SeqCst) as Id;
        // Setting it again for each movement would only give macOS more to do.
        if !cursor.is_null() && send!(class(c"NSCursor"), "currentCursor") != cursor {
            send!(cursor, "set"; ());
        }
        let (x, y) = pixel_at(CGEventGetLocation(send!(event, "CGEvent"; *const c_void)));
        let button = |down: bool, button: Button| Event::Button { x, y, button, down };
        let event = match send!(event, "type"; usize) {
            1 => button(true, Button::Left),
            2 => button(false, Button::Left),
            3 => button(true, Button::Right),
            4 => button(false, Button::Right),
            kind @ (25 | 26) => match send!(event, "buttonNumber"; isize) {
                2 => button(kind == 25, Button::Middle),
                3 => button(kind == 25, Button::X1),
                _ => button(kind == 25, Button::X2),
            },
            22 => {
                // A step of a wheel is 120 units on Windows. Trackpads report points instead.
                let precise = send!(event, "hasPreciseScrollingDeltas"; bool);
                let unit = if precise { 120.0 / 40.0 } else { 120.0 };
                let vertical = send!(event, "scrollingDeltaY"; f64) * unit;
                let horizontal = -send!(event, "scrollingDeltaX"; f64) * unit;
                if vertical != 0.0 {
                    report(this, Event::Wheel { x, y, delta: vertical as i32, horizontal: false });
                }
                if horizontal != 0.0 {
                    report(this, Event::Wheel { x, y, delta: horizontal as i32, horizontal: true });
                }
                return;
            }
            8 => Event::Move { x, y, dx: 0.0, dy: 0.0, injected: false },
            _ => {
                let (dx, dy) = (send!(event, "deltaX"; f64), send!(event, "deltaY"; f64));
                Event::Move { x, y, dx, dy, injected: false }
            }
        };
        report(this, event);
    }
}

pub fn key_for(code: u8) -> Key {
    keys::from_windows(code)
}
pub fn key_for_scan(scan: u8, extended: bool) -> Option<Key> {
    keys::from_scan(scan, extended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_tell_density() {
        assert!(tells_density(r#"<ms:dpiAware xmlns:ms="http://example">True/PM</ms:dpiAware>"#));
        assert!(tells_density("<dpiAware>true</dpiAware>"));
        assert!(tells_density("<dpiAwareness>PerMonitorV2, PerMonitor</dpiAwareness>"));
        assert!(!tells_density("<dpiAware>false</dpiAware><dpiAwareness>unaware</dpiAwareness>"));
        assert!(!tells_density("<longPathAware>true</longPathAware>"));
        assert!(!tells_density(""));
    }
    #[test]
    fn fullscreen_needs_a_resizable_window() {
        let screen = Rect::new(0, 0, 100, 100);
        let small = Rect::new(10, 10, 50, 50);
        let popup = Frame { caption: false, resizable: false, minimizable: false, topmost: false };
        assert_eq!(style_for_screen(popup, screen, 0, screen) & STYLE_RESIZABLE, STYLE_RESIZABLE);
        assert_eq!(style_for_screen(popup, small, 0, screen) & STYLE_RESIZABLE, 0);
        assert_eq!(style_for_screen(popup, small, STYLE_RESIZABLE, screen) & STYLE_RESIZABLE, STYLE_RESIZABLE);
        assert_eq!(style_for_screen(popup, small, STYLE_FULL_SCREEN, screen) & STYLE_RESIZABLE, STYLE_RESIZABLE);
        let titled = Frame { caption: true, ..popup };
        assert_eq!(style_for_screen(titled, small, 0, screen) & STYLE_RESIZABLE, 0);
        assert_eq!(style_for_screen(titled, screen, 0, screen) & STYLE_RESIZABLE, 0);
        assert_eq!(level_for(screen, popup, screen), 0);
        let topmost = Frame { topmost: true, ..popup };
        assert_eq!(level_for(small, topmost, screen), 3);
        assert_eq!(level_for(screen, topmost, screen), 0);
    }
    #[test]
    fn full_screen_keeps_the_menu_bar_away() {
        const AUTO_HIDE_MENU_BAR: usize = 1 << 2;
        const HIDE_MENU_BAR: usize = 1 << 3;
        let none = std::ptr::null_mut();
        let options = full_screen_options(none, std::ptr::null(), none, 1 << 10 | AUTO_HIDE_MENU_BAR);
        assert_eq!(options & (AUTO_HIDE_MENU_BAR | HIDE_MENU_BAR), HIDE_MENU_BAR);
    }
    #[test]
    fn option_command_1_shows_numbers() {
        const DOWN: usize = 10;
        const UP: usize = 11;
        const OPTION_COMMAND: usize = 1 << 19 | 1 << 20;
        let press = |kind: usize, repeated: bool| unsafe {
            let event = send!(class(c"NSEvent"),
                "keyEventWithType:location:modifierFlags:timestamp:windowNumber:context:characters:charactersIgnoringModifiers:isARepeat:keyCode:",
                kind => usize, CgPoint { x: 0.0, y: 0.0 } => CgPoint, OPTION_COMMAND => usize, 0.0 => f64, 0 => isize,
                std::ptr::null_mut() => Id, string("¡") => Id, string("1") => Id, repeated => bool, 18 => u16);
            assert!(!event.is_null());
            on_key(std::ptr::null_mut(), std::ptr::null(), event);
        };
        press(DOWN, false);
        press(DOWN, true);
        press(UP, false);
        // It was there, so that this takes it away.
        assert!(!gunnlod::toggle_hud());
    }
}
