//! Lists of devices (setupapi.dll). There is one device: the graphics card, with the same name and numbers that DXGI
//! gives. Some games look for it here and tell the user that there is no graphics card if they do not find it.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_w, Bool, ERROR_INVALID_HANDLE};
use crate::modules::{api, Handle};
use gunnlod::com::{guid, Guid};

api! {
    SetupDiGetClassDevsA SetupDiGetClassDevsW SetupDiGetClassDevsExW SetupDiEnumDeviceInfo SetupDiDestroyDeviceInfoList
    SetupDiGetDeviceRegistryPropertyA SetupDiGetDeviceRegistryPropertyW SetupDiGetDevicePropertyW
    SetupDiGetDeviceInstanceIdA SetupDiGetDeviceInstanceIdW
}

const ERROR_INVALID_DATA: u32 = 13;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_NOT_FOUND: u32 = 1168;

/// The two kinds of lists.
const NO_DEVICES: Handle = 0x5e70_0000;
const GRAPHICS_CARD: Handle = 0x5e70_0010;
const DISPLAY_CLASS: Guid = guid(0x4d36_e968, 0xe325, 0x11ce, 0xbfc1_0800_2be1_0318);
/// The number of the device itself.
const DEVICE: u32 = 1;
const HARDWARE: &str = r"PCI\VEN_106B&DEV_0001&SUBSYS_00000000&REV_00";

/// SP_DEVINFO_DATA
#[repr(C)]
struct Device {
    size: u32,
    class: Guid,
    number: u32,
    reserved: usize,
}
narrow::sized_shape!(Device { size: u32, class: Guid, number: u32, reserved: usize });

fn list(class: Option<Guid>, enumerator: Option<String>, flags: u32) -> Handle {
    const ALL_CLASSES: u32 = 4;
    const INTERFACES: u32 = 0x10;
    let is_class = flags & ALL_CLASSES != 0 || class.is_some_and(|c| c == DISPLAY_CLASS);
    let is_bus = enumerator.is_none_or(|e| e.eq_ignore_ascii_case("PCI"));
    if is_class && is_bus && flags & INTERFACES == 0 { GRAPHICS_CARD } else { NO_DEVICES }
}
unsafe extern "win64" fn SetupDiGetClassDevsA(class: *const Guid, enumerator: *const i8, _parent: usize, flags: u32) -> Handle {
    let enumerator = (!enumerator.is_null()).then(|| crate::kernel32::str_a(enumerator));
    list(class.as_ref().copied(), enumerator, flags)
}
unsafe extern "win64" fn SetupDiGetClassDevsW(class: *const Guid, enumerator: *const u16, _parent: usize, flags: u32) -> Handle {
    list(class.as_ref().copied(), (!enumerator.is_null()).then(|| str_w(enumerator)), flags)
}
unsafe extern "win64" fn SetupDiGetClassDevsExW(
    class: *const Guid, enumerator: *const u16, parent: usize, flags: u32, _list: Handle, _computer: usize, _reserved: usize,
) -> Handle {
    SetupDiGetClassDevsW(class, enumerator, parent, flags)
}
unsafe extern "win64" fn SetupDiDestroyDeviceInfoList(_list: Handle) -> Bool {
    1
}
unsafe extern "win64" fn SetupDiEnumDeviceInfo(list: Handle, index: u32, out: *mut Device) -> Bool {
    if list != GRAPHICS_CARD || index != 0 {
        return fail(ERROR_NO_MORE_ITEMS, 0);
    }
    if out.is_null() || (*out).size as usize != size_of::<Device>() {
        return fail(ERROR_INVALID_USER_BUFFER, 0);
    }
    ((*out).class, (*out).number, (*out).reserved) = (DISPLAY_CLASS, DEVICE, 0);
    1
}
unsafe fn is_card(list: Handle, device: *const Device) -> bool {
    list == GRAPHICS_CARD && !device.is_null() && (*device).number == DEVICE
}

/// A value of the registry.
enum Value {
    Text(String),
    /// Several texts, with an empty one at the end.
    Texts(&'static [&'static str]),
}
impl Value {
    fn text(&self) -> String {
        match self {
            Value::Text(text) => format!("{text}\0"),
            Value::Texts(list) => list.iter().map(|t| format!("{t}\0")).chain(["\0".to_owned()]).collect(),
        }
    }
}
fn wide_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
/// What both kinds of properties have, by the numbers of the older one.
fn property(number: u32) -> Option<Value> {
    Some(match number {
        0 => Value::Text(gunnlod::adapter_name()),
        1 => Value::Texts(&[HARDWARE, r"PCI\VEN_106B&DEV_0001"]),
        7 => Value::Text("Display".into()),
        8 => Value::Text("{4d36e968-e325-11ce-bfc1-08002be10318}".into()),
        9 => Value::Text(r"{4d36e968-e325-11ce-bfc1-08002be10318}\0000".into()),
        0xb => Value::Text("Apple".into()),
        0x16 => Value::Text("PCI".into()),
        _ => return None,
    })
}
/// Gives bytes to a program that asks for the size first.
unsafe fn give(data: &[u8], out: *mut u8, room: u32, needed: *mut u32) -> Bool {
    if !needed.is_null() {
        *needed = data.len() as u32;
    }
    if out.is_null() || (room as usize) < data.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    1
}
unsafe fn registry_property(
    list: Handle, device: *const Device, number: u32, kind: *mut u32, out: *mut u8, room: u32, needed: *mut u32,
    encode: fn(&str) -> Vec<u8>,
) -> Bool {
    const REG_SZ: u32 = 1;
    const REG_MULTI_SZ: u32 = 7;
    if !is_card(list, device) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let Some(value) = property(number) else { return fail(ERROR_INVALID_DATA, 0) };
    if !kind.is_null() {
        *kind = if matches!(value, Value::Texts(_)) { REG_MULTI_SZ } else { REG_SZ };
    }
    give(&encode(&value.text()), out, room, needed)
}
unsafe extern "win64" fn SetupDiGetDeviceRegistryPropertyA(
    list: Handle, device: *const Device, number: u32, kind: *mut u32, out: *mut u8, room: u32, needed: *mut u32,
) -> Bool {
    registry_property(list, device, number, kind, out, room, needed, |text| text.as_bytes().to_vec())
}
unsafe extern "win64" fn SetupDiGetDeviceRegistryPropertyW(
    list: Handle, device: *const Device, number: u32, kind: *mut u32, out: *mut u8, room: u32, needed: *mut u32,
) -> Bool {
    registry_property(list, device, number, kind, out, room, needed, wide_bytes)
}

/// DEVPROPKEY: a group and a number in it.
#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    group: Guid,
    number: u32,
}
narrow::same!(PropertyKey);
unsafe extern "win64" fn SetupDiGetDevicePropertyW(
    list: Handle, device: *const Device, key: *const PropertyKey, kind: *mut u32, out: *mut u8, room: u32, needed: *mut u32,
    _flags: u32,
) -> Bool {
    const OF_DEVICE: Guid = guid(0xa45c_254e, 0xdf1c, 0x4efd, 0x8020_67d1_46a8_50e0);
    const OF_DRIVER: Guid = guid(0xa8b8_65dd, 0x2e3d, 0x4094, 0xad97_e593_a70c_75d6);
    const STRING: u32 = 0x12;
    const STRINGS: u32 = 0x2012;
    if !is_card(list, device) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let PropertyKey { group, number } = *key;
    const CLASS_ID: u32 = 10;
    if group == OF_DEVICE && number == CLASS_ID {
        const GUID: u32 = 0xd;
        *kind = GUID;
        return give(&DISPLAY_CLASS, out, room, needed);
    }
    let value = if group == OF_DEVICE {
        // These are in the same order as the older ones, but two places later.
        number.checked_sub(2).and_then(property)
    } else if group == OF_DRIVER {
        match number {
            3 => Some(Value::Text(gunnlod::DRIVER_VERSION.map(|n| n.to_string()).join("."))),
            4 => property(0),
            9 => Some(Value::Text("Apple".into())),
            _ => None,
        }
    } else {
        None
    };
    let Some(value) = value else {
        gunnlod::once(format!("suttung: the graphics card has no property {number} of a group"));
        *kind = 0;
        return fail(ERROR_NOT_FOUND, 0);
    };
    *kind = if matches!(value, Value::Texts(_)) { STRINGS } else { STRING };
    give(&wide_bytes(&value.text()), out, room, needed)
}

fn instance() -> String {
    format!("{HARDWARE}\\1\0")
}
/// Here the sizes count characters.
unsafe extern "win64" fn SetupDiGetDeviceInstanceIdA(
    list: Handle, device: *const Device, out: *mut u8, room: u32, needed: *mut u32,
) -> Bool {
    if is_card(list, device) { give(instance().as_bytes(), out, room, needed) } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn SetupDiGetDeviceInstanceIdW(
    list: Handle, device: *const Device, out: *mut u16, room: u32, needed: *mut u32,
) -> Bool {
    if !is_card(list, device) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let result = give(&wide_bytes(&instance()), out.cast(), room.saturating_mul(2), needed);
    if !needed.is_null() {
        *needed /= 2;
    }
    result
}
