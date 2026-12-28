//! Locks that live in the memory of the program: critical sections, SRW locks,
//! condition variables, one-time initialization and WaitOnAddress.
//!
//! All of them sleep in a table of queues, chosen by address. Whoever changes a value
//! then calls `unpark`, which takes the lock of the queue. So a change cannot slip in
//! between the last check of a waiter and its sleep.
#![allow(non_snake_case)]
use crate::kernel32::{fail, Bool};
use crate::modules::api;
use crate::{sync, thread};
use std::arch::asm;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicI32, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_TIMEOUT: u32 = 1460;

api! {
    InitializeCriticalSection InitializeCriticalSectionAndSpinCount InitializeCriticalSectionEx
    SetCriticalSectionSpinCount EnterCriticalSection TryEnterCriticalSection LeaveCriticalSection
    DeleteCriticalSection
    InitializeSRWLock AcquireSRWLockExclusive AcquireSRWLockShared ReleaseSRWLockExclusive
    ReleaseSRWLockShared TryAcquireSRWLockExclusive TryAcquireSRWLockShared
    InitializeConditionVariable SleepConditionVariableCS SleepConditionVariableSRW
    WakeConditionVariable WakeAllConditionVariable
    InitOnceInitialize InitOnceExecuteOnce InitOnceBeginInitialize InitOnceComplete
    RtlRunOnceExecuteOnce WaitOnAddress WakeByAddressSingle WakeByAddressAll
}

/// Threads that wait for SRW locks, as (address, ticket) in order of arrival.
type Line = Vec<(usize, u64)>;
static QUEUES: [(Mutex<Line>, Condvar); 64] = [const { (Mutex::new(Vec::new()), Condvar::new()) }; 64];

fn queue(address: usize) -> &'static (Mutex<Line>, Condvar) {
    &QUEUES[(address >> 3).wrapping_mul(0x9e37_79b9) >> 16 & 63]
}
/// Sleeps while `asleep` holds. Returns false on timeout.
fn park(address: usize, deadline: Option<Instant>, asleep: impl Fn() -> bool) -> bool {
    let _blocking = thread::Blocking::enter();
    let (lock, wake) = queue(address);
    let mut guard = lock.lock().unwrap();
    while asleep() {
        guard = match deadline.map(|d| d.saturating_duration_since(Instant::now())) {
            Some(Duration::ZERO) => return false,
            Some(left) => wake.wait_timeout(guard, left).unwrap().0,
            None => wake.wait(guard).unwrap(),
        };
    }
    true
}
/// Wakes everyone in the queue. Those whose value has not changed go back to sleep.
fn unpark(address: usize) {
    let (lock, wake) = queue(address);
    let _guard = lock.lock().unwrap();
    wake.notify_all();
}

// --- Critical sections ---

/// The Windows layout. `state` is LockCount: static initializers set it to -1.
#[repr(C)]
struct CriticalSection {
    debug: usize,
    state: AtomicI32,
    recursion: AtomicI32,
    owner: AtomicUsize,
    semaphore: usize,
    spin: usize,
}
const FREE: i32 = -1;
const LOCKED: i32 = 0;
const CONTENDED: i32 = 1;

impl CriticalSection {
    fn address(&self) -> usize {
        &self.state as *const _ as usize
    }
    fn try_enter(&self) -> bool {
        let me = thread::current_id() as usize;
        if self.owner.load(SeqCst) != me {
            if self.state.compare_exchange(FREE, LOCKED, SeqCst, SeqCst).is_err() {
                return false;
            }
            self.owner.store(me, SeqCst);
        }
        self.recursion.fetch_add(1, SeqCst);
        true
    }
    fn enter(&self) {
        for _ in 0..100 {
            if self.try_enter() {
                return;
            }
            std::hint::spin_loop();
        }
        // From here on, tell the owner that it has to wake somebody.
        while self.state.swap(CONTENDED, SeqCst) != FREE {
            park(self.address(), None, || self.state.load(SeqCst) == CONTENDED);
        }
        self.owner.store(thread::current_id() as usize, SeqCst);
        self.recursion.store(1, SeqCst);
    }
    fn leave(&self) {
        if self.recursion.fetch_sub(1, SeqCst) != 1 {
            return;
        }
        self.owner.store(0, SeqCst);
        if self.state.swap(FREE, SeqCst) == CONTENDED {
            unpark(self.address());
        }
    }
}

unsafe extern "win64" fn InitializeCriticalSection(cs: *mut CriticalSection) {
    cs.write(CriticalSection {
        debug: usize::MAX, // "no debug information"
        state: AtomicI32::new(FREE),
        recursion: AtomicI32::new(0),
        owner: AtomicUsize::new(0),
        semaphore: 0,
        spin: 0,
    });
}
unsafe extern "win64" fn InitializeCriticalSectionAndSpinCount(cs: *mut CriticalSection, _spin: u32) -> Bool {
    InitializeCriticalSection(cs);
    1
}
unsafe extern "win64" fn InitializeCriticalSectionEx(cs: *mut CriticalSection, _spin: u32, _flags: u32) -> Bool {
    InitializeCriticalSection(cs);
    1
}
unsafe extern "win64" fn SetCriticalSectionSpinCount(_cs: *mut CriticalSection, _spin: u32) -> u32 {
    0
}
unsafe extern "win64" fn EnterCriticalSection(cs: *const CriticalSection) {
    (*cs).enter()
}
unsafe extern "win64" fn TryEnterCriticalSection(cs: *const CriticalSection) -> Bool {
    (*cs).try_enter() as Bool
}
unsafe extern "win64" fn LeaveCriticalSection(cs: *const CriticalSection) {
    (*cs).leave()
}
unsafe extern "win64" fn DeleteCriticalSection(cs: *mut CriticalSection) {
    // Some C runtimes still enter it while the program ends, so it stays free.
    InitializeCriticalSection(cs);
    (*cs).debug = 0;
}

// --- Words that may be unaligned ---

/// An atomic 64-bit word at any address. Windows programs may put SRW locks and condition
/// variables in packed structures, while Rust atomics must be aligned.
#[repr(transparent)]
struct Word(UnsafeCell<[u8; 8]>);

impl Word {
    fn load(&self) -> usize {
        self.fetch_add(0)
    }
    /// Returns the previous value.
    fn fetch_add(&self, mut v: usize) -> usize {
        unsafe { asm!("lock xadd [{}], {}", in(reg) self, inout(reg) v, options(nostack)) };
        v
    }
    fn compare_exchange(&self, expected: usize, new: usize) -> Result<usize, usize> {
        let mut seen = expected;
        unsafe { asm!("lock cmpxchg [{}], {}", in(reg) self, in(reg) new, inout("rax") seen, options(nostack)) };
        if seen == expected { Ok(seen) } else { Err(seen) }
    }
}

// --- SRW locks ---

/// One word, zero when free: a writer bit, a "somebody waits" bit, and a count of readers.
/// The waiting bit is set as long as the line for this lock is not empty.
/// Threads get the lock in order of arrival, and readers that are next to each other share it.
#[repr(transparent)]
struct SrwLock(Word);
const WRITER: usize = 1;
const WAITING: usize = 2;
const READER: usize = 4;

impl SrwLock {
    /// Takes a free lock. Newcomers never overtake waiting threads.
    fn try_acquire(&self, take: usize) -> bool {
        let blockers = if take == WRITER { !0 } else { WRITER | WAITING };
        let mut v = self.0.load();
        while v & blockers == 0 {
            match self.0.compare_exchange(v, v + take) {
                Ok(_) => return true,
                Err(now) => v = now,
            }
        }
        false
    }
    fn acquire(&self, take: usize) {
        if self.try_acquire(take) {
            return;
        }
        /// The highest bit of a ticket marks a writer.
        const WRITER_TICKET: u64 = 1 << 63;
        static TICKET: AtomicU64 = AtomicU64::new(0);
        let address = self as *const _ as usize;
        let ticket = TICKET.fetch_add(1, SeqCst) | if take == WRITER { WRITER_TICKET } else { 0 };
        let _blocking = thread::Blocking::enter();
        let (lock, wake) = queue(address);
        let mut line = lock.lock().unwrap();
        if !line.iter().any(|(a, _)| *a == address) {
            self.0.fetch_add(WAITING);
        }
        line.push((address, ticket));
        loop {
            let mut ahead = line.iter().filter(|(a, _)| *a == address).take_while(|(_, t)| *t != ticket);
            let (my_turn, holders) = match take {
                WRITER => (ahead.next().is_none(), !WAITING),
                _ => (ahead.all(|(_, t)| t & WRITER_TICKET == 0), WRITER),
            };
            // With the waiting bit set, nobody else can take the lock now, only release it.
            if my_turn && self.0.load() & holders == 0 {
                break;
            }
            line = wake.wait(line).unwrap();
        }
        self.0.fetch_add(take);
        line.retain(|(_, t)| *t != ticket);
        if !line.iter().any(|(a, _)| *a == address) {
            self.0.fetch_add(WAITING.wrapping_neg());
        }
        wake.notify_all(); // the next in line may be a reader too
    }
    fn release(&self, take: usize) {
        if self.0.fetch_add(take.wrapping_neg()) - take == WAITING {
            unpark(self as *const _ as usize);
        }
    }
}

unsafe extern "win64" fn InitializeSRWLock(lock: *mut usize) {
    lock.write_unaligned(0);
}
unsafe extern "win64" fn AcquireSRWLockExclusive(lock: *const SrwLock) {
    (*lock).acquire(WRITER)
}
unsafe extern "win64" fn AcquireSRWLockShared(lock: *const SrwLock) {
    (*lock).acquire(READER)
}
unsafe extern "win64" fn ReleaseSRWLockExclusive(lock: *const SrwLock) {
    (*lock).release(WRITER)
}
unsafe extern "win64" fn ReleaseSRWLockShared(lock: *const SrwLock) {
    (*lock).release(READER)
}
unsafe extern "win64" fn TryAcquireSRWLockExclusive(lock: *const SrwLock) -> u8 {
    (*lock).try_acquire(WRITER) as u8
}
unsafe extern "win64" fn TryAcquireSRWLockShared(lock: *const SrwLock) -> u8 {
    (*lock).try_acquire(READER) as u8
}

// --- Condition variables ---

/// Counts wake-ups. Waking one thread wakes them all, which Windows allows:
/// programs must check their condition again anyway.
unsafe fn sleep_on(variable: *const Word, ms: u32, release: impl FnOnce(), acquire: impl FnOnce()) -> Bool {
    let seen = (*variable).load();
    let deadline = sync::deadline(ms);
    release();
    let woken = park(variable as usize, deadline, || (*variable).load() == seen);
    acquire();
    if woken { 1 } else { fail(ERROR_TIMEOUT, 0) }
}
unsafe extern "win64" fn InitializeConditionVariable(variable: *mut usize) {
    variable.write_unaligned(0);
}
unsafe extern "win64" fn SleepConditionVariableCS(
    variable: *const Word, cs: *const CriticalSection, ms: u32,
) -> Bool {
    sleep_on(variable, ms, || (*cs).leave(), || (*cs).enter())
}
unsafe extern "win64" fn SleepConditionVariableSRW(
    variable: *const Word, lock: *const SrwLock, ms: u32, flags: u32,
) -> Bool {
    const CONDITION_VARIABLE_LOCKMODE_SHARED: u32 = 1;
    if flags & CONDITION_VARIABLE_LOCKMODE_SHARED != 0 {
        sleep_on(variable, ms, || (*lock).release(READER), || (*lock).acquire(READER))
    } else {
        sleep_on(variable, ms, || (*lock).release(WRITER), || (*lock).acquire(WRITER))
    }
}
unsafe extern "win64" fn WakeAllConditionVariable(variable: *const Word) {
    (*variable).fetch_add(1);
    unpark(variable as usize);
}
unsafe extern "win64" fn WakeConditionVariable(variable: *const Word) {
    WakeAllConditionVariable(variable)
}

// --- One-time initialization ---

type InitOnceCallback = unsafe extern "win64" fn(*const AtomicUsize, usize, *mut usize) -> Bool;

// The word is 0 before, 1 or 3 during, and `context | 2` after initialization.
const RUNNING: usize = 1;
const DONE: usize = 2;
/// Several threads may initialize at the same time, and the first to complete wins.
const RUNNING_ASYNC: usize = 3;
const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_ASYNC: u32 = 2;
const INIT_ONCE_INIT_FAILED: u32 = 4;
const ERROR_GEN_FAILURE: u32 = 31;

unsafe extern "win64" fn InitOnceInitialize(once: *mut usize) {
    *once = 0;
}
/// `pending` tells the caller to initialize, and then to call InitOnceComplete.
unsafe extern "win64" fn InitOnceBeginInitialize(
    once: *const AtomicUsize, flags: u32, pending: *mut Bool, context: *mut usize,
) -> Bool {
    let once = &*once;
    let asynchronous = flags & INIT_ONCE_ASYNC != 0;
    if flags & INIT_ONCE_CHECK_ONLY != 0 && asynchronous {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    loop {
        let state = once.load(SeqCst);
        if state & 3 == DONE {
            *pending = 0;
            if !context.is_null() {
                *context = state & !3;
            }
            return 1;
        }
        if flags & INIT_ONCE_CHECK_ONLY != 0 {
            return fail(ERROR_GEN_FAILURE, 0);
        }
        let running = if asynchronous { RUNNING_ASYNC } else { RUNNING };
        if (state == RUNNING_ASYNC && asynchronous)
            || (state == 0 && once.compare_exchange(0, running, SeqCst, SeqCst).is_ok())
        {
            *pending = 1;
            return 1;
        }
        match state {
            0 => {} // another thread was faster
            RUNNING if !asynchronous => {
                park(once as *const _ as usize, None, || once.load(SeqCst) == RUNNING);
            }
            _ => return fail(ERROR_INVALID_PARAMETER, 0), // the two modes cannot be mixed
        }
    }
}
unsafe extern "win64" fn InitOnceComplete(once: *const AtomicUsize, flags: u32, context: usize) -> Bool {
    let failed = flags & INIT_ONCE_INIT_FAILED != 0;
    let asynchronous = flags & INIT_ONCE_ASYNC != 0;
    if (failed && (asynchronous || context != 0)) || context & 3 != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let expected = if asynchronous { RUNNING_ASYNC } else { RUNNING };
    let result = if failed { 0 } else { context | DONE };
    match (*once).compare_exchange(expected, result, SeqCst, SeqCst) {
        Ok(_) => {
            unpark(once as usize);
            1
        }
        Err(RUNNING | RUNNING_ASYNC) => fail(ERROR_INVALID_PARAMETER, 0),
        Err(_) => fail(ERROR_GEN_FAILURE, 0),
    }
}
unsafe extern "win64" fn InitOnceExecuteOnce(
    once: *const AtomicUsize, f: InitOnceCallback, parameter: usize, context: *mut usize,
) -> Bool {
    let mut unused = 0;
    let context = if context.is_null() { &mut unused } else { context };
    let mut pending = 0;
    if InitOnceBeginInitialize(once, 0, &mut pending, context) == 0 {
        return 0;
    }
    if pending == 0 {
        return 1;
    }
    if f(once, parameter, context) == 0 {
        InitOnceComplete(once, INIT_ONCE_INIT_FAILED, 0);
        return 0;
    }
    InitOnceComplete(once, 0, *context)
}

/// The same in ntdll.dll, with an NTSTATUS as its result.
unsafe extern "win64" fn RtlRunOnceExecuteOnce(
    once: *const AtomicUsize, f: InitOnceCallback, parameter: usize, context: *mut usize,
) -> u32 {
    const STATUS_UNSUCCESSFUL: u32 = 0xc000_0001;
    if InitOnceExecuteOnce(once, f, parameter, context) == 0 { STATUS_UNSUCCESSFUL } else { 0 }
}

// --- WaitOnAddress ---

unsafe extern "win64" fn WaitOnAddress(address: *const u8, compare: *const u8, size: usize, ms: u32) -> Bool {
    if !matches!(size, 1 | 2 | 4 | 8) || address as usize % size != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let same = || match size {
        1 => (*address.cast::<AtomicU8>()).load(SeqCst) == *compare,
        2 => (*address.cast::<AtomicU16>()).load(SeqCst) == compare.cast::<u16>().read_unaligned(),
        4 => (*address.cast::<AtomicU32>()).load(SeqCst) == compare.cast::<u32>().read_unaligned(),
        _ => (*address.cast::<AtomicUsize>()).load(SeqCst) == compare.cast::<usize>().read_unaligned(),
    };
    if park(address as usize, sync::deadline(ms), same) { 1 } else { fail(ERROR_TIMEOUT, 0) }
}
unsafe extern "win64" fn WakeByAddressAll(address: usize) {
    unpark(address)
}
unsafe extern "win64" fn WakeByAddressSingle(address: usize) {
    unpark(address)
}
