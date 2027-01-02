//! Locks that live in the memory of the program: critical sections, SRW locks,
//! condition variables, one-time initialization and WaitOnAddress.
//!
//! All of them sleep in a table of queues, chosen by address. Whoever changes a value
//! then calls `unpark_one` or `unpark_all`, which takes the lock of the queue. So a change cannot slip in
//! between the last check of a waiter and its sleep.
#![allow(non_snake_case)]
use crate::kernel32::{fail, Bool};
use crate::modules::api;
use crate::{sync, thread};
use std::arch::asm;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::thread::Thread;
use std::time::Instant;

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

/// A thread that waits for something at an address.
struct Sleeper {
    address: usize,
    ticket: u64,
    thread: Thread,
}
/// Sleeping threads in order of arrival.
type Line = Vec<Sleeper>;
static QUEUES: [Mutex<Line>; 64] = [const { Mutex::new(Vec::new()) }; 64];
static TICKET: AtomicU64 = AtomicU64::new(0);

fn queue(address: usize) -> &'static Mutex<Line> {
    &QUEUES[(address >> 3).wrapping_mul(0x9e37_79b9) >> 16 & 63]
}
/// Sleeps if `asleep` holds, until somebody calls `unpark`. Returns false on timeout.
fn park(address: usize, deadline: Option<Instant>, asleep: impl Fn() -> bool) -> bool {
    let ticket = TICKET.fetch_add(1, SeqCst);
    let _blocking = thread::Blocking::enter();
    let mut line = queue(address).lock().unwrap();
    if !asleep() {
        return true;
    }
    line.push(Sleeper { address, ticket, thread: std::thread::current() });
    loop {
        drop(line);
        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        match left {
            Some(left) => std::thread::park_timeout(left),
            None => std::thread::park(),
        }
        line = queue(address).lock().unwrap();
        // Whoever wakes a thread takes it out of the line.
        let Some(i) = line.iter().position(|s| s.ticket == ticket) else { return true };
        if deadline.is_some_and(|d| d <= Instant::now()) {
            line.remove(i);
            return false;
        }
    }
}
/// Wakes the first thread that sleeps at an address.
fn unpark_one(address: usize) {
    let mut line = queue(address).lock().unwrap();
    let first = line.iter().position(|s| s.address == address).map(|i| line.remove(i));
    // It needs the lock next.
    drop(line);
    if let Some(sleeper) = first {
        sleeper.thread.unpark();
    }
}
/// Wakes all threads that sleep at an address.
fn unpark_all(address: usize) {
    let woken: Vec<Sleeper> = queue(address).lock().unwrap().extract_if(.., |s| s.address == address).collect();
    woken.iter().for_each(|s| s.thread.unpark());
}

// --- Critical sections ---

/// The Windows layout: an address, LockCount (which static initializers set to -1), RecursionCount, the owner, a
/// semaphore, and SpinCount. All but the counts are as wide as an address, so the places depend on the program.
#[repr(transparent)]
struct CriticalSection([u8; 0]);
narrow::same!(CriticalSection);
const FREE: i32 = -1;
const LOCKED: i32 = 0;
const CONTENDED: i32 = 1;

impl CriticalSection {
    fn word(&self) -> usize {
        if narrow::is_on() { 4 } else { 8 }
    }
    fn len(&self) -> usize {
        4 * self.word() + 8
    }
    fn address(&self) -> usize {
        self as *const _ as usize + self.word()
    }
    fn state(&self) -> &Word32 {
        unsafe { &*(self.address() as *const Word32) }
    }
    fn recursion(&self) -> &Word32 {
        unsafe { &*((self.address() + 4) as *const Word32) }
    }
    fn owner(&self) -> &Word {
        unsafe { &*((self.address() + 8) as *const Word) }
    }
    /// Games enter and leave thousands of times in a frame. Only the state needs atomic changes, which are slow:
    /// the count and the owner belong to the thread that is inside, and others only see that they are not the owner.
    fn try_enter(&self) -> bool {
        let me = thread::current_id() as usize;
        if self.owner().load() != me {
            // Only looking first keeps the memory shared while many threads wait.
            if self.state().get() != FREE || !self.state().replace(FREE, LOCKED) {
                return false;
            }
            self.owner().set(me);
        }
        self.recursion().set(self.recursion().get().wrapping_add(1));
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
        while self.state().swap(CONTENDED) != FREE {
            park(self.address(), None, || self.state().fetch_add(0) == CONTENDED);
        }
        self.owner().set(thread::current_id() as usize);
        self.recursion().set(1);
    }
    fn leave(&self) {
        let left = self.recursion().get().wrapping_sub(1);
        self.recursion().set(left);
        if left != 0 {
            return;
        }
        self.owner().set(0);
        if self.state().swap(FREE) == CONTENDED {
            unpark_one(self.address());
        }
    }
}

unsafe extern "win64" fn InitializeCriticalSection(cs: *mut CriticalSection) {
    let (start, word) = (cs.cast::<u8>(), (*cs).word());
    start.write_bytes(0, (*cs).len());
    start.write_bytes(0xff, word); // "no debug information"
    (*cs).state().swap(FREE);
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
    cs.cast::<u8>().write_bytes(0, (*cs).word());
}

// --- Words that may be unaligned ---

/// Critical sections in packed structures still need atomic access to each 32-bit counter.
#[repr(transparent)]
struct Word32(UnsafeCell<[u8; 4]>);

impl Word32 {
    fn get(&self) -> i32 {
        unsafe { (self as *const Word32).cast::<i32>().read_unaligned() }
    }
    fn set(&self, v: i32) {
        unsafe { self.0.get().cast::<i32>().write_unaligned(v) }
    }
    fn fetch_add(&self, mut v: i32) -> i32 {
        unsafe { asm!("lock xadd [{}], {:e}", in(reg) self, inout(reg) v, options(nostack)) };
        v
    }
    fn swap(&self, mut v: i32) -> i32 {
        unsafe { asm!("xchg [{}], {:e}", in(reg) self, inout(reg) v, options(nostack)) };
        v
    }
    fn replace(&self, expected: i32, new: i32) -> bool {
        let mut seen = expected;
        unsafe { asm!("lock cmpxchg [{}], {:e}", in(reg) self, in(reg) new, inout("eax") seen, options(nostack)) };
        seen == expected
    }
}

/// An atomic word at any address, as wide as an address of the program. Windows programs may put SRW locks and
/// condition variables in packed structures, while Rust atomics must be aligned.
#[repr(transparent)]
struct Word(UnsafeCell<[u8; 4]>);
narrow::same!(Word);

impl Word {
    fn store(&self, v: usize) {
        unsafe {
            if narrow::is_on() {
                asm!("xchg [{}], {:e}", in(reg) self, inout(reg) v => _, options(nostack))
            } else {
                asm!("xchg [{}], {}", in(reg) self, inout(reg) v => _, options(nostack))
            }
        }
    }
    /// Whether the processor reads and writes it in one piece without a locked instruction.
    fn is_aligned(&self) -> bool {
        self as *const Word as usize % if narrow::is_on() { 4 } else { 8 } == 0
    }
    fn load(&self) -> usize {
        if !self.is_aligned() {
            return self.fetch_add(0);
        }
        let v: usize;
        unsafe {
            if narrow::is_on() {
                asm!("mov {:e}, [{}]", out(reg) v, in(reg) self, options(nostack, preserves_flags, readonly));
            } else {
                asm!("mov {}, [{}]", out(reg) v, in(reg) self, options(nostack, preserves_flags, readonly));
            }
        }
        v
    }
    /// Stores without waiting until other threads can see it. What follows has to be a locked instruction, or
    /// nobody else may depend on the value.
    fn set(&self, v: usize) {
        if !self.is_aligned() {
            return self.store(v);
        }
        unsafe {
            if narrow::is_on() {
                asm!("mov [{}], {:e}", in(reg) self, in(reg) v, options(nostack, preserves_flags));
            } else {
                asm!("mov [{}], {}", in(reg) self, in(reg) v, options(nostack, preserves_flags));
            }
        }
    }
    /// Returns the previous value.
    fn fetch_add(&self, mut v: usize) -> usize {
        unsafe {
            if narrow::is_on() {
                asm!("lock xadd [{}], {:e}", in(reg) self, inout(reg) v, options(nostack));
                return v & 0xffff_ffff;
            }
            asm!("lock xadd [{}], {}", in(reg) self, inout(reg) v, options(nostack));
        }
        v
    }
    fn compare_exchange(&self, expected: usize, new: usize) -> Result<usize, usize> {
        let mut seen = expected;
        unsafe {
            if narrow::is_on() {
                asm!("lock cmpxchg [{}], {:e}", in(reg) self, in(reg) new, inout("rax") seen, options(nostack));
                seen &= 0xffff_ffff;
            } else {
                asm!("lock cmpxchg [{}], {}", in(reg) self, in(reg) new, inout("rax") seen, options(nostack));
            }
        }
        if seen == expected { Ok(seen) } else { Err(seen) }
    }
}

// --- SRW locks ---

/// One word, zero when free: a writer bit, a "somebody waits" bit, and a count of readers.
/// The waiting bit is set as long as the line for this lock is not empty.
/// Waiting threads get the lock in order of arrival, and readers that are next to each other share it. Writers that
/// have just come may be faster, as in Windows: otherwise each change of the owner would need a sleep and a wake-up
/// as soon as one thread waits, and threads that take the lock often would do little else.
#[repr(transparent)]
struct SrwLock(Word);
narrow::same!(SrwLock);
const WRITER: usize = 1;
const WAITING: usize = 2;
const READER: usize = 4;

impl SrwLock {
    /// Takes a free lock. Readers that have just come never overtake waiting threads, since together they could keep
    /// a writer out forever.
    fn try_acquire(&self, take: usize) -> bool {
        self.take_unless(if take == WRITER { !WAITING } else { WRITER | WAITING }, take)
    }
    /// Takes the lock if none of these bits is set.
    fn take_unless(&self, blockers: usize, take: usize) -> bool {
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
        // Most owners are done long before a thread could fall asleep.
        for _ in 0..100 {
            if self.try_acquire(take) {
                return;
            }
            std::hint::spin_loop();
        }
        /// The highest bit of a ticket marks a writer.
        const WRITER_TICKET: u64 = 1 << 63;
        let address = self as *const _ as usize;
        let ticket = TICKET.fetch_add(1, SeqCst) | if take == WRITER { WRITER_TICKET } else { 0 };
        let _blocking = thread::Blocking::enter();
        let mut line = queue(address).lock().unwrap();
        if !line.iter().any(|s| s.address == address) {
            self.0.fetch_add(WAITING);
        }
        line.push(Sleeper { address, ticket, thread: std::thread::current() });
        loop {
            let mut ahead = line.iter().filter(|s| s.address == address).take_while(|s| s.ticket != ticket);
            let (my_turn, holders) = match take {
                WRITER => (ahead.next().is_none(), !WAITING),
                _ => (ahead.all(|s| s.ticket & WRITER_TICKET == 0), WRITER),
            };
            // A writer that was faster wakes the first in line when it releases the lock.
            if my_turn && self.take_unless(holders, take) {
                break;
            }
            drop(line);
            std::thread::park();
            line = queue(address).lock().unwrap();
        }
        line.retain(|s| s.ticket != ticket);
        match line.iter().find(|s| s.address == address) {
            None => {
                self.0.fetch_add(WAITING.wrapping_neg());
            }
            // Readers that are next to each other share the lock.
            Some(next) if take == READER && next.ticket & WRITER_TICKET == 0 => next.thread.unpark(),
            Some(_) => {}
        }
    }
    fn release(&self, take: usize) {
        if self.0.fetch_add(take.wrapping_neg()) - take == WAITING {
            // The first in line stays there until it has the lock.
            let address = self as *const _ as usize;
            let line = queue(address).lock().unwrap();
            let next = line.iter().find(|s| s.address == address).map(|s| s.thread.clone());
            drop(line);
            next.iter().for_each(Thread::unpark);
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

/// Counts wake-ups, so that none gets lost between the release of the lock and the sleep.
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
    unpark_all(variable as usize);
}
unsafe extern "win64" fn WakeConditionVariable(variable: *const Word) {
    (*variable).fetch_add(1);
    unpark_one(variable as usize);
}

// --- One-time initialization ---

type InitOnceCallback = unsafe extern "win64" fn(*const Word, usize, *mut usize) -> Bool;

// The word is 0 before, 1 or 3 during, and `context | 2` after initialization.
const RUNNING: usize = 1;
const DONE: usize = 2;
/// Several threads may initialize at the same time, and the first to complete wins.
const RUNNING_ASYNC: usize = 3;
const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_ASYNC: u32 = 2;
const INIT_ONCE_INIT_FAILED: u32 = 4;
const ERROR_GEN_FAILURE: u32 = 31;

unsafe extern "win64" fn InitOnceInitialize(once: *const Word) {
    (*once).store(0);
}
/// `pending` tells the caller to initialize, and then to call InitOnceComplete.
unsafe extern "win64" fn InitOnceBeginInitialize(
    once: *const Word, flags: u32, pending: *mut Bool, context: *mut usize,
) -> Bool {
    let once = &*once;
    let asynchronous = flags & INIT_ONCE_ASYNC != 0;
    if flags & INIT_ONCE_CHECK_ONLY != 0 && asynchronous {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    loop {
        let state = once.load();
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
            || (state == 0 && once.compare_exchange(0, running).is_ok())
        {
            *pending = 1;
            return 1;
        }
        match state {
            0 => {} // another thread was faster
            RUNNING if !asynchronous => {
                park(once as *const _ as usize, None, || once.load() == RUNNING);
            }
            _ => return fail(ERROR_INVALID_PARAMETER, 0), // the two modes cannot be mixed
        }
    }
}
unsafe extern "win64" fn InitOnceComplete(once: *const Word, flags: u32, context: usize) -> Bool {
    let failed = flags & INIT_ONCE_INIT_FAILED != 0;
    let asynchronous = flags & INIT_ONCE_ASYNC != 0;
    if (failed && (asynchronous || context != 0)) || context & 3 != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let expected = if asynchronous { RUNNING_ASYNC } else { RUNNING };
    let result = if failed { 0 } else { context | DONE };
    match (*once).compare_exchange(expected, result) {
        Ok(_) => {
            unpark_all(once as usize);
            1
        }
        Err(RUNNING | RUNNING_ASYNC) => fail(ERROR_INVALID_PARAMETER, 0),
        Err(_) => fail(ERROR_GEN_FAILURE, 0),
    }
}
unsafe extern "win64" fn InitOnceExecuteOnce(
    once: *const Word, f: InitOnceCallback, parameter: usize, context: *mut usize,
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
    once: *const Word, f: InitOnceCallback, parameter: usize, context: *mut usize,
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
    unpark_all(address)
}
unsafe extern "win64" fn WakeByAddressSingle(address: usize) {
    unpark_one(address)
}
