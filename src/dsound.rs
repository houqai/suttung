//! DirectSound, on top of the default output unit of macOS. Recording does not exist.
#![allow(non_snake_case)]
use crate::kernel32::Bool;
use crate::modules::{api, Handle};
use gunnlod::com::{self, guid, Class, Guid, Hresult, Interface, Ref, This, S_OK};
use gunnlod::interfaces;

pub mod buffer;
pub mod mixer;
mod space;

const DSERR_CONTROLUNAVAIL: Hresult = 0x8878_001e;
const DSERR_INVALIDCALL: Hresult = 0x8878_0032;
const DSERR_BADFORMAT: Hresult = 0x8878_0064;
pub const DSERR_NODRIVER: Hresult = 0x8878_0078;
const DSERR_ALREADYINITIALIZED: Hresult = 0x8878_0082;
const DSERR_FXUNAVAILABLE: Hresult = 0x8878_00dc;
const DSERR_INVALIDPARAM: Hresult = 0x8007_0057;
const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110;

pub const CLASSES: [Guid; 2] = [
    guid(0x47d4d946, 0x62e8, 0x11cf, 0x93bc_444553540000),
    guid(0x3901cc3f, 0x84b5, 0x4fa4, 0xba35_aa8172b8a09b),
];
const ISOUND: Guid = guid(0x279afa83, 0x4981, 0x11ce, 0xa521_0020af0be560);
const ISOUND8: Guid = guid(0xc50a7e93, 0xf395, 0x4834, 0x9ef6_7fa99de50966);
/// The only device, under a name of its own and under that of the default one.
const DEVICE: Guid = guid(0x6a5d1f7e, 0x3c42, 0x4b0e, 0x9d15_53757474756e);

api! {
    DirectSoundCreate DirectSoundCreate8 DirectSoundEnumerateA DirectSoundEnumerateW DirectSoundCaptureCreate
    DirectSoundCaptureCreate8 DirectSoundCaptureEnumerateA DirectSoundCaptureEnumerateW GetDeviceID
}
pub const ORDINALS: &[(u16, &str)] = &[
    (1, "DirectSoundCreate"),
    (2, "DirectSoundEnumerateA"),
    (3, "DirectSoundEnumerateW"),
    (6, "DirectSoundCaptureCreate"),
    (7, "DirectSoundCaptureEnumerateA"),
    (8, "DirectSoundCaptureEnumerateW"),
    (9, "GetDeviceID"),
    (11, "DirectSoundCreate8"),
    (12, "DirectSoundCaptureCreate8"),
];

pub struct Sound;
impl Class for Sound {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Sound, "IDirectSound"; [ISOUND, ISOUND8] {
            CreateSoundBuffer GetCaps DuplicateSoundBuffer SetCooperativeLevel Compact GetSpeakerConfig SetSpeakerConfig
            Initialize VerifyCertification })
    }
}
/// None if this Mac has no output for sound.
pub fn new() -> Option<Ref<Sound>> {
    mixer::has_device().then(|| Ref::new(Sound))
}
unsafe extern "win64" fn CreateSoundBuffer(
    _this: This<Sound>, description: *const buffer::Description, out: *mut usize, outer: usize,
) -> Hresult {
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    *out = 0;
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    match buffer::new(description) {
        Ok(buffer) => {
            Ref::new(buffer).give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
/// The copy plays by itself, but has the same samples.
unsafe extern "win64" fn DuplicateSoundBuffer(_this: This<Sound>, from: This<buffer::Buffer>, out: *mut usize) -> Hresult {
    let (Some(from), false) = (from.get(), out.is_null()) else { return DSERR_INVALIDPARAM };
    *out = 0;
    let Some(copy) = from.copy() else { return DSERR_INVALIDCALL };
    Ref::new(copy).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetCaps(_this: This<Sound>, out: *mut [u32; 24]) -> Hresult {
    // Everything is mixed by the processor, as on all newer computers.
    const ALL_FORMATS: u32 = 0xf0f;
    const ANY_RATE: u32 = 0x10;
    let Some(out) = out.as_mut().filter(|o| o[0] >= 96) else { return DSERR_INVALIDPARAM };
    out[1..].fill(0);
    out[1..5].copy_from_slice(&[ALL_FORMATS | ANY_RATE, 100, 200_000, 1]);
    S_OK
}
unsafe extern "win64" fn SetCooperativeLevel(_this: This<Sound>, _window: Handle, level: u32) -> Hresult {
    if (1..=4).contains(&level) { S_OK } else { DSERR_INVALIDPARAM }
}
unsafe extern "win64" fn Compact(_this: This<Sound>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetSpeakerConfig(_this: This<Sound>, out: *mut u32) -> Hresult {
    const STEREO: u32 = 4;
    const WIDE: u32 = 20 << 16;
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    *out = STEREO | WIDE;
    S_OK
}
unsafe extern "win64" fn SetSpeakerConfig(_this: This<Sound>, _speakers: u32) -> Hresult {
    S_OK
}
/// Objects of `CoCreateInstance` need this call. All others have had it, but some programs do it again.
unsafe extern "win64" fn Initialize(_this: This<Sound>, _device: *const Guid) -> Hresult {
    S_OK
}
unsafe extern "win64" fn VerifyCertification(_this: This<Sound>, out: *mut u32) -> Hresult {
    const UNCERTIFIED: u32 = 1;
    *out = UNCERTIFIED;
    S_OK
}

/// For `CoCreateInstance`.
pub unsafe fn create_instance(interface: *const Guid, out: *mut usize) -> Hresult {
    match new() {
        Some(sound) => com::query(com::from_address::<Sound>(sound.address()), interface, out),
        None => DSERR_NODRIVER,
    }
}
unsafe extern "win64" fn DirectSoundCreate(_device: *const Guid, out: *mut usize, outer: usize) -> Hresult {
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    *out = 0;
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(sound) = new() else { return DSERR_NODRIVER };
    sound.give_to(out);
    S_OK
}
unsafe extern "win64" fn DirectSoundCreate8(device: *const Guid, out: *mut usize, outer: usize) -> Hresult {
    DirectSoundCreate(device, out, outer)
}
unsafe extern "win64" fn DirectSoundCaptureCreate(_device: usize, _out: usize, _outer: usize) -> Hresult {
    DSERR_NODRIVER
}
unsafe extern "win64" fn DirectSoundCaptureCreate8(_device: usize, _out: usize, _outer: usize) -> Hresult {
    DSERR_NODRIVER
}

const NAMES: [(Option<Guid>, &str); 2] = [(None, "Primary Sound Driver\0"), (Some(DEVICE), "Default output\0")];
unsafe extern "win64" fn DirectSoundEnumerateA(
    f: Option<unsafe extern "win64" fn(*const Guid, *const u8, *const u8, usize) -> Bool>, argument: usize,
) -> Hresult {
    let Some(f) = f else { return DSERR_INVALIDPARAM };
    for (device, name) in NAMES {
        // Programs of 32 bits only reach memory from the heap and the stack.
        let (name, module) = (name.as_bytes().to_vec(), vec![0u8]);
        if f(device.as_ref().map_or(std::ptr::null(), |d| d), name.as_ptr(), module.as_ptr(), argument) == 0 {
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn DirectSoundEnumerateW(
    f: Option<unsafe extern "win64" fn(*const Guid, *const u16, *const u16, usize) -> Bool>, argument: usize,
) -> Hresult {
    let Some(f) = f else { return DSERR_INVALIDPARAM };
    for (device, name) in NAMES {
        let (name, module) = (name.encode_utf16().collect::<Vec<_>>(), vec![0u16]);
        if f(device.as_ref().map_or(std::ptr::null(), |d| d), name.as_ptr(), module.as_ptr(), argument) == 0 {
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn DirectSoundCaptureEnumerateA(_f: usize, _argument: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn DirectSoundCaptureEnumerateW(_f: usize, _argument: usize) -> Hresult {
    S_OK
}
/// Names the device behind one of the GUIDs that stand for the default ones.
unsafe extern "win64" fn GetDeviceID(wanted: *const Guid, out: *mut Guid) -> Hresult {
    const DEFAULT: Guid = guid(0xdef00000, 0x9c6d, 0x47ed, 0xaaf1_4dda8f2b5c03);
    const DEFAULT_VOICE: Guid = guid(0xdef00002, 0x9c6d, 0x47ed, 0xaaf1_4dda8f2b5c03);
    if wanted.is_null() || out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    if ![DEFAULT, DEFAULT_VOICE, DEVICE].contains(&*wanted) {
        return DSERR_NODRIVER;
    }
    *out = DEVICE;
    S_OK
}
