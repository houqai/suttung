// Menus, keys that stand for commands, and arrays and values of OLE. For programs of both sizes.
#include <oleauto.h>

static WORD last_command;
static LRESULT CALLBACK on_menu_message(HWND window, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_COMMAND) last_command = LOWORD(w);
    return DefWindowProcA(window, message, w, l);
}
static void test_menus(void) {
    HMENU menu = CreateMenu(), part = CreatePopupMenu();
    CHECK(menu && part && IsMenu(menu) && !IsMenu((HMENU)0x1234));
    CHECK(AppendMenuA(part, MF_STRING, 7, "&Open") && AppendMenuW(part, MF_SEPARATOR, 0, NULL));
    CHECK(InsertMenuA(part, 7, MF_BYCOMMAND | MF_STRING | MF_GRAYED, 6, "New"));
    CHECK(AppendMenuA(menu, MF_POPUP, (UINT_PTR)part, "File"));
    CHECK(GetMenuItemCount(part) == 3 && GetMenuItemID(part, 0) == 6 && GetMenuItemID(part, 1) == 7);
    CHECK(GetSubMenu(menu, 0) == part && GetMenuItemID(menu, 0) == (UINT)-1);
    char text[16];
    CHECK(GetMenuStringA(menu, 7, text, sizeof text, MF_BYCOMMAND) == 5 && !lstrcmpA(text, "&Open"));
    CHECK(GetMenuState(part, 6, MF_BYCOMMAND) & MF_GRAYED);
    CHECK(CheckMenuItem(part, 7, MF_CHECKED) == MF_UNCHECKED && CheckMenuItem(part, 7, MF_UNCHECKED) == MF_CHECKED);

    MENUITEMINFOA info = {sizeof info};
    info.fMask = MIIM_ID | MIIM_STRING | MIIM_DATA;
    info.wID = 9, info.dwItemData = 0x1234, info.dwTypeData = (char *)"Last";
    CHECK(InsertMenuItemA(part, 3, TRUE, &info));
    MENUITEMINFOA back = {sizeof back};
    back.fMask = MIIM_ID | MIIM_STRING | MIIM_DATA;
    back.dwTypeData = text, back.cch = sizeof text;
    CHECK(GetMenuItemInfoA(part, 9, FALSE, &back) && back.dwItemData == 0x1234 && back.cch == 4 && !lstrcmpA(text, "Last"));
    CHECK(DeleteMenu(part, 7, MF_BYCOMMAND) && GetMenuItemCount(part) == 3 && !DeleteMenu(part, 7, MF_BYCOMMAND));

    WNDCLASSA class = {0};
    class.lpfnWndProc = on_menu_message, class.lpszClassName = "with menu", class.hInstance = GetModuleHandleA(NULL);
    CHECK(RegisterClassA(&class));
    HWND window = CreateWindowExA(0, "with menu", "", WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, NULL, menu, class.hInstance, NULL);
    CHECK(window && GetMenu(window) == menu);
    ACCEL key = {FVIRTKEY, VK_F5, 77};
    HACCEL keys = CreateAcceleratorTableA(&key, 1);
    MSG message = {window, WM_KEYDOWN, VK_F5};
    CHECK(keys && TranslateAcceleratorA(window, keys, &message) && last_command == 77);
    message.wParam = VK_F6;
    CHECK(!TranslateAcceleratorA(window, keys, &message) && DestroyAcceleratorTable(keys));
    CHECK(DestroyWindow(window) && !IsMenu(menu) && !IsMenu(part));
}
static void test_ole_arrays(void) {
    HMODULE ole = LoadLibraryA("oleaut32.dll");
    SAFEARRAY *(WINAPI *create)(VARTYPE, UINT, SAFEARRAYBOUND *) = (void *)GetProcAddress(ole, "SafeArrayCreate");
    HRESULT (WINAPI *destroy)(SAFEARRAY *) = (void *)GetProcAddress(ole, "SafeArrayDestroy");
    HRESULT (WINAPI *put)(SAFEARRAY *, LONG *, void *) = (void *)GetProcAddress(ole, "SafeArrayPutElement");
    HRESULT (WINAPI *get)(SAFEARRAY *, LONG *, void *) = (void *)GetProcAddress(ole, "SafeArrayGetElement");
    HRESULT (WINAPI *last)(SAFEARRAY *, UINT, LONG *) = (void *)GetProcAddress(ole, "SafeArrayGetUBound");
    HRESULT (WINAPI *change)(VARIANT *, const VARIANT *, USHORT, VARTYPE) = (void *)GetProcAddress(ole, "VariantChangeType");
    HRESULT (WINAPI *clear)(VARIANT *) = (void *)GetProcAddress(ole, "VariantClear");
    CHECK(create && destroy && put && get && last && change && clear);

    SAFEARRAYBOUND bounds[2] = {{3, 1}, {2, 0}};
    SAFEARRAY *array = create(VT_I4, 2, bounds);
    LONG end = 0, value = 42, read = 0, place[2] = {3, 1}, outside[2] = {4, 1};
    CHECK(array && array->cDims == 2 && array->cbElements == 4 && last(array, 1, &end) == S_OK && end == 3);
    CHECK(put(array, place, &value) == S_OK && get(array, place, &read) == S_OK && read == 42);
    CHECK(((LONG *)array->pvData)[5] == 42 && put(array, outside, &value) == DISP_E_BADINDEX && destroy(array) == S_OK);

    VARIANT number, text;
    number.vt = VT_I4, number.lVal = -12, text.vt = VT_EMPTY;
    CHECK(change(&text, &number, 0, VT_BSTR) == S_OK && text.vt == VT_BSTR && !lstrcmpW(text.bstrVal, L"-12"));
    CHECK(change(&number, &text, 0, VT_R8) == S_OK && number.vt == VT_R8 && number.dblVal == -12.0);
    CHECK(clear(&text) == S_OK && text.vt == VT_EMPTY);
}
