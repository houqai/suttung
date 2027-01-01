// The same executable runs as parent and child.
#include <windows.h>
#include <shellapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <tlhelp32.h>
#include <psapi.h>
#include <winperf.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu\n", __LINE__, GetLastError()); return 1; } } while (0)

// What the child reads in its parent.
static volatile ULONGLONG secret;
static BYTE pattern[200000];

int main(int argc, char **argv) {
    if (argc == 2) return 0;
    if (argc == 5) {
        printf("[%s] %s %d\n", argv[2], getenv("SHELL_TEST"), GetFileAttributesW(L"marker") != INVALID_FILE_ATTRIBUTES);
        return 74;
    }
    if (argc == 7) {
        DWORD n;
        return !WriteFile((HANDLE)strtoull(argv[2], NULL, 10), "given", 5, &n, NULL);
    }
    if (argc == 6) Sleep(INFINITE);
    if (argc > 1) {
        CHECK(argc == 4 && !strcmp(argv[1], "two words") && !*argv[2] && !strcmp(argv[3], "a&b"));
        CHECK(GetFileAttributesW(L"marker") != INVALID_FILE_ATTRIBUTES);
        BOOL in_job = TRUE;
        CHECK(IsProcessInJob(GetCurrentProcess(), NULL, &in_job) && !in_job);
        JOBOBJECT_BASIC_LIMIT_INFORMATION limits;
        CHECK(!QueryInformationJobObject(NULL, JobObjectBasicLimitInformation, &limits, sizeof(limits), NULL));
        // The parent waits meanwhile. It can be found and read.
        WCHAR own_path[MAX_PATH], name[MAX_PATH];
        GetModuleFileNameW(NULL, own_path, MAX_PATH);
        WCHAR *own_name = wcsrchr(own_path, L'\\') + 1;
        PROCESSENTRY32W entry = { sizeof entry };
        HANDLE list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        CHECK(Process32FirstW(list, &entry) && entry.th32ProcessID == GetCurrentProcessId());
        DWORD parent_id = entry.th32ParentProcessID;
        CHECK(Process32NextW(list, &entry) && entry.th32ProcessID == parent_id && !wcscmp(entry.szExeFile, own_name));
        CHECK(!Process32NextW(list, &entry));
        HANDLE parent = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, FALSE, parent_id);
        CHECK(parent && GetProcessId(parent) == parent_id);
        DWORD name_len = MAX_PATH;
        CHECK(QueryFullProcessImageNameW(parent, 0, name, &name_len) && !_wcsicmp(wcsrchr(name, L'\\') + 1, own_name));
        // Without relocations it would be the same address. So take the one that the parent reports.
        HMODULE module;
        DWORD needed;
        CHECK(K32EnumProcessModules(parent, &module, sizeof module, &needed) && needed == sizeof module);
        static BYTE own[200000], theirs[200000];
        SIZE_T done;
        CHECK(ReadProcessMemory(parent, (BYTE *)module + ((BYTE *)&secret - (BYTE *)GetModuleHandleW(NULL)), theirs, 8, &done));
        CHECK(done == 8 && *(ULONGLONG *)theirs == 0x1234567890);
        CHECK(ReadProcessMemory(parent, module, theirs, 0x400, &done) && done == 0x400 && !memcmp(theirs, "MZ", 2));
        CHECK(!ReadProcessMemory(parent, (void *)16, theirs, 8, &done) && GetLastError() == ERROR_PARTIAL_COPY && !done);
        // A long read goes in parts. It is still possible after one that failed.
        BYTE *big = (BYTE *)module + ((BYTE *)&pattern - (BYTE *)GetModuleHandleW(NULL));
        for (int i = 0; i < (int)sizeof own; i++) own[i] = (BYTE)(i * 7 / 5);
        CHECK(ReadProcessMemory(parent, big, theirs, sizeof theirs, &done) && !memcmp(own, theirs, sizeof own));
        CHECK(CloseHandle(parent));
        // The same as performance counters: a header, one object with two counters, and two processes.
        static BYTE counters[8192];
        DWORD size = 16, kind;
        CHECK(RegQueryValueExW(HKEY_PERFORMANCE_DATA, L"230", NULL, &kind, counters, &size) == ERROR_MORE_DATA);
        size = sizeof counters;
        CHECK(!RegQueryValueExW(HKEY_PERFORMANCE_DATA, L"230", NULL, &kind, counters, &size) && kind == REG_BINARY);
        PERF_DATA_BLOCK *block = (void *)counters;
        CHECK(!memcmp(block->Signature, L"PERF", 8) && block->TotalByteLength == size && block->NumObjectTypes == 1);
        PERF_OBJECT_TYPE *object = (void *)(counters + block->HeaderLength);
        CHECK(object->ObjectNameTitleIndex == 230 && object->NumInstances == 2 && object->NumCounters == 2);
        PERF_COUNTER_DEFINITION *id = (void *)((BYTE *)object + object->HeaderLength);
        PERF_COUNTER_DEFINITION *creator = (void *)((BYTE *)id + id->ByteLength);
        PERF_INSTANCE_DEFINITION *instance = (void *)((BYTE *)object + object->DefinitionLength);
        BYTE *values = (BYTE *)instance + instance->ByteLength;
        CHECK(!wcsncmp((WCHAR *)((BYTE *)instance + instance->NameOffset), own_name, 5));
        CHECK(*(DWORD *)(values + id->CounterOffset) == GetCurrentProcessId());
        CHECK(*(DWORD *)(values + creator->CounterOffset) == parent_id);
        size = sizeof counters;
        CHECK(!RegQueryValueExW(HKEY_PERFORMANCE_DATA, L"Counter 009", NULL, &kind, counters, &size) && kind == REG_MULTI_SZ);
        CHECK(!wcscmp((WCHAR *)counters, L"230") && !wcscmp((WCHAR *)counters + 4, L"Process"));
        return 73;
    }
    secret = 0x1234567890;
    for (int i = 0; i < (int)sizeof pattern; i++) pattern[i] = (BYTE)(i * 7 / 5);
    CHECK(!OpenProcess(PROCESS_VM_READ, FALSE, 1)); // no program of Windows has started this one
    WCHAR path[MAX_PATH];
    HMODULE version = LoadLibraryW(L"version.dll");
    DWORD (WINAPI *size_ex)(DWORD, LPCWSTR, DWORD *) = (void *)GetProcAddress(version, "GetFileVersionInfoSizeExW");
    CHECK(size_ex && !size_ex(1, L"nonexistent-file.exe", NULL) && GetLastError() == ERROR_FILE_NOT_FOUND);
    HMODULE same = LoadLibraryA("api-ms-win-core-version-l1-1-1.dll");
    CHECK(same && GetProcAddress(same, "GetFileVersionInfoSizeExW") == (FARPROC)size_ex);
    BOOL (WINAPI *query)(LPCVOID, LPCWSTR, LPVOID *, PUINT) = (void *)GetProcAddress(version, "VerQueryValueW");
    BOOL (WINAPI *query_a)(LPCVOID, LPCSTR, LPVOID *, PUINT) = (void *)GetProcAddress(version, "VerQueryValueA");
    DWORD (WINAPI *size_a)(LPCSTR, DWORD *) = (void *)GetProcAddress(version, "GetFileVersionInfoSizeA");
    BOOL (WINAPI *info_a)(LPCSTR, DWORD, DWORD, LPVOID) = (void *)GetProcAddress(version, "GetFileVersionInfoA");
    CHECK(size_a && !size_a("nonexistent-file.exe", NULL) && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(info_a && !info_a("nonexistent-file.exe", 0, 0, NULL) && GetLastError() == ERROR_FILE_NOT_FOUND);
    // The system DLLs have the version of Windows.
    BYTE of_system[400];
    VS_FIXEDFILEINFO *numbers;
    UINT numbers_size;
    CHECK(size_a("kernel32.dll", NULL) && size_a("C:\\Windows\\System32\\user32.dll", NULL) <= sizeof of_system);
    CHECK(info_a("C:\\Windows\\System32\\kernel32.dll", 0, sizeof of_system, of_system));
    CHECK(query_a(of_system, "\\", (void **)&numbers, &numbers_size) && numbers_size == sizeof *numbers);
    CHECK(numbers->dwSignature == VS_FFI_SIGNATURE && numbers->dwFileVersionMS == 10 << 16);
    CHECK(HIWORD(numbers->dwFileVersionLS) == 19045);
    WORD *language;
    CHECK(query_a(of_system, "\\VarFileInfo\\Translation", (void **)&language, &numbers_size) && numbers_size == 4);
    CHECK(language[0] == 0x409 && language[1] == 1200);
    WORD block[] = { 32, 4, 0, 'v', 0, 0, 0x1234, 0x5678, 16, 2, 1, 'k', 0, 0, 'a', 0 };
    void *value;
    UINT length;
    CHECK(query && query(block, L"\\K", &value, &length) && value == block + 14 && length == 2);
    CHECK(query_a && query_a(block, "\\", &value, &length) && value == block + 6 && length == 4);
    CHECK(query_a(block, "\\K", &value, &length) && length == 2 && !strcmp((char *)value, "a"));
    NONCLIENTMETRICSW metrics = { sizeof metrics };
    CHECK(SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, sizeof metrics, &metrics, 0));
    CHECK(metrics.iCaptionHeight > 0 && metrics.iMenuHeight > 0 && metrics.lfMessageFont.lfHeight < 0);
    CHECK(!wcscmp(metrics.lfCaptionFont.lfFaceName, L"Segoe UI") && !wcscmp(metrics.lfMessageFont.lfFaceName, L"Segoe UI"));
    // Programs for old versions of Windows do not know the last field.
    metrics.cbSize = offsetof(NONCLIENTMETRICSW, iPaddedBorderWidth);
    metrics.iPaddedBorderWidth = 77;
    CHECK(SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, &metrics, 0) && metrics.iPaddedBorderWidth == 77);
    metrics.cbSize = 8;
    CHECK(!SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, 8, &metrics, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    NONCLIENTMETRICSA narrow = { sizeof narrow };
    CHECK(SystemParametersInfoA(SPI_GETNONCLIENTMETRICS, sizeof narrow, &narrow, 0));
    CHECK(!strcmp(narrow.lfMessageFont.lfFaceName, "Segoe UI"));
    ICONMETRICSW icons = { sizeof icons };
    CHECK(SystemParametersInfoW(SPI_GETICONMETRICS, sizeof icons, &icons, 0) && icons.lfFont.lfWeight == FW_NORMAL);
    HIGHCONTRASTW contrast = { sizeof contrast };
    CHECK(SystemParametersInfoW(SPI_GETHIGHCONTRAST, sizeof contrast, &contrast, 0) && !(contrast.dwFlags & HCF_HIGHCONTRASTON));
    // The trail behind the mouse: setting it has no address to write to.
    int trail = 9, sonar = 9;
    STICKYKEYS sticky = { sizeof sticky, 9 };
    CHECK(SystemParametersInfoW(SPI_GETMOUSETRAILS, 0, &trail, 0) && !trail);
    CHECK(SystemParametersInfoW(SPI_SETMOUSETRAILS, 0, NULL, 0));
    CHECK(SystemParametersInfoW(SPI_GETMOUSESONAR, 0, &sonar, 0) && !sonar && SystemParametersInfoW(SPI_SETMOUSESONAR, 0, NULL, 0));
    CHECK(SystemParametersInfoW(SPI_GETSTICKYKEYS, sizeof sticky, &sticky, 0) && !sticky.dwFlags && sticky.cbSize == sizeof sticky);
    // The graphics card is among the devices.
    HMODULE setup = LoadLibraryW(L"setupapi.dll");
    HANDLE (WINAPI *devices)(const GUID *, LPCWSTR, HWND, DWORD) = (void *)GetProcAddress(setup, "SetupDiGetClassDevsW");
    BOOL (WINAPI *next_device)(HANDLE, DWORD, void *) = (void *)GetProcAddress(setup, "SetupDiEnumDeviceInfo");
    BOOL (WINAPI *about_device)(HANDLE, void *, DWORD, DWORD *, void *, DWORD, DWORD *) =
        (void *)GetProcAddress(setup, "SetupDiGetDeviceRegistryPropertyW");
    static const GUID display = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
    static const GUID keyboards = {0x4d36e96b, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
    struct { DWORD size; GUID class_id; DWORD number; ULONG_PTR reserved; } device = { sizeof device };
    HANDLE cards = devices(&display, NULL, NULL, 2);
    DWORD wanted = 0;
    WCHAR hardware[200];
    CHECK(next_device(cards, 0, &device) && IsEqualGUID(&device.class_id, &display));
    CHECK(!about_device(cards, &device, 1, NULL, NULL, 0, &wanted) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(about_device(cards, &device, 1, NULL, hardware, sizeof hardware, &wanted) && !wcsncmp(hardware, L"PCI\\VEN_", 8));
    CHECK(!hardware[wanted / 2 - 1] && !hardware[wanted / 2 - 2] && !next_device(cards, 1, &device));
    CHECK(!next_device(devices(&keyboards, NULL, NULL, 2), 0, &device) && GetLastError() == ERROR_NO_MORE_ITEMS);
    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    HRESULT (WINAPI *awareness)(HANDLE, int *) = (void *)GetProcAddress(shcore, "GetProcessDpiAwareness");
    HRESULT (WINAPI *monitor_dpi)(HMONITOR, int, UINT *, UINT *) = (void *)GetProcAddress(shcore, "GetDpiForMonitor");
    int aware = -1;
    UINT x = 0, y = 0;
    CHECK(awareness && awareness(GetCurrentProcess(), &aware) == S_OK && aware == 0);
    CHECK(monitor_dpi && monitor_dpi(MonitorFromWindow(NULL, MONITOR_DEFAULTTOPRIMARY), 0, &x, &y) == S_OK);
    CHECK(x == GetDpiForSystem() && y == x && FAILED(monitor_dpi(NULL, 0, &x, &y)));
    BOOL (WINAPI *themed)(void) = (void *)GetProcAddress(LoadLibraryW(L"uxtheme.dll"), "IsThemeActive");
    CHECK(themed && !themed());
    // Regions as WPF asks for them.
    HRGN region = CreateRectRgn(1, 2, 30, 40), whole = CreateRectRgn(0, 0, 0, 0);
    RECT outside = { 30, 0, 50, 50 }, inside_part = { 29, 39, 50, 50 };
    CHECK(!RectInRegion(region, &outside) && RectInRegion(region, &inside_part));
    union { RGNDATA data; BYTE bytes[64]; } parts;
    CHECK(GetRegionData(region, 0, NULL) == 48 && !GetRegionData(region, 47, &parts.data));
    CHECK(GetRegionData(region, sizeof parts, &parts.data) == 48 && parts.data.rdh.nCount == 1);
    CHECK(parts.data.rdh.rcBound.right == 30 && ((RECT *)parts.data.Buffer)->bottom == 40);
    WNDCLASSW class = { .lpfnWndProc = DefWindowProcW, .lpszClassName = L"plain" };
    CHECK(RegisterClassW(&class));
    HWND window = CreateWindowW(L"plain", L"", WS_POPUP | WS_VISIBLE, 50, 60, 100, 80, NULL, NULL, NULL, NULL);
    HDC dc = GetDC(window);
    RECT where;
    CHECK(window && GetRandomRgn(dc, whole, SYSRGN) == 1 && GetRgnBox(whole, &where) == SIMPLEREGION);
    CHECK(where.left == 50 && where.top == 60 && where.right == 150 && where.bottom == 140);
    CHECK(ReleaseDC(window, dc) && DestroyWindow(window) && DeleteObject(region) && DeleteObject(whole));
    // Bits of ntdll: the search starts again at the beginning.
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    struct { ULONG size, *bits; } map;
    ULONG words[2] = { 0x0000000f, 0xffffffff };
    void (WINAPI *start)(void *, ULONG *, ULONG) = (void *)GetProcAddress(ntdll, "RtlInitializeBitMap");
    void (WINAPI *clear)(void *, ULONG, ULONG) = (void *)GetProcAddress(ntdll, "RtlClearBits");
    ULONG (WINAPI *take)(void *, ULONG, ULONG) = (void *)GetProcAddress(ntdll, "RtlFindClearBitsAndSet");
    start(&map, words, 64);
    CHECK(take(&map, 3, 40) == 4 && words[0] == 0x7f);
    clear(&map, 30, 4);
    CHECK(words[1] == 0xfffffffc && take(&map, 28, 0) == ~0u && take(&map, 27, 0) == 7 && words[1] == 0xffffffff);
    LONG (WINAPI *verify)(OSVERSIONINFOEXW *, ULONG, ULONGLONG) = (void *)GetProcAddress(ntdll, "RtlVerifyVersionInfo");
    OSVERSIONINFOEXW least = { sizeof least, 10 };
    ULONGLONG at_least = VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL);
    CHECK(!verify(&least, VER_MAJORVERSION, at_least));
    least.dwMajorVersion = 11;
    CHECK(verify(&least, VER_MAJORVERSION, at_least) == (LONG)0xc0000059);
    HMODULE wer = LoadLibraryW(L"api-ms-win-core-windowserrorreporting-l1-1-0.dll");
    typedef HRESULT (WINAPI *Registration)(PCWSTR, void *);
    Registration add = (void *)GetProcAddress(wer, "WerRegisterRuntimeExceptionModule");
    Registration remove_module = (void *)GetProcAddress(wer, "WerUnregisterRuntimeExceptionModule");
    CHECK(add && remove_module);
    CHECK(add(L"runtime.dll", &path) == S_OK);
    CHECK(FAILED(remove_module(L"runtime.dll", NULL)));
    CHECK(remove_module(L"runtime.dll", &path) == S_OK);
    CHECK(GetModuleFileNameW(NULL, path, MAX_PATH));
    SHELLEXECUTEINFOW info = {0};
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_INVALID_PARAMETER);
    info.cbSize = sizeof(info);
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = L"open";
    info.lpFile = L"does-not-exist.exe";
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_FILE_NOT_FOUND && !info.hProcess);
    info.lpFile = L"https://example.invalid/";
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_NO_ASSOCIATION);
    info.lpFile = path;
    info.lpVerb = L"runas";
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_NO_ASSOCIATION);
    info.lpVerb = L"open";
    info.lpDirectory = L"missing-directory";
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_DIRECTORY);
    info.lpDirectory = L"child dir";
    info.lpFile = L"invalid.exe";
    CHECK(!ShellExecuteExW(&info) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    info.lpFile = path;
    info.lpParameters = L"\"two words\" \"\" a&b";
    CHECK(ShellExecuteExW(&info) && (ULONG_PTR)info.hInstApp > 32 && info.hProcess);
    DWORD pid = GetProcessId(info.hProcess), code;
    CHECK(pid && pid != GetCurrentProcessId());
    CHECK(WaitForSingleObject(info.hProcess, 15000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(info.hProcess, &code) && code == 73);
    CHECK(WaitForSingleObject(info.hProcess, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(info.hProcess));
    info.fMask = SEE_MASK_FLAG_NO_UI;
    info.lpVerb = NULL;
    info.lpParameters = L"alone"; // the parent does not wait for this one, so it must not look for it
    CHECK(ShellExecuteExW(&info) && !info.hProcess);

    // The same with CreateProcess: the output of the child, a variable, a folder, and the code at the end.
    STARTUPINFOW startup = { sizeof startup };
    PROCESS_INFORMATION child;
    WCHAR line[2 * MAX_PATH];
    HANDLE from, to;
    CHECK(CreatePipe(&from, &to, NULL, 0));
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE), startup.hStdOutput = to, startup.hStdError = to;
    swprintf(line, 2 * MAX_PATH, L"\"%ls\" print \"a b\" c d", path);
    CHECK(CreateProcessW(NULL, line, NULL, NULL, TRUE, CREATE_UNICODE_ENVIRONMENT, L"SHELL_TEST=yes\0", L"child dir", &startup, &child));
    CHECK(child.hProcess && child.hThread && child.dwProcessId == GetProcessId(child.hProcess) && CloseHandle(to));
    char text[64] = "";
    DWORD all = 0;
    while (all < sizeof text - 1 && ReadFile(from, text + all, sizeof text - 1 - all, &pid, NULL) && pid) all += pid;
    CHECK(!strncmp(text, "[a b] yes 1", 11));
    CHECK(WaitForSingleObject(child.hProcess, 15000) == WAIT_OBJECT_0 && WaitForSingleObject(child.hThread, 0) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(child.hProcess, &code) && code == 74 && CloseHandle(child.hProcess) && CloseHandle(child.hThread));
    // Only handles of files can be handed on, and they keep their numbers.
    STARTUPINFOEXW more = { startup };
    char room[256];
    SIZE_T size = 0;
    more.StartupInfo.cb = sizeof more, more.lpAttributeList = (void *)room;
    CHECK(!InitializeProcThreadAttributeList(NULL, 1, 0, &size) && size && size <= sizeof room);
    CHECK(InitializeProcThreadAttributeList(more.lpAttributeList, 1, 0, &size));
    CHECK(CreatePipe(&from, &to, NULL, 0));
    HANDLE given[1] = { to };
    CHECK(UpdateProcThreadAttribute(more.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, given, sizeof given, NULL, NULL));
    swprintf(line, 2 * MAX_PATH, L"x write %llu 1 2 3 4", (ULONGLONG)to);
    more.StartupInfo.dwFlags = 0;
    CHECK(CreateProcessW(path, line, NULL, NULL, TRUE, EXTENDED_STARTUPINFO_PRESENT, NULL, NULL, &more.StartupInfo, &child));
    CHECK(CloseHandle(to) && WaitForSingleObject(child.hProcess, 15000) == WAIT_OBJECT_0);
    CHECK(ReadFile(from, text, sizeof text, &pid, NULL) && pid == 5 && !memcmp(text, "given", 5));
    given[0] = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(!CreateProcessW(path, line, NULL, NULL, TRUE, EXTENDED_STARTUPINFO_PRESENT, NULL, NULL, &more.StartupInfo, &child));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    DeleteProcThreadAttributeList(more.lpAttributeList);
    startup.dwFlags = 0;
    // One that never ends by itself, with the name apart from the line
    CHECK(CreateProcessW(path, L"x wait 1 2 3 4", NULL, NULL, FALSE, 0, NULL, NULL, &startup, &child));
    CHECK(WaitForSingleObject(child.hProcess, 100) == WAIT_TIMEOUT && TerminateProcess(child.hProcess, 1));
    CHECK(WaitForSingleObject(child.hProcess, 15000) == WAIT_OBJECT_0);
    CHECK(!CreateProcessW(NULL, wcscpy(line, L"does-not-exist.exe x"), NULL, NULL, FALSE, 0, NULL, NULL, &startup, &child));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(!CreateProcessW(path, NULL, NULL, NULL, FALSE, 0, NULL, L"missing-directory", &startup, &child));
    CHECK(GetLastError() == ERROR_DIRECTORY);
    return 42;
}
