// Functions that few programs use, from many DLLs.
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <rpc.h>
#include <shlwapi.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static BOOL CALLBACK on_locale(LPWSTR name, DWORD flags, LPARAM count) {
    *(int *)count += name[0] != 0 && flags != 0;
    return TRUE;
}

int main(void) {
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

    ACTCTXW what = {sizeof what};
    ULONG_PTR cookie = 0;
    HANDLE context = CreateActCtxW(&what);
    CHECK(context != INVALID_HANDLE_VALUE && ActivateActCtx(context, &cookie) && DeactivateActCtx(0, cookie));
    ReleaseActCtx(context);
    return failures ? 1 : 42;
}
