//! Window procedures: calling those of the program, and the default one.
use super::messages::{post, send_to_thread, Msg};
use super::*;
use crate::thread::returns::ENTRY_OFFSET;
use std::arch::asm;

const WM_PAINT: u32 = 0x0f;
const WM_CLOSE: u32 = 0x10;
const WM_QUERYOPEN: u32 = 0x13;
const WM_ERASEBKGND: u32 = 0x14;
const WM_SETCURSOR: u32 = 0x20;
const WM_MOUSEACTIVATE: u32 = 0x21;
const WM_NCHITTEST: u32 = 0x84;
const WM_SYSKEYDOWN: u32 = 0x104;
const WM_SYSCOMMAND: u32 = 0x112;
const WM_QUERYENDSESSION: u32 = 0x11;
const WM_PRINTCLIENT: u32 = 0x318;

api! {
    DefWindowProcA DefWindowProcW CallWindowProcA CallWindowProcW DispatchMessageA DispatchMessageW
    SendMessageA SendMessageW SendMessageTimeoutA SendMessageTimeoutW SendNotifyMessageA SendNotifyMessageW
    SetWindowTextA SetWindowTextW GetWindowTextA GetWindowTextW GetWindowTextLengthA GetWindowTextLengthW
    InternalGetWindowText DefDlgProcA DefDlgProcW
}

/// Calls a function of the program with up to four parameters.
pub fn call_program(f: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    if narrow::is_on() {
        return unsafe { narrow::call(f, &[a as u32, b as u32, c as u32, d as u32]) } as i32 as isize;
    }
    // The functions that it calls note their own entry in the same place, see `thread::returns`.
    unsafe {
        let entry: usize;
        asm!("mov {0}, gs:[0x30]", "mov {0}, [{0} + {1}]", out(reg) entry, const ENTRY_OFFSET,
            options(nostack, readonly, preserves_flags));
        let f: unsafe extern "win64" fn(usize, usize, usize, usize) -> isize = std::mem::transmute(f);
        let result = f(a, b, c, d);
        asm!("mov {1}, gs:[0x30]", "mov [{1} + {2}], {0}", in(reg) entry, out(reg) _, const ENTRY_OFFSET,
            options(nostack, preserves_flags));
        result
    }
}

/// Calls a window procedure, and converts texts if it uses another form than the sender.
pub(super) fn call(f: usize, to_unicode: bool, hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    let plain = |w: usize, l: isize| call_program(f, hwnd, message as usize, w, l as usize);
    if to_unicode == unicode || !matches!(message, WM_CREATE | WM_NCCREATE | WM_SETTEXT | WM_GETTEXT | WM_GETTEXTLENGTH) {
        return plain(w, l);
    }
    /// Text in the form that the procedure expects, with a NUL.
    unsafe fn convert(p: usize, unicode: bool) -> Vec<u16> {
        if unicode {
            let bytes = [str_w(p as *const u16).as_bytes(), &[0]].concat();
            bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)])).collect()
        } else {
            str_a(p as *const i8).encode_utf16().chain([0]).collect()
        }
    }
    unsafe {
        match message {
            WM_CREATE | WM_NCCREATE if l != 0 => {
                let mut c = narrow::types::read(l as *const CreateStruct);
                let (name, class);
                if c.name >= 0x1_0000 {
                    name = convert(c.name, unicode);
                    c.name = name.as_ptr() as usize;
                }
                if c.class >= 0x1_0000 {
                    class = convert(c.class, unicode);
                    c.class = class.as_ptr() as usize;
                }
                narrow::types::lend(&mut c, |l| plain(w, l as isize))
            }
            WM_SETTEXT if l != 0 => plain(w, convert(l as usize, unicode).as_ptr() as isize),
            WM_GETTEXT if w > 0 => {
                // A character has at most 3 bytes per UTF-16 unit.
                let mut buffer = vec![0u16; w * 3 + 1];
                plain(if to_unicode { w } else { w * 3 }, buffer.as_mut_ptr() as isize);
                let start = buffer.as_ptr() as usize;
                if unicode {
                    let text: Vec<u16> = str_a(start as *const i8).encode_utf16().collect();
                    give_text(&text, l as *mut u16, w as i32) as isize
                } else {
                    give_text(str_w(start as *const u16).as_bytes(), l as *mut u8, w as i32) as isize
                }
            }
            WM_GETTEXTLENGTH => {
                let text = &state().get(hwnd).map_or(Vec::new(), |w| w.text.clone());
                if unicode { text.len() as isize } else { String::from_utf16_lossy(text).len() as isize }
            }
            _ => plain(w, l),
        }
    }
}

/// Sends a message and waits for the answer. Must not be called while the state is locked.
pub(super) fn send(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    let Some((f, to_unicode, thread)) = state().get(hwnd).map(|w| (w.procedure, w.unicode, w.thread)) else { return 0 };
    if thread == thread::current_id() {
        return call(f, to_unicode, hwnd, message, w, l, unicode);
    }
    send_to_thread(thread, hwnd, message, w, l, unicode, crate::sync::INFINITE).unwrap_or(0)
}

const BROADCAST: Hwnd = 0xffff;
fn send_from_program(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    if hwnd == BROADCAST {
        let list = state().order.clone();
        for h in list {
            send(h, message, w, l, unicode);
        }
        return 1;
    }
    send(hwnd, message, w, l, unicode)
}
unsafe extern "win64" fn SendMessageA(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    send_from_program(hwnd, message, w, l, false)
}
unsafe extern "win64" fn SendMessageW(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    send_from_program(hwnd, message, w, l, true)
}
unsafe fn send_timeout(
    hwnd: Hwnd, message: u32, w: usize, l: isize, ms: u32, out: *mut isize, unicode: bool,
) -> isize {
    const ERROR_TIMEOUT: u32 = 1460;
    let Some(thread) = state().get(hwnd).map(|w| w.thread) else { return 0 };
    let result = if thread == thread::current_id() {
        Some(send(hwnd, message, w, l, unicode))
    } else {
        send_to_thread(thread, hwnd, message, w, l, unicode, ms)
    };
    let Some(result) = result else { return fail(ERROR_TIMEOUT, 0) };
    if !out.is_null() {
        *out = result;
    }
    1
}
unsafe extern "win64" fn SendMessageTimeoutA(
    hwnd: Hwnd, message: u32, w: usize, l: isize, _flags: u32, ms: u32, out: *mut isize,
) -> isize {
    send_timeout(hwnd, message, w, l, ms, out, false)
}
unsafe extern "win64" fn SendMessageTimeoutW(
    hwnd: Hwnd, message: u32, w: usize, l: isize, _flags: u32, ms: u32, out: *mut isize,
) -> isize {
    send_timeout(hwnd, message, w, l, ms, out, true)
}
/// Does not wait for other threads.
unsafe fn notify(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> Bool {
    let Some(thread) = state().get(hwnd).map(|w| w.thread) else { return 0 };
    if thread == thread::current_id() {
        send(hwnd, message, w, l, unicode);
    } else {
        messages::send_without_answer(thread, hwnd, message, w, l, unicode);
    }
    1
}
unsafe extern "win64" fn SendNotifyMessageA(hwnd: Hwnd, message: u32, w: usize, l: isize) -> Bool {
    notify(hwnd, message, w, l, false)
}
unsafe extern "win64" fn SendNotifyMessageW(hwnd: Hwnd, message: u32, w: usize, l: isize) -> Bool {
    notify(hwnd, message, w, l, true)
}

unsafe extern "win64" fn CallWindowProcA(f: usize, hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    call_program(f, hwnd, message as usize, w, l as usize)
}
unsafe extern "win64" fn CallWindowProcW(f: usize, hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    call_program(f, hwnd, message as usize, w, l as usize)
}
unsafe extern "win64" fn DispatchMessageA(m: *const Msg) -> isize {
    const WM_TIMER: u32 = 0x113;
    let m = &*m;
    if m.message == WM_TIMER && m.l != 0 {
        let time = crate::kernel32::ticks();
        return call_program(m.l as usize, m.hwnd, WM_TIMER as usize, m.w, time as usize);
    }
    if m.hwnd == 0 {
        return 0;
    }
    let Some((f, unicode)) = state().get(m.hwnd).map(|w| (w.procedure, w.unicode)) else { return 0 };
    call(f, unicode, m.hwnd, m.message, m.w, m.l, unicode)
}
pub(super) unsafe fn dispatch(m: *const Msg, _unicode: bool) -> isize {
    DispatchMessageA(m)
}
unsafe extern "win64" fn DispatchMessageW(m: *const Msg) -> isize {
    DispatchMessageA(m)
}

// --- Text ---

unsafe extern "win64" fn SetWindowTextA(hwnd: Hwnd, text: *const i8) -> Bool {
    send(hwnd, WM_SETTEXT, 0, text as isize, false) as Bool
}
unsafe extern "win64" fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> Bool {
    send(hwnd, WM_SETTEXT, 0, text as isize, true) as Bool
}
unsafe extern "win64" fn GetWindowTextA(hwnd: Hwnd, out: *mut u8, room: i32) -> i32 {
    if room <= 0 {
        return 0;
    }
    *out = 0;
    send(hwnd, WM_GETTEXT, room as usize, out as isize, false) as i32
}
unsafe extern "win64" fn GetWindowTextW(hwnd: Hwnd, out: *mut u16, room: i32) -> i32 {
    if room <= 0 {
        return 0;
    }
    *out = 0;
    send(hwnd, WM_GETTEXT, room as usize, out as isize, true) as i32
}
unsafe extern "win64" fn InternalGetWindowText(hwnd: Hwnd, out: *mut u16, room: i32) -> i32 {
    let text = state().get(hwnd).map_or(Vec::new(), |w| w.text.clone());
    give_text(&text, out, room)
}
unsafe extern "win64" fn GetWindowTextLengthA(hwnd: Hwnd) -> i32 {
    send(hwnd, WM_GETTEXTLENGTH, 0, 0, false) as i32
}
unsafe extern "win64" fn GetWindowTextLengthW(hwnd: Hwnd) -> i32 {
    send(hwnd, WM_GETTEXTLENGTH, 0, 0, true) as i32
}

// --- The default procedure ---

pub(super) unsafe fn default(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    const SC_CLOSE: usize = 0xf060;
    match message {
        WM_NCCREATE | WM_QUERYOPEN | WM_NCACTIVATE | WM_QUERYENDSESSION => 1,
        WM_SETTEXT => {
            let text = string(l as usize, unicode);
            let native = {
                let mut state = state();
                let Some(w) = state.get_mut(hwnd) else { return 0 };
                w.text = text.encode_utf16().collect();
                w.native
            };
            if let Some(native) = native {
                cocoa::set_title(native, text);
            }
            1
        }
        WM_GETTEXT => {
            let text = state().get(hwnd).map_or(Vec::new(), |w| w.text.clone());
            if unicode {
                give_text(&text, l as *mut u16, w as i32) as isize
            } else {
                give_text(String::from_utf16_lossy(&text).as_bytes(), l as *mut u8, w as i32) as isize
            }
        }
        WM_GETTEXTLENGTH => {
            let text = state().get(hwnd).map_or(Vec::new(), |w| w.text.clone());
            if unicode { text.len() as isize } else { String::from_utf16_lossy(&text).len() as isize }
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_PAINT => {
            paint::paint_nothing(hwnd);
            0
        }
        WM_ERASEBKGND | WM_PRINTCLIENT => paint::erase(hwnd, w) as isize,
        WM_WINDOWPOSCHANGED => {
            let p = narrow::types::read(l as *const WindowPos);
            let Some((client, style)) = state().windows.get(&hwnd).map(|w| (w.client(), w.style)) else { return 0 };
            if p.flags & SWP_NOCLIENTMOVE == 0 {
                send(hwnd, WM_MOVE, 0, pack(client.left, client.top), true);
            }
            if p.flags & SWP_NOCLIENTSIZE == 0 || p.flags & SWP_STATECHANGED != 0 {
                let how = if style & WS_MINIMIZE != 0 { 1 } else if style & WS_MAXIMIZE != 0 { 2 } else { 0 };
                send(hwnd, WM_SIZE, how, pack(client.width(), client.height()), true);
            }
            0
        }
        WM_ACTIVATE => {
            if w & 0xffff != 0 && w >> 16 == 0 {
                set_focus(hwnd);
            }
            0
        }
        _ if pointer::is_pointer(message) => {
            pointer::default(hwnd);
            0
        }
        WM_MOUSEACTIVATE => 1, // MA_ACTIVATE
        WM_NCHITTEST => {
            const HTCLIENT: isize = 1;
            const HTCAPTION: isize = 2;
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            let state = state();
            if state.client_on_screen(hwnd).contains(x, y) {
                HTCLIENT
            } else if state.on_screen(hwnd).contains(x, y) {
                HTCAPTION
            } else {
                0
            }
        }
        WM_SETCURSOR => {
            const HTCLIENT: isize = 1;
            let (parent, cursor) = {
                let state = state();
                let Some(w) = state.windows.get(&hwnd) else { return 0 };
                (w.parent, state.class_of(w).cursor)
            };
            // The parent may decide first.
            if parent != 0 && send(parent, WM_SETCURSOR, w, l, true) != 0 {
                return 1;
            }
            if l & 0xffff == HTCLIENT && cursor != 0 {
                input::set_cursor(cursor);
            }
            0
        }
        WM_SYSKEYDOWN => {
            const VK_F4: usize = 0x73;
            const ALT_IS_DOWN: isize = 1 << 29;
            if w == VK_F4 && l & ALT_IS_DOWN != 0 {
                let root = state().root(hwnd);
                post(root, WM_SYSCOMMAND, SC_CLOSE, 0);
            }
            0
        }
        WM_SYSCOMMAND => {
            const SC_MINIMIZE: usize = 0xf020;
            const SC_MAXIMIZE: usize = 0xf030;
            const SC_RESTORE: usize = 0xf120;
            match w & 0xfff0 {
                SC_CLOSE => drop(send(hwnd, WM_CLOSE, 0, 0, true)),
                SC_MINIMIZE => drop(show(hwnd, 6)),
                SC_MAXIMIZE => drop(show(hwnd, 3)),
                SC_RESTORE => drop(show(hwnd, 9)),
                _ => {}
            }
            0
        }
        _ => 0,
    }
}
pub unsafe extern "win64" fn DefWindowProcA(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    default(hwnd, message, w, l, false)
}
pub unsafe extern "win64" fn DefWindowProcW(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    default(hwnd, message, w, l, true)
}
pub(super) fn def_dlg_proc_w_addr() -> usize {
    narrow::address!(DefDlgProcW)
}
unsafe extern "win64" fn DefDlgProcA(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    dialogs::def_dlg_proc(hwnd, message, w, l, false)
}
unsafe extern "win64" fn DefDlgProcW(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    dialogs::def_dlg_proc(hwnd, message, w, l, true)
}
