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
