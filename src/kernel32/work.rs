//! The thread pool of Windows Vista and later: work, timers and waits as objects. Work shares some
//! threads. Each timer and each wait gets a thread of its own when it is first set.
use super::pool::in_thread;
use super::{file_time, Bool};
use crate::modules::{api, Handle};
use crate::sync::{self, objects, Kind, Object, INFINITE, WAIT_TIMEOUT};
use crate::thread;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

api! {
    CreateThreadpoolWork SubmitThreadpoolWork WaitForThreadpoolWorkCallbacks CloseThreadpoolWork
    TrySubmitThreadpoolCallback
    CreateThreadpool SetThreadpoolThreadMaximum SetThreadpoolThreadMinimum CloseThreadpool
    CreateThreadpoolTimer SetThreadpoolTimer WaitForThreadpoolTimerCallbacks CloseThreadpoolTimer IsThreadpoolTimerSet
    CreateThreadpoolWait SetThreadpoolWait WaitForThreadpoolWaitCallbacks CloseThreadpoolWait
    FreeLibraryWhenCallbackReturns SetEventWhenCallbackReturns CallbackMayRunLong DisassociateCurrentThreadFromCallback
}

/// What a callback asks for while it runs: events to set afterwards.
struct Instance(Vec<Handle>);
// Programs only see its address.
narrow::same!(Instance);

/// Gets the instance, the argument, the address of the object, and the result of a wait.
type Callback = unsafe extern "win64" fn(*mut Instance, usize, usize, u32);

#[derive(Default)]
struct State {
    /// Callbacks that wait for a thread, and those that run.
    pending: u32,
    running: u32,
    /// For timers and waits: when to call, and the time between two calls.
    due: Option<Instant>,
    period: Duration,
    object: Option<Arc<Object>>,
    /// Counts the changes of the schedule.
    changes: u64,
    has_thread: bool,
    closed: bool,
}
struct Task {
    callback: Callback,
    argument: usize,
    state: Mutex<State>,
    finished: Condvar,
    /// An event for the thread of a timer or a wait.
    changed: Arc<Object>,
}

/// Programs get the address of a task, and own one reference until they close it.
unsafe fn borrow(task: usize) -> Arc<Task> {
    Arc::increment_strong_count(task as *const Task);
    Arc::from_raw(task as *const Task)
}
unsafe extern "win64" fn create(callback: Callback, argument: usize) -> usize {
    let changed = Object::new(Kind::Event { manual: true, set: false });
    let task = Task { callback, argument, state: Mutex::default(), finished: Condvar::new(), changed };
    Arc::into_raw(Arc::new(task)) as usize
}

impl Task {
    fn run(self: &Arc<Task>, result: u32) {
        let mut instance = Instance(Vec::new());
        unsafe { (self.callback)(&mut instance, self.argument, Arc::as_ptr(self) as usize, result) };
        for event in instance.0 {
            sync::set_event(event, true);
        }
        self.state.lock().unwrap().running -= 1;
        self.finished.notify_all();
    }
    /// Waits until no callback is left. `cancel` drops those that have not started.
    fn wait(&self, cancel: bool) {
        let _blocking = thread::Blocking::enter();
        let mut state = self.state.lock().unwrap();
        if cancel {
            state.pending = 0;
        }
        while state.pending + state.running > 0 {
            state = self.finished.wait(state).unwrap();
        }
    }
    fn signal(&self, value: bool) {
        let objects = objects();
        if let Kind::Event { set, .. } = &mut *self.changed.kind() {
            *set = value;
        }
        sync::wake(objects, &self.changed);
    }
    fn schedule(self: &Arc<Task>, due: Option<Instant>, period: Duration, object: Option<Arc<Object>>) {
        let mut state = self.state.lock().unwrap();
        let is_set = due.is_some() || object.is_some();
        (state.due, state.period, state.object) = (due, period, object);
        state.changes += 1;
        if is_set && !state.has_thread {
            let own = self.clone();
            state.has_thread = in_thread(move || own.watch());
        }
        drop(state);
        self.signal(true);
    }
    /// The thread of a timer or a wait.
    fn watch(self: Arc<Task>) {
        loop {
            self.signal(false);
            let state = self.state.lock().unwrap();
            if state.closed {
                break;
            }
            let (changes, due, object) = (state.changes, state.due, state.object.clone());
            drop(state);
            let ms = due.map_or(INFINITE, |due| {
                let left = due.saturating_duration_since(Instant::now());
                left.as_micros().div_ceil(1000).min(u128::from(INFINITE - 1)) as u32
            });
            let result = sync::wait([self.changed.clone()].into_iter().chain(object).collect(), false, ms);
            if result == 0 {
                continue;
            }
            let mut state = self.state.lock().unwrap();
            if state.changes != changes {
                continue;
            }
            // Waits call only once.
            state.due = due.filter(|_| !state.period.is_zero()).map(|due| (due + state.period).max(Instant::now()));
            state.object = None;
            state.running += 1;
            drop(state);
            self.run(if result == WAIT_TIMEOUT { WAIT_TIMEOUT } else { 0 });
        }
    }
}
/// The callbacks that still run keep the object alive.
unsafe extern "win64" fn close(task: usize) {
    let task = Arc::from_raw(task as *const Task);
    task.state.lock().unwrap().closed = true;
    task.schedule(None, Duration::ZERO, None);
}

// --- Work ---

#[derive(Default)]
struct Queue {
    tasks: VecDeque<Arc<Task>>,
    threads: usize,
    idle: usize,
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue { tasks: VecDeque::new(), threads: 0, idle: 0 });
static ARRIVED: Condvar = Condvar::new();
/// Work may wait for other work, so there are more threads than processors.
const MOST_THREADS: usize = 64;

fn submit(task: Arc<Task>) {
    task.state.lock().unwrap().pending += 1;
    let mut queue = QUEUE.lock().unwrap();
    queue.tasks.push_back(task);
    if queue.tasks.len() > queue.idle && queue.threads < MOST_THREADS {
        queue.threads += 1;
        drop(queue);
        if !in_thread(work) {
            QUEUE.lock().unwrap().threads -= 1;
        }
    } else {
        drop(queue);
        ARRIVED.notify_one();
    }
}
/// A thread for work.
fn work() {
    loop {
        let task = {
            let _blocking = thread::Blocking::enter();
            let mut queue = QUEUE.lock().unwrap();
            loop {
                if let Some(task) = queue.tasks.pop_front() {
                    break task;
                }
                queue.idle += 1;
                queue = ARRIVED.wait(queue).unwrap();
                queue.idle -= 1;
            }
        };
        let mut state = task.state.lock().unwrap();
        // Otherwise it was cancelled.
        if state.pending > 0 {
            state.pending -= 1;
            state.running += 1;
            drop(state);
            task.run(0);
        }
    }
}

unsafe extern "win64" fn CreateThreadpoolWork(callback: Callback, argument: usize, _environment: usize) -> usize {
    create(callback, argument)
}
unsafe extern "win64" fn SubmitThreadpoolWork(task: usize) {
    submit(borrow(task));
}
unsafe extern "win64" fn WaitForThreadpoolWorkCallbacks(task: usize, cancel: Bool) {
    borrow(task).wait(cancel != 0);
}
unsafe extern "win64" fn CloseThreadpoolWork(task: usize) {
    close(task);
}
/// Its callback only takes the first two arguments, so the others do no harm.
unsafe extern "win64" fn TrySubmitThreadpoolCallback(callback: Callback, argument: usize, _environment: usize) -> Bool {
    submit(Arc::from_raw(create(callback, argument) as *const Task));
    1
}

// --- Pools of the program ---

/// Work for such a pool shares the usual threads. Only how many run at once differs.
unsafe extern "win64" fn CreateThreadpool(_reserved: usize) -> usize {
    static POOL: u64 = 0;
    &raw const POOL as usize
}
unsafe extern "win64" fn SetThreadpoolThreadMaximum(_pool: usize, _count: u32) {}
unsafe extern "win64" fn SetThreadpoolThreadMinimum(_pool: usize, _count: u32) -> Bool {
    1
}
unsafe extern "win64" fn CloseThreadpool(_pool: usize) {}

// --- Timers and waits ---

/// Reads a FILETIME: negative ones count from now. Null is None.
unsafe fn due(time: *const i64) -> Option<Instant> {
    if time.is_null() {
        return None;
    }
    let time = time.read_unaligned();
    let left = if time <= 0 { time.unsigned_abs() } else { (time as u64).saturating_sub(file_time(SystemTime::now())) };
    // Far enough away for "never", and small enough to add.
    const YEAR: u64 = 365 * 24 * 3600 * 10_000_000;
    let left = left.min(YEAR);
    Some(Instant::now() + Duration::new(left / 10_000_000, (left % 10_000_000) as u32 * 100))
}
unsafe extern "win64" fn CreateThreadpoolTimer(callback: Callback, argument: usize, _environment: usize) -> usize {
    create(callback, argument)
}
unsafe extern "win64" fn SetThreadpoolTimer(task: usize, time: *const i64, period: u32, _window: u32) {
    borrow(task).schedule(due(time), Duration::from_millis(period.into()), None);
}
unsafe extern "win64" fn IsThreadpoolTimerSet(task: usize) -> Bool {
    borrow(task).state.lock().unwrap().due.is_some() as Bool
}
unsafe extern "win64" fn WaitForThreadpoolTimerCallbacks(task: usize, cancel: Bool) {
    borrow(task).wait(cancel != 0);
}
unsafe extern "win64" fn CloseThreadpoolTimer(task: usize) {
    close(task);
}
unsafe extern "win64" fn CreateThreadpoolWait(callback: Callback, argument: usize, _environment: usize) -> usize {
    create(callback, argument)
}
unsafe extern "win64" fn SetThreadpoolWait(task: usize, object: Handle, time: *const i64) {
    let object = if object == 0 { None } else { objects().get(object) };
    let due = if object.is_some() { due(time) } else { None };
    borrow(task).schedule(due, Duration::ZERO, object);
}
unsafe extern "win64" fn WaitForThreadpoolWaitCallbacks(task: usize, cancel: Bool) {
    borrow(task).wait(cancel != 0);
}
unsafe extern "win64" fn CloseThreadpoolWait(task: usize) {
    close(task);
}

// --- For callbacks ---

/// DLLs stay loaded anyway.
unsafe extern "win64" fn FreeLibraryWhenCallbackReturns(_instance: *mut Instance, _module: Handle) {}
unsafe extern "win64" fn SetEventWhenCallbackReturns(instance: *mut Instance, event: Handle) {
    (*instance).0.push(event);
}
unsafe extern "win64" fn CallbackMayRunLong(_instance: *mut Instance) -> Bool {
    1
}
unsafe extern "win64" fn DisassociateCurrentThreadFromCallback(_instance: *mut Instance) {}
