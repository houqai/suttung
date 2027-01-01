//! The registry. All programs share one, which is in the file
//! `~/Library/Application Support/Suttung/registry`. Other parts of Suttung add keys that are
//! never saved. There are no rights: programs may change everything.
//!
//! In the file, a line `[HKCU\Software\...]` starts a key. A line for each value follows, with
//! its name, the number of its kind and its bytes in hexadecimal digits, separated by tabs.
#![allow(non_snake_case)]
mod performance;
use crate::kernel32::{str_a, str_w};
use crate::modules::{api, Handle};
use crate::steam;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_KEY_DELETED: u32 = 1018;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

api! {
    RegOpenKeyExA RegOpenKeyExW RegQueryValueExA RegQueryValueExW RegQueryMultipleValuesA RegQueryMultipleValuesW
    RegGetValueA RegGetValueW RegCloseKey
    RegCreateKeyExA RegCreateKeyExW RegCreateKeyA RegCreateKeyW RegSetValueExA RegSetValueExW RegSetKeyValueW
    RegDeleteKeyA RegDeleteKeyW RegDeleteKeyExA RegDeleteKeyExW RegDeleteTreeA RegDeleteTreeW SHDeleteKeyA SHDeleteKeyW
    RegDeleteValueA RegDeleteValueW RegEnumKeyA RegEnumKeyW RegEnumKeyExA RegEnumKeyExW RegEnumValueA RegEnumValueW
    RegQueryInfoKeyA RegQueryInfoKeyW RegOpenKeyA RegOpenKeyW RegFlushKey
}

pub const CURRENT_USER: u32 = 0x8000_0001;
pub const LOCAL_MACHINE: u32 = 0x8000_0002;
/// Has no keys, only values that are made when they are read, see `performance`.
const PERFORMANCE_DATA: u32 = 0x8000_0004;

/// Keys that other parts of Suttung offer.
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

#[derive(Clone, Debug, PartialEq)]
struct Data {
    name: String,
    kind: u32,
    /// Texts are in UTF-16.
    bytes: Vec<u8>,
}
#[derive(Clone, Debug, Default, PartialEq)]
struct Node {
    /// The whole path as it was written first.
    path: String,
    values: Vec<Data>,
}
impl Node {
    fn value(&self, name: &str) -> Option<&Data> {
        self.values.iter().find(|v| same(&v.name, name))
    }
}
fn same(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// By the path in lower case.
type Nodes = BTreeMap<String, Node>;

#[derive(Default)]
struct Registry {
    nodes: Nodes,
    /// Keys that never get into the file.
    own: BTreeSet<String>,
    /// Keys that were changed or deleted since the file was written.
    changed: BTreeSet<String>,
    /// The paths of open keys, in lower case.
    handles: BTreeMap<Handle, String>,
    created: usize,
}
const FIRST_HANDLE: Handle = 0x5247_0000;

fn registry() -> MutexGuard<'static, Option<Registry>> {
    static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.get_or_insert_with(Registry::start);
    registry
}
/// Runs `f` with the registry and the path of an open key.
fn with<T>(key: Handle, f: impl FnOnce(&mut Registry, String) -> Result<T, u32>) -> Result<T, u32> {
    let mut registry = registry();
    let registry = registry.as_mut().unwrap();
    let path = registry.path(key)?;
    f(registry, path)
}
fn code(result: Result<(), u32>) -> u32 {
    result.err().unwrap_or(ERROR_SUCCESS)
}

fn root(key: Handle) -> Option<&'static str> {
    // The upper half may be anything.
    Some(match key as u32 {
        0x8000_0000 => "HKLM\\Software\\Classes",
        CURRENT_USER => "HKCU",
        LOCAL_MACHINE => "HKLM",
        0x8000_0003 => "HKU",
        0x8000_0005 => "HKCC",
        _ => return None,
    })
}
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
fn from_wide(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    String::from_utf16_lossy(&units)
}
fn is_text(kind: u32) -> bool {
    matches!(kind, REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ)
}

impl Registry {
    fn start() -> Registry {
        let nodes = file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| parse(&t)).unwrap_or_default();
        let mut registry = Registry { nodes, ..Default::default() };
        for path in ["HKLM\\Software\\Classes", "HKCU\\Software", "HKU", "HKCC"] {
            registry.create(path);
        }
        for key in steam::registry_keys() {
            let path = format!("{}\\{}", root(key.root as Handle).unwrap_or("HKLM"), key.path);
            registry.create(&path);
            let values = key.values.into_iter().map(|(name, value)| {
                let (kind, bytes) = match value {
                    Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
                    Value::Text(t) => (REG_SZ, wide(&(t + "\0"))),
                };
                Data { name: name.into(), kind, bytes }
            });
            registry.nodes.get_mut(&path.to_lowercase()).unwrap().values = values.collect();
            registry.own.insert(path.to_lowercase());
        }
        registry.changed.clear();
        registry
    }
    fn add_runtime(&mut self, path: &str, version: [u32; 4]) {
        let key = path.to_lowercase();
        if self.nodes.contains_key(&key) {
            return;
        }
        self.create(path);
        let [major, minor, build, revision] = version;
        let numbers = [("Installed", 1), ("Major", major), ("Minor", minor), ("Bld", build), ("Rbld", revision)];
        let mut values: Vec<Data> = numbers.iter()
            .map(|(name, n)| Data { name: (*name).into(), kind: REG_DWORD, bytes: n.to_le_bytes().to_vec() }).collect();
        let text = format!("v{major}.{minor:02}.{build:05}.{revision:02}\0");
        values.push(Data { name: "Version".into(), kind: REG_SZ, bytes: wide(&text) });
        self.nodes.get_mut(&key).unwrap().values = values;
        self.own.insert(key);
    }
    fn path(&self, key: Handle) -> Result<String, u32> {
        match self.handles.get(&key) {
            Some(path) => Ok(path.clone()),
            None => root(key).map(str::to_lowercase).ok_or(ERROR_INVALID_HANDLE),
        }
    }
    /// Creates a key and those above it. Returns whether it is new.
    fn create(&mut self, path: &str) -> bool {
        let ends = path.match_indices('\\').map(|(at, _)| at).chain([path.len()]);
        let mut is_new = false;
        for part in ends.map(|end| &path[..end]) {
            let key = part.to_lowercase();
            is_new = !self.nodes.contains_key(&key);
            if is_new {
                // The parts above keep the case that they have already.
                let above = part.rsplit_once('\\').and_then(|(up, name)| Some((self.nodes.get(&up.to_lowercase())?, name)));
                let path = above.map_or(part.to_string(), |(up, name)| format!("{}\\{name}", up.path));
                self.nodes.insert(key.clone(), Node { path, values: Vec::new() });
                self.changed.insert(key);
            }
        }
        is_new
    }
    fn open(&mut self, path: String) -> Handle {
        self.created += 1;
        let handle = FIRST_HANDLE + self.created * 4;
        self.handles.insert(handle, path.to_lowercase());
        handle
    }
    fn node(&mut self, path: &str) -> Result<&mut Node, u32> {
        self.nodes.get_mut(path).ok_or(ERROR_KEY_DELETED)
    }
    /// The names of the keys right below.
    fn children(&self, path: &str) -> Vec<&str> {
        let prefix = format!("{path}\\");
        let below = self.nodes.range(prefix.clone()..).take_while(|(key, _)| key.starts_with(&prefix));
        let direct = below.filter(|(key, _)| !key[prefix.len()..].contains('\\'));
        direct.map(|(_, node)| node.path.rsplit('\\').next().unwrap_or("")).collect()
    }
    fn delete(&mut self, path: &str, with_children: bool) -> Result<(), u32> {
        if !self.nodes.contains_key(path) {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        if !with_children && !self.children(path).is_empty() || !path.contains('\\') {
            return Err(ERROR_ACCESS_DENIED);
        }
        let prefix = format!("{path}\\");
        let gone: Vec<String> = self.nodes.keys().filter(|k| *k == path || k.starts_with(&prefix)).cloned().collect();
        for key in gone {
            self.nodes.remove(&key);
            self.changed.insert(key);
        }
        Ok(())
    }
    /// Writes what has changed. Another program may have changed other keys in the meantime.
    fn save(&mut self) {
        self.changed.retain(|key| !self.own.contains(key));
        let Some(file) = file().filter(|_| !self.changed.is_empty()) else { return };
        let mut nodes = std::fs::read_to_string(&file).map(|t| parse(&t)).unwrap_or_default();
        for key in std::mem::take(&mut self.changed) {
            match self.nodes.get(&key) {
                Some(node) => nodes.insert(key, node.clone()),
                None => nodes.remove(&key),
            };
        }
        let new = file.with_extension(std::process::id().to_string());
        let folder = file.parent().map_or(Ok(()), std::fs::create_dir_all);
        let written = folder.and_then(|_| std::fs::write(&new, text(&nodes))).and_then(|_| std::fs::rename(&new, &file));
        if let Err(e) = written {
            eprintln!("suttung: the registry cannot be saved: {e}");
        }
    }
}
/// Call when the program ends.
pub fn save() {
    if let Some(registry) = registry().as_mut() {
        registry.save();
    }
}

// --- The file ---

fn file() -> Option<PathBuf> {
    // Tests have one of their own.
    if let Some(file) = std::env::var_os("SUTTUNG_REGISTRY") {
        return Some(file.into());
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/Suttung/registry"))
}
fn text(nodes: &Nodes) -> String {
    let safe = |t: &str| t.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t");
    let mut out = String::new();
    for node in nodes.values() {
        // Paths have too many backslashes to double them.
        out += &format!("[{}]\n", node.path);
        for value in &node.values {
            let bytes: String = value.bytes.iter().map(|b| format!("{b:02x}")).collect();
            out += &format!("{}\t{}\t{bytes}\n", safe(&value.name), value.kind);
        }
    }
    out
}
/// Leaves out what it does not understand.
fn parse(text: &str) -> Nodes {
    let original = |t: &str| {
        let mut out = String::new();
        let mut rest = t.chars();
        while let Some(c) = rest.next() {
            out.push(match c {
                '\\' => match rest.next() {
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    _ => '\\',
                },
                c => c,
            });
        }
        out
    };
    let mut nodes = Nodes::new();
    let mut current = None;
    for line in text.split('\n') {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            [path] if path.starts_with('[') && path.ends_with(']') && path.len() > 2 => {
                let path = &path[1..path.len() - 1];
                nodes.insert(path.to_lowercase(), Node { path: path.into(), values: Vec::new() });
                current = Some(path.to_lowercase());
            }
            [name, kind, bytes] => {
                let digits: Option<Vec<u8>> = bytes.chars().map(|c| Some(c.to_digit(16)? as u8)).collect();
                let node = current.as_ref().and_then(|key| nodes.get_mut(key));
                if let (Some(node), Ok(kind), Some(digits)) = (node, kind.parse(), digits) {
                    let bytes = digits.chunks_exact(2).map(|d| d[0] << 4 | d[1]).collect();
                    node.values.push(Data { name: original(name), kind, bytes });
                }
            }
            _ => {}
        }
    }
    nodes
}

// --- Texts of the callers ---

unsafe fn name_a(p: *const i8) -> String {
    if p.is_null() { String::new() } else { str_a(p) }
}
unsafe fn name_w(p: *const u16) -> String {
    if p.is_null() { String::new() } else { str_w(p) }
}
/// The path of a key below another one. Line breaks cannot be in names of keys here.
fn join(parent: &str, path: &str) -> Result<String, u32> {
    if path.contains(['\n', '\r', '\t']) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Programs of 32 bits have a place of their own, but the keys here are the same for both.
    let parts = path.split('\\').filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("WOW6432Node"));
    Ok(parts.fold(parent.to_string(), |all, part| all + "\\" + part))
}

/// Gives out bytes with the rules of all functions for values.
unsafe fn copy(bytes: &[u8], out: *mut u8, len: *mut u32) -> Result<(), u32> {
    if len.is_null() {
        return if out.is_null() { Ok(()) } else { Err(ERROR_INVALID_PARAMETER) };
    }
    let room = std::mem::replace(&mut *len, bytes.len() as u32) as usize;
    if out.is_null() {
        return Ok(());
    }
    if room < bytes.len() {
        return Err(ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    Ok(())
}
/// Gives out a name with a zero. `len` counts characters: the room, and then those without the zero.
unsafe fn copy_name(name: &str, is_wide: bool, out: *mut u8, len: *mut u32) -> Result<(), u32> {
    if out.is_null() || len.is_null() {
        return Ok(());
    }
    let unit = if is_wide { 2 } else { 1 };
    let bytes = if is_wide { wide(name) } else { name.as_bytes().to_vec() };
    if (*len as usize) * unit < bytes.len() + unit {
        return Err(ERROR_MORE_DATA);
    }
    *len = (bytes.len() / unit) as u32;
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    out.add(bytes.len()).write_bytes(0, unit);
    Ok(())
}
fn encoded(value: &Data, is_wide: bool) -> Vec<u8> {
    if is_text(value.kind) && !is_wide { from_wide(&value.bytes).into_bytes() } else { value.bytes.clone() }
}
unsafe fn give<T>(value: T, out: *mut T) {
    if !out.is_null() {
        out.write_unaligned(value);
    }
}

// --- Keys ---

unsafe fn open(key: Handle, path: &str, out: *mut Handle) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // The installers of Visual C++ never run here, but programs look for what they write.
    const RUNTIME: &str = "visualstudio\\14.0\\vc\\runtimes\\x64";
    let version = path.to_lowercase().ends_with(RUNTIME)
        .then(|| crate::redist::version(crate::loader::program().path())).flatten();
    let found = with(key, |registry, parent| {
        let path = join(&parent, path)?;
        if let Some(version) = version {
            registry.add_runtime(&path, version);
        }
        let exists = registry.nodes.contains_key(&path.to_lowercase());
        if exists { Ok(registry.open(path)) } else { Err(ERROR_FILE_NOT_FOUND) }
    });
    *out = found.unwrap_or(0);
    code(found.map(|_| ()))
}
unsafe extern "win64" fn RegOpenKeyExA(key: Handle, path: *const i8, _options: u32, _access: u32, out: *mut Handle) -> u32 {
    open(key, &name_a(path), out)
}
unsafe extern "win64" fn RegOpenKeyExW(key: Handle, path: *const u16, _options: u32, _access: u32, out: *mut Handle) -> u32 {
    open(key, &name_w(path), out)
}
unsafe extern "win64" fn RegOpenKeyA(key: Handle, path: *const i8, out: *mut Handle) -> u32 {
    open(key, &name_a(path), out)
}
unsafe extern "win64" fn RegOpenKeyW(key: Handle, path: *const u16, out: *mut Handle) -> u32 {
    open(key, &name_w(path), out)
}
unsafe extern "win64" fn RegCloseKey(key: Handle) -> u32 {
    let mut registry = registry();
    let registry = registry.as_mut().unwrap();
    if key as u32 == PERFORMANCE_DATA {
        return ERROR_SUCCESS;
    }
    if registry.handles.remove(&key).is_none() && root(key).is_none() {
        return ERROR_INVALID_HANDLE;
    }
    registry.save();
    ERROR_SUCCESS
}
unsafe extern "win64" fn RegFlushKey(key: Handle) -> u32 {
    code(with(key, |registry, _| {
        registry.save();
        Ok(())
    }))
}

unsafe fn create(key: Handle, path: &str, out: *mut Handle, how: *mut u32) -> u32 {
    const REG_CREATED_NEW_KEY: u32 = 1;
    const REG_OPENED_EXISTING_KEY: u32 = 2;
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    code(with(key, |registry, parent| {
        let path = join(&parent, path)?;
        let is_new = registry.create(&path);
        *out = registry.open(path);
        give(if is_new { REG_CREATED_NEW_KEY } else { REG_OPENED_EXISTING_KEY }, how);
        Ok(())
    }))
}
unsafe extern "win64" fn RegCreateKeyExW(
    key: Handle, path: *const u16, _reserved: u32, _class: usize, _options: u32, _access: u32, _security: usize,
    out: *mut Handle, how: *mut u32,
) -> u32 {
    create(key, &name_w(path), out, how)
}
unsafe extern "win64" fn RegCreateKeyExA(
    key: Handle, path: *const i8, _reserved: u32, _class: usize, _options: u32, _access: u32, _security: usize,
    out: *mut Handle, how: *mut u32,
) -> u32 {
    create(key, &name_a(path), out, how)
}
unsafe extern "win64" fn RegCreateKeyW(key: Handle, path: *const u16, out: *mut Handle) -> u32 {
    create(key, &name_w(path), out, std::ptr::null_mut())
}
unsafe extern "win64" fn RegCreateKeyA(key: Handle, path: *const i8, out: *mut Handle) -> u32 {
    create(key, &name_a(path), out, std::ptr::null_mut())
}

fn delete(key: Handle, path: &str, with_children: bool) -> u32 {
    code(with(key, |registry, parent| registry.delete(&join(&parent, path)?.to_lowercase(), with_children)))
}
unsafe extern "win64" fn RegDeleteKeyA(key: Handle, path: *const i8) -> u32 {
    delete(key, &name_a(path), false)
}
unsafe extern "win64" fn RegDeleteKeyW(key: Handle, path: *const u16) -> u32 {
    delete(key, &name_w(path), false)
}
unsafe extern "win64" fn RegDeleteKeyExA(key: Handle, path: *const i8, _access: u32, _reserved: u32) -> u32 {
    delete(key, &name_a(path), false)
}
unsafe extern "win64" fn RegDeleteKeyExW(key: Handle, path: *const u16, _access: u32, _reserved: u32) -> u32 {
    delete(key, &name_w(path), false)
}
/// Without a path, everything below the key goes, but not the key itself.
fn delete_tree(key: Handle, path: &str) -> u32 {
    if !path.is_empty() {
        return delete(key, path, true);
    }
    code(with(key, |registry, parent| {
        let children: Vec<String> = registry.children(&parent).iter().map(|c| c.to_lowercase()).collect();
        children.iter().try_for_each(|child| registry.delete(&format!("{parent}\\{child}"), true))?;
        registry.node(&parent)?.values.clear();
        registry.changed.insert(parent);
        Ok(())
    }))
}
unsafe extern "win64" fn RegDeleteTreeA(key: Handle, path: *const i8) -> u32 {
    delete_tree(key, &name_a(path))
}
unsafe extern "win64" fn RegDeleteTreeW(key: Handle, path: *const u16) -> u32 {
    delete_tree(key, &name_w(path))
}
unsafe extern "win64" fn SHDeleteKeyA(key: Handle, path: *const i8) -> u32 {
    delete(key, &name_a(path), true)
}
unsafe extern "win64" fn SHDeleteKeyW(key: Handle, path: *const u16) -> u32 {
    delete(key, &name_w(path), true)
}

// --- Values ---

fn value(key: Handle, path: &str, name: &str) -> Result<Data, u32> {
    if key as u32 == PERFORMANCE_DATA && path.is_empty() {
        let (kind, bytes) = match performance::value(name).ok_or(ERROR_FILE_NOT_FOUND)? {
            performance::Answer::Texts(texts) => (REG_MULTI_SZ, wide(&texts)),
            performance::Answer::Binary(bytes) => (REG_BINARY, bytes),
        };
        return Ok(Data { name: name.into(), kind, bytes });
    }
    with(key, |registry, parent| {
        let path = join(&parent, path)?.to_lowercase();
        let is_deleted = path == parent && !registry.nodes.contains_key(&path);
        let found = registry.nodes.get(&path).and_then(|node| node.value(name));
        found.cloned().ok_or(if is_deleted { ERROR_KEY_DELETED } else { ERROR_FILE_NOT_FOUND })
    })
}
unsafe fn query(found: Result<Data, u32>, is_wide: bool, kind: *mut u32, out: *mut u8, len: *mut u32) -> u32 {
    code(found.and_then(|value| {
        give(value.kind, kind);
        copy(&encoded(&value, is_wide), out, len)
    }))
}
unsafe extern "win64" fn RegQueryValueExA(
    key: Handle, name: *const i8, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    query(value(key, "", &name_a(name)), false, kind, out, len)
}
unsafe extern "win64" fn RegQueryValueExW(
    key: Handle, name: *const u16, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    query(value(key, "", &name_w(name)), true, kind, out, len)
}
#[repr(C)]
struct Valent<T> {
    name: *const T,
    len: u32,
    ptr: usize,
    kind: u32,
}
narrow::unknown!(Valent<i8>, Valent<u16>);
unsafe fn query_multiple<T>(
    key: Handle, list: *mut Valent<T>, count: u32, out: *mut u8, total: *mut u32, is_wide: bool,
    read_name: impl Fn(*const T) -> String,
) -> u32 {
    if total.is_null() || (count > 0 && list.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let entries = if count == 0 { &mut [] } else { std::slice::from_raw_parts_mut(list, count as usize) };
    let mut values = Vec::with_capacity(entries.len());
    let mut needed = 0usize;
    for entry in entries.iter() {
        let found = match value(key, "", &read_name(entry.name)) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let bytes = encoded(&found, is_wide);
        needed = (needed + 3) & !3;
        values.push((needed, found.kind, bytes));
        needed += values.last().unwrap().2.len();
    }
    if out.is_null() || (*total as usize) < needed {
        *total = needed as u32;
        return ERROR_MORE_DATA;
    }
    for (entry, (offset, kind, bytes)) in entries.iter_mut().zip(values) {
        let at = out.add(offset);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        entry.len = bytes.len() as u32;
        entry.ptr = at as usize;
        entry.kind = kind;
    }
    *total = needed as u32;
    ERROR_SUCCESS
}
unsafe extern "win64" fn RegQueryMultipleValuesA(
    key: Handle, list: *mut Valent<i8>, count: u32, out: *mut u8, total: *mut u32,
) -> u32 {
    query_multiple(key, list, count, out, total, false, |p| name_a(p))
}
unsafe extern "win64" fn RegQueryMultipleValuesW(
    key: Handle, list: *mut Valent<u16>, count: u32, out: *mut u8, total: *mut u32,
) -> u32 {
    query_multiple(key, list, count, out, total, true, |p| name_w(p))
}
/// Checks the kind, and texts always end with a zero.
fn suitable(mut value: Data, flags: u32) -> Result<Data, u32> {
    let bit = match value.kind {
        kind @ 0..=4 => 1 << kind,
        REG_MULTI_SZ => 0x20,
        11 => 0x40,
        _ => 0,
    };
    const ANY: u32 = 0xffff;
    if flags & ANY != ANY && flags & ANY != 0 && flags & bit == 0 {
        return Err(ERROR_UNSUPPORTED_TYPE);
    }
    if is_text(value.kind) && !value.bytes.ends_with(&[0, 0]) {
        value.bytes.extend([0, 0]);
    }
    Ok(value)
}
unsafe extern "win64" fn RegGetValueA(
    key: Handle, path: *const i8, name: *const i8, flags: u32, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    let found = value(key, &name_a(path), &name_a(name)).and_then(|v| suitable(v, flags));
    query(found, false, kind, out, len)
}
unsafe extern "win64" fn RegGetValueW(
    key: Handle, path: *const u16, name: *const u16, flags: u32, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    let found = value(key, &name_w(path), &name_w(name)).and_then(|v| suitable(v, flags));
    query(found, true, kind, out, len)
}

fn set(key: Handle, name: String, kind: u32, bytes: Vec<u8>) -> u32 {
    code(with(key, |registry, path| {
        let node = registry.node(&path)?;
        match node.values.iter_mut().find(|v| same(&v.name, &name)) {
            Some(value) => (value.kind, value.bytes) = (kind, bytes),
            None => node.values.push(Data { name, kind, bytes }),
        }
        registry.changed.insert(path);
        Ok(())
    }))
}
unsafe fn bytes_of(data: *const u8, len: u32) -> Vec<u8> {
    if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data, len as usize).to_vec() }
}
unsafe extern "win64" fn RegSetValueExW(key: Handle, name: *const u16, _reserved: u32, kind: u32, data: *const u8, len: u32) -> u32 {
    set(key, name_w(name), kind, bytes_of(data, len))
}
/// Like `RegSetValueExW`, for a value of a key below this one, which is created if it is missing.
unsafe extern "win64" fn RegSetKeyValueW(
    key: Handle, path: *const u16, name: *const u16, kind: u32, data: *const u8, len: u32,
) -> u32 {
    if path.is_null() {
        return RegSetValueExW(key, name, 0, kind, data, len);
    }
    let mut below = 0;
    let code = RegCreateKeyW(key, path, &mut below);
    if code != ERROR_SUCCESS {
        return code;
    }
    let code = RegSetValueExW(below, name, 0, kind, data, len);
    RegCloseKey(below);
    code
}
unsafe extern "win64" fn RegSetValueExA(key: Handle, name: *const i8, _reserved: u32, kind: u32, data: *const u8, len: u32) -> u32 {
    let bytes = bytes_of(data, len);
    let bytes = if is_text(kind) { wide(&String::from_utf8_lossy(&bytes)) } else { bytes };
    set(key, name_a(name), kind, bytes)
}
fn delete_value(key: Handle, name: &str) -> u32 {
    code(with(key, |registry, path| {
        let node = registry.node(&path)?;
        let at = node.values.iter().position(|v| same(&v.name, name)).ok_or(ERROR_FILE_NOT_FOUND)?;
        node.values.remove(at);
        registry.changed.insert(path);
        Ok(())
    }))
}
unsafe extern "win64" fn RegDeleteValueA(key: Handle, name: *const i8) -> u32 {
    delete_value(key, &name_a(name))
}
unsafe extern "win64" fn RegDeleteValueW(key: Handle, name: *const u16) -> u32 {
    delete_value(key, &name_w(name))
}

// --- Lists ---

unsafe fn enum_key(key: Handle, index: u32, is_wide: bool, out: *mut u8, len: *mut u32) -> u32 {
    code(with(key, |registry, path| {
        registry.node(&path)?;
        let children = registry.children(&path);
        copy_name(children.get(index as usize).ok_or(ERROR_NO_MORE_ITEMS)?, is_wide, out, len)
    }))
}
unsafe extern "win64" fn RegEnumKeyA(key: Handle, index: u32, out: *mut u8, mut len: u32) -> u32 {
    enum_key(key, index, false, out, &mut len)
}
unsafe extern "win64" fn RegEnumKeyW(key: Handle, index: u32, out: *mut u8, mut len: u32) -> u32 {
    enum_key(key, index, true, out, &mut len)
}
/// Keys have no class, and the time of the last change is not known.
unsafe fn enum_key_ex(
    key: Handle, index: u32, is_wide: bool, out: *mut u8, len: *mut u32, class: *mut u8, class_len: *mut u32, time: *mut u64,
) -> u32 {
    let result = enum_key(key, index, is_wide, out, len);
    if result == ERROR_SUCCESS {
        let _ = copy_name("", is_wide, class, class_len);
        give(0, time);
    }
    result
}
unsafe extern "win64" fn RegEnumKeyExA(
    key: Handle, index: u32, out: *mut u8, len: *mut u32, _reserved: usize, class: *mut u8, class_len: *mut u32, time: *mut u64,
) -> u32 {
    enum_key_ex(key, index, false, out, len, class, class_len, time)
}
unsafe extern "win64" fn RegEnumKeyExW(
    key: Handle, index: u32, out: *mut u8, len: *mut u32, _reserved: usize, class: *mut u8, class_len: *mut u32, time: *mut u64,
) -> u32 {
    enum_key_ex(key, index, true, out, len, class, class_len, time)
}

unsafe fn enum_value(
    key: Handle, index: u32, is_wide: bool, name: *mut u8, name_len: *mut u32, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    code(with(key, |registry, path| {
        let value = registry.node(&path)?.values.get(index as usize).ok_or(ERROR_NO_MORE_ITEMS)?;
        give(value.kind, kind);
        copy_name(&value.name, is_wide, name, name_len)?;
        copy(&encoded(value, is_wide), out, len)
    }))
}
unsafe extern "win64" fn RegEnumValueA(
    key: Handle, index: u32, name: *mut u8, name_len: *mut u32, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    enum_value(key, index, false, name, name_len, kind, out, len)
}
unsafe extern "win64" fn RegEnumValueW(
    key: Handle, index: u32, name: *mut u8, name_len: *mut u32, _reserved: usize, kind: *mut u32, out: *mut u8, len: *mut u32,
) -> u32 {
    enum_value(key, index, true, name, name_len, kind, out, len)
}

unsafe fn info(key: Handle, is_wide: bool, class: *mut u8, class_len: *mut u32, numbers: [*mut u32; 7], time: *mut u64) -> u32 {
    code(with(key, |registry, path| {
        let values = registry.node(&path)?.values.clone();
        let children = registry.children(&path);
        let count = |name: &str| if is_wide { name.encode_utf16().count() } else { name.len() };
        let longest_child = children.iter().map(|c| count(c)).max().unwrap_or(0);
        let longest_name = values.iter().map(|v| count(&v.name)).max().unwrap_or(0);
        let longest_value = values.iter().map(|v| encoded(v, is_wide).len()).max().unwrap_or(0);
        let found = [children.len(), longest_child, 0, values.len(), longest_name, longest_value, 0];
        numbers.into_iter().zip(found).for_each(|(out, n)| give(n as u32, out));
        give(0, time);
        copy_name("", is_wide, class, class_len)
    }))
}
unsafe extern "win64" fn RegQueryInfoKeyA(
    key: Handle, class: *mut u8, class_len: *mut u32, _reserved: usize, keys: *mut u32, longest_key: *mut u32,
    longest_class: *mut u32, values: *mut u32, longest_name: *mut u32, longest_value: *mut u32, security: *mut u32, time: *mut u64,
) -> u32 {
    info(key, false, class, class_len, [keys, longest_key, longest_class, values, longest_name, longest_value, security], time)
}
unsafe extern "win64" fn RegQueryInfoKeyW(
    key: Handle, class: *mut u8, class_len: *mut u32, _reserved: usize, keys: *mut u32, longest_key: *mut u32,
    longest_class: *mut u32, values: *mut u32, longest_name: *mut u32, longest_value: *mut u32, security: *mut u32, time: *mut u64,
) -> u32 {
    info(key, true, class, class_len, [keys, longest_key, longest_class, values, longest_name, longest_value, security], time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let mut registry = Registry::default();
        assert!(registry.create("HKCU\\Software\\Maker\\Game"));
        assert!(!registry.create("hkcu\\software\\maker\\game"));
        assert!(registry.create("hkcu\\software\\maker\\Other\\Deep"));
        assert_eq!(registry.children("hkcu\\software\\maker"), ["Game", "Other"]);
        assert_eq!(registry.nodes["hkcu\\software\\maker\\other"].path, "HKCU\\Software\\Maker\\Other");
        assert_eq!(registry.delete("hkcu\\software\\maker", false), Err(ERROR_ACCESS_DENIED));
        assert_eq!(registry.delete("hkcu\\software\\maker\\other", true), Ok(()));
        assert_eq!(registry.children("hkcu\\software\\maker"), ["Game"]);
        assert_eq!(join("hkcu", "\\Software\\\\WOW6432Node\\A\\"), Ok("hkcu\\Software\\A".into()));
    }
    #[test]
    fn file_format() {
        let mut nodes = Nodes::new();
        let values = vec![
            Data { name: "back\\slash\ttab\nline".into(), kind: REG_SZ, bytes: wide("Größe\0") },
            Data { name: String::new(), kind: 3, bytes: vec![] },
            Data { name: "\\n[x]".into(), kind: REG_DWORD, bytes: vec![1, 0, 0xff, 0x80] },
        ];
        nodes.insert("hkcu\\a[b]".into(), Node { path: "HKCU\\A[b]".into(), values });
        nodes.insert("hkcu\\empty".into(), Node { path: "HKCU\\Empty".into(), values: vec![] });
        assert_eq!(parse(&text(&nodes)), nodes);
        assert!(parse("nothing\n\t\t\na\tb\tc\n[]\n").is_empty());
    }
}
