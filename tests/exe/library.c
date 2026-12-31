// Built three times: as first.dll, as second.dll (needs first.dll), and as refuses.dll.
#include <stdio.h>
#include <windows.h>

#ifdef SECOND
__declspec(dllimport) int first_count(int what);
__declspec(dllimport) extern int first_data;
static __declspec(thread) int local = 70;
__declspec(dllexport) int second_sum(void) { return first_count(0) * 100 + first_data; }
__declspec(dllexport) int second_local(void) { return ++local; }
// A thread that the DLL waits for when the process ends.
static HANDLE quit, worker;
static DWORD WINAPI work(void *unused) { return WaitForSingleObject(quit, INFINITE); }
__declspec(dllexport) void second_start(void) {
    quit = CreateEventW(NULL, TRUE, FALSE, NULL);
    worker = CreateThread(NULL, 0, work, NULL, 0, NULL);
}
BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) {
    if (reason == DLL_PROCESS_ATTACH) return first_count(0) == 1; // first.dll is ready before
    if (reason == DLL_PROCESS_DETACH) {
        SetEvent(quit);
        puts(WaitForSingleObject(worker, 5000) ? "second is stuck" : "second detached"), fflush(stdout);
    }
    return TRUE;
}
#elif defined(REFUSES)
BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) { return FALSE; }
#else
static LONG counts[4];
static HINSTANCE module;
__declspec(dllexport) int first_data = 7;
__declspec(dllexport) int first_count(int what) {
    return what == 0 ? counts[DLL_PROCESS_ATTACH] : what == 1 ? counts[DLL_THREAD_ATTACH] : counts[DLL_THREAD_DETACH];
}
__declspec(dllexport) HINSTANCE first_module(void) { return module; }
__declspec(dllexport) int first_raise(DWORD code) {
    RaiseException(code, 0, 0, NULL);
    return counts[0]; // so that the call above is not a jump
}
BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) {
    module = self;
    InterlockedIncrement(&counts[reason]);
    if (reason == DLL_PROCESS_DETACH) puts("first detached"), fflush(stdout);
    return TRUE;
}
#endif
