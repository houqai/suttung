//! The registry, as far as it exists: a few keys that other parts of Suttung offer. Programs
//! can read them but change nothing.
#![allow(non_snake_case)]
use crate::kernel32::{str_a, str_w};
use crate::modules::{api, Handle};
use crate::steam;
use std::sync::OnceLock;

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_MORE_DATA: u32 = 234;

api! {
    RegOpenKeyExA RegOpenKeyExW RegQueryValueExA RegQueryValueExW RegGetValueA RegGetValueW RegCloseKey
    RegCreateKeyExA RegCreateKeyExW RegSetValueExA RegSetValueExW RegDeleteKeyA RegDeleteKeyW RegDeleteValueW
    RegEnumKeyA RegEnumKeyExA RegEnumKeyExW RegEnumValueW RegQueryInfoKeyA RegQueryInfoKeyW
    RegOpenKeyA RegOpenKeyW RegFlushKey RegDeleteValueA RegEnumValueA
}

pub const CURRENT_USER: u32 = 0x8000_0001;
pub const LOCAL_MACHINE: u32 = 0x8000_0002;

#[derive(Clone)]
pub enum Value {
    Number(u32),
    Text(String),
}
pub struct Key {
    pub root: u32,
    /// Without a backslash at the start or the end. Case does not matter.
    pub path: &'static str,
    pub values: Vec<(&'static str, Value)>,
}
fn keys() -> &'static [Key] {
    static KEYS: OnceLock<Vec<Key>> = OnceLock::new();
    KEYS.get_or_init(steam::registry_keys)
}

/// Handles are places in the list, counted from here.
const FIRST_HANDLE: Handle = 0x5247_0000;

fn by_handle(handle: Handle) -> Option<&'static Key> {
    keys().get(handle.checked_sub(FIRST_HANDLE)?)
}
fn open(parent: Handle, path: &str) -> Option<Handle> {
    let path = path.trim_matches('\\');
    // Programs of 32 bits have a place of their own, but the keys here are the same for both.
    let path = path.replace("WOW6432Node\\", "").replace("Wow6432Node\\", "");
    let (root, path) = match by_handle(parent) {
        Some(key) if path.is_empty() => (key.root, key.path.to_string()),
        Some(key) => (key.root, format!("{}\\{path}", key.path)),
        None => (parent as u32, path), // the upper half may be anything
    };
    let index = keys().iter().position(|k| k.root == root && k.path.eq_ignore_ascii_case(&path))?;
    Some(FIRST_HANDLE + index)
}

/// Copies a value the way that all functions for it do. Texts are in units of `T`.
unsafe fn copy(value: &Value, is_wide: bool, kind: *mut u32, out: *mut u8, len: *mut u32) -> u32 {
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    let (number, bytes) = match value {
        Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
        Value::Text(text) if is_wide => (REG_SZ, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()),
        Value::Text(text) => (REG_SZ, text.bytes().chain([0]).collect()),
    };
    if !kind.is_null() {
        *kind = number;
    }
    if len.is_null() {
        return ERROR_SUCCESS;
    }
    let room = std::mem::replace(&mut *len, bytes.len() as u32) as usize;
    if out.is_null() {
        return ERROR_SUCCESS;
    }
    if room < bytes.len() {
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    ERROR_SUCCESS
}
fn value(key: Handle, name: &str) -> Option<&'static Value> {
    by_handle(key)?.values.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
}
unsafe fn name_a(p: *const i8) -> String {
    if p.is_null() { String::new() } else { str_a(p) }
}
unsafe fn name_w(p: *const u16) -> String {
    if p.is_null() { String::new() } else { str_w(p) }
}

unsafe fn give(found: Option<Handle>, out: *mut Handle) -> u32 {
    if !out.is_null() {
        *out = found.unwrap_or(0);
    }
    if found.is_some() { ERROR_SUCCESS } else { ERROR_FILE_NOT_FOUND }
}
unsafe extern "win64" fn RegOpenKeyExA(key: Handle, path: *const i8, _options: u32, _access: u32, out: *mut Handle) -> u32 {
    give(open(key, &name_a(path)), out)
}
unsafe extern "win64" fn RegOpenKeyExW(key: Handle, path: *const u16, _options: u32, _access: u32, out: *mut Handle) -> u32 {
    give(open(key, &name_w(path)), out)
}
unsafe extern "win64" fn RegQueryValueExA(
    key: Handle, name: *const i8, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    value(key, &name_a(name)).map_or(ERROR_FILE_NOT_FOUND, |v| copy(v, false, kind, out, len))
}
unsafe extern "win64" fn RegQueryValueExW(
    key: Handle, name: *const u16, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    value(key, &name_w(name)).map_or(ERROR_FILE_NOT_FOUND, |v| copy(v, true, kind, out, len))
}
unsafe extern "win64" fn RegGetValueA(
    key: Handle, path: *const i8, name: *const i8, _flags: u32, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    let found = open(key, &name_a(path)).and_then(|key| value(key, &name_a(name)));
    found.map_or(ERROR_FILE_NOT_FOUND, |v| copy(v, false, kind, out, len))
}
unsafe extern "win64" fn RegGetValueW(
    key: Handle, path: *const u16, name: *const u16, _flags: u32, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    let found = open(key, &name_w(path)).and_then(|key| value(key, &name_w(name)));
    found.map_or(ERROR_FILE_NOT_FOUND, |v| copy(v, true, kind, out, len))
}
unsafe extern "win64" fn RegCloseKey(key: Handle) -> u32 {
    if by_handle(key).is_some() { ERROR_SUCCESS } else { ERROR_INVALID_HANDLE }
}

/// A key that exists can be opened this way, too.
unsafe fn create(found: Option<Handle>, out: *mut Handle, how: *mut u32) -> u32 {
    const REG_OPENED_EXISTING_KEY: u32 = 2;
    if !out.is_null() {
        *out = found.unwrap_or(0);
    }
    if found.is_none() {
        return ERROR_ACCESS_DENIED;
    }
    if !how.is_null() {
        *how = REG_OPENED_EXISTING_KEY;
    }
    ERROR_SUCCESS
}
unsafe extern "win64" fn RegCreateKeyExW(
    key: Handle, path: *const u16, _reserved: u32, _class: usize, _options: u32, _access: u32, _security: usize,
    out: *mut Handle, how: *mut u32,
) -> u32 {
    create(open(key, &name_w(path)), out, how)
}
unsafe extern "win64" fn RegCreateKeyExA(
    key: Handle, path: *const i8, _reserved: u32, _class: usize, _options: u32, _access: u32, _security: usize,
    out: *mut Handle, how: *mut u32,
) -> u32 {
    create(open(key, &name_a(path)), out, how)
}
unsafe extern "win64" fn RegSetValueExW(_key: Handle, _name: usize, _reserved: u32, _kind: u32, _data: usize, _len: u32) -> u32 {
    ERROR_ACCESS_DENIED
}
unsafe extern "win64" fn RegSetValueExA(_key: Handle, _name: usize, _reserved: u32, _kind: u32, _data: usize, _len: u32) -> u32 {
    ERROR_ACCESS_DENIED
}
/// Functions that need an existing key or value that may be changed or listed.
macro_rules! nothing_there {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> u32 {
            ERROR_FILE_NOT_FOUND
        })*
    };
}
nothing_there! {
    RegDeleteKeyA RegDeleteKeyW RegDeleteValueW RegEnumKeyA RegEnumKeyExA RegEnumKeyExW RegEnumValueW
    RegQueryInfoKeyA RegQueryInfoKeyW RegDeleteValueA RegEnumValueA
}
unsafe extern "win64" fn RegFlushKey(_key: Handle) -> u32 {
    ERROR_SUCCESS
}
unsafe extern "win64" fn RegOpenKeyA(key: Handle, path: *const i8, out: *mut Handle) -> u32 {
    give(open(key, &name_a(path)), out)
}
unsafe extern "win64" fn RegOpenKeyW(key: Handle, path: *const u16, out: *mut Handle) -> u32 {
    give(open(key, &name_w(path)), out)
}
