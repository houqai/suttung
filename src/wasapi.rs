//! Sound output through WASAPI, on top of the default output unit of macOS.
//!
//! There is one device. macOS asks for samples on a thread of its own; they come from a
//! ring buffer that the program fills. Only the shared mode exists.
#![allow(non_snake_case)]
use crate::kernel32::str_w;
use crate::modules::Handle;
use crate::winmm::{stream_format, StreamFormat};
use crate::{cocoa, kernel32, sync, sys};
use gunnlod::com::{guid, Class, Guid, Hresult, Interface, Ref, This, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, S_FALSE, S_OK};
use gunnlod::interfaces;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Mutex;

pub const CLSID_MM_DEVICE_ENUMERATOR: Guid = guid(0xbcde0395, 0xe52f, 0x467c, 0x8e3d_c4579291692e);
const IMM_DEVICE_ENUMERATOR: Guid = guid(0xa95664d2, 0x9614, 0x4f35, 0xa746_de8db63617e6);
const IMM_DEVICE_COLLECTION: Guid = guid(0x0bd7a1be, 0x7a1a, 0x44db, 0x8397_cc5392387b5e);
const IMM_DEVICE: Guid = guid(0xd666063f, 0x1587, 0x4e43, 0x81f1_b948e807363f);
const IMM_ENDPOINT: Guid = guid(0x1be09788, 0x6894, 0x4089, 0x8586_9a2a6c265ac5);
pub const IPROPERTY_STORE: Guid = guid(0x886d8eeb, 0x8cf2, 0x4446, 0x8d02_cdba1dbdcf99);
const IAUDIO_CLIENT: Guid = guid(0x1cb9ad4c, 0xdbfa, 0x4c32, 0xb178_c2f568a703b2);
const IAUDIO_CLIENT2: Guid = guid(0x726778cd, 0xf60a, 0x4eda, 0x82de_e47610cd78aa);
const IAUDIO_CLIENT3: Guid = guid(0x7ed4ee07, 0x8e67, 0x4cd4, 0x8c1a_2b7a5987ad42);
const IAUDIO_RENDER_CLIENT: Guid = guid(0xf294acfc, 0x3146, 0x4483, 0xa7bf_addca7c260e2);
const IAUDIO_CLOCK: Guid = guid(0xcd63314f, 0x3fba, 0x4a1b, 0x812c_ef96358728e7);
const ISIMPLE_AUDIO_VOLUME: Guid = guid(0x87ce5498, 0x68d6, 0x44e5, 0x9215_6da47ef883d8);
const IAUDIO_SESSION_CONTROL: Guid = guid(0xf4b1a599, 0x7266, 0x4319, 0xa8ca_e70acb11e8cd);

const AUDCLNT_E_NOT_INITIALIZED: Hresult = 0x8889_0001;
const AUDCLNT_E_ALREADY_INITIALIZED: Hresult = 0x8889_0002;
const AUDCLNT_E_NOT_STOPPED: Hresult = 0x8889_0005;
const AUDCLNT_E_BUFFER_TOO_LARGE: Hresult = 0x8889_0006;
const AUDCLNT_E_OUT_OF_ORDER: Hresult = 0x8889_0007;
const AUDCLNT_E_UNSUPPORTED_FORMAT: Hresult = 0x8889_0008;
const AUDCLNT_E_INVALID_SIZE: Hresult = 0x8889_0009;
const AUDCLNT_E_BUFFER_OPERATION_PENDING: Hresult = 0x8889_000b;
const AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED: Hresult = 0x8889_000e;
const AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED: Hresult = 0x8889_0011;
const AUDCLNT_E_EVENTHANDLE_NOT_SET: Hresult = 0x8889_0014;
/// HRESULT of ERROR_NOT_FOUND.
const NOT_FOUND: Hresult = 0x8007_0490;

const RENDER: u32 = 0;
const CAPTURE: u32 = 1;
const ALL: u32 = 2;

/// Copies to memory that the program frees with CoTaskMemFree.
unsafe fn task_memory<T: Copy>(data: &[T]) -> usize {
    let p = sys::malloc(size_of_val(data).max(1)) as *mut T;
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    p as usize
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// --- Devices ---

pub fn enumerator() -> Ref<Enumerator> {
    Ref::new(Enumerator)
}
pub struct Enumerator;
impl Class for Enumerator {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Enumerator, "IMMDeviceEnumerator"; [IMM_DEVICE_ENUMERATOR] {
            EnumAudioEndpoints GetDefaultAudioEndpoint GetDeviceById
            RegisterEndpointNotificationCallback UnregisterEndpointNotificationCallback })
    }
}
unsafe extern "win64" fn EnumAudioEndpoints(_this: This<Enumerator>, flow: u32, states: u32, out: *mut usize) -> Hresult {
    const ACTIVE: u32 = 1;
    if out.is_null() {
        return E_POINTER;
    }
    if flow > ALL {
        return E_INVALIDARG;
    }
    Ref::new(Collection { count: (flow != CAPTURE && states & ACTIVE != 0) as u32 }).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetDefaultAudioEndpoint(_this: This<Enumerator>, flow: u32, _role: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if flow != RENDER {
        return if flow == CAPTURE { NOT_FOUND } else { E_INVALIDARG };
    }
    Ref::new(Device).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetDeviceById(_this: This<Enumerator>, id: *const u16, out: *mut usize) -> Hresult {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if str_w(id) != DEVICE_ID {
        return NOT_FOUND;
    }
    Ref::new(Device).give_to(out);
    S_OK
}
// The only device never changes, so there is nothing to tell.
unsafe extern "win64" fn RegisterEndpointNotificationCallback(_this: This<Enumerator>, _client: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn UnregisterEndpointNotificationCallback(_this: This<Enumerator>, _client: usize) -> Hresult {
    S_OK
}

struct Collection {
    count: u32,
}
impl Class for Collection {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Collection, "IMMDeviceCollection"; [IMM_DEVICE_COLLECTION] { GetCount Item })
    }
}
unsafe extern "win64" fn GetCount(this: This<Collection>, out: *mut u32) -> Hresult {
    *out = this.count;
    S_OK
}
unsafe extern "win64" fn Item(this: This<Collection>, index: u32, out: *mut usize) -> Hresult {
    *out = 0;
    if index >= this.count {
        return E_INVALIDARG;
    }
    Ref::new(Device).give_to(out);
    S_OK
}

const DEVICE_ID: &str = "{0.0.0.00000000}.{5a7e1b0c-6d1f-4d5e-9c55-0a5b5d2c7e01}";
struct Device;
impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Device, "IMMDevice"; [IMM_DEVICE] { Activate OpenPropertyStore GetId GetState } [IMM_ENDPOINT] { GetDataFlow })
    }
}
unsafe extern "win64" fn Activate(_this: This<Device>, id: *const Guid, _context: u32, _options: usize, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if ![IAUDIO_CLIENT, IAUDIO_CLIENT2, IAUDIO_CLIENT3].contains(&*id) {
        return E_NOINTERFACE;
    }
    Ref::new(Client(Mutex::new(State::default()))).give_to(out);
    S_OK
}
unsafe extern "win64" fn OpenPropertyStore(_this: This<Device>, _access: u32, out: *mut usize) -> Hresult {
    Ref::new(Properties).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetId(_this: This<Device>, out: *mut usize) -> Hresult {
    *out = task_memory(&wide(DEVICE_ID));
    S_OK
}
unsafe extern "win64" fn GetState(_this: This<Device>, out: *mut u32) -> Hresult {
    const ACTIVE: u32 = 1;
    *out = ACTIVE;
    S_OK
}
unsafe extern "win64" fn GetDataFlow(_this: This<Device>, out: *mut u32) -> Hresult {
    *out = RENDER;
    S_OK
}

struct Properties;
impl Class for Properties {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Properties, "IPropertyStore"; [IPROPERTY_STORE] { "GetCount" "GetAt" GetValue "SetValue" "Commit" })
    }
}
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct PropertyKey {
    group: Guid,
    number: u32,
}
narrow::same!(PropertyKey);
/// PROPVARIANT
#[repr(C)]
struct Value {
    kind: u16,
    reserved: [u16; 3],
    data: [usize; 2],
}
crate::ole32::same_as_value!(Value);
unsafe extern "win64" fn GetValue(_this: This<Properties>, key: *const PropertyKey, out: *mut Value) -> Hresult {
    const DEVICE: Guid = guid(0xa45c254e, 0xdf1c, 0x4efd, 0x8020_67d146a850e0);
    const INTERFACE: Guid = guid(0x026e516e, 0xb814, 0x414b, 0x83cd_856d6fef4822);
    const ENGINE: Guid = guid(0xf19f064d, 0x082c, 0x4e27, 0xbc73_6882a1bb8e4c);
    const ENDPOINT: Guid = guid(0x1da5d803, 0xd492, 0x4edd, 0x8c23_e0c0ffee7f0e);
    const EMPTY: u16 = 0;
    const TEXT: u16 = 31;
    const BLOB: u16 = 65;
    let text = |s: &str| (TEXT, [task_memory(&wide(s)), 0]);
    let (kind, data) = match (&(*key).group, (*key).number) {
        (&DEVICE, 14 | 2) | (&INTERFACE, 2) => text("Default output"),
        (&ENGINE, 0) => (BLOB, [MIX_FORMAT.len(), task_memory(&MIX_FORMAT)]),
        (&ENDPOINT, 4) => text(&DEVICE_ID["{0.0.0.00000000}.".len()..]),
        _ => (EMPTY, [0, 0]),
    };
    out.write(Value { kind, reserved: [0; 3], data });
    S_OK
}

// --- Formats ---

pub const MIX_RATE: u32 = 48000;
/// WAVEFORMATEXTENSIBLE with two channels of 32-bit floating-point numbers.
pub const MIX_FORMAT: [u8; 40] = {
    let rate = MIX_RATE.to_le_bytes();
    let bytes = (MIX_RATE * 8).to_le_bytes();
    [
        0xfe, 0xff, 2, 0, rate[0], rate[1], rate[2], rate[3], bytes[0], bytes[1], bytes[2], bytes[3], 8, 0, 32, 0, 22, 0,
        32, 0, 3, 0, 0, 0, // valid bits, and the speakers: front left and front right
        3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71,
    ]
};
/// In units of 100 ns.
const PERIOD: i64 = 100_000;
fn frames_in(time: i64, rate: f64) -> u32 {
    (time as f64 * rate / 10_000_000.0).ceil() as u32
}

// --- The output unit ---

pub type Unit = usize;
#[repr(C)]
struct Description {
    codes: [u32; 3],
    flags: [u32; 2],
}
/// A function that fills a buffer for macOS, on a thread of macOS.
pub type Filler<T> = extern "C" fn(*const T, *mut u32, *const c_void, u32, u32, *mut BufferList) -> i32;
#[repr(C)]
struct RenderCallback<T> {
    function: Filler<T>,
    argument: *const T,
}
#[repr(C)]
pub struct BufferList {
    count: u32,
    padding: u32,
    channels: u32, // of the only buffer
    pub len: u32,
    pub data: *mut u8,
}
#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioComponentFindNext(after: usize, wanted: *const Description) -> usize;
    fn AudioComponentInstanceNew(component: usize, out: *mut Unit) -> i32;
    fn AudioComponentInstanceDispose(unit: Unit) -> i32;
    fn AudioUnitSetProperty(unit: Unit, id: u32, scope: u32, element: u32, data: *const c_void, len: u32) -> i32;
    fn AudioUnitSetParameter(unit: Unit, id: u32, scope: u32, element: u32, value: f32, offset: u32) -> i32;
    fn AudioUnitInitialize(unit: Unit) -> i32;
    pub fn AudioOutputUnitStart(unit: Unit) -> i32;
    fn AudioOutputUnitStop(unit: Unit) -> i32;
}

/// Makes a stopped unit that asks `function` for samples.
pub fn new_unit<T>(format: &StreamFormat, function: Filler<T>, argument: *const T) -> Option<Unit> {
    let _qos = crate::thread::fibers::host_qos();
    let code = |s: &[u8; 4]| u32::from_be_bytes(*s);
    let wanted = Description { codes: [code(b"auou"), code(b"def "), code(b"appl")], flags: [0; 2] };
    const STREAM_FORMAT: u32 = 8;
    const RENDER_CALLBACK: u32 = 23;
    const INPUT: u32 = 1;
    let callback = RenderCallback { function, argument };
    unsafe {
        let component = AudioComponentFindNext(0, &wanted);
        let mut unit = 0;
        if component == 0 || AudioComponentInstanceNew(component, &mut unit) != 0 {
            return None;
        }
        let set = |id: u32, data: *const c_void, len: usize| AudioUnitSetProperty(unit, id, INPUT, 0, data, len as u32) == 0;
        let ok = set(STREAM_FORMAT, format as *const _ as *const c_void, size_of::<StreamFormat>())
            && set(RENDER_CALLBACK, &callback as *const _ as *const c_void, size_of::<RenderCallback<T>>())
            && AudioUnitInitialize(unit) == 0;
        if !ok {
            AudioComponentInstanceDispose(unit);
            return None;
        }
        Some(unit)
    }
}

// --- Clients ---

struct Client(Mutex<State>);
struct State {
    stream: Option<Stream>,
    event: Handle,
    running: bool,
    volume: f32,
    muted: bool,
}
impl Default for State {
    fn default() -> Self {
        State { stream: None, event: 0, running: false, volume: 1.0, muted: false }
    }
}
struct Stream {
    unit: Unit,
    rate: f64,
    frame_bytes: usize,
    /// 8-bit samples are silent in the middle.
    silence: u8,
    wants_event: bool,
    ring: Vec<u8>,
    /// Where the next frame to play is, and how many there are. In bytes.
    start: usize,
    filled: usize,
    /// Taken from the ring, for macOS. And how many bytes should be here.
    ready: VecDeque<u8>,
    wanted: usize,
    /// What the program is writing at the moment, and the number of frames it has asked for.
    lent: Vec<u8>,
    lent_frames: u32,
    played: u64,
    /// For looking into problems: gaps are reported if SUTTUNG_SOUND is set, and how much was not silent.
    reports: bool,
    audible: u64,
}
impl Stream {
    fn capacity(&self) -> u32 {
        (self.ring.len() / self.frame_bytes) as u32
    }
    fn padding(&self) -> u32 {
        (self.filled / self.frame_bytes) as u32
    }
    /// Takes sound from the program in whole periods, as Windows does, until there is enough
    /// for macOS. Returns whether it has taken any.
    ///
    /// macOS asks for other amounts, often for more than a period. But many programs write
    /// exactly one period each time that they are woken, and only if there is less than
    /// another one left. So this also goes on after the program has written.
    fn advance(&mut self) -> bool {
        let period = frames_in(PERIOD, self.rate) as usize * self.frame_bytes;
        let mut any = false;
        while self.ready.len() < self.wanted && self.filled >= period {
            self.take(period);
            any = true;
        }
        any
    }
    fn take(&mut self, bytes: usize) {
        let first = bytes.min(self.ring.len() - self.start);
        self.ready.extend(&self.ring[self.start..self.start + first]);
        self.ready.extend(&self.ring[..bytes - first]);
        self.start = (self.start + bytes) % self.ring.len();
        self.filled -= bytes;
    }
    fn write(&mut self, bytes: usize) {
        let len = self.ring.len();
        let at = (self.start + self.filled) % len;
        let first = bytes.min(len - at);
        self.ring[at..at + first].copy_from_slice(&self.lent[..first]);
        self.ring[..bytes - first].copy_from_slice(&self.lent[first..bytes]);
        self.filled += bytes;
    }
    fn read(&mut self, out: &mut [u8]) {
        let period = frames_in(PERIOD, self.rate) as usize * self.frame_bytes;
        self.wanted = out.len() + period;
        self.advance();
        if self.ready.len() < out.len() {
            // The end of a sound does not have to be a whole period.
            self.take(self.filled.min(out.len() - self.ready.len()));
        }
        let n = out.len().min(self.ready.len());
        if self.reports && n < out.len() {
            let missing = (out.len() - n) / self.frame_bytes;
            eprintln!("suttung: the program was late with {missing} of {} frames of sound", out.len() / self.frame_bytes);
        }
        for (to, from) in out.iter_mut().zip(self.ready.drain(..n)) {
            *to = from;
        }
        out[n..].fill(self.silence);
        self.advance();
        let before = self.played;
        self.played += (n / self.frame_bytes) as u64;
        if self.reports {
            const SECONDS: f64 = 5.0;
            let part = |frames: u64| (frames as f64 / self.rate / SECONDS) as u64;
            self.audible += out[..n].chunks(self.frame_bytes).filter(|f| f.iter().any(|b| *b != self.silence)).count() as u64;
            if part(before) != part(self.played) {
                eprintln!("suttung: {:.1} of the last {SECONDS} seconds of sound were not silent", self.audible as f64 / self.rate);
                self.audible = 0;
            }
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        // `on_render` may be running. Stopping the unit waits for it, so the lock must be free by then.
        let stream = self.0.lock().unwrap().stream.take();
        if let Some(stream) = stream {
            let _qos = crate::thread::fibers::host_qos();
            unsafe {
                AudioOutputUnitStop(stream.unit);
                AudioComponentInstanceDispose(stream.unit);
            }
        }
    }
}

/// Runs on a thread of macOS.
extern "C" fn on_render(
    client: *const Client, _flags: *mut u32, _time: *const c_void, _bus: u32, _frames: u32, list: *mut BufferList,
) -> i32 {
    let event = unsafe {
        let out = std::slice::from_raw_parts_mut((*list).data, (*list).len as usize);
        let mut state = (*client).0.lock().unwrap();
        let event = state.event;
        let Some(stream) = &mut state.stream else {
            out.fill(0);
            return 0;
        };
        stream.read(out);
        if cocoa::hidden() {
            out.fill(stream.silence);
        }
        if stream.wants_event { event } else { 0 }
    };
    if event != 0 {
        sync::set_event(event, true);
    }
    0
}

impl Class for Client {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Client, "IAudioClient"; [IAUDIO_CLIENT, IAUDIO_CLIENT2, IAUDIO_CLIENT3] {
            Initialize GetBufferSize GetStreamLatency GetCurrentPadding IsFormatSupported GetMixFormat GetDevicePeriod
            Start Stop Reset SetEventHandle GetService
            IsOffloadCapable SetClientProperties "GetBufferSizeLimits"
            GetSharedModeEnginePeriod GetCurrentSharedModeEnginePeriod InitializeSharedAudioStream })
    }
}
impl Client {
    /// Runs `f` if the client is initialized.
    fn stream(&self, f: impl FnOnce(&mut Stream) -> Hresult) -> Hresult {
        self.0.lock().unwrap().stream.as_mut().map_or(AUDCLNT_E_NOT_INITIALIZED, f)
    }
}

const EVENT_CALLBACK: u32 = 0x0004_0000;
const AUTO_CONVERT_PCM: u32 = 0x8000_0000;
const RATE_ADJUST: u32 = 0x0010_0000;
unsafe extern "win64" fn Initialize(
    this: This<Client>, mode: u32, flags: u32, duration: i64, _period: i64, format: *const u8, _session: *const Guid,
) -> Hresult {
    const LOOPBACK: u32 = 0x0002_0000;
    if format.is_null() {
        return E_POINTER;
    }
    if mode != 0 {
        return AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED;
    }
    if flags & LOOPBACK != 0 {
        return E_INVALIDARG;
    }
    let Some(format) = stream_format(format) else { return AUDCLNT_E_UNSUPPORTED_FORMAT };
    // The output unit can convert the rate, but Windows does so only if asked.
    if format.rate != f64::from(MIX_RATE) && flags & (AUTO_CONVERT_PCM | RATE_ADJUST) == 0 {
        return AUDCLNT_E_UNSUPPORTED_FORMAT;
    }
    let mut state = this.0.lock().unwrap();
    if state.stream.is_some() {
        return AUDCLNT_E_ALREADY_INITIALIZED;
    }
    let object = this.object();
    let Some(unit) = new_unit(&format, on_render, &*object as *const Client) else { return E_FAIL };
    let frames = frames_in(duration.clamp(3 * PERIOD, 20_000_000), format.rate);
    let frame_bytes = format.frame_bytes as usize;
    state.stream = Some(Stream {
        unit,
        rate: format.rate,
        frame_bytes,
        silence: if format.bits == 8 { 0x80 } else { 0 },
        wants_event: flags & EVENT_CALLBACK != 0,
        ring: vec![0; frames as usize * frame_bytes],
        start: 0,
        filled: 0,
        ready: VecDeque::with_capacity(1 << 16),
        wanted: 0,
        lent: Vec::new(),
        lent_frames: 0,
        played: 0,
        reports: std::env::var_os("SUTTUNG_SOUND").is_some(),
        audible: 0,
    });
    S_OK
}
unsafe extern "win64" fn InitializeSharedAudioStream(
    this: This<Client>, flags: u32, _period: u32, format: *const u8, session: *const Guid,
) -> Hresult {
    Initialize(this, 0, flags, 0, 0, format, session)
}
unsafe extern "win64" fn GetBufferSize(this: This<Client>, out: *mut u32) -> Hresult {
    this.stream(|s| {
        *out = s.capacity();
        S_OK
    })
}
unsafe extern "win64" fn GetStreamLatency(this: This<Client>, out: *mut i64) -> Hresult {
    this.stream(|_| {
        *out = PERIOD;
        S_OK
    })
}
unsafe extern "win64" fn GetCurrentPadding(this: This<Client>, out: *mut u32) -> Hresult {
    this.stream(|s| {
        *out = s.padding();
        S_OK
    })
}
unsafe extern "win64" fn IsFormatSupported(_this: This<Client>, mode: u32, format: *const u8, closest: *mut usize) -> Hresult {
    if format.is_null() || (mode == 0 && closest.is_null()) {
        return E_POINTER;
    }
    if !closest.is_null() {
        *closest = 0;
    }
    if mode != 0 {
        return AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED;
    }
    if stream_format(format).is_some_and(|f| f.rate == f64::from(MIX_RATE)) {
        return S_OK;
    }
    *closest = task_memory(&MIX_FORMAT);
    S_FALSE
}
unsafe extern "win64" fn GetMixFormat(_this: This<Client>, out: *mut usize) -> Hresult {
    *out = task_memory(&MIX_FORMAT);
    S_OK
}
unsafe extern "win64" fn GetDevicePeriod(_this: This<Client>, default: *mut i64, minimum: *mut i64) -> Hresult {
    if default.is_null() && minimum.is_null() {
        return E_POINTER;
    }
    for out in [default, minimum] {
        if !out.is_null() {
            *out = PERIOD;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetSharedModeEnginePeriod(
    _this: This<Client>, _format: *const u8, default: *mut u32, unit: *mut u32, minimum: *mut u32, maximum: *mut u32,
) -> Hresult {
    let frames = frames_in(PERIOD, MIX_RATE.into());
    (*default, *unit, *minimum, *maximum) = (frames, frames, frames, frames);
    S_OK
}
unsafe extern "win64" fn GetCurrentSharedModeEnginePeriod(_this: This<Client>, format: *mut usize, period: *mut u32) -> Hresult {
    (*format, *period) = (task_memory(&MIX_FORMAT), frames_in(PERIOD, MIX_RATE.into()));
    S_OK
}
unsafe extern "win64" fn IsOffloadCapable(_this: This<Client>, _category: u32, out: *mut i32) -> Hresult {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetClientProperties(_this: This<Client>, _properties: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Start(this: This<Client>) -> Hresult {
    let unit = {
        let mut state = this.0.lock().unwrap();
        let Some(stream) = &state.stream else { return AUDCLNT_E_NOT_INITIALIZED };
        if stream.wants_event && state.event == 0 {
            return AUDCLNT_E_EVENTHANDLE_NOT_SET;
        }
        if state.running {
            return AUDCLNT_E_NOT_STOPPED;
        }
        let unit = stream.unit;
        state.running = true;
        unit
    };
    // May call `on_render` at once, which takes the lock.
    let _qos = crate::thread::fibers::host_qos();
    if AudioOutputUnitStart(unit) != 0 {
        this.0.lock().unwrap().running = false;
        return E_FAIL;
    }
    S_OK
}
unsafe extern "win64" fn Stop(this: This<Client>) -> Hresult {
    let unit = {
        let mut state = this.0.lock().unwrap();
        let Some(unit) = state.stream.as_ref().map(|s| s.unit) else { return AUDCLNT_E_NOT_INITIALIZED };
        if !std::mem::replace(&mut state.running, false) {
            return S_FALSE;
        }
        unit
    };
    let _qos = crate::thread::fibers::host_qos();
    AudioOutputUnitStop(unit);
    S_OK
}
unsafe extern "win64" fn Reset(this: This<Client>) -> Hresult {
    if this.0.lock().unwrap().running {
        return AUDCLNT_E_NOT_STOPPED;
    }
    this.stream(|s| {
        if s.lent_frames != 0 {
            return AUDCLNT_E_BUFFER_OPERATION_PENDING;
        }
        (s.start, s.filled, s.wanted, s.played) = (0, 0, 0, 0);
        s.ready.clear();
        S_OK
    })
}
unsafe extern "win64" fn SetEventHandle(this: This<Client>, event: Handle) -> Hresult {
    if event == 0 {
        return E_INVALIDARG;
    }
    let mut state = this.0.lock().unwrap();
    match &state.stream {
        None => AUDCLNT_E_NOT_INITIALIZED,
        Some(s) if !s.wants_event => AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED,
        Some(_) => {
            state.event = event;
            S_OK
        }
    }
}
unsafe extern "win64" fn GetService(this: This<Client>, id: *const Guid, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if this.0.lock().unwrap().stream.is_none() {
        return AUDCLNT_E_NOT_INITIALIZED;
    }
    *out = match *id {
        IAUDIO_RENDER_CLIENT => Ref::new(Render(this.object())).give(),
        IAUDIO_CLOCK => Ref::new(Clock(this.object())).give(),
        ISIMPLE_AUDIO_VOLUME => Ref::new(Volume(this.object())).give(),
        IAUDIO_SESSION_CONTROL => Ref::new(Session(this.object())).give(),
        _ => return E_NOINTERFACE,
    };
    S_OK
}

struct Render(Ref<Client>);
impl Class for Render {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Render, "IAudioRenderClient"; [IAUDIO_RENDER_CLIENT] { GetBuffer ReleaseBuffer })
    }
}
unsafe extern "win64" fn GetBuffer(this: This<Render>, frames: u32, out: *mut *mut u8) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    this.0.stream(|s| {
        if s.lent_frames != 0 {
            return AUDCLNT_E_OUT_OF_ORDER;
        }
        if frames > s.capacity() - s.padding() {
            return AUDCLNT_E_BUFFER_TOO_LARGE;
        }
        s.lent.resize(s.ring.len(), 0);
        s.lent_frames = frames;
        *out = s.lent.as_mut_ptr();
        S_OK
    })
}
unsafe extern "win64" fn ReleaseBuffer(this: This<Render>, frames: u32, flags: u32) -> Hresult {
    const SILENT: u32 = 2;
    let mut taken = false;
    let result = this.0.stream(|s| {
        if frames > s.lent_frames {
            return if s.lent_frames == 0 { AUDCLNT_E_OUT_OF_ORDER } else { AUDCLNT_E_INVALID_SIZE };
        }
        s.lent_frames = 0;
        let bytes = frames as usize * s.frame_bytes;
        if flags & SILENT != 0 {
            let silence = s.silence;
            s.lent[..bytes].fill(silence);
        }
        s.write(bytes);
        taken = s.advance() && s.wants_event;
        S_OK
    });
    if taken {
        let event = this.0 .0.lock().unwrap().event;
        sync::set_event(event, true);
    }
    result
}

/// Counts in frames.
struct Clock(Ref<Client>);
impl Class for Clock {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Clock, "IAudioClock"; [IAUDIO_CLOCK] { GetFrequency GetPosition GetCharacteristics })
    }
}
unsafe extern "win64" fn GetFrequency(this: This<Clock>, out: *mut u64) -> Hresult {
    this.0.stream(|s| {
        *out = s.rate as u64;
        S_OK
    })
}
unsafe extern "win64" fn GetPosition(this: This<Clock>, out: *mut u64, time: *mut u64) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    if !time.is_null() {
        *time = kernel32::performance_counter();
    }
    this.0.stream(|s| {
        *out = s.played;
        S_OK
    })
}
unsafe extern "win64" fn GetCharacteristics(_this: This<Clock>, out: *mut u32) -> Hresult {
    *out = 0;
    S_OK
}

struct Volume(Ref<Client>);
impl Class for Volume {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Volume, "ISimpleAudioVolume"; [ISIMPLE_AUDIO_VOLUME] { SetMasterVolume GetMasterVolume SetMute GetMute })
    }
}
impl Volume {
    fn change(&self, f: impl FnOnce(&mut State)) -> Hresult {
        const VOLUME: u32 = 14;
        const GLOBAL: u32 = 0;
        let mut state = self.0 .0.lock().unwrap();
        f(&mut state);
        let volume = if state.muted { 0.0 } else { state.volume };
        let Some(stream) = &state.stream else { return AUDCLNT_E_NOT_INITIALIZED };
        let _qos = crate::thread::fibers::host_qos();
        unsafe { AudioUnitSetParameter(stream.unit, VOLUME, GLOBAL, 0, volume, 0) };
        S_OK
    }
}
unsafe extern "win64" fn SetMasterVolume(this: This<Volume>, volume: f32, _context: *const Guid) -> Hresult {
    if !(0.0..=1.0).contains(&volume) {
        return E_INVALIDARG;
    }
    this.change(|s| s.volume = volume)
}
unsafe extern "win64" fn GetMasterVolume(this: This<Volume>, out: *mut f32) -> Hresult {
    *out = this.0 .0.lock().unwrap().volume;
    S_OK
}
unsafe extern "win64" fn SetMute(this: This<Volume>, muted: i32, _context: *const Guid) -> Hresult {
    this.change(|s| s.muted = muted != 0)
}
unsafe extern "win64" fn GetMute(this: This<Volume>, out: *mut i32) -> Hresult {
    *out = this.0 .0.lock().unwrap().muted as i32;
    S_OK
}

/// What the mixer of Windows shows about a program. macOS has none, so nobody changes the volume there, and there is
/// nothing to tell those who want to be notified. XAudio2 does not work without this object.
struct Session(Ref<Client>);
impl Class for Session {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Session, "IAudioSessionControl"; [IAUDIO_SESSION_CONTROL] {
            (session_state) GetDisplayName SetDisplayName GetIconPath SetIconPath GetGroupingParam SetGroupingParam
            RegisterAudioSessionNotification UnregisterAudioSessionNotification })
    }
}
unsafe extern "win64" fn session_state(this: This<Session>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    // 0 is inactive, and 1 is active.
    *out = this.0 .0.lock().unwrap().running as u32;
    S_OK
}
/// All streams of a program are in one session.
static SESSION_NAME: Mutex<String> = Mutex::new(String::new());
static SESSION_ICON: Mutex<String> = Mutex::new(String::new());
static SESSION_GROUP: Mutex<Guid> = Mutex::new(guid(0, 0, 0, 0));
unsafe fn give_session_text(from: &Mutex<String>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = task_memory(&wide(&from.lock().unwrap()));
    S_OK
}
unsafe fn take_session_text(to: &Mutex<String>, text: *const u16) -> Hresult {
    if text.is_null() {
        return E_POINTER;
    }
    *to.lock().unwrap() = str_w(text);
    S_OK
}
unsafe extern "win64" fn GetDisplayName(_this: This<Session>, out: *mut usize) -> Hresult {
    give_session_text(&SESSION_NAME, out)
}
unsafe extern "win64" fn SetDisplayName(_this: This<Session>, text: *const u16, _context: *const Guid) -> Hresult {
    take_session_text(&SESSION_NAME, text)
}
unsafe extern "win64" fn GetIconPath(_this: This<Session>, out: *mut usize) -> Hresult {
    give_session_text(&SESSION_ICON, out)
}
unsafe extern "win64" fn SetIconPath(_this: This<Session>, text: *const u16, _context: *const Guid) -> Hresult {
    take_session_text(&SESSION_ICON, text)
}
unsafe extern "win64" fn GetGroupingParam(_this: This<Session>, out: *mut Guid) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    *out = *SESSION_GROUP.lock().unwrap();
    S_OK
}
unsafe extern "win64" fn SetGroupingParam(_this: This<Session>, group: *const Guid, _context: *const Guid) -> Hresult {
    if group.is_null() {
        return E_POINTER;
    }
    *SESSION_GROUP.lock().unwrap() = *group;
    S_OK
}
unsafe extern "win64" fn RegisterAudioSessionNotification(_this: This<Session>, events: usize) -> Hresult {
    if events == 0 { E_POINTER } else { S_OK }
}
unsafe extern "win64" fn UnregisterAudioSessionNotification(_this: This<Session>, events: usize) -> Hresult {
    if events == 0 { E_POINTER } else { S_OK }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Many programs, such as XAudio2, write one period each time that they are woken, and only
    /// if not more than one is left. macOS may ask for more than that at once.
    #[test]
    fn no_gaps_with_one_period_at_a_time() {
        const PERIOD_FRAMES: usize = 480;
        const FRAME_BYTES: usize = 8;
        let mut stream = Stream {
            unit: 0,
            rate: 48000.0,
            frame_bytes: FRAME_BYTES,
            silence: 0,
            wants_event: true,
            ring: vec![0; 3 * PERIOD_FRAMES * FRAME_BYTES],
            start: 0,
            filled: 0,
            ready: VecDeque::new(),
            wanted: 0,
            lent: vec![1; PERIOD_FRAMES * FRAME_BYTES],
            lent_frames: 0,
            played: 0,
            reports: false,
            audible: 0,
        };
        for asked in [557, 512, 1024, 256] {
            for round in 0..200 {
                let mut out = vec![9; asked * FRAME_BYTES];
                stream.read(&mut out);
                let has_gap = out.iter().any(|b| *b != 1);
                assert!(round < 5 || !has_gap, "a gap in round {round} with {asked} frames");
                let mut woken = true;
                while woken && stream.padding() as usize <= PERIOD_FRAMES {
                    stream.write(PERIOD_FRAMES * FRAME_BYTES);
                    woken = stream.advance();
                }
            }
        }
    }
}
