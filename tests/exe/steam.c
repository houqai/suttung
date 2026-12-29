// The bridge must initialize the client's dependencies without running the client itself.
#include <windows.h>

#ifdef CLIENT
__declspec(dllimport) int first_count(int what);
__declspec(dllexport) int CreateInterface(void) { return first_count(0); }
BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) {
    ExitProcess(90 + reason);
}
#else
#include <stdio.h>
#define CHECK(x) do { if (!(x)) { printf("FAIL line %d: %s\n", __LINE__, #x); return 1; } } while (0)

int main(void) {
    const char *path = "C:\\Program Files (x86)\\Steam\\steamclient64.dll";
    CHECK(!GetModuleHandleA("first.dll"));
    HMODULE client = LoadLibraryA(path);
    CHECK(client);
    HMODULE first = GetModuleHandleA("first.dll");
    CHECK(first);
    int (*count)(int) = (void *)GetProcAddress(first, "first_count");
    CHECK(count && count(0) == 1);
    CHECK(LoadLibraryA(path) == client);
    CHECK(count(0) == 1);
    return 42;
}
#endif
