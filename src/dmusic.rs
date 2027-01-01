//! DirectMusic, as far as games use it for playing files: sounds of the kind WAVE go to the mixer of DirectSound.
//! Music in MIDI files and segments made with DirectMusic Producer stays silent.
#![allow(non_snake_case)]
use crate::dsound::{self, buffer, mixer};
use gunnlod::com::{self, guid, Class, Guid, Hresult, Interface, Ref, This, E_POINTER, S_OK};
use gunnlod::interfaces;

mod loader;
mod performance;
pub mod segment;

const DMUS_E_NOT_FOUND: Hresult = 0x8878_1161;
const DMUS_E_UNSUPPORTED_STREAM: Hresult = 0x8878_1150;

const CLSID_PERFORMANCE: Guid = guid(0xd2ac2881, 0xb39b, 0x11d1, 0x8704_00600893b1bd);
const CLSID_SEGMENT: Guid = guid(0xd2ac2882, 0xb39b, 0x11d1, 0x8704_00600893b1bd);
const CLSID_LOADER: Guid = guid(0xd2ac2892, 0xb39b, 0x11d1, 0x8704_00600893b1bd);
const IMUSIC: Guid = guid(0x6536115a, 0x7b2d, 0x11d2, 0xba18_0000f875ac12);
const IMUSIC8: Guid = guid(0x2d3629f7, 0x813d, 0x4939, 0x8508_f05c6b75fd97);
const IPATH: Guid = guid(0xc87631f5, 0x23be, 0x4986, 0x8836_05832fcc48f9);
const ISTATE: Guid = guid(0xa3afdcc7, 0xd3ee, 0x11d1, 0xbc8d_00a0c922e6eb);
const ISTATE8: Guid = guid(0xa50e4730, 0x0ae4, 0x48a7, 0x9839_bc04bfe07772);

/// For `CoCreateInstance`. None for other classes.
pub unsafe fn create_instance(class: &Guid, interface: *const Guid, out: *mut usize) -> Option<Hresult> {
    unsafe fn give<T: Class>(data: T, interface: *const Guid, out: *mut usize) -> Hresult {
        let object = Ref::new(data);
        com::query(com::from_address::<T>(object.address()), interface, out)
    }
    Some(match *class {
        CLSID_PERFORMANCE => give(performance::Performance::default(), interface, out),
        CLSID_SEGMENT => give(segment::Segment::default(), interface, out),
        CLSID_LOADER => give(loader::Loader::default(), interface, out),
        _ => return None,
    })
}

/// Music time has 768 parts of a quarter, and there are 120 quarters in a minute unless a segment says otherwise.
const MUSIC_TICKS: i64 = 1536;
/// Reference time counts in units of 100 ns.
const REFERENCE_TICKS: i64 = 10_000_000;

// --- Music: the ports for instruments. There are none. ---

pub struct Music;
impl Class for Music {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Music, "IDirectMusic"; [IMUSIC, IMUSIC8] {
            EnumPort "CreateMusicBuffer@16" "CreatePort@20" "EnumMasterClock@12" "GetMasterClock@12" "SetMasterClock@8"
            MusicActivate "GetDefaultPort@8" SetDirectSound "SetExternalMasterClock@8" })
    }
}
unsafe extern "win64" fn EnumPort(_this: This<Music>, _index: u32, _out: usize) -> Hresult {
    com::S_FALSE
}
unsafe extern "win64" fn MusicActivate(_this: This<Music>, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetDirectSound(_this: This<Music>, _sound: usize, _window: usize) -> Hresult {
    S_OK
}

// --- Audio paths ---

/// Several segments can play on a path, which has a volume and a place for all of them.
pub struct Path {
    settings: Ref<buffer::Buffer>,
}
impl Path {
    fn new(has_place: bool) -> Path {
        Path { settings: Ref::new(buffer::for_path(has_place)) }
    }
    fn voice(&self) -> u32 {
        self.settings.voice
    }
}
impl Class for Path {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Path, "IDirectMusicAudioPath"; [IPATH] { GetObjectInPath PathActivate SetPathVolume ConvertPChannel })
    }
}
/// The only object in a path is its buffer.
unsafe extern "win64" fn GetObjectInPath(
    this: This<Path>, _channel: u32, stage: u32, _buffer: u32, _class: *const Guid, index: u32, interface: *const Guid,
    out: *mut usize,
) -> Hresult {
    const BUFFER: u32 = 0x6000;
    const PRIMARY_BUFFER: u32 = 0x8000;
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    match (stage, index) {
        (BUFFER, 0) => com::query(com::from_address::<buffer::Buffer>(this.settings.address()), interface, out),
        (PRIMARY_BUFFER, 0) => {
            let primary = Ref::new(buffer::shared_primary());
            com::query(com::from_address::<buffer::Buffer>(primary.address()), interface, out)
        }
        _ => DMUS_E_NOT_FOUND,
    }
}
unsafe extern "win64" fn PathActivate(_this: This<Path>, _on: i32) -> Hresult {
    S_OK
}
/// A change over some time happens at once.
unsafe extern "win64" fn SetPathVolume(this: This<Path>, volume: i32, _milliseconds: u32) -> Hresult {
    mixer::with(this.voice(), |v| v.volume = volume.clamp(-10_000, 0));
    S_OK
}
unsafe extern "win64" fn ConvertPChannel(_this: This<Path>, channel: u32, out: *mut u32) -> Hresult {
    *out = channel;
    S_OK
}

// --- Segment states: a segment that is playing ---

pub struct State {
    voice: u32,
    segment: Ref<segment::Segment>,
    started: i64,
}
impl Class for State {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(State, "IDirectMusicSegmentState"; [ISTATE, ISTATE8] {
            GetStateRepeats GetSegment GetStartTime GetSeek GetStateStartPoint "SetTrackConfig@24" "GetObjectInPath@32" })
    }
}
unsafe extern "win64" fn GetStateRepeats(this: This<State>, out: *mut u32) -> Hresult {
    *out = mixer::with(this.voice, |v| v.repeats).unwrap_or(0);
    S_OK
}
unsafe extern "win64" fn GetSegment(this: This<State>, out: *mut usize) -> Hresult {
    this.segment.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetStartTime(this: This<State>, out: *mut i32) -> Hresult {
    *out = this.started as i32;
    S_OK
}
unsafe extern "win64" fn GetSeek(this: This<State>, out: *mut i32) -> Hresult {
    *out = mixer::with(this.voice, |v| (v.position * MUSIC_TICKS as f64 / f64::from(v.rate)) as i32).unwrap_or(0);
    S_OK
}
unsafe extern "win64" fn GetStateStartPoint(this: This<State>, out: *mut i32) -> Hresult {
    *out = this.segment.start();
    S_OK
}
