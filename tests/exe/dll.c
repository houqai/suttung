// Uses first.dll through imports, and the other DLLs through LoadLibrary.
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <winternl.h>
#include <dbghelp.h>
#include <psapi.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

__declspec(dllimport) int first_count(int what);
__declspec(dllimport) extern int first_data;
__declspec(dllimport) HINSTANCE first_module(void);
__declspec(dllimport) int first_raise(DWORD code);

typedef int (*Function)(void);
static Function second_local;
static HANDLE ready, go;
extern ULONG _tls_index;
static __declspec(thread) int own = 7;
static volatile LONG seen;

static DWORD WINAPI early(void *arg) {
    // Runs before second.dll is loaded, but still gets its thread-local variables.
    SetEvent(ready);
    WaitForSingleObject(go, INFINITE);
    InterlockedExchangeAdd(&seen, second_local());
    return 0;
}
static DWORD WINAPI late(void *arg) {
    InterlockedExchangeAdd(&seen, second_local());
    return 0;
}
static LONG CALLBACK handler(EXCEPTION_POINTERS *p) {
    if (p->ExceptionRecord->ExceptionCode != 0xe0000001) return EXCEPTION_CONTINUE_SEARCH;
    void *base = NULL;
    RtlPcToFileHeader(p->ExceptionRecord->ExceptionAddress, &base);
    CHECK(base == first_module());
    seen++;
    return EXCEPTION_CONTINUE_EXECUTION;
}

// Hears of second.dll before that is initialized.
typedef struct { ULONG flags; const UNICODE_STRING *path, *name; void *base; ULONG size; } Notice;
static int heard;
static void *heard_base;
static void CALLBACK on_dll(ULONG reason, const Notice *notice, void *argument) {
    if (reason != 1 || wcscmp(notice->name->Buffer, L"second.dll")) return;
    int is_whole = notice->path->Length > notice->name->Length && notice->name->Length == 20 && notice->size > 0;
    heard += is_whole && argument == &heard;
    heard_base = notice->base;
}
static BOOL CALLBACK on_module(PCWSTR path, DWORD64 base, ULONG size, void *argument) {
    MODULEINFO info;
    CHECK(GetModuleInformation(GetCurrentProcess(), (HMODULE)base, &info, sizeof info));
    CHECK(info.lpBaseOfDll == (void *)base && info.SizeOfImage == size && wcslen(path) > 4);
    *(int *)argument += base == (DWORD64)GetModuleHandleA("first.dll") || base == (DWORD64)GetModuleHandleA("ntdll.dll");
    return TRUE;
}

typedef LONG (WINAPI *Lock)(ULONG, ULONG *, void **);
int main(void) {
    char path[MAX_PATH];
    CHECK(first_count(0) == 1 && first_count(1) == 0 && first_data == 7);
    // The program is the first one, although its DLLs are loaded before it starts. Compilers rely on it.
    CHECK(_tls_index == 0 && own == 7);
    HMODULE first = GetModuleHandleA("FIRST");
    CHECK((ULONG_PTR)first % 0x10000 == 0);
    CHECK(first && first == first_module() && first == LoadLibraryA("first.dll"));
    DWORD n = GetModuleFileNameA(first, path, MAX_PATH);
    CHECK(n == strlen(path) && !memcmp(path, "Z:\\", 3) && !strcmp(path + n - 10, "\\first.dll"));
    CHECK(GetModuleHandleA(path) == first && LoadLibraryA(path) == first);
    CHECK(GetModuleFileNameA(NULL, path, 5) == 5 && strlen(path) == 4 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    HMODULE found = NULL;
    CHECK(GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, (char *)&first_data, &found) && found == first);
    HMODULE kernel32 = GetModuleHandleW(L"kernel32.dll");
    void *tick = (void *)GetProcAddress(kernel32, "GetTickCount");
    found = NULL;
    CHECK(GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, (LPCWSTR)tick, &found) && found == kernel32);
    void *header = NULL;
    CHECK(RtlPcToFileHeader(tick, &header) == kernel32 && header == kernel32);

    CHECK((void *)GetProcAddress(first, "first_count") == (void *)first_count);
    CHECK(!GetProcAddress(first, "first_coun") && !GetProcAddress(first, "zzz") && GetLastError() == ERROR_PROC_NOT_FOUND);
    int (*by_number)(int) = (void *)GetProcAddress(first, MAKEINTRESOURCEA(42));
    CHECK(by_number && by_number(0) == 1);
    CHECK((void *)GetProcAddress(first, "first_ticks") == (void *)GetProcAddress(GetModuleHandleA("kernel32"), "GetTickCount"));

    ready = CreateEventA(NULL, 0, 0, NULL);
    go = CreateEventA(NULL, 1, 0, NULL);
    HANDLE threads[2];
    threads[0] = CreateThread(NULL, 0, early, NULL, 0, NULL);
    WaitForSingleObject(ready, INFINITE);
    CHECK(first_count(1) == 1);

    CHECK(!GetModuleHandleA("second.dll"));
    LONG (WINAPI *listen)(ULONG, void *, void *, void **), (WINAPI *stop)(void *);
    listen = (void *)GetProcAddress(GetModuleHandleA("ntdll"), "LdrRegisterDllNotification");
    stop = (void *)GetProcAddress(GetModuleHandleA("ntdll"), "LdrUnregisterDllNotification");
    void *cookie = NULL;
    CHECK(listen && stop && listen(0, on_dll, &heard, &cookie) == 0 && cookie);
    HMODULE second = LoadLibraryW(L"second");
    CHECK(heard == 1 && heard_base == second && stop(cookie) == 0 && stop(cookie) != 0);
    HMODULE ntdll = GetModuleHandleA("ntdll");
    Lock lock = (void *)GetProcAddress(ntdll, "LdrLockLoaderLock");
    LONG (WINAPI *unlock)(ULONG, void *) = (void *)GetProcAddress(ntdll, "LdrUnlockLoaderLock");
    LONG (WINAPI *start)(HANDLE *, ACCESS_MASK, void *, HANDLE, void *, void *, ULONG, SIZE_T, SIZE_T, SIZE_T, void *);
    LONG (WINAPI *next)(HANDLE, HANDLE, ACCESS_MASK, ULONG, ULONG, HANDLE *);
    start = (void *)GetProcAddress(ntdll, "NtCreateThreadEx");
    next = (void *)GetProcAddress(ntdll, "NtGetNextThread");
    ULONG state = 0;
    CHECK(lock && unlock && start && next && lock(0, &state, &cookie) == 0 && state == 1 && cookie);
    // This thread never runs, it is only looked for.
    HANDLE other = NULL, seen_thread = NULL;
    CHECK(start(&other, GENERIC_ALL, NULL, GetCurrentProcess(), late, NULL, 1, 0, 0, 0, NULL) == 0 && other);
    int count = 0, is_seen = 0;
    while (next(GetCurrentProcess(), seen_thread, GENERIC_ALL, 0, 0, &seen_thread) == 0 && count++ < 100)
        is_seen += GetThreadId(seen_thread) == GetThreadId(other);
    CHECK(is_seen == 1 && count >= 2);
    // The process environment block tells who has the lock.
    BYTE *peb;
    __asm__("movq %%gs:0x60, %0" : "=r"(peb));
    CRITICAL_SECTION *shown = *(CRITICAL_SECTION **)(peb + 0x110);
    CHECK(shown && (DWORD)(ULONG_PTR)shown->OwningThread == GetCurrentThreadId() && shown->RecursionCount == 1);
    CHECK(unlock(0, cookie) == 0 && !shown->OwningThread && shown->LockCount == -1 && unlock(0, cookie) != 0);
    BOOL (WINAPI *kind)(HANDLE, USHORT *, USHORT *) = (void *)GetProcAddress(GetModuleHandleA("kernel32"), "IsWow64Process2");
    USHORT other_kind = 1, native = 1;
    CHECK(kind && kind(GetCurrentProcess(), &other_kind, &native) && other_kind == 0 && native == IMAGE_FILE_MACHINE_AMD64);
    int known = 0;
    CHECK(EnumerateLoadedModulesW64(GetCurrentProcess(), on_module, &known) && known == 2);
    CHECK(second && ((Function)GetProcAddress(second, "second_sum"))() == 107);
    second_local = (Function)GetProcAddress(second, "second_local");
    // Refused, since both have thread-local variables: the calls below still arrive.
    CHECK(!DisableThreadLibraryCalls(first) && !DisableThreadLibraryCalls(second));
    CHECK(second_local() == 71 && second_local() == 72);
    SetEvent(go);
    threads[1] = CreateThread(NULL, 0, late, NULL, 0, NULL);
    WaitForMultipleObjects(2, threads, TRUE, INFINITE);
    CHECK(seen == 142 && second_local() == 73);
    CHECK(first_count(1) == 2 && first_count(2) == 2);

    // A DLL can be replaced by a view of memory with the same contents, in the same place.
    LONG (WINAPI *unmap)(HANDLE, void *) = (void *)GetProcAddress(ntdll, "NtUnmapViewOfSection");
    MODULEINFO info;
    CHECK(GetModuleInformation(GetCurrentProcess(), first, &info, sizeof info));
    HANDLE section = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_EXECUTE_READWRITE, 0, info.SizeOfImage, NULL);
    void *copy = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 0);
    CHECK(copy && memcpy(copy, first, info.SizeOfImage));
    first_data = 8; // only in the pages that go away
    CHECK(unmap(GetCurrentProcess(), (char *)first + 0x1234) == 0);
    MEMORY_BASIC_INFORMATION memory;
    CHECK(VirtualQuery(first, &memory, sizeof memory) && memory.State == MEM_FREE);
    CHECK(MapViewOfFileEx(section, FILE_MAP_WRITE | FILE_MAP_EXECUTE, 0, 0, 0, first) == first);
    CHECK(VirtualQuery(first, &memory, sizeof memory) && memory.Type == MEM_MAPPED && memory.AllocationBase == first);
    CHECK(first_data == 7 && first_count(0) == 1 && UnmapViewOfFile(copy));

    CHECK(!LoadLibraryA("absent.dll") && GetLastError() == ERROR_MOD_NOT_FOUND);
    CHECK(!LoadLibraryA("refuses.dll") && GetLastError() == ERROR_DLL_INIT_FAILED);
    CHECK(!GetModuleHandleA("refuses.dll"));
    // The same file next to the program goes before our own compiler, but only for the version that it is.
    CHECK(!LoadLibraryA("D3DCompiler_43.dll") && GetLastError() == ERROR_DLL_INIT_FAILED);
    CHECK(GetProcAddress(LoadLibraryA("d3dcompiler_47.dll"), "D3DCompile"));

    AddVectoredExceptionHandler(1, handler);
    seen = 0;
    first_raise(0xe0000001);
    CHECK(seen == 1);
    ((void (*)(void))GetProcAddress(second, "second_start"))();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
