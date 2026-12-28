//! Asynchronous calls: work queues, results and events.
use super::attributes::{with_attributes, HasStore, Store};
use super::*;
use crate::kernel32::pool::in_thread;
use crate::thread::Blocking;
use std::collections::VecDeque;
use std::sync::Condvar;

const IMF_ASYNC_RESULT: Guid = guid(0xac6b7889, 0x0740, 0x4d51, 0x8619_905994a55cc6);
const IMF_MEDIA_EVENT: Guid = guid(0xdf598932, 0xf10c, 0x4e39, 0xbba2_c308f101daa3);
pub const IMF_MEDIA_EVENT_GENERATOR: Guid = guid(0x2cd0bd52, 0xbcd5, 0x4b89, 0xb62c_eadc0c031e7d);
const IMF_MEDIA_EVENT_QUEUE: Guid = guid(0x36f846fc, 0x2256, 0x48b6, 0xb58e_e2b638316581);
const OWN_RESULT: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e10);

// --- Results ---

pub struct AsyncResult {
    object: Option<Unknown>,
    callback: Option<Unknown>,
    state: Option<Unknown>,
    status: Mutex<Hresult>,
    /// What EndGetEvent will return.
    event: Mutex<Option<Ref<Event>>>,
}
impl AsyncResult {
    pub unsafe fn new(object: usize, callback: usize, state: usize) -> Ref<AsyncResult> {
        Ref::new(AsyncResult {
            object: Unknown::new(object),
            callback: Unknown::new(callback),
            state: Unknown::new(state),
            status: Mutex::new(S_OK),
            event: Mutex::new(None),
        })
    }
    pub fn object_address(&self) -> usize {
        self.object.as_ref().map_or(0, |o| o.0)
    }
}
impl Class for AsyncResult {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(AsyncResult, "IMFAsyncResult"; [IMF_ASYNC_RESULT, OWN_RESULT] {
            GetState GetStatus SetStatus GetObject GetStateNoAddRef })
    }
}
unsafe extern "win64" fn GetState(this: This<AsyncResult>, out: *mut usize) -> Hresult {
    *out = this.state.as_ref().map_or(0, |s| give_unknown(s));
    if *out == 0 { E_POINTER } else { S_OK }
}
unsafe extern "win64" fn GetStatus(this: This<AsyncResult>) -> Hresult {
    *this.status.lock().unwrap()
}
unsafe extern "win64" fn SetStatus(this: This<AsyncResult>, status: Hresult) -> Hresult {
    *this.status.lock().unwrap() = status;
    S_OK
}
unsafe extern "win64" fn GetObject(this: This<AsyncResult>, out: *mut usize) -> Hresult {
    *out = this.object.as_ref().map_or(0, |s| give_unknown(s));
    if *out == 0 { E_POINTER } else { S_OK }
}
unsafe extern "win64" fn GetStateNoAddRef(this: This<AsyncResult>) -> usize {
    this.state.as_ref().map_or(0, |s| s.0)
}
pub unsafe fn own_result(address: usize) -> Option<Ref<AsyncResult>> {
    own(address, &OWN_RESULT)
}

// --- Work queues ---

struct Work {
    waiting: VecDeque<Ref<AsyncResult>>,
    idle: usize,
}
static WORK: (Mutex<Work>, Condvar) = (Mutex::new(Work { waiting: VecDeque::new(), idle: 0 }), Condvar::new());

/// Calls the callback of a result in another thread. A callback may block, so there is always a
/// thread for each one.
pub fn invoke(result: Ref<AsyncResult>) {
    let mut work = WORK.0.lock().unwrap();
    work.waiting.push_back(result);
    if work.idle >= work.waiting.len() {
        WORK.1.notify_one();
        return;
    }
    drop(work);
    in_thread(|| loop {
        let result = {
            let _blocking = Blocking::enter();
            let mut work = WORK.0.lock().unwrap();
            work.idle += 1;
            while work.waiting.is_empty() {
                work = WORK.1.wait(work).unwrap();
            }
            work.idle -= 1;
            work.waiting.pop_front().unwrap()
        };
        const INVOKE: usize = 4;
        if let Some(callback) = &result.callback {
            unsafe { call!(callback.0, INVOKE, result.address() => usize) };
        }
    });
}

// --- Events ---

pub struct Event {
    store: Store,
    kind: u32,
    extended: Guid,
    status: Hresult,
    value: Variant,
}
impl Event {
    pub fn new(kind: u32, values: Vec<(Guid, Value)>) -> Ref<Event> {
        Event::with_value(kind, values, Variant::default())
    }
    pub fn with_value(kind: u32, values: Vec<(Guid, Value)>, value: Variant) -> Ref<Event> {
        Ref::new(Event { store: Store::with(values), kind, extended: [0; 16], status: S_OK, value })
    }
    unsafe fn from_program(kind: u32, extended: *const Guid, status: Hresult, value: *const Variant) -> Ref<Event> {
        let mut copy = Variant::default();
        if !value.is_null() {
            crate::ole32::copy(&mut copy as *mut Variant as *mut _, value as *const _);
        }
        let extended = if extended.is_null() { [0; 16] } else { *extended };
        Ref::new(Event { store: Store::default(), kind, extended, status, value: copy })
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        unsafe { crate::ole32::clear(&mut self.value as *mut Variant as *mut _) };
    }
}
impl HasStore for Event {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for Event {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(Event, "IMFMediaEvent"; [IMF_MEDIA_EVENT] { GetType GetExtendedType GetEventStatus GetValue })
    }
}
unsafe extern "win64" fn GetType(this: This<Event>, out: *mut u32) -> Hresult {
    *out = this.kind;
    S_OK
}
unsafe extern "win64" fn GetExtendedType(this: This<Event>, out: *mut Guid) -> Hresult {
    *out = this.extended;
    S_OK
}
unsafe extern "win64" fn GetEventStatus(this: This<Event>, out: *mut Hresult) -> Hresult {
    *out = this.status;
    S_OK
}
unsafe extern "win64" fn GetValue(this: This<Event>, out: *mut Variant) -> Hresult {
    crate::ole32::copy(out as *mut _, &this.value as *const Variant as *const _)
}

#[derive(Default)]
struct Pending {
    events: VecDeque<Ref<Event>>,
    waiting: Option<Ref<AsyncResult>>,
    is_shut: bool,
}
/// The events of an object, until the program asks for them.
#[derive(Default)]
pub struct Events(Mutex<Pending>, Condvar);
impl Events {
    pub fn send(&self, event: Ref<Event>) -> Hresult {
        let mut pending = self.0.lock().unwrap();
        if pending.is_shut {
            return MF_E_SHUTDOWN;
        }
        if let Some(result) = pending.waiting.take() {
            drop(pending);
            *result.event.lock().unwrap() = Some(event);
            invoke(result);
        } else {
            pending.events.push_back(event);
            self.1.notify_one();
        }
        S_OK
    }
    /// Ends it. A callback that still waits is not called any more, since the program may let go
    /// of everything right after this.
    pub fn shut(&self) {
        let mut pending = self.0.lock().unwrap();
        pending.is_shut = true;
        let old = (std::mem::take(&mut pending.events), pending.waiting.take());
        self.1.notify_all();
        drop(pending);
        drop(old); // may call the program
    }
    pub fn is_shut(&self) -> bool {
        self.0.lock().unwrap().is_shut
    }
}

pub trait HasEvents: Class {
    fn events(&self) -> &Events;
}
pub unsafe extern "win64" fn GetEvent<T: HasEvents>(this: This<T>, flags: u32, out: *mut usize) -> Hresult {
    const NO_WAIT: u32 = 1;
    let object = this.object();
    let events = object.events();
    let _blocking = Blocking::enter();
    let mut pending = events.0.lock().unwrap();
    loop {
        if pending.is_shut {
            return MF_E_SHUTDOWN;
        }
        if pending.waiting.is_some() {
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        if let Some(event) = pending.events.pop_front() {
            event.give_to(out);
            return S_OK;
        }
        if flags & NO_WAIT != 0 {
            return MF_E_NO_EVENTS_AVAILABLE;
        }
        pending = events.1.wait(pending).unwrap();
    }
}
pub unsafe extern "win64" fn BeginGetEvent<T: HasEvents>(this: This<T>, callback: usize, state: usize) -> Hresult {
    if callback == 0 {
        return E_POINTER;
    }
    let result = AsyncResult::new(0, callback, state);
    let mut pending = this.events().0.lock().unwrap();
    if pending.is_shut {
        return MF_E_SHUTDOWN;
    }
    if pending.waiting.is_some() {
        return MF_E_MULTIPLE_SUBSCRIBERS;
    }
    match pending.events.pop_front() {
        Some(event) => {
            drop(pending);
            *result.event.lock().unwrap() = Some(event);
            invoke(result);
        }
        None => pending.waiting = Some(result),
    }
    S_OK
}
pub unsafe extern "win64" fn EndGetEvent<T: HasEvents>(this: This<T>, result: usize, out: *mut usize) -> Hresult {
    *out = 0;
    let Some(result) = own_result(result) else { return E_INVALIDARG };
    let event = result.event.lock().unwrap().take();
    match event {
        Some(event) => event.give_to(out),
        None if this.events().is_shut() => return MF_E_SHUTDOWN,
        None => return E_FAIL,
    }
    S_OK
}
pub unsafe extern "win64" fn QueueEvent<T: HasEvents>(
    this: This<T>, kind: u32, extended: *const Guid, status: Hresult, value: *const Variant,
) -> Hresult {
    this.events().send(Event::from_program(kind, extended, status, value))
}

/// For programs that have events of their own.
#[derive(Default)]
pub struct EventQueue(Events);
impl HasEvents for EventQueue {
    fn events(&self) -> &Events {
        &self.0
    }
}
impl Class for EventQueue {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(EventQueue, "IMFMediaEventQueue"; [IMF_MEDIA_EVENT_QUEUE] {
            (GetEvent::<EventQueue>) (BeginGetEvent::<EventQueue>) (EndGetEvent::<EventQueue>) QueueOwnEvent
            (QueueEvent::<EventQueue>) QueueEventParamUnk Shutdown })
    }
}
unsafe extern "win64" fn QueueOwnEvent(this: This<EventQueue>, event: This<Event>) -> Hresult {
    event.get().map_or(E_INVALIDARG, |event| this.0.send(event))
}
unsafe extern "win64" fn QueueEventParamUnk(
    this: This<EventQueue>, kind: u32, extended: *const Guid, status: Hresult, object: usize,
) -> Hresult {
    let value = Variant { kind: vt::UNKNOWN, data: [object, 0], ..Variant::default() };
    this.0.send(Event::from_program(kind, extended, status, &value))
}
unsafe extern "win64" fn Shutdown(this: This<EventQueue>) -> Hresult {
    this.0.shut();
    S_OK
}
