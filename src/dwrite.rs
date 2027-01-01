//! DirectWrite on Core Text. The factory keeps the loaders supplied by the application alive.
#![allow(non_snake_case)]
use crate::modules::api;
use gunnlod::com::{self, guid, Class, Guid, Interface, Ref, This, E_INVALIDARG, E_POINTER, S_OK};
use std::sync::{Mutex, OnceLock};
use crate::kernel32::str_w;
use com::{E_FAIL, E_NOTIMPL};
mod files;
mod fonts;
mod glyphs;
mod layout;
use files::{CreateCustomFontCollection, CreateCustomFontFileReference, CreateFontFace};
use fonts::GetSystemFontCollection;
use glyphs::{CreateCustomRenderingParams, CreateGlyphRunAnalysis, CreateMonitorRenderingParams, CreateRenderingParams};
use layout::{CreateTextFormat, CreateTextLayout, GdiLayout};

const SMALL_BUFFER: u32 = 0x8007_007a;
unsafe fn copy(text: &str, out: *mut u16, room: u32) -> u32 {
    if out.is_null() { return E_POINTER }
    if text.encode_utf16().count() >= room as usize { return SMALL_BUFFER }
    for (i, unit) in text.encode_utf16().chain([0]).enumerate() {
        *out.add(i) = unit;
    }
    S_OK
}

// All objects stored here are immutable Core Foundation values returned by Create or Copy.
type Raw = *const std::ffi::c_void;
struct Owned(Raw);
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() { unsafe { crate::cocoa::CFRelease(self.0) } }
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Range { start: isize, len: isize }
extern "C" {
    fn CFStringCreateWithCharacters(allocator: Raw, text: *const u16, len: isize) -> Raw;
    fn CFStringGetLength(s: Raw) -> isize;
    fn CFStringGetCharacters(s: Raw, range: Range, out: *mut u16);
    fn CFArrayGetCount(array: Raw) -> isize;
    fn CFArrayGetValueAtIndex(array: Raw, index: isize) -> Raw;
}
impl Owned {
    fn string(text: &[u16]) -> Self {
        unsafe { Self(CFStringCreateWithCharacters(std::ptr::null(), text.as_ptr(), text.len() as isize)) }
    }
    unsafe fn text(&self) -> String {
        if self.0.is_null() { return String::new() }
        let len = CFStringGetLength(self.0);
        let mut units = vec![0; len as usize];
        CFStringGetCharacters(self.0, Range { start: 0, len }, units.as_mut_ptr());
        String::from_utf16_lossy(&units)
    }
}

api! { DWriteCreateFactory }

#[derive(Default)]
struct Factory {
    files: Mutex<Vec<com::Unknown>>,
    collections: Mutex<Vec<com::Unknown>>,
}
impl Class for Factory {
    fn interfaces(&self) -> &'static [Interface] {
        const FACTORY: Guid = guid(0xb859ee5a, 0xd838, 0x4b5b, 0xa2e8_1adc7d93db48);
        gunnlod::interfaces!(Factory, "IDWriteFactory"; [FACTORY] {
            GetSystemFontCollection CreateCustomFontCollection RegisterCollection UnregisterCollection
            "CreateFontFileReference" CreateCustomFontFileReference CreateFontFace
            CreateRenderingParams CreateMonitorRenderingParams CreateCustomRenderingParams
            RegisterFile UnregisterFile CreateTextFormat "CreateTypography" "GetGdiInterop" CreateTextLayout
            GdiLayout "CreateEllipsisTrimmingSign" "CreateTextAnalyzer"
            "CreateNumberSubstitution" CreateGlyphRunAnalysis
        })
    }
}
unsafe extern "win64" fn DWriteCreateFactory(kind: u32, iid: *const Guid, out: *mut usize) -> u32 {
    static SHARED: OnceLock<Ref<Factory>> = OnceLock::new();
    if out.is_null() { return E_POINTER }
    *out = 0;
    if iid.is_null() || kind > 1 { return E_INVALIDARG }
    let create = || Ref::new(Factory::default());
    let factory = if kind == 0 { SHARED.get_or_init(create).clone() } else { create() };
    com::query(com::from_address::<Factory>(factory.address()), iid, out)
}

unsafe fn register(list: &Mutex<Vec<com::Unknown>>, address: usize) -> u32 {
    const ALREADY_REGISTERED: u32 = 0x8898_5006;
    // AddRef and Release can call back into the factory. Keep them outside the lock.
    let Some(loader) = com::Unknown::new(address) else { return E_INVALIDARG };
    let mut loaders = list.lock().unwrap();
    if loaders.iter().any(|l| l.0 == address) { return ALREADY_REGISTERED }
    loaders.push(loader);
    S_OK
}
fn unregister(list: &Mutex<Vec<com::Unknown>>, address: usize) -> u32 {
    let mut loaders = list.lock().unwrap();
    let Some(index) = loaders.iter().position(|l| l.0 == address) else { return E_INVALIDARG };
    let _loader = loaders.swap_remove(index);
    drop(loaders);
    S_OK
}
unsafe extern "win64" fn RegisterCollection(this: This<Factory>, loader: usize) -> u32 {
    register(&this.collections, loader)
}
unsafe extern "win64" fn UnregisterCollection(this: This<Factory>, loader: usize) -> u32 {
    unregister(&this.collections, loader)
}
unsafe extern "win64" fn RegisterFile(this: This<Factory>, loader: usize) -> u32 {
    register(&this.files, loader)
}
unsafe extern "win64" fn UnregisterFile(this: This<Factory>, loader: usize) -> u32 {
    unregister(&this.files, loader)
}
