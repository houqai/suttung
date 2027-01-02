// Runs without the C runtime: only kernel32, entry point is start().
#include <windows.h>

static HANDLE out;
static void print(const char *s) {
    DWORD n = 0, done;
    while (s[n]) n++;
    WriteFile(out, s, n, &done, NULL);
}
static void check(int ok, const char *name) {
    print(ok ? "ok " : "FAIL ");
    print(name);
    print("\n");
    if (!ok) ExitProcess(1);
}

// Pointers in data need relocations when the image moves.
static const char *const volatile words[] = {"relocated", "pointers"};

// TLS directory written by hand, since there is no C runtime to provide it.
static volatile int callback_ran;
static void NTAPI on_tls(PVOID module, DWORD reason, PVOID reserved) {
    callback_ran = reason == DLL_PROCESS_ATTACH && module == (PVOID)GetModuleHandleA(NULL);
}
static int tls_template[2] = {1234, 0};
static ULONG tls_index = 99;
static PIMAGE_TLS_CALLBACK tls_callbacks[] = {on_tls, NULL};
const IMAGE_TLS_DIRECTORY64 _tls_used = {
    (ULONGLONG)&tls_template[0], (ULONGLONG)&tls_template[1],
    (ULONGLONG)&tls_index, (ULONGLONG)tls_callbacks};

void start(void) {
    DWORD done;
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    print("Hello from Windows code!\n");

    check(words[0][0] == 'r' && words[1][0] == 'p', "data pointers");

    void **tls = *(void ***)((char *)NtCurrentTeb() + 0x58);
    check(callback_ran, "tls callback");
    check(tls_index == 0 && *(int *)tls[0] == 1234, "tls data");

    char *heap = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 100);
    check(heap && heap[99] == 0 && HeapFree(GetProcessHeap(), 0, heap), "heap");

    char *mem = VirtualAlloc(NULL, 0x20000, MEM_RESERVE, PAGE_NOACCESS);
    check(mem && ((ULONG_PTR)mem & 0xffff) == 0, "reserve");
    check(VirtualAlloc(mem + 0x1000, 0x1000, MEM_COMMIT, PAGE_READWRITE) == mem + 0x1000, "commit");
    mem[0x1000] = 7;
    // Reset memory can be used again at once. Pages that are only partly inside keep what they have.
    check(VirtualAlloc(mem + 0x4000, 0x3000, MEM_COMMIT, PAGE_READWRITE) == mem + 0x4000, "commit more");
    for (volatile char *p = mem + 0x4000; p < mem + 0x7000; p++) *p = 5;
    check(VirtualAlloc(mem + 0x4800, 0x2000, MEM_RESET, PAGE_NOACCESS) == mem + 0x4800, "reset");
    check(mem[0x47ff] == 5 && mem[0x4800] == 5 && mem[0x6800] == 5 && mem[0x5000] != 5, "what reset leaves");
    mem[0x5000] = 9;
    check(mem[0x5000] == 9 && !VirtualAlloc(mem + 0x40000, 0x1000, MEM_RESET, PAGE_NOACCESS), "after reset");
    check(mem[0x1000] == 7 && VirtualFree(mem, 0, MEM_RELEASE), "release");

    // Generated code: mov eax, 42; ret
    unsigned char *code = VirtualAlloc(NULL, 6, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    code[0] = 0xb8; code[1] = 42; code[2] = code[3] = code[4] = 0; code[5] = 0xc3;
    DWORD old;
    check(VirtualProtect(code, 6, PAGE_EXECUTE_READ, &old) && ((int (*)(void))code)() == 42, "generated code");

    HANDLE f = CreateFileW(L".\\suttung-test.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    check(f != INVALID_HANDLE_VALUE && WriteFile(f, "data", 4, &done, NULL) && done == 4 && CloseHandle(f), "write file");
    char buf[8];
    f = CreateFileA("suttung-test.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    check(ReadFile(f, buf, 8, &done, NULL) && done == 4 && buf[3] == 'a' && CloseHandle(f), "read file");
    check(DeleteFileW(L"suttung-test.txt"), "delete file");
    f = CreateFileA("suttung-test.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    check(f == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_NOT_FOUND, "last error");

    ULONGLONG(WINAPI *ticks)(void) = (void *)GetProcAddress(GetModuleHandleA("kernel32.dll"), "GetTickCount64");
    ULONGLONG before = ticks();
    Sleep(20);
    check(ticks() - before >= 20, "GetProcAddress, Sleep");

    WriteConsoleW(out, L"\x041f\x0440\x0438\x0432\x0435\x0442\n", 7, &done, NULL);
    print(GetCommandLineA());
    print("\n");
    ExitProcess(42);
}
