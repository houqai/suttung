// Saves files in all the folders that games use for that. The test looks at them from macOS.
#include <windows.h>
#include <shlobj.h>
#include <stdio.h>
#include <stdlib.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%d: %s, error %lu\n", __LINE__, #x, GetLastError())))

static void save(const wchar_t *folder, const wchar_t *below) {
    wchar_t path[MAX_PATH];
    DWORD n;
    if (below) {
        swprintf(path, MAX_PATH, L"%ls\\%ls", folder, below);
        CHECK(CreateDirectoryW(path, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    } else {
        wcscpy(path, folder);
    }
    CHECK(!wcsncmp(path, L"C:\\", 3));
    wcscat(path, L"\\save.txt");
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE && WriteFile(file, "new", 3, &n, NULL) && CloseHandle(file));
    WIN32_FIND_DATAW found;
    HANDLE search = FindFirstFileW(path, &found);
    CHECK(search != INVALID_HANDLE_VALUE && !wcscmp(found.cFileName, L"save.txt") && FindClose(search));
}
static wchar_t *known(const KNOWNFOLDERID *id) {
    wchar_t *path = NULL;
    CHECK(SHGetKnownFolderPath(id, 0, NULL, &path) == S_OK && path);
    return path;
}

int main(void) {
    wchar_t path[MAX_PATH];
    save(known(&FOLDERID_LocalAppDataLow), L"New Studio");
    save(known(&FOLDERID_Documents), L"My Games");
    save(known(&FOLDERID_SavedGames), NULL);
    save(_wgetenv(L"ProgramData"), NULL);
    save(L"C:", L"Any Folder");
    CHECK(GetDriveTypeW(L"C:\\") == DRIVE_FIXED && GetLogicalDrives() & 4);

    // This folder comes from macOS.
    swprintf(path, MAX_PATH, L"%ls\\Old Studio\\save.txt", known(&FOLDERID_LocalAppDataLow));
    FILE *file = _wfopen(path, L"r+");
    char text[32] = "";
    CHECK(file);
    if (file) {
        fgets(text, sizeof text, file);
        CHECK(!strncmp(text, "old", 3));
        rewind(file), fputs("old and new", file), fclose(file);
    }

    // Programs with a C library of their own look here.
    wchar_t *all = GetEnvironmentStringsW(), *local = NULL;
    for (wchar_t *p = all; *p; p += wcslen(p) + 1) if (!wcsncmp(p, L"LOCALAPPDATA=", 13)) local = p + 13;
    CHECK(local && !wcscmp(local, known(&FOLDERID_LocalAppData)));
    return failures ? 1 : 42;
}
