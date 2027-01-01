//! Buffers with sound. The primary one stands for the sum of all others, and has no samples that count.
use super::mixer::{self, with_mixer, Samples, Voice};
use super::space::*;
use super::*;
use crate::winmm::stream_format;
use gunnlod::com::{guid, Class, Guid, Hresult, Interface, This, E_NOINTERFACE, S_OK};
use gunnlod::interfaces;
use narrow::List;
use std::sync::{Arc, Mutex};

const IBUFFER: Guid = guid(0x279afa85, 0x4981, 0x11ce, 0xa521_0020af0be560);
const IBUFFER8: Guid = guid(0x6825a449, 0x7524, 0x4d82, 0x920f_50e36ab3ab1e);
const INOTIFY: Guid = guid(0xb0210783, 0x89cd, 0x11d0, 0xaf08_00a0c925cd16);
const ILISTENER: Guid = guid(0x279afa84, 0x4981, 0x11ce, 0xa521_0020af0be560);
const ISOURCE: Guid = guid(0x279afa86, 0x4981, 0x11ce, 0xa521_0020af0be560);

const PRIMARY: u32 = 1;
const CONTROL_3D: u32 = 0x10;
const CONTROL_FREQUENCY: u32 = 0x20;
const CONTROL_PAN: u32 = 0x40;
const CONTROL_VOLUME: u32 = 0x80;
const CONTROL_EFFECTS: u32 = 0x200;
const MUTE_FAR_AWAY: u32 = 0x2_0000;

/// DSBUFFERDESC. Since version 7 a GUID follows, which chooses the quality of sounds with a place.
#[repr(C)]
pub struct Description {
    size: u32,
    flags: u32,
    bytes: u32,
    reserved: u32,
    format: *const u8,
}
narrow::shape!(Description { size: u32, flags: u32, bytes: u32, reserved: u32, format: *const u8 });

pub struct Buffer {
    flags: u32,
    /// The number in the mixer, or 0 for the primary buffer.
    pub voice: u32,
    samples: Arc<Samples>,
    /// WAVEFORMATEX
    format: Mutex<Vec<u8>>,
}
impl Buffer {
    pub fn is_primary(&self) -> bool {
        self.voice == 0
    }
    fn can(&self, control: u32) -> bool {
        self.flags & control != 0
    }
    pub fn copy(&self) -> Option<Buffer> {
        let mut voice = mixer::with(self.voice, |v| v.clone())?;
        (voice.is_playing, voice.position) = (false, 0.0);
        voice.notes.clear();
        let format = Mutex::new(self.format.lock().unwrap().clone());
        Some(Buffer { flags: self.flags, voice: mixer::add(voice), samples: self.samples.clone(), format })
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if !self.is_primary() {
            mixer::remove(self.voice);
        }
    }
}
/// Programs may pass the older structure without its last field, which only counts for compressed sound.
unsafe fn copy_format(p: *const u8) -> Vec<u8> {
    const PCM: u16 = 1;
    let mut format = std::slice::from_raw_parts(p, 16).to_vec();
    let more = if (p as *const u16).read_unaligned() == PCM { 0 } else { (p.add(16) as *const u16).read_unaligned() };
    format.extend(more.to_le_bytes());
    format.extend(std::slice::from_raw_parts(p.add(18), more as usize));
    format
}
/// WAVEFORMATEX: 44100 Hz, stereo, 16 bits.
const USUAL: [u8; 18] = [1, 0, 2, 0, 0x44, 0xac, 0, 0, 0x10, 0xb1, 2, 0, 4, 0, 16, 0, 0, 0];
fn primary(flags: u32) -> Buffer {
    const BYTES: usize = 32768;
    Buffer { flags, voice: 0, samples: Samples::new(BYTES, 0), format: Mutex::new(USUAL.to_vec()) }
}
/// The one that DirectMusic gives out.
pub fn shared_primary() -> Buffer {
    primary(PRIMARY | CONTROL_3D | CONTROL_VOLUME)
}
pub unsafe fn new(description: *const Description) -> Result<Buffer, Hresult> {
    let d = description.as_ref().ok_or(DSERR_INVALIDPARAM)?;
    if d.size < 20 {
        return Err(DSERR_INVALIDPARAM);
    }
    if d.flags & PRIMARY != 0 {
        if d.bytes != 0 || !d.format.is_null() {
            return Err(DSERR_INVALIDPARAM);
        }
        return Ok(primary(d.flags));
    }
    if !(4..=0x0fff_ffff).contains(&d.bytes) || d.format.is_null() {
        return Err(DSERR_INVALIDPARAM);
    }
    let Some(format) = stream_format(d.format) else {
        eprintln!("suttung: DirectSound was asked for an unknown format of sound");
        return Err(DSERR_BADFORMAT);
    };
    let samples = Samples::new(d.bytes.next_multiple_of(format.frame_bytes) as usize, if format.bits == 8 { 0x80 } else { 0 });
    let mut voice = Voice::new(samples.clone(), &format);
    voice.source = (d.flags & CONTROL_3D != 0).then(|| Source::new(d.flags & MUTE_FAR_AWAY != 0));
    Ok(Buffer { flags: d.flags, voice: mixer::add(voice), samples, format: Mutex::new(copy_format(d.format)) })
}

/// Never plays. Its settings count for others, which name it as their path.
pub fn for_path(has_place: bool) -> Buffer {
    let samples = Samples::new(4096, 0);
    let mut voice = Voice::new(samples.clone(), &unsafe { stream_format(USUAL.as_ptr()) }.unwrap());
    voice.source = has_place.then(|| Source::new(false));
    let flags = CONTROL_FREQUENCY | CONTROL_PAN | CONTROL_VOLUME | CONTROL_EFFECTS | if has_place { CONTROL_3D } else { 0 };
    Buffer { flags, voice: mixer::add(voice), samples, format: Mutex::new(USUAL.to_vec()) }
}

impl Class for Buffer {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! faces {
            ([$($id:ident),*] {$($more:tt)*} $($others:tt)*) => {
                interfaces!(Buffer, "IDirectSoundBuffer"; [$($id),*] {
                    GetCaps GetCurrentPosition GetFormat GetVolume GetPan GetFrequency GetStatus Initialize Lock Play
                    SetCurrentPosition SetFormat SetVolume SetPan SetFrequency Stop Unlock Restore $($more)* }
                $($others)*)
            };
        }
        match (self.is_primary(), self.can(CONTROL_3D)) {
            (true, false) => faces!([IBUFFER] {}),
            (true, true) => faces!([IBUFFER] {} [ILISTENER] {
                GetListener GetDistanceFactor GetDopplerFactor GetOrientation GetPosition GetRolloffFactor GetVelocity
                SetListener SetDistanceFactor SetDopplerFactor SetOrientation SetPosition SetRolloffFactor SetVelocity
                CommitDeferredSettings }),
            (false, false) => faces!([IBUFFER, IBUFFER8] { SetFX AcquireResources GetObjectInPath }
                [INOTIFY] { SetNotificationPositions }),
            (false, true) => faces!([IBUFFER, IBUFFER8] { SetFX AcquireResources GetObjectInPath }
                [INOTIFY] { SetNotificationPositions }
                [ISOURCE] {
                GetSource GetConeAngles GetConeOrientation GetConeOutsideVolume GetMaxDistance GetMinDistance GetMode
                GetPosition GetVelocity SetSource SetConeAngles SetConeOrientation SetConeOutsideVolume SetMaxDistance
                SetMinDistance SetMode SetPosition SetVelocity }),
        }
    }
}

unsafe extern "win64" fn GetCaps(this: This<Buffer>, out: *mut [u32; 5]) -> Hresult {
    const IN_SOFTWARE: u32 = 8;
    let Some(out) = out.as_mut().filter(|o| o[0] >= 20) else { return DSERR_INVALIDPARAM };
    out[1..].copy_from_slice(&[this.flags | IN_SOFTWARE, this.samples.len as u32, 0, 0]);
    S_OK
}
unsafe extern "win64" fn GetCurrentPosition(this: This<Buffer>, play: *mut u32, write: *mut u32) -> Hresult {
    let (at, lead) = mixer::with(this.voice, |v| {
        // What has gone to macOS does not change any more. A little more is safe to say.
        let lead = v.frequency as usize / 100 * v.frame_bytes();
        (v.offset(), if v.is_playing { lead } else { 0 })
    }).unwrap_or((0, 0));
    if !play.is_null() {
        *play = at;
    }
    if !write.is_null() {
        *write = ((at as usize + lead) % this.samples.len) as u32;
    }
    S_OK
}
unsafe extern "win64" fn GetFormat(this: This<Buffer>, out: *mut u8, room: u32, written: *mut u32) -> Hresult {
    let format = this.format.lock().unwrap();
    if out.is_null() && written.is_null() {
        return DSERR_INVALIDPARAM;
    }
    let n = if out.is_null() { format.len() } else { format.len().min(room as usize) };
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(format.as_ptr(), out, n);
    }
    if !written.is_null() {
        *written = n as u32;
    }
    S_OK
}
/// Only for the primary buffer. The mixer always works with the format of macOS, so nothing changes.
unsafe extern "win64" fn SetFormat(this: This<Buffer>, format: *const u8) -> Hresult {
    if !this.is_primary() {
        return DSERR_INVALIDCALL;
    }
    if format.is_null() {
        return DSERR_INVALIDPARAM;
    }
    *this.format.lock().unwrap() = copy_format(format);
    S_OK
}

/// Gives a number of the voice, if the program has asked for control of it when it made the buffer.
unsafe fn read<T>(this: This<Buffer>, control: u32, out: *mut T, f: impl FnOnce(&mut Voice) -> T, primary: T) -> Hresult {
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    if !this.can(control) {
        return DSERR_CONTROLUNAVAIL;
    }
    *out = mixer::with(this.voice, f).unwrap_or(primary);
    S_OK
}
unsafe fn change(this: This<Buffer>, control: u32, is_right: bool, f: impl FnOnce(&mut Voice)) -> Hresult {
    if !this.can(control) {
        return DSERR_CONTROLUNAVAIL;
    }
    if !is_right {
        return DSERR_INVALIDPARAM;
    }
    mixer::with(this.voice, f);
    S_OK
}
unsafe extern "win64" fn GetVolume(this: This<Buffer>, out: *mut i32) -> Hresult {
    let primary = with_mixer(|m| m.volume);
    read(this, CONTROL_VOLUME, out, |v| v.volume, primary)
}
unsafe extern "win64" fn GetPan(this: This<Buffer>, out: *mut i32) -> Hresult {
    read(this, CONTROL_PAN, out, |v| v.pan, 0)
}
unsafe extern "win64" fn GetFrequency(this: This<Buffer>, out: *mut u32) -> Hresult {
    read(this, CONTROL_FREQUENCY, out, |v| v.frequency, 44100)
}
unsafe extern "win64" fn SetVolume(this: This<Buffer>, volume: i32) -> Hresult {
    let result = change(this, CONTROL_VOLUME, (-10_000..=0).contains(&volume), |v| v.volume = volume);
    if result == S_OK && this.is_primary() {
        with_mixer(|m| m.volume = volume);
    }
    result
}
unsafe extern "win64" fn SetPan(this: This<Buffer>, pan: i32) -> Hresult {
    change(this, CONTROL_PAN, (-10_000..=10_000).contains(&pan), |v| v.pan = pan)
}
unsafe extern "win64" fn SetFrequency(this: This<Buffer>, frequency: u32) -> Hresult {
    let is_right = frequency == 0 || (100..=200_000).contains(&frequency);
    change(this, CONTROL_FREQUENCY, is_right, |v| v.frequency = if frequency == 0 { v.rate } else { frequency })
}
unsafe extern "win64" fn GetStatus(this: This<Buffer>, out: *mut u32) -> Hresult {
    const PLAYING: u32 = 1;
    const LOOPING: u32 = 4;
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    let status = |v: &mut Voice| if !v.is_playing { 0 } else if v.is_looping { PLAYING | LOOPING } else { PLAYING };
    *out = mixer::with(this.voice, status).unwrap_or(PLAYING | LOOPING);
    S_OK
}
unsafe extern "win64" fn Initialize(_this: This<Buffer>, _sound: usize, _description: usize) -> Hresult {
    DSERR_ALREADYINITIALIZED
}
unsafe extern "win64" fn Lock(
    this: This<Buffer>, offset: u32, bytes: u32, first: *mut usize, first_bytes: *mut u32, second: *mut usize,
    second_bytes: *mut u32, flags: u32,
) -> Hresult {
    const FROM_WRITE_POSITION: u32 = 1;
    const ENTIRE: u32 = 2;
    let len = this.samples.len as u32;
    let (mut offset, bytes) = (offset, if flags & ENTIRE != 0 { len } else { bytes });
    if flags & FROM_WRITE_POSITION != 0 {
        GetCurrentPosition(this, std::ptr::null_mut(), &mut offset);
    }
    if first.is_null() || first_bytes.is_null() || offset >= len || bytes > len || bytes == 0 {
        return DSERR_INVALIDPARAM;
    }
    let n = bytes.min(len - offset);
    (*first, *first_bytes) = (this.samples.at as usize + offset as usize, n);
    let rest = bytes - n;
    if !second.is_null() {
        *second = if rest > 0 { this.samples.at as usize } else { 0 };
    }
    if !second_bytes.is_null() {
        *second_bytes = if second.is_null() { 0 } else { rest };
    }
    S_OK
}
unsafe extern "win64" fn Unlock(_this: This<Buffer>, _first: usize, _bytes: u32, _second: usize, _more: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Play(this: This<Buffer>, _reserved: u32, _priority: u32, flags: u32) -> Hresult {
    const LOOPING: u32 = 1;
    if mixer::with(this.voice, |v| v.play(flags & LOOPING != 0)).is_some() {
        mixer::start();
    }
    S_OK
}
unsafe extern "win64" fn Stop(this: This<Buffer>) -> Hresult {
    for event in mixer::with(this.voice, |v| v.stop()).into_iter().flatten() {
        crate::sync::set_event(event, true);
    }
    S_OK
}
unsafe extern "win64" fn SetCurrentPosition(this: This<Buffer>, offset: u32) -> Hresult {
    if this.is_primary() {
        return DSERR_INVALIDCALL;
    }
    if offset as usize >= this.samples.len {
        return DSERR_INVALIDPARAM;
    }
    mixer::with(this.voice, |v| v.position = (offset as usize / v.frame_bytes()) as f64);
    S_OK
}
/// Memory never gets lost here.
unsafe extern "win64" fn Restore(_this: This<Buffer>) -> Hresult {
    S_OK
}

/// There are no effects, such as an echo. Programs are told so.
unsafe extern "win64" fn SetFX(this: This<Buffer>, count: u32, _effects: usize, results: List<u32>) -> Hresult {
    const UNKNOWN: u32 = 5;
    if !this.can(CONTROL_EFFECTS) {
        return DSERR_CONTROLUNAVAIL;
    }
    if count == 0 {
        return S_OK;
    }
    if !results.is_null() {
        (0..count as usize).for_each(|i| results.set(i, UNKNOWN));
    }
    DSERR_FXUNAVAILABLE
}
unsafe extern "win64" fn AcquireResources(_this: This<Buffer>, _flags: u32, _count: u32, _results: List<u32>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetObjectInPath(
    _this: This<Buffer>, _class: *const Guid, _index: u32, _interface: *const Guid, out: *mut usize,
) -> Hresult {
    *out = 0;
    E_NOINTERFACE
}

/// DSBPOSITIONNOTIFY
#[repr(C)]
struct Note {
    offset: u32,
    event: Handle,
}
narrow::shape!(Note { offset: u32, event: Handle });
unsafe extern "win64" fn SetNotificationPositions(this: This<Buffer>, count: u32, list: List<Note>) -> Hresult {
    let notes: Vec<_> = list.to_vec(count as usize).iter().map(|n| (n.offset, n.event)).collect();
    if notes.iter().any(|(at, _)| *at != mixer::AT_STOP && *at as usize >= this.samples.len) {
        return DSERR_INVALIDPARAM;
    }
    mixer::with(this.voice, |v| {
        if v.is_playing {
            return DSERR_INVALIDCALL;
        }
        v.notes = notes;
        S_OK
    }).unwrap_or(DSERR_INVALIDCALL)
}
