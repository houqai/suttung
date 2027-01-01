//! Adds up all sounds that are playing, on a thread of macOS.
use super::space::{Listener, Source};
use crate::modules::Handle;
use crate::wasapi::{new_unit, AudioOutputUnitStart, BufferList, Unit, MIX_FORMAT, MIX_RATE};
use crate::winmm::{stream_format, StreamFormat};
use crate::{cocoa, sync, sys};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// The samples of a buffer. The program writes to them while they are playing, and copies of the buffer share them.
pub struct Samples {
    pub at: *mut u8,
    pub len: usize,
}
unsafe impl Send for Samples {}
unsafe impl Sync for Samples {}
impl Samples {
    pub fn new(len: usize, fill: u8) -> Arc<Samples> {
        let at = unsafe { sys::malloc(len.max(1)) } as *mut u8;
        unsafe { at.write_bytes(fill, len) };
        Arc::new(Samples { at, len })
    }
}
impl Drop for Samples {
    fn drop(&mut self) {
        unsafe { sys::free(self.at as *mut c_void) };
    }
}

#[derive(Clone)]
pub struct Voice {
    pub samples: Arc<Samples>,
    pub channels: usize,
    pub bits: u32,
    pub is_float: bool,
    /// What the format says, and what the program has chosen later.
    pub rate: u32,
    pub frequency: u32,
    /// In hundredths of a decibel. A pan below 0 makes the right side more quiet.
    pub volume: i32,
    pub pan: i32,
    pub is_playing: bool,
    pub is_looping: bool,
    /// How often it still starts again without `is_looping`.
    pub repeats: u32,
    /// The next frame, with a fraction.
    pub position: f64,
    /// Events to set when playing gets to an offset in bytes, or when it stops.
    pub notes: Vec<(u32, Handle)>,
    pub source: Option<Source>,
    /// The number of another voice, which does not play. Its volume, pan, pitch and place count for this one too.
    pub path: Option<u32>,
    /// What both sides were multiplied by last. Sudden changes would crackle.
    gains: Option<[f32; 2]>,
}
/// In place of an offset: when playing stops.
pub const AT_STOP: u32 = u32::MAX;

pub fn factor(hundredths: i32) -> f32 {
    if hundredths <= -10_000 { 0.0 } else { 10f32.powf(hundredths as f32 / 2000.0) }
}
impl Voice {
    pub fn new(samples: Arc<Samples>, format: &StreamFormat) -> Voice {
        Voice {
            samples,
            channels: format.channels as usize,
            bits: format.bits,
            is_float: format.is_float(),
            rate: format.rate as u32,
            frequency: format.rate as u32,
            volume: 0,
            pan: 0,
            is_playing: false,
            is_looping: false,
            repeats: 0,
            position: 0.0,
            notes: Vec::new(),
            source: None,
            path: None,
            gains: None,
        }
    }
    pub fn frame_bytes(&self) -> usize {
        self.channels * self.bits as usize / 8
    }
    fn frames(&self) -> usize {
        self.samples.len / self.frame_bytes()
    }
    /// Where playing is, in bytes.
    pub fn offset(&self) -> u32 {
        (self.position as usize * self.frame_bytes()) as u32
    }
    pub fn play(&mut self, is_looping: bool) {
        if !self.is_playing {
            self.gains = None;
        }
        (self.is_playing, self.is_looping) = (true, is_looping);
    }
    /// Returns the events to set.
    pub fn stop(&mut self) -> Vec<Handle> {
        let was_playing = std::mem::replace(&mut self.is_playing, false);
        self.notes.iter().filter(|(at, _)| was_playing && *at == AT_STOP).map(|(_, event)| *event).collect()
    }

    /// The loudness of both sides, and the change of the pitch.
    fn heard_by(&self, listener: &Listener) -> ([f32; 2], f32) {
        let (gains, pitch) = self.source.as_ref().map_or(([1.0; 2], 1.0), |s| s.heard_by(listener));
        let volume = factor(self.volume);
        let sides = [gains[0] * volume * factor(-self.pan.max(0)), gains[1] * volume * factor(self.pan.min(0))];
        (sides, pitch * self.frequency as f32 / self.rate as f32)
    }
    fn mix(&mut self, out: &mut [[f32; 2]], (target, pitch): ([f32; 2], f32), events: &mut Vec<Handle>) {
        let step = f64::from(self.rate) * f64::from(pitch) / f64::from(MIX_RATE);
        let from = self.gains.replace(target).unwrap_or(target);
        let ramp = [0, 1].map(|side| (target[side] - from[side]) / out.len() as f32);
        let at = self.samples.at;
        // The program may be writing at this moment.
        unsafe {
            match (self.bits, self.is_float) {
                (8, _) => self.mix_with(out, step, from, ramp, events, |i| (f32::from(at.add(i).read()) - 128.0) / 128.0),
                (16, _) => self.mix_with(out, step, from, ramp, events, |i| f32::from((at as *const i16).add(i).read()) / 32768.0),
                (24, _) => self.mix_with(out, step, from, ramp, events, |i| {
                    let p = at.add(i * 3);
                    i32::from_le_bytes([0, p.read(), p.add(1).read(), p.add(2).read()]) as f32 / 2147483648.0
                }),
                (_, true) => self.mix_with(out, step, from, ramp, events, |i| (at as *const f32).add(i).read()),
                _ => self.mix_with(out, step, from, ramp, events, |i| (at as *const i32).add(i).read() as f32 / 2147483648.0),
            }
        }
    }
    fn mix_with(
        &mut self, out: &mut [[f32; 2]], step: f64, mut gains: [f32; 2], ramp: [f32; 2], events: &mut Vec<Handle>,
        sample: impl Fn(usize) -> f32,
    ) {
        let (frames, channels) = (self.frames(), self.channels);
        let mut position = self.position;
        for to in out {
            let (i, part) = (position as usize, position.fract() as f32);
            let next = if i + 1 < frames { Some(i + 1) } else { (self.is_looping || self.repeats > 0).then_some(0) };
            for side in 0..2 {
                let channel = side.min(channels - 1);
                let now = sample(i * channels + channel);
                let after = next.map_or(0.0, |n| sample(n * channels + channel));
                to[side] += (now + (after - now) * part) * gains[side];
                gains[side] += ramp[side];
            }
            let before = position;
            position += step;
            if position >= frames as f64 {
                self.pass(before, frames as f64, events);
                if !self.is_looping && self.repeats == 0 {
                    self.position = 0.0;
                    events.extend(self.stop());
                    return;
                }
                self.repeats = self.repeats.saturating_sub(1);
                position %= frames as f64;
                self.pass(0.0, position, events);
            } else if !self.notes.is_empty() {
                self.pass(before, position, events);
            }
        }
        self.position = position;
    }
    /// Collects the events between two positions.
    fn pass(&self, from: f64, to: f64, events: &mut Vec<Handle>) {
        let bytes = self.frame_bytes() as f64;
        for (at, event) in &self.notes {
            let at = (f64::from(*at) / bytes).floor();
            if *event != 0 && from <= at && at < to {
                events.push(*event);
            }
        }
    }
}

pub struct Mixer {
    voices: BTreeMap<u32, Voice>,
    last: u32,
    pub listener: Listener,
    /// The volume of the primary buffer.
    pub volume: i32,
}
static MIXER: Mutex<Mixer> = Mutex::new(Mixer { voices: BTreeMap::new(), last: 0, listener: Listener::new(), volume: 0 });

pub fn with_mixer<R>(f: impl FnOnce(&mut Mixer) -> R) -> R {
    f(&mut MIXER.lock().unwrap())
}
pub fn add(voice: Voice) -> u32 {
    with_mixer(|m| {
        m.last += 1;
        m.voices.insert(m.last, voice);
        m.last
    })
}
pub fn remove(id: u32) {
    let voice = with_mixer(|m| m.voices.remove(&id));
    drop(voice); // frees memory, which does not need the lock
}
/// None for the number of the primary buffer, which is not a voice.
pub fn with<R>(id: u32, f: impl FnOnce(&mut Voice) -> R) -> Option<R> {
    with_mixer(|m| m.voices.get_mut(&id).map(f))
}
impl Mixer {
    pub fn sources(&mut self) -> impl Iterator<Item = &mut Source> {
        self.voices.values_mut().filter_map(|v| v.source.as_mut())
    }
    fn mix(&mut self, out: &mut [[f32; 2]]) -> Vec<Handle> {
        let mut events = Vec::new();
        out.fill([0.0; 2]);
        let playing: Vec<_> = self.voices.iter().filter(|(_, v)| v.is_playing).map(|(id, v)| (*id, v.path)).collect();
        for (id, path) in playing {
            let (mut sides, mut pitch) = self.voices[&id].heard_by(&self.listener);
            if let Some(path) = path.and_then(|p| self.voices.get(&p)) {
                let more = path.heard_by(&self.listener);
                (sides, pitch) = ([sides[0] * more.0[0], sides[1] * more.0[1]], pitch * more.1);
            }
            self.voices.get_mut(&id).unwrap().mix(out, (sides, pitch), &mut events);
        }
        let volume = factor(self.volume);
        for sample in out.iter_mut().flatten() {
            *sample = (*sample * volume).clamp(-1.0, 1.0);
        }
        events
    }
}

extern "C" fn on_render(
    _: *const c_void, _flags: *mut u32, _time: *const c_void, _bus: u32, _frames: u32, list: *mut BufferList,
) -> i32 {
    let out = unsafe {
        let len = (*list).len as usize / size_of::<[f32; 2]>();
        std::slice::from_raw_parts_mut((*list).data as *mut [f32; 2], len)
    };
    let events = with_mixer(|m| m.mix(out));
    if cocoa::hidden() {
        out.fill([0.0; 2]);
    }
    for event in events {
        sync::set_event(event, true);
    }
    0
}
fn unit() -> Option<Unit> {
    static UNIT: OnceLock<Option<Unit>> = OnceLock::new();
    *UNIT.get_or_init(|| {
        let format = unsafe { stream_format(MIX_FORMAT.as_ptr()) }?;
        new_unit(&format, on_render, std::ptr::null())
    })
}
pub fn has_device() -> bool {
    unit().is_some()
}
/// Must be called without the lock of the mixer: macOS may ask for samples at once.
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _qos = crate::thread::fibers::host_qos();
        if let Some(unit) = unit() {
            unsafe { AudioOutputUnitStart(unit) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(samples: &[i16], rate: u32) -> Voice {
        let memory = Samples::new(samples.len() * 2, 0);
        unsafe { std::ptr::copy_nonoverlapping(samples.as_ptr() as *const u8, memory.at, memory.len) };
        let mut header = [0u8; 18];
        header[0] = 1;
        header[2] = 1;
        header[4..8].copy_from_slice(&rate.to_le_bytes());
        header[14] = 16;
        Voice::new(memory, &unsafe { stream_format(header.as_ptr()) }.unwrap())
    }
    fn mixer(voice: Voice) -> Mixer {
        Mixer { voices: BTreeMap::from([(1, voice)]), last: 1, listener: Listener::new(), volume: 0 }
    }

    #[test]
    fn rates_ends_and_events() {
        let mut v = voice(&[16384, -16384], MIX_RATE / 2);
        v.notes = vec![(2, 7), (AT_STOP, 8)];
        v.play(false);
        let mut m = mixer(v);
        let mut out = [[9.0; 2]; 6];
        assert_eq!(m.mix(&mut out), [7, 8]);
        assert_eq!(out.map(|o| o[0]), [0.5, 0.0, -0.5, -0.25, 0.0, 0.0]);
        assert!(!m.voices[&1].is_playing && m.voices[&1].position == 0.0);
    }
    #[test]
    fn loops_and_sides() {
        let mut v = voice(&[16384, 8192, 0], MIX_RATE);
        v.pan = -10_000;
        v.play(true);
        let mut m = mixer(v);
        let mut out = [[0.0; 2]; 4];
        assert!(m.mix(&mut out).is_empty());
        assert_eq!(out, [[0.5, 0.0], [0.25, 0.0], [0.0, 0.0], [0.5, 0.0]]);
        assert_eq!(m.voices[&1].offset(), 2);
    }
}
