//! Sound output (the waveOut functions of winmm.dll), through the audio queues of macOS.
//!
//! macOS reports played blocks on a thread of its own, where code of the program cannot run.
//! So each open device has a Windows thread that passes the reports on.
#![allow(non_snake_case)]
use crate::modules::{api, Handle};
use crate::user32::procedure::call_program;
use crate::{cocoa, kernel32, sync, thread};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};

const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_ERROR: u32 = 1;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NOTSUPPORTED: u32 = 8;
const MMSYSERR_BADERRNUM: u32 = 9;
const MMSYSERR_INVALPARAM: u32 = 11;
const WAVERR_BADFORMAT: u32 = 32;
const WAVERR_STILLPLAYING: u32 = 33;
const WAVERR_UNPREPARED: u32 = 34;

const WOM_OPEN: u32 = 0x3bb;
const WOM_CLOSE: u32 = 0x3bc;
const WOM_DONE: u32 = 0x3bd;

api! { lookup_here:
    waveOutGetNumDevs waveOutGetDevCapsA waveOutGetDevCapsW waveOutGetErrorTextA waveOutGetErrorTextW
    waveOutOpen waveOutClose waveOutPrepareHeader waveOutUnprepareHeader waveOutWrite waveOutReset
    waveOutPause waveOutRestart waveOutGetPosition waveOutGetVolume waveOutSetVolume
    waveInGetNumDevs waveInGetDevCapsA waveInGetDevCapsW waveInMessage waveOutMessage waveInOpen waveInClose waveInPrepareHeader waveInUnprepareHeader
    waveInAddBuffer waveInStart waveInReset
}
/// The timers are next to the other clocks.
pub fn lookup(name: &str) -> Option<usize> {
    if name.starts_with("time") { kernel32::lookup(name) } else { lookup_here(name) }
}

#[repr(C)]
struct WaveHeader {
    data: *const u8,
    len: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: usize,
    reserved: usize,
}
narrow::unknown!(WaveHeader);
const DONE: u32 = 1;
const PREPARED: u32 = 2;
const IN_QUEUE: u32 = 0x10;

// --- Audio queues ---

#[repr(C)]
pub struct StreamFormat {
    pub rate: f64,
    format: u32,
    flags: u32,
    packet_bytes: u32,
    packet_frames: u32,
    pub frame_bytes: u32,
    pub channels: u32,
    pub bits: u32,
    reserved: u32,
}
#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut u8,
    len: u32,
    user: *mut c_void,
}
#[repr(C)]
struct TimeStamp {
    samples: f64,
    rest: [u64; 7],
}
type Queue = *mut c_void;

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewOutput(
        format: *const StreamFormat, callback: extern "C" fn(*mut c_void, Queue, *mut Buffer), user: *mut c_void,
        run_loop: *const c_void, mode: *const c_void, flags: u32, out: *mut Queue,
    ) -> i32;
    fn AudioQueueAllocateBuffer(queue: Queue, len: u32, out: *mut *mut Buffer) -> i32;
    fn AudioQueueFreeBuffer(queue: Queue, buffer: *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(queue: Queue, buffer: *mut Buffer, count: u32, packets: *const c_void) -> i32;
    fn AudioQueueStart(queue: Queue, at: *const c_void) -> i32;
    fn AudioQueuePause(queue: Queue) -> i32;
    fn AudioQueueReset(queue: Queue) -> i32;
    fn AudioQueueDispose(queue: Queue, immediate: u8) -> i32;
    fn AudioQueueSetParameter(queue: Queue, what: u32, value: f32) -> i32;
    fn AudioQueueGetCurrentTime(queue: Queue, line: *const c_void, out: *mut TimeStamp, gap: *mut u8) -> i32;
}

// --- Open devices ---

/// How the program wants to hear about played blocks.
#[derive(Clone, Copy)]
struct Report {
    kind: u32,
    target: usize,
    instance: usize,
}
struct Device {
    queue: usize,
    report: Report,
    frame_bytes: u32,
    rate: u32,
    state: Mutex<State>,
    changed: Condvar,
}
#[derive(Default)]
struct State {
    /// Blocks that are not played yet: the header and the buffer.
    playing: VecDeque<(usize, usize)>,
    /// Messages for the program.
    news: VecDeque<(u32, usize)>,
    paused: bool,
    volume: u32,
    closed: bool,
}

struct Devices {
    open: BTreeMap<Handle, Arc<Device>>,
    next: Handle,
}
static DEVICES: Mutex<Devices> = Mutex::new(Devices { open: BTreeMap::new(), next: 0x3a00_0000 });

fn device(h: Handle) -> Option<Arc<Device>> {
    DEVICES.lock().unwrap().open.get(&h).cloned()
}

impl Device {
    fn finish(&self, state: &mut State, header: usize) {
        unsafe {
            let flags = &raw mut (*(header as *mut WaveHeader)).flags;
            // The program may look at the flags at any time.
            let flags = std::sync::atomic::AtomicU32::from_ptr(flags);
            flags.fetch_or(DONE, std::sync::atomic::Ordering::SeqCst);
            flags.fetch_and(!IN_QUEUE, std::sync::atomic::Ordering::SeqCst);
        }
        state.news.push_back((WOM_DONE, header));
        self.changed.notify_all();
    }
}

/// Runs on a thread of macOS. `user` is the handle, since the device may be gone already.
extern "C" fn on_played(user: *mut c_void, queue: Queue, buffer: *mut Buffer) {
    if let Some(device) = device(user as Handle) {
        let mut state = device.state.lock().unwrap();
        // After a reset the block has been finished already.
        if let Some(i) = state.playing.iter().position(|(_, b)| *b == buffer as usize) {
            let (header, _) = state.playing.remove(i).unwrap();
            device.finish(&mut state, header);
        }
    }
    unsafe { AudioQueueFreeBuffer(queue, buffer) };
}

/// The Windows thread of a device. Owns one reference to it.
unsafe extern "win64" fn pass_on(argument: usize) -> u32 {
    let (handle, device) = *Box::from_raw(argument as *mut (Handle, Arc<Device>));
    loop {
        let next = {
            let _blocking = thread::Blocking::enter();
            let mut state = device.state.lock().unwrap();
            loop {
                if let Some(news) = state.news.pop_front() {
                    break Some(news);
                }
                if state.closed {
                    break None;
                }
                state = device.changed.wait(state).unwrap();
            }
        };
        let Some((message, header)) = next else { return 0 };
        device.report.send(handle, message, header);
    }
}

impl Report {
    const WINDOW: u32 = 0x1_0000;
    const THREAD: u32 = 0x2_0000;
    const FUNCTION: u32 = 0x3_0000;
    const EVENT: u32 = 0x5_0000;

    fn send(self, handle: Handle, message: u32, header: usize) {
        match self.kind {
            Report::WINDOW => drop(crate::user32::messages::post(self.target, message, handle, header as isize)),
            Report::THREAD => {
                crate::user32::messages::post_to_thread(self.target as u32, message, handle, header as isize);
            }
            Report::FUNCTION => call_wave_function(self.target, handle, message, self.instance, header),
            Report::EVENT => drop(sync::set_event(self.target, true)),
            _ => {}
        }
    }
}
/// The function has a fifth parameter that is only used by other messages.
fn call_wave_function(f: usize, handle: Handle, message: u32, instance: usize, header: usize) {
    call_program(f, handle, message as usize, instance, header);
}

// --- Functions ---

unsafe extern "win64" fn waveOutGetNumDevs() -> u32 {
    1
}
fn is_device(id: usize) -> bool {
    const WAVE_MAPPER: u32 = u32::MAX;
    id == 0 || id as u32 == WAVE_MAPPER || device(id).is_some()
}
const NAME: &str = "Default output";
const ALL_FORMATS: u32 = 0xf_ffff;
const CAN_VOLUME: u32 = 0x4 | 0x8 | 0x20; // for each side, and exact positions
/// Fills WAVEOUTCAPS, whose name has another size for each kind of text.
unsafe fn capabilities<T: Copy + Default>(id: usize, out: *mut u8, len: u32, name: &[T]) -> u32 {
    if !is_device(id) {
        return MMSYSERR_BADDEVICEID;
    }
    let mut caps = vec![1u8, 0, 1, 0, 0, 1, 0, 0]; // maker, product, version
    let mut text = [T::default(); 32];
    text[..name.len()].copy_from_slice(name);
    caps.extend_from_slice(std::slice::from_raw_parts(text.as_ptr() as *const u8, size_of_val(&text)));
    caps.extend(ALL_FORMATS.to_le_bytes());
    caps.extend([2, 0, 0, 0]); // channels
    caps.extend(CAN_VOLUME.to_le_bytes());
    std::ptr::copy_nonoverlapping(caps.as_ptr(), out, caps.len().min(len as usize));
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutGetDevCapsA(id: usize, out: *mut u8, len: u32) -> u32 {
    capabilities(id, out, len, NAME.as_bytes())
}
unsafe extern "win64" fn waveOutGetDevCapsW(id: usize, out: *mut u8, len: u32) -> u32 {
    capabilities(id, out, len, &NAME.encode_utf16().collect::<Vec<_>>())
}

fn error_text(code: u32) -> Option<&'static str> {
    Some(match code {
        MMSYSERR_NOERROR => "The specified command was carried out.",
        MMSYSERR_ERROR => "Undefined external error.",
        MMSYSERR_BADDEVICEID => "There is no such sound device.",
        MMSYSERR_INVALHANDLE => "The device handle is invalid.",
        MMSYSERR_NOTSUPPORTED => "The specified function is not supported.",
        MMSYSERR_INVALPARAM => "An invalid parameter was passed.",
        WAVERR_BADFORMAT => "The specified format is not supported.",
        WAVERR_STILLPLAYING => "Something is still playing.",
        WAVERR_UNPREPARED => "The wave header was not prepared.",
        _ => return None,
    })
}
unsafe fn copy_text<T: Copy + Default>(text: &[T], out: *mut T, room: u32) -> u32 {
    if room == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let len = text.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
    *out.add(len) = T::default();
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutGetErrorTextA(code: u32, out: *mut u8, room: u32) -> u32 {
    error_text(code).map_or(MMSYSERR_BADERRNUM, |text| copy_text(text.as_bytes(), out, room))
}
unsafe extern "win64" fn waveOutGetErrorTextW(code: u32, out: *mut u16, room: u32) -> u32 {
    error_text(code).map_or(MMSYSERR_BADERRNUM, |text| copy_text(&text.encode_utf16().collect::<Vec<_>>(), out, room))
}

impl StreamFormat {
    pub fn is_float(&self) -> bool {
        self.flags & 1 != 0
    }
}
/// Reads WAVEFORMATEX. Returns None for compressed and other unknown formats.
pub unsafe fn stream_format(p: *const u8) -> Option<StreamFormat> {
    const PCM: u16 = 1;
    const FLOAT: u16 = 3;
    const EXTENSIBLE: u16 = 0xfffe;
    let short = |at: usize| (p.add(at) as *const u16).read_unaligned();
    let rate = (p.add(4) as *const u32).read_unaligned();
    let (channels, bits) = (short(2), short(14));
    let tag = match short(0) {
        EXTENSIBLE if short(16) >= 22 => short(24), // the start of the GUID
        tag => tag,
    };
    // 8-bit samples are unsigned, all others signed.
    const FLOAT_FLAG: u32 = 1;
    const SIGNED: u32 = 4;
    const PACKED: u32 = 8;
    let flags = match (tag, bits) {
        (PCM, 8) => PACKED,
        (PCM, 16 | 24 | 32) => SIGNED | PACKED,
        (FLOAT, 32) => FLOAT_FLAG | PACKED,
        _ => return None,
    };
    if !(1..=2).contains(&channels) || !(1000..=384_000).contains(&rate) {
        return None;
    }
    let frame = u32::from(channels) * u32::from(bits) / 8;
    Some(StreamFormat {
        rate: rate.into(),
        format: u32::from_be_bytes(*b"lpcm"),
        flags,
        packet_bytes: frame,
        packet_frames: 1,
        frame_bytes: frame,
        channels: channels.into(),
        bits: bits.into(),
        reserved: 0,
    })
}

unsafe extern "win64" fn waveOutOpen(
    out: *mut Handle, id: u32, format: *const u8, target: usize, instance: usize, flags: u32,
) -> u32 {
    const FORMAT_QUERY: u32 = 1;
    if !is_device(id as usize) {
        return MMSYSERR_BADDEVICEID;
    }
    if format.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let Some(format) = stream_format(format) else { return WAVERR_BADFORMAT };
    if flags & FORMAT_QUERY != 0 {
        return MMSYSERR_NOERROR;
    }
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }

    let handle = {
        let mut devices = DEVICES.lock().unwrap();
        devices.next += 0x10;
        devices.next
    };
    let mut queue = std::ptr::null_mut();
    let none = std::ptr::null();
    if AudioQueueNewOutput(&format, on_played, handle as *mut c_void, none, none, 0, &mut queue) != 0 {
        return MMSYSERR_ERROR;
    }
    let device = Arc::new(Device {
        queue: queue as usize,
        report: Report { kind: flags & 0x7_0000, target, instance },
        frame_bytes: format.frame_bytes,
        rate: format.rate as u32,
        state: Mutex::new(State { volume: u32::MAX, ..Default::default() }),
        changed: Condvar::new(),
    });
    set_volume(&device, u32::MAX);
    DEVICES.lock().unwrap().open.insert(handle, device.clone());
    let argument = Box::into_raw(Box::new((handle, device.clone()))) as usize;
    let Some((worker, _)) = thread::spawn(0, pass_on, argument, 0) else {
        drop(Box::from_raw(argument as *mut (Handle, Arc<Device>)));
        DEVICES.lock().unwrap().open.remove(&handle);
        AudioQueueDispose(queue, 1);
        return MMSYSERR_ERROR;
    };
    sync::close(worker);
    *out = handle;
    // Programs expect these two before the function returns.
    device.report.send(handle, WOM_OPEN, 0);
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutClose(h: Handle) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    {
        let mut state = device.state.lock().unwrap();
        if !state.playing.is_empty() {
            return WAVERR_STILLPLAYING;
        }
        state.closed = true;
        device.changed.notify_all();
    }
    DEVICES.lock().unwrap().open.remove(&h);
    AudioQueueDispose(device.queue as Queue, 1);
    device.report.send(h, WOM_CLOSE, 0);
    MMSYSERR_NOERROR
}

unsafe extern "win64" fn waveOutPrepareHeader(h: Handle, header: *mut WaveHeader, _len: u32) -> u32 {
    if device(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    (*header).flags |= PREPARED;
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutUnprepareHeader(h: Handle, header: *mut WaveHeader, _len: u32) -> u32 {
    if device(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    if (*header).flags & IN_QUEUE != 0 {
        return WAVERR_STILLPLAYING;
    }
    (*header).flags &= !PREPARED;
    MMSYSERR_NOERROR
}
/// Blocks are played once. Loops are not supported.
unsafe extern "win64" fn waveOutWrite(h: Handle, header: *mut WaveHeader, _len: u32) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    if (*header).flags & PREPARED == 0 {
        return WAVERR_UNPREPARED;
    }
    if (*header).flags & IN_QUEUE != 0 {
        return WAVERR_STILLPLAYING;
    }
    let queue = device.queue as Queue;
    let mut state = device.state.lock().unwrap();
    (*header).flags = (*header).flags & !DONE | IN_QUEUE;
    let len = (*header).len - (*header).len % device.frame_bytes;
    if len == 0 {
        device.finish(&mut state, header as usize);
        return MMSYSERR_NOERROR;
    }
    let mut buffer = std::ptr::null_mut();
    if AudioQueueAllocateBuffer(queue, len, &mut buffer) != 0 {
        (*header).flags &= !IN_QUEUE;
        return MMSYSERR_ERROR;
    }
    std::ptr::copy_nonoverlapping((*header).data, (*buffer).data, len as usize);
    (*buffer).len = len;
    state.playing.push_back((header as usize, buffer as usize));
    let paused = state.paused;
    // `on_played` takes the lock, and the queue may wait for it.
    drop(state);
    if AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) != 0 {
        device.state.lock().unwrap().playing.retain(|(_, b)| *b != buffer as usize);
        (*header).flags &= !IN_QUEUE;
        AudioQueueFreeBuffer(queue, buffer);
        return MMSYSERR_ERROR;
    }
    if !paused && AudioQueueStart(queue, std::ptr::null()) != 0 {
        return MMSYSERR_ERROR;
    }
    MMSYSERR_NOERROR
}
/// Stops at once. All blocks count as played.
unsafe extern "win64" fn waveOutReset(h: Handle) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    {
        let mut state = device.state.lock().unwrap();
        state.paused = false;
        while let Some((header, _)) = state.playing.pop_front() {
            device.finish(&mut state, header);
        }
    }
    // Calls `on_played` for the buffers, which then only frees them.
    AudioQueueReset(device.queue as Queue);
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutPause(h: Handle) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    device.state.lock().unwrap().paused = true;
    AudioQueuePause(device.queue as Queue);
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutRestart(h: Handle) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    device.state.lock().unwrap().paused = false;
    AudioQueueStart(device.queue as Queue, std::ptr::null());
    MMSYSERR_NOERROR
}

/// Fills MMTIME. Milliseconds, samples and bytes are known, and others become bytes.
unsafe extern "win64" fn waveOutGetPosition(h: Handle, out: *mut u32, _len: u32) -> u32 {
    const TIME_MS: u32 = 1;
    const TIME_SAMPLES: u32 = 2;
    const TIME_BYTES: u32 = 4;
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    let mut now = TimeStamp { samples: 0.0, rest: [0; 7] };
    // Fails as long as nothing has been played.
    if AudioQueueGetCurrentTime(device.queue as Queue, std::ptr::null(), &mut now, std::ptr::null_mut()) != 0 {
        now.samples = 0.0;
    }
    let samples = now.samples.max(0.0) as u64;
    *out.add(1) = match *out {
        TIME_MS => samples * 1000 / u64::from(device.rate),
        TIME_SAMPLES => samples,
        _ => {
            *out = TIME_BYTES;
            samples * u64::from(device.frame_bytes)
        }
    } as u32;
    MMSYSERR_NOERROR
}

/// The left side is in the lower half. Tests stay silent.
fn set_volume(device: &Device, volume: u32) {
    const VOLUME: u32 = 1;
    const PAN: u32 = 13;
    let (left, right) = ((volume & 0xffff) as f32 / 65535.0, (volume >> 16) as f32 / 65535.0);
    let loudest = left.max(right);
    let pan = if loudest > 0.0 { (right - left) / loudest } else { 0.0 };
    unsafe {
        AudioQueueSetParameter(device.queue as Queue, VOLUME, if cocoa::hidden() { 0.0 } else { loudest });
        AudioQueueSetParameter(device.queue as Queue, PAN, pan);
    }
    device.state.lock().unwrap().volume = volume;
}
unsafe extern "win64" fn waveOutSetVolume(h: Handle, volume: u32) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    set_volume(&device, volume);
    MMSYSERR_NOERROR
}
unsafe extern "win64" fn waveOutGetVolume(h: Handle, out: *mut u32) -> u32 {
    let Some(device) = device(h) else { return MMSYSERR_INVALHANDLE };
    *out = device.state.lock().unwrap().volume;
    MMSYSERR_NOERROR
}

// --- Recording: there is no device for it ---

unsafe extern "win64" fn waveInGetNumDevs() -> u32 {
    0
}
unsafe extern "win64" fn waveInGetDevCapsW(_id: usize, _out: usize, _len: u32) -> u32 {
    MMSYSERR_BADDEVICEID
}
unsafe extern "win64" fn waveInGetDevCapsA(_id: usize, _out: usize, _len: u32) -> u32 {
    MMSYSERR_BADDEVICEID
}
/// Messages for drivers, which there are none of.
unsafe extern "win64" fn waveInMessage(_h: Handle, _message: u32, _a: usize, _b: usize) -> u32 {
    MMSYSERR_NOTSUPPORTED
}
unsafe extern "win64" fn waveOutMessage(_h: Handle, _message: u32, _a: usize, _b: usize) -> u32 {
    MMSYSERR_NOTSUPPORTED
}
unsafe extern "win64" fn waveInOpen(
    _out: usize, _id: u32, _format: usize, _target: usize, _instance: usize, _flags: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}
unsafe extern "win64" fn waveInClose(_h: Handle) -> u32 {
    MMSYSERR_INVALHANDLE
}
unsafe extern "win64" fn waveInPrepareHeader(_h: Handle, _header: usize, _len: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}
unsafe extern "win64" fn waveInUnprepareHeader(_h: Handle, _header: usize, _len: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}
unsafe extern "win64" fn waveInAddBuffer(_h: Handle, _header: usize, _len: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}
unsafe extern "win64" fn waveInStart(_h: Handle) -> u32 {
    MMSYSERR_INVALHANDLE
}
unsafe extern "win64" fn waveInReset(_h: Handle) -> u32 {
    MMSYSERR_INVALHANDLE
}
