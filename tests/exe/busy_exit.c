// The program ends while another thread is still telling the DLL that it has started. The DLL must hear of both.
#include <stdio.h>
#include <windows.h>
#ifdef LIBRARY
__declspec(dllexport) volatile LONG is_busy;
BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) {
    if (reason == DLL_THREAD_ATTACH) is_busy = 1, Sleep(300);
    if (reason == DLL_PROCESS_DETACH) puts("detached"), fflush(stdout);
    return TRUE;
}
#else
__declspec(dllimport) volatile LONG is_busy;
static DWORD WINAPI work(void *unused) { return 0; }
int main(void) {
    CreateThread(NULL, 0, work, NULL, 0, NULL);
    while (!is_busy) Sleep(1);
    return 42;
}
#endif
