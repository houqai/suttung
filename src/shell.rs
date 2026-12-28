//! Smaller system DLLs: shell32, advapi32, version, setupapi, imm32 and comctl32.
//!
//! The registry is empty, no devices are listed, and there are no input methods. Programs
//! have to cope with that on Windows too, so they get the ordinary errors.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_w, windows_path, Bool};
use crate::modules::{api, Handle};
use crate::{cocoa, sys};
use std::path::PathBuf;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const E_FAIL: u32 = 0x8000_4005;
const E_INVALIDARG: u32 = 0x8007_0057;

api! {
    SHGetFolderPathW SHGetFolderPathA ShellExecuteW CommandLineToArgvW DragAcceptFiles DragQueryFileW DragFinish
    RegOpenKeyExA RegOpenKeyExW RegQueryValueExA RegQueryValueExW RegCloseKey
    GetFileVersionInfoA GetFileVersionInfoW GetFileVersionInfoSizeA GetFileVersionInfoSizeW VerQueryValueA VerQueryValueW
    SetupDiGetClassDevsA SetupDiGetClassDevsW SetupDiEnumDeviceInfo SetupDiEnumDeviceInterfaces
    SetupDiGetDeviceInterfaceDetailA SetupDiGetDeviceInterfaceDetailW SetupDiGetDeviceRegistryPropertyA
    SetupDiDestroyDeviceInfoList CM_Locate_DevNodeA CM_Get_Parent CM_Get_Device_IDA
    ImmGetContext ImmReleaseContext ImmAssociateContext ImmGetCompositionStringW ImmSetCompositionStringW
    ImmSetCompositionWindow ImmSetCandidateWindow ImmGetCandidateListW ImmNotifyIME ImmGetIMEFileNameA
    InitCommonControls InitCommonControlsEx TaskDialogIndirect
}

// --- shell32 ---

/// The macOS folder for a CSIDL number.
fn folder(id: u32) -> Option<PathBuf> {
    const CREATE_AND_OTHER_FLAGS: u32 = 0xff00;
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some(match id & !CREATE_AND_OTHER_FLAGS {
        0x00 | 0x10 => home.join("Desktop"),
        0x05 => home.join("Documents"),
        0x0d => home.join("Music"),
        0x0e => home.join("Movies"),
        0x27 => home.join("Pictures"),
        0x28 => home,
        0x1a | 0x1c => home.join("Library/Application Support"), // roaming and local
        0x23 => PathBuf::from("/Users/Shared"),
        _ => return None,
    })
}
unsafe extern "win64" fn SHGetFolderPathW(_owner: usize, id: u32, _token: Handle, _flags: u32, out: *mut u16) -> u32 {
    const MAX_PATH: usize = 260;
    let Some(path) = folder(id) else { return E_INVALIDARG };
    let text: Vec<u16> = windows_path(&path).encode_utf16().chain([0]).collect();
    if text.len() > MAX_PATH {
        return E_FAIL;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    0
}
unsafe extern "win64" fn SHGetFolderPathA(_owner: usize, id: u32, _token: Handle, _flags: u32, out: *mut u8) -> u32 {
    const MAX_PATH: usize = 260;
    let Some(path) = folder(id) else { return E_INVALIDARG };
    let text = windows_path(&path);
    if text.len() >= MAX_PATH {
        return E_FAIL;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = 0;
    0
}
/// A Windows program must not start programs of macOS, so nothing is opened.
unsafe extern "win64" fn ShellExecuteW(
    _owner: usize, _verb: *const u16, _file: *const u16, _parameters: *const u16, _directory: *const u16, _show: i32,
) -> usize {
    const SE_ERR_NOASSOC: usize = 31;
    const ERROR_NO_ASSOCIATION: u32 = 1155;
    fail(ERROR_NO_ASSOCIATION, SE_ERR_NOASSOC)
}

/// Splits a command line by the rules of Windows: 2n backslashes before a quote are n
/// backslashes, and one more makes the quote ordinary.
fn split(line: &str) -> Vec<String> {
    let mut chars = line.chars().peekable();
    // The program name has no escapes.
    let mut name = String::new();
    let mut quoted = false;
    while let Some(c) = chars.next_if(|c| quoted || !matches!(c, ' ' | '\t')) {
        if c == '"' { quoted = !quoted } else { name.push(c) }
    }
    let mut out = vec![name];
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            return out;
        }
        let (mut word, mut quoted, mut slashes) = (String::new(), false, 0);
        while let Some(c) = chars.next_if(|c| quoted || !matches!(c, ' ' | '\t')) {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        word.push('"');
                    } else if quoted && chars.next_if_eq(&'"').is_some() {
                        word.push('"'); // two quotes inside of quotes
                    } else {
                        quoted = !quoted;
                    }
                    slashes = 0;
                }
                _ => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    slashes = 0;
                    word.push(c);
                }
            }
        }
        word.extend(std::iter::repeat_n('\\', slashes));
        out.push(word);
    }
}
/// The list and its texts are one piece of memory, freed with LocalFree.
unsafe extern "win64" fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16 {
    let words: Vec<Vec<u16>> = split(&str_w(line)).iter().map(|w| w.encode_utf16().chain([0]).collect()).collect();
    let list_size = (words.len() + 1) * size_of::<usize>();
    let list = sys::calloc(1, list_size + words.iter().map(Vec::len).sum::<usize>() * 2) as *mut *mut u16;
    let mut text = (list as *mut u8).add(list_size) as *mut u16;
    for (i, word) in words.iter().enumerate() {
        std::ptr::copy_nonoverlapping(word.as_ptr(), text, word.len());
        *list.add(i) = text;
        text = text.add(word.len());
    }
    *count = words.len() as i32;
    list
}

// Files cannot be dropped on windows yet.
unsafe extern "win64" fn DragAcceptFiles(_hwnd: usize, _accept: Bool) {}
unsafe extern "win64" fn DragQueryFileW(_drop: Handle, _index: u32, _out: *mut u16, _room: u32) -> u32 {
    0
}
unsafe extern "win64" fn DragFinish(_drop: Handle) {}

// --- advapi32 ---

unsafe extern "win64" fn RegOpenKeyExA(_key: Handle, _path: usize, _options: u32, _access: u32, out: *mut Handle) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    ERROR_FILE_NOT_FOUND
}
unsafe extern "win64" fn RegOpenKeyExW(key: Handle, path: usize, options: u32, access: u32, out: *mut Handle) -> u32 {
    RegOpenKeyExA(key, path, options, access, out)
}
unsafe extern "win64" fn RegQueryValueExA(
    _key: Handle, _name: usize, _reserved: usize, _kind: usize, _data: usize, _len: usize,
) -> u32 {
    ERROR_FILE_NOT_FOUND
}
unsafe extern "win64" fn RegQueryValueExW(
    _key: Handle, _name: usize, _reserved: usize, _kind: usize, _data: usize, _len: usize,
) -> u32 {
    ERROR_FILE_NOT_FOUND
}
unsafe extern "win64" fn RegCloseKey(_key: Handle) -> u32 {
    ERROR_INVALID_HANDLE
}

// --- version ---

unsafe extern "win64" fn GetFileVersionInfoSizeA(_file: usize, ignored: *mut u32) -> u32 {
    if !ignored.is_null() {
        *ignored = 0;
    }
    fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0)
}
unsafe extern "win64" fn GetFileVersionInfoSizeW(file: usize, ignored: *mut u32) -> u32 {
    GetFileVersionInfoSizeA(file, ignored)
}
unsafe extern "win64" fn GetFileVersionInfoA(_file: usize, _ignored: u32, _len: u32, _out: usize) -> Bool {
    fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0)
}
unsafe extern "win64" fn GetFileVersionInfoW(_file: usize, _ignored: u32, _len: u32, _out: usize) -> Bool {
    fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0)
}
unsafe extern "win64" fn VerQueryValueA(_block: usize, _path: usize, _out: usize, _len: usize) -> Bool {
    0
}
unsafe extern "win64" fn VerQueryValueW(_block: usize, _path: usize, _out: usize, _len: usize) -> Bool {
    0
}

// --- setupapi ---

const NO_DEVICES: Handle = 0x5e70_0000;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const CR_NO_SUCH_DEVNODE: u32 = 13;

/// A list without devices.
unsafe extern "win64" fn SetupDiGetClassDevsA(_class: usize, _enumerator: usize, _parent: usize, _flags: u32) -> Handle {
    NO_DEVICES
}
unsafe extern "win64" fn SetupDiGetClassDevsW(_class: usize, _enumerator: usize, _parent: usize, _flags: u32) -> Handle {
    NO_DEVICES
}
unsafe extern "win64" fn SetupDiEnumDeviceInfo(_list: Handle, _index: u32, _out: usize) -> Bool {
    fail(ERROR_NO_MORE_ITEMS, 0)
}
unsafe extern "win64" fn SetupDiEnumDeviceInterfaces(
    _list: Handle, _device: usize, _class: usize, _index: u32, _out: usize,
) -> Bool {
    fail(ERROR_NO_MORE_ITEMS, 0)
}
unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailA(
    _list: Handle, _interface: usize, _out: usize, _len: u32, _needed: usize, _device: usize,
) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailW(
    _list: Handle, _interface: usize, _out: usize, _len: u32, _needed: usize, _device: usize,
) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn SetupDiGetDeviceRegistryPropertyA(
    _list: Handle, _device: usize, _property: u32, _kind: usize, _out: usize, _len: u32, _needed: usize,
) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn SetupDiDestroyDeviceInfoList(_list: Handle) -> Bool {
    1
}
unsafe extern "win64" fn CM_Locate_DevNodeA(_out: usize, _id: usize, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn CM_Get_Parent(_out: usize, _device: u32, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn CM_Get_Device_IDA(_device: u32, _out: usize, _len: u32, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}

// --- imm32 ---

unsafe extern "win64" fn ImmGetContext(_hwnd: usize) -> Handle {
    0
}
unsafe extern "win64" fn ImmReleaseContext(_hwnd: usize, _context: Handle) -> Bool {
    1
}
unsafe extern "win64" fn ImmAssociateContext(_hwnd: usize, _context: Handle) -> Handle {
    0
}
unsafe extern "win64" fn ImmGetCompositionStringW(_context: Handle, _what: u32, _out: usize, _len: u32) -> i32 {
    0
}
unsafe extern "win64" fn ImmSetCompositionStringW(
    _context: Handle, _what: u32, _text: usize, _len: u32, _reading: usize, _reading_len: u32,
) -> Bool {
    0
}
unsafe extern "win64" fn ImmSetCompositionWindow(_context: Handle, _form: usize) -> Bool {
    0
}
unsafe extern "win64" fn ImmSetCandidateWindow(_context: Handle, _form: usize) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetCandidateListW(_context: Handle, _index: u32, _out: usize, _len: u32) -> u32 {
    0
}
unsafe extern "win64" fn ImmNotifyIME(_context: Handle, _action: u32, _index: u32, _value: u32) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetIMEFileNameA(_layout: Handle, _out: usize, _len: u32) -> u32 {
    0
}

// --- comctl32 ---

unsafe extern "win64" fn InitCommonControls() {}
unsafe extern "win64" fn InitCommonControlsEx(_which: usize) -> Bool {
    1
}

/// A message with buttons of the program's own. Links, progress bars and choices are ignored.
unsafe extern "win64" fn TaskDialogIndirect(
    config: *const u8, pressed: *mut i32, radio: *mut i32, verification: *mut Bool,
) -> u32 {
    const SIZE: u32 = 160;
    const ERROR_ICON: usize = 0xfffe;
    let number = |at: usize| (config.add(at) as *const u32).read_unaligned();
    let pointer = |at: usize| (config.add(at) as *const usize).read_unaligned();
    // A small "pointer" is the number of a resource.
    let text = |p: usize| if p < 0x1_0000 { String::new() } else { str_w(p as *const u16) };
    if config.is_null() || number(0) != SIZE {
        return E_INVALIDARG;
    }
    let common = number(24);
    let (title, heading, content) = (text(pointer(28)), text(pointer(44)), text(pointer(52)));
    let (count, list, default) = (number(60) as usize, pointer(64), number(72) as i32);

    let mut buttons: Vec<(String, i32)> = Vec::new();
    for i in 0..count {
        let button = (list + i * 12) as *const u8; // an i32 and a pointer, packed
        let id = (button as *const i32).read_unaligned();
        buttons.push((text((button.add(4) as *const usize).read_unaligned()), id));
    }
    for (flag, name, id) in [(1, "OK", 1), (2, "Yes", 6), (4, "No", 7), (0x10, "Retry", 4), (8, "Cancel", 2), (0x20, "Close", 8)] {
        if common & flag != 0 {
            buttons.push((name.into(), id));
        }
    }
    if buttons.is_empty() {
        buttons.push(("OK".into(), 1));
    }
    let names: Vec<&str> = buttons.iter().map(|b| b.0.as_str()).collect();
    let first = buttons.iter().position(|b| b.1 == default).unwrap_or(0);
    let body = [heading, content].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
    let chosen = cocoa::message(title, body, &names, first, pointer(36) == ERROR_ICON);
    if !pressed.is_null() {
        *pressed = buttons[chosen].1;
    }
    if !radio.is_null() {
        *radio = 0;
    }
    if !verification.is_null() {
        *verification = 0;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        assert_eq!(split(r#""a b.exe" one "two words" "#), ["a b.exe", "one", "two words"]);
        assert_eq!(split(r#"x "a\"b" c\\d "e\\" """#), ["x", "a\"b", r"c\\d", r"e\", ""]);
        assert_eq!(split(r#"x "a""b""#), ["x", "a\"b"]);
    }
}
