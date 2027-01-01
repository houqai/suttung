//! Keyboard and mouse.
//!
//! The main thread puts what macOS reports into the queue of the window's thread, with
//! `deliver`. It only becomes a message when the program asks for one, since the capture
//! and the focus at that moment decide who gets it.
use super::messages::{own_queue, post_to, Filter, Msg, NativeEvent};
use super::procedure::send;
use super::*;
use crate::kernel32::ticks;
use std::collections::VecDeque;

const WM_INPUT: u32 = 0xff;
const WM_KEYDOWN: u32 = 0x100;
const WM_KEYUP: u32 = 0x101;
const WM_CHAR: u32 = 0x102;
const WM_SYSKEYDOWN: u32 = 0x104;
const WM_SYSKEYUP: u32 = 0x105;
const WM_SYSCHAR: u32 = 0x106;
const WM_SYSCOMMAND: u32 = 0x112;
const WM_SETCURSOR: u32 = 0x20;
const WM_MOUSEMOVE: u32 = 0x200;
const WM_LBUTTONDOWN: u32 = 0x201;
const WM_RBUTTONDOWN: u32 = 0x204;
const WM_MBUTTONDOWN: u32 = 0x207;
const WM_MOUSEWHEEL: u32 = 0x20a;
const WM_XBUTTONDOWN: u32 = 0x20b;
const WM_MOUSEHWHEEL: u32 = 0x20e;
const WM_MOUSELEAVE: u32 = 0x2a3;

const VK_SHIFT: u8 = 0x10;
const VK_CONTROL: u8 = 0x11;
const VK_MENU: u8 = 0x12;
const VK_CAPITAL: u8 = 0x14;
const VK_F10: u8 = 0x79;
const VK_PACKET: u8 = 0xe7;
const DOWN: u8 = 0x80;
const TOGGLED: u8 = 1;

api! {
    GetKeyState GetAsyncKeyState GetKeyboardState SetKeyboardState SendInput keybd_event mouse_event
    MapVirtualKeyA MapVirtualKeyW MapVirtualKeyExA MapVirtualKeyExW VkKeyScanA VkKeyScanW GetKeyNameTextA GetKeyNameTextW
    ToUnicode ToUnicodeEx ToAscii ToAsciiEx GetKeyboardLayout GetKeyboardType GetKeyboardLayoutList
    LoadKeyboardLayoutA LoadKeyboardLayoutW UnloadKeyboardLayout VkKeyScanExA VkKeyScanExW
    SetCapture ReleaseCapture GetCapture TrackMouseEvent _TrackMouseEvent GetDoubleClickTime SwapMouseButton
    GetCursorPos SetCursorPos ClipCursor GetClipCursor SetCursor GetCursor ShowCursor GetCursorInfo
    LoadCursorA LoadCursorW CreateCursor DestroyCursor
    RegisterRawInputDevices GetRawInputData GetRawInputBuffer GetRawInputDeviceList
    GetRawInputDeviceInfoA GetRawInputDeviceInfoW DefRawInputProc GetRegisteredRawInputDevices
    BlockInput RegisterTouchWindow GetLastInputInfo
}

#[derive(Clone, std::marker::Copy, PartialEq, Debug)]
pub struct Key {
    /// The virtual key code. For Shift, Control and Alt it tells left and right apart.
    pub code: u8,
    pub scan: u8,
    pub extended: bool,
}
#[derive(Clone, std::marker::Copy, PartialEq, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
    X1,
    X2,
}
impl Button {
    fn key(self) -> u8 {
        match self {
            Button::Left => 1,
            Button::Right => 2,
            Button::Middle => 4,
            Button::X1 => 5,
            Button::X2 => 6,
        }
    }
    /// The message for pressing. The next one is for releasing, then comes the double click.
    fn message(self) -> u32 {
        match self {
            Button::Left => WM_LBUTTONDOWN,
            Button::Right => WM_RBUTTONDOWN,
            Button::Middle => WM_MBUTTONDOWN,
            _ => WM_XBUTTONDOWN,
        }
    }
}
/// What happened to a top-level window. Positions are those on the screen.
pub enum Event {
    Close,
    /// The client area has a new place.
    Place(Rect),
    Active(bool),
    Minimized(bool),
    Key { key: Key, down: bool, repeated: bool, text: Option<Vec<u16>> },
    /// `dx` and `dy` tell the movement even if the cursor is at the edge of the screen.
    Move { x: i32, y: i32, dx: f64, dy: f64, injected: bool },
    Button { x: i32, y: i32, button: Button, down: bool },
    Wheel { x: i32, y: i32, delta: i32, horizontal: bool },
    /// The mouse has left the window.
    Leave,
}

#[derive(Clone)]
enum What {
    Key { key: Key, down: bool, repeated: bool, text: Option<Vec<u16>> },
    Move,
    Button { button: Button, down: bool },
    Wheel { delta: i32, horizontal: bool },
    Leave,
    /// WM_INPUT for a window.
    Raw { data: usize },
}
/// An entry of the input queue.
pub(super) struct Input {
    /// The top-level window that macOS reported it for.
    root: Hwnd,
    what: What,
    at: Point,
    time: u32,
}
impl Input {
    pub fn is_key(&self) -> bool {
        matches!(self.what, What::Key { .. })
    }
}
pub(super) struct Click {
    hwnd: Hwnd,
    button: Button,
    at: Point,
    time: u32,
}

/// The state of keyboard and mouse that all threads share.
pub(super) struct Shared {
    pub cursor: Point,
    keys: [u8; 256],
    clip: Option<Rect>,
    /// One of our windows is in front.
    active: bool,
    /// The window in front.
    front: Option<cocoa::Native>,
    /// The real cursor stays where it is, and only `cursor` moves, see `hold_cursor`.
    held: bool,
    /// The Metal layer drawing the visible cursor, if any.
    software: Option<usize>,
    /// The program has moved the cursor back while it was hidden, as games do that turn a camera.
    steered: bool,
    /// A window has captured the mouse.
    captured: bool,
    /// The window in front draws with Direct3D and covers the whole screen.
    full: bool,
    /// The cursor set by the program, and how often it was shown minus how often it was hidden.
    shape: usize,
    shown: i32,
    /// The cursor of a device of Direct3D 8 or 9, which takes the place of the other one while it is shown.
    device_shape: usize,
    device_shown: bool,
    /// What macOS was told last.
    applied: Option<Option<cocoa::Cursor>>,
    hidden_shapes: Vec<usize>,
    raw_mouse: Option<RawTarget>,
    raw_keyboard: Option<RawTarget>,
    raw_data: VecDeque<(usize, RawInput)>,
    raw_created: usize,
    /// What the program has chosen with EnableMouseInPointer.
    pub mouse_in_pointer: Option<bool>,
}
impl Default for Shared {
    fn default() -> Shared {
        Shared::new(cocoa::cursor_position())
    }
}
impl Shared {
    fn new(cursor: Point) -> Shared {
        Shared {
            cursor,
            keys: [0; 256],
            clip: None,
            active: false,
            front: None,
            held: false,
            software: None,
            steered: false,
            captured: false,
            full: false,
            shape: CURSORS + ARROW,
            shown: 0,
            device_shape: 0,
            device_shown: false,
            applied: None,
            hidden_shapes: Vec::new(),
            raw_mouse: None,
            raw_keyboard: None,
            raw_data: VecDeque::new(),
            raw_created: 0,
            mouse_in_pointer: None,
        }
    }
}

impl Shared {
    /// Without the codes that do not tell left and right apart.
    pub fn held_keys(&self) -> Vec<Key> {
        let is_key = |code: &u8| !matches!(code, 0x10..=0x12);
        (8..=0xfe).filter(is_key).filter(|c| self.keys[*c as usize] & DOWN != 0).map(cocoa::key_for).collect()
    }
    pub fn held_buttons(&self) -> Vec<Button> {
        let all = [Button::Left, Button::Right, Button::Middle, Button::X1, Button::X2];
        all.into_iter().filter(|b| self.keys[b.key() as usize] & DOWN != 0).collect()
    }
}

/// Updates an array of key states.
fn set_key(keys: &mut [u8; 256], code: u8, down: bool) {
    let mut set = |code: u8, down: bool| {
        let k = &mut keys[code as usize];
        if down && *k & DOWN == 0 {
            *k ^= TOGGLED;
        }
        *k = if down { *k | DOWN } else { *k & !DOWN };
    };
    set(code, down);
    // The codes without a side are down as long as one of both keys is.
    if let 0xa0..=0xa5 = code {
        let other = keys[(code ^ 1) as usize] & DOWN != 0;
        let mut set = |code: u8, down: bool| {
            let k = &mut keys[code as usize];
            *k = if down { *k | DOWN } else { *k & !DOWN };
        };
        set(without_side(code), down || other);
    }
}
fn without_side(code: u8) -> u8 {
    if let 0xa0..=0xa5 = code { VK_SHIFT + (code - 0xa0) / 2 } else { code }
}

/// Called on the main thread, and by the functions that simulate input.
pub fn deliver(root: Hwnd, event: Event) {
    let mut state = state();
    let Some(thread) = state.windows.get(&root).map(|w| w.thread) else { return };
    let native = |state: &mut State, event: NativeEvent| {
        if let Some(queue) = state.queues.get_mut(&thread) {
            queue.native.push_back((root, event));
            queue.signal();
        }
    };
    let what = match event {
        Event::Close => {
            const SC_CLOSE: usize = 0xf060;
            if state.windows[&root].style & WS_DISABLED == 0 {
                post_to(&mut state, thread, root, WM_SYSCOMMAND, SC_CLOSE, 0);
            }
            return;
        }
        Event::Place(client) => {
            state.windows.get_mut(&root).unwrap().reported = Some(client);
            if state.foreground == root {
                // The area moves along with the window otherwise.
                state.input.front = state.windows[&root].native;
                state.input.hold_cursor();
            }
            return native(&mut state, NativeEvent::Placed);
        }
        Event::Active(on) => {
            state.input.active = on;
            if !on {
                state.input.software = None;
                // Windows does this too when another program comes to the front.
                state.input.clip = None;
            }
            if let (true, Some(clip)) = (on, state.input.clip) {
                let (x, y) = if cocoa::hidden() { state.input.cursor } else { cocoa::cursor_position() };
                let (x, y) = nearest(clip, x, y);
                state.input.cursor = (x, y);
                cocoa::move_cursor(x, y);
            }
            state.input.front = state.windows[&root].native;
            state.input.hold_cursor();
            if !on {
                state.input.keys.iter_mut().for_each(|k| *k &= TOGGLED);
                state.input.leave();
                direct_input::lose_focus();
            }
            return native(&mut state, NativeEvent::Active(on));
        }
        Event::Minimized(on) => return native(&mut state, NativeEvent::Minimized(on)),
        Event::Key { key, down, repeated, text } => {
            set_key(&mut state.input.keys, key.code, down);
            if !repeated {
                direct_input::feed_key(key, down);
            }
            if let Some(target) = state.input.raw_keyboard {
                raw_event(&mut state, thread, root, target, RawInput::keyboard(key, down));
            }
            const COMMAND: std::ops::RangeInclusive<u8> = 0x5b..=0x5c;
            if COMMAND.contains(&key.code) && !down {
                // macOS does not report keys that are released while Command is held.
                let held: Vec<u8> = (8..=0xfe)
                    .filter(|c| state.input.keys[*c as usize] & DOWN != 0 && !matches!(c, 0x10..=0x12 | 0xa0..=0xa5 | 0x5b | 0x5c))
                    .collect();
                for code in held {
                    set_key(&mut state.input.keys, code, false);
                    direct_input::feed_key(cocoa::key_for(code), false);
                    let what = What::Key { key: cocoa::key_for(code), down: false, repeated: false, text: None };
                    push(&mut state, thread, root, what);
                }
            }
            What::Key { key, down, repeated, text }
        }
        Event::Move { x, y, dx, dy, injected } => {
            let held = state.input.held;
            let old = state.input.cursor;
            let (x, y) = if !held || injected {
                (x, y)
            } else if state.input.software.is_some() || state.input.turns() {
                pointer_move(old, (dx, dy), cocoa::scale(), cocoa::shown())
            } else {
                (old.0 + dx.round() as i32, old.1 + dy.round() as i32)
            };
            let (dx, dy) = (dx.round() as i32, dy.round() as i32);
            state.input.cursor = (x, y);
            if let Some(clip) = state.input.clip.filter(|c| !c.contains(x, y)) {
                let inside = nearest(clip, x, y);
                state.input.cursor = inside;
                if !held {
                    cocoa::move_cursor(inside.0, inside.1);
                }
            }
            direct_input::feed_move(dx, dy);
            if let Some(target) = state.input.raw_mouse {
                raw_event(&mut state, thread, root, target, RawInput::mouse(dx, dy, 0, 0));
                if target.replaces {
                    return;
                }
            }
            What::Move
        }
        Event::Button { x, y, button, down } => {
            if !state.input.held {
                state.input.cursor = (x, y);
            }
            set_key(&mut state.input.keys, button.key(), down);
            direct_input::feed_button(button, down);
            if let Some(target) = state.input.raw_mouse {
                let (flag, data) = match button {
                    Button::Left => (1, 0),
                    Button::Right => (4, 0),
                    Button::Middle => (0x10, 0),
                    Button::X1 => (0x40, 1),
                    Button::X2 => (0x40, 2),
                };
                let flag = if down { flag } else { flag << 1 };
                raw_event(&mut state, thread, root, target, RawInput::mouse(0, 0, flag, data));
                if target.replaces {
                    return;
                }
            }
            What::Button { button, down }
        }
        Event::Wheel { x, y, delta, horizontal } => {
            if !state.input.held {
                state.input.cursor = (x, y);
            }
            if !horizontal {
                direct_input::feed_wheel(delta);
            }
            if let Some(target) = state.input.raw_mouse {
                let flag = if horizontal { 0x800 } else { 0x400 };
                raw_event(&mut state, thread, root, target, RawInput::mouse(0, 0, flag, delta as u16));
                if target.replaces {
                    return;
                }
            }
            What::Wheel { delta, horizontal }
        }
        Event::Leave => {
            state.input.leave();
            What::Leave
        }
    };
    push(&mut state, thread, root, what);
}
static LAST_INPUT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn push(state: &mut State, thread: u32, root: Hwnd, what: What) {
    let input = Input { root, what, at: state.input.cursor, time: ticks() as u32 };
    LAST_INPUT.store(input.time, std::sync::atomic::Ordering::Relaxed);
    let Some(queue) = state.queues.get_mut(&thread) else { return };
    // Only the last of several movements counts.
    match queue.input.back_mut() {
        Some(last) if matches!((&last.what, &input.what), (What::Move, What::Move)) && last.root == root => *last = input,
        _ => queue.input.push_back(input),
    }
    queue.signal();
}

// --- From the queue to messages ---

pub(super) enum Taken {
    Message(Msg),
    /// Something else was done first.
    Again,
    Nothing,
}
pub(super) fn is_mouse(message: u32) -> bool {
    (WM_MOUSEMOVE..=WM_MOUSEHWHEEL).contains(&message)
}

pub(super) fn take(state: &mut State, filter: Filter, remove: bool) -> Taken {
    let mut i = 0;
    loop {
        // Taken out for the moment, so that the rest of the state can be used.
        let queue = own_queue(state);
        if i >= queue.input.len() {
            return Taken::Nothing;
        }
        let input = queue.input.remove(i).unwrap();
        let Some(usual) = message_for(state, &input) else {
            if let What::Leave = input.what {
                let tracked = std::mem::take(&mut own_queue(state).tracked);
                if tracked != 0 {
                    post_to(state, thread::current_id(), tracked, WM_MOUSELEAVE, 0, 0);
                    return Taken::Again;
                }
            }
            if let What::Key { key, down, .. } = input.what {
                set_key(&mut own_queue(state).keys, key.code, down);
            } else if let What::Button { button, down } = input.what {
                set_key(&mut own_queue(state).keys, button.key(), down);
            }
            continue; // nobody wants it
        };
        let m = pointer::message_for(state, usual);
        if !filter.accepts(state, m.hwnd, m.message) || !remove {
            let accepted = filter.accepts(state, m.hwnd, m.message);
            own_queue(state).input.insert(i, input);
            if accepted {
                return Taken::Message(m);
            }
            i += 1;
            continue;
        }
        removed(state, input, usual);
        if pointer::is_pointer(m.message) {
            pointer::removed(state, usual);
        }
        return Taken::Message(m);
    }
}
/// Remembers what has to be known for later messages.
fn removed(state: &mut State, input: Input, m: Msg) {
    let queue = own_queue(state);
    match input.what {
        What::Key { key, down, text, .. } => {
            set_key(&mut queue.keys, key.code, down);
            queue.typed = text.filter(|_| down).map(|t| (key.code, t));
        }
        What::Button { button, down } => {
            set_key(&mut queue.keys, button.key(), down);
            if down {
                // A third click starts from the beginning.
                let double = m.message == button.message() + 2;
                queue.last_click =
                    (!double).then_some(Click { hwnd: m.hwnd, button, at: input.at, time: input.time });
            }
        }
        What::Move => {
            let left = queue.tracked;
            if left != 0 && left != m.hwnd {
                queue.tracked = 0;
                post_to(state, thread::current_id(), left, WM_MOUSELEAVE, 0, 0);
            }
        }
        _ => {}
    }
}

/// The message for an entry of the queue, or None if no window gets it.
fn message_for(state: &mut State, input: &Input) -> Option<Msg> {
    let message = |hwnd, message, w, l| Some(Msg { hwnd, message, w, l, time: input.time, at: input.at });
    let (x, y) = input.at;
    let queue = own_queue(state);
    let mut keys = queue.keys;
    match &input.what {
        What::Key { key, down, repeated, .. } => {
            let target = if queue.focus != 0 { queue.focus } else { queue.active };
            if target == 0 {
                return None;
            }
            let was_down = keys[key.code as usize] & DOWN != 0;
            set_key(&mut keys, key.code, *down);
            let code = without_side(key.code);
            let alt = keys[VK_MENU as usize] & DOWN != 0;
            let control = keys[VK_CONTROL as usize] & DOWN != 0;
            let system = alt && !control || code == VK_MENU && !control || code == VK_F10 || queue.focus == 0;
            let id = match (down, system) {
                (true, false) => WM_KEYDOWN,
                (false, false) => WM_KEYUP,
                (true, true) => WM_SYSKEYDOWN,
                (false, true) => WM_SYSKEYUP,
            };
            let mut l = 1 | u32::from(key.scan) << 16 | u32::from(key.extended) << 24;
            l |= u32::from(alt) << 29 | u32::from(was_down || *repeated || !down) << 30 | u32::from(!down) << 31;
            message(target, id, code.into(), l as i32 as isize)
        }
        What::Raw { data } => message(input.root, WM_INPUT, 0, *data as isize),
        What::Leave => None,
        _ => {
            let (captured, last_click) = (queue.capture, queue.last_click.take());
            let hwnd = if captured != 0 { Some(captured) } else { state.window_at(input.root, x, y) };
            own_queue(state).last_click = last_click;
            let hwnd = hwnd?;
            if captured == 0 && state.windows[&hwnd].style & WS_DISABLED != 0 {
                return None;
            }
            let client = state.client_on_screen(hwnd);
            let l = pack(x - client.left, y - client.top);
            match &input.what {
                What::Button { button, down } => {
                    set_key(&mut keys, button.key(), *down);
                    let extra = match button {
                        Button::X1 => 1 << 16,
                        Button::X2 => 2 << 16,
                        _ => 0,
                    };
                    let mut id = button.message() + !down as u32;
                    let wants_double = state.class_of(&state.windows[&hwnd]).style & CS_DBLCLKS != 0;
                    if *down && wants_double && is_double(state, hwnd, *button, input) {
                        id = button.message() + 2;
                    }
                    message(hwnd, id, held_buttons(&keys) | extra, l)
                }
                What::Wheel { delta, horizontal } => {
                    let id = if *horizontal { WM_MOUSEHWHEEL } else { WM_MOUSEWHEEL };
                    let w = held_buttons(&keys) | (*delta as i16 as u16 as usize) << 16;
                    message(hwnd, id, w, pack(x, y)) // on the screen, unlike the others
                }
                _ => message(hwnd, WM_MOUSEMOVE, held_buttons(&keys), l),
            }
        }
    }
}
const DOUBLE_CLICK_TIME: u32 = 500;
fn is_double(state: &State, hwnd: Hwnd, button: Button, input: &Input) -> bool {
    const DISTANCE: i32 = 4;
    let queue = &state.queues[&thread::current_id()];
    queue.last_click.as_ref().is_some_and(|c| {
        c.hwnd == hwnd
            && c.button == button
            && input.time.wrapping_sub(c.time) <= DOUBLE_CLICK_TIME
            && (c.at.0 - input.at.0).abs() <= DISTANCE
            && (c.at.1 - input.at.1).abs() <= DISTANCE
    })
}
/// The MK_* flags for mouse messages.
fn held_buttons(keys: &[u8; 256]) -> usize {
    [(1, 1), (2, 2), (VK_SHIFT, 4), (VK_CONTROL, 8), (4, 0x10), (5, 0x20), (6, 0x40)]
        .iter()
        .filter(|(key, _)| keys[*key as usize] & DOWN != 0)
        .map(|(_, flag)| flag)
        .sum()
}

/// Posts the characters for a key message.
pub(super) fn translate(m: &Msg) -> bool {
    if !(WM_KEYDOWN..=WM_SYSKEYUP).contains(&m.message) {
        return false;
    }
    let mut state = state();
    let unicode = state.windows.get(&m.hwnd).is_none_or(|w| w.unicode);
    let queue = own_queue(&mut state);
    let (id, down) = match m.message {
        WM_KEYDOWN => (WM_CHAR, true),
        WM_SYSKEYDOWN => (WM_SYSCHAR, true),
        _ => (0, false),
    };
    if !down {
        return true;
    }
    let typed = queue.typed.take().filter(|(code, _)| usize::from(without_side(*code)) == m.w);
    let text = match typed {
        Some((_, text)) => text,
        None => character(m.w as u8, &queue.keys).into_iter().collect(),
    };
    let units: Vec<usize> = if unicode {
        text.iter().map(|u| (*u).into()).collect()
    } else {
        String::from_utf16_lossy(&text).bytes().map(|b| b.into()).collect()
    };
    for unit in units {
        post_to(&mut state, thread::current_id(), m.hwnd, id, unit, m.l);
    }
    true
}

// --- The keyboard ---

/// The US layout: what a key types without and with Shift.
fn on_key_cap(code: u8) -> Option<(u8, u8)> {
    Some(match code {
        b'A'..=b'Z' => (code + 32, code),
        b'0'..=b'9' => (code, b")!@#$%^&*("[(code - b'0') as usize]),
        0x60..=0x69 => (code - 0x30, code - 0x30),
        0x6a..=0x6f => {
            let c = b"*+,-./"[(code - 0x6a) as usize];
            (c, c)
        }
        0x08 | 0x09 | 0x0d | 0x1b | 0x20 => (code, code),
        0xba => (b';', b':'),
        0xbb => (b'=', b'+'),
        0xbc => (b',', b'<'),
        0xbd => (b'-', b'_'),
        0xbe => (b'.', b'>'),
        0xbf => (b'/', b'?'),
        0xc0 => (b'`', b'~'),
        0xdb => (b'[', b'{'),
        0xdc | 0xe2 => (b'\\', b'|'),
        0xdd => (b']', b'}'),
        0xde => (b'\'', b'"'),
        _ => return None,
    })
}
fn character(code: u8, keys: &[u8; 256]) -> Option<u16> {
    let held = |code: u8| keys[code as usize] & DOWN != 0;
    let (plain, shifted) = on_key_cap(code)?;
    if held(VK_CONTROL) && !held(VK_MENU) {
        return code.is_ascii_uppercase().then(|| u16::from(code - 64));
    }
    let caps = code.is_ascii_uppercase() && keys[VK_CAPITAL as usize] & TOGGLED != 0;
    Some(if held(VK_SHIFT) != caps { shifted } else { plain }.into())
}

unsafe extern "win64" fn GetKeyState(code: i32) -> i16 {
    let key = own_queue(&mut state()).keys[code as u8 as usize];
    ((key & DOWN) as i8 as i16) << 8 | i16::from(key & TOGGLED)
}
/// Whether a key is down for the messages that this thread has taken.
pub(super) fn is_held(code: i32) -> bool {
    own_queue(&mut state()).keys[code as u8 as usize] & DOWN != 0
}
unsafe extern "win64" fn GetAsyncKeyState(code: i32) -> i16 {
    let key = state().input.keys[code as u8 as usize];
    if key & DOWN != 0 { 0x8000u16 as i16 } else { 0 }
}
unsafe extern "win64" fn GetKeyboardState(out: *mut [u8; 256]) -> Bool {
    *out = own_queue(&mut state()).keys;
    1
}
unsafe extern "win64" fn SetKeyboardState(keys: *const [u8; 256]) -> Bool {
    own_queue(&mut state()).keys = *keys;
    1
}
unsafe extern "win64" fn MapVirtualKeyW(code: u32, how: u32) -> u32 {
    let from_scan = || cocoa::key_for_scan(code as u8, code >> 8 & 0xff == 0xe0);
    match how {
        0 => cocoa::key_for(code as u8).scan.into(),
        1 => from_scan().map_or(0, |k| without_side(k.code).into()),
        2 => on_key_cap(code as u8).map_or(0, |(c, _)| c.to_ascii_uppercase().into()),
        3 => from_scan().map_or(0, |k| k.code.into()),
        4 => {
            let key = cocoa::key_for(code as u8);
            u32::from(key.scan) | if key.extended { 0xe000 } else { 0 }
        }
        _ => 0,
    }
}
unsafe extern "win64" fn MapVirtualKeyA(code: u32, how: u32) -> u32 {
    MapVirtualKeyW(code, how)
}
unsafe extern "win64" fn MapVirtualKeyExA(code: u32, how: u32, _layout: usize) -> u32 {
    MapVirtualKeyW(code, how)
}
unsafe extern "win64" fn MapVirtualKeyExW(code: u32, how: u32, _layout: usize) -> u32 {
    MapVirtualKeyW(code, how)
}
unsafe extern "win64" fn VkKeyScanW(c: u16) -> i16 {
    const NONE: i16 = -1;
    let find = |code: u8| {
        let (plain, shifted) = on_key_cap(code)?;
        let with_shift = u16::from(shifted) == c && plain != shifted;
        (u16::from(plain) == c || with_shift).then_some(i16::from(code) | i16::from(with_shift) << 8)
    };
    (1..=0xfe).find_map(find).unwrap_or(NONE)
}
unsafe extern "win64" fn VkKeyScanA(c: u8) -> i16 {
    VkKeyScanW(c.into())
}
pub(super) fn key_name(l: i32) -> String {
    let Some(key) = cocoa::key_for_scan((l >> 16) as u8, l >> 24 & 1 != 0) else { return String::new() };
    let name = match key.code {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0d => if key.extended { "Num Enter" } else { "Enter" },
        0x14 => "Caps Lock",
        0x1b => "Esc",
        0x20 => "Space",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2d => "Insert",
        0x2e => "Delete",
        0x5b => "Left Windows",
        0x5c => "Right Windows",
        0x90 => "Num Lock",
        0xa0 => "Shift",
        0xa1 => "Right Shift",
        0xa2 => "Ctrl",
        0xa3 => "Right Ctrl",
        0xa4 => "Alt",
        0xa5 => "Right Alt",
        code @ 0x70..=0x87 => return format!("F{}", code - 0x6f),
        code @ 0x60..=0x6f => return format!("Num {}", on_key_cap(code).unwrap().0 as char),
        code => return on_key_cap(code).map_or(String::new(), |(c, _)| c.to_ascii_uppercase().into_string()),
    };
    name.into()
}
trait IntoString {
    fn into_string(self) -> String;
}
impl IntoString for u8 {
    fn into_string(self) -> String {
        (self as char).to_string()
    }
}
unsafe extern "win64" fn GetKeyNameTextA(l: i32, out: *mut u8, room: i32) -> i32 {
    give_text(key_name(l).as_bytes(), out, room)
}
unsafe extern "win64" fn GetKeyNameTextW(l: i32, out: *mut u16, room: i32) -> i32 {
    give_text(&key_name(l).encode_utf16().collect::<Vec<_>>(), out, room)
}
unsafe extern "win64" fn ToUnicode(
    code: u32, _scan: u32, keys: *const [u8; 256], out: *mut u16, room: i32, _flags: u32,
) -> i32 {
    let none = [0; 256];
    match character(code as u8, keys.as_ref().unwrap_or(&none)) {
        Some(c) if room > 0 => {
            *out = c;
            1
        }
        _ => 0,
    }
}
unsafe extern "win64" fn ToUnicodeEx(
    code: u32, scan: u32, keys: *const [u8; 256], out: *mut u16, room: i32, flags: u32, _layout: usize,
) -> i32 {
    ToUnicode(code, scan, keys, out, room, flags)
}
unsafe extern "win64" fn ToAscii(code: u32, scan: u32, keys: *const [u8; 256], out: *mut u16, flags: u32) -> i32 {
    ToUnicode(code, scan, keys, out, 1, flags)
}
unsafe extern "win64" fn ToAsciiEx(
    code: u32, scan: u32, keys: *const [u8; 256], out: *mut u16, flags: u32, _layout: usize,
) -> i32 {
    ToAscii(code, scan, keys, out, flags)
}
const US_LAYOUT: usize = 0x0409_0409;
pub(crate) unsafe extern "win64" fn GetKeyboardLayout(_thread: u32) -> usize {
    US_LAYOUT
}
unsafe extern "win64" fn GetKeyboardLayoutList(room: i32, out: *mut usize) -> i32 {
    if room > 0 {
        *out = US_LAYOUT;
    }
    1
}
/// There is only one layout. Windows also answers with the usual one if it does not have the wanted one.
unsafe extern "win64" fn LoadKeyboardLayoutA(_name: *const u8, _flags: u32) -> usize {
    US_LAYOUT
}
unsafe extern "win64" fn LoadKeyboardLayoutW(_name: *const u16, _flags: u32) -> usize {
    US_LAYOUT
}
/// The last layout cannot be unloaded.
unsafe extern "win64" fn UnloadKeyboardLayout(_layout: usize) -> Bool {
    0
}
unsafe extern "win64" fn VkKeyScanExA(c: u8, _layout: usize) -> i16 {
    VkKeyScanA(c)
}
unsafe extern "win64" fn VkKeyScanExW(c: u16, _layout: usize) -> i16 {
    VkKeyScanW(c)
}
unsafe extern "win64" fn GetKeyboardType(what: i32) -> i32 {
    match what {
        0 => 4,  // an enhanced keyboard with 101 or 102 keys
        2 => 12, // function keys
        _ => 0,
    }
}

// --- Simulated input ---

#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}
#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct KeyInput {
    code: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra: usize,
}
#[repr(C)]
union InputData {
    mouse: MouseInput,
    key: KeyInput,
}
#[repr(C)]
struct SimulatedInput {
    kind: u32,
    data: InputData,
}
narrow::unknown!(SimulatedInput);

/// Only reaches the windows of this process.
fn simulate_key(k: KeyInput) {
    const EXTENDED: u32 = 1;
    const KEY_UP: u32 = 2;
    const UNICODE: u32 = 4;
    const SCAN_CODE: u32 = 8;
    let (target, held) = {
        let state = state();
        (state.foreground, state.input.keys)
    };
    let down = k.flags & KEY_UP == 0;
    if k.flags & UNICODE != 0 {
        let key = Key { code: VK_PACKET, scan: 0, extended: false };
        return deliver(target, Event::Key { key, down, repeated: false, text: Some(vec![k.scan]) });
    }
    let extended = k.flags & EXTENDED != 0;
    let key = if k.flags & SCAN_CODE != 0 {
        cocoa::key_for_scan(k.scan as u8, extended)
    } else {
        // Without a side, the left one is meant.
        let code = match k.code as u8 {
            c @ VK_SHIFT..=VK_MENU => 0xa0 + (c - VK_SHIFT) * 2 + extended as u8,
            c => c,
        };
        Some(cocoa::key_for(code))
    };
    if let Some(key) = key {
        let repeated = down && held[key.code as usize] & DOWN != 0;
        deliver(target, Event::Key { key, down, repeated, text: None });
    }
}
fn simulate_mouse(m: MouseInput) {
    const MOVE: u32 = 1;
    const WHEEL: u32 = 0x800;
    const H_WHEEL: u32 = 0x1000;
    const ABSOLUTE: u32 = 0x8000;
    let (foreground, mut at, software) = {
        let state = state();
        (state.foreground, state.input.cursor, state.input.software.is_some())
    };
    if m.flags & MOVE != 0 {
        let screen = cocoa::screen();
        let old = at;
        // Absolute positions go from 0 to 65535 over the whole screen.
        let part = |value: i32, size: i32| ((i64::from(value) * i64::from(size) + 0x8000) >> 16) as i32;
        at = if m.flags & ABSOLUTE != 0 {
            (part(m.dx, screen.width()), part(m.dy, screen.height()))
        } else {
            (at.0 + m.dx, at.1 + m.dy)
        };
        at = (at.0.clamp(screen.left, screen.right - 1), at.1.clamp(screen.top, screen.bottom - 1));
        if !software {
            cocoa::move_cursor(at.0, at.1);
        }
        let (dx, dy) = if m.flags & ABSOLUTE != 0 { (at.0 - old.0, at.1 - old.1) } else { (m.dx, m.dy) };
        let event = Event::Move { x: at.0, y: at.1, dx: dx.into(), dy: dy.into(), injected: true };
        deliver(window_under(at, foreground), event);
    }
    let target = window_under(at, foreground);
    let (x, y) = at;
    let extra_button = if m.data & 1 != 0 { Button::X1 } else { Button::X2 };
    for (flag, button) in [(2, Button::Left), (8, Button::Right), (0x20, Button::Middle), (0x80, extra_button)] {
        for (flag, down) in [(flag, true), (flag << 1, false)] {
            if m.flags & flag != 0 {
                deliver(target, Event::Button { x, y, button, down });
            }
        }
    }
    if m.flags & (WHEEL | H_WHEEL) != 0 {
        deliver(target, Event::Wheel { x, y, delta: m.data as i32, horizontal: m.flags & H_WHEEL != 0 });
    }
}
/// The top-level window at a point, or `otherwise`.
fn window_under(at: Point, otherwise: Hwnd) -> Hwnd {
    let state = state();
    state.order.iter().copied().find(|h| state.window_at(*h, at.0, at.1).is_some()).unwrap_or(otherwise)
}
unsafe extern "win64" fn SendInput(n: u32, list: *const SimulatedInput, _size: i32) -> u32 {
    for i in 0..n as usize {
        let input = &*list.add(i);
        match input.kind {
            0 => simulate_mouse(input.data.mouse),
            1 => simulate_key(input.data.key),
            _ => {}
        }
    }
    n
}
unsafe extern "win64" fn keybd_event(code: u8, scan: u8, flags: u32, extra: usize) {
    simulate_key(KeyInput { code: code.into(), scan: scan.into(), flags, time: 0, extra })
}
unsafe extern "win64" fn mouse_event(flags: u32, dx: i32, dy: i32, data: u32, extra: usize) {
    simulate_mouse(MouseInput { dx, dy, data, flags, time: 0, extra })
}
unsafe extern "win64" fn BlockInput(_block: Bool) -> Bool {
    0
}
unsafe extern "win64" fn RegisterTouchWindow(_hwnd: Hwnd, _flags: u32) -> Bool {
    0
}

// --- The mouse ---

unsafe extern "win64" fn SetCapture(hwnd: Hwnd) -> Hwnd {
    if !is_own(hwnd) {
        return 0;
    }
    let previous = {
        let mut state = state();
        state.input.set_captured(true);
        std::mem::replace(&mut own_queue(&mut state).capture, hwnd)
    };
    if previous != 0 {
        send(previous, WM_CAPTURECHANGED, 0, hwnd as isize, true);
    }
    previous
}
unsafe extern "win64" fn ReleaseCapture() -> Bool {
    let previous = {
        let mut state = state();
        state.input.set_captured(false);
        std::mem::take(&mut own_queue(&mut state).capture)
    };
    if previous != 0 {
        send(previous, WM_CAPTURECHANGED, 0, 0, true);
    }
    1
}
pub(super) fn is_key_down(code: u8) -> bool {
    unsafe { GetKeyState(code as i32) < 0 }
}
pub(super) fn set_capture(hwnd: Hwnd) -> Hwnd {
    unsafe { SetCapture(hwnd) }
}
pub(super) fn release_capture() -> Bool {
    unsafe { ReleaseCapture() }
}
pub(super) fn get_capture() -> Hwnd {
    unsafe { GetCapture() }
}
unsafe extern "win64" fn GetCapture() -> Hwnd {
    own_queue(&mut state()).capture
}
#[repr(C)]
struct TrackMouse {
    size: u32,
    flags: u32,
    hwnd: Hwnd,
    hover_time: u32,
}
narrow::sized_shape!(TrackMouse { size: u32, flags: u32, hwnd: Hwnd, hover_time: u32 });
/// The name of the same function in comctl32, from the time when Windows itself did not have it.
unsafe extern "win64" fn _TrackMouseEvent(t: *mut TrackMouse) -> Bool {
    TrackMouseEvent(t)
}
/// Hovering is not reported.
unsafe extern "win64" fn TrackMouseEvent(t: *mut TrackMouse) -> Bool {
    const TME_LEAVE: u32 = 2;
    const TME_CANCEL: u32 = 0x8000_0000;
    let t = &*t;
    if t.flags & TME_LEAVE != 0 {
        own_queue(&mut state()).tracked = if t.flags & TME_CANCEL != 0 { 0 } else { t.hwnd };
    }
    1
}
unsafe extern "win64" fn GetDoubleClickTime() -> u32 {
    DOUBLE_CLICK_TIME
}
unsafe extern "win64" fn SwapMouseButton(_swap: Bool) -> Bool {
    0
}
pub unsafe extern "win64" fn GetCursorPos(out: *mut Point) -> Bool {
    let (held, at) = {
        let state = state();
        (state.input.held, state.input.cursor)
    };
    *out = if held || cocoa::hidden() { at } else { cocoa::cursor_position() };
    1
}
/// LASTINPUTINFO: its size, and when this program last got some input, as GetTickCount tells it.
unsafe extern "win64" fn GetLastInputInfo(out: *mut [u32; 2]) -> Bool {
    (*out)[1] = LAST_INPUT.load(std::sync::atomic::Ordering::Relaxed);
    1
}
pub unsafe extern "win64" fn SetCursorPos(x: i32, y: i32) -> Bool {
    {
        let mut state = state();
        if !state.input.steered && state.input.clip.is_some() && !state.input.is_cursor_shown() {
            state.input.steered = true;
            state.input.hold_cursor();
        }
    }
    move_cursor(x, y)
}
fn move_cursor(x: i32, y: i32) -> Bool {
    let (old, (x, y), software) = {
        let mut state = state();
        let software = state.input.software.is_some();
        let at = state.input.clip.map_or((x, y), |r| nearest(r, x, y));
        (std::mem::replace(&mut state.input.cursor, at), at, software)
    };
    if !software {
        cocoa::move_cursor(x, y);
    }
    if old != (x, y) {
        // Windows reports this like any other movement, but not as raw input.
        let mut state = state();
        let root = state.foreground;
        if let Some(thread) = state.windows.get(&root).map(|w| w.thread) {
            push(&mut state, thread, root, What::Move);
        }
    }
    1
}
/// The point of a rectangle that is nearest to another one. A rectangle without a size is a point.
fn nearest(r: Rect, x: i32, y: i32) -> Point {
    (x.clamp(r.left, r.left.max(r.right - 1)), y.clamp(r.top, r.top.max(r.bottom - 1)))
}
/// The cursor is at the same point of macOS, which is another pixel now, and an area for it counted in the old ones.
pub fn screen_changed() {
    state().input.clip = None;
    find_cursor();
}
/// The same when the program has not changed the screen, and its area for the cursor is still right.
pub fn find_cursor() {
    let at = if cocoa::hidden() { None } else { Some(cocoa::cursor_position()) };
    let mut state = state();
    if let Some(at) = at {
        state.input.cursor = at;
    }
    state.input.hold_cursor();
}
/// Games that turn a camera keep the cursor in a rectangle without a size.
unsafe extern "win64" fn ClipCursor(r: *const Rect) -> Bool {
    let clip = r.as_ref().copied();
    if clip.is_some_and(|r| r.left > r.right || r.top > r.bottom) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let mut at = (0, 0);
    GetCursorPos(&mut at);
    let (x, y) = at;
    state().input.clip = clip;
    if let Some(clip) = clip.filter(|c| !c.contains(x, y)) {
        let (x, y) = nearest(clip, x, y);
        move_cursor(x, y);
    } else {
        state().input.cursor = at;
    }
    let mut state = state();
    state.input.front = state.windows.get(&state.foreground).and_then(|w| w.native);
    state.input.hold_cursor();
    1
}
unsafe extern "win64" fn GetClipCursor(out: *mut Rect) -> Bool {
    *out = state().input.clip.unwrap_or_else(cocoa::screen);
    1
}

// --- The cursor ---

/// Handles of the system's cursors are their numbers plus this.
const CURSORS: usize = 0x0184_0000;
const ARROW: usize = 32512;

/// Programs that draw a cursor of their own, but leave the arrow of Windows visible above it.
const WITH_OWN_CURSOR: [&str; 1] = ["pragmata_sketchbook.exe"];

fn shape(cursor: usize) -> cocoa::Cursor {
    if let Some(picture) = cursors::picture(cursor) {
        return cocoa::Cursor::Picture(picture);
    }
    cocoa::Cursor::System(match cursor.wrapping_sub(CURSORS) {
        32513 => "IBeamCursor\0",
        32515 => "crosshairCursor\0",
        32644 => "resizeLeftRightCursor\0",
        32645 => "resizeUpDownCursor\0",
        32646 => "openHandCursor\0",
        32648 => "operationNotAllowedCursor\0",
        32649 => "pointingHandCursor\0",
        _ => "arrowCursor\0", // also stands for cursors in the resources of the program
    })
}
impl Shared {
    /// The cursor that counts now.
    fn current_shape(&self) -> usize {
        if self.device_shown && self.device_shape != 0 { self.device_shape } else { self.shape }
    }
    fn is_cursor_shown(&self) -> bool {
        if self.device_shown && self.device_shape != 0 {
            return true;
        }
        let is_drawn = self.shape == CURSORS + ARROW && WITH_OWN_CURSOR.contains(&&crate::loader::program().name[..]);
        self.shape != 0 && self.shown >= 0 && !is_drawn && !self.hidden_shapes.contains(&self.shape)
    }
    /// Keeps the cursor where the program wants it. Games that turn a camera choose a single point, or hide it and
    /// put it back again and again: then only the movements count, and the real cursor is held where it is.
    /// Others hide it and read the movements as raw input, see `turns`.
    /// A visible software cursor also uses relative movements. Being hidden is not enough, since some
    /// programs hide it for a moment only, and it would get stuck.
    fn hold_cursor(&mut self) {
        let clip = self.clip.filter(|_| self.active || cocoa::hidden());
        let is_point = |r: &Rect| r.width() <= 1 && r.height() <= 1;
        let was_held = self.held;
        self.steered &= clip.is_some() && !self.is_cursor_shown();
        let turns = self.turns();
        self.held = turns || self.software.is_some() || clip.as_ref().is_some_and(|r| is_point(r) || self.steered);
        if turns && !was_held && !cocoa::hidden() {
            self.cursor = cocoa::cursor_position();
        }
        cocoa::hold_cursor(self.held);
        if was_held && !self.held && self.active {
            cocoa::move_cursor(self.cursor.0, self.cursor.1);
        }
        if let Some(clip) = clip.filter(|_| self.held && !cocoa::hidden()) {
            // Movements only arrive while the real cursor is above our window, and the area may have changed.
            let at = cocoa::cursor_position();
            if nearest(clip, at.0, at.1) != at {
                let (x, y) = nearest(clip, self.cursor.0, self.cursor.1);
                cocoa::move_cursor(x, y);
            }
        }
        if let Some(front) = self.front {
            cocoa::confine_cursor(front, clip.filter(|_| !self.held));
        }
    }
    /// Whether the hidden cursor only stands for the movements of the mouse. It would open the menu bar of macOS at the
    /// top of the screen, and stop there. The program still sees it move while it is held.
    fn turns(&self) -> bool {
        (self.active || cocoa::hidden()) && !self.is_cursor_shown() && self.raw_mouse.is_some()
            && (self.clip.is_some() || self.captured || self.full)
    }
    pub(super) fn set_captured(&mut self, on: bool) {
        if std::mem::replace(&mut self.captured, on) != on {
            self.hold_cursor();
        }
    }
    fn release_layer(&mut self, layer: usize) {
        if self.software == Some(layer) {
            self.software = None;
            self.hold_cursor();
            self.apply_cursor();
        }
    }
    fn apply_cursor(&mut self) {
        let wanted = self.is_cursor_shown().then(|| shape(self.current_shape()));
        if self.software.is_some() && matches!(wanted, Some(cocoa::Cursor::Picture(_))) {
            return;
        }
        if self.software.take().is_some() {
            self.hold_cursor();
        }
        if self.applied != Some(wanted) {
            self.applied = Some(wanted);
            cocoa::set_cursor(wanted);
            self.hold_cursor();
        }
    }
    /// Outside of our windows the cursor is always visible.
    fn leave(&mut self) {
        if self.software.take().is_some() {
            self.hold_cursor();
        }
        if self.applied == Some(None) {
            cocoa::set_cursor(Some(shape(CURSORS + ARROW)));
        }
        self.applied = None;
    }
}

/// AppKit reports points. Scale before rounding so half a point still moves one Retina pixel.
fn pointer_move(old: Point, delta: (f64, f64), scale: (f64, f64), bounds: Rect) -> Point {
    let x = old.0.saturating_add((delta.0 * scale.0).round() as i32);
    let y = old.1.saturating_add((delta.1 * scale.1).round() as i32);
    nearest(bounds, x, y)
}
#[test]
fn pointer_uses_retina_pixels_and_stops_at_the_edges() {
    let bounds = Rect::new(0, 0, 2600, 1626);
    let movement = |at, delta| pointer_move(at, delta, (2.0, 2.0), bounds);
    assert_eq!(movement((100, 50), (0.5, -0.5)), (101, 49));
    assert_eq!(movement((100, 50), (-80.0, 900.0)), (0, 1625));
    assert_eq!(movement((0, 1625), (1.0, -1.0)), (2, 1623));
}
#[test]
fn a_hidden_cursor_is_held_while_a_game_reads_raw_movements() {
    let raw = RawTarget { hwnd: 0, replaces: false };
    let input = |shape, full, captured| Shared { shape, full, captured, active: true, raw_mouse: Some(raw), ..Shared::new((0, 0)) };
    assert!(input(0, true, false).turns() && input(0, false, true).turns());
    // A visible cursor, a window that is left by it, and a game that only reads the usual messages.
    assert!(!input(1, true, true).turns() && !input(0, false, false).turns());
    assert!(!Shared { raw_mouse: None, ..input(0, true, true) }.turns());
}
#[test]
fn software_cursor_needs_no_game_profile() {
    // No Windows executable is loaded in this test.
    let disabled = std::env::var_os("SUTTUNG_SOFTWARE_CURSOR").is_some_and(|value| value == "0");
    assert_eq!(software_cursor_enabled(), !disabled);
}
fn software_cursor_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("SUTTUNG_SOFTWARE_CURSOR").is_none_or(|value| value != "0"))
}
pub fn release_cursor(layer: usize) {
    if software_cursor_enabled() {
        state().input.release_layer(layer);
    }
}
/// Only a full screen window can keep the real pointer still without trapping it in a window.
pub fn frame_cursor(hwnd: Hwnd, layer: usize, can_draw: bool) -> Option<gunnlod::Cursor> {
    let mut state = state();
    let screen = cocoa::shown();
    let full = state.foreground == hwnd && state.client_on_screen(hwnd) == screen;
    let input = &mut state.input;
    if std::mem::replace(&mut input.full, full) != full {
        input.hold_cursor();
    }
    if !software_cursor_enabled() {
        return None;
    }
    let picture = if full && can_draw && input.active && input.is_cursor_shown() {
        cursors::picture(input.current_shape())
    } else { None };
    let Some(picture) = picture else {
        input.release_layer(layer);
        return None;
    };
    if input.software != Some(layer) {
        if !input.held {
            let (x, y) = cocoa::cursor_position();
            input.cursor = nearest(input.clip.unwrap_or(screen), x, y);
        }
        input.software = Some(layer);
        input.applied = Some(None);
        cocoa::set_cursor(None);
        input.hold_cursor();
    }
    let (x, y) = input.cursor;
    let (sx, sy) = cocoa::scale();
    let (w, h) = (screen.width() as f32, screen.height() as f32);
    Some(gunnlod::Cursor {
        width: picture.width, height: picture.height, pixels: &picture.pixels,
        place: [
            (x as f32 - picture.hot.0 as f32 * sx as f32) / w, (y as f32 - picture.hot.1 as f32 * sy as f32) / h,
            picture.width as f32 * sx as f32 / w, picture.height as f32 * sy as f32 / h,
        ],
    })
}
pub(super) fn set_cursor(cursor: usize) -> usize {
    let mut state = state();
    let old = std::mem::replace(&mut state.input.shape, cursor);
    state.input.apply_cursor();
    old
}
/// For Direct3D 8 and 9. The pixels have blue first.
pub fn set_device_cursor(pixels: &[u8], width: u32, height: u32, hot_x: u32, hot_y: u32) {
    let shape = cursors::from_pixels(pixels, width as usize, height as usize, (hot_x as usize, hot_y as usize));
    let mut state = state();
    state.input.device_shape = shape;
    state.input.apply_cursor();
}
/// Returns whether it was shown before.
pub fn show_device_cursor(on: bool) -> bool {
    let mut state = state();
    let old = std::mem::replace(&mut state.input.device_shown, on);
    state.input.apply_cursor();
    old
}
pub fn move_device_cursor(x: i32, y: i32) {
    unsafe { SetCursorPos(x, y) };
}
/// Lets the window under the mouse choose the cursor.
pub(super) fn update_cursor(hwnd: Hwnd, message: u32) {
    const HTCLIENT: isize = 1;
    send(hwnd, WM_SETCURSOR, hwnd, HTCLIENT | (message as isize) << 16, true);
    state().input.apply_cursor();
}
unsafe extern "win64" fn SetCursor(cursor: usize) -> usize {
    set_cursor(cursor)
}
unsafe extern "win64" fn GetCursor() -> usize {
    state().input.shape
}
unsafe extern "win64" fn ShowCursor(show: Bool) -> i32 {
    let mut state = state();
    state.input.shown += if show != 0 { 1 } else { -1 };
    state.input.apply_cursor();
    state.input.shown
}
#[repr(C)]
struct CursorInfo {
    size: u32,
    flags: u32,
    cursor: usize,
    at: Point,
}
narrow::sized_shape!(CursorInfo { size: u32, flags: u32, cursor: usize, at: Point });
unsafe extern "win64" fn GetCursorInfo(out: *mut CursorInfo) -> Bool {
    let mut at = (0, 0);
    GetCursorPos(&mut at);
    let state = state();
    *out = CursorInfo {
        size: size_of::<CursorInfo>() as u32, flags: (state.input.shown >= 0) as u32, cursor: state.input.shape, at,
    };
    1
}
/// Cursors from the resources of the program look like an arrow.
unsafe extern "win64" fn LoadCursorA(_instance: usize, name: usize) -> usize {
    CURSORS + if name < 0x1_0000 { name } else { ARROW }
}
unsafe extern "win64" fn LoadCursorW(instance: usize, name: usize) -> usize {
    LoadCursorA(instance, name)
}
pub(super) fn load_cursor(name: usize) -> usize {
    unsafe { LoadCursorA(0, name) }
}
/// The picture only matters if it is empty: programs hide the cursor that way.
unsafe extern "win64" fn CreateCursor(
    _instance: usize, _x: i32, _y: i32, width: i32, height: i32, and: *const u8, xor: *const u8,
) -> usize {
    let bytes = (width.max(0) as usize).div_ceil(16) * 2 * height.max(0) as usize;
    let empty = (0..bytes).all(|i| *and.add(i) == 0xff && *xor.add(i) == 0);
    let mut state = state();
    let handle = CURSORS + 0x1_0000 + state.input.hidden_shapes.len();
    if !empty {
        return CURSORS + ARROW;
    }
    state.input.hidden_shapes.push(handle);
    handle
}
unsafe extern "win64" fn DestroyCursor(_cursor: usize) -> Bool {
    1
}

// --- Raw input ---

#[derive(Clone, std::marker::Copy)]
struct RawTarget {
    /// 0 stands for the window with the focus.
    hwnd: Hwnd,
    /// Whether the usual messages are left out.
    replaces: bool,
}
#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct RawInput {
    kind: u32,
    size: u32,
    device: Handle,
    w: usize,
    data: [u8; 24],
}
narrow::shape!(RawInput { kind: u32, size: u32, device: Handle, w: usize, data: [u8; 24] });
pub(super) const RAW_MOUSE: Handle = 0x1_0001;
const RAW_KEYBOARD: Handle = 0x1_0003;
/// How many bytes are in front of the data.
fn raw_header() -> u32 {
    if narrow::is_on() { 16 } else { 24 }
}
impl RawInput {
    fn mouse(dx: i32, dy: i32, buttons: u16, button_data: u16) -> RawInput {
        let mut data = [0; 24];
        data[4..6].copy_from_slice(&buttons.to_le_bytes());
        data[6..8].copy_from_slice(&button_data.to_le_bytes());
        data[12..16].copy_from_slice(&dx.to_le_bytes());
        data[16..20].copy_from_slice(&dy.to_le_bytes());
        RawInput { kind: 0, size: raw_header() + 24, device: RAW_MOUSE, w: 0, data }
    }
    fn keyboard(key: Key, down: bool) -> RawInput {
        let mut data = [0; 24];
        data[0] = key.scan;
        data[2] = !down as u8 | (key.extended as u8) << 1;
        data[6] = without_side(key.code);
        data[8..12].copy_from_slice(&if down { WM_KEYDOWN } else { WM_KEYUP }.to_le_bytes());
        RawInput { kind: 1, size: raw_header() + 16, device: RAW_KEYBOARD, w: 0, data }
    }
}
fn raw_event(state: &mut State, thread: u32, root: Hwnd, target: RawTarget, data: RawInput) {
    const KEPT: usize = 1024;
    const FIRST: usize = 0x100;
    let focus = state.queues.get(&thread).map_or(0, |q| q.focus);
    let hwnd = [target.hwnd, focus, root].into_iter().find(|h| *h != 0).unwrap();
    let Some(thread) = state.windows.get(&hwnd).map(|w| w.thread) else { return };
    state.input.raw_created += 1;
    let handle = FIRST + state.input.raw_created;
    state.input.raw_data.push_back((handle, data));
    if state.input.raw_data.len() > KEPT {
        state.input.raw_data.pop_front();
    }
    push(state, thread, hwnd, What::Raw { data: handle });
}
#[repr(C)]
struct RawDevice {
    page: u16,
    usage: u16,
    flags: u32,
    hwnd: Hwnd,
}
narrow::shape!(RawDevice { page: u16, usage: u16, flags: u32, hwnd: Hwnd });
unsafe extern "win64" fn RegisterRawInputDevices(list: narrow::List<RawDevice>, n: u32, _size: u32) -> Bool {
    const RIDEV_REMOVE: u32 = 1;
    const RIDEV_NOLEGACY: u32 = 0x30;
    const GENERIC: u16 = 1;
    const MOUSE: u16 = 2;
    const KEYBOARD: u16 = 6;
    let mut state = state();
    for device in list.to_vec(n as usize) {
        let target = (device.flags & RIDEV_REMOVE == 0)
            .then_some(RawTarget { hwnd: device.hwnd, replaces: device.flags & RIDEV_NOLEGACY == RIDEV_NOLEGACY });
        match (device.page, device.usage) {
            (GENERIC, MOUSE) => state.input.raw_mouse = target,
            (GENERIC, KEYBOARD) => state.input.raw_keyboard = target,
            _ => {} // game controllers and others never report anything
        }
    }
    state.input.hold_cursor();
    1
}
unsafe extern "win64" fn GetRawInputData(handle: usize, what: u32, out: *mut u8, size: *mut u32, _header: u32) -> u32 {
    const RID_HEADER: u32 = 0x1000_0005;
    let state = state();
    let Some((_, data)) = state.input.raw_data.iter().find(|(h, _)| *h == handle) else {
        return fail(ERROR_INVALID_PARAMETER, u32::MAX);
    };
    let len = if what == RID_HEADER { raw_header() } else { data.size };
    if out.is_null() {
        *size = len;
        return 0;
    }
    if *size < len {
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
        *size = len;
        return fail(ERROR_INSUFFICIENT_BUFFER, u32::MAX);
    }
    narrow::types::lend(&mut { *data }, |data| std::ptr::copy_nonoverlapping(data as *const u8, out, len as usize));
    len
}
/// Takes the input of all WM_INPUT messages that wait in the queue, as far as there is room.
unsafe extern "win64" fn GetRawInputBuffer(out: *mut u8, size: *mut u32, _header: u32) -> u32 {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, u32::MAX);
    }
    super::messages::handle_events();
    let mut state = state();
    let state = &mut *state;
    let queue = own_queue(state);
    let handles = queue.input.iter().filter_map(|i| if let What::Raw { data } = i.what { Some(data) } else { None });
    let handles: Vec<usize> = handles.collect();
    let kept = &state.input.raw_data;
    let find = |handle: &usize| kept.iter().find(|(h, _)| h == handle).map(|(h, data)| (*h, *data));
    let waiting: Vec<(usize, RawInput)> = handles.iter().filter_map(find).collect();
    let first = waiting.first().map_or(0, |(_, data)| data.size);
    if out.is_null() {
        *size = first;
        return 0;
    }
    let mut used = 0;
    let mut taken = Vec::new();
    for (handle, data) in &waiting {
        let len = data.size as usize; // always a multiple of 8, as it must be
        if used + len > *size as usize {
            break;
        }
        narrow::types::lend(&mut { *data }, |data| std::ptr::copy_nonoverlapping(data as *const u8, out.add(used), len));
        used += len;
        taken.push(*handle);
    }
    if taken.is_empty() && !waiting.is_empty() {
        *size = first;
        return fail(ERROR_INSUFFICIENT_BUFFER, u32::MAX);
    }
    own_queue(state).input.retain(|i| !matches!(i.what, What::Raw { data } if taken.contains(&data)));
    taken.len() as u32
}
unsafe extern "win64" fn GetRawInputDeviceList(out: narrow::List<(Handle, u32)>, n: *mut u32, _size: u32) -> u32 {
    const DEVICES: [(Handle, u32); 2] = [(RAW_MOUSE, 0), (RAW_KEYBOARD, 1)];
    if out.is_null() {
        *n = 2;
        return 0;
    }
    if *n < 2 {
        *n = 2;
        return u32::MAX;
    }
    DEVICES.into_iter().enumerate().for_each(|(i, device)| out.set(i, device));
    2
}
/// The mouse has five buttons and two wheels, the keyboard is an ordinary one. Sizes of names count
/// characters.
unsafe fn device_info(device: Handle, what: u32, is_wide: bool, out: *mut u8, size: *mut u32) -> u32 {
    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    const RIDI_DEVICENAME: u32 = 0x2000_0007;
    const RIDI_DEVICEINFO: u32 = 0x2000_000b;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_INVALID_HANDLE: u32 = 6;
    let (name, numbers) = match device {
        RAW_MOUSE => (
            r"\\?\HID#VID_0000&PID_0001#1&0&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            [32, 0, 0, 5, 0, 1, 0, 0],
        ),
        RAW_KEYBOARD => (
            r"\\?\HID#VID_0000&PID_0002#1&0&0&0000#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}",
            [32, 1, 4, 0, 1, 12, 3, 104],
        ),
        _ => return fail(ERROR_INVALID_HANDLE, u32::MAX),
    };
    let (bytes, unit): (Vec<u8>, usize) = match what {
        RIDI_DEVICENAME if is_wide => (name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(), 2),
        RIDI_DEVICENAME => (name.bytes().chain([0]).collect(), 1),
        RIDI_DEVICEINFO => (numbers.into_iter().flat_map(u32::to_le_bytes).collect(), 1),
        RIDI_PREPARSEDDATA => (Vec::new(), 1), // these devices have none
        _ => return fail(ERROR_INVALID_PARAMETER, u32::MAX),
    };
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, u32::MAX);
    }
    let needed = (bytes.len() / unit) as u32;
    let room = std::mem::replace(&mut *size, needed);
    if out.is_null() {
        return 0;
    }
    if room < needed {
        return fail(ERROR_INSUFFICIENT_BUFFER, u32::MAX);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    needed
}
unsafe extern "win64" fn GetRawInputDeviceInfoA(device: Handle, what: u32, out: *mut u8, size: *mut u32) -> u32 {
    device_info(device, what, false, out, size)
}
unsafe extern "win64" fn GetRawInputDeviceInfoW(device: Handle, what: u32, out: *mut u8, size: *mut u32) -> u32 {
    device_info(device, what, true, out, size)
}
unsafe extern "win64" fn GetRegisteredRawInputDevices(_out: usize, n: *mut u32, _size: u32) -> u32 {
    *n = 0;
    0
}
unsafe extern "win64" fn DefRawInputProc(_list: usize, _n: i32, _header: u32) -> isize {
    0
}
