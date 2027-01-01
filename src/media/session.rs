//! The media session, which plays a topology, and its clock.
//!
//! Each track has a thread that decodes it and waits for the time of each sample. Every start
//! at a new position is a new run with new threads; those of older runs notice it and end.
use super::events::Event;
use super::reader::{Reader, Sample};
use super::topology::{Path, Topology};
use super::*;
use crate::kernel32::pool::in_thread;
use crate::thread::Blocking;
use std::sync::{Condvar, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const IMF_MEDIA_SESSION: Guid = guid(0x90377834, 0x21d0, 0x4dee, 0x8214_ba2e3e6c1127);
const IMF_GET_SERVICE: Guid = guid(0xfa993888, 0x4383, 0x415a, 0xa930_dd472a8cf6f7);
const IMF_RATE_CONTROL: Guid = guid(0x88ddcd21, 0x03c3, 0x4275, 0x91ed_55ee3929328f);
const IMF_RATE_SUPPORT: Guid = guid(0x0a9ccdbc, 0xd797, 0x4563, 0x9667_94ec5d79292d);
const IMF_CLOCK: Guid = guid(0x2eb1e945, 0x18b8, 0x4139, 0x9b1a_d5d584818530);
const IMF_PRESENTATION_CLOCK: Guid = guid(0x868ce85c, 0x8ea9, 0x4f55, 0xab82_b009a910a805);

const TOPOLOGY_SET: u32 = 101;
const TOPOLOGIES_CLEARED: u32 = 102;
const STARTED: u32 = 103;
const PAUSED: u32 = 104;
const STOPPED: u32 = 105;
const CLOSED: u32 = 106;
const ENDED: u32 = 107;
const RATE_CHANGED: u32 = 108;
const CAPABILITIES_CHANGED: u32 = 110;
const TOPOLOGY_STATUS: u32 = 111;
const END_OF_PRESENTATION: u32 = 211;

/// CAN_START, SEEK, PAUSE and RATE_FORWARD
const CAPABILITIES: u32 = 1 | 2 | 4 | 0x10;
const SLOWEST: f32 = 0.0;
const FASTEST: f32 = 8.0;

/// The time of the system in units of 100 ns.
pub fn system_time() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    (START.get_or_init(Instant::now).elapsed().as_nanos() / 100) as i64
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Stopped,
    Running,
    Paused,
}
struct State {
    paths: Vec<Path>,
    topology: Option<Ref<Topology>>,
    mode: Mode,
    /// Where the clock was at `since`.
    position: i64,
    since: Instant,
    rate: f32,
    /// The number of the current run.
    run: u64,
    /// Tracks that have not decoded their first sample yet. The clock waits for them.
    opening: usize,
    /// Tracks that have not reached their end.
    playing: usize,
    /// The end of the last sample.
    end: i64,
}
impl State {
    fn time(&self) -> i64 {
        if self.mode != Mode::Running || self.opening > 0 {
            return self.position;
        }
        self.position + (self.since.elapsed().as_nanos() as f64 / 100.0 * f64::from(self.rate)) as i64
    }
    /// Makes the present the start of further calculations.
    fn hold(&mut self) {
        (self.position, self.since) = (self.time(), Instant::now());
    }
}
struct Shared {
    events: Events,
    state: Mutex<State>,
    changed: Condvar,
}
impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    fn send(&self, kind: u32, values: Vec<(Guid, Value)>) {
        self.events.send(Event::new(kind, values));
    }
    /// Waits until the clock gets to `time`. Returns false if the run is over before.
    fn wait_for(&self, run: u64, time: i64) -> bool {
        let _blocking = Blocking::enter();
        let mut state = self.state();
        loop {
            if state.run != run {
                return false;
            }
            let left = time - state.time();
            let running = state.mode == Mode::Running && state.opening == 0 && state.rate > 0.0;
            if left <= 0 && state.opening == 0 {
                return true;
            }
            state = if running {
                let pause = Duration::from_nanos((left as f64 * 100.0 / f64::from(state.rate)) as u64);
                self.changed.wait_timeout(state, pause.max(Duration::from_micros(100))).unwrap().0
            } else {
                self.changed.wait(state).unwrap()
            };
        }
    }
    /// A track has its first sample, or never will. The last one starts the clock.
    fn opened(&self, run: u64) {
        let mut state = self.state();
        if state.run != run {
            return;
        }
        state.opening -= 1;
        if state.opening == 0 {
            state.since = Instant::now();
            self.changed.notify_all();
            drop(state);
            self.send(STARTED, Vec::new());
        }
    }
    /// A track is over. The last one ends the presentation.
    fn finished(&self, run: u64, end: i64) {
        let end = {
            let mut state = self.state();
            if state.run != run {
                return;
            }
            state.end = state.end.max(end);
            state.playing -= 1;
            if state.playing > 0 {
                return;
            }
            state.end
        };
        if !self.wait_for(run, end) {
            return;
        }
        let topology = {
            let mut state = self.state();
            if state.run != run {
                return;
            }
            state.run += 1;
            (state.mode, state.position) = (Mode::Stopped, 0);
            state.topology.clone()
        };
        self.send(END_OF_PRESENTATION, Vec::new());
        const TOPOLOGY_ENDED: u32 = 400;
        self.status(topology, TOPOLOGY_ENDED);
        self.send(ENDED, Vec::new());
    }
    /// Tells about a change of a topology.
    fn status(&self, topology: Option<Ref<Topology>>, status: u32) {
        const MF_EVENT_TOPOLOGY_STATUS: Guid = guid(0x30c5018d, 0x9a53, 0x454b, 0xad9e_6d5f8fa7c43b);
        let values = vec![(MF_EVENT_TOPOLOGY_STATUS, Value::Number(status))];
        self.events.send(Event::with_value(TOPOLOGY_STATUS, values, object_value(topology)));
    }
    /// Ends the current run.
    fn halt(&self) {
        let mut state = self.state();
        state.run += 1;
        (state.mode, state.position, state.opening, state.playing) = (Mode::Stopped, 0, 0, 0);
        self.changed.notify_all();
    }
}
fn object_value(topology: Option<Ref<Topology>>) -> Variant {
    topology.map_or(Variant::default(), |t| Variant { kind: vt::UNKNOWN, data: [t.give(), 0], ..Variant::default() })
}

/// Decodes one track and gives the samples to the program.
fn play(shared: &Shared, path: &Path, run: u64, start: i64) {
    let mut reader = path.movie.read(path.track, path.output, start).map_err(|e| complain(&format!("a movie cannot be played: {e}"))).ok();
    let mut next = || -> Option<Sample> { reader.as_mut().and_then(Reader::next) };
    let mut sample = next();
    shared.opened(run);
    /// How long before its time a sample may come if the program wants that.
    const AHEAD: i64 = 5_000_000;
    let ahead = if path.ignores_clock { AHEAD } else { 0 };
    let mut end = start;
    while let Some(s) = sample {
        if !shared.wait_for(run, s.time - ahead) {
            return;
        }
        end = end.max(s.time + s.duration);
        const ON_PROCESS_SAMPLE: usize = 9;
        unsafe {
            call!(path.callback.0, ON_PROCESS_SAMPLE, &path.major => *const Guid, 0 => u32, s.time => i64, s.duration => i64,
                s.data.as_ptr() => *const u8, s.data.len() as u32 => u32)
        };
        sample = next();
    }
    shared.finished(run, end);
}

// --- The session ---

pub struct Session(Arc<Shared>);
impl HasEvents for Session {
    fn events(&self) -> &Events {
        &self.0.events
    }
}
impl Class for Session {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Session, "IMFMediaSession"; [IMF_MEDIA_SESSION, IMF_MEDIA_EVENT_GENERATOR] {
            (GetEvent::<Session>) (BeginGetEvent::<Session>) (EndGetEvent::<Session>) (QueueEvent::<Session>)
            SetTopology ClearTopologies Start Pause Stop Close ShutdownSession GetClock GetSessionCapabilities GetFullTopology }
            [IMF_GET_SERVICE] { GetService })
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.0.halt();
    }
}
pub unsafe extern "win64" fn MFCreateMediaSession(_attributes: usize, out: *mut usize) -> Hresult {
    let state = State {
        paths: Vec::new(),
        topology: None,
        mode: Mode::Stopped,
        position: 0,
        since: Instant::now(),
        rate: 1.0,
        run: 0,
        opening: 0,
        playing: 0,
        end: 0,
    };
    let shared = Shared { events: Events::default(), state: Mutex::new(state), changed: Condvar::new() };
    Ref::new(Session(Arc::new(shared))).give_to(out);
    S_OK
}
/// Tells the callbacks of the program about the clock. The methods start with those of
/// IMFClockStateSink.
unsafe fn tell(paths: &[Path], method: usize, position: i64) {
    const ON_CLOCK_START: usize = 3;
    for path in paths {
        if method == ON_CLOCK_START {
            call!(path.callback.0, method, system_time() => i64, position => i64);
        } else {
            call!(path.callback.0, method, system_time() => i64);
        }
    }
}
unsafe extern "win64" fn SetTopology(this: This<Session>, flags: u32, topology: This<Topology>) -> Hresult {
    const CLEAR_CURRENT: u32 = 4;
    const ON_SET_PRESENTATION_CLOCK: usize = 8;
    const TOPOLOGY_READY: u32 = 100;
    const MF_EVENT_SESSIONCAPS: Guid = guid(0x7e5ebcd0, 0x11b8, 0x4abe, 0xafad_10f6599a7f42);
    const MF_EVENT_SESSIONCAPS_DELTA: Guid = guid(0x7e5ebcd1, 0x11b8, 0x4abe, 0xafad_10f6599a7f42);
    let shared = &this.0;
    if shared.events.is_shut() {
        return MF_E_SHUTDOWN;
    }
    let topology = topology.get();
    let paths = match &topology {
        Some(t) => match t.paths() {
            Ok(paths) => paths,
            Err(e) => return e,
        },
        None if flags & CLEAR_CURRENT != 0 => Vec::new(),
        None => return E_INVALIDARG,
    };
    shared.halt();
    let clock = Ref::new(Clock(shared.clone()));
    for path in &paths {
        call!(path.callback.0, ON_SET_PRESENTATION_CLOCK, clock.address() => usize);
    }
    let old = {
        let mut state = shared.state();
        (std::mem::replace(&mut state.paths, paths), std::mem::replace(&mut state.topology, topology.clone()))
    };
    drop(old);
    let is_set = topology.is_some();
    shared.events.send(Event::with_value(TOPOLOGY_SET, Vec::new(), object_value(topology.clone())));
    if is_set {
        let values = [MF_EVENT_SESSIONCAPS, MF_EVENT_SESSIONCAPS_DELTA].map(|key| (key, Value::Number(CAPABILITIES)));
        shared.send(CAPABILITIES_CHANGED, values.to_vec());
        shared.status(topology, TOPOLOGY_READY);
    }
    S_OK
}
unsafe extern "win64" fn ClearTopologies(this: This<Session>) -> Hresult {
    this.0.halt();
    let old = {
        let mut state = this.0.state();
        (std::mem::take(&mut state.paths), state.topology.take())
    };
    drop(old);
    this.0.send(TOPOLOGIES_CLEARED, Vec::new());
    S_OK
}
unsafe extern "win64" fn Start(this: This<Session>, _format: *const Guid, position: *const Variant) -> Hresult {
    let shared = this.0.clone();
    if shared.events.is_shut() {
        return MF_E_SHUTDOWN;
    }
    let wanted = match position.as_ref() {
        None => None,
        Some(p) if p.kind == vt::EMPTY => None,
        Some(p) if p.kind == vt::I8 => Some((p.data[0] as i64).max(0)),
        Some(_) => return E_INVALIDARG,
    };
    let (paths, run, start) = {
        let mut state = shared.state();
        if wanted.is_none() && state.mode != Mode::Stopped {
            // Goes on from here. Tracks that are still opening will report the start.
            if state.mode == Mode::Paused {
                (state.mode, state.since) = (Mode::Running, Instant::now());
                shared.changed.notify_all();
            }
            let (paths, position, opening) = (state.paths.clone(), state.position, state.opening);
            drop(state);
            const ON_CLOCK_RESTART: usize = 6;
            tell(&paths, ON_CLOCK_RESTART, position);
            if opening == 0 {
                shared.send(STARTED, Vec::new());
            }
            return S_OK;
        }
        let start = wanted.unwrap_or(0);
        state.run += 1;
        (state.mode, state.position, state.since, state.end) = (Mode::Running, start, Instant::now(), start);
        (state.opening, state.playing) = (state.paths.len(), state.paths.len());
        shared.changed.notify_all();
        (state.paths.clone(), state.run, start)
    };
    const ON_CLOCK_START: usize = 3;
    tell(&paths, ON_CLOCK_START, start);
    if paths.is_empty() {
        shared.send(STARTED, Vec::new());
    }
    for path in paths {
        let shared = shared.clone();
        in_thread(move || play(&shared, &path, run, start));
    }
    S_OK
}
unsafe extern "win64" fn Pause(this: This<Session>) -> Hresult {
    let paths = {
        let mut state = this.0.state();
        if state.mode == Mode::Stopped {
            return MF_E_INVALIDREQUEST;
        }
        state.hold();
        state.mode = Mode::Paused;
        this.0.changed.notify_all();
        state.paths.clone()
    };
    const ON_CLOCK_PAUSE: usize = 5;
    tell(&paths, ON_CLOCK_PAUSE, 0);
    this.0.send(PAUSED, Vec::new());
    S_OK
}
unsafe extern "win64" fn Stop(this: This<Session>) -> Hresult {
    this.0.halt();
    let paths = this.0.state().paths.clone();
    const ON_CLOCK_STOP: usize = 4;
    tell(&paths, ON_CLOCK_STOP, 0);
    this.0.send(STOPPED, Vec::new());
    S_OK
}
unsafe extern "win64" fn Close(this: This<Session>) -> Hresult {
    this.0.halt();
    this.0.send(CLOSED, Vec::new());
    S_OK
}
unsafe extern "win64" fn ShutdownSession(this: This<Session>) -> Hresult {
    const ON_SHUTDOWN: usize = 10;
    if this.0.events.is_shut() {
        return MF_E_SHUTDOWN;
    }
    this.0.halt();
    this.0.events.shut();
    let (paths, topology) = {
        let mut state = this.0.state();
        (std::mem::take(&mut state.paths), state.topology.take())
    };
    for path in &paths {
        call!(path.callback.0, ON_SHUTDOWN);
    }
    drop(topology);
    S_OK
}
unsafe extern "win64" fn GetClock(this: This<Session>, out: *mut usize) -> Hresult {
    Ref::new(Clock(this.0.clone())).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetSessionCapabilities(_this: This<Session>, out: *mut u32) -> Hresult {
    *out = CAPABILITIES;
    S_OK
}
unsafe extern "win64" fn GetFullTopology(this: This<Session>, _flags: u32, id: u64, out: *mut usize) -> Hresult {
    let Some(topology) = this.0.state().topology.clone() else { return MF_E_NOT_FOUND };
    if id != 0 && id != topology.id {
        return MF_E_NOT_FOUND;
    }
    topology.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetService(this: This<Session>, service: *const Guid, id: *const Guid, out: *mut usize) -> Hresult {
    const MF_RATE_CONTROL_SERVICE: Guid = guid(0x866fa297, 0xb802, 0x4bf8, 0x9dc9_5e3b6a9f53c9);
    *out = 0;
    if *service != MF_RATE_CONTROL_SERVICE {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    let rate = Ref::new(Rate(this.0.clone()));
    query(from_address::<Rate>(rate.address()), id, out)
}

// --- Its rate ---

struct Rate(Arc<Shared>);
impl Class for Rate {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Rate, "IMFRateControl"; [IMF_RATE_CONTROL] { SetRate GetRate }
            [IMF_RATE_SUPPORT] { GetSlowestRate GetFastestRate IsRateSupported })
    }
}
unsafe extern "win64" fn SetRate(this: This<Rate>, _thin: Bool, rate: f32) -> Hresult {
    if !(SLOWEST..=FASTEST).contains(&rate) {
        return MF_E_UNSUPPORTED_RATE;
    }
    let paths = {
        let mut state = this.0.state();
        state.hold();
        state.rate = rate;
        this.0.changed.notify_all();
        state.paths.clone()
    };
    const ON_CLOCK_SET_RATE: usize = 7;
    for path in &paths {
        call!(path.callback.0, ON_CLOCK_SET_RATE, system_time() => i64, rate => f32);
    }
    let value = Variant { kind: vt::R4, data: [rate.to_bits() as usize, 0], ..Variant::default() };
    this.0.events.send(Event::with_value(RATE_CHANGED, Vec::new(), value));
    S_OK
}
unsafe extern "win64" fn GetRate(this: This<Rate>, thin: *mut Bool, rate: *mut f32) -> Hresult {
    if !thin.is_null() {
        *thin = 0;
    }
    if !rate.is_null() {
        *rate = this.0.state().rate;
    }
    S_OK
}
/// Playing backwards is not possible.
unsafe fn limit(direction: u32, value: f32, out: *mut f32) -> Hresult {
    const MF_E_REVERSE_UNSUPPORTED: Hresult = 0xc00d_36d2;
    if direction != 0 {
        return MF_E_REVERSE_UNSUPPORTED;
    }
    *out = value;
    S_OK
}
unsafe extern "win64" fn GetSlowestRate(_this: This<Rate>, direction: u32, _thin: Bool, out: *mut f32) -> Hresult {
    limit(direction, SLOWEST, out)
}
unsafe extern "win64" fn GetFastestRate(_this: This<Rate>, direction: u32, _thin: Bool, out: *mut f32) -> Hresult {
    limit(direction, FASTEST, out)
}
unsafe extern "win64" fn IsRateSupported(_this: This<Rate>, _thin: Bool, rate: f32, nearest: *mut f32) -> Hresult {
    if !nearest.is_null() {
        *nearest = rate.clamp(SLOWEST, FASTEST);
    }
    if (SLOWEST..=FASTEST).contains(&rate) { S_OK } else { MF_E_UNSUPPORTED_RATE }
}

// --- Its clock ---

struct Clock(Arc<Shared>);
impl Class for Clock {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Clock, "IMFPresentationClock"; [IMF_PRESENTATION_CLOCK, IMF_CLOCK] {
            GetClockCharacteristics GetCorrelatedTime GetContinuityKey GetClockState GetProperties
            "SetTimeSource" "GetTimeSource" GetTime "AddClockStateSink" "RemoveClockStateSink" "Start" "Stop" "Pause" })
    }
}
unsafe extern "win64" fn GetClockCharacteristics(_this: This<Clock>, out: *mut u32) -> Hresult {
    const FREQUENCY_10MHZ: u32 = 2;
    const IS_SYSTEM_CLOCK: u32 = 8;
    *out = FREQUENCY_10MHZ | IS_SYSTEM_CLOCK;
    S_OK
}
unsafe extern "win64" fn GetTime(this: This<Clock>, out: *mut i64) -> Hresult {
    const MF_E_CLOCK_NO_TIME_SOURCE: Hresult = 0xc00d_9c41;
    let state = this.0.state();
    *out = state.time();
    if state.topology.is_some() { S_OK } else { MF_E_CLOCK_NO_TIME_SOURCE }
}
unsafe extern "win64" fn GetCorrelatedTime(this: This<Clock>, _reserved: u32, time: *mut i64, system: *mut i64) -> Hresult {
    if !system.is_null() {
        *system = system_time();
    }
    GetTime(this, time)
}
unsafe extern "win64" fn GetContinuityKey(_this: This<Clock>, out: *mut u32) -> Hresult {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn GetClockState(this: This<Clock>, _reserved: u32, out: *mut u32) -> Hresult {
    *out = match this.0.state().mode {
        Mode::Running => 1,
        Mode::Stopped => 2,
        Mode::Paused => 3,
    };
    S_OK
}
/// MFCLOCK_PROPERTIES
#[repr(C)]
struct Properties {
    correlation: u64,
    id: Guid,
    flags: u32,
    frequency: u64,
    tolerance: u32,
    jitter: u32,
}
narrow::same!(Properties);
unsafe extern "win64" fn GetProperties(_this: This<Clock>, out: *mut Properties) -> Hresult {
    out.write(Properties { correlation: 0, id: [0; 16], flags: 0, frequency: 10_000_000, tolerance: 0, jitter: 10_000 });
    S_OK
}
