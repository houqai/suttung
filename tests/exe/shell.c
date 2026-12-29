// The same executable runs as parent and child.
#include <windows.h>
#include <shellapi.h>
#include <stdio.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu\n", __LINE__, GetLastError()); return 1; } } while (0)

int main(int argc, char **argv) {
    if (argc > 1) {
        CHECK(argc == 4 && !strcmp(argv[1], "two words") && !*argv[2] && !strcmp(argv[3], "a&b"));
        CHECK(GetFileAttributesW(L"marker") != INVALID_FILE_ATTRIBUTES);
        BOOL in_job = TRUE;
        CHECK(IsProcessInJob(GetCurrentProcess(), NULL, &in_job) && !in_job);
        JOBOBJECT_BASIC_LIMIT_INFORMATION limits;
        CHECK(!QueryInformationJobObject(NULL, JobObjectBasicLimitInformation, &limits, sizeof(limits), NULL));
        return 73;
    }
    WCHAR path[MAX_PATH];
    HMODULE version = LoadLibraryW(L"version.dll");
    DWORD (WINAPI *size_ex)(DWORD, LPCWSTR, DWORD *) = (void *)GetProcAddress(version, "GetFileVersionInfoSizeExW");
    CHECK(size_ex && !size_ex(1, L"nonexistent-file.exe", NULL) && GetLastError() == ERROR_FILE_NOT_FOUND);
    BOOL (WINAPI *query)(LPCVOID, LPCWSTR, LPVOID *, PUINT) = (void *)GetProcAddress(version, "VerQueryValueW");
    WORD block[] = { 28, 0, 0, 'v', 0, 0, 16, 2, 1, 'k', 0, 0, 'a', 0 };
    void *value;
    UINT length;
    CHECK(query && query(block, L"\\K", &value, &length) && value == block + 12 && length == 2);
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
    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    HRESULT (WINAPI *awareness)(HANDLE, int *) = (void *)GetProcAddress(shcore, "GetProcessDpiAwareness");
    HRESULT (WINAPI *monitor_dpi)(HMONITOR, int, UINT *, UINT *) = (void *)GetProcAddress(shcore, "GetDpiForMonitor");
    int aware = -1;
    UINT x = 0, y = 0;
    CHECK(awareness && awareness(GetCurrentProcess(), &aware) == S_OK && aware == 1);
    CHECK(monitor_dpi && monitor_dpi(MonitorFromWindow(NULL, MONITOR_DEFAULTTOPRIMARY), 0, &x, &y) == S_OK);
    CHECK(x == GetDpiForSystem() && y == x && FAILED(monitor_dpi(NULL, 0, &x, &y)));
    BOOL (WINAPI *themed)(void) = (void *)GetProcAddress(LoadLibraryW(L"uxtheme.dll"), "IsThemeActive");
    CHECK(themed && !themed());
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
    CHECK(ShellExecuteExW(&info) && !info.hProcess);
    return 42;
}
