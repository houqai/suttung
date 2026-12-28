// SuspendThread, thread priorities and low-level files.
#include <errno.h>
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <windows.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static volatile LONG64 counter;
static volatile LONG stop;
static HANDLE event;

static DWORD WINAPI spin(void *arg) {
    while (!stop) counter++; // never calls a function
    return 5;
}
static DWORD WINAPI allocate(void *arg) {
    // Nearly always in our code, holding locks.
    while (!stop) {
        HeapFree(GetProcessHeap(), 0, HeapAlloc(GetProcessHeap(), 0, 100));
        CloseHandle(CreateEventA(NULL, 0, 0, NULL));
        counter++;
    }
    return 5;
}
static DWORD WINAPI wait(void *arg) {
    WaitForSingleObject(event, INFINITE);
    counter++;
    return 5;
}
static DWORD WINAPI suspend_self(void *arg) {
    counter++;
    DWORD previous = SuspendThread(GetCurrentThread());
    counter++;
    return previous + 5;
}

static void check_stopped(void) {
    LONG64 before = counter;
    // What the stopped thread uses must still work here.
    HeapFree(GetProcessHeap(), 0, HeapAlloc(GetProcessHeap(), 0, 100));
    CloseHandle(CreateEventA(NULL, 0, 0, NULL));
    Sleep(2);
    CHECK(counter == before);
}
static void finish(HANDLE h) {
    DWORD code = 0;
    CHECK(WaitForSingleObject(h, 10000) == 0 && GetExitCodeThread(h, &code) && code == 5);
    CHECK(SuspendThread(h) == (DWORD)-1);
    CloseHandle(h);
}

static void suspending(void) {
    LPTHREAD_START_ROUTINE busy[] = {spin, allocate};
    for (int k = 0; k < 2; k++) {
        stop = 0;
        counter = 0;
        HANDLE h = CreateThread(NULL, 0, busy[k], NULL, 0, NULL);
        while (!counter) Sleep(1);
        for (int i = 0; i < 100; i++) {
            CHECK(SuspendThread(h) == 0);
            check_stopped();
            CHECK(SuspendThread(h) == 1 && ResumeThread(h) == 2);
            check_stopped();
            LONG64 before = counter;
            CHECK(ResumeThread(h) == 1);
            for (int n = 0; n < 5000 && counter == before; n++) Sleep(1);
            CHECK(counter != before);
        }
        CHECK(ResumeThread(h) == 0);
        stop = 1;
        finish(h);
    }

    event = CreateEventA(NULL, TRUE, FALSE, NULL);
    counter = 0;
    HANDLE h = CreateThread(NULL, 0, wait, NULL, 0, NULL);
    Sleep(5);
    CHECK(SuspendThread(h) == 0);
    SetEvent(event);
    Sleep(5);
    CHECK(counter == 0);
    CHECK(ResumeThread(h) == 1);
    finish(h);
    CHECK(counter == 1);

    counter = 0;
    h = CreateThread(NULL, 0, suspend_self, NULL, CREATE_SUSPENDED, NULL);
    CHECK(SuspendThread(h) == 1 && ResumeThread(h) == 2);
    Sleep(5);
    CHECK(counter == 0);
    CHECK(ResumeThread(h) == 1);
    for (int n = 0; n < 5000 && counter < 1; n++) Sleep(1);
    Sleep(5);
    CHECK(counter == 1);
    CHECK(ResumeThread(h) == 1);
    finish(h);
}

static void priorities(void) {
    HANDLE me = GetCurrentThread();
    CHECK(GetThreadPriority(me) == THREAD_PRIORITY_NORMAL);
    CHECK(SetThreadPriority(me, THREAD_PRIORITY_HIGHEST) && GetThreadPriority(me) == 2);
    CHECK(!SetThreadPriority(me, 77) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!SetThreadPriority(event, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(GetThreadPriority(event) == THREAD_PRIORITY_ERROR_RETURN);
    CHECK(SetThreadPriority(me, THREAD_PRIORITY_NORMAL));
}

static void files(void) {
    char buf[32] = "";
    struct _stat64 st;
    int fd = _open("low.txt", _O_CREAT | _O_TRUNC | _O_RDWR | _O_TEXT, _S_IREAD | _S_IWRITE);
    CHECK(fd > 2 && _write(fd, "a\nb\r\rc\n", 7) == 7);
    CHECK(_lseeki64(fd, 0, SEEK_END) == 9 && _lseek(fd, 0, SEEK_SET) == 0);
    // One byte at a time, so that each CR is the last byte that was read.
    int n = 0;
    while (n < 31 && _read(fd, buf + n, 1) == 1) n++;
    CHECK(n == 7 && !memcmp(buf, "a\nb\r\rc\n", 7));
    CHECK(_setmode(fd, _O_BINARY) == _O_TEXT && _lseek(fd, 0, SEEK_SET) == 0);
    CHECK(_read(fd, buf, 32) == 9 && !memcmp(buf, "a\r\nb\r\rc\r\n", 9));
    CHECK(_fstat64(fd, &st) == 0 && st.st_size == 9 && (st.st_mode & _S_IFREG) && st.st_mtime > 1700000000);
    int copy = _dup(fd);
    CHECK(copy > fd && _close(fd) == 0 && _close(fd) == -1 && errno == EBADF);
    FILE *f = _fdopen(copy, "rt");
    CHECK(f && fseek(f, 0, SEEK_SET) == 0 && fgets(buf, 32, f) && !strcmp(buf, "a\n") && fclose(f) == 0);
    CHECK(_stat64("low.txt", &st) == 0 && st.st_size == 9);
    CHECK(_open("low.txt", _O_CREAT | _O_EXCL | _O_RDWR, _S_IWRITE) == -1 && errno == EEXIST);
    CHECK(_stat64(".", &st) == 0 && (st.st_mode & _S_IFDIR));
    CHECK(_unlink("low.txt") == 0 && _stat64("low.txt", &st) == -1 && errno == ENOENT);

    f = fopen("wide.txt", "w+");
    CHECK(f && fputwc(0x416, f) == 0x416 && fputws(L"\u20ac\n", f) >= 0);
    rewind(f);
    CHECK(fgetwc(f) == 0x416 && fgetwc(f) == 0x20ac && ungetwc(0x20ac, f) == 0x20ac);
    CHECK(fgetwc(f) == 0x20ac && fgetwc(f) == '\n' && fgetwc(f) == WEOF);
    CHECK(fclose(f) == 0 && _unlink("wide.txt") == 0);
}

int main(void) {
    suspending();
    priorities();
    files();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
