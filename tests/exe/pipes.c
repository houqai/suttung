#include <windows.h>
#include <shellapi.h>
#include <stdio.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu\n", __LINE__, GetLastError()); return 1; } } while (0)

/// A file with a completion port gives one packet for each read, and never succeeds at once.
static int port_of_file(void) {
    wchar_t folder[MAX_PATH], path[MAX_PATH];
    char text[8] = "";
    DWORD n;
    ULONG_PTR key;
    OVERLAPPED at = {.Offset = 2}, *done;
    GetTempPathW(MAX_PATH, folder), GetTempFileNameW(folder, L"prt", 0, path);
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(WriteFile(file, "abcdef", 6, &n, NULL) && n == 6 && CloseHandle(file));
    file = CreateFileW(path, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    HANDLE port = CreateIoCompletionPort(file, NULL, 77, 1);
    CHECK(!ReadFile(file, text, 3, NULL, &at) && GetLastError() == ERROR_IO_PENDING);
    CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 1000) && n == 3 && key == 77 && done == &at && !strcmp(text, "cde"));
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 0) && GetLastError() == WAIT_TIMEOUT && !done);
    CloseHandle(file), CloseHandle(port), DeleteFileW(path);
    return 0;
}

static DWORD WINAPI answer(void *server) {
    char data[16];
    DWORD n;
    // An answer is one message, even if it arrives in parts.
    if (ReadFile(server, data, sizeof data, &n, NULL) && n == 3) WriteFile(server, "answer", 6, &n, NULL);
    return 0;
}
/// Messages keep their borders.
static int messages(void) {
    WCHAR name[64];
    char data[16] = "";
    DWORD n, waiting, left, mode = PIPE_READMODE_MESSAGE;
    swprintf(name, 64, L"\\\\.\\pipe\\messages-%lu", GetCurrentProcessId());
    CHECK(CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX, PIPE_READMODE_MESSAGE, 1, 0, 0, 0, NULL) == INVALID_HANDLE_VALUE);
    HANDLE server = CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE, 1, 0, 0, 0, NULL);
    HANDLE client = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(server != INVALID_HANDLE_VALUE && client != INVALID_HANDLE_VALUE);
    CHECK(!ConnectNamedPipe(server, NULL) && GetLastError() == ERROR_PIPE_CONNECTED);
    CHECK(WriteFile(client, "first", 5, &n, NULL) && WriteFile(client, "2nd", 3, &n, NULL) && n == 3);
    CHECK(PeekNamedPipe(server, data, 2, &n, &waiting, &left) && n == 2 && waiting == 5 && left == 3);
    CHECK(!ReadFile(server, data, 4, &n, NULL) && GetLastError() == ERROR_MORE_DATA && n == 4 && !memcmp(data, "firs", 4));
    CHECK(ReadFile(server, data, 16, &n, NULL) && n == 1 && *data == 't');
    CHECK(ReadFile(server, data, 16, &n, NULL) && n == 3 && !memcmp(data, "2nd", 3));
    CHECK(!TransactNamedPipe(client, "ask", 3, data, 16, &n, NULL) && GetLastError() == ERROR_BAD_PIPE);
    CHECK(SetNamedPipeHandleState(client, &mode, NULL, NULL));
    HANDLE thread = CreateThread(NULL, 0, answer, server, 0, NULL);
    CHECK(WaitForSingleObject(thread, 100) == WAIT_TIMEOUT); // the server waits until there is a message
    CHECK(TransactNamedPipe(client, "ask", 3, data, 16, &n, NULL) && n == 6 && !memcmp(data, "answer", 6));
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0 && CloseHandle(thread));
    CHECK(CloseHandle(client) && !ReadFile(server, data, 16, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE);
    return !CloseHandle(server);
}

int main(int argc, char **argv) {
    DWORD n;
    char data[8];
    if (argc > 1) {
        HANDLE client = CreateFileA(argv[1], GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(client != INVALID_HANDLE_VALUE && GetFileType(client) == FILE_TYPE_PIPE);
        CHECK(WriteFile(client, "hello", 5, &n, NULL) && n == 5);
        CHECK(ReadFile(client, data, 3, &n, NULL) && n == 3 && !memcmp(data, "bye", 3));
        CHECK(CloseHandle(client));
        return 73;
    }
    if (port_of_file() || messages()) return 1;
    BOOL ready;
    HANDLE low = CreateMemoryResourceNotification(LowMemoryResourceNotification);
    CHECK(low && QueryMemoryResourceNotification(low, &ready));
    DWORD status = WaitForSingleObject(low, 0);
    CHECK(status == WAIT_TIMEOUT || status == WAIT_OBJECT_0);
    CHECK(CloseHandle(low));
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_EXECUTE_READWRITE, 0, 65536, NULL);
    CHECK(section);
    char *a = MapViewOfFile(section, FILE_MAP_WRITE | FILE_MAP_EXECUTE, 0, 0, 0);
    CHECK(a && !((ULONG_PTR)a & 65535));
    char *b = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0);
    CHECK(b && a != b);
    *a = 42;
    CHECK(CloseHandle(section) && UnmapViewOfFile(a));
    CHECK(*b == 42 && UnmapViewOfFile(b));
    // Shared memory can be found by its name for as long as somebody has it.
    CHECK(!OpenFileMappingA(FILE_MAP_WRITE, FALSE, "test memory") && GetLastError() == ERROR_FILE_NOT_FOUND);
    section = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x400, "test memory");
    HANDLE same = OpenFileMappingW(FILE_MAP_WRITE, FALSE, L"test memory");
    a = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    b = MapViewOfFile(same, FILE_MAP_WRITE, 0, 0, 0);
    CHECK(same && a && b && !*b && (*a = 42) == *b);
    CHECK((UINT_PTR)a % 0x10000 == 0 && (UINT_PTR)b % 0x10000 == 0);
    // A copy of the handle may have less rights, and does not get them back.
    HANDLE reader, writer;
    CHECK(DuplicateHandle(GetCurrentProcess(), section, GetCurrentProcess(), &reader, FILE_MAP_READ, FALSE, 0));
    CHECK(!DuplicateHandle(GetCurrentProcess(), reader, GetCurrentProcess(), &writer, FILE_MAP_WRITE, FALSE, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!MapViewOfFile(reader, FILE_MAP_WRITE, 0, 0, 0) && GetLastError() == ERROR_ACCESS_DENIED);
    int *seen = MapViewOfFile(reader, FILE_MAP_READ, 0, 0, 0);
    CHECK(seen && *seen == 42 && UnmapViewOfFile(seen));
#ifdef _WIN64
    LONG (WINAPI *query_section)(HANDLE, int, void *, SIZE_T, SIZE_T *) =
        (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "NtQuerySection");
    LONGLONG about[3];
    CHECK(query_section && !query_section(reader, 0, about, sizeof about, NULL) && about[2] == 0x1000);
#endif
    CHECK(CloseHandle(reader));
    HANDLE event = CreateEventA(NULL, FALSE, FALSE, "test event");
    CHECK(event && !OpenFileMappingA(FILE_MAP_WRITE, FALSE, "test event") && CloseHandle(event));
    CHECK(UnmapViewOfFile(a) && UnmapViewOfFile(b) && CloseHandle(section) && CloseHandle(same));
    // Pipes without a name can tell how much is in them.
    HANDLE from, to;
    DWORD waiting = 9;
    CHECK(CreatePipe(&from, &to, NULL, 0) && PeekNamedPipe(from, NULL, 0, NULL, &waiting, NULL) && !waiting);
    CHECK(WriteFile(to, "hello", 5, &n, NULL) && PeekNamedPipe(from, NULL, 0, NULL, &waiting, NULL) && waiting == 5);
    CHECK(ReadFile(from, data, 5, &n, NULL) && n == 5 && WriteFile(to, "last", 4, &n, NULL) && CloseHandle(to));
    // What is left can be read. After that the reader learns that nobody writes any more.
    CHECK(ReadFile(from, data, 5, &n, NULL) && n == 4);
    CHECK(!PeekNamedPipe(from, NULL, 0, NULL, &waiting, NULL) && GetLastError() == ERROR_BROKEN_PIPE);
    SetLastError(0);
    CHECK(!ReadFile(from, data, 5, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE && !n && CloseHandle(from));
    WCHAR name[128], path[MAX_PATH];
    swprintf(name, 128, L"\\\\.\\pipe\\test-%lu", GetCurrentProcessId());
    HANDLE server = CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE,
                                     1, 4096, 4096, 0, NULL);
    CHECK(server != INVALID_HANDLE_VALUE);
    OVERLAPPED o = {0};
    o.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(!ConnectNamedPipe(server, &o) && GetLastError() == ERROR_IO_PENDING);
    CHECK(!GetOverlappedResult(server, &o, &n, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE);
    CHECK(GetModuleFileNameW(NULL, path, MAX_PATH));
    SHELLEXECUTEINFOW info = {0};
    info.cbSize = sizeof(info);
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpFile = path;
    info.lpParameters = name;
    CHECK(ShellExecuteExW(&info));
    CHECK(WaitForSingleObject(o.hEvent, 5000) == WAIT_OBJECT_0);
    CHECK(GetOverlappedResult(server, &o, &n, FALSE) && !n);
    DWORD available = 0;
    for (int i = 0; i < 500 && !available; i++) {
        CHECK(PeekNamedPipe(server, data, 2, &n, &available, NULL));
        if (!available) Sleep(10);
    }
    CHECK(available == 5 && n == 2 && !memcmp(data, "he", 2));
    CHECK(ReadFile(server, data, 5, &n, NULL) && n == 5 && !memcmp(data, "hello", 5));
    CHECK(WriteFile(server, "bye", 3, &n, NULL) && n == 3);
    CHECK(WaitForSingleObject(info.hProcess, 5000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(info.hProcess, &n) && n == 73);
    CHECK(!ReadFile(server, data, 1, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE);
    CHECK(DisconnectNamedPipe(server));
    CHECK(!ConnectNamedPipe(server, &o) && GetLastError() == ERROR_IO_PENDING);
    CHECK(CancelIoEx(server, &o));
    CHECK(!GetOverlappedResult(server, &o, &n, TRUE) && GetLastError() == ERROR_OPERATION_ABORTED);
    CHECK(WaitNamedPipeW(name, 5));
    HANDLE client = CreateFileW(name, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(client != INVALID_HANDLE_VALUE);
    CHECK(CreateFileW(name, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_PIPE_BUSY);
    CHECK(!WaitNamedPipeW(name, 5) && GetLastError() == ERROR_SEM_TIMEOUT);
    CHECK(!ConnectNamedPipe(server, NULL) && GetLastError() == ERROR_PIPE_CONNECTED);
    CHECK(WriteFile(client, "x", 1, &n, NULL));
    CHECK(ReadFile(server, data, 1, &n, NULL) && n == 1 && data[0] == 'x');
    CHECK(DisconnectNamedPipe(server) && CloseHandle(client));
    CHECK(CloseHandle(server) && CloseHandle(o.hEvent) && CloseHandle(info.hProcess));
    return 42;
}
