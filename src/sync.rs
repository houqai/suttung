//! Kernel objects (events, mutexes, semaphores, threads) and waiting for them.
//!
//! One lock guards all objects. This makes waiting for several objects at once
//! atomic, as Windows requires. Each waiting thread has its own condition variable,
//! so a signal wakes only the threads that wait for that object.
#![allow(non_snake_case)]
use crate::kernel32::{fail, file_time, str_a, str_w, Bool};
use crate::modules::{api, Handle};
use crate::thread::{self, Control};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_NOT_OWNER: u32 = 288;
const ERROR_TOO_MANY_POSTS: u32 = 298;

pub const INFINITE: u32 = u32::MAX;
const WAIT_ABANDONED: u32 = 0x80;
pub const WAIT_IO_COMPLETION: u32 = 0xc0;
pub const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = u32::MAX;

pub const CURRENT_PROCESS: Handle = -1isize as usize;
pub const CURRENT_THREAD: Handle = -2isize as usize;
/// File handles are small, so these never collide with them.
const FIRST_HANDLE: Handle = 0x1000_0000;

api! {
    CreateEventA CreateEventW OpenEventA OpenEventW SetEvent ResetEvent PulseEvent
    CreateMutexA CreateMutexW OpenMutexA OpenMutexW ReleaseMutex
    CreateSemaphoreA CreateSemaphoreW OpenSemaphoreA OpenSemaphoreW ReleaseSemaphore
    WaitForSingleObject WaitForSingleObjectEx WaitForMultipleObjects WaitForMultipleObjectsEx
    CreateEventExA CreateEventExW CreateMutexExW CreateSemaphoreExW SignalObjectAndWait
    CreateWaitableTimerA CreateWaitableTimerW CreateWaitableTimerExW SetWaitableTimer CancelWaitableTimer
    DuplicateHandle GetCurrentProcess GetCurrentThread
}

pub enum Kind {
    Event { manual: bool, set: bool },
    Mutex { owner: u32, count: u32, abandoned: bool },
    Semaphore { count: i32, max: i32 },
    Thread { id: u32, exit_code: Option<u32>, control: Arc<Control> },
    Child { id: u32, exit_code: Option<u32> },
    Memory { low: bool },
    Timer { manual: bool, due: Option<Instant>, period: Duration },
    /// Something that belongs to another part, and that is never ready.
    Other(Arc<dyn Any + Send + Sync>),
}

/// The state is only touched while `Objects` is locked, so the inner lock is never contended.
pub struct Object(Mutex<Kind>);

impl Object {
    pub fn new(kind: Kind) -> Arc<Object> {
        Arc::new(Object(Mutex::new(kind)))
    }
    pub fn kind(&self) -> MutexGuard<'_, Kind> {
        self.0.lock().unwrap()
    }
    fn is_ready(&self, thread: u32) -> bool {
        match *self.kind() {
            Kind::Event { set, .. } => set,
            Kind::Memory { low } => crate::kernel32::system::low_memory() == low,
            Kind::Mutex { owner, .. } => owner == 0 || owner == thread,
            Kind::Semaphore { count, .. } => count > 0,
            Kind::Thread { exit_code, .. } | Kind::Child { exit_code, .. } => exit_code.is_some(),
            Kind::Timer { due, .. } => due.is_some_and(|due| due <= Instant::now()),
            Kind::Other(_) => false,
        }
    }
    /// When the object becomes ready by itself.
    fn due(&self) -> Option<Instant> {
        match *self.kind() {
            Kind::Timer { due, .. } => due,
            Kind::Memory { .. } => Some(Instant::now() + Duration::from_millis(250)),
            _ => None,
        }
    }
    /// Takes a ready object. Returns true if it is a mutex whose owner has died.
    fn acquire(&self, thread: u32) -> bool {
        match &mut *self.kind() {
            Kind::Event { manual, set } => *set = *manual,
            Kind::Mutex { owner, count, abandoned } => {
                *owner = thread;
                *count += 1;
                return std::mem::take(abandoned);
            }
            Kind::Semaphore { count, .. } => *count -= 1,
            // A timer that resets itself starts again, or stops.
            Kind::Timer { manual: false, due, period } => {
                *due = (!period.is_zero()).then(|| Instant::now() + *period);
            }
            Kind::Timer { .. } | Kind::Thread { .. } | Kind::Child { .. } | Kind::Memory { .. } | Kind::Other(_) => {}
        }
        false
    }
}

struct Waiter {
    objects: Vec<Arc<Object>>,
    /// The thread that waits, if calls from `call_in` may interrupt it.
    alertable: Option<u32>,
    wake: Arc<Condvar>,
    /// Set to the place of an event that was ready for a moment only. See `pulse_event`.
    pulsed: Option<usize>,
    needs_all: bool,
}
/// A function of the program and its argument.
type Call = (unsafe extern "win64" fn(usize), usize);

#[derive(Default)]
pub struct Objects {
    handles: HashMap<Handle, Arc<Object>>,
    names: HashMap<String, Weak<Object>>,
    created: usize,
    waiters: Vec<Waiter>,
    /// Asynchronous calls that threads will make in their next alertable wait.
    calls: HashMap<u32, VecDeque<Call>>,
}
static OBJECTS: LazyLock<Mutex<Objects>> = LazyLock::new(Mutex::default);

pub fn objects() -> MutexGuard<'static, Objects> {
    OBJECTS.lock().unwrap()
}

impl Objects {
    pub fn add(&mut self, object: Arc<Object>) -> Handle {
        let handle = FIRST_HANDLE + self.created * 4;
        self.created += 1;
        self.handles.insert(handle, object);
        handle
    }
    pub fn get(&self, handle: Handle) -> Option<Arc<Object>> {
        match handle {
            CURRENT_THREAD => thread::current_object(),
            // Never ready, since it only ends together with the waiting thread.
            CURRENT_PROCESS => Some(Object::new(Kind::Event { manual: true, set: false })),
            // Windows ignores the lowest two bits.
            _ => self.handles.get(&(handle & !3)).cloned(),
        }
    }
    /// For a thread that ends.
    pub fn forget_calls(&mut self, thread: u32) {
        self.calls.remove(&thread);
    }
    pub fn count(&self) -> usize {
        self.handles.len()
    }
    /// Call after an object may have become ready.
    pub fn wake(&self, object: &Arc<Object>) {
        self.sleepers(object).iter().for_each(|s| s.notify_one());
    }
    /// The threads to wake. That is better done without the lock, since they need it as soon as they are awake.
    fn sleepers(&self, object: &Arc<Object>) -> Vec<Arc<Condvar>> {
        let mut sleepers = Vec::new();
        // How many threads can take it.
        let mut left = match &*object.kind() {
            Kind::Event { manual: false, .. } | Kind::Mutex { .. } => 1,
            Kind::Semaphore { count, .. } => *count as usize,
            _ => usize::MAX,
        };
        for waiter in &self.waiters {
            if left == 0 {
                break;
            }
            if waiter.objects.iter().any(|o| Arc::ptr_eq(o, object)) {
                sleepers.push(waiter.wake.clone());
                // A thread that waits for others too may not take this one.
                left -= (waiter.objects.len() == 1) as usize;
            }
        }
        sleepers
    }
    /// Frees the mutexes of a thread that has ended.
    pub fn abandon_mutexes(&mut self, thread: u32) {
        let held: Vec<_> = self.handles.values().cloned().collect();
        for object in held {
            let released = match &mut *object.kind() {
                Kind::Mutex { owner, count, abandoned } if *owner == thread => {
                    (*owner, *count, *abandoned) = (0, 0, true);
                    true
                }
                _ => false,
            };
            if released {
                self.wake(&object);
            }
        }
    }
}

/// Closes a handle. Returns false if it is not an object of this module.
pub fn close(handle: Handle) -> bool {
    matches!(handle, CURRENT_PROCESS | CURRENT_THREAD) || objects().handles.remove(&(handle & !3)).is_some()
}

/// A deadline for a timeout in milliseconds. None means "wait forever".
pub fn deadline(ms: u32) -> Option<Instant> {
    (ms != INFINITE).then(|| Instant::now() + Duration::from_millis(ms.into()))
}

/// Waits on objects in one of the two Windows modes.
pub fn wait(objects_to_wait: Vec<Arc<Object>>, all: bool, ms: u32) -> u32 {
    wait_for(objects_to_wait, all, ms, false)
}
/// Like `wait`, but asynchronous calls for this thread end it. They are made before this returns
/// WAIT_IO_COMPLETION.
pub fn wait_alertable(objects_to_wait: Vec<Arc<Object>>, all: bool, ms: u32) -> u32 {
    let result = wait_for(objects_to_wait, all, ms, true);
    if result == WAIT_IO_COMPLETION {
        make_calls();
    }
    result
}
/// Makes all asynchronous calls that wait for this thread, also those that come meanwhile.
pub fn make_calls() {
    let thread = thread::current_id();
    let next = || objects().calls.get_mut(&thread)?.pop_front();
    while let Some((f, argument)) = next() {
        unsafe { f(argument) };
    }
    objects().calls.remove(&thread);
}
/// Lets another thread call a function as soon as it waits for that.
pub fn call_in(thread: u32, call: Call) {
    let mut objects = objects();
    objects.calls.entry(thread).or_default().push_back(call);
    objects.waiters.iter().filter(|w| w.alertable == Some(thread)).for_each(|w| w.wake.notify_all());
}
fn wait_for(objects_to_wait: Vec<Arc<Object>>, all: bool, ms: u32, alertable: bool) -> u32 {
    wait_for_found(|_| Some(objects_to_wait), all, ms, alertable).unwrap()
}
/// Looks for the objects and waits for them, with the lock taken only once. None if they are not found.
fn wait_for_found(
    find: impl FnOnce(&Objects) -> Option<Vec<Arc<Object>>>, all: bool, ms: u32, alertable: bool,
) -> Option<u32> {
    let thread = thread::current_id();
    let deadline = deadline(ms);
    // Both are declared before the lock: it is not held while the thread is suspended, or while an object is freed.
    let _blocking = thread::Blocking::enter();
    let list;
    let mut objects = objects();
    list = find(&objects)?;
    let mut wake: Option<Arc<Condvar>> = None;
    let result = loop {
        if all {
            if list.iter().all(|o| o.is_ready(thread)) {
                let abandoned = list.iter().fold(false, |any, o| o.acquire(thread) | any);
                break if abandoned { WAIT_ABANDONED } else { 0 };
            }
        } else if let Some(i) = list.iter().position(|o| o.is_ready(thread)) {
            break i as u32 + if list[i].acquire(thread) { WAIT_ABANDONED } else { 0 };
        }
        if alertable && objects.calls.get(&thread).is_some_and(|c| !c.is_empty()) {
            break WAIT_IO_COMPLETION;
        }

        let now = Instant::now();
        if deadline.is_some_and(|d| d <= now) {
            break WAIT_TIMEOUT;
        }
        // Wakes up for timers too. One that is due already waits for the others.
        let next = list.iter().filter_map(|o| o.due()).filter(|d| *d > now).chain(deadline).min();
        let left = next.map(|d| d - now);
        let wake = wake.get_or_insert_with(|| {
            let wake = Arc::new(Condvar::new());
            let alertable = alertable.then_some(thread);
            objects.waiters.push(Waiter { objects: list.clone(), alertable, wake: wake.clone(), pulsed: None, needs_all: all });
            wake
        });
        objects = match left {
            Some(left) => wake.wait_timeout(objects, left).unwrap().0,
            None => wake.wait(objects).unwrap(),
        };
        if let Some(i) = objects.waiters.iter().find(|w| Arc::ptr_eq(&w.wake, wake)).and_then(|w| w.pulsed) {
            break i as u32;
        }
    };
    if let Some(wake) = wake {
        objects.waiters.retain(|w| !Arc::ptr_eq(&w.wake, &wake));
    }
    Some(result)
}

/// Creates an object, or opens the existing one with that name.
pub fn create(name: Option<String>, kind: Kind) -> Handle {
    let mut objects = objects();
    if let Some(name) = name {
        if let Some(existing) = objects.names.get(&name).and_then(Weak::upgrade) {
            if std::mem::discriminant(&*existing.kind()) != std::mem::discriminant(&kind) {
                return fail(ERROR_INVALID_HANDLE, 0);
            }
            return fail(ERROR_ALREADY_EXISTS, objects.add(existing));
        }
        let object = Object::new(kind);
        objects.names.insert(name, Arc::downgrade(&object));
        return fail(0, objects.add(object));
    }
    // Programs check for ERROR_ALREADY_EXISTS after success, so clear the last error.
    fail(0, objects.add(Object::new(kind)))
}
/// What another part has stored with `Kind::Other`.
pub fn other<T: Any + Send + Sync>(handle: Handle) -> Option<Arc<T>> {
    // Ordinary reads and writes use file descriptors and need no kernel object lock.
    if handle < FIRST_HANDLE {
        return None;
    }
    any(handle)?.downcast().ok()
}
pub fn any(handle: Handle) -> Option<Arc<dyn Any + Send + Sync>> {
    let object = objects().get(handle)?;
    thing_of(&object)
}
pub fn any_by_name(name: &str) -> Option<Arc<dyn Any + Send + Sync>> {
    let object = objects().names.get(name).and_then(Weak::upgrade)?;
    thing_of(&object)
}
fn thing_of(object: &Object) -> Option<Arc<dyn Any + Send + Sync>> {
    match &*object.kind() {
        Kind::Other(thing) => Some(thing.clone()),
        _ => None,
    }
}
/// A new handle for something of another part. None if an object with that name exists.
pub fn share(thing: Arc<dyn Any + Send + Sync>, name: Option<String>) -> Option<Handle> {
    let mut objects = objects();
    if name.as_ref().is_some_and(|name| objects.names.get(name).is_some_and(|o| o.strong_count() > 0)) {
        return None;
    }
    let object = Object::new(Kind::Other(thing));
    if let Some(name) = name {
        objects.names.insert(name, Arc::downgrade(&object));
    }
    Some(objects.add(object))
}
unsafe fn name_a(p: *const i8) -> Option<String> {
    (!p.is_null()).then(|| str_a(p))
}
unsafe fn name_w(p: *const u16) -> Option<String> {
    (!p.is_null()).then(|| str_w(p))
}

/// Opens an existing object. Access rights are not checked.
pub fn open(name: Option<String>, expected: fn(&Kind) -> bool) -> Handle {
    let Some(name) = name else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let mut objects = objects();
    let Some(object) = objects.names.get(&name).and_then(Weak::upgrade) else {
        return fail(ERROR_FILE_NOT_FOUND, 0);
    };
    if !expected(&object.kind()) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    objects.add(object)
}
fn is_event(kind: &Kind) -> bool {
    matches!(kind, Kind::Event { .. })
}
fn is_mutex(kind: &Kind) -> bool {
    matches!(kind, Kind::Mutex { .. })
}
fn is_semaphore(kind: &Kind) -> bool {
    matches!(kind, Kind::Semaphore { .. })
}
unsafe extern "win64" fn OpenEventA(_access: u32, _inherit: Bool, name: *const i8) -> Handle {
    open(name_a(name), is_event)
}
unsafe extern "win64" fn OpenEventW(_access: u32, _inherit: Bool, name: *const u16) -> Handle {
    open(name_w(name), is_event)
}
unsafe extern "win64" fn OpenMutexA(_access: u32, _inherit: Bool, name: *const i8) -> Handle {
    open(name_a(name), is_mutex)
}
unsafe extern "win64" fn OpenMutexW(_access: u32, _inherit: Bool, name: *const u16) -> Handle {
    open(name_w(name), is_mutex)
}
unsafe extern "win64" fn OpenSemaphoreA(_access: u32, _inherit: Bool, name: *const i8) -> Handle {
    open(name_a(name), is_semaphore)
}
unsafe extern "win64" fn OpenSemaphoreW(_access: u32, _inherit: Bool, name: *const u16) -> Handle {
    open(name_w(name), is_semaphore)
}

/// Changes an object of the expected kind, then wakes its waiters.
fn change(handle: Handle, f: impl FnOnce(&mut Kind) -> Option<Result<(), u32>>) -> Bool {
    let objects = objects();
    let Some(object) = objects.get(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let result = f(&mut object.kind());
    match result {
        Some(Ok(())) => {
            let sleepers = objects.sleepers(&object);
            drop(objects);
            sleepers.iter().for_each(|s| s.notify_one());
            1
        }
        Some(Err(code)) => fail(code, 0),
        None => fail(ERROR_INVALID_HANDLE, 0),
    }
}

unsafe extern "win64" fn CreateEventA(_security: usize, manual: Bool, set: Bool, name: *const i8) -> Handle {
    create(name_a(name), Kind::Event { manual: manual != 0, set: set != 0 })
}
unsafe extern "win64" fn CreateEventW(_security: usize, manual: Bool, set: Bool, name: *const u16) -> Handle {
    create(name_w(name), Kind::Event { manual: manual != 0, set: set != 0 })
}
/// Makes an event that stays as it is.
pub fn new_event(set: bool) -> Handle {
    create(None, Kind::Event { manual: true, set })
}
pub fn set_event(handle: Handle, value: bool) -> Bool {
    change(handle, |kind| match kind {
        Kind::Event { set, .. } => {
            *set = value;
            Some(Ok(()))
        }
        _ => None,
    })
}
/// Lets those go on that wait right now, or only one of them, and leaves the event not set. Threads that wait for
/// all of several objects are left out.
pub fn pulse_event(handle: Handle) -> Bool {
    let mut objects = objects();
    let Some(object) = objects.get(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut left = match &mut *object.kind() {
        Kind::Event { manual, set } => {
            *set = false;
            if *manual { usize::MAX } else { 1 }
        }
        _ => return fail(ERROR_INVALID_HANDLE, 0),
    };
    for waiter in &mut objects.waiters {
        let place = waiter.objects.iter().position(|o| Arc::ptr_eq(o, &object));
        if left == 0 || waiter.needs_all || waiter.pulsed.is_some() || place.is_none() {
            continue;
        }
        waiter.pulsed = place;
        waiter.wake.notify_one();
        left -= 1;
    }
    1
}
unsafe extern "win64" fn PulseEvent(handle: Handle) -> Bool {
    pulse_event(handle)
}
unsafe extern "win64" fn SetEvent(handle: Handle) -> Bool {
    set_event(handle, true)
}
unsafe extern "win64" fn ResetEvent(handle: Handle) -> Bool {
    set_event(handle, false)
}

fn create_mutex(owned: Bool, name: Option<String>) -> Handle {
    let owned = owned != 0;
    let owner = if owned { thread::current_id() } else { 0 };
    create(name, Kind::Mutex { owner, count: owned as u32, abandoned: false })
}
unsafe extern "win64" fn CreateMutexA(_security: usize, owned: Bool, name: *const i8) -> Handle {
    create_mutex(owned, name_a(name))
}
unsafe extern "win64" fn CreateMutexW(_security: usize, owned: Bool, name: *const u16) -> Handle {
    create_mutex(owned, name_w(name))
}
unsafe extern "win64" fn ReleaseMutex(handle: Handle) -> Bool {
    change(handle, |kind| match kind {
        Kind::Mutex { owner, count, .. } => {
            if *owner != thread::current_id() {
                return Some(Err(ERROR_NOT_OWNER));
            }
            *count -= 1;
            if *count == 0 {
                *owner = 0;
            }
            Some(Ok(()))
        }
        _ => None,
    })
}

fn create_semaphore(count: i32, max: i32, name: Option<String>) -> Handle {
    if count < 0 || max <= 0 || count > max {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    create(name, Kind::Semaphore { count, max })
}
unsafe extern "win64" fn CreateSemaphoreA(_security: usize, count: i32, max: i32, name: *const i8) -> Handle {
    create_semaphore(count, max, name_a(name))
}
unsafe extern "win64" fn CreateSemaphoreW(_security: usize, count: i32, max: i32, name: *const u16) -> Handle {
    create_semaphore(count, max, name_w(name))
}
unsafe extern "win64" fn ReleaseSemaphore(handle: Handle, add: i32, previous: *mut i32) -> Bool {
    if add <= 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    change(handle, |kind| match kind {
        Kind::Semaphore { count, max } => {
            if add > *max - *count {
                return Some(Err(ERROR_TOO_MANY_POSTS));
            }
            if !previous.is_null() {
                *previous = *count;
            }
            *count += add;
            Some(Ok(()))
        }
        _ => None,
    })
}

const MANUAL_RESET: u32 = 1;
const INITIAL_SET: u32 = 2;
unsafe extern "win64" fn CreateEventExA(_security: usize, name: *const i8, flags: u32, _access: u32) -> Handle {
    create(name_a(name), Kind::Event { manual: flags & MANUAL_RESET != 0, set: flags & INITIAL_SET != 0 })
}
unsafe extern "win64" fn CreateEventExW(_security: usize, name: *const u16, flags: u32, _access: u32) -> Handle {
    create(name_w(name), Kind::Event { manual: flags & MANUAL_RESET != 0, set: flags & INITIAL_SET != 0 })
}
unsafe extern "win64" fn CreateMutexExW(_security: usize, name: *const u16, flags: u32, _access: u32) -> Handle {
    create_mutex((flags & 1) as Bool, name_w(name))
}
unsafe extern "win64" fn CreateSemaphoreExW(
    _security: usize, count: i32, max: i32, name: *const u16, _flags: u32, _access: u32,
) -> Handle {
    create_semaphore(count, max, name_w(name))
}

fn new_timer(manual: bool, name: Option<String>) -> Handle {
    create(name, Kind::Timer { manual, due: None, period: Duration::ZERO })
}
unsafe extern "win64" fn CreateWaitableTimerA(_security: usize, manual: Bool, name: *const i8) -> Handle {
    new_timer(manual != 0, name_a(name))
}
unsafe extern "win64" fn CreateWaitableTimerW(_security: usize, manual: Bool, name: *const u16) -> Handle {
    new_timer(manual != 0, name_w(name))
}
unsafe extern "win64" fn CreateWaitableTimerExW(_security: usize, name: *const u16, flags: u32, _access: u32) -> Handle {
    new_timer(flags & MANUAL_RESET != 0, name_w(name))
}
/// A negative time counts from now. A function to call at that time is not supported.
unsafe extern "win64" fn SetWaitableTimer(
    handle: Handle, time: *const i64, period_ms: i32, _f: usize, _argument: usize, _resume: Bool,
) -> Bool {
    let time = time.read_unaligned();
    let now = file_time(std::time::SystemTime::now()) as i64;
    let after = if time < 0 { time.unsigned_abs() } else { time.saturating_sub(now).max(0) as u64 };
    let start = Instant::now() + Duration::from_nanos(after.saturating_mul(100).min(1 << 60));
    change(handle, |kind| match kind {
        Kind::Timer { due, period, .. } => {
            (*due, *period) = (Some(start), Duration::from_millis(period_ms.max(0) as u64));
            Some(Ok(()))
        }
        _ => None,
    })
}
unsafe extern "win64" fn CancelWaitableTimer(handle: Handle) -> Bool {
    change(handle, |kind| match kind {
        Kind::Timer { due, .. } => {
            *due = None;
            Some(Ok(()))
        }
        _ => None,
    })
}
/// Signals one object, and waits for another one.
unsafe extern "win64" fn SignalObjectAndWait(signal: Handle, wait: Handle, ms: u32, alertable: Bool) -> u32 {
    let object = objects().get(signal);
    let (event, semaphore) = object.map_or((false, false), |o| (is_event(&o.kind()), is_semaphore(&o.kind())));
    let done = match (event, semaphore) {
        (true, _) => SetEvent(signal),
        (_, true) => ReleaseSemaphore(signal, 1, std::ptr::null_mut()),
        _ => ReleaseMutex(signal),
    };
    if done == 0 { WAIT_FAILED } else { WaitForSingleObjectEx(wait, ms, alertable) }
}

unsafe extern "win64" fn WaitForMultipleObjects(n: u32, handles: narrow::List<Handle>, all: Bool, ms: u32) -> u32 {
    WaitForMultipleObjectsEx(n, handles, all, ms, 0)
}
pub unsafe extern "win64" fn WaitForMultipleObjectsEx(
    n: u32, handles: narrow::List<Handle>, all: Bool, ms: u32, alertable: Bool,
) -> u32 {
    const MAXIMUM_WAIT_OBJECTS: u32 = 64;
    if n == 0 || n > MAXIMUM_WAIT_OBJECTS || handles.is_null() {
        return fail(ERROR_INVALID_PARAMETER, WAIT_FAILED);
    }
    let handles = handles.to_vec(n as usize);
    let list: Option<Vec<_>> = {
        let objects = objects();
        handles.iter().map(|h| objects.get(*h)).collect()
    };
    match list {
        Some(list) if alertable != 0 => wait_alertable(list, all != 0, ms),
        Some(list) => wait(list, all != 0, ms),
        None => fail(ERROR_INVALID_HANDLE, WAIT_FAILED),
    }
}
unsafe fn wait_for_one(handle: Handle, ms: u32, alertable: Bool) -> u32 {
    let result = wait_for_found(|objects| Some(vec![objects.get(handle)?]), false, ms, alertable != 0);
    if result == Some(WAIT_IO_COMPLETION) {
        make_calls();
    }
    result.unwrap_or_else(|| fail(ERROR_INVALID_HANDLE, WAIT_FAILED))
}
unsafe extern "win64" fn WaitForSingleObject(handle: Handle, ms: u32) -> u32 {
    wait_for_one(handle, ms, 0)
}
unsafe extern "win64" fn WaitForSingleObjectEx(handle: Handle, ms: u32, alertable: Bool) -> u32 {
    wait_for_one(handle, ms, alertable)
}

/// Works for the objects of this module and for files. Another process can only get shared resources of Direct3D.
unsafe extern "win64" fn DuplicateHandle(
    _from: Handle, handle: Handle, to: Handle, out: *mut Handle, access: u32, _inherit: Bool, options: u32,
) -> Bool {
    extern "C" {
        fn dup(fd: i32) -> i32;
    }
    const DUPLICATE_CLOSE_SOURCE: u32 = 1;
    if !crate::kernel32::process::is_own(to) {
        if let Some(there) = any(handle).and_then(gunnlod::handle_elsewhere) {
            if options & DUPLICATE_CLOSE_SOURCE != 0 {
                close(handle);
            }
            if !out.is_null() {
                *out = there;
            }
            return 1;
        }
    }
    // Memory is the only object with rights. Programs give others a handle that can only read, and check that it does.
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    let mut less = None;
    if options & DUPLICATE_SAME_ACCESS == 0 {
        if let Some(section) = other::<crate::kernel32::files::Section>(handle) {
            const ANY_WRITING: u32 = 0x1000_0000 | 0x4000_0000 | 0x0200_0000 | 2; // GENERIC_ALL and others
            if access & ANY_WRITING == 0 {
                less = section.for_reading();
            } else if section.is_for_reading() {
                return fail(5, 0); // ERROR_ACCESS_DENIED
            }
        }
    }
    let mut objects = objects();
    let Some(object) = objects.get(handle) else {
        drop(objects);
        let copy = crate::kernel32::to_fd(handle).map_or(-1, |fd| dup(fd));
        if copy < 0 {
            return fail(ERROR_INVALID_HANDLE, 0);
        }
        if options & DUPLICATE_CLOSE_SOURCE != 0 {
            crate::kernel32::CloseHandle(handle);
        }
        if out.is_null() {
            crate::sys::close(copy);
        } else {
            *out = crate::kernel32::to_handle(copy);
        }
        return 1;
    };
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        objects.handles.remove(&(handle & !3));
    }
    if !out.is_null() {
        *out = objects.add(less.map_or(object, |section| Object::new(Kind::Other(Arc::new(section)))));
    }
    1
}
unsafe extern "win64" fn GetCurrentProcess() -> Handle {
    CURRENT_PROCESS
}
unsafe extern "win64" fn GetCurrentThread() -> Handle {
    CURRENT_THREAD
}
