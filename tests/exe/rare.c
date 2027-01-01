// Functions that few programs use, from many DLLs.
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <rpc.h>
#include <shlwapi.h>
#include <shlobj.h>
#include <aclapi.h>
#include <sddl.h>
#include <propsys.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static BOOL CALLBACK on_locale(LPWSTR name, DWORD flags, LPARAM count) {
    *(int *)count += name[0] != 0 && flags != 0;
    return TRUE;
}

static void more_functions(void) {
    char text[1024], volume[64];
    CHECK(lstrcpyA(text, "start") == text && lstrcatA(text, "end") == text && !strcmp(text, "startend"));
    CHECK(lstrcpynA(text, "abcdef", 4) == text && !strcmp(text, "abc"));
    CHECK(!IsBadStringPtrA(text, 100) && !IsBadStringPtrW(L"abc", 100) && IsBadStringPtrW(NULL, 1));
    CHECK(IsDBCSLeadByteEx(932, 0x81) && !IsDBCSLeadByteEx(CP_UTF8, 0x81));
    CHECK(GetVolumePathNameA("C:\\Windows", text, sizeof text) && !strcmp(text, "C:\\"));
    CHECK(GetVolumeNameForVolumeMountPointA(text, volume, sizeof volume) && !strncmp(volume, "\\\\?\\Volume{", 11));
    CHECK(!QueryDosDeviceA("Z:", text, 2) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(QueryDosDeviceA("C:", text, sizeof text) && !strncmp(text, "\\Device\\", 8));
    WCHAR wide[1024];
    CHECK(QueryDosDeviceW(L"C:", wide, 1024) && !wcsncmp(wide, L"\\Device\\", 8));
    CHECK(wsprintfA(text, "%s %d %d", "one", 2, 3) == 7 && !strcmp(text, "one 2 3"));
    CHECK(GetLongPathNameA("C:\\Windows", text, sizeof text) == 10 && !GetLongPathNameA("C:\\nothing here", text, sizeof text));
    DWORD name_len = 1;
    CHECK(!GetComputerNameExA(ComputerNameNetBIOS, text, &name_len) && GetLastError() == ERROR_MORE_DATA && name_len > 1);
    CHECK(GetComputerNameExA(ComputerNameNetBIOS, text, &name_len) && strlen(text) == name_len);
    // A folder as a list of items, and as a path.
    LPITEMIDLIST list = NULL;
    char from_list[MAX_PATH], as_path[MAX_PATH];
    CHECK(SHGetSpecialFolderLocation(NULL, CSIDL_APPDATA, &list) == S_OK && list && SHGetPathFromIDListA(list, from_list));
    CHECK(SHGetSpecialFolderPathA(NULL, as_path, CSIDL_APPDATA, FALSE) && !strcmp(as_path, from_list));
    CoTaskMemFree(list);
    LPOLESTR id_text = NULL;
    static const CLSID no_class = {0x12345678, 0xabcd, 0, {0, 1, 2, 3, 4, 5, 6, 7}};
    CHECK(StringFromCLSID(&no_class, &id_text) == S_OK && !wcscmp(id_text, L"{12345678-ABCD-0000-0001-020304050607}"));
    CoTaskMemFree(id_text);
    CHECK(PathIsUNCA("\\\\server\\share") && !PathIsUNCA("C:\\dir"));
    // Names of temporary files do not need a prefix.
    char here[MAX_PATH], temporary[MAX_PATH];
    WCHAR here_wide[MAX_PATH], temporary_wide[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, here) && GetTempFileNameA(here, NULL, 0, temporary) && DeleteFileA(temporary));
    CHECK(GetTempPathW(MAX_PATH, here_wide) && GetTempFileNameW(here_wide, NULL, 0, temporary_wide) && DeleteFileW(temporary_wide));
    // Which file some memory comes from.
    DWORD (WINAPI *mapped_name)(HANDLE, void *, WCHAR *, DWORD) =
        (void *)GetProcAddress(GetModuleHandleA("kernel32.dll"), "K32GetMappedFileNameW");
    WCHAR own[1024], device[64];
    CHECK(mapped_name && GetModuleFileNameW(NULL, own, 1024) && mapped_name(GetCurrentProcess(), GetModuleHandleW(NULL), wide, 1024));
    own[2] = 0;
    CHECK(QueryDosDeviceW(own, device, 64) && !wcsncmp(wide, device, wcslen(device)) && !wcscmp(wide + wcslen(device) + 1, own + 3));
    own[2] = '\\';
    HANDLE mapped = CreateFileW(own, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    HANDLE section = CreateFileMappingW(mapped, NULL, PAGE_READONLY, 0, 0, NULL);
    void *view = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0);
    CHECK(view && mapped_name(GetCurrentProcess(), view, wide, 1024) && !wcscmp(wide + wcslen(device) + 1, own + 3));
    CHECK(!mapped_name(GetCurrentProcess(), wide, wide, 1024));
    UnmapViewOfFile(view), CloseHandle(section), CloseHandle(mapped);
    HMODULE native = GetModuleHandleA("ntdll.dll");
    void *(WINAPI *allocate)(HANDLE, ULONG, SIZE_T) = (void *)GetProcAddress(native, "RtlAllocateHeap");
    void *(WINAPI *resize)(HANDLE, ULONG, void *, SIZE_T) = (void *)GetProcAddress(native, "RtlReAllocateHeap");
    SIZE_T (WINAPI *size)(HANDLE, ULONG, void *) = (void *)GetProcAddress(native, "RtlSizeHeap");
    BOOLEAN (WINAPI *release)(HANDLE, ULONG, void *) = (void *)GetProcAddress(native, "RtlFreeHeap");
    CHECK(allocate && resize && size && release);
    if (allocate && resize && size && release) {
        HANDLE heap = GetProcessHeap();
        BYTE *block = allocate(heap, HEAP_ZERO_MEMORY, 100);
        CHECK(block && !block[99]);
        block[0] = 7;
        block = resize(heap, 0, block, 256);
        CHECK(block && block[0] == 7 && size(heap, 0, block) >= 256 && release(heap, 0, block));
    }
    PSECURITY_DESCRIPTOR descriptor = NULL;
    CHECK(!ConvertStringSecurityDescriptorToSecurityDescriptorA("invalid", 1, &descriptor, NULL));
    CHECK(!ConvertStringSecurityDescriptorToSecurityDescriptorW(L"invalid", 1, &descriptor, NULL));
    ULONG descriptor_size = 0;
    BOOL is_present = FALSE, is_default = TRUE;
    ACL *sacl = NULL;
    CHECK(ConvertStringSecurityDescriptorToSecurityDescriptorW(L"S:(ML;;;;;S-1-16-0)", 1, &descriptor, &descriptor_size));
    CHECK(descriptor_size == 48 && GetSecurityDescriptorLength(descriptor) == 48);
    CHECK(GetSecurityDescriptorSacl(descriptor, &is_present, &sacl, &is_default) && is_present && !is_default);
    CHECK(sacl && IsValidAcl(sacl) && sacl->AceCount == 1);
    CHECK(GetSecurityDescriptorDacl(descriptor, &is_present, &sacl, &is_default) && !is_present && !LocalFree(descriptor));
    EXPLICIT_ACCESS_W access;
    BuildExplicitAccessWithNameW(&access, (WCHAR *)L"CURRENT_USER", GENERIC_ALL, SET_ACCESS, 0);
    CHECK(BuildSecurityDescriptorW(NULL, NULL, 1, &access, 0, NULL, NULL, &descriptor_size, &descriptor) == ERROR_SUCCESS);
    CHECK(GetSecurityDescriptorDacl(descriptor, &is_present, &sacl, &is_default) && is_present && sacl->AceCount == 1);
    CHECK(((ACCESS_ALLOWED_ACE *)(sacl + 1))->Mask == GENERIC_ALL && !LocalFree(descriptor));
    BuildExplicitAccessWithNameW(&access, (WCHAR *)L"nobody knows them", GENERIC_ALL, SET_ACCESS, 0);
    CHECK(BuildSecurityDescriptorW(NULL, NULL, 1, &access, 0, NULL, NULL, &descriptor_size, &descriptor) == ERROR_NONE_MAPPED);
    DWORD stored = 5, stored_size = sizeof stored;
    CHECK(!RegSetKeyValueW(HKEY_CURRENT_USER, L"Software\\Test\\Below", L"value", REG_DWORD, &stored, sizeof stored));
    stored = 0;
    CHECK(!RegGetValueW(HKEY_CURRENT_USER, L"Software\\Test\\Below", L"value", RRF_RT_REG_DWORD, NULL, &stored, &stored_size) && stored == 5);
    HANDLE token;
    CHECK(!DuplicateToken(NULL, SecurityIdentification, &token) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!DuplicateTokenEx(NULL, 0, NULL, SecurityIdentification, TokenPrimary, &token));
}

static DWORD CALLBACK cancel_copy(LARGE_INTEGER size, LARGE_INTEGER copied, LARGE_INTEGER stream_size,
    LARGE_INTEGER stream_copied, DWORD stream, DWORD reason, HANDLE src, HANDLE dst, void *context) {
    int call = (*(int *)context)++;
    CHECK(size.QuadPart == 4 && stream_size.QuadPart == 4 && stream == 1);
    CHECK(copied.QuadPart == stream_copied.QuadPart && copied.QuadPart == 4 * call);
    CHECK(GetFileSize(src, NULL) == 4 && GetFileSize(dst, NULL) == 4 * call);
    CHECK(reason == (call ? CALLBACK_CHUNK_FINISHED : CALLBACK_STREAM_SWITCH));
    return call ? PROGRESS_CANCEL : PROGRESS_CONTINUE;
}

static void file_names(void) {
    HANDLE (WINAPI *first)(LPCWSTR, DWORD, DWORD *, WCHAR *) =
        (void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "FindFirstFileNameW");
    BOOL (WINAPI *next)(HANDLE, DWORD *, WCHAR *) =
        (void *)GetProcAddress(LoadLibraryW(L"kernelbase.dll"), "FindNextFileNameW");
    CHECK(first && next);
    if (!first || !next) return;
    WCHAR name[1024], path[1024], other[1024];
    DWORD room = 1024;
    CHECK(GetFullPathNameW(L"dots\\a", 1024, path, NULL));
    CHECK(GetFullPathNameW(L"other-\x03b1", 1024, other, NULL));
    CHECK(first(L"dots\\absent", 0, &room, name) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(first(path, 1, &room, name) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_INVALID_PARAMETER);
    DeleteFileW(other);
    CHECK(CreateHardLinkW(L"other-\x03b1", path, NULL));
    name[0] = 'X';
    room = 1;
    CHECK(first(path, 0, &room, name) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_MORE_DATA);
    CHECK(name[0] == 'X' && room == wcslen(path + 2) + 1);
    HANDLE h = first(path, 0, &room, name);
    CHECK(h != INVALID_HANDLE_VALUE && !wcscmp(name, path + 2));
    room = 1;
    CHECK(!next(h, &room, name) && GetLastError() == ERROR_MORE_DATA && room == wcslen(other + 2) + 1);
    CHECK(next(h, &room, name) && !wcscmp(name, other + 2));
    CHECK(!next(h, &room, name) && GetLastError() == ERROR_HANDLE_EOF);
    CHECK(FindClose(h) && !FindClose(h) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!next(h, &room, name) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(DeleteFileW(other));
    room = 1024;
    h = first(path, 0, &room, name);
    CHECK(h != INVALID_HANDLE_VALUE && !next(h, &room, name) && GetLastError() == ERROR_HANDLE_EOF);
    CHECK(FindClose(h));
    WIN32_FIND_STREAM_DATA stream;
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    DWORD bytes;
    CHECK(file != INVALID_HANDLE_VALUE && WriteFile(file, "test", 4, &bytes, NULL) && CloseHandle(file));
    DeleteFileA("file-copy");
    BOOL cancel = TRUE;
    int calls = 0;
    CHECK(!CopyFileExA("dots\\a", "file-copy", cancel_copy, &calls, NULL, 0));
    CHECK(GetLastError() == ERROR_REQUEST_ABORTED && calls == 2);
    CHECK(GetFileAttributesA("file-copy") == INVALID_FILE_ATTRIBUTES);
    CHECK(!CopyFileExA("dots\\a", "file-copy", NULL, NULL, &cancel, 0) && GetLastError() == ERROR_REQUEST_ABORTED);
    CHECK(CopyFileExW(path, L"file-copy", NULL, NULL, NULL, COPY_FILE_FAIL_IF_EXISTS));
    CHECK(!CopyFileExA("dots\\a", "file-copy", NULL, NULL, NULL, COPY_FILE_FAIL_IF_EXISTS));
    CHECK(GetLastError() == ERROR_FILE_EXISTS && DeleteFileA("file-copy"));
    CHECK(CreateHardLinkA("file-copy", "dots\\a", NULL));
    CHECK(!CopyFileExA("dots\\a", "file-copy", NULL, NULL, NULL, 0));
    CHECK(DeleteFileA("file-copy"));
    h = FindFirstStreamW(path, FindStreamInfoStandard, &stream, 0);
    CHECK(h != INVALID_HANDLE_VALUE && stream.StreamSize.QuadPart == 4 && !wcscmp(stream.cStreamName, L"::$DATA"));
    CHECK(!next(h, &room, name) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!FindNextStreamW(h, &stream) && GetLastError() == ERROR_HANDLE_EOF && FindClose(h));
    CHECK(FindFirstStreamW(L"dots", FindStreamInfoStandard, &stream, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_HANDLE_EOF);
}

static BOOL CALLBACK on_locale_a(LPSTR name) {
    return name && name[0] != 0;
}
static int onexit_ran;
static int __cdecl onexit_cb(void) {
    onexit_ran++;
    return 0;
}
static void test_profiles_atoms_paths(void) {
    // Z: drive root resolves to macOS root directory.
    DWORD attrs = GetFileAttributesW(L"Z:");
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY));

    // Local/Global memory helpers
    HLOCAL loc = LocalAlloc(LMEM_FIXED | LMEM_ZEROINIT, 16);
    CHECK(loc != NULL && LocalLock(loc) == loc && LocalSize(loc) >= 16);
    ((BYTE *)loc)[0] = 9;
    loc = LocalReAlloc(loc, 64, LMEM_MOVEABLE | LMEM_ZEROINIT);
    CHECK(loc != NULL && ((BYTE *)loc)[0] == 9 && ((BYTE *)loc)[63] == 0 && LocalSize(loc) >= 64);
    LocalUnlock(loc);
    CHECK(LocalFree(loc) == NULL);
    HGLOBAL glob = GlobalAlloc(GMEM_FIXED, 16);
    CHECK(glob && GlobalHandle(glob) == glob && GlobalFlags(glob) == 0 && GlobalFree(glob) == NULL);

    // INI profile APIs
    DeleteFileW(L"test.ini");
    CHECK(WritePrivateProfileStringW(L"Video", L"Width", L"2600", L".\\test.ini"));
    CHECK(WritePrivateProfileStringA("Video", "FullScreen", "1", ".\\test.ini"));
    WCHAR wbuf[64];
    char abuf[64];
    CHECK(GetPrivateProfileStringW(L"Video", L"Width", L"0", wbuf, 64, L".\\test.ini") == 4 && !wcscmp(wbuf, L"2600"));
    CHECK(GetPrivateProfileIntW(L"Video", L"Width", 0, L".\\test.ini") == 2600);
    CHECK(GetPrivateProfileStringA("Video", "FullScreen", "0", abuf, 64, ".\\test.ini") == 1 && !strcmp(abuf, "1"));
    CHECK(GetPrivateProfileIntA("Video", "FullScreen", 0, ".\\test.ini") == 1);
    CHECK(GetProfileIntW(L"None", L"Missing", 17) == 17);
    CHECK(GetProfileStringW(L"None", L"Missing", L"def", wbuf, 64) == 3 && !wcscmp(wbuf, L"def"));
    CHECK(SearchPathW(L".", L"test.ini", NULL, 64, wbuf, NULL) > 0);
    CHECK(SearchPathA(".", "test.ini", NULL, 64, abuf, NULL) > 0);
    DeleteFileW(L"test.ini");

    // Atoms
    ATOM ga = GlobalAddAtomW(L"SuttungAtom");
    CHECK(ga && GlobalGetAtomNameW(ga, wbuf, 64) == 11 && !wcscmp(wbuf, L"SuttungAtom"));
    GlobalDeleteAtom(ga);
    ATOM la = AddAtomA("LocalAtom");
    CHECK(la && GetAtomNameA(la, abuf, 64) == 9 && !strcmp(abuf, "LocalAtom"));
    DeleteAtom(la);

    // Locale and string folding
    CHECK(ConvertDefaultLocale(LOCALE_USER_DEFAULT) == 0x0409);
    CHECK(EnumSystemLocalesA(on_locale_a, LCID_INSTALLED));
    CHECK(GetNumberFormatW(LOCALE_USER_DEFAULT, 0, L"1234.5", NULL, wbuf, 64) > 0 && wcsstr(wbuf, L"1,234.50"));
    CHECK(GetCurrencyFormatW(LOCALE_USER_DEFAULT, 0, L"12.5", NULL, wbuf, 64) > 0 && wcsstr(wbuf, L"$12.50"));
    CHECK(FoldStringW(MAP_FOLDDIGITS, L"42", -1, wbuf, 64) == 3 && !wcscmp(wbuf, L"42"));

    // SHLWAPI wide path helpers
    WCHAR p[MAX_PATH];
    wcscpy(p, L"C:\\dir\\game.exe");
    CHECK(!wcscmp(PathFindExtensionW(p), L".exe"));
    PathRemoveExtensionW(p);
    CHECK(!wcscmp(p, L"C:\\dir\\game"));
    CHECK(PathStripToRootW(p) && !wcscmp(p, L"C:\\"));
    CHECK(PathIsUNCW(L"\\\\server\\share") && !PathIsUNCW(L"C:\\dir"));
    LPWSTR dup = NULL;
    CHECK(SHStrDupW(L"copy", &dup) == S_OK && dup && !wcscmp(dup, L"copy"));
    CoTaskMemFree(dup);

    // _onexit / __dllonexit and C++ operators in msvcrt
    HMODULE crt = GetModuleHandleA("msvcrt.dll");
    if (!crt) crt = LoadLibraryA("msvcrt.dll");
    typedef int (__cdecl *fn_t)(void);
    fn_t (__cdecl *p_onexit)(fn_t) = (void *)GetProcAddress(crt, "_onexit");
    fn_t (__cdecl *p_dllonexit)(fn_t, fn_t **, fn_t **) = (void *)GetProcAddress(crt, "__dllonexit");
    void *(__cdecl *op_new)(size_t) = (void *)GetProcAddress(crt, "??2@YAPEAX_K@Z");
    void (__cdecl *op_del)(void *) = (void *)GetProcAddress(crt, "??3@YAXPEAX@Z");
    void *(__cdecl *ex_ctor)(void *, const char **, int) = (void *)GetProcAddress(crt, "??0exception@@QEAA@AEBQEBDH@Z");
    const char *(__cdecl *ex_what)(const void *) = (void *)GetProcAddress(crt, "?what@exception@@UEBAPEBDXZ");
    void (__cdecl *ex_dtor)(void *) = (void *)GetProcAddress(crt, "??1exception@@UEAA@XZ");
    size_t (__cdecl *mblen)(const char *) = (void *)GetProcAddress(crt, "_mbstrlen");
    CHECK(p_onexit && p_dllonexit && op_new && op_del && ex_ctor && ex_what && ex_dtor && mblen);
    if (op_new && op_del) {
        char *mem = op_new(64);
        CHECK(mem != NULL);
        mem[0] = 'k';
        op_del(mem);
    }
    if (ex_ctor && ex_what && ex_dtor) {
        void *ex[3] = {0, 0, 0};
        const char *msg = "boom";
        ex_ctor(ex, &msg, 1);
        CHECK(!strcmp(ex_what(ex), "boom"));
        ex_dtor(ex);
    }
    if (mblen) CHECK(mblen("hello") == 5);
    if (p_dllonexit) {
        fn_t *begin = NULL, *end = NULL;
        CHECK(p_dllonexit(onexit_cb, &begin, &end) == onexit_cb && begin && end == begin + 1);
        begin[0]();
        CHECK(onexit_ran == 1);
        free(begin);
    }
}

static void more(void) {
    // Paths of programs that start others
    char short_path[MAX_PATH];
    WCHAR path[MAX_PATH];
    CHECK(PathCanonicalizeW(path, L"C:\\a\\.\\b\\..\\c.exe") && !wcscmp(path, L"C:\\a\\c.exe"));
    CHECK(PathCanonicalizeW(path, L"C:\\a\\..") && !wcscmp(path, L"C:\\"));
    CHECK(PathCanonicalizeW(path, L"") && !wcscmp(path, L"\\") && !PathCanonicalizeW(path, NULL));
    CHECK(PathCanonicalizeA(short_path, "C:\\a\\..\\b") && !strcmp(short_path, "C:\\b"));
    CHECK(PathCombineW(path, L"C:\\games\\x", L"..\\y\\z.exe") == path && !wcscmp(path, L"C:\\games\\y\\z.exe"));
    CHECK(PathCombineW(path, L"C:\\games", L"\\y") && !wcscmp(path, L"C:\\y"));
    CHECK(PathCombineW(path, L"C:\\games", NULL) && !wcscmp(path, L"C:\\games") && !PathCombineW(path, NULL, NULL));
    wcscpy(path, L"C:\\games");
    CHECK(PathRenameExtensionW(path, L".txt") && !wcscmp(path, L"C:\\games.txt"));

    // Who the user is, processors, and groups of processes
    BYTE everyone[SECURITY_MAX_SID_SIZE];
    BOOL is_member = 9;
    DWORD size = sizeof everyone;
    CHECK(CreateWellKnownSid(WinWorldSid, NULL, everyone, &size) && CheckTokenMembership(NULL, everyone, &is_member) && is_member);
    size = sizeof everyone;
    CHECK(CreateWellKnownSid(WinBuiltinAdministratorsSid, NULL, everyone, &size));
    CHECK(CheckTokenMembership(NULL, everyone, &is_member) && !is_member);
    ULONGLONG mask = 0, earlier = 0, later = 0;
    UCHAR node = 9;
    CHECK(GetNumaNodeProcessorMask(0, &mask) && (mask & 1) && !GetNumaNodeProcessorMask(1, &mask));
    CHECK(GetNumaProcessorNode(0, &node) && node == 0 && !GetNumaProcessorNode(200, &node));
    CHECK(QueryUnbiasedInterruptTime(&earlier));
    Sleep(20);
    CHECK(QueryUnbiasedInterruptTime(&later) && later - earlier >= 150000 && later - earlier < 50000000);
    HANDLE job = CreateJobObjectW(NULL, NULL);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits = {0};
    CHECK(job && SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof limits));
    CHECK(AssignProcessToJobObject(job, GetCurrentProcess()) && CloseHandle(job));
    CHECK(!AssignProcessToJobObject(NULL, GetCurrentProcess()) && GetLastError() == ERROR_INVALID_HANDLE);
}
static BOOL CALLBACK find_japanese(LPWSTR name, DWORD flags, LPARAM found) {
    WCHAR language[64];
    (void)flags;
    // The runtime of C++ looks for a language by its English name in this way.
    if (GetLocaleInfoEx(name, LOCALE_SENGLISHLANGUAGENAME, language, 64) && !_wcsicmp(language, L"japanese")) {
        wcscpy((WCHAR *)found, name);
        return FALSE;
    }
    return TRUE;
}
static void languages(void) {
    WCHAR name[LOCALE_NAME_MAX_LENGTH] = L"", wide[16];
    CHECK(EnumSystemLocalesEx(find_japanese, LOCALE_ALL, (LPARAM)name, NULL) && !wcscmp(name, L"ja-JP"));
    CHECK(LocaleNameToLCID(L"ja-JP", 0) == 0x411 && LocaleNameToLCID(L"de", 0) == 7 && !LocaleNameToLCID(L"xx-YY", 0));
    CHECK(LCIDToLocaleName(0x419, name, LOCALE_NAME_MAX_LENGTH, 0) == 6 && !wcscmp(name, L"ru-RU"));
    CHECK(IsValidLocaleName(L"fr-FR") && IsValidLocale(0x40c, LCID_SUPPORTED) && !IsValidLocaleName(L"xx-YY"));
    DWORD page = 0;
    CHECK(GetLocaleInfoEx(L"ja-JP", LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER, (LPWSTR)&page, 2) == 2 && page == 932);
    CHECK(GetLocaleInfoW(0x407, LOCALE_SDECIMAL, wide, 16) == 2 && !wcscmp(wide, L","));
    CHECK(GetUserDefaultLCID() == 0x409 && GetACP() == CP_UTF8);

    // Two characters with two bytes each, and one that Western Europe does not have
    CPINFO about;
    BOOL is_lossy = FALSE;
    char bytes[16];
    CHECK(IsValidCodePage(932) && IsValidCodePage(1252) && !IsValidCodePage(4711));
    CHECK(GetCPInfo(932, &about) && about.MaxCharSize == 2 && about.LeadByte[0] == 0x81 && !GetCPInfo(4711, &about));
    CHECK(MultiByteToWideChar(932, 0, "\x93\xfa\x96\x7b", -1, wide, 16) == 3 && !wcscmp(wide, L"\x65e5\x672c"));
    CHECK(WideCharToMultiByte(932, 0, wide, -1, NULL, 0, NULL, NULL) == 5);
    CHECK(WideCharToMultiByte(932, 0, wide, -1, bytes, 16, NULL, NULL) == 5 && !strcmp(bytes, "\x93\xfa\x96\x7b"));
    CHECK(WideCharToMultiByte(1252, 0, L"\xe9\x65e5", -1, bytes, 16, "#", &is_lossy) == 3 && is_lossy);
    CHECK(!strcmp(bytes, "\xe9#"));

    BOOL (WINAPI *installed)(ULONGLONG *) = (void *)GetProcAddress(GetModuleHandleA("kernel32.dll"), "GetPhysicallyInstalledSystemMemory");
    ULONGLONG kilobytes = 0;
    MEMORYSTATUSEX memory = {sizeof memory};
    CHECK(installed && installed(&kilobytes) && GlobalMemoryStatusEx(&memory) && kilobytes >= memory.ullTotalPhys / 1024);
    char place[8], place_exact[4];
    CHECK(GetGeoInfoA(244, GEO_ISO2, place, 8, 0) == 3 && !strcmp(place, "US") && !GetGeoInfoA(244, GEO_ISO2, place_exact, 1, 0));
    HMODULE crt = LoadLibraryA("ucrtbase.dll");
    int (*is_unsigned)(void) = (void *)GetProcAddress(crt, "__initialize_lconv_for_unsigned_char");
    char *(*conventions)(void) = (void *)GetProcAddress(crt, "localeconv");
    double (*scale)(double, int) = (void *)GetProcAddress(crt, "scalbn");
    CHECK(is_unsigned && conventions && scale && scale(1.5, 3) == 12);
    size_t first_number = 10 * sizeof(char *);
    CHECK(conventions()[first_number] == 127 && !is_unsigned() && (BYTE)conventions()[first_number] == 255);
}
static volatile LONG rings;
static void CALLBACK ring(UINT id, UINT message, DWORD_PTR user, DWORD_PTR a, DWORD_PTR b) {
    (void)message, (void)a, (void)b;
    if (id && user == 77) InterlockedIncrement(&rings);
}
static DWORD WINAPI wait_for_it(void *event) {
    return WaitForSingleObject(event, 10000);
}
static void pulses(void) {
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL), threads[2];
    for (int i = 0; i < 2; i++) threads[i] = CreateThread(NULL, 0, wait_for_it, event, 0, NULL);
    // Only those that wait already go on, so it takes more than one try if a thread is late.
    for (int i = 0; i < 100 && WaitForMultipleObjects(2, threads, TRUE, 20) == WAIT_TIMEOUT; i++) CHECK(PulseEvent(event));
    DWORD code = 1;
    for (int i = 0; i < 2; i++) CHECK(GetExitCodeThread(threads[i], &code) && code == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT && !PulseEvent(NULL));
    HMODULE native = GetModuleHandleA("ntdll.dll");
    LONG (WINAPI *set_resolution)(ULONG, BOOLEAN, ULONG *) = (void *)GetProcAddress(native, "NtSetTimerResolution");
    LONG (WINAPI *resolution)(ULONG *, ULONG *, ULONG *) = (void *)GetProcAddress(native, "NtQueryTimerResolution");
    ULONG coarsest = 0, finest = 0, current = 0;
    CHECK(resolution && !resolution(&coarsest, &finest, &current) && coarsest > finest && finest);
    CHECK(set_resolution && !set_resolution(finest, TRUE, &current) && current == finest);
}
static void media_timers(void) {
    pulses();
    HMODULE media = LoadLibraryA("winmm.dll");
    UINT (WINAPI *start)(UINT, UINT, void *, DWORD_PTR, UINT) = (void *)GetProcAddress(media, "timeSetEvent");
    UINT (WINAPI *stop)(UINT) = (void *)GetProcAddress(media, "timeKillEvent");
    CHECK(start && stop);
    UINT again = start(5, 0, ring, 77, 1 /* TIME_PERIODIC */);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(again && start(10, 0, event, 0, 0x10 /* TIME_CALLBACK_EVENT_SET */));
    CHECK(WaitForSingleObject(event, 5000) == WAIT_OBJECT_0);
    for (int i = 0; i < 500 && rings < 3; i++) Sleep(10);
    CHECK(rings >= 3 && stop(again) == 0 && stop(again) != 0 && !start(5, 0, NULL, 0, 0));
    Sleep(50);
    LONG before = rings;
    Sleep(50);
    CHECK(rings == before);

    int (WINAPI *make_folders)(HWND, LPCWSTR, const SECURITY_ATTRIBUTES *) = (void *)GetProcAddress(LoadLibraryA("shell32.dll"), "SHCreateDirectoryExW");
    WCHAR folder[MAX_PATH], above[MAX_PATH];
    GetTempPathW(MAX_PATH, above);
    swprintf(above + wcslen(above), 40, L"suttung-folders-%lu", GetCurrentProcessId());
    swprintf(folder, MAX_PATH, L"%ls\\a\\b", above);
    CHECK(make_folders && make_folders(NULL, folder, NULL) == 0 && GetFileAttributesW(folder) == FILE_ATTRIBUTE_DIRECTORY);
    CHECK(make_folders(NULL, folder, NULL) == ERROR_ALREADY_EXISTS && make_folders(NULL, L"a\\b", NULL) == ERROR_BAD_PATHNAME);
    CHECK(RemoveDirectoryW(folder) && (folder[wcslen(folder) - 2] = 0, RemoveDirectoryW(folder)) && RemoveDirectoryW(above));
}
#include "menus.h"
// Prey asks this way whether it can write into a folder.
static BOOL may(const char *path, DWORD rights) {
    PSECURITY_DESCRIPTOR sd = NULL;
    PSID owner = NULL;
    PACL list = NULL;
    HANDLE token = NULL;
    GENERIC_MAPPING mapping = {FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_GENERIC_EXECUTE, FILE_ALL_ACCESS};
    PRIVILEGE_SET privileges;
    DWORD size = sizeof privileges, granted = 0;
    BOOL is_allowed = FALSE;
    DWORD what = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    CHECK(!GetNamedSecurityInfoA((char *)path, SE_FILE_OBJECT, what, &owner, NULL, &list, NULL, &sd));
    CHECK(IsValidSecurityDescriptor(sd) && IsValidSid(owner) && IsValidAcl(list));
    CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &token) && GetLastError() == ERROR_NO_TOKEN);
    CHECK(ImpersonateSelf(SecurityImpersonation) && OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &token));
    MapGenericMask(&rights, &mapping);
    CHECK(AccessCheck(sd, token, rights, &mapping, &privileges, &size, &granted, &is_allowed));
    CHECK(is_allowed ? granted == rights : !granted);
    CHECK(CloseHandle(token) && RevertToSelf() && !LocalFree(sd));
    return is_allowed;
}
static void rights_of_files(void) {
    PSECURITY_DESCRIPTOR sd = NULL;
    DWORD size = 0;
    CreateDirectoryA("rights", NULL);
    CHECK(may("rights", GENERIC_READ) && may("rights", GENERIC_WRITE) && may("rights", GENERIC_READ | DELETE));
    CHECK(may("Z:\\usr\\bin", GENERIC_READ) && !may("Z:\\usr\\bin", GENERIC_WRITE));
    CHECK(GetNamedSecurityInfoA("no such file", SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, NULL, NULL, &sd)
          == ERROR_FILE_NOT_FOUND);
    CHECK(!GetFileSecurityA("rights", DACL_SECURITY_INFORMATION, NULL, 0, &size) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && size);
    sd = malloc(size);
    CHECK(GetFileSecurityA("rights", DACL_SECURITY_INFORMATION, sd, size, &size) && IsValidSecurityDescriptor(sd));
    free(sd);
    RemoveDirectoryA("rights");
    char drive[] = "C:\\a\\b", share[] = "\\\\server\\folder\\file", none[] = "a\\b";
    CHECK(PathStripToRootA(drive) && !strcmp(drive, "C:\\") && PathStripToRootA(share) && !strcmp(share, "\\\\server\\folder"));
    CHECK(!PathStripToRootA(none) && PathIsRelativeA(none) && !PathIsRelativeA(drive));
    WCHAR deep[] = L"C:\\a\\b", far_away[] = L"\\\\server\\folder\\file";
    CHECK(PathSkipRootW(deep) == deep + 3 && PathSkipRootW(far_away) == far_away + 16 && !PathSkipRootW(L"a\\b") && !PathSkipRootW(L"C:"));
    // The command line names the program by its path of Windows.
    const char *line = GetCommandLineA();
    CHECK(strncmp(line + (*line == '"'), "Z:\\", 3) == 0);
    REASON_CONTEXT reason = {POWER_REQUEST_CONTEXT_VERSION, POWER_REQUEST_CONTEXT_SIMPLE_STRING};
    reason.Reason.SimpleReasonString = L"a test";
    HANDLE request = PowerCreateRequest(&reason);
    CHECK(request && request != INVALID_HANDLE_VALUE && PowerSetRequest(request, PowerRequestDisplayRequired));
    CHECK(PowerClearRequest(request, PowerRequestDisplayRequired) && CloseHandle(request) && !PowerSetRequest(NULL, 0));
    // Which pages are in memory: one that is used, one that is not, and one that does not exist.
    // They are far apart, since pages of a Mac are larger.
    BYTE *pages = VirtualAlloc(NULL, 0x80000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    pages[5] = 1;
    struct { void *at; ULONG_PTR flags; } set[] = {{pages + 5, 9}, {pages + 0x40000, 9}, {(void *)0x10, 9}};
    BOOL (WINAPI *in_memory)(HANDLE, void *, DWORD) = (void *)GetProcAddress(GetModuleHandleA("kernel32"), "K32QueryWorkingSetEx");
    CHECK(in_memory && in_memory(GetCurrentProcess(), set, sizeof set) && !in_memory(GetCurrentProcess(), set, 7));
    CHECK((set[0].flags & 1) && (set[0].flags >> 4 & 0x7ff) == PAGE_READWRITE && !(set[1].flags & 1) && !set[2].flags);
    SIZE_T numbers[13];
    BOOL (WINAPI *performance)(void *, DWORD) = (void *)GetProcAddress(GetModuleHandleA("kernel32"), "K32GetPerformanceInfo");
    CHECK(performance && performance(numbers, sizeof numbers) && numbers[10] == 0x1000 && numbers[4] > numbers[5] && numbers[5]);
    HDC screen = GetDC(NULL), memory = CreateCompatibleDC(screen);
    CHECK(WindowFromDC(screen) == GetDesktopWindow() && !WindowFromDC(memory) && DeleteDC(memory) && ReleaseDC(NULL, screen));
    // There is a DLL for OpenGL, which says that it can make no context.
    HMODULE gl = LoadLibraryA("opengl32.dll");
    HGLRC (WINAPI *create)(HDC) = (void *)GetProcAddress(gl, "wglCreateContext");
    CHECK(gl && create && !create(NULL) && GetLastError() == ERROR_INVALID_PIXEL_FORMAT);
    PSID sid = NULL;
    char *text = NULL;
    CHECK(ConvertStringSidToSidA("S-1-5-32-545", &sid) && ConvertSidToStringSidA(sid, &text) && !strcmp(text, "S-1-5-32-545"));
    LocalFree(sid), LocalFree(text);
    CHECK(PathMatchSpecW(L"Game.PAK", L"*.txt;*.pak") && !PathMatchSpecW(L"game.pak", L"*.pa") && PathMatchSpecW(L"a", L"?"));
    // The properties of a window are kept for it.
    HRESULT (WINAPI *store_of)(HWND, REFIID, void **) =
        (void *)GetProcAddress(LoadLibraryA("shell32"), "SHGetPropertyStoreForWindow");
    static const GUID STORE = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 2, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
    PROPERTYKEY key = {{1, 2, 3, {4}}, 5};
    PROPVARIANT value = {.vt = VT_UI4}, found;
    value.ulVal = 77;
    HWND window = CreateWindowExA(0, "STATIC", "", 0, 0, 0, 9, 9, NULL, NULL, NULL, NULL);
    IPropertyStore *store;
    DWORD properties = 9;
    CHECK(store_of && store_of(window, &STORE, (void **)&store) == S_OK);
    CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OK && store->lpVtbl->Release(store) == 0);
    CHECK(store_of(window, &STORE, (void **)&store) == S_OK && store->lpVtbl->GetCount(store, &properties) == S_OK);
    CHECK(properties == 1 && store->lpVtbl->GetValue(store, &key, &found) == S_OK && found.vt == VT_UI4 && found.ulVal == 77);
    store->lpVtbl->Release(store);
    DestroyWindow(window);
    CHECK(FAILED(store_of(window, &STORE, (void **)&store)));
    BOOL is_off = TRUE;
    CHECK(GetThreadPriorityBoost(GetCurrentThread(), &is_off) && !is_off);
    CHECK(GetProcAddress(LoadLibraryA("comctl32"), "_TrackMouseEvent") != NULL);
}

int main(void) {
    rights_of_files();
    languages();
    media_timers();
    test_menus();
    test_ole_arrays();
    more_functions();
    test_profiles_atoms_paths();
    WCHAR wide[1024];
    CHECK(wsprintfW(wide, L"%s %d %u %c %04x", L"text", -5, 7u, L'z', 0x1f) == 16 && !wcscmp(wide, L"text -5 7 z 001f"));

    UUID id, other;
    RPC_CSTR text = NULL;
    CHECK(UuidCreate(&id) == RPC_S_OK && UuidCreate(&other) == RPC_S_OK && memcmp(&id, &other, sizeof id));
    id.Data1 = 0x12ab;
    CHECK(UuidToStringA(&id, &text) == RPC_S_OK && strlen((char *)text) == 36 && !memcmp(text, "000012ab-", 9));
    CHECK(RpcStringFreeA(&text) == RPC_S_OK && text == NULL);

    int locales = 0;
    CHECK(EnumSystemLocalesEx(on_locale, LOCALE_ALL, (LPARAM)&locales, NULL) && locales >= 1);
    WORD kinds[3];
    CHECK(GetStringTypeA(LOCALE_USER_DEFAULT, CT_CTYPE1, "A1 ", 3, kinds));
    CHECK((kinds[0] & C1_UPPER) && (kinds[1] & C1_DIGIT) && (kinds[2] & C1_SPACE) && !(kinds[1] & C1_UPPER));
    char mapped[4];
    CHECK(LCMapStringA(LOCALE_USER_DEFAULT, LCMAP_UPPERCASE, "aBc", -1, mapped, 4) == 4 && !strcmp(mapped, "ABC"));

    char path[MAX_PATH] = "C:\\folder\\file.txt";
    PathStripPathA(path);
    CHECK(!strcmp(path, "file.txt"));
    strcpy(path, "C:\\folder\\file.txt");
    CHECK(PathRemoveFileSpecA(path) && !strcmp(path, "C:\\folder"));
    CHECK(PathRemoveFileSpecA(path) && !strcmp(path, "C:\\") && !PathRemoveFileSpecA(path));

    ACTCTXW what = {sizeof what};
    ULONG_PTR cookie = 0;
    HANDLE context = CreateActCtxW(&what);
    CHECK(context != INVALID_HANDLE_VALUE && ActivateActCtx(context, &cookie) && DeactivateActCtx(0, cookie));
    ReleaseActCtx(context);

    // Of the old runtime, and others that are not declared everywhere
    HMODULE crt = GetModuleHandleA("msvcrt.dll");
    if (!crt) crt = LoadLibraryA("msvcrt.dll");
    void (*lock)(int) = (void *)GetProcAddress(crt, "_lock"), (*unlock)(int) = (void *)GetProcAddress(crt, "_unlock");
    char *(*streams)(void) = (void *)GetProcAddress(crt, "__iob_func");
    int (*put)(const char *, void *) = (void *)GetProcAddress(crt, "fputs");
    lock(8), lock(8), unlock(8), unlock(8);
    CHECK(put("", streams() + 48) >= 0);
    int (*print)(char *, size_t, const char *, ...) = (void *)GetProcAddress(crt, "sprintf_s");
    int (*print_wide)(WCHAR *, size_t, const WCHAR *, ...) = (void *)GetProcAddress(crt, "swprintf_s");
    int (*print_most)(WCHAR *, size_t, size_t, const WCHAR *, ...) = (void *)GetProcAddress(crt, "_snwprintf_s");
    int (*scan)(const char *, const char *, ...) = (void *)GetProcAddress(crt, "sscanf_s");
    int (*scan_plain)(const char *, const char *, ...) = (void *)GetProcAddress(crt, "sscanf");
    int plain[3];
    CHECK(scan_plain("1 2 3", "%d %d %d", &plain[0], &plain[1], &plain[2]) == 3 && plain[0] == 1 && plain[2] == 3);
    LONG (WINAPI *ask_system)(ULONG, void *, ULONG, ULONG *) =
        (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "NtQuerySystemInformation");
    LONGLONG times[6], now;
    CHECK(!ask_system(3, times, sizeof times, NULL));
    GetSystemTimeAsFileTime((FILETIME *)&now);
    CHECK(times[0] < times[1] && now - times[1] >= 0 && now - times[1] < 50000000);
    int (*is_ascii)(int) = (void *)GetProcAddress(crt, "__isascii");
    char printed[32], word[8];
    WCHAR printed_wide[32];
    int before = 0, after = 0;
    CHECK(print(printed, 32, "%d %s %.1f %d", 1, "two", 3.5, 4) == 11 && !strcmp(printed, "1 two 3.5 4"));
    CHECK(print_wide(printed_wide, 32, L"%s %d %d", L"one", 2, 3) == 7 && !wcscmp(printed_wide, L"one 2 3"));
    CHECK(print_most(printed_wide, 32, _TRUNCATE, L"%s %d %d", L"one", 2, 3) == 7 && !wcscmp(printed_wide, L"one 2 3"));
    CHECK(scan("12 word 34", "%d %s %d", &before, word, 8, &after) == 3 && before == 12 && after == 34 && !strcmp(word, "word"));
    CHECK(is_ascii('a') && !is_ascii(200));
    void *(*resize)(void *, size_t, size_t) = (void *)GetProcAddress(crt, "_aligned_realloc");
    void (*release)(void *) = (void *)GetProcAddress(crt, "_aligned_free");
    char *p = resize(NULL, 100, 64);
    memset(p, 7, 100);
    p = resize(p, 5000, 256);
    CHECK(p && (size_t)p % 256 == 0 && p[0] == 7 && p[99] == 7);
    release(p);
    char *(*token)(char *, const char *, char **) = (void *)GetProcAddress(crt, "strtok_s"), *rest, list[] = "a,b";
    CHECK(!strcmp(token(list, ",", &rest), "a") && !strcmp(token(NULL, ",", &rest), "b") && !token(NULL, ",", &rest));
    DWORD sectors, sector, available, units;
    CHECK(GetDiskFreeSpaceA(NULL, &sectors, &sector, &available, &units) && sector == 512 && units && available <= units);
    WIN32_FIND_DATAA data;
    GetModuleFileNameA(NULL, path, sizeof path);
    *strrchr(path, '\\') = 0;
    SetCurrentDirectoryA(path);
    HANDLE search = FindFirstFileExA("rare*.exe", FindExInfoStandard, &data, FindExSearchNameMatch, NULL, 0);
    CHECK(search != INVALID_HANDLE_VALUE && !memcmp(data.cFileName, "rare", 4) && FindClose(search));
    // Data of macOS about another file is not listed, only a file of the program with such a name.
    CreateDirectoryA("dots", NULL);
    const char *names[] = {"dots\\a", "dots\\._a", "dots\\._b"};
    for (int i = 0; i < 3; i++) CloseHandle(CreateFileA(names[i], GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL));
    int count = 0;
    search = FindFirstFileA("dots\\*a", &data);
    do count++; while (FindNextFileA(search, &data));
    FindClose(search);
    CHECK(count == 1);
    file_names();
    search = FindFirstFileA("dots\\._*", &data);
    CHECK(search != INVALID_HANDLE_VALUE && !strcmp(data.cFileName, "._b") && !FindNextFileA(search, &data));
    FindClose(search);

    // Who may use an object
    BYTE rights[256], everyone[SECURITY_MAX_SID_SIZE], copy[SECURITY_MAX_SID_SIZE];
    DWORD size = 4;
    CHECK(!CreateWellKnownSid(WinWorldSid, NULL, everyone, &size) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == 12);
    CHECK(CreateWellKnownSid(WinWorldSid, NULL, everyone, &size) && IsValidSid(everyone) && GetLengthSid(everyone) == 12);
    SID_IDENTIFIER_AUTHORITY world = {SECURITY_WORLD_SID_AUTHORITY}, nt = {SECURITY_NT_AUTHORITY};
    PSID same, admins;
    CHECK(AllocateAndInitializeSid(&world, 1, 0, 0, 0, 0, 0, 0, 0, 0, &same) && EqualSid(everyone, same));
    CHECK(AllocateAndInitializeSid(&nt, 2, 32, 544, 0, 0, 0, 0, 0, 0, &admins) && !EqualSid(admins, same));
    CHECK(*GetSidSubAuthority(admins, 1) == 544 && CopySid(sizeof copy, copy, admins) && EqualSid(copy, admins));
    CHECK(!CopySid(8, copy, admins) && !FreeSid(same));
    PACL acl = (PACL)rights;
    CHECK(InitializeAcl(acl, 8 + 20 + 24, ACL_REVISION) && AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL, everyone));
    CHECK(AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_READ, admins) && acl->AceCount == 2 && IsValidAcl(acl));
    CHECK(!AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_READ, admins) && GetLastError() == ERROR_ALLOTTED_SPACE_EXCEEDED);
    ACCESS_ALLOWED_ACE *second = (void *)(rights + 8 + 20);
    CHECK(second->Header.AceSize == 24 && second->Mask == GENERIC_READ && EqualSid(&second->SidStart, admins));
    FreeSid(admins);
    SECURITY_DESCRIPTOR about;
    BOOL present, defaulted;
    PACL found;
    CHECK(InitializeSecurityDescriptor(&about, SECURITY_DESCRIPTOR_REVISION) && IsValidSecurityDescriptor(&about));
    CHECK(GetSecurityDescriptorDacl(&about, &present, &found, &defaulted) && !present);
    CHECK(SetSecurityDescriptorDacl(&about, TRUE, acl, FALSE) && about.Dacl == acl && about.Control == SE_DACL_PRESENT);
    CHECK(GetSecurityDescriptorDacl(&about, &present, &found, &defaulted) && present && found == acl && !defaulted);
    CHECK(GetSecurityDescriptorLength(&about) == 20 + 8 + 20 + 24);
    more();
    return failures ? 1 : 42;
}
