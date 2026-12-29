//! Fiber-local storage. The values are in the slots of the thread while a fiber runs, and in the
//! fiber otherwise.
use super::{TlsAlloc, TlsFree, TlsGetValue, TlsSetValue};
use crate::kernel32::Bool;
use crate::modules::api;
use std::sync::Mutex;

api! { FlsAlloc FlsFree FlsGetValue FlsSetValue }

type Callback = unsafe extern "win64" fn(usize);
/// The indexes in use, and what to call for the values of a fiber or thread when it ends.
static FLS: Mutex<Vec<(u32, Option<Callback>)>> = Mutex::new(Vec::new());

unsafe extern "win64" fn FlsAlloc(callback: Option<Callback>) -> u32 {
    let index = TlsAlloc();
    if index != u32::MAX {
        FLS.lock().unwrap().push((index, callback));
    }
    index
}
unsafe extern "win64" fn FlsFree(index: u32) -> Bool {
    let callback = {
        let mut all = FLS.lock().unwrap();
        all.iter().position(|(i, _)| *i == index).and_then(|at| all.remove(at).1)
    };
    let value = TlsGetValue(index);
    if let (Some(callback), true) = (callback, value != 0) {
        callback(value);
    }
    TlsFree(index)
}
unsafe extern "win64" fn FlsGetValue(index: u32) -> usize {
    TlsGetValue(index)
}
unsafe extern "win64" fn FlsSetValue(index: u32, value: usize) -> Bool {
    TlsSetValue(index, value)
}

/// Replaces all values of the current thread, and returns the old ones. What is not in `new` becomes 0.
pub unsafe fn swap(new: Vec<(u32, usize)>) -> Vec<(u32, usize)> {
    let indexes: Vec<u32> = FLS.lock().unwrap().iter().map(|(index, _)| *index).collect();
    let mut old = Vec::new();
    for index in indexes {
        let value = TlsGetValue(index);
        if value != 0 {
            old.push((index, value));
        }
        TlsSetValue(index, new.iter().find(|(i, _)| *i == index).map_or(0, |(_, value)| *value));
    }
    old
}
/// Called when the current thread or a fiber ends.
pub fn finish() {
    let all = FLS.lock().unwrap().clone();
    for (index, callback) in all {
        unsafe {
            let value = TlsGetValue(index);
            if value != 0 {
                TlsSetValue(index, 0);
                if let Some(callback) = callback {
                    callback(value);
                }
            }
        }
    }
}
