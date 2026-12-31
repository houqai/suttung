// A plugin loads after the game has changed its environment.
#include <windows.h>

#ifdef RUNTIME
void *memset(void *out, int value, size_t n) {
    for (size_t i = 0; i < n; i++) ((unsigned char *)out)[i] = value;
    return out;
}
BOOL WINAPI attach(HINSTANCE module, DWORD reason, LPVOID reserved) {
    return TRUE;
}
#elif defined(PLUGIN)
BOOL WINAPI attach(HINSTANCE module, DWORD reason, LPVOID reserved) {
    char bytes[12];
    memset(bytes, 42, sizeof bytes);
    return bytes[11] == 42;
}
#else
void start(void) {
    SetEnvironmentVariableA("STEAM_COMPAT_CLIENT_INSTALL_PATH", NULL);
    if (!LoadLibraryA("plugin.dll")) ExitProcess(GetLastError());
    HMODULE runtime = GetModuleHandleA("VCRUNTIME140.dll");
    if (!runtime) ExitProcess(GetLastError());
    HMODULE again = LoadLibraryA("C:\\Windows\\System32\\vcruntime140.dll");
    ExitProcess(runtime == again ? 0 : 1);
}
#endif
