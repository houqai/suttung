//! The mouse as a pointer: after EnableMouseInPointer, a program gets WM_POINTER* messages
//! instead of those of the mouse. DefWindowProc turns them back into messages of the mouse.
use super::input::{is_mouse, RAW_MOUSE};
use super::messages::{own_queue, post_to, Msg};
use super::*;
use crate::kernel32::performance_counter;
use crate::thread;

const WM_POINTERUPDATE: u32 = 0x245;
const WM_POINTERDOWN: u32 = 0x246;
const WM_POINTERUP: u32 = 0x247;
const WM_POINTERWHEEL: u32 = 0x24e;
const WM_POINTERHWHEEL: u32 = 0x24f;

/// The mouse is the only pointer.
const MOUSE: u32 = 1;
const PT_MOUSE: u32 = 4;

api! {
    EnableMouseInPointer IsMouseInPointerEnabled GetPointerType GetPointerInfo GetPointerCursorId
    GetPointerTouchInfo GetPointerPenInfo SkipPointerFrameMessages GetPointerDevices
}

/// POINTER_INFO
#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct PointerInfo {
    kind: u32,
    id: u32,
    frame: u32,
    flags: u32,
    device: Handle,
    hwnd: Hwnd,
    at: Point,
    at_himetric: Point,
    raw_at: Point,
    raw_at_himetric: Point,
    time: u32,
    history: u32,
    data: i32,
    keys: u32,
    performance_counter: u64,
    change: u32,
}
narrow::shape!(PointerInfo { kind: u32, id: u32, frame: u32, flags: u32, device: Handle, hwnd: Hwnd, at: Point, at_himetric: Point, raw_at: Point, raw_at_himetric: Point, time: u32, history: u32, data: i32, keys: u32, performance_counter: u64, change: u32 });

/// What a queue remembers of the last message of the pointer that was taken.
#[derive(Default)]
pub(super) struct Last {
    info: Option<PointerInfo>,
    frame: u32,
    /// The message of the mouse for it, until DefWindowProc has used it.
    mouse: Option<Msg>,
}

pub(super) fn is_pointer(message: u32) -> bool {
    matches!(message, WM_POINTERUPDATE..=WM_POINTERUP | WM_POINTERWHEEL | WM_POINTERHWHEEL)
}

/// The message to give out in place of one of the mouse.
pub(super) fn message_for(state: &State, mouse: Msg) -> Msg {
    if state.input.mouse_in_pointer != Some(true) || !is_mouse(mouse.message) {
        return mouse;
    }
    let (message, flags, _) = describe(&mouse);
    let high = match message {
        WM_POINTERWHEEL | WM_POINTERHWHEEL => mouse.w >> 16 & 0xffff,
        _ => flags as usize & 0xffff,
    };
    Msg { message, w: MOUSE as usize | high << 16, l: pack(mouse.at.0, mouse.at.1), ..mouse }
}
/// The message of the pointer, its flags, and which button has changed.
fn describe(mouse: &Msg) -> (u32, u32, u32) {
    const IN_RANGE: u32 = 2;
    const IN_CONTACT: u32 = 4;
    const PRIMARY: u32 = 0x2000;
    const FLAG_DOWN: u32 = 0x1_0000;
    const FLAG_UPDATE: u32 = 0x2_0000;
    const FLAG_UP: u32 = 0x4_0000;
    const FLAG_WHEEL: u32 = 0x8_0000;
    const FLAG_HWHEEL: u32 = 0x10_0000;
    // MK_* flags, in the order of the buttons of a pointer
    let held: u32 = [1, 2, 0x10, 0x20, 0x40]
        .iter()
        .enumerate()
        .filter(|(_, flag)| mouse.w & **flag != 0)
        .map(|(i, _)| 0x10 << i)
        .sum();
    let mut flags = IN_RANGE | PRIMARY | held;
    if held != 0 {
        flags |= IN_CONTACT;
    }
    // Three messages for each button: down, up, double click.
    let (button, up) = match mouse.message {
        0x201..=0x209 => ((mouse.message - 0x201) / 3, (mouse.message - 0x201) % 3 == 1),
        0x20b..=0x20d => (if mouse.w >> 16 == 1 { 3 } else { 4 }, mouse.message == 0x20c),
        0x20a => return (WM_POINTERWHEEL, flags | FLAG_WHEEL, 0),
        0x20e => return (WM_POINTERHWHEEL, flags | FLAG_HWHEEL, 0),
        _ => return (WM_POINTERUPDATE, flags | FLAG_UPDATE, 0),
    };
    let change = button * 2 + 1 + up as u32;
    // Only the first button that goes down and the last one that goes up count as contact.
    if up && held == 0 {
        (WM_POINTERUP, flags | FLAG_UP, change)
    } else if !up && held.count_ones() == 1 {
        (WM_POINTERDOWN, flags | FLAG_DOWN, change)
    } else {
        (WM_POINTERUPDATE, flags | FLAG_UPDATE, change)
    }
}

/// Remembers the message that replaces one of the mouse, for GetPointerInfo and DefWindowProc.
pub(super) fn removed(state: &mut State, mouse: Msg) {
    let (message, flags, change) = describe(&mouse);
    let himetric = |v: i32| v * 2540 / cocoa::dpi() as i32;
    let at_himetric = (himetric(mouse.at.0), himetric(mouse.at.1));
    let is_wheel = matches!(message, WM_POINTERWHEEL | WM_POINTERHWHEEL);
    let last = &mut own_queue(state).pointer;
    last.frame += 1;
    last.info = Some(PointerInfo {
        kind: PT_MOUSE,
        id: MOUSE,
        frame: last.frame,
        flags,
        device: RAW_MOUSE,
        hwnd: mouse.hwnd,
        at: mouse.at,
        at_himetric,
        raw_at: mouse.at,
        raw_at_himetric: at_himetric,
        time: mouse.time,
        history: 1,
        data: if is_wheel { (mouse.w >> 16) as i16 as i32 } else { 0 },
        keys: mouse.w as u32 & 0xc, // Shift and Control
        performance_counter: performance_counter(),
        change,
    });
    last.mouse = Some(mouse);
}

/// What DefWindowProc does.
pub(super) fn default(hwnd: Hwnd) {
    let mut state = state();
    if let Some(mouse) = own_queue(&mut state).pointer.mouse.take().filter(|m| m.hwnd == hwnd) {
        post_to(&mut state, thread::current_id(), hwnd, mouse.message, mouse.w, mouse.l);
    }
}

/// The choice is for the whole process and can only be made once.
unsafe extern "win64" fn EnableMouseInPointer(enable: Bool) -> Bool {
    const ERROR_ACCESS_DENIED: u32 = 5;
    let mut state = state();
    if *state.input.mouse_in_pointer.get_or_insert(enable != 0) == (enable != 0) {
        1
    } else {
        fail(ERROR_ACCESS_DENIED, 0)
    }
}
unsafe extern "win64" fn IsMouseInPointerEnabled() -> Bool {
    (state().input.mouse_in_pointer == Some(true)) as Bool
}
fn info(id: u32) -> Option<PointerInfo> {
    own_queue(&mut state()).pointer.info.filter(|_| id == MOUSE)
}
unsafe extern "win64" fn GetPointerType(id: u32, out: *mut u32) -> Bool {
    let Some(info) = info(id) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    *out = info.kind;
    1
}
unsafe extern "win64" fn GetPointerInfo(id: u32, out: *mut PointerInfo) -> Bool {
    let Some(info) = info(id) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    out.write(info);
    1
}
unsafe extern "win64" fn GetPointerCursorId(id: u32, out: *mut u32) -> Bool {
    if info(id).is_none() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *out = 1;
    1
}
// The mouse is neither a finger nor a pen.
unsafe extern "win64" fn GetPointerTouchInfo(_id: u32, _out: usize) -> Bool {
    fail(ERROR_INVALID_PARAMETER, 0)
}
unsafe extern "win64" fn GetPointerPenInfo(_id: u32, _out: usize) -> Bool {
    fail(ERROR_INVALID_PARAMETER, 0)
}
unsafe extern "win64" fn SkipPointerFrameMessages(_id: u32) -> Bool {
    1 // each frame has a single message
}
/// Digitizers, of which there are none.
unsafe extern "win64" fn GetPointerDevices(n: *mut u32, _out: usize) -> Bool {
    *n = 0;
    1
}
