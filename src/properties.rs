//! The properties of a window for the taskbar of Windows, such as the number that groups windows of one program.
//! The Dock has no use for them. They are only kept, so that a program reads back what it has set.
#![allow(non_snake_case)]
use crate::modules::api;
use crate::ole32::{self, Value};
use crate::user32;
use crate::wasapi::{PropertyKey, IPROPERTY_STORE};
use gunnlod::com::{Class, Guid, Hresult, Interface, Ref, This, E_INVALIDARG, E_NOINTERFACE, E_POINTER, S_OK};
use gunnlod::interfaces;
use std::sync::Mutex;

api! { SHGetPropertyStoreForWindow }

struct Property {
    window: usize,
    key: PropertyKey,
    value: Value,
}
static ALL: Mutex<Vec<Property>> = Mutex::new(Vec::new());

struct Store {
    window: usize,
}
impl Class for Store {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Store, "IPropertyStore"; [IPROPERTY_STORE] { GetCount GetAt GetValue SetValue Commit })
    }
}
unsafe extern "win64" fn SHGetPropertyStoreForWindow(window: usize, id: *const Guid, out: *mut usize) -> Hresult {
    const INVALID_WINDOW: Hresult = 0x8007_0578;
    if id.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if !user32::exists(window) {
        return INVALID_WINDOW;
    }
    // Windows that are gone may leave their properties behind.
    ALL.lock().unwrap().retain(|p| user32::exists(p.window));
    Ref::new(Store { window }).give_as(&*id, out);
    if *out == 0 { E_NOINTERFACE } else { S_OK }
}
unsafe extern "win64" fn GetCount(this: This<Store>, out: *mut u32) -> Hresult {
    *out = ALL.lock().unwrap().iter().filter(|p| p.window == this.window).count() as u32;
    S_OK
}
unsafe extern "win64" fn GetAt(this: This<Store>, index: u32, out: *mut PropertyKey) -> Hresult {
    let all = ALL.lock().unwrap();
    let Some(found) = all.iter().filter(|p| p.window == this.window).nth(index as usize) else { return E_INVALIDARG };
    *out = found.key;
    S_OK
}
unsafe extern "win64" fn GetValue(this: This<Store>, key: *const PropertyKey, out: *mut Value) -> Hresult {
    *out = Value([0; 3]);
    let all = ALL.lock().unwrap();
    match all.iter().find(|p| p.window == this.window && p.key == *key) {
        Some(found) => ole32::copy(out, &found.value),
        None => S_OK,
    }
}
/// An empty value takes the property away.
unsafe extern "win64" fn SetValue(this: This<Store>, key: *const PropertyKey, value: *const Value) -> Hresult {
    let mut all = ALL.lock().unwrap();
    if let Some(i) = all.iter().position(|p| p.window == this.window && p.key == *key) {
        ole32::clear(&mut all.swap_remove(i).value);
    }
    if (*value).0[0] as u16 != 0 {
        let mut kept = Value([0; 3]);
        ole32::copy(&mut kept, value);
        all.push(Property { window: this.window, key: *key, value: kept });
    }
    S_OK
}
unsafe extern "win64" fn Commit(_this: This<Store>) -> Hresult {
    S_OK
}
