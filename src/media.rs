//! Playing movies (Media Foundation: mfplat.dll, mf.dll and mfreadwrite.dll), on top of AVFoundation.
//!
//! A program resolves a file to a media source, connects its streams with sinks in a topology,
//! and gives that to a media session. Here only the session does real work. It decodes the
//! streams itself and hands the samples to the callbacks of sample grabbers, the only kind of
//! sink so far.
#![allow(non_snake_case)]
mod attributes;
mod events;
mod reader;
mod samples;
mod session;
mod source_reader;
mod topology;

use crate::kernel32::{str_w, unix_path, Bool};
use crate::modules::{api, Handle};
use crate::sys;
use attributes::{with_attributes, Attributes, HasStore, Store, Value};
use events::{
    invoke, own_result, AsyncResult, BeginGetEvent, EndGetEvent, EventQueue, Events, GetEvent, HasEvents, QueueEvent,
    IMF_MEDIA_EVENT_GENERATOR,
};
use gunnlod::com::*;
use gunnlod::interfaces;
use reader::{Format, Movie};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

api! {
    MFStartup MFShutdown MFCreateAttributes MFCreateMediaType MFCreateEventQueue MFCreateAsyncResult MFInvokeCallback
    MFPutWorkItem MFPutWaitingWorkItem MFLockPlatform MFUnlockPlatform MFGetSystemTime
    MFCreateSourceResolver MFCreateMediaSession MFCreateTopology MFCreateTopologyNode MFGetService
    MFCreateSampleGrabberSinkActivate MFCreateAudioRendererActivate MFEnumDeviceSources MFCreateDeviceSource
    MFCreateSample MFCreateAlignedMemoryBuffer MFCreateDXGIDeviceManager MFCreateSinkWriterFromURL
    MFCreateSourceReaderFromByteStream MFCreateSourceReaderFromMediaSource MFCreateSourceReaderFromURL
    MFCreateMFByteStreamOnStream MFCreateMemoryBuffer MFCreateFile MFTEnumEx MFAverageTimePerFrameToFrameRate
    MFGetStrideForBitmapInfoHeader
}

const E_NOT_SUFFICIENT_BUFFER: Hresult = 0x8007_007a;
const MF_E_INVALIDREQUEST: Hresult = 0xc00d_36b2;
const MF_E_INVALIDMEDIATYPE: Hresult = 0xc00d_36b4;
const MF_E_NO_MORE_TYPES: Hresult = 0xc00d_36b9;
const MF_E_UNSUPPORTED_SERVICE: Hresult = 0xc00d_36ba;
const MF_E_INVALIDTYPE: Hresult = 0xc00d_36bd;
const MF_E_UNSUPPORTED_BYTESTREAM_TYPE: Hresult = 0xc00d_36c4;
const MF_E_UNSUPPORTED_RATE: Hresult = 0xc00d_36d0;
const MF_E_NOT_FOUND: Hresult = 0xc00d_36d5;
const MF_E_MULTIPLE_SUBSCRIBERS: Hresult = 0xc00d_36da;
const MF_E_ATTRIBUTENOTFOUND: Hresult = 0xc00d_36e6;
const MF_E_NO_EVENTS_AVAILABLE: Hresult = 0xc00d_3e80;
const MF_E_SHUTDOWN: Hresult = 0xc00d_3e85;

/// Kinds of values in a PROPVARIANT.
mod vt {
    pub const EMPTY: u16 = 0;
    pub const R4: u16 = 4;
    pub const R8: u16 = 5;
    pub const UNKNOWN: u16 = 13;
    pub const UI4: u16 = 19;
    pub const I8: u16 = 20;
    pub const UI8: u16 = 21;
    pub const LPWSTR: u16 = 31;
    pub const CLSID: u16 = 72;
    pub const BYTES: u16 = 0x1011;
}
/// PROPVARIANT
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    data: [usize; 2],
}
crate::ole32::same_as_value!(Variant);

// --- Objects of the program ---

/// Calls a method of an object by its place in the table: `call!(object, 3, a => Type)`.
macro_rules! call {
    ($object:expr, $method:expr $(, $a:expr => $t:ty)*) => {{
        let object: usize = $object;
        let f: unsafe extern "win64" fn(usize $(, $t)*) -> Hresult = narrow::method(object, $method);
        f(object $(, $a)*)
    }};
}
use call;

/// A new reference for the program.
unsafe fn give_unknown(object: &Unknown) -> usize {
    std::mem::forget(object.clone());
    object.0
}
/// Finds out whether an object is one of ours. `id` is an interface that only this class has.
unsafe fn own<T: Class>(address: usize, id: &Guid) -> Option<Ref<T>> {
    let mut found = 0;
    if address == 0 || call!(address, 0, id => *const Guid, &mut found => *mut usize) != S_OK {
        return None;
    }
    let object = from_address::<T>(found).get();
    call!(found, 2);
    object
}

/// Copies to memory that the program frees with CoTaskMemFree.
unsafe fn task_memory(data: &[u8]) -> usize {
    let p = sys::malloc(data.len().max(1)) as *mut u8;
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    p as usize
}
unsafe fn task_text(text: &[u16]) -> usize {
    let bytes: Vec<u8> = text.iter().chain([&0]).flat_map(|u| u.to_le_bytes()).collect();
    task_memory(&bytes)
}
/// The units of a text without its zero.
unsafe fn units(text: *const u16) -> Vec<u16> {
    (0..).map(|i| *text.add(i)).take_while(|u| *u != 0).collect()
}

/// Tells the user about something that does not work, once for each text.
fn complain(text: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap();
    if !said.iter().any(|s| s == text) {
        eprintln!("suttung: {text}");
        said.push(text.into());
    }
}

// --- Small functions ---

unsafe extern "win64" fn MFStartup(_version: u32, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn MFShutdown() -> Hresult {
    S_OK
}
unsafe extern "win64" fn MFLockPlatform() -> Hresult {
    S_OK
}
unsafe extern "win64" fn MFUnlockPlatform() -> Hresult {
    S_OK
}
unsafe extern "win64" fn MFGetSystemTime() -> i64 {
    session::system_time()
}
unsafe extern "win64" fn MFCreateAttributes(out: *mut usize, _size: u32) -> Hresult {
    Ref::new(Attributes(Store::default())).give_to(out);
    S_OK
}
unsafe extern "win64" fn MFCreateMediaType(out: *mut usize) -> Hresult {
    Ref::new(MediaType(Store::default())).give_to(out);
    S_OK
}
unsafe extern "win64" fn MFCreateEventQueue(out: *mut usize) -> Hresult {
    Ref::new(EventQueue::default()).give_to(out);
    S_OK
}
unsafe extern "win64" fn MFCreateAsyncResult(object: usize, callback: usize, state: usize, out: *mut usize) -> Hresult {
    AsyncResult::new(object, callback, state).give_to(out);
    S_OK
}
unsafe extern "win64" fn MFInvokeCallback(result: usize) -> Hresult {
    let Some(result) = own_result(result) else { return E_INVALIDARG };
    invoke(result);
    S_OK
}
unsafe extern "win64" fn MFPutWorkItem(_queue: u32, callback: usize, state: usize) -> Hresult {
    if callback == 0 {
        return E_POINTER;
    }
    invoke(AsyncResult::new(0, callback, state));
    S_OK
}
unsafe extern "win64" fn MFPutWaitingWorkItem(event: Handle, _priority: i32, result: usize, key: *mut u64) -> Hresult {
    use crate::sync;
    let Some(result) = own_result(result) else { return E_INVALIDARG };
    let Some(object) = sync::objects().get(event) else { return E_INVALIDARG };
    if !key.is_null() {
        *key = 0; // it cannot be cancelled
    }
    crate::kernel32::pool::in_thread(move || {
        sync::wait(vec![object], false, sync::INFINITE);
        invoke(result);
    });
    S_OK
}
unsafe extern "win64" fn MFGetService(object: usize, service: *const Guid, id: *const Guid, out: *mut usize) -> Hresult {
    const IMF_GET_SERVICE: Guid = guid(0xfa993888, 0x4383, 0x415a, 0xa930_dd472a8cf6f7);
    *out = 0;
    let mut getter = 0;
    if object == 0 || call!(object, 0, &IMF_GET_SERVICE => *const Guid, &mut getter => *mut usize) != S_OK {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    let result = call!(getter, 3, service => *const Guid, id => *const Guid, out => *mut usize);
    call!(getter, 2);
    result
}

/// No cameras or microphones.
unsafe extern "win64" fn MFEnumDeviceSources(_wanted: usize, out: *mut usize, count: *mut u32) -> Hresult {
    (*out, *count) = (0, 0);
    S_OK
}
unsafe extern "win64" fn MFCreateDeviceSource(_wanted: usize, out: *mut usize) -> Hresult {
    *out = 0;
    MF_E_NOT_FOUND
}

/// Parts that only sinks of the program and recording need.
macro_rules! not_yet {
    ($($name:ident($($a:ident),*);)*) => {
        $(unsafe extern "win64" fn $name($($a: usize,)* out: *mut usize) -> Hresult {
            $(let _ = $a;)*
            complain(concat!(stringify!($name), " is not supported"));
            if !out.is_null() {
                *out = 0;
            }
            E_NOTIMPL
        })*
    };
}
// parameters: 2 MFCreateDXGIDeviceManager
// parameters: 4 MFCreateSinkWriterFromURL
not_yet! {
    MFCreateDXGIDeviceManager(_token);
    MFCreateSinkWriterFromURL(_url, _stream, _attributes);
}

/// No separate decoders. The readers and sessions here always find what they need.
unsafe extern "win64" fn MFTEnumEx(
    _category: *const Guid, _flags: u32, _input: usize, _output: usize, out: *mut usize, count: *mut u32,
) -> Hresult {
    (*out, *count) = (0, 0);
    S_OK
}
unsafe extern "win64" fn MFAverageTimePerFrameToFrameRate(time: u64, over: *mut u32, under: *mut u32) -> Hresult {
    const SECOND: u64 = 10_000_000;
    // Times are rounded, which hides the usual rates.
    const USUAL: [(u32, u32); 8] =
        [(60000, 1001), (30000, 1001), (24000, 1001), (60, 1), (30, 1), (50, 1), (25, 1), (24, 1)];
    let is_near = |(a, b): &(u32, u32)| (SECOND * u64::from(*b) / u64::from(*a)).abs_diff(time) <= 1;
    let gcd = |mut a: u64, mut b: u64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    (*over, *under) = match USUAL.iter().find(|r| is_near(r)) {
        Some(rate) => *rate,
        None if time == 0 => (0, 0),
        None => {
            let by = gcd(SECOND, time);
            ((SECOND / by) as u32, u32::try_from(time / by).unwrap_or(u32::MAX))
        }
    };
    S_OK
}
/// Pictures with red, green and blue go from bottom to top, which makes the distance negative.
unsafe extern "win64" fn MFGetStrideForBitmapInfoHeader(format: u32, width: u32, out: *mut i32) -> Hresult {
    let aligned = |bytes: u32| -(bytes.next_multiple_of(4) as i32);
    *out = match format {
        20 => aligned(width * 3),
        21 | 22 => aligned(width * 4),
        23 | 24 => aligned(width * 2),
        other => match &other.to_le_bytes() {
            b"NV12" | b"YV12" | b"I420" | b"IYUV" => width as i32,
            b"YUY2" | b"UYVY" | b"P010" => width as i32 * 2,
            b"AYUV" => width as i32 * 4,
            _ => return MF_E_INVALIDMEDIATYPE,
        },
    };
    S_OK
}

// --- Media types ---

const MF_MT_MAJOR_TYPE: Guid = guid(0x48eba18e, 0xf8c9, 0x4687, 0xbf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: Guid = guid(0xf7e34c9a, 0x42e8, 0x4714, 0xb74b_cb29d72c35e5);
const MF_MT_ALL_SAMPLES_INDEPENDENT: Guid = guid(0xc9173739, 0x5e56, 0x461c, 0xb713_46fb995cb95f);
const MF_MT_FRAME_SIZE: Guid = guid(0x1652c33d, 0xd6b2, 0x4012, 0xb834_72030849a37d);
const MF_MT_FRAME_RATE: Guid = guid(0xc459a2e8, 0x3d2c, 0x4e44, 0xb132_fee5156c7bb0);
const MF_MT_PIXEL_ASPECT_RATIO: Guid = guid(0xc6376a1e, 0x8d0a, 0x4027, 0xbe45_6d9a0ad39bb6);
const MF_MT_INTERLACE_MODE: Guid = guid(0xe2724bb8, 0xe676, 0x4806, 0xb4b2_a8d6efb44ccd);
const MF_MT_AUDIO_NUM_CHANNELS: Guid = guid(0x37e48bf5, 0x645e, 0x4c5b, 0x89de_ada9e29b696a);
const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = guid(0x5faeeae7, 0x0290, 0x4c31, 0x9e8a_c534f68d9dba);
const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = guid(0xf2deb57f, 0x40fa, 0x4764, 0xaa33_ed4f2d1ff669);
const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid = guid(0x1aab75c8, 0xcfef, 0x451c, 0xab95_ac034b8e1731);
const MF_MT_AUDIO_BLOCK_ALIGNMENT: Guid = guid(0x322de230, 0x9eeb, 0x43bd, 0xab7a_ff412251541d);

/// Kinds of data have a GUID that starts with a number, or with a four-character code.
const fn format_guid(number: u32) -> Guid {
    guid(number, 0, 0x10, 0x8000_00aa00389b71)
}
const fn fourcc(code: &[u8; 4]) -> Guid {
    format_guid(u32::from_le_bytes(*code))
}
const VIDEO: Guid = fourcc(b"vids");
const AUDIO: Guid = fourcc(b"auds");

struct MediaType(Store);
impl HasStore for MediaType {
    fn store(&self) -> &Store {
        &self.0
    }
}
const IMF_MEDIA_TYPE: Guid = guid(0x44ae0fa8, 0xea31, 0x4109, 0x8d2e_4cae4997c555);
impl Class for MediaType {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(MediaType, "IMFMediaType"; [IMF_MEDIA_TYPE] {
            GetMajorType IsCompressedFormat IsEqual "GetRepresentation" "FreeRepresentation" })
    }
}
impl MediaType {
    /// The type of a track as it is in the file.
    fn of(format: &Format) -> Ref<MediaType> {
        let pair = |a: u32, b: u32| Value::Long(u64::from(a) << 32 | u64::from(b));
        let codec = |code: &[u8; 4]| match code {
            b"avc1" | b"avc3" => fourcc(b"H264"),
            b"hvc1" | b"hev1" => fourcc(b"HEVC"),
            b"aac " => format_guid(0x1610),
            b".mp3" => format_guid(0x55),
            b"lpcm" => format_guid(1),
            other => fourcc(&other.map(|c| c.to_ascii_uppercase())),
        };
        Ref::new(MediaType(Store::with(match format {
            Format::Video { codec: c, width, height, rate } => vec![
                (MF_MT_MAJOR_TYPE, Value::Guid(VIDEO)),
                (MF_MT_SUBTYPE, Value::Guid(codec(c))),
                (MF_MT_FRAME_SIZE, pair(*width, *height)),
                (MF_MT_FRAME_RATE, pair(*rate, 1000)),
                (MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)),
                (MF_MT_INTERLACE_MODE, Value::Number(2)), // progressive
                (MF_MT_ALL_SAMPLES_INDEPENDENT, Value::Number(0)),
            ],
            Format::Audio { codec: c, channels, rate } => vec![
                (MF_MT_MAJOR_TYPE, Value::Guid(AUDIO)),
                (MF_MT_SUBTYPE, Value::Guid(codec(c))),
                (MF_MT_AUDIO_NUM_CHANNELS, Value::Number(*channels)),
                (MF_MT_AUDIO_SAMPLES_PER_SECOND, Value::Number(*rate)),
                (MF_MT_AUDIO_BITS_PER_SAMPLE, Value::Number(16)),
                (MF_MT_AUDIO_BLOCK_ALIGNMENT, Value::Number(1)),
                (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, Value::Number(16000)),
            ],
        })))
    }
}
unsafe extern "win64" fn GetMajorType(this: This<MediaType>, out: *mut Guid) -> Hresult {
    let Some(major) = this.0.guid(&MF_MT_MAJOR_TYPE) else { return MF_E_ATTRIBUTENOTFOUND };
    *out = major;
    S_OK
}
unsafe extern "win64" fn IsCompressedFormat(this: This<MediaType>, out: *mut Bool) -> Hresult {
    let plain = [1, 3, 20, 21, 22, 23, 24].map(format_guid);
    let raw = [b"NV12", b"YUY2", b"UYVY", b"I420", b"IYUV", b"YV12", b"AYUV", b"P010"].map(fourcc);
    *out = this.0.guid(&MF_MT_SUBTYPE).is_some_and(|s| !plain.contains(&s) && !raw.contains(&s)) as Bool;
    S_OK
}
unsafe extern "win64" fn IsEqual(this: This<MediaType>, other: This<MediaType>, flags: *mut u32) -> Hresult {
    const MAJOR: u32 = 1;
    const FORMAT: u32 = 2;
    const DATA: u32 = 4;
    const USER_DATA: u32 = 8;
    let Some(other) = other.get() else { return E_INVALIDARG };
    let same = |key| this.0.get(key) == other.0.get(key);
    let (a, b) = (this.0.all(), other.0.all());
    let all = a.len() == b.len() && a.iter().all(|x| b.contains(x));
    let mut result = USER_DATA;
    for (yes, flag) in [(same(&MF_MT_MAJOR_TYPE), MAJOR), (same(&MF_MT_SUBTYPE), FORMAT), (all, DATA)] {
        result |= if yes { flag } else { 0 };
    }
    if !flags.is_null() {
        *flags = result;
    }
    if all { S_OK } else { S_FALSE }
}

/// Offers the one type that a stream has.
struct TypeHandler {
    kind: Ref<MediaType>,
}
impl Class for TypeHandler {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_MEDIA_TYPE_HANDLER: Guid = guid(0xe93dcf6c, 0x4b07, 0x4e1e, 0x8123_aa16ed6eadf5);
        interfaces!(TypeHandler, "IMFMediaTypeHandler"; [IMF_MEDIA_TYPE_HANDLER] {
            IsMediaTypeSupported GetMediaTypeCount GetMediaTypeByIndex SetCurrentMediaType GetCurrentMediaType GetHandledMajorType })
    }
}
unsafe extern "win64" fn IsMediaTypeSupported(this: This<TypeHandler>, kind: This<MediaType>, better: *mut usize) -> Hresult {
    if !better.is_null() {
        *better = 0;
    }
    let same = |key| kind.get().is_some_and(|k| k.0.get(key) == this.kind.0.get(key));
    if same(&MF_MT_MAJOR_TYPE) && same(&MF_MT_SUBTYPE) { S_OK } else { MF_E_INVALIDMEDIATYPE }
}
unsafe extern "win64" fn GetMediaTypeCount(_this: This<TypeHandler>, out: *mut u32) -> Hresult {
    *out = 1;
    S_OK
}
unsafe extern "win64" fn GetMediaTypeByIndex(this: This<TypeHandler>, index: u32, out: *mut usize) -> Hresult {
    if index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    this.kind.give_to(out);
    S_OK
}
unsafe extern "win64" fn SetCurrentMediaType(this: This<TypeHandler>, kind: This<MediaType>) -> Hresult {
    IsMediaTypeSupported(this, kind, std::ptr::null_mut())
}
unsafe extern "win64" fn GetCurrentMediaType(this: This<TypeHandler>, out: *mut usize) -> Hresult {
    this.kind.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetHandledMajorType(this: This<TypeHandler>, out: *mut Guid) -> Hresult {
    let Some(major) = this.kind.0.guid(&MF_MT_MAJOR_TYPE) else { return MF_E_ATTRIBUTENOTFOUND };
    *out = major;
    S_OK
}

// --- Descriptions of a source ---

struct StreamDescriptor {
    store: Store,
    /// Its place in the list of tracks.
    track: usize,
    kind: Ref<MediaType>,
}
const OWN_STREAM: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e11);
impl HasStore for StreamDescriptor {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for StreamDescriptor {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_STREAM_DESCRIPTOR: Guid = guid(0x56c03d9c, 0x9dbb, 0x45f5, 0xab4b_d80f47c05938);
        with_attributes!(StreamDescriptor, "IMFStreamDescriptor"; [IMF_STREAM_DESCRIPTOR, OWN_STREAM] {
            GetStreamIdentifier GetMediaTypeHandler })
    }
}
unsafe extern "win64" fn GetStreamIdentifier(this: This<StreamDescriptor>, out: *mut u32) -> Hresult {
    *out = this.track as u32 + 1;
    S_OK
}
unsafe extern "win64" fn GetMediaTypeHandler(this: This<StreamDescriptor>, out: *mut usize) -> Hresult {
    Ref::new(TypeHandler { kind: this.kind.clone() }).give_to(out);
    S_OK
}

struct PresentationDescriptor {
    store: Store,
    streams: Vec<Ref<StreamDescriptor>>,
    selected: Mutex<Vec<bool>>,
}
impl HasStore for PresentationDescriptor {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for PresentationDescriptor {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_PRESENTATION_DESCRIPTOR: Guid = guid(0x03cb2711, 0x24d7, 0x4db6, 0xa17f_f3a7a479a536);
        with_attributes!(PresentationDescriptor, "IMFPresentationDescriptor"; [IMF_PRESENTATION_DESCRIPTOR] {
            GetStreamDescriptorCount GetStreamDescriptorByIndex SelectStream DeselectStream ClonePresentation })
    }
}
unsafe extern "win64" fn GetStreamDescriptorCount(this: This<PresentationDescriptor>, out: *mut u32) -> Hresult {
    *out = this.streams.len() as u32;
    S_OK
}
unsafe extern "win64" fn GetStreamDescriptorByIndex(
    this: This<PresentationDescriptor>, index: u32, selected: *mut Bool, out: *mut usize,
) -> Hresult {
    let Some(stream) = this.streams.get(index as usize) else { return E_INVALIDARG };
    *selected = this.selected.lock().unwrap()[index as usize] as Bool;
    stream.give_to(out);
    S_OK
}
fn select(this: This<PresentationDescriptor>, index: u32, yes: bool) -> Hresult {
    match this.selected.lock().unwrap().get_mut(index as usize) {
        Some(selected) => *selected = yes,
        None => return E_INVALIDARG,
    }
    S_OK
}
unsafe extern "win64" fn SelectStream(this: This<PresentationDescriptor>, index: u32) -> Hresult {
    select(this, index, true)
}
unsafe extern "win64" fn DeselectStream(this: This<PresentationDescriptor>, index: u32) -> Hresult {
    select(this, index, false)
}
unsafe extern "win64" fn ClonePresentation(this: This<PresentationDescriptor>, out: *mut usize) -> Hresult {
    let copy = PresentationDescriptor {
        store: Store::with(this.store.all()),
        streams: this.streams.clone(),
        selected: Mutex::new(this.selected.lock().unwrap().clone()),
    };
    Ref::new(copy).give_to(out);
    S_OK
}

// --- Sources ---

const MF_PD_DURATION: Guid = guid(0x6c990d33, 0xbb8e, 0x477a, 0x8598_0d5d96fcd88a);

struct Source {
    events: Events,
    movie: Arc<Movie>,
}
const OWN_SOURCE: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e12);
impl HasEvents for Source {
    fn events(&self) -> &Events {
        &self.events
    }
}
impl Class for Source {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_MEDIA_SOURCE: Guid = guid(0x279a808d, 0xaec7, 0x40c8, 0x9c6b_a6b492c78a66);
        interfaces!(Source, "IMFMediaSource"; [IMF_MEDIA_SOURCE, IMF_MEDIA_EVENT_GENERATOR, OWN_SOURCE] {
            (GetEvent::<Source>) (BeginGetEvent::<Source>) (EndGetEvent::<Source>) (QueueEvent::<Source>)
            GetCharacteristics CreatePresentationDescriptor "Start" "Stop" "Pause" ShutdownSource })
    }
}
unsafe extern "win64" fn GetCharacteristics(this: This<Source>, out: *mut u32) -> Hresult {
    const CAN_SEEK: u32 = 4;
    const CAN_PAUSE: u32 = 8;
    if this.events.is_shut() {
        return MF_E_SHUTDOWN;
    }
    *out = CAN_SEEK | CAN_PAUSE;
    S_OK
}
unsafe extern "win64" fn CreatePresentationDescriptor(this: This<Source>, out: *mut usize) -> Hresult {
    if this.events.is_shut() {
        return MF_E_SHUTDOWN;
    }
    let tracks = &this.movie.tracks;
    let stream = |(track, t): (usize, &reader::Track)| {
        Ref::new(StreamDescriptor { store: Store::default(), track, kind: MediaType::of(&t.format) })
    };
    let first = |audio: bool| tracks.iter().position(|t| matches!(t.format, Format::Audio { .. }) == audio);
    let descriptor = PresentationDescriptor {
        store: Store::with(vec![(MF_PD_DURATION, Value::Long(this.movie.duration as u64))]),
        streams: tracks.iter().enumerate().map(stream).collect(),
        // One track of each kind.
        selected: Mutex::new((0..tracks.len()).map(|i| [first(false), first(true)].contains(&Some(i))).collect()),
    };
    Ref::new(descriptor).give_to(out);
    S_OK
}
unsafe extern "win64" fn ShutdownSource(this: This<Source>) -> Hresult {
    this.events.shut();
    S_OK
}

// --- Finding sources ---

/// Kinds of objects that a resolver finds.
const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MF_OBJECT_INVALID: u32 = 2;

struct Resolver;
impl Class for Resolver {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_SOURCE_RESOLVER: Guid = guid(0xfbe5a32d, 0xa497, 0x4b61, 0xbb85_97b1a848a6e3);
        interfaces!(Resolver, "IMFSourceResolver"; [IMF_SOURCE_RESOLVER] {
            CreateObjectFromURL CreateObjectFromByteStream BeginCreateObjectFromURL EndCreateObject
            BeginCreateObjectFromByteStream EndCreateObject CancelObjectCreation })
    }
}
unsafe extern "win64" fn MFCreateSourceResolver(out: *mut usize) -> Hresult {
    Ref::new(Resolver).give_to(out);
    S_OK
}
/// The file that a URL or a path names.
fn local_file(url: &str) -> Option<PathBuf> {
    let path = url.strip_prefix("file://").unwrap_or(url);
    // "file:///C:/folder" has another slash in front of the drive.
    let path = path.strip_prefix('/').filter(|p| p.as_bytes().get(1) == Some(&b':')).unwrap_or(path);
    let path = PathBuf::from(unix_path(path)?.into_string().ok()?);
    path.is_file().then_some(path)
}
unsafe fn give_source(path: PathBuf, is_temporary: bool, kind: *mut u32, out: *mut usize) -> Hresult {
    let Some(movie) = Movie::open(&path, is_temporary) else { return MF_E_UNSUPPORTED_BYTESTREAM_TYPE };
    if !kind.is_null() {
        *kind = MF_OBJECT_MEDIASOURCE;
    }
    Ref::new(Source { events: Events::default(), movie: Arc::new(movie) }).give_to(out);
    S_OK
}
unsafe extern "win64" fn CreateObjectFromURL(
    _this: This<Resolver>, url: *const u16, _flags: u32, _properties: usize, kind: *mut u32, out: *mut usize,
) -> Hresult {
    const NOT_FOUND: Hresult = 0x8007_0002;
    *out = 0;
    local_file(&str_w(url)).map_or(NOT_FOUND, |path| give_source(path, false, kind, out))
}
unsafe extern "win64" fn CreateObjectFromByteStream(
    _this: This<Resolver>, stream: usize, url: *const u16, _flags: u32, _properties: usize, kind: *mut u32, out: *mut usize,
) -> Hresult {
    const GET_LENGTH: usize = 4;
    *out = 0;
    if stream == 0 {
        return E_POINTER;
    }
    let url = if url.is_null() { String::new() } else { str_w(url) };
    let mut len = 0u64;
    let status = call!(stream, GET_LENGTH, &mut len => *mut u64);
    if status != S_OK {
        return status;
    }
    // Usually the stream is a file with this name, so its contents need not be copied.
    if let Some(path) = local_file(&url).filter(|p| p.metadata().is_ok_and(|m| m.len() == len)) {
        return give_source(path, false, kind, out);
    }
    match copy_stream(stream, len, &url) {
        Ok(path) => give_source(path, true, kind, out),
        Err(e) => e,
    }
}
unsafe fn copy_stream(stream: usize, len: u64, url: &str) -> Result<PathBuf, Hresult> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    const SET_POSITION: usize = 7;
    const READ: usize = 9;
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    // macOS recognizes movies by the end of their name.
    let end = url.rsplit_once('.').map_or("mp4", |(_, e)| e);
    let end = if (1..=4).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_alphanumeric()) { end } else { "mp4" };
    let name = format!("suttung-{}-{}.{end}", std::process::id(), NUMBER.fetch_add(1, Relaxed));
    let path = std::env::temp_dir().join(name);
    let mut file = std::fs::File::create_new(&path).map_err(|_| E_FAIL)?;
    let status = call!(stream, SET_POSITION, 0 => u64);
    let mut left = if status == S_OK { len } else { 0 };
    let mut chunk = vec![0u8; 1 << 20];
    while left > 0 {
        let mut n = 0u32;
        let status = call!(stream, READ, chunk.as_mut_ptr() => *mut u8, left.min(chunk.len() as u64) as u32 => u32, &mut n => *mut u32);
        if status != S_OK || n == 0 || file.write_all(&chunk[..n as usize]).is_err() {
            break;
        }
        left -= u64::from(n);
    }
    if status != S_OK || left > 0 {
        let _ = std::fs::remove_file(&path);
        return Err(E_FAIL);
    }
    Ok(path)
}

/// What EndCreateObject returns. It takes the place of the object in the asynchronous result.
struct Resolved {
    status: Hresult,
    object: Option<Unknown>,
}
const OWN_RESOLVED: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e13);
impl Class for Resolved {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Resolved, "IUnknown"; [OWN_RESOLVED] {})
    }
}
unsafe fn finish(status: Hresult, object: usize, callback: usize, state: usize) -> Hresult {
    let resolved = Ref::new(Resolved { status, object: Unknown::new(object) });
    if object != 0 {
        call!(object, 2);
    }
    invoke(AsyncResult::new(resolved.address(), callback, state));
    S_OK
}
unsafe extern "win64" fn BeginCreateObjectFromURL(
    this: This<Resolver>, url: *const u16, flags: u32, properties: usize, cancel: *mut usize, callback: usize, state: usize,
) -> Hresult {
    if !cancel.is_null() {
        *cancel = 0;
    }
    let mut object = 0;
    let status = CreateObjectFromURL(this, url, flags, properties, std::ptr::null_mut(), &mut object);
    finish(status, object, callback, state)
}
unsafe extern "win64" fn BeginCreateObjectFromByteStream(
    this: This<Resolver>, stream: usize, url: *const u16, flags: u32, properties: usize, cancel: *mut usize,
    callback: usize, state: usize,
) -> Hresult {
    if !cancel.is_null() {
        *cancel = 0;
    }
    let mut object = 0;
    let status = CreateObjectFromByteStream(this, stream, url, flags, properties, std::ptr::null_mut(), &mut object);
    finish(status, object, callback, state)
}
unsafe extern "win64" fn EndCreateObject(_this: This<Resolver>, result: usize, kind: *mut u32, out: *mut usize) -> Hresult {
    *out = 0;
    let resolved = own_result(result).and_then(|r| own::<Resolved>(r.object_address(), &OWN_RESOLVED));
    let Some(resolved) = resolved else { return E_INVALIDARG };
    if !kind.is_null() {
        *kind = if resolved.object.is_some() { MF_OBJECT_MEDIASOURCE } else { MF_OBJECT_INVALID };
    }
    *out = resolved.object.as_ref().map_or(0, |o| give_unknown(o));
    resolved.status
}
unsafe extern "win64" fn CancelObjectCreation(_this: This<Resolver>, _cancel: usize) -> Hresult {
    S_OK
}

use samples::{
    MFCreateAlignedMemoryBuffer, MFCreateFile, MFCreateMFByteStreamOnStream, MFCreateMemoryBuffer, MFCreateSample,
};
use session::MFCreateMediaSession;
use source_reader::{
    MFCreateSourceReaderFromByteStream, MFCreateSourceReaderFromMediaSource, MFCreateSourceReaderFromURL,
};
use topology::{MFCreateAudioRendererActivate, MFCreateSampleGrabberSinkActivate, MFCreateTopology, MFCreateTopologyNode};
