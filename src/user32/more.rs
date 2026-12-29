//! Functions of user32 that only few programs need. Most of them have little to do here.
use super::*;

api! {
    GetWindowInfo GetProcessWindowStation GetUserObjectInformationA GetUserObjectInformationW GetThreadDesktop
    GetWindowDisplayAffinity SetWindowDisplayAffinity DisableProcessWindowsGhosting
    GetTouchInputInfo CloseTouchInputHandle RegisterTouchWindow UnregisterTouchWindow IsTouchWindow
    RegisterHotKey UnregisterHotKey LoadCursorFromFileW
    EnableMouseInPointer IsMouseInPointerEnabled GetPointerInfo GetKeyboardLayoutNameW
    DialogBoxParamA DialogBoxParamW SetDlgItemTextA SetDlgItemTextW DrawStateW LoadStringA LoadStringW
}

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

/// The mouse only sends its own messages, never those of pointers.
unsafe extern "win64" fn EnableMouseInPointer(enable: Bool) -> Bool {
    if enable != 0 { fail(ERROR_CALL_NOT_IMPLEMENTED, 0) } else { 1 }
}
unsafe extern "win64" fn IsMouseInPointerEnabled() -> Bool {
    0
}
unsafe extern "win64" fn GetPointerInfo(_pointer: u32, _out: usize) -> Bool {
    const ERROR_INVALID_PARAMETER: u32 = 87;
    fail(ERROR_INVALID_PARAMETER, 0)
}
unsafe extern "win64" fn GetKeyboardLayoutNameW(out: *mut u16) -> Bool {
    "00000409\0".encode_utf16().enumerate().for_each(|(i, c)| *out.add(i) = c);
    1
}

#[repr(C)]
struct WindowInfo {
    size: u32,
    window: Rect,
    client: Rect,
    style: u32,
    ex_style: u32,
    active: u32,
    borders: [u32; 2],
    class: u16,
    version: u16,
}
unsafe extern "win64" fn GetWindowInfo(hwnd: Hwnd, out: *mut WindowInfo) -> Bool {
    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    let mut window = Rect::default();
    let mut client = Rect::default();
    if GetWindowRect(hwnd, &mut window) == 0 || GetClientRect(hwnd, &mut client) == 0 {
        return 0;
    }
    MapWindowPoints(hwnd, 0, &mut client as *mut Rect as *mut _, 2);
    out.write(WindowInfo {
        size: size_of::<WindowInfo>() as u32,
        window,
        client,
        style: GetWindowLongW(hwnd, GWL_STYLE) as u32,
        ex_style: GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
        active: (GetForegroundWindow() == hwnd) as u32,
        borders: [0; 2],
        class: 0xc000,
        version: 0x0a00,
    });
    1
}

/// The session of the user, which can show windows.
const STATION: usize = 0x5e90_0000;
unsafe extern "win64" fn GetProcessWindowStation() -> usize {
    STATION
}
unsafe extern "win64" fn GetThreadDesktop(_thread: u32) -> usize {
    STATION
}
unsafe extern "win64" fn GetUserObjectInformationW(_object: usize, what: i32, out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    const FLAGS: i32 = 1;
    const NAME: i32 = 2;
    const VISIBLE: u32 = 1;
    let data: Vec<u8> = match what {
        FLAGS => [0, 0, VISIBLE].into_iter().flat_map(u32::to_le_bytes).collect(),
        NAME => "WinSta0\0".encode_utf16().flat_map(u16::to_le_bytes).collect(),
        _ => return fail(ERROR_CALL_NOT_IMPLEMENTED, 0),
    };
    if !needed.is_null() {
        *needed = data.len() as u32;
    }
    if (room as usize) < data.len() {
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    1
}
unsafe extern "win64" fn GetUserObjectInformationA(object: usize, what: i32, out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    GetUserObjectInformationW(object, what, out, room, needed)
}
unsafe extern "win64" fn GetWindowDisplayAffinity(_hwnd: Hwnd, out: *mut u32) -> Bool {
    *out = 0;
    1
}
unsafe extern "win64" fn SetWindowDisplayAffinity(_hwnd: Hwnd, _affinity: u32) -> Bool {
    1
}
unsafe extern "win64" fn DisableProcessWindowsGhosting() {}

// There are no touch screens.
unsafe extern "win64" fn GetTouchInputInfo(_input: usize, _count: u32, _out: usize, _size: i32) -> Bool {
    fail(ERROR_CALL_NOT_IMPLEMENTED, 0)
}
unsafe extern "win64" fn CloseTouchInputHandle(_input: usize) -> Bool {
    1
}
unsafe extern "win64" fn RegisterTouchWindow(_hwnd: Hwnd, _flags: u32) -> Bool {
    fail(ERROR_CALL_NOT_IMPLEMENTED, 0)
}
unsafe extern "win64" fn UnregisterTouchWindow(_hwnd: Hwnd) -> Bool {
    1
}
unsafe extern "win64" fn IsTouchWindow(_hwnd: Hwnd, _flags: usize) -> Bool {
    0
}

/// The keys belong to macOS and its programs.
unsafe extern "win64" fn RegisterHotKey(_hwnd: Hwnd, _id: i32, _modifiers: u32, _key: u32) -> Bool {
    fail(ERROR_CALL_NOT_IMPLEMENTED, 0)
}
unsafe extern "win64" fn UnregisterHotKey(_hwnd: Hwnd, _id: i32) -> Bool {
    1
}
unsafe extern "win64" fn LoadCursorFromFileW(_path: usize) -> usize {
    fail(ERROR_CALL_NOT_IMPLEMENTED, 0)
}

// Dialogs from templates and their controls do not exist yet.
unsafe extern "win64" fn DialogBoxParamW(_module: usize, _template: usize, _owner: Hwnd, _f: usize, _argument: isize) -> isize {
    fail(ERROR_CALL_NOT_IMPLEMENTED, -1)
}
unsafe extern "win64" fn DialogBoxParamA(_module: usize, _template: usize, _owner: Hwnd, _f: usize, _argument: isize) -> isize {
    fail(ERROR_CALL_NOT_IMPLEMENTED, -1)
}
unsafe extern "win64" fn SetDlgItemTextW(_dialog: Hwnd, _item: i32, _text: usize) -> Bool {
    0
}
unsafe extern "win64" fn SetDlgItemTextA(_dialog: Hwnd, _item: i32, _text: usize) -> Bool {
    0
}
unsafe extern "win64" fn DrawStateW(
    _dc: usize, _brush: usize, _f: usize, _data: isize, _wide: usize, _x: i32, _y: i32, _w: i32, _h: i32, _flags: u32,
) -> Bool {
    0
}

/// Texts are stored in blocks of 16, each with its length in front.
fn string_resource(module: usize, id: u32) -> Option<Vec<u16>> {
    use crate::loader::{containing, program, resource, ResourceId};
    const RT_STRING: u32 = 6;
    let entry = resource(module, &ResourceId::Number(RT_STRING), &ResourceId::Number(id / 16 + 1))?;
    let library = if module == 0 { program() } else { containing(module)? };
    let read = |at: usize| library.image.read::<u16>(at).ok();
    let mut at = library.image.read::<u32>(entry - library.image.base).ok()? as usize;
    for _ in 0..id % 16 {
        at += 2 + usize::from(read(at)?) * 2;
    }
    (1..=usize::from(read(at)?)).map(|i| read(at + i * 2)).collect()
}
unsafe extern "win64" fn LoadStringW(module: usize, id: u32, out: *mut u16, room: i32) -> i32 {
    let text = string_resource(module, id).unwrap_or_default();
    if room <= 0 {
        return 0;
    }
    let len = text.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
    *out.add(len) = 0;
    len as i32
}
unsafe extern "win64" fn LoadStringA(module: usize, id: u32, out: *mut u8, room: i32) -> i32 {
    let text = String::from_utf16_lossy(&string_resource(module, id).unwrap_or_default());
    if room <= 0 {
        return 0;
    }
    let len = text.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
    *out.add(len) = 0;
    len as i32
}
