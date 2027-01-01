// The clipboard, sound, files, the environment and other parts of the system DLLs.
// Runs without sound, and with a clipboard of its own.
#define COBJMACROS
#define WINVER 0x0A00
#define _WIN32_WINNT 0x0A00
#include <windows.h> // the others need it first
#include <initguid.h>
#include <audioclient.h>
#include <audiopolicy.h>
#include <math.h>
#include <mmdeviceapi.h>
#include <mmsystem.h>
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <winternl.h>
#include <psapi.h>

static BOOL CALLBACK count_formats(LPWSTR format, LPARAM count) {
    return ++*(int *)count < 2 && wcsstr(format, L"mm:ss");
}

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

/// The same through WASAPI, in the format of the device.
static void newer_sound(void) {
    IMMDeviceEnumerator *all;
    IMMDevice *device, *none = NULL;
    IAudioClient *client;
    IAudioRenderClient *render;
    IAudioClock *clock;
    WAVEFORMATEX *f, *closest = NULL, other = {WAVE_FORMAT_PCM, 2, 22050, 88200, 4, 16, 0};
    CHECK(CoCreateInstance(&CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL, &IID_IMMDeviceEnumerator, (void **)&all) == S_OK);
    CHECK(IMMDeviceEnumerator_GetDefaultAudioEndpoint(all, eRender, eConsole, &device) == S_OK);
    CHECK(IMMDeviceEnumerator_GetDefaultAudioEndpoint(all, eCapture, eConsole, &none) == HRESULT_FROM_WIN32(ERROR_NOT_FOUND) && !none);
    CHECK(IMMDevice_Activate(device, &IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&client) == S_OK);
    CHECK(IAudioClient_GetMixFormat(client, &f) == S_OK && f->nChannels == 2 && f->wBitsPerSample == 32);
    CHECK(IAudioClient_IsFormatSupported(client, AUDCLNT_SHAREMODE_SHARED, f, &closest) == S_OK && !closest);
    CHECK(IAudioClient_IsFormatSupported(client, AUDCLNT_SHAREMODE_SHARED, &other, &closest) == S_FALSE && closest);
    UINT32 size, padding;
    CHECK(IAudioClient_GetBufferSize(client, &size) == AUDCLNT_E_NOT_INITIALIZED);
    HRESULT result = IAudioClient_Initialize(client, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 500000, 0, f, NULL);
    if (result != E_FAIL) { // a computer without sound
        HANDLE wanted = CreateEventA(NULL, FALSE, FALSE, NULL);
        BYTE *data;
        CHECK(result == S_OK && IAudioClient_Start(client) == AUDCLNT_E_EVENTHANDLE_NOT_SET);
        CHECK(IAudioClient_SetEventHandle(client, wanted) == S_OK && IAudioClient_GetBufferSize(client, &size) == S_OK && size == 2400);
        CHECK(IAudioClient_GetService(client, &IID_IAudioRenderClient, (void **)&render) == S_OK);
        CHECK(IAudioClient_GetService(client, &IID_IAudioClock, (void **)&clock) == S_OK);
        CHECK(IAudioRenderClient_GetBuffer(render, size + 1, &data) == AUDCLNT_E_BUFFER_TOO_LARGE);
        CHECK(IAudioRenderClient_GetBuffer(render, size, &data) == S_OK && IAudioRenderClient_ReleaseBuffer(render, size, AUDCLNT_BUFFERFLAGS_SILENT) == S_OK);
        CHECK(IAudioClient_GetCurrentPadding(client, &padding) == S_OK && padding == size && IAudioClient_Start(client) == S_OK);
        UINT64 position = 0, frequency;
        IAudioSessionControl *session;
        AudioSessionState active = AudioSessionStateInactive;
        WCHAR *name = NULL;
        CHECK(IAudioClient_GetService(client, &IID_IAudioSessionControl, (void **)&session) == S_OK);
        CHECK(IAudioSessionControl_GetState(session, &active) == S_OK && active == AudioSessionStateActive);
        CHECK(IAudioSessionControl_SetDisplayName(session, L"Test", NULL) == S_OK && IAudioSessionControl_GetDisplayName(session, &name) == S_OK);
        CHECK(!wcscmp(name, L"Test"));
        CoTaskMemFree(name), IAudioSessionControl_Release(session);
        CHECK(IAudioClock_GetFrequency(clock, &frequency) == S_OK);
        // The system takes sound out of the buffer a little before it is heard.
        while (position * 48000 < size * frequency && WaitForSingleObject(wanted, 5000) == WAIT_OBJECT_0) {
            CHECK(IAudioClock_GetPosition(clock, &position, NULL) == S_OK && IAudioClient_GetCurrentPadding(client, &padding) == S_OK);
        }
        CHECK(padding == 0 && position * 48000 == size * frequency && IAudioClient_Stop(client) == S_OK);
        IAudioClock_Release(clock), IAudioRenderClient_Release(render);
    }
    CoTaskMemFree(f), CoTaskMemFree(closest);
    CHECK(IAudioClient_Release(client) == 0 && IMMDevice_Release(device) == 0 && IMMDeviceEnumerator_Release(all) == 0);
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

/// Lists a folder by its handle, as .NET does.
static void listing(void) {
    typedef LONG(NTAPI * Query)(HANDLE, HANDLE, void *, void *, void *, void *, ULONG, ULONG, BOOLEAN, void *, BOOLEAN);
    Query query = (Query)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryDirectoryFile");
    WCHAR folder[MAX_PATH], path[MAX_PATH + 20];
    GetTempPathW(MAX_PATH, folder);
    swprintf(folder + wcslen(folder), 40, L"suttung-listing-%lu", GetTickCount());
    CHECK(CreateDirectoryW(folder, NULL));
    for (int i = 0; i < 3; i++) {
        swprintf(path, MAX_PATH + 20, L"%ls\\file%d.txt", folder, i);
        HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
        DWORD written;
        CHECK(WriteFile(f, "12345", i + 1, &written, NULL) && CloseHandle(f));
    }
    for (int round = 0; round < 2; round++) { // the second time with a new handle, which starts again
        HANDLE h = CreateFileW(folder, FILE_LIST_DIRECTORY, 7, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        ULONG_PTR io[2];
        // Node.js asks for everything about a file at once, and for the number of its volume.
        typedef LONG(NTAPI * About)(HANDLE, void *, void *, ULONG, int);
        About about = (About)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryInformationFile");
        About volume = (About)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryVolumeInformationFile");
        DECLSPEC_ALIGN(8) BYTE all[104];
        DWORD of_volume[6];
        BY_HANDLE_FILE_INFORMATION same;
        CHECK(GetFileInformationByHandle(h, &same) && about && volume);
        CHECK(about(h, io, all, sizeof all, 18) == (LONG)0x80000005 && *(DWORD *)(all + 32) == FILE_ATTRIBUTE_DIRECTORY);
        CHECK(all[61] == 1 && *(DWORD *)(all + 64) == same.nFileIndexLow && *(WCHAR *)(all + 100) == L'\\');
        CHECK(!volume(h, io, of_volume, sizeof of_volume, 1) && of_volume[2] == same.dwVolumeSerialNumber);
        DECLSPEC_ALIGN(8) BYTE buffer[200]; // too small for all of them
        int files = 0, folders = 0, calls = 0;
        LONG status;
        while (!(status = query(h, NULL, NULL, NULL, io, buffer, sizeof buffer, 2, FALSE, NULL, FALSE))) {
            calls++;
            FILE_FULL_DIR_INFO *entry = (void *)buffer;
            for (;; entry = (void *)((BYTE *)entry + entry->NextEntryOffset)) {
                if (entry->FileAttributes & FILE_ATTRIBUTE_DIRECTORY) folders++;
                else CHECK(entry->FileNameLength == 18 && entry->EndOfFile.QuadPart == entry->FileName[4] - L'0' + 1), files++;
                if (!entry->NextEntryOffset) break;
            }
        }
        CHECK(status == (LONG)0x80000006 && files == 3 && folders == 2 && calls > 1);
        CHECK(!GetFileInformationByHandleEx(h, FileFullDirectoryInfo, buffer, sizeof buffer) && GetLastError() == ERROR_NO_MORE_FILES);
        CHECK(GetFileInformationByHandleEx(h, FileFullDirectoryRestartInfo, buffer, sizeof buffer));
        CHECK(CloseHandle(h));
    }
    for (int i = 0; i < 3; i++) swprintf(path, MAX_PATH + 20, L"%ls\\file%d.txt", folder, i), CHECK(DeleteFileW(path));
    CHECK(RemoveDirectoryW(folder));
}
static BOOL CALLBACK add_page_file(void *context, PENUM_PAGE_FILE_INFORMATION file, const char *name) {
    *(size_t *)context += file->TotalSize;
    return name[0] && name[1] == ':';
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
    // Memory can be swapped out to files.
    CHECK(memory.ullTotalPageFile > memory.ullTotalPhys && memory.ullAvailPageFile > memory.ullAvailPhys);
    size_t pages = 0;
    CHECK(K32EnumPageFilesA(add_page_file, &pages) && pages > 0);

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
    CHECK(FindStringOrdinal(FIND_FROMEND, L"abAB", -1, L"ab", 2, TRUE) == 2);
    int match_length;
    CHECK(FindNLSStringEx(L"en-US", FIND_FROMEND | NORM_IGNORECASE, L"abcABC", -1, L"ab", -1,
                          &match_length, NULL, NULL, 0) == 3 && match_length == 2);
    CHECK(FindStringOrdinal(FIND_FROMSTART, L"a\0BC", 4, L"BC", -1, FALSE) == 2);
    CHECK(FindStringOrdinal(FIND_ENDSWITH, L"abc", -1, L"b", 1, FALSE) == -1 && !GetLastError());
    int (*ascii)(wint_t) = (void *)GetProcAddress(LoadLibraryW(L"ucrtbase.dll"), "iswascii");
    CHECK(ascii && ascii(0) && ascii(127) && !ascii(128) && !ascii(0xffff));
    WCHAR about[32];
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_SNATIVEDIGITS, about, 32) == 11 && !wcscmp(about, L"0123456789"));
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_SDAYNAME7, about, 32) == 7 && !wcscmp(about, L"Sunday"));
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_SABBREVMONTHNAME12, about, 32) == 4 && !wcscmp(about, L"Dec"));
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_SPOSITIVESIGN, about, 32) == 1 && !*about);
    CHECK(GetCalendarInfoEx(L"en-US", CAL_GREGORIAN, NULL, CAL_SMONTHNAME12, about, 32, NULL) == 9 && !wcscmp(about, L"December"));
    CHECK(GetCalendarInfoEx(L"en-US", CAL_GREGORIAN, NULL, CAL_SSHORTESTDAYNAME7, about, 32, NULL) && !wcscmp(about, L"Su"));
    DWORD last_year;
    CHECK(GetCalendarInfoEx(L"en-US", CAL_GREGORIAN, NULL, CAL_ITWODIGITYEARMAX | CAL_RETURN_NUMBER, NULL, 0, &last_year));
    CHECK(last_year == 2049);
    int formats = 0;
    CHECK(EnumTimeFormatsEx(count_formats, L"en-US", 0, (LPARAM)&formats) && formats == 2);
    DWORD digits = 0;
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_IDIGITS | LOCALE_RETURN_NUMBER, (LPWSTR)&digits, 2) == 2 && digits == 2);
    CHECK(!GetLocaleInfoEx(L"en-US", LOCALE_SCURRENCY | LOCALE_RETURN_NUMBER, (LPWSTR)&digits, 2));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);
    DWORD neutral = 99;
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_INEUTRAL | LOCALE_RETURN_NUMBER, (LPWSTR)&neutral, 2) == 2 && !neutral);
    CHECK(GetLocaleInfoEx(L"en", LOCALE_INEUTRAL | LOCALE_RETURN_NUMBER, (LPWSTR)&neutral, 2) == 2 && neutral == 1);
    CHECK(GetLocaleInfoEx(L"en-US", LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER, (LPWSTR)&neutral, 2) == 2 && neutral == 0x409);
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
    ULONG_PTR token, again;
    CHECK(CoGetContextToken(&token) == CO_E_NOTINITIALIZED);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK && CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    CHECK(CoGetContextToken(&token) == S_OK && token);
    CHECK(CoGetContextToken(&again) == S_OK && token == again);
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == RPC_E_CHANGED_MODE);
    CHECK(CLSIDFromString(L"{00000000-0000-0000-C000-000000000046}", &id) == S_OK && IsEqualGUID(&id, &IID_IUnknown));
    CHECK(CoCreateInstance(&id, NULL, CLSCTX_ALL, &IID_IUnknown, &object) == REGDB_E_CLASSNOTREG && !object);
    CoUninitialize(), CoUninitialize();

    // Unity sets these flags at its start.
    HMODULE errors = LoadLibraryA("api-ms-win-core-winrt-error-l1-1-0.dll");
    HRESULT (WINAPI *set_flags)(UINT32) = (void *)GetProcAddress(errors, "RoSetErrorReportingFlags");
    HRESULT (WINAPI *get_flags)(UINT32 *) = (void *)GetProcAddress(errors, "RoGetErrorReportingFlags");
    HRESULT (WINAPI *last_error)(void **) = (void *)GetProcAddress(errors, "GetRestrictedErrorInfo");
    UINT32 flags = 0;
    CHECK(set_flags && get_flags && last_error);
    if (set_flags && get_flags && last_error) {
        CHECK(get_flags(&flags) == S_OK && flags == 1);
        CHECK(set_flags(4) == S_OK && get_flags(&flags) == S_OK && flags == 4);
        object = &id;
        CHECK(last_error(&object) == S_FALSE && !object);
    }

    int n;
    WCHAR **words = CommandLineToArgvW(L"\"a b\" c\\\"d \"e f\"", &n), folder[MAX_PATH];
    CHECK(n == 3 && !wcscmp(words[0], L"a b") && !wcscmp(words[1], L"c\"d") && !wcscmp(words[2], L"e f"));
    LocalFree(words);
    CHECK(SHGetFolderPathW(NULL, CSIDL_APPDATA, NULL, 0, folder) == S_OK && GetFileAttributesW(folder) == FILE_ATTRIBUTE_DIRECTORY);

    // The masks of a bitmap of the screen's kind. The second call fills them in.
    struct { BITMAPINFOHEADER header; DWORD masks[3]; } info = {{sizeof(BITMAPINFOHEADER)}};
    HDC dc = GetDC(NULL);
    HBITMAP bitmap = CreateCompatibleBitmap(dc, 1, 1);
    GetDIBits(dc, bitmap, 0, 1, NULL, (BITMAPINFO *)&info, DIB_RGB_COLORS);
    GetDIBits(dc, bitmap, 0, 1, NULL, (BITMAPINFO *)&info, DIB_RGB_COLORS);
    CHECK(info.header.biCompression == BI_BITFIELDS && info.header.biBitCount == 32 && info.masks[0] == 0xff0000);
    DeleteObject(bitmap), ReleaseDC(NULL, dc);
}

static void registry(void) {
    HKEY key, same, below;
    DWORD how, kind, number = 7, len, keys, values;
    WCHAR text[20];
    char narrow[20];
    RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Suttung test");
    CHECK(RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\Suttung test", 0, KEY_READ, &key) == ERROR_FILE_NOT_FOUND && !key);
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, L"Software\\Suttung test", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, &how) == 0);
    CHECK(how == REG_CREATED_NEW_KEY);
    CHECK(RegQueryValueExW(key, L"a", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND);
    CHECK(RegSetValueExW(key, L"Number", 0, REG_DWORD, (BYTE *)&number, 4) == 0);
    VALENTW vals[2] = {{.ve_valuename = L"Number"}, {.ve_valuename = L"Text"}};
    len = 0;
    CHECK(RegQueryMultipleValuesW(key, vals, 2, NULL, &len) == ERROR_FILE_NOT_FOUND);
    CHECK(RegSetValueExA(key, "Text", 0, REG_SZ, (BYTE *)"gr\xc3\xb6\xc3\x9f" "e", 8) == 0);
    CHECK(RegCreateKeyA(key, "Below\\Deep", &below) == 0 && RegCloseKey(below) == 0);
    CHECK(RegQueryMultipleValuesW(key, vals, 2, NULL, &len) == ERROR_MORE_DATA && len == 16);
    CHECK(!RegQueryMultipleValuesW(key, vals, 2, text, &len));
    CHECK(vals[0].ve_type == REG_DWORD && *(DWORD *)vals[0].ve_valueptr == 7);
    CHECK(vals[1].ve_type == REG_SZ && vals[1].ve_valuelen == 12 && !wcscmp((WCHAR *)vals[1].ve_valueptr, L"größe"));
    VALENTA one = {.ve_valuename = "Text"};
    len = sizeof narrow;
    CHECK(!RegQueryMultipleValuesA(key, &one, 1, narrow, &len) && len == 8 && one.ve_valueptr == (DWORD_PTR)narrow);

    CHECK(RegOpenKeyExA(HKEY_CURRENT_USER, "SOFTWARE\\suttung TEST\\", 0, KEY_READ, &same) == 0);
    len = sizeof text;
    CHECK(RegQueryValueExW(same, L"tExt", NULL, &kind, (BYTE *)text, &len) == 0);
    CHECK(kind == REG_SZ && len == 12 && !wcscmp(text, L"gr\xf6\xdf" L"e"));
    len = 3;
    CHECK(RegQueryValueExA(same, "Text", NULL, &kind, (BYTE *)narrow, &len) == ERROR_MORE_DATA && len == 8);
    len = 4, number = 0;
    CHECK(RegGetValueW(HKEY_CURRENT_USER, L"Software\\Suttung test", L"Number", RRF_RT_REG_DWORD, NULL, &number, &len) == 0);
    CHECK(number == 7);
    CHECK(RegGetValueW(key, NULL, L"Number", RRF_RT_REG_SZ, NULL, NULL, NULL) == ERROR_UNSUPPORTED_TYPE);

    CHECK(RegQueryInfoKeyW(key, NULL, NULL, NULL, &keys, &len, NULL, &values, NULL, NULL, NULL, NULL) == 0);
    CHECK(keys == 1 && len == 5 && values == 2);
    len = 20;
    CHECK(RegEnumKeyExW(key, 0, text, &len, NULL, NULL, NULL, NULL) == 0 && len == 5 && !wcscmp(text, L"Below"));
    CHECK(RegEnumKeyExW(key, 1, text, &len, NULL, NULL, NULL, NULL) == ERROR_NO_MORE_ITEMS);
    len = 20;
    CHECK(RegEnumValueA(key, 1, narrow, &len, NULL, &kind, NULL, NULL) == 0 && len == 4 && !strcmp(narrow, "Text"));

    CHECK(RegDeleteValueW(key, L"number") == 0 && RegDeleteValueW(key, L"number") == ERROR_FILE_NOT_FOUND);
    CHECK(RegDeleteKeyW(HKEY_CURRENT_USER, L"Software\\Suttung test") == ERROR_ACCESS_DENIED);
    CHECK(RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Suttung test") == 0);
    CHECK(RegSetValueExW(key, L"Number", 0, REG_DWORD, (BYTE *)&number, 4) == ERROR_KEY_DELETED);
    CHECK(RegCloseKey(key) == 0 && RegCloseKey(same) == 0 && RegCloseKey(key) == ERROR_INVALID_HANDLE);
}

/// What Mono relies on: a copy of a pipe, and values of TlsAlloc at their places in the TEB.
static void for_mono(void) {
    HANDLE read, write, copy;
    char text[4] = "";
    DWORD n;
    CHECK(CreatePipe(&read, &write, NULL, 0));
    CHECK(DuplicateHandle(GetCurrentProcess(), write, GetCurrentProcess(), &copy, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(CloseHandle(write) && WriteFile(copy, "abc", 3, &n, NULL) && CloseHandle(copy));
    CHECK(ReadFile(read, text, 3, &n, NULL) && n == 3 && !strcmp(text, "abc") && CloseHandle(read));

    // Texts of ntdll.
    HMODULE native = GetModuleHandleA("ntdll.dll");
    NTSTATUS (WINAPI *widen)(UNICODE_STRING *, const ANSI_STRING *, BOOLEAN) = (void *)GetProcAddress(native, "RtlAnsiStringToUnicodeString");
    ANSI_STRING narrow = { 4, 4, "wide?" };
    WCHAR room[5];
    UNICODE_STRING wide = { 0, sizeof room, room };
    CHECK(widen && !widen(&wide, &narrow, FALSE) && wide.Length == 8 && !wcscmp(room, L"wide"));
    wide.MaximumLength = 8;
    CHECK(widen(&wide, &narrow, FALSE) == (NTSTATUS)0x80000005);

    // Programs that look for functions of msvcrt.dll by name.
    HMODULE old = LoadLibraryA("msvcrt.dll");
    int (*print)(char *, const char *, ...) = (void *)GetProcAddress(old, "sprintf");
    char line[64];
    CHECK(print && GetProcAddress(old, "vsprintf"));
    CHECK(print(line, "%d %s %.2f %c %d", 1, "two", 3.25, '4', 5) == 14 && !strcmp(line, "1 two 3.25 4 5"));

    // Code in a heap: mov eax, 42; ret
    HANDLE heap = HeapCreate(HEAP_CREATE_ENABLE_EXECUTE, 0, 0);
    BYTE *code = HeapAlloc(heap, HEAP_ZERO_MEMORY, 100);
    memcpy(code, "\xb8\x2a\0\0\0\xc3", 6);
    code = HeapReAlloc(heap, HEAP_ZERO_MEMORY, code, 3000000);
    CHECK(code && HeapSize(heap, 0, code) == 3000000 && !code[2999999] && ((int (*)(void))code)() == 42);
    CHECK(HeapFree(heap, 0, code) && !HeapFree(heap, 0, code) && HeapDestroy(heap));

    DWORD slots[70];
    BYTE *teb = (BYTE *)NtCurrentTeb();
    for (int i = 0; i < 70; i++) {
        slots[i] = TlsAlloc();
        CHECK(TlsSetValue(slots[i], (void *)(INT_PTR)(i + 1)));
        void **place = slots[i] < 64 ? (void **)(teb + 0x1480) + slots[i] : *(void ***)(teb + 0x1780) + slots[i] - 64;
        CHECK(*place == (void *)(INT_PTR)(i + 1) && TlsGetValue(slots[i]) == *place);
    }
    for (int i = 0; i < 70; i++) CHECK(TlsFree(slots[i]));
    DWORD again = TlsAlloc();
    CHECK(!TlsGetValue(again) && TlsFree(again) && !TlsFree(again));
}

static LONG worked, ticked, waited;
static void CALLBACK on_work(PTP_CALLBACK_INSTANCE i, void *add, PTP_WORK work) { InterlockedAdd(&worked, (LONG)(INT_PTR)add); }
static void CALLBACK on_timer(PTP_CALLBACK_INSTANCE i, void *event, PTP_TIMER timer) {
    if (InterlockedIncrement(&ticked) == 3) SetEventWhenCallbackReturns(i, event);
}
static void CALLBACK on_wait(PTP_CALLBACK_INSTANCE i, void *event, PTP_WAIT wait, TP_WAIT_RESULT result) {
    waited = result == WAIT_OBJECT_0 ? 1 : 2;
    SetEvent(event);
}
static void pool(void) {
    PTP_WORK work = CreateThreadpoolWork(on_work, (void *)2, NULL);
    for (int i = 0; i < 500; i++) SubmitThreadpoolWork(work);
    WaitForThreadpoolWorkCallbacks(work, FALSE);
    CHECK(worked == 1000);
    CloseThreadpoolWork(work);

    HANDLE done = CreateEventW(NULL, FALSE, FALSE, NULL), start = CreateEventW(NULL, FALSE, FALSE, NULL);
    // Work in a pool of its own.
    PTP_POOL pool = CreateThreadpool(NULL);
    TP_CALLBACK_ENVIRON environment;
    InitializeThreadpoolEnvironment(&environment);
    SetThreadpoolCallbackPool(&environment, pool);
    SetThreadpoolThreadMaximum(pool, 2);
    CHECK(pool && SetThreadpoolThreadMinimum(pool, 1));
    LONG before = worked;
    work = CreateThreadpoolWork(on_work, (void *)2, &environment);
    SubmitThreadpoolWork(work);
    WaitForThreadpoolWorkCallbacks(work, FALSE);
    CHECK(worked == before + 2);
    CloseThreadpoolWork(work);
    CloseThreadpool(pool);

    PTP_TIMER timer = CreateThreadpoolTimer(on_timer, done, NULL);
    LONGLONG due = -10000;
    SetThreadpoolTimer(timer, (FILETIME *)&due, 1, 0);
    CHECK(IsThreadpoolTimerSet(timer) && WaitForSingleObject(done, 5000) == WAIT_OBJECT_0);
    SetThreadpoolTimer(timer, NULL, 0, 0);
    WaitForThreadpoolTimerCallbacks(timer, TRUE);
    LONG earlier = ticked;
    Sleep(20);
    CHECK(ticked == earlier && !IsThreadpoolTimerSet(timer));
    CloseThreadpoolTimer(timer);

    PTP_WAIT wait = CreateThreadpoolWait(on_wait, done, NULL);
    SetThreadpoolWait(wait, start, NULL);
    CHECK(WaitForSingleObject(done, 20) == WAIT_TIMEOUT);
    SetEvent(start);
    CHECK(WaitForSingleObject(done, 5000) == WAIT_OBJECT_0 && waited == 1);
    SetThreadpoolWait(wait, start, (FILETIME *)&due);
    CHECK(WaitForSingleObject(done, 5000) == WAIT_OBJECT_0 && waited == 2);
    CloseThreadpoolWait(wait);
    CloseHandle(done), CloseHandle(start);
}

// Programs also look at the DLLs of the system without calling functions for that.
static void *exported(HMODULE module, const char *name) {
    BYTE *base = (BYTE *)module;
    IMAGE_NT_HEADERS *nt = (IMAGE_NT_HEADERS *)(base + ((IMAGE_DOS_HEADER *)base)->e_lfanew);
    CHECK(nt->Signature == IMAGE_NT_SIGNATURE && nt->OptionalHeader.ImageBase == (ULONG_PTR)base);
    IMAGE_EXPORT_DIRECTORY *exports = (void *)(base + nt->OptionalHeader.DataDirectory[0].VirtualAddress);
    DWORD *names = (DWORD *)(base + exports->AddressOfNames), *functions = (DWORD *)(base + exports->AddressOfFunctions);
    WORD *ordinals = (WORD *)(base + exports->AddressOfNameOrdinals);
    void *address = NULL;
    for (DWORD i = 0; i < exports->NumberOfNames; i++)
        if (!strcmp((char *)base + names[i], name)) address = base + functions[ordinals[i]];
    CHECK(address && address == (void *)GetProcAddress(module, name));
    return address;
}
static void images(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    BYTE *base = (BYTE *)ntdll;
    HMODULE libraries[] = {GetModuleHandleW(L"kernel32.dll"), LoadLibraryW(L"kernelbase.dll")};
    for (int i = 0; i < 2; i++) {
        CHECK(libraries[i]);
        if (!libraries[i]) continue;
        exported(libraries[i], "FindFirstFileNameW");
        exported(libraries[i], "FindNextFileNameW");
        exported(libraries[i], "FindFirstStreamW");
        exported(libraries[i], "FindNextStreamW");
        exported(libraries[i], "FindClose");
    }
    void *close = exported(ntdll, "NtClose");
    CHECK(((NTSTATUS(WINAPI *)(HANDLE))close)(CreateEventW(NULL, FALSE, FALSE, NULL)) == 0);

    // The list of processes, which has this one with its name and its threads.
    LONG (WINAPI *ask)(ULONG, void *, ULONG, ULONG *) = (void *)GetProcAddress(ntdll, "NtQuerySystemInformation");
    static BYTE processes[65536];
    ULONG wanted = 0;
    CHECK(ask(5, processes, 8, &wanted) == (LONG)0xc0000004 && wanted > 0x150 && wanted < sizeof processes);
    CHECK(!ask(5, processes, sizeof processes, NULL) && *(DWORD *)(processes + 4) >= 1);
    CHECK(*(DWORD *)(processes + 0x50) == GetCurrentProcessId());
    WCHAR own[MAX_PATH];
    GetModuleFileNameW(NULL, own, MAX_PATH);
    CHECK(!wcscmp(*(WCHAR **)(processes + 0x40), wcsrchr(own, L'\\') + 1));
    // A system call without ntdll, by the number that is in the code there.
    CHECK(((BYTE *)close)[0] == 0x4c && ((BYTE *)close)[3] == 0xb8);
    MEMORY_BASIC_INFORMATION info;
    register void *address __asm__("r8") = NULL;
    register void *out __asm__("r9") = &info;
    LONG_PTR status = 0x23; // NtQueryVirtualMemory in Windows 10
    __asm__ volatile("sub $0x40, %%rsp\n movq %4, 0x28(%%rsp)\n movq $0, 0x30(%%rsp)\n mov $-1, %%r10\n"
        "mov %5, %%rdx\n syscall\n add $0x40, %%rsp"
        : "+a"(status) : "r"(address), "r"(out), "0"(status), "r"(sizeof info), "r"(base + 0x1000)
        : "rcx", "rdx", "r10", "r11", "memory");
    CHECK(status == 0 && info.AllocationBase == base && info.Type == MEM_IMAGE);
    // The page that the kernel shares with all programs.
    ULONGLONG shared = *(volatile ULONGLONG *)0x7ffe0014, now;
    GetSystemTimeAsFileTime((FILETIME *)&now);
    CHECK(*(DWORD *)0x7ffe026c == 10 && now - shared < 10000000);

    // The process environment block, and the first two modules in its list.
    BYTE *peb;
    __asm__("mov %%gs:0x60, %0" : "=r"(peb));
    CHECK(*(HMODULE *)(peb + 0x10) == GetModuleHandleW(NULL));
    LIST_ENTRY *list = (LIST_ENTRY *)(*(BYTE **)(peb + 0x18) + 0x10);
    CHECK(*(HMODULE *)((BYTE *)list->Flink + 0x30) == GetModuleHandleW(NULL));
    CHECK(*(HMODULE *)((BYTE *)list->Flink->Flink + 0x30) == ntdll);
    CHECK(!wcscmp(*(WCHAR **)(*(BYTE **)(peb + 0x20) + 0x78), GetCommandLineW()));
}

static void memory_streams(void) {
    APTTYPE kind;
    APTTYPEQUALIFIER qualifier;
    CHECK(CoGetApartmentType(&kind, &qualifier) == CO_E_NOTINITIALIZED);
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    CHECK(CoGetApartmentType(&kind, &qualifier) == S_OK && kind == APTTYPE_MTA);
    IStream *s = NULL, *other = NULL, *dest = NULL;
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &s) == S_OK);
    if (!s) return;
    ULONG bytes = 0;
    CHECK(IStream_Write(s, "abcdef", 6, &bytes) == S_OK && bytes == 6);
    CHECK(IStream_Clone(s, &other) == S_OK);
    HGLOBAL a, b;
    CHECK(!GetHGlobalFromStream(s, &a) && !GetHGlobalFromStream(other, &b) && a == b);
    CHECK(!memcmp(GlobalLock(a), "abcdef", 6));
    GlobalUnlock(a);
    LARGE_INTEGER zero = {0}, back = {.QuadPart = -1};
    ULARGE_INTEGER pos, size = {.QuadPart = 2}, copied;
    CHECK(FAILED(IStream_Seek(s, back, STREAM_SEEK_SET, NULL)));
    CHECK(!IStream_SetSize(s, size));
    CHECK(!IStream_Write(other, "x", 1, NULL));
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_CUR, &pos) && pos.QuadPart == 6);
    STATSTG stat;
    CHECK(!IStream_Stat(s, &stat, STATFLAG_NONAME) && stat.cbSize.QuadPart == 7 && stat.type == STGTY_STREAM);
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(!CreateStreamOnHGlobal(NULL, TRUE, &dest));
    CHECK(!IStream_CopyTo(s, dest, stat.cbSize, &pos, &copied) && pos.QuadPart == 7 && copied.QuadPart == 7);
    CHECK(!IStream_Seek(dest, zero, STREAM_SEEK_SET, NULL));
    char data[8];
    CHECK(IStream_Read(dest, data, 8, &bytes) == S_FALSE && bytes == 7 && !memcmp(data, "ab\0\0\0\0x", 7));
    CHECK(!IStream_Commit(dest, 0));
    size.QuadPart = 131073;
    CHECK(!IStream_SetSize(s, size));
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IStream_CopyTo(s, dest, size, &pos, &copied));
    CHECK(pos.QuadPart == size.QuadPart && copied.QuadPart == size.QuadPart);
    CHECK(!IStream_Stat(dest, &stat, STATFLAG_NONAME) && stat.cbSize.QuadPart == 7 + size.QuadPart);
    IErrorInfo *error = NULL;
    CHECK(GetErrorInfo(0, &error) == S_FALSE && !error);
    CHECK(!SetErrorInfo(0, (IErrorInfo *)s));
    CHECK(!GetErrorInfo(0, &error) && error == (IErrorInfo *)s);
    IErrorInfo_Release(error);
    CHECK(GetErrorInfo(0, &error) == S_FALSE && !error);
    IStream_Release(s);
    IStream_Release(other);
    IStream_Release(dest);
    CoUninitialize();
}

// Prey puts whole chains of entries into a list.
static void lists(void) {
    _Alignas(16) SLIST_HEADER list;
    _Alignas(16) SLIST_ENTRY e[4];
    PSLIST_ENTRY (WINAPI *push)(PSLIST_HEADER, PSLIST_ENTRY, PSLIST_ENTRY, ULONG) =
        (void *)GetProcAddress(GetModuleHandleA("kernel32"), "InterlockedPushListSList");
    InitializeSListHead(&list);
    InterlockedPushEntrySList(&list, &e[3]);
    e[0].Next = &e[1], e[1].Next = &e[2];
    CHECK(push && push(&list, &e[0], &e[2], 3) == &e[3] && QueryDepthSList(&list) == 4);
    for (int i = 0; i < 4; i++) CHECK(InterlockedPopEntrySList(&list) == &e[i]);
    CHECK(!InterlockedPopEntrySList(&list) && !QueryDepthSList(&list));
    HANDLE heap = NULL;
    CHECK(GetProcessHeaps(1, &heap) >= 1 && heap == GetProcessHeap());
}

int main(void) {
    lists();
    memory_streams();
    pool();
    images();
    registry();
    for_mono();
    clipboard();
    sound();
    newer_sound();
    files();
    listing();
    machine();
    runtime();
    other();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
