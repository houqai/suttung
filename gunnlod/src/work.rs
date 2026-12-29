//! Threads that compile shaders and pipelines, so that the program does not have to wait.
use crate::metal::Pool;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;
static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static ADDED: Condvar = Condvar::new();

/// Puts the current thread on the fast cores, because a picture waits for it.
pub fn be_fast() {
    extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }
    const USER_INTERACTIVE: u32 = 0x21;
    unsafe { pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
}
/// Runs something in the background. Urgent work comes before everything else.
pub fn start(urgent: bool, job: impl FnOnce() + Send + 'static) {
    static THREADS: Once = Once::new();
    THREADS.call_once(|| {
        // Some processors are left for the program.
        let count = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 6));
        for _ in 0..count {
            std::thread::spawn(work);
        }
    });
    let mut jobs = JOBS.lock().unwrap();
    if urgent {
        jobs.push_front(Box::new(job));
    } else {
        jobs.push_back(Box::new(job));
    }
    ADDED.notify_one();
}
fn work() {
    loop {
        let job = {
            let mut jobs = JOBS.lock().unwrap();
            loop {
                match jobs.pop_front() {
                    Some(job) => break job,
                    None => jobs = ADDED.wait(jobs).unwrap(),
                }
            }
        };
        let _pool = Pool::new();
        job();
    }
}

/// A value that the background makes.
pub struct Later<T>(Arc<Promise<T>>);
struct Promise<T> {
    /// Empty as soon as someone has started with it.
    make: Mutex<Option<Box<dyn FnOnce() -> T + Send>>>,
    value: Mutex<Option<T>>,
    ready: Condvar,
    /// It is, or was, in front of the other work.
    urgent: AtomicBool,
}
impl<T> Promise<T> {
    /// Makes the value, unless someone else does already.
    fn keep(&self) {
        let make = self.make.lock().unwrap().take();
        if let Some(make) = make {
            let value = make();
            *self.value.lock().unwrap() = Some(value);
            self.ready.notify_all();
        }
    }
}
impl<T: Clone + Send + 'static> Later<T> {
    /// Work that is not urgent becomes so when somebody asks for the value.
    pub fn new(urgent: bool, make: impl FnOnce() -> T + Send + 'static) -> Later<T> {
        let promise = Arc::new(Promise {
            make: Mutex::new(Some(Box::new(make))),
            value: Mutex::new(None),
            ready: Condvar::new(),
            urgent: AtomicBool::new(urgent),
        });
        let other = promise.clone();
        start(urgent, move || other.keep());
        Later(promise)
    }
    /// Waits for the value, but not longer than `patience` if there is one. Takes the time
    /// that it has waited off it.
    pub fn get(&self, patience: Option<&mut Duration>) -> Option<T> {
        let promise = &self.0;
        let value = promise.value.lock().unwrap().clone();
        if value.is_some() {
            return value;
        }
        let Some(patience) = patience else {
            // All threads may be busy with something else, so this one does not wait for them.
            let _pool = Pool::new();
            promise.keep();
            return promise.ready.wait_while(promise.value.lock().unwrap(), |v| v.is_none()).unwrap().clone();
        };
        if !promise.urgent.swap(true, SeqCst) {
            let other = promise.clone();
            start(true, move || other.keep());
        }
        if patience.is_zero() {
            return None;
        }
        let start = Instant::now();
        let value = promise.value.lock().unwrap();
        let value = promise.ready.wait_timeout_while(value, *patience, |v| v.is_none()).unwrap().0.clone();
        *patience = patience.saturating_sub(start.elapsed());
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that prepares hundreds of things and needs the first one gets it at once.
    #[test]
    fn what_is_needed_comes_first() {
        let slow = |i| move || {
            std::thread::sleep(Duration::from_millis(20));
            i
        };
        let all: Vec<_> = (0..200).map(|i| Later::new(false, slow(i))).collect();
        let start = Instant::now();
        assert_eq!(all[150].get(None), Some(150));
        let mut none = Duration::ZERO;
        assert_eq!(all[120].get(Some(&mut none)), None);
        assert_eq!(all[120].get(Some(&mut Duration::from_secs(5))), Some(120));
        assert!(start.elapsed() < Duration::from_millis(250));
    }
}
