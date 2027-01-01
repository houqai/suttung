//! Something that can be played, from a file or from memory.
use super::*;
use crate::dsound::mixer::{Samples, Voice};
use crate::winmm::stream_format;
use gunnlod::com::E_INVALIDARG;
use std::sync::{Arc, Mutex};

const ISEGMENT: Guid = guid(0xf96029a2, 0x4282, 0x11d2, 0x8717_00600893b1bd);
const ISEGMENT2: Guid = guid(0xd38894d1, 0xc052, 0x11d2, 0x872f_00600893b1bd);
const ISEGMENT8: Guid = guid(0xc6784488, 0x41a3, 0x418f, 0xaa15_b35093ba42d4);

#[derive(Clone, Default)]
struct Content {
    /// Stopped at its start. None for music that we cannot play.
    wave: Option<Voice>,
    repeats: u32,
    /// In music time.
    length: i32,
    start: i32,
    loop_points: [i32; 2],
    resolution: u32,
}
#[derive(Default)]
pub struct Segment(Mutex<Content>);
impl Segment {
    /// None if it is no file that DirectMusic knows.
    pub fn from_file(data: &[u8]) -> Option<Segment> {
        if data.starts_with(b"MThd") || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"DMSG")) {
            eprintln!("suttung: music of DirectMusic stays silent");
            return Some(Segment::default());
        }
        let wave = read_wave(data)?;
        let seconds = wave.samples.len as f64 / wave.frame_bytes() as f64 / f64::from(wave.rate);
        let length = (seconds * MUSIC_TICKS as f64).ceil() as i32;
        Some(Segment(Mutex::new(Content { wave: Some(wave), length, ..Default::default() })))
    }
    pub fn start(&self) -> i32 {
        self.0.lock().unwrap().start
    }
    /// A new voice for the mixer.
    pub fn voice(&self) -> Option<Voice> {
        const FOREVER: u32 = u32::MAX;
        let content = self.0.lock().unwrap();
        let mut voice = content.wave.clone()?;
        voice.position = f64::from(content.start) * f64::from(voice.rate) / MUSIC_TICKS as f64;
        if voice.position as usize >= voice.samples.len / voice.frame_bytes() {
            voice.position = 0.0;
        }
        voice.repeats = content.repeats;
        voice.play(content.repeats == FOREVER);
        Some(voice)
    }
}
pub fn read_wave(data: &[u8]) -> Option<Voice> {
    if !data.starts_with(b"RIFF") || data.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut format, mut at) = (None, 12);
    while let Some(head) = data.get(at..at + 8) {
        let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
        let from = at + 8;
        // Some files end earlier than they say.
        let body = &data[from..from.saturating_add(len).min(data.len())];
        match &head[..4] {
            b"fmt " if body.len() >= 16 => {
                let mut header = body.to_vec();
                header.resize(header.len().max(40), 0);
                format = unsafe { stream_format(header.as_ptr()) };
                if format.is_none() {
                    eprintln!("suttung: DirectMusic got a sound in an unknown format");
                }
            }
            b"data" => {
                let format = format?;
                let samples = Samples::new(body.len() / format.frame_bytes as usize * format.frame_bytes as usize, 0);
                if samples.len == 0 {
                    return None;
                }
                unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), samples.at, samples.len) };
                return Some(Voice::new(Arc::clone(&samples), &format));
            }
            _ => {}
        }
        at = from + len.next_multiple_of(2);
    }
    None
}

impl Class for Segment {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Segment, "IDirectMusicSegment"; [ISEGMENT, ISEGMENT2, ISEGMENT8] {
            GetLength SetLength GetRepeats SetRepeats GetDefaultResolution SetDefaultResolution "GetTrack@20"
            "GetTrackGroup@12" "InsertTrack@12" "RemoveTrack@8" "InitPlay@16" "GetGraph@8" "SetGraph@8"
            AddNotificationType RemoveNotificationType "GetParam@28" SetParam Clone SetStartPoint GetStartPoint
            SetLoopPoints GetLoopPoints "SetPChannelsUsed@12" "SetTrackConfig@24" "GetAudioPathConfig@8" "Compose@20"
            Download Unload })
    }
}
impl Segment {
    unsafe fn give<T>(&self, out: *mut T, f: impl FnOnce(&Content) -> T) -> Hresult {
        if out.is_null() {
            return E_POINTER;
        }
        *out = f(&self.0.lock().unwrap());
        S_OK
    }
    fn change(&self, f: impl FnOnce(&mut Content)) -> Hresult {
        f(&mut self.0.lock().unwrap());
        S_OK
    }
}
unsafe extern "win64" fn GetLength(this: This<Segment>, out: *mut i32) -> Hresult {
    this.give(out, |c| c.length)
}
unsafe extern "win64" fn SetLength(this: This<Segment>, length: i32) -> Hresult {
    this.change(|c| c.length = length)
}
unsafe extern "win64" fn GetRepeats(this: This<Segment>, out: *mut u32) -> Hresult {
    this.give(out, |c| c.repeats)
}
unsafe extern "win64" fn SetRepeats(this: This<Segment>, repeats: u32) -> Hresult {
    this.change(|c| c.repeats = repeats)
}
unsafe extern "win64" fn GetDefaultResolution(this: This<Segment>, out: *mut u32) -> Hresult {
    this.give(out, |c| c.resolution)
}
unsafe extern "win64" fn SetDefaultResolution(this: This<Segment>, resolution: u32) -> Hresult {
    this.change(|c| c.resolution = resolution)
}
unsafe extern "win64" fn AddNotificationType(_this: This<Segment>, _kind: *const Guid) -> Hresult {
    S_OK
}
unsafe extern "win64" fn RemoveNotificationType(_this: This<Segment>, _kind: *const Guid) -> Hresult {
    S_OK
}
/// Programs say here that the file is a MIDI file, or that the instruments shall be loaded.
unsafe extern "win64" fn SetParam(
    _this: This<Segment>, _kind: *const Guid, _groups: u32, _index: u32, _time: i32, _value: usize,
) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Clone(this: This<Segment>, from: i32, to: i32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    let mut content = this.0.lock().unwrap().clone();
    if from > 0 || (to > 0 && to < content.length) {
        content.start = from;
    }
    Ref::new(Segment(Mutex::new(content))).give_to(out);
    S_OK
}
unsafe extern "win64" fn SetStartPoint(this: This<Segment>, start: i32) -> Hresult {
    if start < 0 {
        return E_INVALIDARG;
    }
    this.change(|c| c.start = start)
}
unsafe extern "win64" fn GetStartPoint(this: This<Segment>, out: *mut i32) -> Hresult {
    this.give(out, |c| c.start)
}
/// Only remembers them: everything repeats as a whole.
unsafe extern "win64" fn SetLoopPoints(this: This<Segment>, from: i32, to: i32) -> Hresult {
    this.change(|c| c.loop_points = [from, to])
}
unsafe extern "win64" fn GetLoopPoints(this: This<Segment>, from: *mut i32, to: *mut i32) -> Hresult {
    this.give(from, |c| c.loop_points[0]) | this.give(to, |c| c.loop_points[1])
}
unsafe extern "win64" fn Download(_this: This<Segment>, _path: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Unload(_this: This<Segment>, _path: usize) -> Hresult {
    S_OK
}
