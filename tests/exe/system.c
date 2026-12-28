// The clipboard, sound, files, the environment and other parts of the system DLLs.
// Runs without sound, and with a clipboard of its own.
#define WINVER 0x0A00
#define _WIN32_WINNT 0x0A00
#include <windows.h> // the others need it first
#include <initguid.h>
#include <math.h>
#include <mmsystem.h>
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s (error %lu)\n", __LINE__, #x, GetLastError())))

static HGLOBAL global(const void *data, size_t n) {
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, n);
    memcpy(GlobalLock(h), data, n);
    GlobalUnlock(h);
    return h;
}
static void clipboard(void) {
    DWORD before = GetClipboardSequenceNumber();
    CHECK(!SetClipboardData(CF_TEXT, global("x", 2)) && GetLastError() == ERROR_CLIPBOARD_NOT_OPEN);
    CHECK(OpenClipboard(NULL) && EmptyClipboard() && !IsClipboardFormatAvailable(CF_TEXT));
    CHECK(SetClipboardData(CF_UNICODETEXT, global(L"\x0416\r\nb", 10)));
    CHECK(IsClipboardFormatAvailable(CF_TEXT) && GetClipboardSequenceNumber() != before);
    CHECK(!strcmp(GetClipboardData(CF_TEXT), "\xD0\x96\r\nb"));
    CHECK(!wcscmp(GetClipboardData(CF_UNICODETEXT), L"\x0416\r\nb"));
    // A new text replaces all the old forms, and other formats stay.
    UINT own = RegisterClipboardFormatA("Suttung test");
    CHECK(own >= 0xC000 && SetClipboardData(own, global("data", 5)));
    CHECK(SetClipboardData(CF_TEXT, global("new", 4)) && !wcscmp(GetClipboardData(CF_UNICODETEXT), L"new"));
    CHECK(!strcmp(GetClipboardData(own), "data") && EnumClipboardFormats(CF_UNICODETEXT) == own && !EnumClipboardFormats(own));
    CHECK(CloseClipboard() && !CloseClipboard() && !GetClipboardData(CF_TEXT));
}

static volatile LONG opened, closed, played;
static HANDLE finished;
static void CALLBACK on_wave(HWAVEOUT h, UINT message, DWORD_PTR instance, DWORD_PTR header, DWORD_PTR unused) {
    if (instance != 77) return;
    if (message == WOM_OPEN) opened++;
    if (message == WOM_CLOSE) closed++;
    if (message == WOM_DONE) {
        CHECK(((WAVEHDR *)header)->dwFlags & WHDR_DONE);
        InterlockedIncrement(&played);
        SetEvent(finished);
    }
}
static void sound(void) {
    enum { BLOCK = 4800 }; // a tenth of a second
    static short samples[BLOCK * 2];
    for (int i = 0; i < BLOCK; i++) samples[i * 2] = samples[i * 2 + 1] = (short)(3000 * sin(i * 0.05));
    WAVEFORMATEX f = {WAVE_FORMAT_PCM, 2, 48000, 192000, 4, 16, 0}, bad = f;
    bad.wBitsPerSample = 13;
    HWAVEOUT h;
    WAVEOUTCAPSW caps;
    WCHAR text[MAXERRORLENGTH];
    CHECK(waveOutGetNumDevs() == 1 && !waveOutGetDevCapsW(0, &caps, sizeof caps) && caps.wChannels == 2 && caps.szPname[0]);
    CHECK(waveOutOpen(NULL, WAVE_MAPPER, &f, 0, 0, WAVE_FORMAT_QUERY) == 0);
    CHECK(waveOutOpen(&h, WAVE_MAPPER, &bad, 0, 0, 0) == WAVERR_BADFORMAT && waveOutOpen(&h, 3, &f, 0, 0, 0) == MMSYSERR_BADDEVICEID);
    CHECK(!waveOutGetErrorTextW(WAVERR_BADFORMAT, text, MAXERRORLENGTH) && text[0]);
    finished = CreateEventA(NULL, FALSE, FALSE, NULL);
    MMRESULT result = waveOutOpen(&h, WAVE_MAPPER, &f, (DWORD_PTR)on_wave, 77, CALLBACK_FUNCTION);
    if (result) return; // a computer without sound
    CHECK(opened == 1);
    WAVEHDR blocks[3] = {{0}};
    CHECK(waveOutWrite(h, &blocks[0], sizeof blocks[0]) == WAVERR_UNPREPARED);
    DWORD start = GetTickCount();
    for (int i = 0; i < 3; i++) {
        blocks[i].lpData = (char *)samples, blocks[i].dwBufferLength = sizeof samples;
        CHECK(!waveOutPrepareHeader(h, &blocks[i], sizeof blocks[i]) && !waveOutWrite(h, &blocks[i], sizeof blocks[i]));
    }
    CHECK(waveOutClose(h) == WAVERR_STILLPLAYING);
    while (played < 3 && WaitForSingleObject(finished, 5000) == WAIT_OBJECT_0) {}
    DWORD took = GetTickCount() - start;
    CHECK(played == 3 && took >= 150 && took < 3000);
    MMTIME time = {TIME_SAMPLES};
    CHECK(!waveOutGetPosition(h, &time, sizeof time) && time.wType == TIME_SAMPLES && time.u.sample > BLOCK);

    // Nothing is played while it is paused, and a reset gives all blocks back at once.
    CHECK(!waveOutPause(h));
    for (int i = 0; i < 3; i++) CHECK(!waveOutWrite(h, &blocks[i], sizeof blocks[i]));
    CHECK(waveOutUnprepareHeader(h, &blocks[0], sizeof blocks[0]) == WAVERR_STILLPLAYING);
    Sleep(200);
    CHECK(played == 3 && !waveOutReset(h) && blocks[2].dwFlags == (WHDR_DONE | WHDR_PREPARED));
    while (played < 6 && WaitForSingleObject(finished, 5000) == WAIT_OBJECT_0) {}
    CHECK(played == 6 && !waveOutUnprepareHeader(h, &blocks[0], sizeof blocks[0]) && !waveOutClose(h) && closed == 1);
    CHECK(waveOutReset(h) == MMSYSERR_INVALHANDLE);
}

static void files(void) {
    char name[] = "system-test.bin", back[8] = "";
    DWORD n;
    LARGE_INTEGER size, at;
    HANDLE f = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(WriteFile(f, "0123456789", 10, &n, NULL) && n == 10);
    CHECK(GetFileSizeEx(f, &size) && size.QuadPart == 10 && GetFileSize(f, NULL) == 10 && GetFileType(f) == FILE_TYPE_DISK);
    CHECK(SetFilePointer(f, -4, NULL, FILE_END) == 6 && ReadFile(f, back, 2, &n, NULL) && !memcmp(back, "67", 2));
    size.QuadPart = -100;
    CHECK(!SetFilePointerEx(f, size, NULL, FILE_BEGIN) && GetLastError() == ERROR_NEGATIVE_SEEK);
    size.QuadPart = 3;
    CHECK(SetFilePointerEx(f, size, &at, FILE_BEGIN) && at.QuadPart == 3 && SetEndOfFile(f) && GetFileSize(f, NULL) == 3);
    FILETIME written, now;
    GetSystemTimeAsFileTime(&now);
    CHECK(GetFileTime(f, NULL, NULL, &written) && now.dwHighDateTime - written.dwHighDateTime <= 1);
    CloseHandle(f);
    CHECK(GetFileAttributesA(name) == FILE_ATTRIBUTE_NORMAL && GetFileAttributesA(".") == FILE_ATTRIBUTE_DIRECTORY);
    CHECK(DeleteFileA(name) && GetFileAttributesA(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(!CreateDirectoryW(L".", NULL) && GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(!CreateDirectoryW(L"absent\\absent", NULL) && GetLastError() == ERROR_PATH_NOT_FOUND);
}

static void machine(void) {
    char text[64];
    CHECK(SetEnvironmentVariableA("Suttung_A", "value") && GetEnvironmentVariableA("SUTTUNG_a", text, 64) == 5 && !strcmp(text, "value"));
    CHECK(GetEnvironmentVariableA("Suttung_A", text, 3) == 6);
    CHECK(SetEnvironmentVariableA("Suttung_A", NULL) && !GetEnvironmentVariableA("Suttung_A", text, 64));
    CHECK(GetLastError() == ERROR_ENVVAR_NOT_FOUND);

    SYSTEM_INFO info;
    GetSystemInfo(&info);
    CHECK(info.dwPageSize == 4096 && info.dwNumberOfProcessors > 0 && info.dwAllocationGranularity == 65536);
    MEMORYSTATUSEX memory = {sizeof memory};
    CHECK(GlobalMemoryStatusEx(&memory) && memory.ullAvailPhys > 0 && memory.ullAvailPhys <= memory.ullTotalPhys);

    OSVERSIONINFOEXW version = {sizeof version, 6, 2};
    DWORDLONG at_least = VerSetConditionMask(VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL), VER_MINORVERSION, VER_GREATER_EQUAL);
    CHECK(VerifyVersionInfoW(&version, VER_MAJORVERSION | VER_MINORVERSION, at_least));
    version.dwMajorVersion = 11;
    CHECK(!VerifyVersionInfoW(&version, VER_MAJORVERSION | VER_MINORVERSION, at_least) && GetLastError() == ERROR_OLD_WIN_VERSION);

    WCHAR wide[64], *allocated;
    CHECK(FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, NULL, 2, 0, wide, 64, NULL) > 5 && wide[0] == 'T');
    CHECK(FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_ALLOCATE_BUFFER, NULL, 5, 0, (WCHAR *)&allocated, 0, NULL));
    CHECK(!wcsncmp(allocated, L"Access", 6) && !LocalFree(allocated));
    CHECK(CompareStringA(LOCALE_USER_DEFAULT, NORM_IGNORECASE, "ABC", -1, "abcd", 3) == CSTR_EQUAL);
    CHECK(CompareStringA(LOCALE_USER_DEFAULT, 0, "a", -1, "b", -1) == CSTR_LESS_THAN);
}

static int signals;
static void on_signal(int number) { signals += number; }
static void runtime(void) {
    char text[70];
    CHECK(!strcmp(_itoa(-42, text, 10), "-42") && !strcmp(_itoa(-1, text, 16), "ffffffff") && !strcmp(_ultoa(5, text, 2), "101"));
    CHECK(!strcmp(_i64toa(INT64_MIN, text, 10), "-9223372036854775808") && !strcmp(_ui64toa(UINT64_MAX, text, 36), "3w5e11264sgsf"));
    CHECK(!strcmp(_strrev(strcpy(text, "abc")), "cba") && !strcmp(_strupr(text), "CBA") && !strcmp(_strlwr(text), "cba"));
    CHECK(!_wcsicmp(L"\x0416z", L"\x0436Z") && _wcsnicmp(L"abX", L"ABy", 3) < 0 && !_wcsnicmp(L"abX", L"ABy", 2));
    CHECK(!wcscmp(wcsstr(L"one two", L"tw"), L"two") && !wcsstr(L"one", L"x") && wcsncmp(L"ab", L"ac", 2) < 0);
    CHECK(lround(-2.5) == -3 && lroundf(2.4f) == 2 && isblank('\t'));
    signal(SIGTERM, on_signal);
    CHECK(!raise(SIGTERM) && signals == SIGTERM && signal(SIGTERM, SIG_DFL) == SIG_DFL);
}

static void other(void) {
    IID id;
    void *object = &id;
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK && CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == RPC_E_CHANGED_MODE);
    CHECK(CLSIDFromString(L"{00000000-0000-0000-C000-000000000046}", &id) == S_OK && IsEqualGUID(&id, &IID_IUnknown));
    CHECK(CoCreateInstance(&id, NULL, CLSCTX_ALL, &IID_IUnknown, &object) == REGDB_E_CLASSNOTREG && !object);
    CoUninitialize(), CoUninitialize();

    int n;
    WCHAR **words = CommandLineToArgvW(L"\"a b\" c\\\"d \"e f\"", &n), folder[MAX_PATH];
    CHECK(n == 3 && !wcscmp(words[0], L"a b") && !wcscmp(words[1], L"c\"d") && !wcscmp(words[2], L"e f"));
    LocalFree(words);
    CHECK(SHGetFolderPathW(NULL, CSIDL_APPDATA, NULL, 0, folder) == S_OK && GetFileAttributesW(folder) == FILE_ATTRIBUTE_DIRECTORY);
    HKEY key;
    CHECK(RegOpenKeyExW(HKEY_CURRENT_USER, L"Software", 0, KEY_READ, &key) == ERROR_FILE_NOT_FOUND);

    // The masks of a bitmap of the screen's kind. The second call fills them in.
    struct { BITMAPINFOHEADER header; DWORD masks[3]; } info = {{sizeof(BITMAPINFOHEADER)}};
    HDC dc = GetDC(NULL);
    HBITMAP bitmap = CreateCompatibleBitmap(dc, 1, 1);
    GetDIBits(dc, bitmap, 0, 1, NULL, (BITMAPINFO *)&info, DIB_RGB_COLORS);
    GetDIBits(dc, bitmap, 0, 1, NULL, (BITMAPINFO *)&info, DIB_RGB_COLORS);
    CHECK(info.header.biCompression == BI_BITFIELDS && info.header.biBitCount == 32 && info.masks[0] == 0xff0000);
    DeleteObject(bitmap), ReleaseDC(NULL, dc);
}

int main(void) {
    clipboard();
    sound();
    files();
    machine();
    runtime();
    other();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
