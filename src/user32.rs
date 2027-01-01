//! Windows (user32.dll): classes, the window tree, positions and painting.
//!
//! A top-level window is a macOS window without any controls of its own. Its child windows
//! only exist here, and draw into the surface of the top-level one.
//!
//! One lock guards all windows and message queues. The main thread takes it to deliver
//! input, so it must never be held while waiting for that thread (`on_main_sync` in
//! `cocoa`) or while the program's code runs.
//!
//! Not supported: drawing menus, dialogs from resources, the standard controls, hooks, and custom
//! title bars. The title bar of macOS is the only frame that windows have.
#![allow(non_snake_case)]
mod clipboard;
mod controls;
mod cursors;
mod dialogs;
pub mod direct_input;
pub mod graphics;
pub mod input;
mod menus;
pub mod messages;
mod more;
pub use more::STATION;
pub mod paint;
mod pointer;
pub mod procedure;
pub mod system;

use narrow::types::lend;
use crate::cocoa::{self, Frame, Native};
use crate::gdi32::bitmap::{Bitmap, Copy};
pub use crate::gdi32::region::{Rect, Region};
use crate::kernel32::{fail, str_a, str_w, Bool};
use crate::modules::{api, Handle};
use crate::thread;
use messages::Queue;
pub use paint::{layout, present_all, Layout, Surface};
use procedure::send;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

pub type Hwnd = usize;
pub type Point = (i32, i32);

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_CANNOT_FIND_WND_CLASS: u32 = 1407;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;
const ERROR_CLASS_HAS_WINDOWS: u32 = 1412;
const ERROR_INVALID_INDEX: u32 = 1413;

const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_MINIMIZE: u32 = 0x2000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_MAXIMIZE: u32 = 0x0100_0000;
const WS_CAPTION: u32 = 0x00c0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_EX_NOPARENTNOTIFY: u32 = 4;
const WS_EX_TOPMOST: u32 = 8;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

const CS_VREDRAW: u32 = 1;
const CS_HREDRAW: u32 = 2;
const CS_DBLCLKS: u32 = 8;

const HWND_TOP: Hwnd = 0;
const HWND_BOTTOM: Hwnd = 1;
const HWND_TOPMOST: Hwnd = -1isize as usize;
const HWND_NOTOPMOST: Hwnd = -2isize as usize;
const HWND_MESSAGE: Hwnd = -3isize as usize;
const DESKTOP: Hwnd = 0x1_0010;
const FIRST_WINDOW: Hwnd = 0x2_0010;

const SWP_NOSIZE: u32 = 1;
const SWP_NOMOVE: u32 = 2;
const SWP_NOZORDER: u32 = 4;
const SWP_NOREDRAW: u32 = 8;
const SWP_NOACTIVATE: u32 = 0x10;
const SWP_FRAMECHANGED: u32 = 0x20;
const SWP_SHOWWINDOW: u32 = 0x40;
const SWP_HIDEWINDOW: u32 = 0x80;
const SWP_NOSENDCHANGING: u32 = 0x400;
/// Not documented, but part of what WM_WINDOWPOSCHANGED tells.
const SWP_NOCLIENTSIZE: u32 = 0x800;
const SWP_NOCLIENTMOVE: u32 = 0x1000;
const SWP_STATECHANGED: u32 = 0x8000;

const WM_CREATE: u32 = 0x01;
const WM_DESTROY: u32 = 0x02;
const WM_MOVE: u32 = 0x03;
const WM_SIZE: u32 = 0x05;
const WM_ACTIVATE: u32 = 0x06;
const WM_SETFOCUS: u32 = 0x07;
const WM_KILLFOCUS: u32 = 0x08;
const WM_ENABLE: u32 = 0x0a;
const WM_SETTEXT: u32 = 0x0c;
const WM_GETTEXT: u32 = 0x0d;
const WM_GETTEXTLENGTH: u32 = 0x0e;
const WM_SHOWWINDOW: u32 = 0x18;
const WM_ACTIVATEAPP: u32 = 0x1c;
const WM_GETMINMAXINFO: u32 = 0x24;
const WM_WINDOWPOSCHANGING: u32 = 0x46;
const WM_WINDOWPOSCHANGED: u32 = 0x47;
const WM_STYLECHANGING: u32 = 0x7c;
const WM_STYLECHANGED: u32 = 0x7d;
const WM_NCCREATE: u32 = 0x81;
const WM_NCDESTROY: u32 = 0x82;
const WM_NCACTIVATE: u32 = 0x86;
const WM_PARENTNOTIFY: u32 = 0x210;
const WM_CAPTURECHANGED: u32 = 0x215;

pub fn lookup(name: &str) -> Option<usize> {
    lookup_windows(name)
        .or_else(|| messages::lookup(name))
        .or_else(|| procedure::lookup(name))
        .or_else(|| paint::lookup(name))
        .or_else(|| input::lookup(name))
        .or_else(|| menus::lookup(name))
        .or_else(|| system::lookup(name))
        .or_else(|| clipboard::lookup(name))
        .or_else(|| pointer::lookup(name))
        .or_else(|| dialogs::lookup(name))
        .or_else(|| more::lookup(name).or_else(|| cursors::lookup(name)))
}
/// The functions of shcore.dll.
pub fn lookup_shcore(name: &str) -> Option<usize> {
    system::lookup_shcore(name)
}
api! { lookup_windows:
    RegisterClassA RegisterClassW RegisterClassExA RegisterClassExW UnregisterClassA UnregisterClassW
    GetClassInfoA GetClassInfoW GetClassInfoExA GetClassInfoExW GetClassNameA GetClassNameW RealGetWindowClassW
    GetClassLongA GetClassLongW GetClassLongPtrA GetClassLongPtrW
    SetClassLongA SetClassLongW SetClassLongPtrA SetClassLongPtrW
    CreateWindowExA CreateWindowExW DestroyWindow IsWindow IsWindowVisible IsWindowEnabled IsWindowUnicode EnableWindow
    ShowWindow ShowWindowAsync CloseWindow OpenIcon IsIconic IsZoomed BringWindowToTop
    SetWindowPos MoveWindow BeginDeferWindowPos DeferWindowPos EndDeferWindowPos
    GetWindowRect GetClientRect GetWindowPlacement SetWindowPlacement AdjustWindowRect AdjustWindowRectEx
    AdjustWindowRectExForDpi ClientToScreen ScreenToClient MapWindowPoints
    GetWindowLongA GetWindowLongW GetWindowLongPtrA GetWindowLongPtrW
    SetWindowLongA SetWindowLongW SetWindowLongPtrA SetWindowLongPtrW
    GetPropA GetPropW SetPropA SetPropW RemovePropA RemovePropW
    GetParent SetParent GetAncestor GetWindow GetTopWindow IsChild GetDesktopWindow GetShellWindow
    EnumWindows EnumChildWindows EnumThreadWindows FindWindowA FindWindowW FindWindowExA FindWindowExW
    WindowFromPoint ChildWindowFromPoint GetWindowThreadProcessId GetDlgItem GetDlgCtrlID
    SetForegroundWindow GetForegroundWindow SetActiveWindow GetActiveWindow SetFocus GetFocus
    SetWindowRgn SetLayeredWindowAttributes GetLayeredWindowAttributes FlashWindow FlashWindowEx AllowSetForegroundWindow
}

struct Class {
    name: String,
    procedure: usize,
    unicode: bool,
    style: u32,
    instance: usize,
    icon: usize,
    small_icon: usize,
    cursor: usize,
    brush: usize,
    menu: usize,
    extra: Vec<u8>,
    window_extra: usize,
}

struct Window {
    thread: u32,
    /// The atom of its class.
    class: u16,
    procedure: usize,
    unicode: bool,
    instance: usize,
    style: u32,
    ex_style: u32,
    id: usize,
    user_data: usize,
    extra: Vec<u8>,
    text: Vec<u16>,
    props: HashMap<String, usize>,
    /// The window it is inside of. 0 for top-level windows.
    parent: Hwnd,
    /// For top-level windows: another one that it belongs to.
    owner: Hwnd,
    /// From front to back.
    children: Vec<Hwnd>,
    /// On the screen for top-level windows, else in the client area of the parent.
    rect: Rect,
    /// The rectangle to go back to after being minimized or maximized.
    restored: Rect,
    /// Whether there is a title bar. A new style only counts after SWP_FRAMECHANGED.
    caption: bool,
    message_only: bool,
    native: Option<Native>,
    /// The client area on the screen, as macOS last reported it.
    reported: Option<Rect>,
    surface: Option<Arc<Surface>>,
    /// The last arguments of SetLayeredWindowAttributes: a colour, the opacity and flags.
    layered: Option<(u32, u8, u32)>,
    update: Region,
    erase: bool,
    being_destroyed: bool,
}

impl Window {
    /// The client area in the same coordinates as `rect`.
    fn client(&self) -> Rect {
        let top = if self.caption { self.rect.top + cocoa::caption_height() } else { self.rect.top };
        if self.style & WS_MINIMIZE != 0 {
            return Rect::new(self.rect.left, top, self.rect.left, top);
        }
        Rect::new(self.rect.left, top.min(self.rect.bottom), self.rect.right, self.rect.bottom)
    }
    fn is_visible(&self) -> bool {
        self.style & WS_VISIBLE != 0
    }
    fn frame(&self) -> Frame {
        Frame {
            caption: self.caption,
            resizable: self.style & WS_THICKFRAME != 0,
            minimizable: self.style & WS_MINIMIZEBOX != 0,
            topmost: self.ex_style & WS_EX_TOPMOST != 0,
        }
    }
}
fn has_caption(style: u32) -> bool {
    style & WS_CAPTION == WS_CAPTION && style & WS_CHILD == 0
}

#[derive(Default)]
struct State {
    windows: HashMap<Hwnd, Window>,
    created: usize,
    /// Top-level windows from front to back.
    order: Vec<Hwnd>,
    classes: HashMap<u16, Class>,
    classes_created: u16,
    queues: HashMap<u32, Queue>,
    /// The active window if this process is in front, else 0.
    foreground: Hwnd,
    input: input::Shared,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let mut state = State::default();
    controls::register_builtins(&mut state);
    Mutex::new(state)
});
/// Changes whenever a device context may have to look at its window again.
static LAYOUT_VERSION: AtomicUsize = AtomicUsize::new(0);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap()
}
pub fn layout_version() -> usize {
    LAYOUT_VERSION.load(SeqCst)
}
fn layout_changed() {
    LAYOUT_VERSION.fetch_add(1, SeqCst);
}

impl State {
    fn get(&self, hwnd: Hwnd) -> Option<&Window> {
        self.windows.get(&hwnd).or_else(|| fail(ERROR_INVALID_WINDOW_HANDLE, None))
    }
    fn get_mut(&mut self, hwnd: Hwnd) -> Option<&mut Window> {
        self.windows.get_mut(&hwnd).or_else(|| fail(ERROR_INVALID_WINDOW_HANDLE, None))
    }
    /// The window and those it is inside of, from the inside out.
    fn chain(&self, hwnd: Hwnd) -> impl Iterator<Item = (Hwnd, &Window)> {
        let mut next = hwnd;
        std::iter::from_fn(move || {
            let found = self.windows.get(&next)?;
            Some((std::mem::replace(&mut next, found.parent), found))
        })
    }
    fn root(&self, hwnd: Hwnd) -> Hwnd {
        self.chain(hwnd).last().map_or(0, |(h, _)| h)
    }
    /// Whether a window and all around it are shown.
    fn is_shown(&self, hwnd: Hwnd) -> bool {
        self.windows.contains_key(&hwnd) && self.chain(hwnd).all(|(_, w)| w.is_visible())
    }
    /// The client area on the screen.
    fn client_on_screen(&self, hwnd: Hwnd) -> Rect {
        let mut chain = self.chain(hwnd);
        let Some((_, w)) = chain.next() else { return cocoa::screen() };
        chain.fold(w.client(), |r, (_, w)| r.offset(w.client().left, w.client().top))
    }
    fn on_screen(&self, hwnd: Hwnd) -> Rect {
        let Some(w) = self.windows.get(&hwnd) else { return cocoa::screen() };
        let (client, outer) = (w.client(), w.rect);
        let on_screen = self.client_on_screen(hwnd);
        outer.offset(on_screen.left - client.left, on_screen.top - client.top)
    }
    fn siblings(&mut self, hwnd: Hwnd) -> &mut Vec<Hwnd> {
        let parent = self.windows.get(&hwnd).map_or(0, |w| w.parent);
        match self.windows.get_mut(&parent) {
            Some(parent) => &mut parent.children,
            None => &mut self.order,
        }
    }
    /// A window and everything inside, outer windows first.
    fn tree(&self, hwnd: Hwnd) -> Vec<Hwnd> {
        let mut list = vec![hwnd];
        let mut i = 0;
        while let Some(h) = list.get(i) {
            list.extend(self.windows.get(h).iter().flat_map(|w| &w.children));
            i += 1;
        }
        list
    }
    fn class_of(&self, w: &Window) -> &Class {
        &self.classes[&w.class]
    }
}
fn is_own(hwnd: Hwnd) -> bool {
    state().windows.get(&hwnd).is_some_and(|w| w.thread == thread::current_id())
}

// --- Classes ---

#[repr(C)]
struct WndClass {
    style: u32,
    procedure: usize,
    class_extra: i32,
    window_extra: i32,
    instance: usize,
    icon: usize,
    cursor: usize,
    brush: usize,
    menu: usize,
    name: usize,
}
narrow::shape!(WndClass { style: u32, procedure: usize, class_extra: i32, window_extra: i32, instance: usize, icon: usize,
    cursor: usize, brush: usize, menu: usize, name: usize });
/// WNDCLASSEX
#[repr(C)]
struct WndClassEx {
    size: u32,
    style: u32,
    procedure: usize,
    class_extra: i32,
    window_extra: i32,
    instance: usize,
    icon: usize,
    cursor: usize,
    brush: usize,
    menu: usize,
    name: usize,
    small_icon: usize,
}
narrow::sized_shape!(WndClassEx { size: u32, style: u32, procedure: usize, class_extra: i32, window_extra: i32, instance: usize,
    icon: usize, cursor: usize, brush: usize, menu: usize, name: usize, small_icon: usize });

/// A string of the program in the form that it uses.
unsafe fn string(p: usize, unicode: bool) -> String {
    match (p, unicode) {
        (0, _) => String::new(),
        (_, true) => str_w(p as *const u16),
        (_, false) => str_a(p as *const i8),
    }
}
/// The atom of a class, given by its name or already as an atom.
unsafe fn find_class(state: &State, name: usize, unicode: bool) -> Option<u16> {
    if name < 0x1_0000 {
        return state.classes.contains_key(&(name as u16)).then_some(name as u16);
    }
    let name = string(name, unicode);
    state.classes.iter().find(|(_, c)| c.name.eq_ignore_ascii_case(&name)).map(|(atom, _)| *atom)
}
unsafe fn register(c: &WndClass, small_icon: usize, unicode: bool) -> u16 {
    const FIRST_ATOM: u16 = 0xc000;
    let mut state = state();
    if c.name < 0x1_0000 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if find_class(&state, c.name, unicode).is_some() {
        return fail(ERROR_CLASS_ALREADY_EXISTS, 0);
    }
    let atom = FIRST_ATOM + state.classes_created;
    state.classes_created += 1;
    let class = Class {
        name: string(c.name, unicode),
        procedure: c.procedure,
        unicode,
        style: c.style,
        instance: c.instance,
        icon: c.icon,
        small_icon,
        cursor: c.cursor,
        brush: c.brush,
        menu: c.menu,
        extra: vec![0; c.class_extra.max(0) as usize],
        window_extra: c.window_extra.max(0) as usize,
    };
    state.classes.insert(atom, class);
    atom
}
unsafe fn register_ex(c: &WndClassEx, unicode: bool) -> u16 {
    let class = WndClass {
        style: c.style, procedure: c.procedure, class_extra: c.class_extra, window_extra: c.window_extra,
        instance: c.instance, icon: c.icon, cursor: c.cursor, brush: c.brush, menu: c.menu, name: c.name,
    };
    register(&class, c.small_icon, unicode)
}
unsafe extern "win64" fn RegisterClassA(c: *const WndClass) -> u16 {
    register(&*c, 0, false)
}
unsafe extern "win64" fn RegisterClassW(c: *const WndClass) -> u16 {
    register(&*c, 0, true)
}
unsafe extern "win64" fn RegisterClassExA(c: *const WndClassEx) -> u16 {
    register_ex(&*c, false)
}
unsafe extern "win64" fn RegisterClassExW(c: *const WndClassEx) -> u16 {
    register_ex(&*c, true)
}
unsafe fn unregister(name: usize, unicode: bool) -> Bool {
    let mut state = state();
    let Some(atom) = find_class(&state, name, unicode) else { return fail(ERROR_CLASS_DOES_NOT_EXIST, 0) };
    if state.windows.values().any(|w| w.class == atom) {
        return fail(ERROR_CLASS_HAS_WINDOWS, 0);
    }
    state.classes.remove(&atom);
    1
}
unsafe extern "win64" fn UnregisterClassA(name: usize, _instance: usize) -> Bool {
    unregister(name, false)
}
unsafe extern "win64" fn UnregisterClassW(name: usize, _instance: usize) -> Bool {
    unregister(name, true)
}
unsafe fn class_info(name: usize, unicode: bool, give: impl FnOnce(WndClassEx)) -> Bool {
    let state = state();
    let Some(atom) = find_class(&state, name, unicode) else { return fail(ERROR_CLASS_DOES_NOT_EXIST, 0) };
    let c = &state.classes[&atom];
    give(WndClassEx {
        size: 0, style: c.style, procedure: c.procedure, class_extra: c.extra.len() as i32, window_extra: c.window_extra as i32,
        instance: c.instance, icon: c.icon, cursor: c.cursor, brush: c.brush, menu: c.menu, name, small_icon: c.small_icon,
    });
    atom.into()
}
unsafe fn class_info_plain(name: usize, unicode: bool, out: *mut WndClass) -> Bool {
    class_info(name, unicode, |c| {
        *out = WndClass {
            style: c.style, procedure: c.procedure, class_extra: c.class_extra, window_extra: c.window_extra,
            instance: c.instance, icon: c.icon, cursor: c.cursor, brush: c.brush, menu: c.menu, name: c.name,
        }
    })
}
unsafe fn class_info_ex(name: usize, unicode: bool, out: *mut WndClassEx) -> Bool {
    class_info(name, unicode, |c| *out = WndClassEx { size: (*out).size, ..c })
}
unsafe extern "win64" fn GetClassInfoA(_instance: usize, name: usize, out: *mut WndClass) -> Bool {
    class_info_plain(name, false, out)
}
unsafe extern "win64" fn GetClassInfoW(_instance: usize, name: usize, out: *mut WndClass) -> Bool {
    class_info_plain(name, true, out)
}
unsafe extern "win64" fn GetClassInfoExA(_instance: usize, name: usize, out: *mut WndClassEx) -> Bool {
    class_info_ex(name, false, out)
}
unsafe extern "win64" fn GetClassInfoExW(_instance: usize, name: usize, out: *mut WndClassEx) -> Bool {
    class_info_ex(name, true, out)
}
/// Copies text with a NUL, cut off if necessary. Returns the length without the NUL.
unsafe fn give_text<T: std::marker::Copy + Default>(text: &[T], out: *mut T, room: i32) -> i32 {
    if room <= 0 || out.is_null() {
        return 0;
    }
    let len = text.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
    *out.add(len) = T::default();
    len as i32
}
fn class_name(hwnd: Hwnd) -> String {
    let state = state();
    state.get(hwnd).map_or(String::new(), |w| state.class_of(w).name.clone())
}
pub unsafe extern "win64" fn GetClassNameA(hwnd: Hwnd, out: *mut u8, room: i32) -> i32 {
    give_text(class_name(hwnd).as_bytes(), out, room)
}
unsafe extern "win64" fn GetClassNameW(hwnd: Hwnd, out: *mut u16, room: i32) -> i32 {
    give_text(&class_name(hwnd).encode_utf16().collect::<Vec<_>>(), out, room)
}
unsafe extern "win64" fn RealGetWindowClassW(hwnd: Hwnd, out: *mut u16, room: u32) -> u32 {
    GetClassNameW(hwnd, out, room as i32) as u32
}

/// Reads or replaces a value in the extra memory of a class or a window.
fn extra_value(extra: &mut [u8], index: i32, size: usize, new: Option<usize>) -> usize {
    let slot = usize::try_from(index).ok().and_then(|i| extra.get_mut(i..i + size));
    let Some(slot) = slot else { return fail(ERROR_INVALID_INDEX, 0) };
    let mut old = [0; 8];
    old[..size].copy_from_slice(slot);
    if let Some(new) = new {
        slot.copy_from_slice(&new.to_le_bytes()[..size]);
    }
    usize::from_le_bytes(old)
}
fn class_long(hwnd: Hwnd, index: i32, size: usize, new: Option<usize>) -> usize {
    let mut state = state();
    let Some(atom) = state.get(hwnd).map(|w| w.class) else { return 0 };
    let c = state.classes.get_mut(&atom).unwrap();
    let field = match index {
        -8 => &mut c.menu,
        -10 => &mut c.brush,
        -12 => &mut c.cursor,
        -14 => &mut c.icon,
        -16 => &mut c.instance,
        -24 => &mut c.procedure,
        -34 => &mut c.small_icon,
        -26 => {
            let old = c.style;
            c.style = new.map_or(old, |v| v as u32);
            return old as usize;
        }
        -18 => return c.window_extra,
        -20 => return c.extra.len(),
        -32 => return atom.into(),
        _ => return extra_value(&mut c.extra, index, size, new),
    };
    let old = *field;
    *field = new.unwrap_or(old);
    old
}
macro_rules! class_longs {
    ($($get:ident $set:ident $t:ty;)*) => { $(
        unsafe extern "win64" fn $get(hwnd: Hwnd, index: i32) -> $t {
            class_long(hwnd, index, size_of::<$t>(), None) as $t
        }
        unsafe extern "win64" fn $set(hwnd: Hwnd, index: i32, new: $t) -> $t {
            class_long(hwnd, index, size_of::<$t>(), Some(new as usize)) as $t
        }
    )* };
}
// parameters: 2 GetClassLongA GetClassLongW GetClassLongPtrA GetClassLongPtrW
// parameters: 3 SetClassLongA SetClassLongW SetClassLongPtrA SetClassLongPtrW
class_longs! {
    GetClassLongA SetClassLongA u32;
    GetClassLongW SetClassLongW u32;
    GetClassLongPtrA SetClassLongPtrA usize;
    GetClassLongPtrW SetClassLongPtrW usize;
}

// --- Creating and destroying ---

#[repr(C)]
struct CreateStruct {
    parameter: usize,
    instance: usize,
    menu: usize,
    parent: Hwnd,
    height: i32,
    width: i32,
    y: i32,
    x: i32,
    style: u32,
    name: usize,
    class: usize,
    ex_style: u32,
}
narrow::shape!(CreateStruct { parameter: usize, instance: usize, menu: usize, parent: Hwnd, height: i32, width: i32,
    y: i32, x: i32, style: u32, name: usize, class: usize, ex_style: u32 });
#[repr(C)]
struct MinMaxInfo {
    reserved: Point,
    max_size: Point,
    max_position: Point,
    min_track: Point,
    max_track: Point,
}

fn default_place(created: usize) -> Rect {
    let screen = cocoa::screen();
    let step = (created % 10) as i32 * 26;
    let (x, y) = (60 + step, 60 + step);
    Rect::new(x, y, x + screen.width() * 2 / 3, y + screen.height() * 2 / 3)
}

unsafe fn create(mut c: CreateStruct, unicode: bool) -> Hwnd {
    const CW_USEDEFAULT: i32 = i32::MIN;
    cocoa::caption_height(); // must be known before the lock is taken
    let message_only = c.parent == HWND_MESSAGE;
    if c.style & (WS_CHILD | WS_POPUP) == 0 {
        c.style |= WS_CAPTION;
    }
    let is_child = c.style & (WS_CHILD | WS_POPUP) == WS_CHILD && !message_only;
    let given_parent = if message_only || c.parent == DESKTOP { 0 } else { c.parent };

    let hwnd = {
        let mut state = state();
        let Some(atom) = find_class(&state, c.class, unicode) else { return fail(ERROR_CANNOT_FIND_WND_CLASS, 0) };
        if given_parent != 0 && !state.windows.contains_key(&given_parent) || is_child && given_parent == 0 {
            return fail(ERROR_INVALID_WINDOW_HANDLE, 0);
        }
        let place = default_place(state.created);
        if is_child || c.style & WS_POPUP != 0 {
            for value in [&mut c.x, &mut c.y, &mut c.width, &mut c.height] {
                *value = if *value == CW_USEDEFAULT { 0 } else { *value };
            }
        } else {
            if c.x == CW_USEDEFAULT {
                (c.x, c.y) = (place.left, place.top);
            }
            if c.width == CW_USEDEFAULT {
                (c.width, c.height) = (place.width(), place.height());
            }
        }
        let hwnd = FIRST_WINDOW + state.created * 2;
        state.created += 1;
        let class = &state.classes[&atom];
        let rect = Rect::new(c.x, c.y, c.x.saturating_add(c.width.max(0)), c.y.saturating_add(c.height.max(0)));
        let window = Window {
            thread: thread::current_id(),
            class: atom,
            procedure: class.procedure,
            unicode: class.unicode,
            instance: c.instance,
            style: c.style & !(WS_VISIBLE | WS_MINIMIZE | WS_MAXIMIZE),
            ex_style: c.ex_style,
            id: if is_child { c.menu } else { 0 },
            user_data: 0,
            extra: vec![0; class.window_extra],
            text: string(c.name, unicode).encode_utf16().collect(),
            props: HashMap::new(),
            parent: if is_child { given_parent } else { 0 },
            owner: if is_child { 0 } else { state.root(given_parent) },
            children: Vec::new(),
            rect,
            restored: rect,
            caption: has_caption(c.style),
            message_only,
            native: None,
            reported: None,
            surface: None,
            layered: None,
            update: Region::default(),
            erase: false,
            being_destroyed: false,
        };
        state.windows.insert(hwnd, window);
        if !message_only {
            // Child windows are created behind their siblings, top-level ones in front.
            let siblings = state.siblings(hwnd);
            if is_child { siblings.push(hwnd) } else { siblings.insert(0, hwnd) }
        }
        messages::own_queue(&mut state);
        layout_changed();
        hwnd
    };
    if !is_child {
        menus::give_to_window(hwnd, c.menu);
    }

    if !dialogs::cbt_create(hwnd, &mut c) {
        let mut state = state();
        state.siblings(hwnd).retain(|other| *other != hwnd);
        state.windows.remove(&hwnd);
        layout_changed();
        return 0;
    }
    if let Some(w) = state().windows.get_mut(&hwnd) {
        let rect = Rect::new(c.x, c.y, c.x.saturating_add(c.width.max(0)), c.y.saturating_add(c.height.max(0)));
        w.rect = rect;
        w.restored = rect;
    }
    if c.style & (WS_THICKFRAME | WS_CAPTION) != 0 && !is_child {
        let screen = cocoa::screen();
        let size = (screen.width(), screen.height());
        let mut info =
            MinMaxInfo { reserved: (0, 0), max_size: size, max_position: (0, 0), min_track: (136, 39), max_track: size };
        send(hwnd, WM_GETMINMAXINFO, 0, &mut info as *mut _ as isize, unicode);
    }
    if lend(&mut c, |l| send(hwnd, WM_NCCREATE, 0, l as isize, unicode)) == 0 {
        destroy(hwnd);
        return 0;
    }
    if !is_child && !message_only {
        let made = state().windows.get(&hwnd).map(|w| (w.client(), w.frame(), String::from_utf16_lossy(&w.text)));
        let Some((client, frame, title)) = made else { return 0 };
        let native = cocoa::create(hwnd, client, frame, title);
        if let Some(w) = state().windows.get_mut(&hwnd) {
            w.native = Some(native);
        }
        paint::fit_surface(hwnd);
    }
    if lend(&mut c, |l| send(hwnd, WM_CREATE, 0, l as isize, unicode)) == -1 {
        destroy(hwnd);
        return 0;
    }
    let Some(client) = state().windows.get(&hwnd).map(|w| w.client()) else { return 0 };
    if !message_only {
        send(hwnd, WM_SIZE, 0, pack(client.width(), client.height()), true);
        send(hwnd, WM_MOVE, 0, pack(client.left, client.top), true);
    }
    if is_child {
        notify_parent(hwnd, WM_CREATE);
    }
    if c.style & WS_VISIBLE != 0 {
        const SW_MAXIMIZE: i32 = 3;
        const SW_SHOW: i32 = 5;
        const SW_SHOWNOACTIVATE: i32 = 4;
        const SW_MINIMIZE: i32 = 6;
        show(hwnd, match c.style {
            s if s & WS_MAXIMIZE != 0 => SW_MAXIMIZE,
            s if s & WS_MINIMIZE != 0 => SW_MINIMIZE,
            _ if c.ex_style & WS_EX_NOACTIVATE != 0 => SW_SHOWNOACTIVATE,
            _ => SW_SHOW,
        });
    }
    if state().windows.contains_key(&hwnd) { hwnd } else { 0 }
}
/// Two 16-bit numbers in one parameter.
fn pack(low: i32, high: i32) -> isize {
    (low as u16 as u32 | (high as u16 as u32) << 16) as isize
}
fn notify_parent(hwnd: Hwnd, what: u32) {
    let found = {
        let state = state();
        let Some(w) = state.windows.get(&hwnd) else { return };
        (w.parent != 0 && w.ex_style & WS_EX_NOPARENTNOTIFY == 0).then_some((w.parent, w.id))
    };
    if let Some((parent, id)) = found {
        send(parent, WM_PARENTNOTIFY, what as usize | (id & 0xffff) << 16, hwnd as isize, true);
    }
}
macro_rules! create_window {
    ($name:ident, $unicode:literal) => {
        unsafe extern "win64" fn $name(
            ex_style: u32, class: usize, name: usize, style: u32, x: i32, y: i32, width: i32, height: i32, parent: Hwnd,
            menu: usize, instance: usize, parameter: usize,
        ) -> Hwnd {
            let c = CreateStruct { parameter, instance, menu, parent, height, width, y, x, style, name, class, ex_style };
            create(c, $unicode)
        }
    };
}
// parameters: 12 CreateWindowExA CreateWindowExW
create_window!(CreateWindowExA, false);
create_window!(CreateWindowExW, true);

/// Destroys a window of the current thread with everything inside and all windows it owns.
fn destroy(hwnd: Hwnd) {
    let owned: Vec<Hwnd> = {
        let mut state = state();
        let Some(w) = state.windows.get_mut(&hwnd) else { return };
        if std::mem::replace(&mut w.being_destroyed, true) {
            return;
        }
        state.windows.iter().filter(|(_, w)| w.owner == hwnd).map(|(h, _)| *h).collect()
    };
    owned.into_iter().filter(|h| is_own(*h)).for_each(destroy);
    dialogs::cbt_destroy(hwnd);
    notify_parent(hwnd, WM_DESTROY);
    if state().windows.get(&hwnd).is_some_and(|w| w.is_visible()) {
        set_position(hwnd, 0, Rect::default(), KEEP_PLACE | SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOSENDCHANGING, false);
    }
    leave(hwnd);

    let tree = state().tree(hwnd);
    for h in &tree {
        send(*h, WM_DESTROY, 0, 0, true);
    }
    for h in tree.iter().rev() {
        send(*h, WM_NCDESTROY, 0, 0, true);
        let native = {
            let mut state = state();
            state.siblings(*h).retain(|other| other != h);
            messages::forget_window(&mut state, *h);
            layout_changed();
            state.windows.remove(h).and_then(|w| w.native)
        };
        menus::window_is_gone(*h);
        if let Some(native) = native {
            cocoa::destroy(native);
        }
    }
}
/// Moves the activation, the focus and the capture away from a window that disappears.
fn leave(hwnd: Hwnd) {
    let (was_active, had_focus, next) = {
        let mut state = state();
        let thread = thread::current_id();
        let inside = |h: Hwnd| h != 0 && state.chain(h).any(|(h, _)| h == hwnd);
        let Some(queue) = state.queues.get(&thread) else { return };
        let (active, focus, captured) = (queue.active == hwnd, inside(queue.focus), inside(queue.capture));
        let owner = state.windows.get(&hwnd).map_or(0, |w| w.owner);
        let usable = |h: &&Hwnd| {
            **h != hwnd
                && state.windows.get(h).is_some_and(|w| {
                    w.thread == thread && w.is_visible() && w.style & (WS_DISABLED | WS_MINIMIZE) == 0
                        && w.ex_style & WS_EX_NOACTIVATE == 0
                })
        };
        let next = [owner].iter().chain(&state.order).find(usable).copied();
        if captured {
            state.queues.get_mut(&thread).unwrap().capture = 0;
            state.input.set_captured(false);
        }
        (active, focus, next)
    };
    match next {
        Some(next) if was_active => activate(next, false),
        _ if was_active => deactivate(hwnd),
        _ if had_focus => drop(set_focus(0)),
        _ => {}
    }
}
unsafe extern "win64" fn DestroyWindow(hwnd: Hwnd) -> Bool {
    match state().get(hwnd).map(|w| w.thread) {
        None => return 0,
        Some(thread) if thread != thread::current_id() => return fail(ERROR_ACCESS_DENIED, 0),
        _ => {}
    }
    destroy(hwnd);
    1
}
/// Destroys the windows of a thread that ends, without telling them.
pub fn thread_ended() {
    let natives: Vec<Native> = {
        let mut state = state();
        let thread = thread::current_id();
        if !state.queues.contains_key(&thread) {
            return;
        }
        let own: Vec<Hwnd> = state.windows.iter().filter(|(_, w)| w.thread == thread).map(|(h, _)| *h).collect();
        let mut natives = Vec::new();
        for h in own {
            state.siblings(h).retain(|other| *other != h);
            messages::forget_window(&mut state, h);
            natives.extend(state.windows.remove(&h).and_then(|w| w.native));
        }
        messages::remove_queue(&mut state, thread);
        layout_changed();
        natives
    };
    natives.into_iter().for_each(cocoa::destroy);
}

// --- Position, size and visibility ---

#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct WindowPos {
    hwnd: Hwnd,
    after: Hwnd,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    flags: u32,
}
narrow::shape!(WindowPos { hwnd: Hwnd, after: Hwnd, x: i32, y: i32, width: i32, height: i32, flags: u32 });
const KEEP_PLACE: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;

/// Does the work of SetWindowPos. `r` has the new position and size, as far as `flags` do not exclude them.
/// `by_user` means that macOS has already moved its window.
fn set_position(hwnd: Hwnd, after: Hwnd, r: Rect, flags: u32, by_user: bool) -> bool {
    let Some(old) = state().get(hwnd).map(|w| w.rect) else { return false };
    let mut p = WindowPos { hwnd, after, x: r.left, y: r.top, width: r.width(), height: r.height(), flags };
    let keep = |p: &mut WindowPos| {
        if p.flags & SWP_NOMOVE != 0 {
            (p.x, p.y) = (old.left, old.top);
        }
        if p.flags & SWP_NOSIZE != 0 {
            (p.width, p.height) = (old.width(), old.height());
        }
    };
    keep(&mut p);
    if flags & SWP_NOSENDCHANGING == 0 {
        lend(&mut p, |l| send(hwnd, WM_WINDOWPOSCHANGING, 0, l as isize, true));
        keep(&mut p);
    }
    let flags = p.flags;
    let new = Rect::new(p.x, p.y, p.x.saturating_add(p.width.max(0)), p.y.saturating_add(p.height.max(0)));

    let (native, client, frame, shown, hidden, old_client);
    {
        let mut state = state();
        let Some(w) = state.windows.get_mut(&hwnd) else { return false };
        old_client = w.client();
        let was_visible = w.is_visible();
        let exposed = w.rect;
        w.rect = new;
        // A new style counts from the next change of the size on, too.
        if flags & SWP_FRAMECHANGED != 0 || (new.width(), new.height()) != (old.width(), old.height()) {
            w.caption = has_caption(w.style);
        }
        shown = flags & SWP_SHOWWINDOW != 0 && !was_visible;
        hidden = flags & SWP_HIDEWINDOW != 0 && was_visible;
        if shown {
            w.style |= WS_VISIBLE;
        } else if hidden {
            w.style &= !WS_VISIBLE;
        }
        if flags & SWP_NOZORDER == 0 {
            match after {
                HWND_TOPMOST => w.ex_style |= WS_EX_TOPMOST,
                HWND_NOTOPMOST | HWND_BOTTOM => w.ex_style &= !WS_EX_TOPMOST,
                _ => {}
            }
        }
        (native, client, frame) = (w.native, w.client(), w.frame());
        let (parent, message_only) = (w.parent, w.message_only);
        if flags & SWP_NOZORDER == 0 && !message_only {
            let siblings = state.siblings(hwnd);
            siblings.retain(|h| *h != hwnd);
            let at = match after {
                HWND_TOP | HWND_TOPMOST | HWND_NOTOPMOST => 0,
                HWND_BOTTOM => siblings.len(),
                _ => siblings.iter().position(|h| *h == after).map_or(0, |i| i + 1),
            };
            siblings.insert(at, hwnd);
        }
        layout_changed();
        // What was behind a child window has to be painted again.
        let changed = new != exposed || shown || hidden || flags & SWP_NOZORDER == 0;
        if parent != 0 && changed && flags & SWP_NOREDRAW == 0 {
            if was_visible {
                paint::invalidate(&mut state, parent, Some(exposed.into()), true, true);
            }
            if !hidden {
                paint::invalidate(&mut state, hwnd, None, true, true);
            }
        }
        if shown {
            paint::invalidate(&mut state, hwnd, None, true, true);
        }
    }
    let moved = (client.left, client.top) != (old_client.left, old_client.top);
    let sized = (client.width(), client.height()) != (old_client.width(), old_client.height());
    if let Some(native) = native {
        let minimized = state().windows.get(&hwnd).is_some_and(|w| w.style & WS_MINIMIZE != 0);
        let raised = flags & SWP_NOZORDER == 0 && matches!(after, HWND_TOPMOST | HWND_NOTOPMOST);
        let stretched = !by_user && !minimized && graphics::stretch(hwnd);
        if !by_user && !minimized && (moved || sized || raised || stretched || flags & SWP_FRAMECHANGED != 0) {
            cocoa::place(native, client, frame);
        }
        if stretched {
            input::find_cursor();
        }
        if !minimized {
            paint::fit_surface(hwnd);
        }
        if shown || hidden {
            cocoa::show(native, shown, flags & SWP_NOACTIVATE == 0);
        } else if flags & SWP_NOZORDER == 0 && after == HWND_TOP && !by_user {
            cocoa::raise(native);
        }
    }
    if sized && flags & SWP_NOREDRAW == 0 {
        paint::size_changed(hwnd, old_client);
    }

    p.flags = flags;
    for (flag, on) in [
        (SWP_NOMOVE, (new.left, new.top) == (old.left, old.top)),
        (SWP_NOSIZE, (new.width(), new.height()) == (old.width(), old.height())),
        (SWP_NOCLIENTMOVE, !moved),
        (SWP_NOCLIENTSIZE, !sized),
    ] {
        p.flags = if on { p.flags | flag } else { p.flags & !flag };
    }
    let same = moved || sized || shown || hidden || new != old || flags & (SWP_FRAMECHANGED | SWP_STATECHANGED) != 0;
    if same || flags & SWP_NOZORDER == 0 {
        lend(&mut p, |l| send(hwnd, WM_WINDOWPOSCHANGED, 0, l as isize, true));
    }
    if hidden {
        leave(hwnd);
    }
    let visible = state().windows.get(&hwnd).is_some_and(|w| w.is_visible() && w.parent == 0 && !w.message_only);
    if flags & (SWP_NOACTIVATE | SWP_HIDEWINDOW) == 0 && visible {
        activate(hwnd, false);
    }
    true
}

/// The user has moved or resized a window, or macOS has corrected its place.
/// The size of the screen has changed. The windows keep their places in pixels, only maximized ones follow.
fn screen_changed() {
    const WM_DISPLAYCHANGE: u32 = 0x7e;
    const BITS_PER_PIXEL: usize = 32;
    let screen = cocoa::screen();
    let all: Vec<(Hwnd, u32)> = {
        let state = state();
        state.order.iter().filter_map(|h| Some((*h, state.windows.get(h).filter(|w| w.native.is_some())?.style))).collect()
    };
    layout_changed();
    input::screen_changed();
    for (hwnd, style) in all {
        const SAME: u32 = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        if style & (WS_MAXIMIZE | WS_MINIMIZE) == WS_MAXIMIZE {
            set_position(hwnd, 0, largest(style), SAME, false);
        } else {
            set_position(hwnd, 0, Rect::default(), SAME | SWP_NOMOVE | SWP_NOSIZE, false);
        }
        // What macOS has told before was in the old pixels.
        if let Some(w) = state().windows.get_mut(&hwnd) {
            w.reported = None;
        }
        send(hwnd, WM_DISPLAYCHANGE, BITS_PER_PIXEL, (screen.width() | screen.height() << 16) as isize, true);
    }
}
fn moved_by_user(hwnd: Hwnd) {
    let new = {
        let state = state();
        let Some(w) = state.windows.get(&hwnd) else { return };
        let Some(client) = w.reported else { return };
        if cocoa::is_same_place(w.client(), client) || w.style & WS_MINIMIZE != 0 {
            return;
        }
        let caption = w.client().top - w.rect.top;
        Rect::new(client.left, client.top - caption, client.right, client.bottom)
    };
    set_position(hwnd, 0, new, SWP_NOZORDER | SWP_NOACTIVATE, true);
}

unsafe extern "win64" fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> Bool {
    let r = Rect::new(x, y, x.saturating_add(w), y.saturating_add(h));
    // Only top-level windows can be made active.
    set_position(hwnd, after, r, flags & 0x7fff, false) as Bool
}
unsafe extern "win64" fn MoveWindow(hwnd: Hwnd, x: i32, y: i32, w: i32, h: i32, repaint: Bool) -> Bool {
    let redraw = if repaint != 0 { 0 } else { SWP_NOREDRAW };
    SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | redraw)
}
// Deferred moves are done at once. The handle only has to be different from 0.
unsafe extern "win64" fn BeginDeferWindowPos(_n: i32) -> Handle {
    1
}
unsafe extern "win64" fn DeferWindowPos(
    defer: Handle, hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32,
) -> Handle {
    if SetWindowPos(hwnd, after, x, y, w, h, flags) != 0 { defer } else { 0 }
}
unsafe extern "win64" fn EndDeferWindowPos(_defer: Handle) -> Bool {
    1
}

/// Returns whether the window was visible before.
fn show(hwnd: Hwnd, command: i32) -> bool {
    const SIZE_CHANGE: u32 = SWP_FRAMECHANGED | SWP_STATECHANGED | SWP_NOZORDER;
    let Some((was_visible, style, rect, restored, native, parent)) =
        state().get(hwnd).map(|w| (w.is_visible(), w.style, w.rect, w.restored, w.native, w.parent))
    else {
        return false;
    };
    let hide = command == 0;
    if hide && !was_visible {
        return false;
    }
    let (minimize, maximize) = (matches!(command, 2 | 6 | 7 | 11), command == 3);
    let restore = matches!(command, 1 | 4 | 9 | 10) && style & (WS_MINIMIZE | WS_MAXIMIZE) != 0;
    let activates = !matches!(command, 0 | 4 | 6 | 7 | 8 | 11);
    let mut flags = if hide { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW };
    if !activates || parent != 0 {
        flags |= SWP_NOACTIVATE;
    }
    if hide == was_visible {
        send(hwnd, WM_SHOWWINDOW, !hide as usize, 0, true);
    }

    let mut new = rect;
    let set_style = |add: u32, remove: u32| {
        if let Some(w) = state().windows.get_mut(&hwnd) {
            if w.style & (WS_MINIMIZE | WS_MAXIMIZE) == 0 {
                w.restored = w.rect;
            }
            w.style = w.style & !remove | add;
            layout_changed();
        }
    };
    if minimize && style & WS_MINIMIZE == 0 {
        const AWAY: i32 = -32000;
        set_style(WS_MINIMIZE, 0);
        new = Rect::new(AWAY, AWAY, AWAY + 160, AWAY + 31);
        flags |= SIZE_CHANGE;
    } else if maximize && style & (WS_MAXIMIZE | WS_MINIMIZE) != WS_MAXIMIZE {
        new = match parent {
            0 => largest(style),
            _ => {
                let client = state().windows.get(&parent).map_or(Rect::default(), |w| w.client());
                Rect::new(0, 0, client.width(), client.height())
            }
        };
        set_style(WS_MAXIMIZE, WS_MINIMIZE);
        flags |= SIZE_CHANGE;
    } else if restore {
        let was_maximized = style & WS_MAXIMIZE != 0 && style & WS_MINIMIZE != 0;
        new = if was_maximized && parent == 0 { largest(style) } else { restored };
        set_style(0, if was_maximized { WS_MINIMIZE } else { WS_MINIMIZE | WS_MAXIMIZE });
        flags |= SIZE_CHANGE;
    } else {
        flags |= SWP_NOMOVE | SWP_NOSIZE | if activates && parent == 0 { 0 } else { SWP_NOZORDER };
    }
    if let (Some(native), true) = (native, minimize != (style & WS_MINIMIZE != 0) && (minimize || restore || maximize)) {
        cocoa::minimize(native, minimize);
    }
    set_position(hwnd, HWND_TOP, new, flags, false);
    if minimize {
        leave(hwnd);
    }
    was_visible
}
/// Where a maximized window goes. One that has no button for it covers the menu bar and the Dock too, and so does
/// a popup without a caption: games go to full screen that way.
fn largest(style: u32) -> Rect {
    const WS_MAXIMIZEBOX: u32 = 0x1_0000;
    let is_usual = style & WS_CAPTION == WS_CAPTION || style & (WS_POPUP | WS_CHILD) == 0;
    if style & WS_MAXIMIZEBOX != 0 && is_usual { cocoa::work_area() } else { cocoa::screen() }
}
/// The user has minimized the window, or brought it back.
fn minimized_by_user(hwnd: Hwnd, minimized: bool) {
    const SW_MINIMIZE: i32 = 6;
    const SW_RESTORE: i32 = 9;
    let now = state().windows.get(&hwnd).is_some_and(|w| w.style & WS_MINIMIZE != 0);
    if now != minimized {
        show(hwnd, if minimized { SW_MINIMIZE } else { SW_RESTORE });
    }
}
unsafe extern "win64" fn ShowWindow(hwnd: Hwnd, command: i32) -> Bool {
    show(hwnd, command) as Bool
}
unsafe extern "win64" fn ShowWindowAsync(hwnd: Hwnd, command: i32) -> Bool {
    show(hwnd, command) as Bool
}
unsafe extern "win64" fn CloseWindow(hwnd: Hwnd) -> Bool {
    const SW_MINIMIZE: i32 = 6;
    show(hwnd, SW_MINIMIZE);
    1
}
unsafe extern "win64" fn OpenIcon(hwnd: Hwnd) -> Bool {
    const SW_RESTORE: i32 = 9;
    show(hwnd, SW_RESTORE);
    1
}
fn has_style(hwnd: Hwnd, style: u32) -> Bool {
    state().get(hwnd).is_some_and(|w| w.style & style != 0) as Bool
}
unsafe extern "win64" fn IsIconic(hwnd: Hwnd) -> Bool {
    has_style(hwnd, WS_MINIMIZE)
}
unsafe extern "win64" fn IsZoomed(hwnd: Hwnd) -> Bool {
    has_style(hwnd, WS_MAXIMIZE)
}
unsafe extern "win64" fn BringWindowToTop(hwnd: Hwnd) -> Bool {
    set_position(hwnd, HWND_TOP, Rect::default(), SWP_NOMOVE | SWP_NOSIZE, false) as Bool
}
pub fn exists(hwnd: Hwnd) -> bool {
    hwnd == DESKTOP || state().get(hwnd).is_some()
}
unsafe extern "win64" fn IsWindow(hwnd: Hwnd) -> Bool {
    exists(hwnd) as Bool
}
unsafe extern "win64" fn IsWindowVisible(hwnd: Hwnd) -> Bool {
    (hwnd == DESKTOP || state().is_shown(hwnd)) as Bool
}
unsafe extern "win64" fn IsWindowEnabled(hwnd: Hwnd) -> Bool {
    state().get(hwnd).is_some_and(|w| w.style & WS_DISABLED == 0) as Bool
}
unsafe extern "win64" fn IsWindowUnicode(hwnd: Hwnd) -> Bool {
    state().get(hwnd).is_some_and(|w| w.unicode) as Bool
}
/// Returns whether the window was disabled before.
unsafe extern "win64" fn EnableWindow(hwnd: Hwnd, enable: Bool) -> Bool {
    let was_disabled = {
        let mut state = state();
        let Some(w) = state.get_mut(hwnd) else { return 0 };
        let was_disabled = w.style & WS_DISABLED != 0;
        w.style = if enable != 0 { w.style & !WS_DISABLED } else { w.style | WS_DISABLED };
        was_disabled
    };
    if was_disabled == (enable != 0) {
        send(hwnd, WM_ENABLE, enable as usize, 0, true);
    }
    was_disabled as Bool
}

unsafe extern "win64" fn GetWindowRect(hwnd: Hwnd, out: *mut Rect) -> Bool {
    let state = state();
    if hwnd != DESKTOP && state.get(hwnd).is_none() {
        return 0;
    }
    *out = state.on_screen(hwnd);
    1
}
unsafe extern "win64" fn GetClientRect(hwnd: Hwnd, out: *mut Rect) -> Bool {
    let state = state();
    if hwnd != DESKTOP && state.get(hwnd).is_none() {
        return 0;
    }
    let r = state.client_on_screen(hwnd);
    *out = Rect::new(0, 0, r.width(), r.height());
    1
}
#[repr(C)]
struct WindowPlacement {
    size: u32,
    flags: u32,
    show: u32,
    min: Point,
    max: Point,
    normal: Rect,
}
narrow::same!(WindowPlacement);
unsafe extern "win64" fn GetWindowPlacement(hwnd: Hwnd, out: *mut WindowPlacement) -> Bool {
    let state = state();
    let Some(w) = state.get(hwnd) else { return 0 };
    let special = w.style & (WS_MINIMIZE | WS_MAXIMIZE) != 0;
    *out = WindowPlacement {
        size: size_of::<WindowPlacement>() as u32,
        flags: 0,
        show: if w.style & WS_MINIMIZE != 0 { 2 } else if w.style & WS_MAXIMIZE != 0 { 3 } else { 1 },
        min: (-1, -1),
        max: (-1, -1),
        normal: if special { w.restored } else { w.rect },
    };
    1
}
unsafe extern "win64" fn SetWindowPlacement(hwnd: Hwnd, p: *const WindowPlacement) -> Bool {
    let p = &*p;
    let special = match state().get_mut(hwnd) {
        None => return 0,
        Some(w) => {
            w.restored = p.normal;
            w.style & (WS_MINIMIZE | WS_MAXIMIZE) != 0
        }
    };
    if !special {
        set_position(hwnd, 0, p.normal, SWP_NOZORDER | SWP_NOACTIVATE, false);
    }
    show(hwnd, p.show as i32);
    1
}
unsafe extern "win64" fn AdjustWindowRectEx(r: *mut Rect, style: u32, _menu: Bool, _ex_style: u32) -> Bool {
    // Overlapped windows always get a title bar.
    if has_caption(style) || style & (WS_CHILD | WS_POPUP) == 0 {
        (*r).top -= cocoa::caption_height();
    }
    1
}
unsafe extern "win64" fn AdjustWindowRect(r: *mut Rect, style: u32, menu: Bool) -> Bool {
    AdjustWindowRectEx(r, style, menu, 0)
}
unsafe extern "win64" fn AdjustWindowRectExForDpi(r: *mut Rect, style: u32, menu: Bool, ex_style: u32, _dpi: u32) -> Bool {
    AdjustWindowRectEx(r, style, menu, ex_style)
}
/// The client areas of two windows on the screen, or of the screen itself for 0.
fn origins(from: Hwnd, to: Hwnd) -> Option<Point> {
    let state = state();
    let origin = |h: Hwnd| {
        if h == 0 || h == DESKTOP {
            return Some((0, 0));
        }
        state.get(h)?;
        let r = state.client_on_screen(h);
        Some((r.left, r.top))
    };
    let (from, to) = (origin(from)?, origin(to)?);
    Some((from.0 - to.0, from.1 - to.1))
}
unsafe extern "win64" fn MapWindowPoints(from: Hwnd, to: Hwnd, points: *mut Point, n: u32) -> i32 {
    let Some((x, y)) = origins(from, to) else { return 0 };
    for i in 0..n as usize {
        let p = &mut *points.add(i);
        *p = (p.0 + x, p.1 + y);
    }
    pack(x, y) as i32
}
/// The left top corner of a client area on the screen.
pub fn place_on_screen(hwnd: Hwnd) -> Point {
    origins(hwnd, 0).unwrap_or((0, 0))
}
unsafe extern "win64" fn ClientToScreen(hwnd: Hwnd, p: *mut Point) -> Bool {
    let Some((x, y)) = origins(hwnd, 0) else { return 0 };
    *p = ((*p).0 + x, (*p).1 + y);
    1
}
unsafe extern "win64" fn ScreenToClient(hwnd: Hwnd, p: *mut Point) -> Bool {
    let Some((x, y)) = origins(0, hwnd) else { return 0 };
    *p = ((*p).0 + x, (*p).1 + y);
    1
}

// --- Values of windows ---

const GWL_WNDPROC: i32 = -4;
const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;

fn window_long(hwnd: Hwnd, index: i32, size: usize) -> usize {
    let mut state = state();
    let Some(w) = state.get_mut(hwnd) else { return 0 };
    match index {
        GWL_WNDPROC => w.procedure,
        -6 => w.instance,
        -8 => if w.parent != 0 { w.parent } else { w.owner },
        -12 => w.id,
        GWL_STYLE => w.style as usize,
        GWL_EXSTYLE => w.ex_style as usize,
        -21 => w.user_data,
        _ => extra_value(&mut w.extra, index, size, None),
    }
}
fn set_window_long(hwnd: Hwnd, index: i32, size: usize, new: usize, unicode: bool) -> usize {
    fail(0, ()); // programs tell a previous value of 0 from a failure by the last error
    if matches!(index, GWL_STYLE | GWL_EXSTYLE) {
        return set_style(hwnd, index, new as u32);
    }
    let mut state = state();
    let Some(w) = state.get_mut(hwnd) else { return 0 };
    let field = match index {
        GWL_WNDPROC => {
            w.unicode = unicode;
            &mut w.procedure
        }
        -6 => &mut w.instance,
        -8 => if w.parent != 0 { &mut w.parent } else { &mut w.owner },
        -12 => &mut w.id,
        -21 => &mut w.user_data,
        _ => return extra_value(&mut w.extra, index, size, Some(new)),
    };
    std::mem::replace(field, new)
}
fn set_style(hwnd: Hwnd, index: i32, new: u32) -> usize {
    let field = |w: &mut Window| if index == GWL_STYLE { &mut w.style as *mut u32 } else { &mut w.ex_style as *mut u32 };
    let Some(old) = state().get_mut(hwnd).map(|w| unsafe { *field(w) }) else { return 0 };
    let mut change = [old, new];
    send(hwnd, WM_STYLECHANGING, index as isize as usize, change.as_mut_ptr() as isize, true);
    if let Some(w) = state().windows.get_mut(&hwnd) {
        unsafe { *field(w) = change[1] };
    }
    layout_changed();
    // Some programs show a window by its style alone.
    let native = state().windows.get(&hwnd).and_then(|w| w.native);
    if let (Some(native), true) = (native, index == GWL_STYLE && (old ^ change[1]) & WS_VISIBLE != 0) {
        cocoa::show(native, change[1] & WS_VISIBLE != 0, false);
    }
    send(hwnd, WM_STYLECHANGED, index as isize as usize, change.as_ptr() as isize, true);
    old as usize
}
macro_rules! window_longs {
    ($($get:ident $set:ident $t:ty, $unicode:literal;)*) => { $(
        unsafe extern "win64" fn $get(hwnd: Hwnd, index: i32) -> $t {
            window_long(hwnd, index, size_of::<$t>()) as $t
        }
        unsafe extern "win64" fn $set(hwnd: Hwnd, index: i32, new: $t) -> $t {
            set_window_long(hwnd, index, size_of::<$t>(), new as usize, $unicode) as $t
        }
    )* };
}
// parameters: 2 GetWindowLongA GetWindowLongW GetWindowLongPtrA GetWindowLongPtrW
// parameters: 3 SetWindowLongA SetWindowLongW SetWindowLongPtrA SetWindowLongPtrW
window_longs! {
    GetWindowLongA SetWindowLongA i32, false;
    GetWindowLongW SetWindowLongW i32, true;
    GetWindowLongPtrA SetWindowLongPtrA isize, false;
    GetWindowLongPtrW SetWindowLongPtrW isize, true;
}

/// Names may be atoms, which are small numbers.
unsafe fn prop_name(name: usize, unicode: bool) -> String {
    if name < 0x1_0000 { format!("#{name}") } else { string(name, unicode).to_lowercase() }
}
fn get_prop(hwnd: Hwnd, name: String) -> usize {
    state().get(hwnd).and_then(|w| w.props.get(&name).copied()).unwrap_or(0)
}
fn set_prop(hwnd: Hwnd, name: String, value: usize) -> Bool {
    state().get_mut(hwnd).map(|w| w.props.insert(name, value)).is_some() as Bool
}
fn remove_prop(hwnd: Hwnd, name: String) -> usize {
    state().get_mut(hwnd).and_then(|w| w.props.remove(&name)).unwrap_or(0)
}
unsafe extern "win64" fn GetPropA(hwnd: Hwnd, name: usize) -> usize {
    get_prop(hwnd, prop_name(name, false))
}
unsafe extern "win64" fn GetPropW(hwnd: Hwnd, name: usize) -> usize {
    get_prop(hwnd, prop_name(name, true))
}
unsafe extern "win64" fn SetPropA(hwnd: Hwnd, name: usize, value: usize) -> Bool {
    set_prop(hwnd, prop_name(name, false), value)
}
unsafe extern "win64" fn SetPropW(hwnd: Hwnd, name: usize, value: usize) -> Bool {
    set_prop(hwnd, prop_name(name, true), value)
}
unsafe extern "win64" fn RemovePropA(hwnd: Hwnd, name: usize) -> usize {
    remove_prop(hwnd, prop_name(name, false))
}
unsafe extern "win64" fn RemovePropW(hwnd: Hwnd, name: usize) -> usize {
    remove_prop(hwnd, prop_name(name, true))
}

// --- The tree ---

unsafe extern "win64" fn GetParent(hwnd: Hwnd) -> Hwnd {
    state().get(hwnd).map_or(0, |w| match w.style & (WS_CHILD | WS_POPUP) {
        WS_CHILD => w.parent,
        0 => 0,
        _ => w.owner,
    })
}
/// Only between windows that are both child windows, which share the surface of a top-level one.
unsafe extern "win64" fn SetParent(hwnd: Hwnd, parent: Hwnd) -> Hwnd {
    let mut state = state();
    let Some(old) = state.get(hwnd).map(|w| w.parent) else { return 0 };
    if state.get(parent).is_none() {
        return 0;
    }
    if old == 0 || state.chain(parent).any(|(h, _)| h == hwnd) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    state.siblings(hwnd).retain(|h| *h != hwnd);
    state.windows.get_mut(&parent).unwrap().children.insert(0, hwnd);
    let w = state.windows.get_mut(&hwnd).unwrap();
    w.parent = parent;
    let rect = w.rect;
    layout_changed();
    paint::invalidate(&mut state, old, Some(rect.into()), true, true);
    paint::invalidate(&mut state, hwnd, None, true, true);
    old
}
unsafe extern "win64" fn GetAncestor(hwnd: Hwnd, what: u32) -> Hwnd {
    let state = state();
    let Some(w) = state.get(hwnd) else { return 0 };
    match what {
        1 => if w.parent != 0 { w.parent } else { DESKTOP },
        2 => state.root(hwnd),
        3 => {
            let mut root = state.root(hwnd);
            while let Some(w) = state.windows.get(&root).filter(|w| w.owner != 0) {
                root = state.root(w.owner);
            }
            root
        }
        _ => fail(ERROR_INVALID_PARAMETER, 0),
    }
}
unsafe extern "win64" fn GetWindow(hwnd: Hwnd, what: u32) -> Hwnd {
    let mut state = state();
    if hwnd == DESKTOP && what == 5 {
        return state.order.first().copied().unwrap_or(0);
    }
    let Some((owner, child)) = state.get(hwnd).map(|w| (w.owner, w.children.first().copied())) else { return 0 };
    let siblings = state.siblings(hwnd);
    let at = siblings.iter().position(|h| *h == hwnd).unwrap_or(0);
    let found = match what {
        0 => siblings.first().copied(),
        1 => siblings.last().copied(),
        2 => siblings.get(at + 1).copied(),
        3 => at.checked_sub(1).map(|i| siblings[i]),
        4 => Some(owner),
        5 => child,
        _ => None,
    };
    found.unwrap_or(0)
}
unsafe extern "win64" fn GetTopWindow(hwnd: Hwnd) -> Hwnd {
    const GW_CHILD: u32 = 5;
    GetWindow(if hwnd == 0 { DESKTOP } else { hwnd }, GW_CHILD)
}
unsafe extern "win64" fn IsChild(parent: Hwnd, hwnd: Hwnd) -> Bool {
    (hwnd != parent && state().chain(hwnd).any(|(h, _)| h == parent)) as Bool
}
unsafe extern "win64" fn GetDesktopWindow() -> Hwnd {
    DESKTOP
}
unsafe extern "win64" fn GetShellWindow() -> Hwnd {
    0
}
type EnumProcedure = usize;
/// Calls a function of the program for each window until it returns 0.
fn enumerate(list: Vec<Hwnd>, f: EnumProcedure, parameter: isize) -> Bool {
    let still_there = |h: &Hwnd| state().windows.contains_key(h);
    list.into_iter().filter(still_there).all(|h| procedure::call_program(f, h, parameter as usize, 0, 0) as i32 != 0) as Bool
}
unsafe extern "win64" fn EnumWindows(f: EnumProcedure, parameter: isize) -> Bool {
    let list = state().order.clone();
    enumerate(list, f, parameter)
}
unsafe extern "win64" fn EnumChildWindows(hwnd: Hwnd, f: EnumProcedure, parameter: isize) -> Bool {
    let list = match hwnd {
        0 | DESKTOP => state().order.clone(),
        _ => state().tree(hwnd).split_off(1),
    };
    enumerate(list, f, parameter)
}
unsafe extern "win64" fn EnumThreadWindows(thread: u32, f: EnumProcedure, parameter: isize) -> Bool {
    let list = {
        let state = state();
        state.order.iter().copied().filter(|h| state.windows[h].thread == thread).collect()
    };
    enumerate(list, f, parameter)
}
unsafe fn find_window(parent: Hwnd, after: Hwnd, class: usize, title: usize, unicode: bool) -> Hwnd {
    let state = state();
    let class = if class == 0 { None } else { Some(find_class(&state, class, unicode)) };
    let title: Option<Vec<u16>> = (title != 0).then(|| string(title, unicode).encode_utf16().collect());
    let list = match parent {
        0 | DESKTOP => &state.order,
        _ => match state.get(parent) {
            Some(w) => &w.children,
            None => return 0,
        },
    };
    let start = list.iter().position(|h| *h == after).map_or(0, |i| i + 1);
    let matches = |h: &&Hwnd| {
        let w = &state.windows[h];
        class.is_none_or(|c| c == Some(w.class)) && title.as_ref().is_none_or(|t| *t == w.text)
    };
    list[start..].iter().find(matches).copied().unwrap_or(0)
}
unsafe extern "win64" fn FindWindowA(class: usize, title: usize) -> Hwnd {
    find_window(0, 0, class, title, false)
}
unsafe extern "win64" fn FindWindowW(class: usize, title: usize) -> Hwnd {
    find_window(0, 0, class, title, true)
}
unsafe extern "win64" fn FindWindowExA(parent: Hwnd, after: Hwnd, class: usize, title: usize) -> Hwnd {
    find_window(parent, after, class, title, false)
}
unsafe extern "win64" fn FindWindowExW(parent: Hwnd, after: Hwnd, class: usize, title: usize) -> Hwnd {
    find_window(parent, after, class, title, true)
}
impl State {
    /// The innermost visible window at a point on the screen, starting from a top-level one.
    fn window_at(&self, root: Hwnd, x: i32, y: i32) -> Option<Hwnd> {
        let w = self.windows.get(&root).filter(|w| w.is_visible())?;
        let client = self.client_on_screen(root);
        if !client.contains(x, y) {
            return None;
        }
        if w.style & WS_DISABLED != 0 {
            return Some(root);
        }
        let inner = w.children.iter()
            .filter(|h| self.windows.get(h).is_some_and(|w| w.style & WS_DISABLED == 0))
            .find_map(|h| self.window_at(*h, x, y));
        inner.or(Some(root))
    }
}
// POINT is 8 bytes and passed in one register.
fn unpack_point(p: u64) -> Point {
    (p as i32, (p >> 32) as i32)
}
unsafe extern "win64" fn WindowFromPoint(p: u64) -> Hwnd {
    let state = state();
    let (x, y) = unpack_point(p);
    state.order.iter().find_map(|h| state.window_at(*h, x, y)).unwrap_or(0)
}
unsafe extern "win64" fn ChildWindowFromPoint(hwnd: Hwnd, p: u64) -> Hwnd {
    let state = state();
    let Some(w) = state.get(hwnd) else { return 0 };
    let (x, y) = unpack_point(p);
    let client = w.client();
    if !Rect::new(0, 0, client.width(), client.height()).contains(x, y) {
        return 0;
    }
    w.children.iter().copied().find(|h| state.windows[h].rect.contains(x, y)).unwrap_or(hwnd)
}
unsafe extern "win64" fn GetWindowThreadProcessId(hwnd: Hwnd, process: *mut u32) -> u32 {
    let Some(thread) = state().get(hwnd).map(|w| w.thread) else { return 0 };
    if !process.is_null() {
        *process = std::process::id();
    }
    thread
}
unsafe extern "win64" fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd {
    let state = state();
    let Some(w) = state.get(hwnd) else { return 0 };
    w.children.iter().copied().find(|h| state.windows[h].id as i32 == id).unwrap_or(0)
}
unsafe extern "win64" fn GetDlgCtrlID(hwnd: Hwnd) -> i32 {
    state().get(hwnd).map_or(0, |w| w.id as i32)
}

// --- Activation and focus ---

/// Makes a top-level window active, and brings this process to the front.
fn activate(hwnd: Hwnd, by_click: bool) {
    if !is_own(hwnd) {
        return messages::ask_to_activate(hwnd);
    }
    let (previous, was_in_front, others) = {
        let mut state = state();
        let thread = thread::current_id();
        let was_in_front = state.foreground != 0;
        let queue = messages::own_queue(&mut state);
        let previous = std::mem::replace(&mut queue.active, hwnd);
        if previous == hwnd && state.foreground == hwnd {
            return;
        }
        state.foreground = hwnd;
        let others: Vec<Hwnd> = state.order.iter().copied().filter(|h| state.windows[h].thread == thread).collect();
        (previous, was_in_front, others)
    };
    if previous != hwnd && previous != 0 {
        send(previous, WM_NCACTIVATE, 0, hwnd as isize, true);
        send(previous, WM_ACTIVATE, 0, hwnd as isize, true);
    }
    if !was_in_front {
        for h in others {
            send(h, WM_ACTIVATEAPP, 1, 0, true);
        }
    }
    const WA_ACTIVE: usize = 1;
    const WA_CLICKACTIVE: usize = 2;
    let how = if by_click { WA_CLICKACTIVE } else { WA_ACTIVE };
    let minimized = state().windows.get(&hwnd).is_some_and(|w| w.style & WS_MINIMIZE != 0) as usize;
    send(hwnd, WM_NCACTIVATE, 1, previous as isize, true);
    send(hwnd, WM_ACTIVATE, how | minimized << 16, previous as isize, true);
    let needs_focus = {
        let state = state();
        let queue = &state.queues[&thread::current_id()];
        queue.active == hwnd && (queue.focus == 0 || state.root(queue.focus) != hwnd)
    };
    if needs_focus {
        set_focus(hwnd);
    }
}
/// Another process came to the front, or no window is left to be active.
fn deactivate(hwnd: Hwnd) {
    let others: Vec<Hwnd> = {
        let mut state = state();
        let thread = thread::current_id();
        let queue = messages::own_queue(&mut state);
        if queue.active != hwnd {
            return;
        }
        queue.active = 0;
        queue.release_keys();
        if state.foreground == hwnd {
            state.foreground = 0;
        }
        state.order.iter().copied().filter(|h| state.windows[h].thread == thread).collect()
    };
    send(hwnd, WM_NCACTIVATE, 0, 0, true);
    send(hwnd, WM_ACTIVATE, 0, 0, true);
    for h in others {
        send(h, WM_ACTIVATEAPP, 0, 0, true);
    }
    set_focus(0);
}
/// Gives the keyboard focus to a window of the current thread. Returns the previous one.
fn set_focus(hwnd: Hwnd) -> Hwnd {
    if hwnd != 0 {
        let (own, root) = (is_own(hwnd), state().root(hwnd));
        if !own {
            return 0;
        }
        let active = messages::own_queue(&mut state()).active;
        if active != root {
            activate(root, false);
        }
    }
    let previous = {
        let mut state = state();
        let queue = messages::own_queue(&mut state);
        std::mem::replace(&mut queue.focus, hwnd)
    };
    if previous != hwnd {
        if previous != 0 {
            send(previous, WM_KILLFOCUS, hwnd, 0, true);
        }
        let still = messages::own_queue(&mut state()).focus == hwnd;
        if hwnd != 0 && still {
            send(hwnd, WM_SETFOCUS, previous, 0, true);
        }
    }
    previous
}
unsafe extern "win64" fn SetForegroundWindow(hwnd: Hwnd) -> Bool {
    let (root, native) = {
        let state = state();
        if state.get(hwnd).is_none() {
            return 0;
        }
        let root = state.root(hwnd);
        (root, state.windows[&root].native.filter(|_| state.windows[&root].is_visible()))
    };
    if let Some(native) = native {
        cocoa::show(native, true, true);
    }
    activate(root, false);
    1
}
unsafe extern "win64" fn GetForegroundWindow() -> Hwnd {
    state().foreground
}
unsafe extern "win64" fn SetActiveWindow(hwnd: Hwnd) -> Hwnd {
    let previous = messages::own_queue(&mut state()).active;
    if SetForegroundWindow(hwnd) != 0 { previous } else { 0 }
}
unsafe extern "win64" fn GetActiveWindow() -> Hwnd {
    messages::own_queue(&mut state()).active
}
unsafe extern "win64" fn SetFocus(hwnd: Hwnd) -> Hwnd {
    if hwnd != 0 && state().get(hwnd).is_none() {
        return 0;
    }
    set_focus(hwnd)
}
unsafe extern "win64" fn GetFocus() -> Hwnd {
    messages::own_queue(&mut state()).focus
}
unsafe extern "win64" fn AllowSetForegroundWindow(_process: u32) -> Bool {
    1
}

// --- Without an effect ---

unsafe extern "win64" fn SetWindowRgn(_hwnd: Hwnd, _region: Handle, _redraw: Bool) -> i32 {
    1 // windows stay rectangular
}
unsafe extern "win64" fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> Bool {
    const LWA_ALPHA: u32 = 2;
    let native = {
        let mut state = state();
        let Some(w) = state.get_mut(hwnd) else { return 0 };
        w.layered = Some((key, alpha, flags));
        w.native
    };
    if let (Some(native), true) = (native, flags & LWA_ALPHA != 0) {
        cocoa::set_alpha(native, f64::from(alpha) / 255.0);
    }
    1
}
/// Fails if they were never set.
unsafe extern "win64" fn GetLayeredWindowAttributes(hwnd: Hwnd, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> Bool {
    let Some(set) = state().get(hwnd).map(|w| w.layered) else { return 0 };
    let Some(set) = set else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if let Some(key) = key.as_mut() {
        *key = set.0;
    }
    if let Some(alpha) = alpha.as_mut() {
        *alpha = set.1;
    }
    if let Some(flags) = flags.as_mut() {
        *flags = set.2;
    }
    1
}
unsafe extern "win64" fn FlashWindow(_hwnd: Hwnd, _invert: Bool) -> Bool {
    1
}
unsafe extern "win64" fn FlashWindowEx(_info: usize) -> Bool {
    1
}

/// Copies the old content when a surface gets a new size.
fn resized(old: &Bitmap, width: i32, height: i32) -> Option<Bitmap> {
    let new = Bitmap::new(width, height, 32)?;
    let (to, from) = (new.view(), old.view());
    let common = to.rect().intersect(from.rect());
    Copy { to: &to, to_rect: common, from: &from, from_rect: common, clip: &common.into() }.run(None);
    Some(new)
}
