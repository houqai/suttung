// Threads, kernel objects and locks through the Windows API.
#include <errno.h>
#include <process.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static LONG failures;
#define CHECK(x) ((x) ? (void)0 : (void)(InterlockedIncrement(&failures), printf("FAIL line %d: %s\n", __LINE__, #x)))
#define THREADS 8
#define ROUNDS 5000

static CRITICAL_SECTION cs;
static SRWLOCK srw = SRWLOCK_INIT;
static HANDLE mutex, semaphore, start_event;
static int by_cs, by_srw, by_mutex, inside;
static DWORD slot;
static __thread int local = 5; // emulated by gcc on top of TlsAlloc

static HANDLE thread(LPTHREAD_START_ROUTINE f, void *arg) {
    HANDLE h = CreateThread(NULL, 0, f, arg, 0, NULL);
    CHECK(h != NULL);
    return h;
}
static DWORD join(HANDLE h) {
    DWORD code = 0;
    CHECK(WaitForSingleObject(h, 10000) == WAIT_OBJECT_0 && GetExitCodeThread(h, &code) && CloseHandle(h));
    return code;
}

static DWORD WINAPI worker(void *arg) {
    int n = (int)(INT_PTR)arg;
    CHECK(TlsGetValue(slot) == NULL && TlsSetValue(slot, arg));
    CHECK(local == 5);
    local = n;
    errno = n;
    SetLastError(n);
    srand(1);
    WaitForSingleObject(start_event, INFINITE);
    for (int i = 0; i < ROUNDS; i++) {
        EnterCriticalSection(&cs);
        EnterCriticalSection(&cs); // recursive
        by_cs++;
        LeaveCriticalSection(&cs);
        LeaveCriticalSection(&cs);
        AcquireSRWLockExclusive(&srw);
        by_srw++;
        ReleaseSRWLockExclusive(&srw);
        AcquireSRWLockShared(&srw);
        CHECK(by_srw > 0);
        ReleaseSRWLockShared(&srw);
        if (i % 50 == 0) {
            WaitForSingleObject(mutex, INFINITE);
            by_mutex++;
            ReleaseMutex(mutex);
            WaitForSingleObject(semaphore, INFINITE);
            CHECK(InterlockedIncrement((LONG *)&inside) <= 2);
            InterlockedDecrement((LONG *)&inside);
            ReleaseSemaphore(semaphore, 1, NULL);
        }
    }
    CHECK(GetLastError() == (DWORD)n && errno == n && local == n && rand() == 41);
    CHECK(TlsGetValue(slot) == arg);
    return 100 + n;
}

static DWORD WINAPI exits(void *arg) { (void)arg; ExitThread(77); }
static DWORD WINAPI owns_mutex(void *arg) { WaitForSingleObject(arg, INFINITE); return 0; }
static DWORD WINAPI sets_event(void *arg) { Sleep(30); SetEvent(arg); return 0; }
static DWORD WINAPI returns_id(void *arg) { (void)arg; return GetCurrentThreadId(); }
static unsigned __stdcall crt_thread(void *arg) { *(int *)arg = 9; _endthreadex(12); return 0; }
static void __cdecl simple_thread(void *arg) { SetEvent(arg); }
static DWORD WINAPI big_stack(void *arg) { volatile char a[1 << 20]; for (int i = 0; i < 1 << 20; i += 4096) a[i] = 1; (void)arg; return a[4096]; }

// A queue of one item, to test condition variables.
static CONDITION_VARIABLE changed = CONDITION_VARIABLE_INIT;
static int item;
static DWORD WINAPI producer(void *arg) {
    for (int i = 1; i <= 2000; i++) {
        EnterCriticalSection(&cs);
        while (item) SleepConditionVariableCS(&changed, &cs, INFINITE);
        item = i;
        LeaveCriticalSection(&cs);
        WakeAllConditionVariable(&changed);
    }
    (void)arg;
    return 0;
}

static int once_runs;
static BOOL CALLBACK once_callback(INIT_ONCE *o, void *p, void **context) {
    (void)o; (void)p;
    Sleep(10);
    once_runs++;
    *context = &once_runs;
    return TRUE;
}
static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
static DWORD WINAPI once_thread(void *arg) {
    void *context = NULL;
    (void)arg;
    return InitOnceExecuteOnce(&once, once_callback, NULL, &context) && context == &once_runs;
}

static void CALLBACK on_call(ULONG_PTR add) { by_mutex += (int)add; }

// Runs before the entry point. The call that it leaves for its thread has to run before that too.
static int early_calls;
static void CALLBACK on_early_call(ULONG_PTR add) { early_calls += (int)add; }
static void NTAPI before_entry(PVOID module, DWORD reason, PVOID reserved) {
    (void)module, (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) QueueUserAPC(on_early_call, GetCurrentThread(), 1);
}
__attribute__((section(".CRT$XLY"), used)) static PIMAGE_TLS_CALLBACK early = before_entry;
static DWORD WINAPI sleeper(void *arg) { return SleepEx(INFINITE, TRUE); }

// Waiting threads get what they wait for at the moment when somebody signals it.
static DWORD WINAPI waits(void *arg) { return WaitForSingleObject(arg, 5000); }
static DWORD WINAPI waits_for_two(void *arg) { return WaitForMultipleObjects(2, arg, TRUE, 5000); }
static void handing_out(void) {
    HANDLE h[4], pair[2] = {CreateEventA(NULL, FALSE, FALSE, NULL), CreateSemaphoreA(NULL, 0, 9, NULL)};
    for (int i = 0; i < 4; i++) h[i] = thread(waits, pair[0]);
    Sleep(100);
    for (int i = 0; i < 4; i++) SetEvent(pair[0]); // one thread each, even if none of them runs in between
    for (int i = 0; i < 4; i++) CHECK(join(h[i]) == 0);
    CHECK(WaitForSingleObject(pair[0], 0) == WAIT_TIMEOUT);

    // The thread that needs both takes nothing until both are there, and does not stop the others.
    h[0] = thread(waits_for_two, pair);
    Sleep(50);
    for (int i = 1; i < 4; i++) h[i] = thread(waits, pair[1]);
    Sleep(50);
    CHECK(ReleaseSemaphore(pair[1], 3, NULL));
    for (int i = 1; i < 4; i++) CHECK(join(h[i]) == 0);
    CHECK(ReleaseSemaphore(pair[1], 1, NULL) && WaitForSingleObject(h[0], 30) == WAIT_TIMEOUT && SetEvent(pair[0]));
    CHECK(join(h[0]) == 0 && WaitForSingleObject(pair[0], 0) == WAIT_TIMEOUT && WaitForSingleObject(pair[1], 0) == WAIT_TIMEOUT);

    // A timer that gets an earlier time while somebody waits for it.
    LARGE_INTEGER late = {.QuadPart = -600000000LL}, soon = {.QuadPart = -100000LL};
    HANDLE timer = CreateWaitableTimerA(NULL, FALSE, NULL);
    CHECK(SetWaitableTimer(timer, &late, 0, NULL, NULL, FALSE));
    h[0] = thread(waits, timer);
    Sleep(50);
    CHECK(SetWaitableTimer(timer, &soon, 0, NULL, NULL, FALSE) && join(h[0]) == 0);
    CloseHandle(timer), CloseHandle(pair[0]), CloseHandle(pair[1]);
}

// Writers may overtake those that wait, but never come in beside anybody.
static volatile int one, two;
static DWORD WINAPI reads_or_writes(void *arg) {
    for (int i = 0; i < 20000; i++) {
        if ((i + (int)(INT_PTR)arg) % 4) {
            AcquireSRWLockShared(&srw);
            CHECK(one == two);
            ReleaseSRWLockShared(&srw);
        } else {
            AcquireSRWLockExclusive(&srw);
            one++;
            if (i % 1000 == 0) Sleep(1); // the others fall asleep
            two++;
            ReleaseSRWLockExclusive(&srw);
        }
    }
    return 0;
}

int main(void) {
    // Some games put a critical section after a two-byte field in a packed structure.
    unsigned char storage[sizeof(CRITICAL_SECTION) + 8] __attribute__((aligned(8)));
    CRITICAL_SECTION *packed = (CRITICAL_SECTION *)(storage + 2);
    InitializeCriticalSection(packed);
    EnterCriticalSection(packed);
    CHECK(TryEnterCriticalSection(packed));
    LeaveCriticalSection(packed);
    LeaveCriticalSection(packed);
    DeleteCriticalSection(packed);
    HANDLE h[THREADS], pair[2];
    DWORD id, code;
    CHECK(early_calls == 1);
    InitializeCriticalSection(&cs);
    slot = TlsAlloc();
    TlsSetValue(slot, &cs);
    mutex = CreateMutexA(NULL, FALSE, NULL);
    semaphore = CreateSemaphoreA(NULL, 2, 2, NULL);
    start_event = CreateEventA(NULL, TRUE, FALSE, NULL);

    // An asynchronous call ends an alertable sleep.
    HANDLE asleep = thread(sleeper, NULL);
    Sleep(50);
    CHECK(QueueUserAPC(on_call, asleep, 3) && WaitForSingleObject(asleep, 5000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(asleep, &code) && code == WAIT_IO_COMPLETION && by_mutex == 3 && SleepEx(1, TRUE) == 0);
    by_mutex = 0;

    // Many threads at once.
    for (int i = 0; i < THREADS; i++) h[i] = thread(worker, (void *)(INT_PTR)(i + 1));
    CHECK(WaitForMultipleObjects(THREADS, h, TRUE, 20) == WAIT_TIMEOUT);
    CHECK(GetExitCodeThread(h[0], &code) && code == STILL_ACTIVE);
    SetEvent(start_event);
    CHECK(WaitForMultipleObjects(THREADS, h, TRUE, 60000) == WAIT_OBJECT_0);
    for (int i = 0; i < THREADS; i++) CHECK(join(h[i]) == (DWORD)(101 + i));
    CHECK(by_cs == THREADS * ROUNDS && by_srw == THREADS * ROUNDS && by_mutex == THREADS * ROUNDS / 50);
    CHECK(TlsGetValue(slot) == &cs && local == 5);

    // Events: automatic ones reset after one wait, manual ones stay set.
    HANDLE a = CreateEventW(NULL, FALSE, TRUE, NULL), m = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(WaitForSingleObject(a, 0) == WAIT_OBJECT_0 && WaitForSingleObject(a, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(m, 0) == WAIT_OBJECT_0 && WaitForSingleObject(m, 0) == WAIT_OBJECT_0);
    pair[0] = a; pair[1] = m;
    CHECK(WaitForMultipleObjects(2, pair, FALSE, 0) == WAIT_OBJECT_0 + 1);
    CHECK(WaitForMultipleObjects(2, pair, TRUE, 10) == WAIT_TIMEOUT); // must not consume anything
    HANDLE setter = thread(sets_event, a);
    CHECK(WaitForMultipleObjects(2, pair, TRUE, 10000) == WAIT_OBJECT_0 && WaitForSingleObject(a, 0) == WAIT_TIMEOUT);
    join(setter);
    CHECK(CloseHandle(a) && !CloseHandle(a) && WaitForSingleObject(a, 0) == WAIT_FAILED && GetLastError() == ERROR_INVALID_HANDLE);

    // Mutexes: recursion, ownership, a dead owner, names.
    CHECK(WaitForSingleObject(mutex, 0) == 0 && WaitForSingleObject(mutex, 0) == 0);
    CHECK(ReleaseMutex(mutex) && ReleaseMutex(mutex) && !ReleaseMutex(mutex) && GetLastError() == ERROR_NOT_OWNER);
    join(thread(owns_mutex, mutex));
    CHECK(WaitForSingleObject(mutex, 1000) == WAIT_ABANDONED && ReleaseMutex(mutex));
    HANDLE n1 = CreateMutexA(NULL, FALSE, "single"); CHECK(n1 && GetLastError() == 0);
    HANDLE n2 = CreateMutexA(NULL, FALSE, "single"); CHECK(n2 && GetLastError() == ERROR_ALREADY_EXISTS);
    LONG previous;
    CHECK(!ReleaseSemaphore(semaphore, 1, NULL) && GetLastError() == ERROR_TOO_MANY_POSTS);
    CHECK(WaitForSingleObject(semaphore, 0) == 0 && ReleaseSemaphore(semaphore, 1, &previous) && previous == 1);

    // Creating and ending threads.
    CHECK(join(thread(exits, NULL)) == 77 && join(thread(big_stack, NULL)) == 1);
    // This size is only what the stack has at its start.
    CHECK(join(CreateThread(NULL, 0x10000, big_stack, NULL, 0, NULL)) == 1);
    HANDLE s = CreateThread(NULL, 0, returns_id, NULL, CREATE_SUSPENDED, &id);
    LONG (WINAPI *query_thread)(HANDLE, ULONG, void *, ULONG, ULONG *) =
        (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "NtQueryInformationThread");
    ULONG_PTR basic[6] = {0};
    CHECK(query_thread && !query_thread(s, 0, basic, sizeof basic, NULL));
    void *start = NULL;
    CHECK(!query_thread(s, 9, &start, sizeof start, NULL) && start == (void *)returns_id);
    CHECK(!query_thread(GetCurrentThread(), 9, &start, sizeof start, NULL) && start);
    CHECK(basic[1] && basic[3] == id && ((NT_TIB *)basic[1])->Self == (NT_TIB *)basic[1]);
    // The kinds of objects have names.
    LONG (WINAPI *query_object)(HANDLE, ULONG, void *, ULONG, ULONG *) =
        (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "NtQueryObject");
    ULONG_PTR type[32];
    ULONG need = 0;
    CHECK(query_object && query_object(s, 2, type, 8, &need) == (LONG)0xc0000004 && need > 8 && need <= sizeof type);
#ifdef _WIN64
    CHECK(!query_object(s, 2, type, sizeof type, &need) && *(USHORT *)type == 12 && !wcscmp((WCHAR *)type[1], L"Thread"));
    CHECK(!query_object(m, 2, type, sizeof type, &need) && !wcscmp((WCHAR *)type[1], L"Event"));
#endif
    CHECK(query_object((HANDLE)0x7ffffff0, 2, type, sizeof type, &need) == (LONG)0xc0000008);
    CHECK(WaitForSingleObject(s, 30) == WAIT_TIMEOUT && GetThreadId(s) == id && ResumeThread(s) == 1 && join(s) == id);
    int result = 0;
    CHECK(join((HANDLE)_beginthreadex(NULL, 0, crt_thread, &result, 0, NULL)) == 12 && result == 9);
    ResetEvent(m);
    CHECK(_beginthread(simple_thread, 0, m) != (uintptr_t)-1 && WaitForSingleObject(m, 10000) == 0);
    HANDLE self;
    CHECK(DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &self, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(GetThreadId(self) == GetCurrentThreadId());

    handing_out();
    for (int i = 0; i < THREADS; i++) h[i] = thread(reads_or_writes, (void *)(INT_PTR)i);
    for (int i = 0; i < THREADS; i++) join(h[i]);
    CHECK(one == THREADS * 5000 && two == one);

    // Condition variables and one-time initialization.
    HANDLE p = thread(producer, NULL);
    for (int i = 1; i <= 2000; i++) {
        EnterCriticalSection(&cs);
        while (!item) SleepConditionVariableCS(&changed, &cs, INFINITE);
        CHECK(item == i);
        item = 0;
        LeaveCriticalSection(&cs);
        WakeConditionVariable(&changed);
    }
    join(p);
    EnterCriticalSection(&cs);
    CHECK(!SleepConditionVariableCS(&changed, &cs, 10) && GetLastError() == ERROR_TIMEOUT);
    LeaveCriticalSection(&cs);
    for (int i = 0; i < THREADS; i++) h[i] = thread(once_thread, NULL);
    for (int i = 0; i < THREADS; i++) CHECK(join(h[i]) == 1);
    CHECK(once_runs == 1);

    puts("done");
    return failures ? 1 : 42;
}
