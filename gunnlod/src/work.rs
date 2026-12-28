//! Threads that compile shaders and pipelines, so that the program does not have to wait.
use crate::metal::Pool;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;
static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static ADDED: Condvar = Condvar::new();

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
pub struct Later<T>(Arc<(Mutex<Option<T>>, Condvar)>);
impl<T: Clone + Send + 'static> Later<T> {
    pub fn new(make: impl FnOnce() -> T + Send + 'static) -> Later<T> {
        let shared = Arc::new((Mutex::new(None), Condvar::new()));
        let target = shared.clone();
        start(true, move || {
            let value = make();
            *target.0.lock().unwrap() = Some(value);
            target.1.notify_all();
        });
        Later(shared)
    }
    /// Waits for the value, but not longer than `patience` if there is one. Takes the time
    /// that it has waited off it.
    pub fn get(&self, patience: Option<&mut Duration>) -> Option<T> {
        let value = self.0 .0.lock().unwrap();
        if value.is_some() {
            return value.clone();
        }
        let Some(patience) = patience else {
            return self.0 .1.wait_while(value, |v| v.is_none()).unwrap().clone();
        };
        if patience.is_zero() {
            return None;
        }
        let start = Instant::now();
        let value = self.0 .1.wait_timeout_while(value, *patience, |v| v.is_none()).unwrap().0.clone();
        *patience = patience.saturating_sub(start.elapsed());
        value
    }
}
