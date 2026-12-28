//! Kernel objects (events, mutexes, semaphores, threads) and waiting for them.
//!
//! One lock guards all objects. This makes waiting for several objects at once
//! atomic, as Windows requires. Each waiting thread has its own condition variable,
//! so a signal wakes only the threads that wait for that object.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, Bool};
use crate::modules::{api, Handle};
use crate::thread::{self, Control};
use std::collections::HashMap;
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
pub const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = u32::MAX;

pub const CURRENT_PROCESS: Handle = -1isize as usize;
pub const CURRENT_THREAD: Handle = -2isize as usize;
/// File handles are small, so these never collide with them.
const FIRST_HANDLE: Handle = 0x1000_0000;

api! {
    CreateEventA CreateEventW OpenEventA OpenEventW SetEvent ResetEvent
    CreateMutexA CreateMutexW OpenMutexA OpenMutexW ReleaseMutex
    CreateSemaphoreA CreateSemaphoreW OpenSemaphoreA OpenSemaphoreW ReleaseSemaphore
    WaitForSingleObject WaitForSingleObjectEx WaitForMultipleObjects WaitForMultipleObjectsEx
    DuplicateHandle GetCurrentProcess GetCurrentThread
}

pub enum Kind {
    Event { manual: bool, set: bool },
    Mutex { owner: u32, count: u32, abandoned: bool },
    Semaphore { count: i32, max: i32 },
    Thread { id: u32, exit_code: Option<u32>, control: Arc<Control> },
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
            Kind::Mutex { owner, .. } => owner == 0 || owner == thread,
            Kind::Semaphore { count, .. } => count > 0,
            Kind::Thread { exit_code, .. } => exit_code.is_some(),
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
            Kind::Thread { .. } => {}
        }
        false
    }
}

struct Waiter {
    objects: Vec<Arc<Object>>,
    wake: Arc<Condvar>,
}

#[derive(Default)]
pub struct Objects {
    handles: HashMap<Handle, Arc<Object>>,
    names: HashMap<String, Weak<Object>>,
    created: usize,
    waiters: Vec<Waiter>,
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
    /// Call after an object may have become ready.
    pub fn wake(&self, object: &Arc<Object>) {
        for waiter in &self.waiters {
            if waiter.objects.iter().any(|o| Arc::ptr_eq(o, object)) {
                waiter.wake.notify_one();
            }
        }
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
    let thread = thread::current_id();
    let deadline = deadline(ms);
    // Declared before the lock, so that it is not held while the thread is suspended.
    let _blocking = thread::Blocking::enter();
    let mut objects = objects();
    let mut wake: Option<Arc<Condvar>> = None;
    let result = loop {
        let list = &objects_to_wait;
        if all {
            if list.iter().all(|o| o.is_ready(thread)) {
                let abandoned = list.iter().fold(false, |any, o| o.acquire(thread) | any);
                break if abandoned { WAIT_ABANDONED } else { 0 };
            }
        } else if let Some(i) = list.iter().position(|o| o.is_ready(thread)) {
            break i as u32 + if list[i].acquire(thread) { WAIT_ABANDONED } else { 0 };
        }

        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            break WAIT_TIMEOUT;
        }
        let wake = wake.get_or_insert_with(|| {
            let wake = Arc::new(Condvar::new());
            objects.waiters.push(Waiter { objects: list.clone(), wake: wake.clone() });
            wake
        });
        objects = match left {
            Some(left) => wake.wait_timeout(objects, left).unwrap().0,
            None => wake.wait(objects).unwrap(),
        };
    };
    if let Some(wake) = wake {
        objects.waiters.retain(|w| !Arc::ptr_eq(&w.wake, &wake));
    }
    result
}

/// Creates an object, or opens the existing one with that name.
fn create(name: Option<String>, kind: Kind) -> Handle {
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
unsafe fn name_a(p: *const i8) -> Option<String> {
    (!p.is_null()).then(|| str_a(p))
}
unsafe fn name_w(p: *const u16) -> Option<String> {
    (!p.is_null()).then(|| str_w(p))
}

/// Opens an existing object. Access rights are not checked.
fn open(name: Option<String>, expected: fn(&Kind) -> bool) -> Handle {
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
            objects.wake(&object);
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

unsafe extern "win64" fn WaitForMultipleObjects(n: u32, handles: *const Handle, all: Bool, ms: u32) -> u32 {
    const MAXIMUM_WAIT_OBJECTS: u32 = 64;
    if n == 0 || n > MAXIMUM_WAIT_OBJECTS || handles.is_null() {
        return fail(ERROR_INVALID_PARAMETER, WAIT_FAILED);
    }
    let handles = std::slice::from_raw_parts(handles, n as usize);
    let list: Option<Vec<_>> = {
        let objects = objects();
        handles.iter().map(|h| objects.get(*h)).collect()
    };
    match list {
        Some(list) => wait(list, all != 0, ms),
        None => fail(ERROR_INVALID_HANDLE, WAIT_FAILED),
    }
}
unsafe extern "win64" fn WaitForSingleObject(handle: Handle, ms: u32) -> u32 {
    WaitForMultipleObjects(1, &handle, 0, ms)
}
// Asynchronous calls do not exist here, so an alertable wait is an ordinary one.
unsafe extern "win64" fn WaitForSingleObjectEx(handle: Handle, ms: u32, _alertable: Bool) -> u32 {
    WaitForMultipleObjects(1, &handle, 0, ms)
}
unsafe extern "win64" fn WaitForMultipleObjectsEx(
    n: u32, handles: *const Handle, all: Bool, ms: u32, _alertable: Bool,
) -> u32 {
    WaitForMultipleObjects(n, handles, all, ms)
}

/// Works for the objects of this module, not for files.
unsafe extern "win64" fn DuplicateHandle(
    _from: Handle, handle: Handle, _to: Handle, out: *mut Handle, _access: u32, _inherit: Bool, options: u32,
) -> Bool {
    const DUPLICATE_CLOSE_SOURCE: u32 = 1;
    let mut objects = objects();
    let Some(object) = objects.get(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        objects.handles.remove(&(handle & !3));
    }
    if !out.is_null() {
        *out = objects.add(object);
    }
    1
}
unsafe extern "win64" fn GetCurrentProcess() -> Handle {
    CURRENT_PROCESS
}
unsafe extern "win64" fn GetCurrentThread() -> Handle {
    CURRENT_THREAD
}
