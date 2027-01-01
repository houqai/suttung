//! Plays segments.
use super::segment::Segment;
use super::*;
use crate::kernel32;
use gunnlod::com::S_FALSE;
use std::sync::Mutex;

const IPERFORMANCE: Guid = guid(0x07d43d03, 0x6523, 0x11d2, 0x871d_00600893b1bd);
const IPERFORMANCE2: Guid = guid(0x6fc2cae0, 0xbc78, 0x11d2, 0xafa6_00aa0024d8b6);
const IPERFORMANCE8: Guid = guid(0x679c4137, 0xc62e, 0x4147, 0xb2b4_9d569acb254c);

#[derive(Default)]
pub struct Performance(Mutex<Content>);
#[derive(Default)]
struct Content {
    playing: Vec<Playing>,
    default_path: Option<Ref<Path>>,
    prepare: u32,
    bumper: u32,
}
struct Playing {
    voice: u32,
    segment: Ref<Segment>,
    /// The addresses of the other objects that this can be stopped with.
    state: usize,
    path: usize,
    /// Only one primary segment plays at a time.
    is_primary: bool,
}
impl Drop for Playing {
    fn drop(&mut self) {
        mixer::remove(self.voice);
    }
}
impl Class for Performance {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Performance, "IDirectMusicPerformance"; [IPERFORMANCE, IPERFORMANCE2, IPERFORMANCE8] {
            Init PlaySegment Stop "GetSegmentState@12" SetPrepareTime GetPrepareTime SetBumperLength GetBumperLength
            "SendPMsg@8" MusicToReferenceTime ReferenceToMusicTime IsPlaying GetTime "AllocPMsg@12" "FreePMsg@8" "GetGraph@8"
            "SetGraph@8" SetNotificationHandle GetNotificationPMsg AddNotificationType RemoveNotificationType AddPort
            RemovePort AssignPChannelBlock "AssignPChannel@20" "PChannelInfo@20" "DownloadInstrument@32" Invalidate
            "GetParam@28" SetParam GetGlobalParam SetGlobalParam GetLatencyTime GetQueueTime "AdjustTime@12" CloseDown
            "GetResolvedTime@24" "MIDIToMusic@24" "MusicToMIDI@24" "TimeToRhythm@28" "RhythmToTime@28" InitAudio
            PlaySegmentEx StopEx "ClonePMsg@12" CreateAudioPath CreateStandardAudioPath SetDefaultAudioPath
            GetDefaultAudioPath "GetParamEx@32" })
    }
}

/// Both count in the same units.
fn reference_time() -> i64 {
    kernel32::performance_counter() as i64
}
fn music_time(reference: i64) -> i64 {
    (i128::from(reference) * i128::from(MUSIC_TICKS) / i128::from(REFERENCE_TICKS)) as i64
}

unsafe fn give_objects(music: *mut usize, sound: *mut usize) -> Hresult {
    if !sound.is_null() && *sound == 0 {
        match dsound::new() {
            Some(new) => new.give_to(sound),
            None => return dsound::DSERR_NODRIVER,
        }
    }
    if !music.is_null() && *music == 0 {
        Ref::new(Music).give_to(music);
    }
    S_OK
}
unsafe extern "win64" fn Init(_this: This<Performance>, music: *mut usize, _sound: usize, _window: usize) -> Hresult {
    give_objects(music, std::ptr::null_mut())
}
unsafe extern "win64" fn InitAudio(
    this: This<Performance>, music: *mut usize, sound: *mut usize, _window: usize, path: u32, channels: u32, _flags: u32,
    _parameters: usize,
) -> Hresult {
    let result = give_objects(music, sound);
    if result == S_OK && path != 0 {
        let mut made = 0;
        CreateStandardAudioPath(this, path, channels, 1, &mut made);
        let path = com::from_address::<Path>(made);
        SetDefaultAudioPath(this, path);
        com::release(path);
    }
    result
}
unsafe extern "win64" fn CreateStandardAudioPath(
    _this: This<Performance>, kind: u32, _channels: u32, _activate: i32, out: *mut usize,
) -> Hresult {
    const WITH_PLACE: u32 = 6;
    if out.is_null() {
        return E_POINTER;
    }
    Ref::new(Path::new(kind == WITH_PLACE)).give_to(out);
    S_OK
}
unsafe extern "win64" fn CreateAudioPath(_this: This<Performance>, _config: usize, _activate: i32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    Ref::new(Path::new(false)).give_to(out);
    S_OK
}
unsafe extern "win64" fn SetDefaultAudioPath(this: This<Performance>, path: This<Path>) -> Hresult {
    this.0.lock().unwrap().default_path = path.get();
    S_OK
}
unsafe extern "win64" fn GetDefaultAudioPath(this: This<Performance>, out: *mut usize) -> Hresult {
    match &this.0.lock().unwrap().default_path {
        Some(path) => {
            path.give_to(out);
            S_OK
        }
        None => DMUS_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn PlaySegment(
    this: This<Performance>, segment: This<Segment>, flags: u32, start: i64, out: *mut usize,
) -> Hresult {
    PlaySegmentEx(this, segment, 0, 0, flags, start, out, 0, com::from_address(0))
}
/// The path can also be a configuration, which nobody can get from us.
unsafe extern "win64" fn PlaySegmentEx(
    this: This<Performance>, segment: This<Segment>, _name: usize, _transition: usize, flags: u32, _start: i64,
    out: *mut usize, _from: usize, path: This<Path>,
) -> Hresult {
    const SECONDARY: u32 = 0x80;
    let Some(segment) = segment.get() else { return E_POINTER };
    let is_primary = flags & SECONDARY == 0;
    let mut content = this.0.lock().unwrap();
    content.playing.retain(|p| !(is_primary && p.is_primary) && is_heard(p));
    let path = path.get().or_else(|| content.default_path.clone());
    let voice = segment.voice().map(|mut voice| {
        voice.path = path.as_ref().map(|p| p.voice());
        mixer::add(voice)
    });
    let mut state = 0;
    if !out.is_null() {
        let started = music_time(reference_time());
        state = Ref::new(State { voice: voice.unwrap_or(0), segment: segment.clone(), started }).give();
        *out = state;
    }
    if let Some(voice) = voice {
        content.playing.push(Playing { voice, segment, state, path: path.map_or(0, |p| p.address()), is_primary });
        mixer::start();
    }
    S_OK
}
fn is_heard(p: &Playing) -> bool {
    mixer::with(p.voice, |v| v.is_playing) == Some(true)
}
unsafe extern "win64" fn Stop(
    this: This<Performance>, segment: This<Segment>, state: This<State>, _time: i32, _flags: u32,
) -> Hresult {
    let (segment, state) = (segment.get(), state.get());
    this.0.lock().unwrap().playing.retain(|p| match (&segment, &state) {
        (None, None) => false,
        (segment, state) => {
            let is_this = segment.as_ref().is_some_and(|s| s.address() == p.segment.address());
            !is_this && state.as_ref().is_none_or(|s| s.voice != p.voice)
        }
    });
    S_OK
}
/// The object is a segment, a state of one, or a path.
unsafe extern "win64" fn StopEx(this: This<Performance>, object: usize, _time: i64, _flags: u32) -> Hresult {
    this.0.lock().unwrap().playing.retain(|p| object != 0 && ![p.segment.address(), p.state, p.path].contains(&object));
    S_OK
}
unsafe extern "win64" fn IsPlaying(this: This<Performance>, segment: This<Segment>, state: This<State>) -> Hresult {
    let (segment, state) = (segment.get(), state.get());
    if segment.is_none() && state.is_none() {
        return E_POINTER;
    }
    let content = this.0.lock().unwrap();
    let is_playing = content.playing.iter().filter(|p| is_heard(p)).any(|p| {
        segment.as_ref().is_some_and(|s| s.address() == p.segment.address())
            || state.as_ref().is_some_and(|s| s.voice == p.voice)
    });
    if is_playing { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn CloseDown(this: This<Performance>) -> Hresult {
    let content = std::mem::take(&mut *this.0.lock().unwrap());
    drop(content);
    S_OK
}

unsafe extern "win64" fn SetPrepareTime(this: This<Performance>, milliseconds: u32) -> Hresult {
    this.0.lock().unwrap().prepare = milliseconds;
    S_OK
}
unsafe extern "win64" fn GetPrepareTime(this: This<Performance>, out: *mut u32) -> Hresult {
    *out = this.0.lock().unwrap().prepare;
    S_OK
}
unsafe extern "win64" fn SetBumperLength(this: This<Performance>, milliseconds: u32) -> Hresult {
    this.0.lock().unwrap().bumper = milliseconds;
    S_OK
}
unsafe extern "win64" fn GetBumperLength(this: This<Performance>, out: *mut u32) -> Hresult {
    *out = this.0.lock().unwrap().bumper;
    S_OK
}
unsafe extern "win64" fn MusicToReferenceTime(_this: This<Performance>, time: i32, out: *mut i64) -> Hresult {
    *out = i64::from(time) * REFERENCE_TICKS / MUSIC_TICKS;
    S_OK
}
unsafe extern "win64" fn ReferenceToMusicTime(_this: This<Performance>, time: i64, out: *mut i32) -> Hresult {
    *out = music_time(time) as i32;
    S_OK
}
unsafe extern "win64" fn GetTime(_this: This<Performance>, reference: *mut i64, music: *mut i32) -> Hresult {
    let now = reference_time();
    if !reference.is_null() {
        *reference = now;
    }
    if !music.is_null() {
        *music = music_time(now) as i32;
    }
    S_OK
}
unsafe extern "win64" fn GetLatencyTime(_this: This<Performance>, out: *mut i64) -> Hresult {
    *out = reference_time();
    S_OK
}
unsafe extern "win64" fn GetQueueTime(_this: This<Performance>, out: *mut i64) -> Hresult {
    *out = reference_time();
    S_OK
}

/// There never is a message about beats or segments.
unsafe extern "win64" fn SetNotificationHandle(_this: This<Performance>, _event: usize, _least: i64) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetNotificationPMsg(_this: This<Performance>, out: *mut usize) -> Hresult {
    *out = 0;
    S_FALSE
}
unsafe extern "win64" fn AddNotificationType(_this: This<Performance>, _kind: *const Guid) -> Hresult {
    S_OK
}
unsafe extern "win64" fn RemoveNotificationType(_this: This<Performance>, _kind: *const Guid) -> Hresult {
    S_OK
}
unsafe extern "win64" fn AddPort(_this: This<Performance>, _port: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn RemovePort(_this: This<Performance>, _port: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn AssignPChannelBlock(_this: This<Performance>, _block: u32, _port: usize, _group: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Invalidate(_this: This<Performance>, _time: i32, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetParam(
    _this: This<Performance>, _kind: *const Guid, _groups: u32, _index: u32, _time: i32, _value: usize,
) -> Hresult {
    S_OK
}

const MASTER_VOLUME: Guid = guid(0xd2ac28b1, 0xb39b, 0x11d1, 0x8704_00600893b1bd);
unsafe extern "win64" fn GetGlobalParam(_this: This<Performance>, kind: *const Guid, out: *mut i32, size: u32) -> Hresult {
    if *kind != MASTER_VOLUME || size != 4 {
        return DMUS_E_NOT_FOUND;
    }
    *out = mixer::with_mixer(|m| m.volume);
    S_OK
}
unsafe extern "win64" fn SetGlobalParam(_this: This<Performance>, kind: *const Guid, value: *const i32, size: u32) -> Hresult {
    if *kind == MASTER_VOLUME && size == 4 {
        let volume = (*value).clamp(-10_000, 0);
        mixer::with_mixer(|m| m.volume = volume);
    }
    S_OK
}
