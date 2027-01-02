//! Work for threads that the program does not start itself: completion ports, timers, waiting in
//! the background, and single pieces of work. Each timer and each wait has a thread of its own.
use super::{fail, Bool, ERROR_INVALID_HANDLE, ERROR_NOT_ENOUGH_MEMORY, INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::sync::{self, objects, Kind, Object, INFINITE, WAIT_TIMEOUT};
use crate::thread;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

api! {
    CreateIoCompletionPort GetQueuedCompletionStatus GetQueuedCompletionStatusEx PostQueuedCompletionStatus
    SetFileCompletionNotificationModes
    CreateTimerQueue DeleteTimerQueue DeleteTimerQueueEx CreateTimerQueueTimer ChangeTimerQueueTimer DeleteTimerQueueTimer
    RegisterWaitForSingleObject UnregisterWait UnregisterWaitEx QueueUserWorkItem QueueUserAPC timeSetEvent timeKillEvent
}

pub const ERROR_IO_PENDING: u32 = 997;

/// Runs a function in a new thread of the program.
pub fn in_thread(f: impl FnOnce() + 'static) -> bool {
    type Work = Box<dyn FnOnce()>;
    unsafe extern "win64" fn start(work: usize) -> u32 {
        Box::from_raw(work as *mut Work)();
        0
    }
    let work = Box::into_raw(Box::new(Box::new(f) as Work));
    match thread::spawn(0, start, work as usize, 0) {
        Some((handle, _)) => sync::close(handle),
        None => {
            drop(unsafe { Box::from_raw(work) });
            fail(ERROR_NOT_ENOUGH_MEMORY, false)
        }
    }
}

// --- Completion ports ---

/// The number of bytes, the key, the address of the OVERLAPPED, and an error with its status.
type Packet = (u32, usize, usize, (u32, usize));
#[derive(Default)]
struct Port {
    packets: Mutex<VecDeque<Packet>>,
    arrived: Condvar,
}
impl Port {
    fn post(&self, packet: Packet) {
        self.packets.lock().unwrap().push_back(packet);
        self.arrived.notify_one();
    }
    /// Waits for at least one packet and takes up to `most`.
    fn take(&self, most: usize, ms: u32) -> Vec<Packet> {
        let deadline = sync::deadline(ms);
        let _blocking = thread::Blocking::enter();
        let mut packets = self.packets.lock().unwrap();
        while packets.is_empty() {
            packets = match deadline {
                None => self.arrived.wait(packets).unwrap(),
                Some(end) => {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    self.arrived.wait_timeout(packets, left).unwrap().0
                }
            };
        }
        let n = packets.len().min(most);
        packets.drain(..n).collect()
    }
}
/// The port and the key of each file that has one.
static FILES: Mutex<Option<HashMap<Handle, (Arc<Port>, usize)>>> = Mutex::new(None);

/// Reports that reading or writing a file is done, and tells whether the file has a port for that.
pub fn completed(file: Handle, count: u32, overlapped: usize) -> bool {
    let files = FILES.lock().unwrap();
    let Some((port, key)) = files.as_ref().and_then(|all| all.get(&file)) else { return false };
    port.post((count, *key, overlapped, (0, 0)));
    true
}
/// The same for a socket, whose operations can also fail in the background.
pub fn socket_completed(socket: Handle, count: u32, overlapped: usize, error: u32, status: usize) {
    if let Some((port, key)) = FILES.lock().unwrap().as_ref().and_then(|all| all.get(&socket)) {
        port.post((count, *key, overlapped, (error, status)));
    }
}
pub fn file_closed(file: Handle) {
    if let Some(all) = FILES.lock().unwrap().as_mut() {
        all.remove(&file);
    }
}

unsafe extern "win64" fn CreateIoCompletionPort(file: Handle, existing: Handle, key: usize, _threads: u32) -> Handle {
    let (port, handle) = if existing == 0 {
        let port = Arc::new(Port::default());
        (port.clone(), sync::create(None, Kind::Other(port)))
    } else {
        let Some(port) = sync::other::<Port>(existing) else { return fail(ERROR_INVALID_HANDLE, 0) };
        (port, existing)
    };
    if file != INVALID_HANDLE {
        FILES.lock().unwrap().get_or_insert_default().insert(file, (port, key));
    }
    handle
}
unsafe extern "win64" fn PostQueuedCompletionStatus(port: Handle, count: u32, key: usize, overlapped: usize) -> Bool {
    let Some(port) = sync::other::<Port>(port) else { return fail(ERROR_INVALID_HANDLE, 0) };
    port.post((count, key, overlapped, (0, 0)));
    1
}
unsafe extern "win64" fn GetQueuedCompletionStatus(
    port: Handle, count: *mut u32, key: *mut usize, overlapped: *mut usize, ms: u32,
) -> Bool {
    *overlapped = 0;
    let Some(port) = sync::other::<Port>(port) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(packet) = port.take(1, ms).pop() else { return fail(WAIT_TIMEOUT, 0) };
    let error;
    (*count, *key, *overlapped, (error, _)) = packet;
    if error == 0 { 1 } else { fail(error, 0) }
}
unsafe extern "win64" fn GetQueuedCompletionStatusEx(
    port: Handle, out: narrow::List<[usize; 4]>, room: u32, taken: *mut u32, ms: u32, _alertable: Bool,
) -> Bool {
    *taken = 0;
    let Some(port) = sync::other::<Port>(port) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let packets = port.take(room as usize, ms);
    if packets.is_empty() {
        return fail(WAIT_TIMEOUT, 0);
    }
    for (i, (count, key, overlapped, (_, status))) in packets.iter().enumerate() {
        out.set(i, [*key, *overlapped, *status, *count as usize]);
    }
    *taken = packets.len() as u32;
    1
}
/// The modes concern operations that succeed at once. Files with a port have none.
unsafe extern "win64" fn SetFileCompletionNotificationModes(file: Handle, modes: u8) -> Bool {
    const SKIP_PORT_ON_SUCCESS: u8 = 1;
    if let Ok(socket) = crate::net::socket::get(file) {
        socket.state().skips_port |= modes & SKIP_PORT_ON_SUCCESS != 0;
    }
    1
}

// --- Timers and waits ---

type Callback = unsafe extern "win64" fn(usize, u8);

/// Something that goes on in a thread until it is cancelled.
struct Task {
    cancel: Arc<Object>,
    ended: Arc<Object>,
    /// For timers: when to run next, and the time between two runs in milliseconds.
    schedule: Mutex<(u32, u32)>,
    changed: Arc<Object>,
}
fn event() -> Arc<Object> {
    Object::new(Kind::Event { manual: true, set: false })
}
fn signal(object: &Arc<Object>, value: bool) {
    let objects = objects();
    if let Kind::Event { set, .. } = &mut *object.kind() {
        *set = value;
    }
    sync::wake(objects, object);
}
impl Task {
    fn new(schedule: (u32, u32)) -> Arc<Task> {
        Arc::new(Task { cancel: event(), ended: event(), schedule: Mutex::new(schedule), changed: event() })
    }
    /// `wait` is INVALID_HANDLE to wait until the task has ended, or an event to signal then, or 0.
    fn stop(&self, wait: Handle) -> Bool {
        signal(&self.cancel, true);
        if wait == INVALID_HANDLE {
            sync::wait(vec![self.ended.clone()], false, INFINITE);
            return 1;
        }
        if wait != 0 {
            sync::set_event(wait, true);
        }
        fail(ERROR_IO_PENDING, 0)
    }
}

unsafe extern "win64" fn CreateTimerQueue() -> Handle {
    sync::create(None, Kind::Other(Arc::new(())))
}
/// Timers go on until they are deleted themselves.
unsafe extern "win64" fn DeleteTimerQueueEx(queue: Handle, _wait: Handle) -> Bool {
    sync::close(queue) as Bool
}
unsafe extern "win64" fn DeleteTimerQueue(queue: Handle) -> Bool {
    sync::close(queue) as Bool
}
unsafe extern "win64" fn CreateTimerQueueTimer(
    out: *mut Handle, _queue: Handle, f: Callback, argument: usize, due: u32, period: u32, _flags: u32,
) -> Bool {
    let task = Task::new((due, period));
    let own = task.clone();
    let started = in_thread(move || {
        loop {
            let (due, period) = *own.schedule.lock().unwrap();
            match sync::wait(vec![own.cancel.clone(), own.changed.clone()], false, due) {
                0 => break,
                1 => {
                    signal(&own.changed, false);
                    continue;
                }
                _ => {}
            }
            // A period of 0 means only once. A new schedule may come later.
            own.schedule.lock().unwrap().0 = if period == 0 { INFINITE } else { period };
            f(argument, 1);
        }
        signal(&own.ended, true);
    });
    if started {
        *out = sync::create(None, Kind::Other(task));
    }
    started as Bool
}
unsafe extern "win64" fn ChangeTimerQueueTimer(_queue: Handle, timer: Handle, due: u32, period: u32) -> Bool {
    let Some(task) = sync::other::<Task>(timer) else { return fail(ERROR_INVALID_HANDLE, 0) };
    *task.schedule.lock().unwrap() = (due, period);
    signal(&task.changed, true);
    1
}
unsafe extern "win64" fn DeleteTimerQueueTimer(_queue: Handle, timer: Handle, wait: Handle) -> Bool {
    let Some(task) = sync::other::<Task>(timer) else { return fail(ERROR_INVALID_HANDLE, 0) };
    sync::close(timer);
    task.stop(wait)
}

/// The timers of winmm, by their numbers.
static MEDIA_TIMERS: Mutex<Option<HashMap<u32, Arc<Task>>>> = Mutex::new(None);
type MediaCallback = unsafe extern "win64" fn(u32, u32, usize, usize, usize);
/// Calls a function or changes an event after some time, once or again and again. Returns 0 if it fails.
unsafe extern "win64" fn timeSetEvent(delay: u32, _precision: u32, target: usize, argument: usize, flags: u32) -> u32 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    const PERIODIC: u32 = 1;
    const SET_EVENT: u32 = 0x10;
    const PULSE_EVENT: u32 = 0x20;
    if target == 0 || delay == 0 && flags & PERIODIC != 0 {
        return 0;
    }
    let id = LAST.fetch_add(1, Relaxed) + 1;
    let task = Task::new((delay, 0));
    MEDIA_TIMERS.lock().unwrap().get_or_insert_default().insert(id, task.clone());
    let started = in_thread(move || {
        // From the start and not from the last time, so that delays do not add up.
        let start = Instant::now();
        for turn in 1.. {
            let due = Duration::from_millis(u64::from(delay) * turn).saturating_sub(start.elapsed());
            if sync::wait(vec![task.cancel.clone()], false, due.as_millis() as u32) == 0 {
                break;
            }
            if flags & SET_EVENT != 0 {
                sync::set_event(target, true);
            } else if flags & PULSE_EVENT != 0 {
                sync::pulse_event(target);
            } else {
                narrow::function_at::<MediaCallback>(target)(id, 0, argument, 0, 0);
            }
            if flags & PERIODIC == 0 {
                break;
            }
        }
        if let Some(timers) = &mut *MEDIA_TIMERS.lock().unwrap() {
            timers.remove(&id);
        }
        signal(&task.ended, true);
    });
    if started { id } else { 0 }
}
unsafe extern "win64" fn timeKillEvent(id: u32) -> u32 {
    const MMSYSERR_INVALPARAM: u32 = 11;
    let task = MEDIA_TIMERS.lock().unwrap().as_mut().and_then(|timers| timers.remove(&id));
    let Some(task) = task else { return MMSYSERR_INVALPARAM };
    signal(&task.cancel, true);
    0
}

unsafe extern "win64" fn RegisterWaitForSingleObject(
    out: *mut Handle, object: Handle, f: Callback, argument: usize, ms: u32, flags: u32,
) -> Bool {
    const ONLY_ONCE: u32 = 8;
    let Some(object) = objects().get(object) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let task = Task::new((ms, 0));
    let own = task.clone();
    let started = in_thread(move || {
        loop {
            let result = sync::wait(vec![own.cancel.clone(), object.clone()], false, ms);
            if result == 0 {
                break;
            }
            f(argument, (result == WAIT_TIMEOUT) as u8);
            if flags & ONLY_ONCE != 0 {
                break;
            }
        }
        signal(&own.ended, true);
    });
    if started {
        *out = sync::create(None, Kind::Other(task));
    }
    started as Bool
}
unsafe extern "win64" fn UnregisterWaitEx(wait: Handle, event: Handle) -> Bool {
    let Some(task) = sync::other::<Task>(wait) else { return fail(ERROR_INVALID_HANDLE, 0) };
    sync::close(wait);
    task.stop(event)
}
unsafe extern "win64" fn UnregisterWait(wait: Handle) -> Bool {
    UnregisterWaitEx(wait, 0)
}

unsafe extern "win64" fn QueueUserWorkItem(f: unsafe extern "win64" fn(usize) -> u32, argument: usize, _flags: u32) -> Bool {
    in_thread(move || {
        f(argument);
    }) as Bool
}
/// The thread makes the call when it waits in an alertable way.
unsafe extern "win64" fn QueueUserAPC(f: unsafe extern "win64" fn(usize), thread: Handle, argument: usize) -> u32 {
    const STILL_ACTIVE: u32 = 259;
    const ERROR_GEN_FAILURE: u32 = 31;
    let mut code = 0;
    if thread::GetExitCodeThread(thread, &mut code) == 0 {
        return 0;
    }
    if code != STILL_ACTIVE {
        return fail(ERROR_GEN_FAILURE, 0);
    }
    sync::call_in(thread::GetThreadId(thread), (f, argument));
    1
}
