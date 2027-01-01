//! Heaps, the process and its threads, processors, resources, and the console.
use super::child::{CreateProcessA, CreateProcessW};
use super::child::{DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, UpdateProcThreadAttribute};
use super::parent;
use super::system::{copy_or_size, wide};
use super::{fail, heap, str_a, str_w, to_fd, Bool};
use super::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use super::ERROR_NOT_SUPPORTED;
use crate::exceptions::context::{restore, Context, RtlCaptureContext, RSP};
use crate::modules::{api, Handle};
use crate::sync::{self, objects, Kind, CURRENT_PROCESS};
use crate::{loader, sys, thread};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

const STILL_ACTIVE: u32 = 259;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;

api! {
    HeapCreate HeapDestroy HeapReAlloc HeapSize RtlReAllocateHeap RtlSizeHeap HeapValidate HeapCompact HeapLock HeapUnlock HeapSetInformation HeapQueryInformation
    GetProcessPriorityBoost SetProcessPriorityBoost
    EncodePointer DecodePointer EncodeSystemPointer DecodeSystemPointer ReadProcessMemory
    IsBadReadPtr IsBadWritePtr IsBadCodePtr IsBadStringPtrA IsBadStringPtrW VirtualLock VirtualUnlock GetLargePageMinimum
    InitializeSListHead InterlockedPushEntrySList InterlockedPopEntrySList InterlockedFlushSList QueryDepthSList RtlInterlockedFlushSList
    InterlockedPushListSList InterlockedPushListSListEx GetProcessHeaps Heap32ListFirst Heap32ListNext Heap32First Heap32Next
    SetConsoleCursorPosition
    
    IsProcessorFeaturePresent GetLogicalProcessorInformation GetLogicalProcessorInformationEx
    GetNumaHighestNodeNumber GetActiveProcessorCount GetActiveProcessorGroupCount GetMaximumProcessorCount
    GetCurrentProcessorNumberEx GetThreadGroupAffinity SetThreadGroupAffinity FlushProcessWriteBuffers
    GetCurrentProcessorNumber SetThreadAffinityMask SetProcessAffinityMask SetThreadIdealProcessor
    OpenProcess OpenThread GetProcessId GetExitCodeProcess GetProcessTimes GetThreadTimes GetProcessHandleCount
    IsProcessInJob QueryInformationJobObject
    WerRegisterRuntimeExceptionModule WerUnregisterRuntimeExceptionModule
    GetPriorityClass SetPriorityClass GetProcessWorkingSetSize SetProcessWorkingSetSize IsWow64Process IsWow64Process2
    GetThreadContext TerminateThread SetThreadErrorMode GetErrorMode CreateProcessA CreateProcessW
    SetProcessShutdownParameters ProcessIdToSessionId SetThreadDescription SetThreadPriorityBoost GetThreadPriorityBoost
    EnumProcesses K32EnumProcesses K32EnumProcessModules K32EnumProcessModulesEx K32GetModuleFileNameExA K32GetModuleFileNameExW
    K32GetModuleBaseNameA K32GetModuleBaseNameW K32GetModuleInformation K32GetProcessMemoryInfo
    K32EnumPageFilesA K32EnumPageFilesW EnumPageFilesA EnumPageFilesW
    K32GetMappedFileNameA K32GetMappedFileNameW GetMappedFileNameA GetMappedFileNameW
    K32GetProcessImageFileNameA K32GetProcessImageFileNameW GetProcessImageFileNameA GetProcessImageFileNameW
    EnumProcessModules GetModuleFileNameExA GetModuleFileNameExW GetModuleBaseNameA GetModuleBaseNameW
    GetModuleInformation GetProcessMemoryInfo QueryFullProcessImageNameA QueryFullProcessImageNameW
    RegisterAppStateChangeNotification UnregisterAppStateChangeNotification LockFile UnlockFile LockFileEx UnlockFileEx
    GetSystemTimes SetThreadStackGuarantee GetEnabledXStateFeatures InitializeContext CancelSynchronousIo
    CreatePipe InitializeProcThreadAttributeList UpdateProcThreadAttribute DeleteProcThreadAttributeList
    SetThreadContext FindResourceExA EnumResourceLanguagesA EnumResourceTypesA
    FindResourceA FindResourceW FindResourceExW LoadResource LockResource SizeofResource FreeResource
    GetComputerNameA GetComputerNameW GetComputerNameExA GetComputerNameExW WTSGetActiveConsoleSessionId GetProductInfo SetDllDirectoryA SetDllDirectoryW GetDllDirectoryW SetDefaultDllDirectories
    AddDllDirectory SetHandleInformation GetHandleInformation SetHandleCount SetStdHandle
    ExpandEnvironmentStringsA ExpandEnvironmentStringsW GetEnvironmentStrings GetEnvironmentStringsW
    FreeEnvironmentStringsA FreeEnvironmentStringsW DebugBreak
    ReadConsoleW AllocConsole AttachConsole FreeConsole GetConsoleWindow GetConsoleMode SetConsoleMode GetConsoleCP GetConsoleOutputCP
    SetConsoleCP SetConsoleOutputCP SetConsoleCtrlHandler GetConsoleScreenBufferInfo SetConsoleTextAttribute
    SetConsoleTitleA SetConsoleTitleW SetConsoleScreenBufferSize SetConsoleWindowInfo
}

extern "C" {
    fn getrusage(who: c_int, out: *mut Usage) -> c_int;
    fn clock_gettime(clock: c_int, out: *mut [i64; 2]) -> c_int;
    fn isatty(fd: c_int) -> c_int;
}

// --- Heaps. All of them are the one of macOS, except for those in `heap`. ---

unsafe extern "win64" fn HeapCreate(flags: u32, _size: usize, _max: usize) -> Handle {
    const ENABLE_EXECUTE: u32 = 0x4_0000;
    static CREATED: AtomicUsize = AtomicUsize::new(2);
    let is_executable = flags & ENABLE_EXECUTE != 0;
    if is_executable || heap::wants_low() { heap::create(is_executable) } else { CREATED.fetch_add(1, SeqCst) }
}
/// Only the heap of the process is listed. The others have no memory of their own either.
unsafe extern "win64" fn GetProcessHeaps(room: u32, out: *mut Handle) -> u32 {
    if room > 0 && !out.is_null() {
        *out = super::GetProcessHeap();
    }
    1
}
// For tools that list all blocks of memory. macOS keeps its blocks in another way, so there is nothing to list.
const ERROR_NO_MORE_FILES: u32 = 18;
unsafe extern "win64" fn Heap32ListFirst(_snapshot: Handle, _out: usize) -> Bool {
    fail(ERROR_NO_MORE_FILES, 0)
}
unsafe extern "win64" fn Heap32ListNext(_snapshot: Handle, _out: usize) -> Bool {
    fail(ERROR_NO_MORE_FILES, 0)
}
unsafe extern "win64" fn Heap32First(_out: usize, _process: u32, _heap: usize) -> Bool {
    fail(ERROR_NO_MORE_FILES, 0)
}
unsafe extern "win64" fn Heap32Next(_out: usize) -> Bool {
    fail(ERROR_NO_MORE_FILES, 0)
}
/// Programs may destroy a heap instead of freeing its blocks. Those are lost.
unsafe extern "win64" fn HeapDestroy(heap: Handle) -> Bool {
    if heap::has_own_pages(heap) && !heap::destroy(heap) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    1
}
unsafe extern "win64" fn HeapReAlloc(heap: Handle, flags: u32, p: *mut c_void, n: usize) -> *mut c_void {
    const ZERO_MEMORY: u32 = 8;
    const IN_PLACE_ONLY: u32 = 0x10;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    if heap::has_own_pages(heap) {
        let Some(old) = heap::size(heap, p as usize) else { return fail(ERROR_INVALID_PARAMETER, std::ptr::null_mut()) };
        if flags & IN_PLACE_ONLY != 0 {
            return if n <= old { p } else { std::ptr::null_mut() };
        }
        let new = heap::allocate(heap, n) as *mut u8;
        if !new.is_null() {
            std::ptr::copy_nonoverlapping(p as *const u8, new, old.min(n));
            if flags & ZERO_MEMORY != 0 && n > old {
                new.add(old).write_bytes(0, n - old);
            }
            heap::free(heap, p as usize);
        }
        return new as *mut c_void;
    }
    let old = sys::malloc_size(p);
    if flags & IN_PLACE_ONLY != 0 {
        return if n <= old { p } else { std::ptr::null_mut() };
    }
    let new = sys::realloc(p, n.max(1));
    if flags & ZERO_MEMORY != 0 && !new.is_null() && n > old {
        std::ptr::write_bytes((new as *mut u8).add(old), 0, n - old);
    }
    new
}
unsafe extern "win64" fn HeapSize(heap: Handle, _flags: u32, p: *mut c_void) -> usize {
    if heap::has_own_pages(heap) {
        return heap::size(heap, p as usize).unwrap_or(usize::MAX);
    }
    if p.is_null() { usize::MAX } else { sys::malloc_size(p) }
}
unsafe extern "win64" fn RtlReAllocateHeap(heap: Handle, flags: u32, p: *mut c_void, n: usize) -> *mut c_void {
    HeapReAlloc(heap, flags, p, n)
}
unsafe extern "win64" fn RtlSizeHeap(heap: Handle, flags: u32, p: *mut c_void) -> usize {
    HeapSize(heap, flags, p)
}
unsafe extern "win64" fn HeapValidate(_heap: Handle, _flags: u32, _p: usize) -> Bool {
    1
}
unsafe extern "win64" fn HeapCompact(_heap: Handle, _flags: u32) -> usize {
    1 << 24
}
/// Every call to a heap is safe on its own, and nothing can be read from its inside, so there is nothing to lock.
unsafe extern "win64" fn HeapLock(_heap: Handle) -> Bool {
    1
}
unsafe extern "win64" fn HeapUnlock(_heap: Handle) -> Bool {
    1
}
unsafe extern "win64" fn GetProcessPriorityBoost(_process: Handle, is_disabled: *mut Bool) -> Bool {
    *is_disabled = 0;
    1
}
unsafe extern "win64" fn SetProcessPriorityBoost(_process: Handle, _disable: Bool) -> Bool {
    1
}
unsafe extern "win64" fn HeapSetInformation(_heap: Handle, _what: u32, _value: usize, _len: usize) -> Bool {
    1
}
unsafe extern "win64" fn HeapQueryInformation(_heap: Handle, _what: u32, out: *mut u32, len: usize, needed: *mut usize) -> Bool {
    const LOW_FRAGMENTATION: u32 = 2;
    if !needed.is_null() {
        *needed = 4;
    }
    if len < 4 {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    *out = LOW_FRAGMENTATION;
    1
}

// Windows hides pointers with a secret number. That is not needed for programs to work.
unsafe extern "win64" fn EncodePointer(p: usize) -> usize {
    p
}
unsafe extern "win64" fn DecodePointer(p: usize) -> usize {
    p
}
unsafe extern "win64" fn EncodeSystemPointer(p: usize) -> usize {
    p
}
unsafe extern "win64" fn DecodeSystemPointer(p: usize) -> usize {
    p
}

/// Whether all pages of a range allow the access.
pub fn accessible(at: usize, len: usize, protection: i32) -> bool {
    let end = at.saturating_add(len.max(1));
    let mut next = at;
    while next < end {
        match sys::region(next) {
            Some(r) if r.start <= next && r.prot & protection == protection => next = r.start + r.size,
            _ => return false,
        }
    }
    true
}
unsafe extern "win64" fn IsBadReadPtr(p: usize, len: usize) -> Bool {
    (len > 0 && !accessible(p, len, sys::PROT_READ)) as Bool
}
unsafe extern "win64" fn IsBadWritePtr(p: usize, len: usize) -> Bool {
    (len > 0 && !accessible(p, len, sys::PROT_WRITE)) as Bool
}
unsafe extern "win64" fn IsBadCodePtr(p: usize) -> Bool {
    !accessible(p, 1, sys::PROT_READ) as Bool
}
unsafe fn is_bad_string<T: PartialEq + Default>(p: usize, max: usize) -> Bool {
    if max == 0 {
        return 0;
    }
    if p == 0 {
        return 1;
    }
    let width = std::mem::size_of::<T>();
    let mut end = 0usize;
    for i in 0..max {
        let Some(at) = p.checked_add(i * width) else { return 1 };
        let Some(after) = at.checked_add(width) else { return 1 };
        if after > end {
            match sys::region(at) {
                Some(r) if r.start <= at && r.prot & sys::PROT_READ != 0 => end = r.start + r.size,
                _ => return 1,
            }
            if after > end && !accessible(at, width, sys::PROT_READ) {
                return 1;
            }
        }
        if std::ptr::read_unaligned(at as *const T) == T::default() {
            return 0;
        }
    }
    0
}
unsafe extern "win64" fn IsBadStringPtrA(p: usize, max: usize) -> Bool {
    is_bad_string::<u8>(p, max)
}
unsafe extern "win64" fn IsBadStringPtrW(p: usize, max: usize) -> Bool {
    is_bad_string::<u16>(p, max)
}
pub unsafe extern "win64" fn ReadProcessMemory(process: Handle, at: usize, out: *mut u8, len: usize, done: *mut usize) -> Bool {
    const ERROR_PARTIAL_COPY: u32 = 299;
    if let Some(parent) = parent::by_handle(process) {
        let mut data = Vec::new();
        // A length without sense must not end this program.
        let is_read = data.try_reserve_exact(len).is_ok() && {
            data.resize(len, 0);
            parent.read(at, &mut data)
        };
        if !done.is_null() {
            *done = if is_read { len } else { 0 };
        }
        if !is_read {
            return fail(ERROR_PARTIAL_COPY, 0);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), out, len);
        return 1;
    }
    if !is_own(process) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let readable = accessible(at, len, sys::PROT_READ);
    if !done.is_null() {
        *done = if readable { len } else { 0 };
    }
    if !readable {
        return fail(ERROR_PARTIAL_COPY, 0);
    }
    std::ptr::copy_nonoverlapping(at as *const u8, out, len);
    1
}
unsafe extern "win64" fn VirtualLock(_at: usize, _len: usize) -> Bool {
    1
}
unsafe extern "win64" fn VirtualUnlock(_at: usize, _len: usize) -> Bool {
    1
}
/// Zero means that there are no large pages.
unsafe extern "win64" fn GetLargePageMinimum() -> usize {
    0
}

// --- Lists that several threads use at once ---

/// Windows keeps the pointer and the length in one number, and changes it without a lock.
#[repr(C)]
struct ListHead {
    first: *mut ListEntry,
    len: usize,
}
narrow::unknown!(ListHead);
#[repr(C)]
struct ListEntry {
    next: *mut ListEntry,
}
narrow::unknown!(ListEntry);
static LISTS: Mutex<()> = Mutex::new(());

unsafe extern "win64" fn InitializeSListHead(list: *mut ListHead) {
    list.write(ListHead { first: std::ptr::null_mut(), len: 0 });
}
/// Returns the entry that was the first one before.
unsafe extern "win64" fn InterlockedPushEntrySList(list: *mut ListHead, entry: *mut ListEntry) -> *mut ListEntry {
    let _lock = LISTS.lock().unwrap();
    let old = (*list).first;
    (*entry).next = old;
    ((*list).first, (*list).len) = (entry, (*list).len + 1);
    old
}
/// Puts a chain of entries in front at once. Its entries are linked already, except for the last one.
unsafe extern "win64" fn InterlockedPushListSListEx(
    list: *mut ListHead, first: *mut ListEntry, last: *mut ListEntry, count: u32,
) -> *mut ListEntry {
    let _lock = LISTS.lock().unwrap();
    let old = (*list).first;
    (*last).next = old;
    ((*list).first, (*list).len) = (first, (*list).len + count as usize);
    old
}
/// The older name of the same function.
unsafe extern "win64" fn InterlockedPushListSList(
    list: *mut ListHead, first: *mut ListEntry, last: *mut ListEntry, count: u32,
) -> *mut ListEntry {
    InterlockedPushListSListEx(list, first, last, count)
}
unsafe extern "win64" fn InterlockedPopEntrySList(list: *mut ListHead) -> *mut ListEntry {
    let _lock = LISTS.lock().unwrap();
    let first = (*list).first;
    if !first.is_null() {
        ((*list).first, (*list).len) = ((*first).next, (*list).len - 1);
    }
    first
}
unsafe extern "win64" fn InterlockedFlushSList(list: *mut ListHead) -> *mut ListEntry {
    let _lock = LISTS.lock().unwrap();
    (*list).len = 0;
    std::mem::replace(&mut (*list).first, std::ptr::null_mut())
}
unsafe extern "win64" fn RtlInterlockedFlushSList(list: *mut ListHead) -> *mut ListEntry {
    InterlockedFlushSList(list)
}
unsafe extern "win64" fn QueryDepthSList(list: *const ListHead) -> u16 {
    let _lock = LISTS.lock().unwrap();
    (*list).len as u16
}

// --- Processors ---

pub fn processors() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32).min(64)
}
pub fn all_processors() -> usize {
    usize::MAX >> (64 - processors())
}
pub fn has_feature(feature: u32) -> bool {
    match feature {
        2 | 3 | 6 | 8 | 10 | 12 | 14 => true, // cmpxchg8b, MMX, SSE, rdtsc, SSE2, NX, cmpxchg16b
        13 => is_x86_feature_detected!("sse3"),
        17 => is_x86_feature_detected!("xsave"),
        28 => is_x86_feature_detected!("rdrand"),
        36 => is_x86_feature_detected!("ssse3"),
        37 => is_x86_feature_detected!("sse4.1"),
        38 => is_x86_feature_detected!("sse4.2"),
        39 => is_x86_feature_detected!("avx"),
        40 => is_x86_feature_detected!("avx2"),
        _ => false, // among them __fastfail, which we do not handle
    }
}
unsafe extern "win64" fn IsProcessorFeaturePresent(feature: u32) -> Bool {
    has_feature(feature) as Bool
}
const RELATION_CORE: u32 = 0;
const RELATION_NUMA_NODE: u32 = 1;
const RELATION_GROUP: u32 = 4;
const RELATION_ALL: u32 = 0xffff;

/// Every logical processor counts as a core.
/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION
#[repr(C)]
struct Processors {
    mask: usize,
    relation: u32,
    more: [u64; 2],
}
narrow::shape!(Processors { mask: usize, relation: u32, more: [u64; 2] });
unsafe extern "win64" fn GetLogicalProcessorInformation(out: narrow::List<Processors>, len: *mut u32) -> Bool {
    let entry = |mask, relation| Processors { mask, relation, more: [0; 2] };
    let mut list: Vec<Processors> = (0..processors()).map(|i| entry(1 << i, RELATION_CORE)).collect();
    list.push(entry(all_processors() as usize, RELATION_NUMA_NODE));
    let needed = (list.len() * narrow::types::size::<Processors>()) as u32;
    let room = std::mem::replace(&mut *len, needed);
    if room < needed {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    list.into_iter().enumerate().for_each(|(i, entry)| out.set(i, entry));
    1
}
unsafe extern "win64" fn GetLogicalProcessorInformationEx(relation: u32, out: *mut u64, len: *mut u32) -> Bool {
    let mut data: Vec<u64> = Vec::new();
    if matches!(relation, RELATION_CORE | RELATION_ALL) {
        for i in 0..processors() {
            // The size, flags and class of the core, the number of groups, and the mask with its group.
            data.extend([u64::from(RELATION_CORE) | 48 << 32, 0, 0, 1 << 48, 1 << i, 0]);
        }
    }
    if matches!(relation, RELATION_NUMA_NODE | RELATION_ALL) {
        data.extend([u64::from(RELATION_NUMA_NODE) | 48 << 32, 0, 0, 0, all_processors() as u64, 0]);
    }
    if matches!(relation, RELATION_GROUP | RELATION_ALL) {
        let count = u64::from(processors());
        data.extend([u64::from(RELATION_GROUP) | 80 << 32, 1 | 1 << 16, 0, 0]);
        data.extend([count | count << 8, 0, 0, 0, 0, all_processors() as u64]);
    }
    let needed = (data.len() * 8) as u32;
    let room = std::mem::replace(&mut *len, needed);
    if room < needed {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    1
}
unsafe extern "win64" fn GetNumaHighestNodeNumber(out: *mut u32) -> Bool {
    *out = 0;
    1
}
unsafe extern "win64" fn GetActiveProcessorCount(_group: u16) -> u32 {
    processors()
}
unsafe extern "win64" fn GetMaximumProcessorCount(_group: u16) -> u32 {
    processors()
}
unsafe extern "win64" fn GetActiveProcessorGroupCount() -> u16 {
    1
}
/// macOS does not tell, so every thread seems to stay on a processor of its own.
unsafe extern "win64" fn GetCurrentProcessorNumber() -> u32 {
    thread::current_id() / 4 % processors()
}
unsafe extern "win64" fn GetCurrentProcessorNumberEx(out: *mut [u16; 2]) {
    *out = [0, GetCurrentProcessorNumber() as u16]; // the group and the number
}
// macOS chooses the processors itself.
/// GROUP_AFFINITY. All but the first of the small numbers have no meaning.
#[repr(C)]
struct GroupAffinity {
    mask: usize,
    group: [u16; 4],
}
narrow::shape!(GroupAffinity { mask: usize, group: [u16; 4] });
unsafe extern "win64" fn GetThreadGroupAffinity(_thread: Handle, out: *mut GroupAffinity) -> Bool {
    *out = GroupAffinity { mask: all_processors() as usize, group: [0; 4] };
    1
}
unsafe extern "win64" fn SetThreadGroupAffinity(thread: Handle, _new: *const GroupAffinity, old: *mut GroupAffinity) -> Bool {
    if old.is_null() { 1 } else { GetThreadGroupAffinity(thread, old) }
}
/// Makes all other threads of the process see what this one has written before.
unsafe extern "win64" fn FlushProcessWriteBuffers() {
    // Taking a page away interrupts every processor that runs the process, which is a barrier for each.
    static PAGE: Mutex<usize> = Mutex::new(0);
    const SIZE: usize = 0x4000;
    let mut page = PAGE.lock().unwrap();
    if *page == 0 {
        *page = sys::map_anon(0, SIZE, sys::PROT_READ | sys::PROT_WRITE).unwrap_or(0);
    }
    if *page != 0 {
        sys::mprotect(*page as *mut c_void, SIZE, sys::PROT_READ | sys::PROT_WRITE);
        std::ptr::write_volatile(*page as *mut u8, 1);
        sys::mprotect(*page as *mut c_void, SIZE, sys::PROT_READ);
    }
    std::sync::atomic::fence(SeqCst);
}
unsafe extern "win64" fn SetThreadAffinityMask(_thread: Handle, _mask: usize) -> usize {
    all_processors()
}
unsafe extern "win64" fn SetProcessAffinityMask(_process: Handle, _mask: usize) -> Bool {
    1
}
unsafe extern "win64" fn SetThreadIdealProcessor(_thread: Handle, _processor: u32) -> u32 {
    0
}

// --- Processes and threads. Children are visible through their handles. ---

struct Process;

// Runtimes register a module and a context during startup. There is no external WER service on macOS.
static REPORTERS: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());
unsafe extern "win64" fn WerRegisterRuntimeExceptionModule(path: *const u16, context: usize) -> u32 {
    if path.is_null() || *path == 0 {
        return 0x8007_0057;
    }
    let mut reporters = REPORTERS.lock().unwrap();
    let entry = (str_w(path).to_lowercase(), context);
    if !reporters.contains(&entry) {
        reporters.push(entry);
    }
    0
}
unsafe extern "win64" fn WerUnregisterRuntimeExceptionModule(path: *const u16, context: usize) -> u32 {
    if path.is_null() || *path == 0 {
        return 0x8007_0057;
    }
    let mut reporters = REPORTERS.lock().unwrap();
    let entry = (str_w(path).to_lowercase(), context);
    let Some(i) = reporters.iter().position(|r| *r == entry) else { return 0x8007_0490 };
    reporters.remove(i);
    0
}

// Suttung does not assign processes to Windows jobs.
unsafe extern "win64" fn IsProcessInJob(process: Handle, job: Handle, out: *mut Bool) -> Bool {
    if job != 0 || GetProcessId(process) == 0 {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    *out = 0;
    1
}
unsafe extern "win64" fn QueryInformationJobObject(
    job: Handle, _class: u32, _info: usize, _size: u32, _written: usize,
) -> Bool {
    fail(if job == 0 { ERROR_ACCESS_DENIED } else { ERROR_INVALID_HANDLE }, 0)
}

pub fn is_own(process: Handle) -> bool {
    process == CURRENT_PROCESS || sync::other::<Process>(process).is_some()
}
unsafe extern "win64" fn OpenProcess(_access: u32, _inherit: Bool, id: u32) -> Handle {
    if parent::get().is_some_and(|p| p.id == id) {
        return parent::open();
    }
    if id != std::process::id() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    sync::create(None, Kind::Other(Arc::new(Process)))
}
unsafe extern "win64" fn OpenThread(_access: u32, _inherit: Bool, id: u32) -> Handle {
    match thread::by_id(id) {
        Some(object) => objects().add(object),
        None => fail(ERROR_INVALID_PARAMETER, 0),
    }
}
unsafe extern "win64" fn GetProcessId(process: Handle) -> u32 {
    if let Some(child) = objects().get(process) {
        if let Kind::Child { id, .. } = *child.kind() {
            return id;
        }
    }
    if let Some(parent) = parent::by_handle(process) {
        return parent.id;
    }
    if is_own(process) { std::process::id() } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn GetExitCodeProcess(process: Handle, out: *mut u32) -> Bool {
    if let Some(child) = objects().get(process) {
        if let Kind::Child { exit_code, .. } = *child.kind() {
            *out = exit_code.unwrap_or(STILL_ACTIVE);
            return 1;
        }
    }
    if !is_own(process) && parent::by_handle(process).is_none() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    *out = STILL_ACTIVE;
    1
}
#[repr(C)]
#[derive(Default)]
struct Usage {
    user: [i64; 2],
    system: [i64; 2],
    largest: i64,
    page_reclaims: i64,
    page_faults: i64,
    others: [i64; 11],
}
fn usage() -> Usage {
    let mut usage = Usage::default();
    unsafe { getrusage(0, &mut usage) };
    usage
}
/// Seconds and microseconds (in an i32) to units of 100 ns.
fn units([seconds, micros]: [i64; 2]) -> u64 {
    (seconds * 10_000_000 + i64::from(micros as i32) * 10) as u64
}
/// When this program started, as a FILETIME.
pub fn start_time() -> u64 {
    super::file_time(std::time::SystemTime::now()) - super::ticks() * 10_000
}
unsafe extern "win64" fn GetProcessTimes(
    process: Handle, created: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64,
) -> Bool {
    if let Some(parent) = parent::by_handle(process) {
        // How long it has worked is not known.
        for (out, value) in [(created, parent.started), (ended, 0), (kernel, 0), (user, 0)] {
            out.write_unaligned(value);
        }
        return 1;
    }
    if !is_own(process) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let usage = usage();
    let start = start_time();
    for (out, value) in [(created, start), (ended, 0), (kernel, units(usage.system)), (user, units(usage.user))] {
        out.write_unaligned(value);
    }
    1
}
/// The time that all processors have spent since the start of the Mac. That of the kernel
/// contains the idle time.
unsafe extern "win64" fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> Bool {
    extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(host: u32, what: c_int, out: *mut u32, len: *mut u32) -> c_int;
    }
    const HOST_CPU_LOAD_INFO: c_int = 3;
    const UNITS_PER_TICK: u64 = 100_000;
    static HOST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let (mut ticks, mut len) = ([0u32; 4], 4);
    if host_statistics(*HOST.get_or_init(|| mach_host_self()), HOST_CPU_LOAD_INFO, ticks.as_mut_ptr(), &mut len) != 0 {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    let [of_user, of_system, of_idle, of_nice] = ticks.map(|t| u64::from(t) * UNITS_PER_TICK);
    for (out, value) in [(idle, of_idle), (kernel, of_system + of_idle), (user, of_user + of_nice)] {
        if !out.is_null() {
            out.write_unaligned(value);
        }
    }
    1
}
/// Reports the usual size. The stack has room for handlers anyway.
unsafe extern "win64" fn SetThreadStackGuarantee(size: *mut u32) -> Bool {
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *size = 0;
    1
}
/// The processor state of threads that is kept: the x87 registers and those of SSE.
unsafe extern "win64" fn GetEnabledXStateFeatures() -> u64 {
    3
}
/// Finds the place for a CONTEXT in a buffer. A buffer that is too small only gives the length.
unsafe extern "win64" fn InitializeContext(buffer: usize, flags: u32, out: *mut usize, len: *mut u32) -> Bool {
    const SIZE: usize = 0x4d0;
    const ALIGNMENT: usize = 16;
    const FLAGS: usize = 0x30;
    let needed = (SIZE + ALIGNMENT - 1) as u32;
    if std::mem::replace(&mut *len, needed) < needed || buffer == 0 {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let context = buffer.next_multiple_of(ALIGNMENT);
    ((context + FLAGS) as *mut u32).write(flags);
    *out = context;
    1
}
/// Only apps from the store are ever told to sleep.
unsafe extern "win64" fn RegisterAppStateChangeNotification(_function: usize, _context: usize, out: *mut usize) -> u32 {
    *out = 1;
    0
}
unsafe extern "win64" fn UnregisterAppStateChangeNotification(_registration: usize) {}
/// Locks only matter between programs that use the same file, and those do not see each other.
unsafe extern "win64" fn LockFile(file: Handle, _low: u32, _high: u32, _len_low: u32, _len_high: u32) -> Bool {
    if to_fd(file).is_some() { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn UnlockFile(file: Handle, low: u32, high: u32, len_low: u32, len_high: u32) -> Bool {
    LockFile(file, low, high, len_low, len_high)
}
unsafe extern "win64" fn LockFileEx(file: Handle, _flags: u32, _reserved: u32, low: u32, high: u32, _overlapped: usize) -> Bool {
    LockFile(file, 0, 0, low, high)
}
unsafe extern "win64" fn UnlockFileEx(file: Handle, _reserved: u32, low: u32, high: u32, _overlapped: usize) -> Bool {
    LockFile(file, 0, 0, low, high)
}
/// Nothing waits in the way that this could end.
unsafe extern "win64" fn CancelSynchronousIo(_thread: Handle) -> Bool {
    const ERROR_NOT_FOUND: u32 = 1168;
    fail(ERROR_NOT_FOUND, 0)
}
/// The time of the current thread. Others seem to have used none.
unsafe extern "win64" fn GetThreadTimes(
    thread: Handle, created: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64,
) -> Bool {
    const CLOCK_THREAD_CPUTIME_ID: c_int = 16;
    let mut time = [0; 2];
    if thread == sync::CURRENT_THREAD {
        clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut time);
    }
    let used = (time[0] * 10_000_000 + time[1] / 100) as u64;
    for (out, value) in [(created, 0), (ended, 0), (kernel, 0), (user, used)] {
        out.write_unaligned(value);
    }
    1
}
unsafe extern "win64" fn GetProcessHandleCount(_process: Handle, out: *mut u32) -> Bool {
    *out = objects().count() as u32;
    1
}
unsafe extern "win64" fn GetPriorityClass(_process: Handle) -> u32 {
    0x20 // NORMAL_PRIORITY_CLASS
}
unsafe extern "win64" fn SetPriorityClass(_process: Handle, _class: u32) -> Bool {
    1
}
unsafe extern "win64" fn GetProcessWorkingSetSize(_process: Handle, min: *mut usize, max: *mut usize) -> Bool {
    (*min, *max) = (200 << 10, 1 << 30);
    1
}
unsafe extern "win64" fn SetProcessWorkingSetSize(_process: Handle, _min: usize, _max: usize) -> Bool {
    1
}
unsafe extern "win64" fn IsWow64Process(_process: Handle, out: *mut Bool) -> Bool {
    *out = 0;
    1
}
/// The first kind of processor is only named for programs that are not made for this one.
unsafe extern "win64" fn IsWow64Process2(process: Handle, other: *mut u16, native: *mut u16) -> Bool {
    const UNKNOWN: u16 = 0;
    const AMD64: u16 = 0x8664;
    if !super::native::is_own(process) {
        return 0;
    }
    *other = UNKNOWN;
    if !native.is_null() {
        *native = AMD64;
    }
    1
}
// The parts of a context
const CONTROL: u32 = 1;
const INTEGER: u32 = 2;
const SEGMENTS: u32 = 4;
const FLOATING_POINT: u32 = 8;
const DEBUG: u32 = 0x10;
/// Fills those parts that the flags in `out` ask for. Another thread must be suspended, and its floating-point
/// registers are only known if it was in the program's code.
pub unsafe extern "win64" fn GetThreadContext(handle: Handle, out: *mut Context) -> Bool {
    let id = thread::GetThreadId(handle);
    if id == 0 {
        return 0;
    }
    let wanted = (*out).flags & 0x1f;
    let mut now = Context::new();
    if id == thread::current_id() {
        RtlCaptureContext(&mut now);
    } else if wanted & !DEBUG != 0 {
        let Some(registers) = thread::registers(handle) else {
            gunnlod::once("GetThreadContext: the thread is not suspended".into());
            return fail(ERROR_NOT_SUPPORTED, 0);
        };
        (now.regs, now.rip, now.eflags) = (registers.regs, registers.rip, registers.eflags);
        // Empty registers, and the usual ways to round.
        now.mxcsr = 0x1f80;
        now.fx[..2].copy_from_slice(&0x27f_u16.to_le_bytes());
        now.fx[24..28].copy_from_slice(&now.mxcsr.to_le_bytes());
        if let Some(floats) = thread::floats(handle).filter(|_| wanted & FLOATING_POINT != 0) {
            now.fx = floats;
            now.mxcsr = u32::from_le_bytes(floats[24..28].try_into().unwrap());
        }
    }
    if wanted & CONTROL != 0 {
        ((*out).rip, (*out).regs[RSP], (*out).eflags) = (now.rip, now.regs[RSP], now.eflags);
    }
    if wanted & INTEGER != 0 {
        let sp = (*out).regs[RSP];
        (*out).regs = now.regs;
        (*out).regs[RSP] = sp;
    }
    if wanted & SEGMENTS != 0 {
        (*out).segments = [0x33, 0x2b, 0x2b, 0x53, 0x2b, 0x2b];
    }
    if wanted & FLOATING_POINT != 0 {
        ((*out).fx, (*out).mxcsr) = (now.fx, now.mxcsr);
    }
    if wanted & DEBUG != 0 {
        let Some(debug) = thread::debug_registers(handle) else { return 0 };
        (*out).debug = debug;
    }
    1
}
/// Another thread must be suspended. In one of our functions, the registers that it shows are ours. It goes somewhere
/// else when that function ends, and may come back to the place that it has shown, see `returns::way_back`.
pub unsafe extern "win64" fn SetThreadContext(handle: Handle, from: *const Context) -> Bool {
    let id = thread::GetThreadId(handle);
    if id == 0 {
        return 0;
    }
    let from = &*from;
    let has = |part: u32| from.flags & part != 0;
    if has(DEBUG) && !thread::set_debug_registers(handle, from.debug) {
        return 0;
    }
    if !has(CONTROL | INTEGER | FLOATING_POINT) {
        return 1;
    }
    if id == thread::current_id() {
        if !has(CONTROL) || !has(INTEGER) {
            return fail(ERROR_NOT_SUPPORTED, 0);
        }
        let mut context = *from;
        if !has(FLOATING_POINT) {
            let mut now = Context::new();
            RtlCaptureContext(&mut now);
            context.fx = now.fx;
        }
        restore(&context);
    }
    let Some(old) = thread::registers(handle) else {
        gunnlod::once("SetThreadContext: the thread is not suspended".into());
        return fail(ERROR_NOT_SUPPORTED, 0);
    };
    let mut new = old;
    if has(INTEGER) {
        new.regs = from.regs;
        new.regs[RSP] = old.regs[RSP];
    }
    if has(CONTROL) {
        (new.rip, new.regs[RSP], new.eflags) = (from.rip, from.regs[RSP], from.eflags);
    }
    if !old.is_program && new.rip == old.rip {
        return 1; // there is nothing of the program to change yet
    }
    thread::set_registers(handle, &new, has(FLOATING_POINT).then_some(&from.fx)) as Bool
}
unsafe extern "win64" fn TerminateThread(_thread: Handle, _code: u32) -> Bool {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn SetThreadErrorMode(_mode: u32, old: *mut u32) -> Bool {
    if !old.is_null() {
        *old = 0;
    }
    1
}
unsafe extern "win64" fn GetErrorMode() -> u32 {
    0
}
unsafe extern "win64" fn CreatePipe(read: *mut Handle, write: *mut Handle, _security: usize, _size: u32) -> Bool {
    extern "C" {
        fn pipe(ends: *mut c_int) -> c_int;
    }
    let mut ends = [0; 2];
    if pipe(ends.as_mut_ptr()) != 0 {
        return super::fail_errno(0);
    }
    // A program that is started gets only those that it is given. Otherwise the end of the data never comes.
    for end in ends {
        super::files::fcntl(end, 2, 1); // F_SETFD, FD_CLOEXEC
    }
    (*read, *write) = (super::to_handle(ends[0]), super::to_handle(ends[1]));
    1
}
unsafe extern "win64" fn SetProcessShutdownParameters(_level: u32, _flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn ProcessIdToSessionId(_id: u32, out: *mut u32) -> Bool {
    *out = 1;
    1
}
/// Shows up in debuggers and in profiles.
unsafe extern "win64" fn SetThreadDescription(thread: Handle, name: *const u16) -> u32 {
    extern "C" {
        fn pthread_setname_np(name: *const i8) -> c_int;
    }
    if thread == sync::CURRENT_THREAD && !name.is_null() {
        let name: String = str_w(name).chars().take(15).collect();
        if let Ok(name) = std::ffi::CString::new(name) {
            pthread_setname_np(name.as_ptr());
        }
    }
    0
}
unsafe extern "win64" fn SetThreadPriorityBoost(_thread: Handle, _disable: Bool) -> Bool {
    1
}
/// Tells whether the boost is off. macOS decides about it alone.
unsafe extern "win64" fn GetThreadPriorityBoost(_thread: Handle, is_off: *mut Bool) -> Bool {
    if is_off.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *is_off = 0;
    1
}

// --- Loaded modules and memory. Newer programs use the names with K32. ---

/// Only this process is visible.
unsafe extern "win64" fn K32EnumProcesses(out: *mut u32, room: u32, needed: *mut u32) -> Bool {
    *needed = 0;
    for (i, process) in parent::processes().iter().take(room as usize / 4).enumerate() {
        *out.add(i) = process.id;
        *needed += 4;
    }
    1
}
unsafe extern "win64" fn EnumProcesses(out: *mut u32, room: u32, needed: *mut u32) -> Bool {
    K32EnumProcesses(out, room, needed)
}
unsafe extern "win64" fn K32EnumProcessModules(process: Handle, out: narrow::List<Handle>, room: u32, needed: *mut u32) -> Bool {
    let all = parent::by_handle(process).map_or_else(loader::handles, |p| vec![p.module[0]]);
    let size = narrow::types::size::<Handle>();
    for (i, handle) in all.iter().enumerate().take(room as usize / size) {
        out.set(i, *handle);
    }
    *needed = (all.len() * size) as u32;
    1
}
unsafe extern "win64" fn K32EnumProcessModulesEx(
    process: Handle, out: narrow::List<Handle>, room: u32, needed: *mut u32, _filter: u32,
) -> Bool {
    K32EnumProcessModules(process, out, room, needed)
}
unsafe extern "win64" fn EnumProcessModules(process: Handle, out: narrow::List<Handle>, room: u32, needed: *mut u32) -> Bool {
    K32EnumProcessModules(process, out, room, needed)
}
unsafe extern "win64" fn K32GetModuleFileNameExA(process: Handle, module: Handle, out: *mut u8, room: u32) -> u32 {
    if let Some(parent) = parent::by_handle(process) {
        return super::copy_cut(parent.path.as_bytes(), out, room);
    }
    super::GetModuleFileNameA(module, out, room)
}
unsafe extern "win64" fn K32GetModuleFileNameExW(process: Handle, module: Handle, out: *mut u16, room: u32) -> u32 {
    if let Some(parent) = parent::by_handle(process) {
        return super::copy_cut(&wide(&parent.path), out, room);
    }
    super::GetModuleFileNameW(module, out, room)
}
unsafe extern "win64" fn GetModuleFileNameExA(process: Handle, module: Handle, out: *mut u8, room: u32) -> u32 {
    K32GetModuleFileNameExA(process, module, out, room)
}
unsafe extern "win64" fn GetModuleFileNameExW(process: Handle, module: Handle, out: *mut u16, room: u32) -> u32 {
    K32GetModuleFileNameExW(process, module, out, room)
}
unsafe extern "win64" fn K32GetProcessImageFileNameA(process: Handle, out: *mut u8, room: u32) -> u32 {
    K32GetModuleFileNameExA(process, 0, out, room)
}
unsafe extern "win64" fn K32GetProcessImageFileNameW(process: Handle, out: *mut u16, room: u32) -> u32 {
    K32GetModuleFileNameExW(process, 0, out, room)
}
unsafe extern "win64" fn GetProcessImageFileNameA(process: Handle, out: *mut u8, room: u32) -> u32 {
    K32GetProcessImageFileNameA(process, out, room)
}
unsafe extern "win64" fn GetProcessImageFileNameW(process: Handle, out: *mut u16, room: u32) -> u32 {
    K32GetProcessImageFileNameW(process, out, room)
}
/// ENUM_PAGE_FILE_INFORMATION, with sizes in pages.
#[repr(C)]
struct PageFile {
    size: u32,
    reserved: u32,
    total: usize,
    used: usize,
    most_used: usize,
}
narrow::sized_shape!(PageFile { size: u32, reserved: u32, total: usize, used: usize, most_used: usize });
/// macOS makes files for swapping as it needs them. To programs they look like one that has its full size already.
unsafe fn tell_page_file<T: narrow::Shape>(call: usize, context: usize, name: &[T]) -> Bool {
    let total = super::system::swap_room() as usize / 0x1000;
    let mut file = PageFile { size: 40, reserved: 0, total, used: 0, most_used: 0 };
    let call: unsafe extern "win64" fn(usize, *mut PageFile, *const T) -> Bool = narrow::function_at(call);
    call(context, &mut file, name.as_ptr());
    1
}
unsafe extern "win64" fn K32EnumPageFilesA(call: usize, context: usize) -> Bool {
    tell_page_file(call, context, b"C:\\pagefile.sys\0")
}
unsafe extern "win64" fn K32EnumPageFilesW(call: usize, context: usize) -> Bool {
    tell_page_file(call, context, &wide("C:\\pagefile.sys\0"))
}
unsafe extern "win64" fn EnumPageFilesA(call: usize, context: usize) -> Bool {
    K32EnumPageFilesA(call, context)
}
unsafe extern "win64" fn EnumPageFilesW(call: usize, context: usize) -> Bool {
    K32EnumPageFilesW(call, context)
}
/// The file that the memory at an address comes from, with the name of the device in front as on Windows.
fn mapped_file(process: Handle, at: usize) -> Option<String> {
    const ERROR_UNEXP_NET_ERR: u32 = 59;
    if parent::by_handle(process).is_some() {
        return fail(super::ERROR_ACCESS_DENIED, None);
    }
    let module = loader::containing(at).map(|l| l.image.base).or_else(|| crate::modules::Module::containing(at));
    let path = match module {
        Some(module) => loader::path_of(module),
        None => super::files::view_containing(at).and_then(|_| view_file(at)).map(|path| super::windows_path(&path)),
    };
    path.and_then(|path| super::native::device_path(&path)).or_else(|| fail(ERROR_UNEXP_NET_ERR, None))
}
/// The file of a view. Views of memory without a file have none.
fn view_file(at: usize) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn proc_regionfilename(process: i32, at: u64, out: *mut u8, room: u32) -> i32;
    }
    let mut name = [0; 4096];
    let len = unsafe { proc_regionfilename(std::process::id() as i32, at as u64, name.as_mut_ptr(), name.len() as u32) };
    let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&name[..usize::try_from(len).ok()?]));
    // Our own files for memory without a name are deleted at once.
    path.is_file().then_some(path)
}
unsafe extern "win64" fn K32GetMappedFileNameA(process: Handle, at: usize, out: *mut u8, room: u32) -> u32 {
    mapped_file(process, at).map_or(0, |path| super::copy_cut(path.as_bytes(), out, room))
}
unsafe extern "win64" fn K32GetMappedFileNameW(process: Handle, at: usize, out: *mut u16, room: u32) -> u32 {
    mapped_file(process, at).map_or(0, |path| super::copy_cut(&wide(&path), out, room))
}
unsafe extern "win64" fn GetMappedFileNameA(process: Handle, at: usize, out: *mut u8, room: u32) -> u32 {
    K32GetMappedFileNameA(process, at, out, room)
}
unsafe extern "win64" fn GetMappedFileNameW(process: Handle, at: usize, out: *mut u16, room: u32) -> u32 {
    K32GetMappedFileNameW(process, at, out, room)
}
fn base_name(process: Handle, module: Handle) -> Option<String> {
    if let Some(parent) = parent::by_handle(process) {
        return Some(parent.name().to_owned());
    }
    loader::path_of(module).map(|path| path.rsplit('\\').next().unwrap_or("").to_owned())
}
unsafe extern "win64" fn K32GetModuleBaseNameA(process: Handle, module: Handle, out: *mut u8, room: u32) -> u32 {
    base_name(process, module).map_or(0, |name| super::copy_cut(name.as_bytes(), out, room))
}
unsafe extern "win64" fn K32GetModuleBaseNameW(process: Handle, module: Handle, out: *mut u16, room: u32) -> u32 {
    base_name(process, module).map_or(0, |name| super::copy_cut(&wide(&name), out, room))
}
unsafe extern "win64" fn GetModuleBaseNameA(process: Handle, module: Handle, out: *mut u8, room: u32) -> u32 {
    K32GetModuleBaseNameA(process, module, out, room)
}
unsafe extern "win64" fn GetModuleBaseNameW(process: Handle, module: Handle, out: *mut u16, room: u32) -> u32 {
    K32GetModuleBaseNameW(process, module, out, room)
}
/// The start, the size and the entry point.
unsafe extern "win64" fn K32GetModuleInformation(process: Handle, module: Handle, out: *mut [usize; 3], _len: u32) -> Bool {
    if let Some(parent) = parent::by_handle(process) {
        *out = parent.module;
        return 1;
    }
    let module = if module == 0 { loader::program().image.base } else { module };
    let Some((size, entry)) = loader::extent_of(module) else { return fail(ERROR_INVALID_HANDLE, 0) };
    *out = [module, size, entry];
    1
}
unsafe extern "win64" fn GetModuleInformation(process: Handle, module: Handle, out: *mut [usize; 3], len: u32) -> Bool {
    K32GetModuleInformation(process, module, out, len)
}
unsafe extern "win64" fn K32GetProcessMemoryInfo(_process: Handle, out: *mut u64, len: u32) -> Bool {
    // The size and the number of page faults, eight sizes, and one more in the longer structure.
    const LENGTHS: std::ops::RangeInclusive<u32> = 72..=80;
    if !LENGTHS.contains(&len) {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let usage = usage();
    let used = usage.largest as u64;
    let all = [u64::from(len) | (usage.page_faults as u64) << 32, used, used, 0, 0, 0, 0, used, used, used];
    std::ptr::copy_nonoverlapping(all.as_ptr(), out, len as usize / 8);
    1
}
unsafe extern "win64" fn GetProcessMemoryInfo(process: Handle, out: *mut u64, len: u32) -> Bool {
    K32GetProcessMemoryInfo(process, out, len)
}
unsafe extern "win64" fn QueryFullProcessImageNameA(process: Handle, _flags: u32, out: *mut u8, len: *mut u32) -> Bool {
    let done = K32GetModuleFileNameExA(process, 0, out, *len);
    let fits = done < *len;
    *len = done;
    fits as Bool
}
unsafe extern "win64" fn QueryFullProcessImageNameW(process: Handle, _flags: u32, out: *mut u16, len: *mut u32) -> Bool {
    let done = K32GetModuleFileNameExW(process, 0, out, *len);
    let fits = done < *len;
    *len = done;
    fits as Bool
}

// --- Resources ---

/// The name or the kind of a resource: a number or a text.
unsafe fn resource_id(p: usize, text: impl FnOnce() -> String) -> loader::ResourceId {
    if p < 0x1_0000 {
        return loader::ResourceId::Number(p as u32);
    }
    let text = text();
    match text.strip_prefix('#').and_then(|n| n.parse().ok()) {
        Some(n) => loader::ResourceId::Number(n),
        None => loader::ResourceId::Name(text.to_uppercase()),
    }
}
fn find_resource(module: Handle, kind: loader::ResourceId, name: loader::ResourceId) -> usize {
    loader::resource(module, &kind, &name).unwrap_or_else(|| fail(ERROR_RESOURCE_TYPE_NOT_FOUND, 0))
}
unsafe extern "win64" fn FindResourceA(module: Handle, name: *const i8, kind: *const i8) -> usize {
    let [kind, name] = [kind, name].map(|p| resource_id(p as usize, || str_a(p)));
    find_resource(module, kind, name)
}
pub unsafe extern "win64" fn FindResourceW(module: Handle, name: *const u16, kind: *const u16) -> usize {
    let [kind, name] = [kind, name].map(|p| resource_id(p as usize, || str_w(p)));
    find_resource(module, kind, name)
}
unsafe extern "win64" fn FindResourceExW(module: Handle, kind: *const u16, name: *const u16, _language: u16) -> usize {
    FindResourceW(module, name, kind)
}
unsafe extern "win64" fn FindResourceExA(module: Handle, kind: *const i8, name: *const i8, _language: u16) -> usize {
    FindResourceA(module, name, kind)
}
/// Each resource seems to exist in American English only.
unsafe extern "win64" fn EnumResourceLanguagesA(
    module: Handle, kind: *const i8, name: *const i8,
    f: unsafe extern "win64" fn(Handle, *const i8, *const i8, u16, isize) -> Bool, argument: isize,
) -> Bool {
    const ENGLISH: u16 = 0x409;
    if FindResourceA(module, name, kind) == 0 { 0 } else { f(module, kind, name, ENGLISH, argument) }
}
unsafe extern "win64" fn EnumResourceTypesA(_module: Handle, _f: usize, _argument: isize) -> Bool {
    fail(ERROR_RESOURCE_TYPE_NOT_FOUND, 0)
}
/// `found` points to the place of the data in the image, and its length.
pub unsafe extern "win64" fn LoadResource(module: Handle, found: *const [u32; 4]) -> usize {
    if found.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    loader::containing(if module == 0 { found as usize } else { module }).map_or(0, |l| l.image.base + (*found)[0] as usize)
}
unsafe extern "win64" fn LockResource(data: usize) -> usize {
    data
}
unsafe extern "win64" fn SizeofResource(_module: Handle, found: *const [u32; 4]) -> u32 {
    if found.is_null() { fail(ERROR_INVALID_PARAMETER, 0) } else { (*found)[1] }
}
unsafe extern "win64" fn FreeResource(_data: usize) -> Bool {
    0
}

// --- Settings of the process ---

/// The name of the computer is private, so programs get a made-up one.
const COMPUTER: &str = "SUTTUNG";
unsafe fn computer_name<T: Copy + Default>(name: &[T], out: *mut T, len: *mut u32) -> Bool {
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    let needed = copy_or_size(name, out, *len);
    let fits = needed as usize == name.len();
    *len = needed;
    if fits { 1 } else { fail(ERROR_BUFFER_OVERFLOW, 0) }
}
unsafe extern "win64" fn GetComputerNameA(out: *mut u8, len: *mut u32) -> Bool {
    computer_name(COMPUTER.as_bytes(), out, len)
}
unsafe extern "win64" fn GetComputerNameW(out: *mut u16, len: *mut u32) -> Bool {
    computer_name(&wide(COMPUTER), out, len)
}
/// The computer is in no domain, so of all kinds of names only those for it alone have a text.
fn name_of_kind(kind: u32) -> &'static str {
    const DOMAINS: [u32; 2] = [2, 6];
    if DOMAINS.contains(&kind) { "" } else { COMPUTER }
}
unsafe extern "win64" fn GetComputerNameExA(kind: u32, out: *mut u8, len: *mut u32) -> Bool {
    computer_name_ex(name_of_kind(kind).as_bytes(), out, len)
}
unsafe extern "win64" fn GetComputerNameExW(kind: u32, out: *mut u16, len: *mut u32) -> Bool {
    computer_name_ex(&wide(name_of_kind(kind)), out, len)
}
/// Unlike the older function, this one fails with ERROR_MORE_DATA.
unsafe fn computer_name_ex<T: Copy + Default>(name: &[T], out: *mut T, len: *mut u32) -> Bool {
    const ERROR_MORE_DATA: u32 = 234;
    if computer_name(name, out, len) != 0 { 1 } else { fail(ERROR_MORE_DATA, 0) }
}
/// The same number as in ProcessIdToSessionId.
unsafe extern "win64" fn WTSGetActiveConsoleSessionId() -> u32 {
    1
}
unsafe extern "win64" fn GetProductInfo(_major: u32, _minor: u32, _pack: u32, _pack_minor: u32, out: *mut u32) -> Bool {
    const PRODUCT_CORE: u32 = 0x65;
    *out = PRODUCT_CORE;
    1
}
unsafe extern "win64" fn SetDllDirectoryA(path: *const i8) -> Bool {
    loader::set_directory((!path.is_null()).then(|| str_a(path)));
    1
}
unsafe extern "win64" fn SetDllDirectoryW(path: *const u16) -> Bool {
    loader::set_directory((!path.is_null()).then(|| str_w(path)));
    1
}
unsafe extern "win64" fn GetDllDirectoryW(room: u32, out: *mut u16) -> u32 {
    copy_or_size(&wide(&loader::directory()), out, room)
}
unsafe extern "win64" fn SetDefaultDllDirectories(_flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn AddDllDirectory(path: *const u16) -> usize {
    SetDllDirectoryW(path);
    1
}
unsafe extern "win64" fn SetHandleInformation(_h: Handle, _mask: u32, _flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn GetHandleInformation(_h: Handle, out: *mut u32) -> Bool {
    *out = 0;
    1
}
unsafe extern "win64" fn SetHandleCount(count: u32) -> u32 {
    count
}
unsafe extern "win64" fn SetStdHandle(_which: u32, _h: Handle) -> Bool {
    fail(ERROR_NOT_SUPPORTED, 0)
}
/// Replaces `%NAME%`. An unknown name stays as it is.
fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%').and_then(|end| Some((end, super::system::variable(&after[..end])?.1))) {
            Some((end, value)) => {
                out.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}
/// Returns the needed room, with the NUL.
unsafe fn write_expanded<T: Copy + Default>(text: &[T], out: *mut T, room: u32) -> u32 {
    if text.len() < room as usize {
        copy_or_size(text, out, room);
    }
    text.len() as u32 + 1
}
unsafe extern "win64" fn ExpandEnvironmentStringsA(text: *const i8, out: *mut u8, room: u32) -> u32 {
    write_expanded(expand(&str_a(text)).as_bytes(), out, room)
}
unsafe extern "win64" fn ExpandEnvironmentStringsW(text: *const u16, out: *mut u16, room: u32) -> u32 {
    write_expanded(&wide(&expand(&str_w(text))), out, room)
}
pub fn environment() -> String {
    let own = std::env::vars().map(|(k, v)| format!("{k}={v}\0"));
    let usual = super::system::missing_variables().into_iter().map(|(k, v)| format!("{k}={v}\0"));
    own.chain(usual).collect::<String>() + "\0"
}
unsafe fn leak<T: Copy>(text: &[T]) -> *mut T {
    let p = sys::malloc(size_of_val(text)) as *mut T;
    std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
    p
}
unsafe extern "win64" fn GetEnvironmentStrings() -> *mut u8 {
    leak(environment().as_bytes())
}
unsafe extern "win64" fn GetEnvironmentStringsW() -> *mut u16 {
    leak(&wide(&environment()))
}
unsafe extern "win64" fn FreeEnvironmentStringsA(p: *mut c_void) -> Bool {
    sys::free(p);
    1
}
unsafe extern "win64" fn FreeEnvironmentStringsW(p: *mut c_void) -> Bool {
    sys::free(p);
    1
}
unsafe extern "win64" fn DebugBreak() {
    eprintln!("suttung: the program called DebugBreak");
}

// --- The console: the terminal, if there is one ---

fn is_console(h: Handle) -> bool {
    to_fd(h).is_some_and(|fd| unsafe { isatty(fd) } != 0)
}
unsafe extern "win64" fn AllocConsole() -> Bool {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn AttachConsole(_process: u32) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn FreeConsole() -> Bool {
    1
}
unsafe extern "win64" fn GetConsoleWindow() -> Handle {
    0
}
unsafe extern "win64" fn ReadConsoleW(_h: Handle, _out: usize, _len: u32, _done: usize, _control: usize) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn GetConsoleMode(h: Handle, out: *mut u32) -> Bool {
    if !is_console(h) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    *out = 3;
    1
}
unsafe extern "win64" fn SetConsoleMode(h: Handle, _mode: u32) -> Bool {
    if is_console(h) { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn GetConsoleCP() -> u32 {
    65001
}
unsafe extern "win64" fn GetConsoleOutputCP() -> u32 {
    65001
}
unsafe extern "win64" fn SetConsoleCP(_page: u32) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleOutputCP(_page: u32) -> Bool {
    1
}
/// Ctrl+C always ends the program.
unsafe extern "win64" fn SetConsoleCtrlHandler(_f: usize, _add: Bool) -> Bool {
    1
}
/// The size of an ordinary window with the cursor in the corner.
unsafe extern "win64" fn GetConsoleScreenBufferInfo(h: Handle, out: *mut [i16; 11]) -> Bool {
    if !is_console(h) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    const GRAY: i16 = 7;
    *out = [80, 25, 0, 0, GRAY, 0, 0, 79, 24, 80, 25];
    1
}
unsafe extern "win64" fn SetConsoleTextAttribute(_h: Handle, _color: u16) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleCursorPosition(_h: Handle, _position: u32) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleTitleA(_title: usize) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleTitleW(_title: usize) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleScreenBufferSize(_h: Handle, _size: u32) -> Bool {
    1
}
unsafe extern "win64" fn SetConsoleWindowInfo(_h: Handle, _absolute: Bool, _window: usize) -> Bool {
    1
}
