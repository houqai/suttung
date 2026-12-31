// Thread hooks, dialogs from templates, standard controls, comctl32 image lists and GDI font/layout queries.
#define _WIN32_IE 0x0600
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <commctrl.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static int cbt_created, cbt_destroyed, hook_chained;
static HHOOK hook_first, hook_second;

static LRESULT CALLBACK cbt_outer(int code, WPARAM w, LPARAM l) {
    if (code == HCBT_CREATEWND) cbt_created++;
    if (code == HCBT_DESTROYWND) cbt_destroyed++;
    return CallNextHookEx(hook_second, code, w, l);
}
static LRESULT CALLBACK cbt_inner(int code, WPARAM w, LPARAM l) {
    if (code == HCBT_CREATEWND) hook_chained++;
    return CallNextHookEx(hook_first, code, w, l);
}

// Helper to append aligned data into a DLGTEMPLATEEX buffer.
struct buf { BYTE data[2048]; size_t n; };
static void put16(struct buf *b, WORD v) { memcpy(b->data + b->n, &v, 2); b->n += 2; }
static void put32(struct buf *b, DWORD v) { memcpy(b->data + b->n, &v, 4); b->n += 4; }
static void put_wide(struct buf *b, const WCHAR *s) {
    size_t len = (wcslen(s) + 1) * 2;
    memcpy(b->data + b->n, s, len);
    b->n += len;
}
static void align4(struct buf *b) { while (b->n & 3) b->data[b->n++] = 0; }

static void add_item(struct buf *b, DWORD style, short x, short y, short cx, short cy,
    DWORD id, WORD cls_ord, const WCHAR *cls_name, const WCHAR *title) {
    align4(b);
    put32(b, 0); // helpID
    put32(b, 0); // exStyle
    put32(b, style | WS_CHILD | WS_VISIBLE);
    put16(b, (WORD)x); put16(b, (WORD)y); put16(b, (WORD)cx); put16(b, (WORD)cy);
    put32(b, id);
    if (cls_ord) { put16(b, 0xffff); put16(b, cls_ord); } else put_wide(b, cls_name);
    put_wide(b, title);
    put16(b, 0); // extraCount
}

static void build_template(struct buf *b, WORD items, const WCHAR *title) {
    b->n = 0;
    put16(b, 1); put16(b, 0xffff); // dlgVer=1, signature=0xffff (DLGTEMPLATEEX)
    put32(b, 0); // helpID
    put32(b, 0); // exStyle
    put32(b, WS_POPUP | WS_CAPTION | DS_SETFONT);
    put16(b, items);
    put16(b, 0); put16(b, 0); put16(b, 200); put16(b, 140);
    put16(b, 0); // no menu
    put16(b, 0); // default dialog class (#32770)
    put_wide(b, title);
    put16(b, 8); put16(b, 400); b->data[b->n++] = 0; b->data[b->n++] = 1; // 8pt normal
    put_wide(b, L"MS Shell Dlg");
}

static int got_init, got_command_id;
static INT_PTR CALLBACK modeless_proc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_INITDIALOG) {
        got_init = (int)l;
        return TRUE;
    }
    if (msg == WM_COMMAND) {
        got_command_id = LOWORD(w);
        return TRUE;
    }
    return FALSE;
}

static INT_PTR CALLBACK modal_proc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_INITDIALOG) {
        PostMessageW(hwnd, WM_COMMAND, MAKEWPARAM(101, BN_CLICKED), 0);
        return TRUE;
    }
    if (msg == WM_COMMAND && LOWORD(w) == 101) {
        EndDialog(hwnd, 77);
        return TRUE;
    }
    return FALSE;
}

static int CALLBACK on_font(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD kind, LPARAM ctx) {
    (void)kind;
    if (lf && lf->lfFaceName[0] && tm && tm->tmHeight > 0) (*(int *)ctx)++;
    return 1;
}

static void test_gdi_and_comctl(void) {
    HDC dc = GetDC(NULL);
    CHECK(dc != NULL);
    CHECK(GetLayout(dc) == 0);
    CHECK(GetTextCharset(dc) >= 0);
    FONTSIGNATURE fs;
    memset(&fs, 0xff, sizeof fs);
    CHECK(GetTextCharsetInfo(dc, &fs, 0) >= 0);
    int fonts = 0;
    CHECK(EnumFontFamiliesW(dc, NULL, on_font, (LPARAM)&fonts) && fonts >= 1);
    fonts = 0;
    LOGFONTW lf;
    memset(&lf, 0, sizeof lf);
    CHECK(EnumFontFamiliesExW(dc, &lf, on_font, (LPARAM)&fonts, 0) && fonts >= 1);
    ReleaseDC(NULL, dc);

    HMODULE comctl = LoadLibraryW(L"comctl32.dll");
    CHECK(comctl != NULL);
    BOOL (WINAPI *init_net)(void) = (void *)GetProcAddress(comctl, "InitNetworkAddressControl");
    HRESULT (WINAPI *dll_ver)(DWORD *) = (void *)GetProcAddress(comctl, "DllGetVersion");
    CHECK(init_net && init_net());
    DWORD ver[5] = {sizeof ver, 0, 0, 0, 0};
    CHECK(dll_ver && dll_ver(ver) == S_OK && ver[1] >= 6);

    HIMAGELIST iml = ImageList_Create(16, 16, ILC_COLOR32, 2, 2);
    CHECK(iml != NULL);
    int cx = 0, cy = 0;
    CHECK(ImageList_GetIconSize(iml, &cx, &cy) && cx == 16 && cy == 16);
    CHECK(ImageList_GetImageCount(iml) == 0);
    HBITMAP bmp = CreateBitmap(32, 16, 1, 32, NULL);
    CHECK(bmp && ImageList_AddMasked(iml, bmp, 0) == 0 && ImageList_GetImageCount(iml) == 2);
    HICON icon = LoadIconW(NULL, MAKEINTRESOURCEW(32512));
    CHECK(ImageList_ReplaceIcon(iml, -1, icon) == 2 && ImageList_GetImageCount(iml) == 3);
    CHECK(ImageList_GetIcon(iml, 2, 0) != NULL);
    CHECK(ImageList_Remove(iml, 0) && ImageList_GetImageCount(iml) == 2);
    CHECK(ImageList_Destroy(iml));
    DeleteObject(bmp);
}

int main(void) {
    CHECK(GetDialogBaseUnits() != 0);
    CHECK(GetMenuCheckMarkDimensions() != 0);

    hook_first = SetWindowsHookExW(WH_CBT, cbt_inner, NULL, GetCurrentThreadId());
    hook_second = SetWindowsHookExW(WH_CBT, cbt_outer, NULL, GetCurrentThreadId());
    CHECK(hook_first && hook_second);

    struct buf tpl;
    build_template(&tpl, 6, L"Launcher");
    add_item(&tpl, BS_DEFPUSHBUTTON | WS_TABSTOP, 10, 10, 50, 14, 101, 0x0080, NULL, L"Launch");
    add_item(&tpl, BS_AUTOCHECKBOX | WS_TABSTOP, 10, 30, 80, 12, 102, 0x0080, NULL, L"Full screen");
    add_item(&tpl, SS_LEFT, 10, 48, 80, 12, 103, 0x0082, NULL, L"Label");
    add_item(&tpl, CBS_DROPDOWNLIST | WS_TABSTOP, 10, 64, 100, 80, 104, 0x0085, NULL, L"");
    add_item(&tpl, LBS_STANDARD | WS_TABSTOP, 10, 84, 100, 40, 105, 0x0083, NULL, L"");
    add_item(&tpl, WS_TABSTOP, 120, 10, 70, 60, 106, 0, L"SysTabControl32", L"");

    HWND dlg = CreateDialogIndirectParamW(NULL, (LPCDLGTEMPLATEW)tpl.data, NULL, modeless_proc, 1234);
    CHECK(dlg != NULL && got_init == 1234);
    CHECK(cbt_created >= 7 && hook_chained >= 7);

    RECT mr = {0, 0, 100, 50};
    CHECK(MapDialogRect(dlg, &mr) && mr.right > 100 && mr.bottom > 50);

    // Button & checkbox & dialog item helpers
    SendDlgItemMessageW(dlg, 101, BM_CLICK, 0, 0);
    CHECK(got_command_id == 101);
    CHECK(CheckDlgButton(dlg, 102, BST_CHECKED) && IsDlgButtonChecked(dlg, 102) == BST_CHECKED);
    SendDlgItemMessageW(dlg, 102, BM_CLICK, 0, 0);
    CHECK(IsDlgButtonChecked(dlg, 102) == BST_UNCHECKED);

    WCHAR text[64];
    char atext[64];
    CHECK(SetDlgItemTextW(dlg, 103, L"Updated") && GetDlgItemTextW(dlg, 103, text, 64) == 7 && !wcscmp(text, L"Updated"));
    CHECK(SetDlgItemTextA(dlg, 103, "Ascii") && GetDlgItemTextA(dlg, 103, atext, 64) == 5 && !strcmp(atext, "Ascii"));
    BOOL ok = FALSE;
    CHECK(SetDlgItemInt(dlg, 103, (UINT)-42, TRUE) && (int)GetDlgItemInt(dlg, 103, &ok, TRUE) == -42 && ok);

    // ComboBox
    HWND cb = GetDlgItem(dlg, 104);
    RECT cbr;
    CHECK(cb && GetWindowRect(cb, &cbr) && (cbr.bottom - cbr.top) <= 32); // closed height, not dropped height
    CHECK(SendMessageW(cb, CB_ADDSTRING, 0, (LPARAM)L"1920x1080") == 0);
    CHECK(SendMessageW(cb, CB_ADDSTRING, 0, (LPARAM)L"2600x1626") == 1);
    CHECK(SendMessageW(cb, CB_GETCOUNT, 0, 0) == 2);
    CHECK(SendMessageW(cb, CB_SETCURSEL, 1, 0) == 1 && SendMessageW(cb, CB_GETCURSEL, 0, 0) == 1);
    CHECK(SendMessageW(cb, CB_GETLBTEXT, 1, (LPARAM)text) == 9 && !wcscmp(text, L"2600x1626"));
    CHECK(SendMessageW(cb, CB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM)L"1920x1080") == 0);

    // ListBox
    HWND lb = GetDlgItem(dlg, 105);
    CHECK(lb && SendMessageW(lb, LB_ADDSTRING, 0, (LPARAM)L"ModA") == 0);
    CHECK(SendMessageW(lb, LB_SETITEMDATA, 0, 99) == 0 && SendMessageW(lb, LB_GETITEMDATA, 0, 0) == 99);
    CHECK(SendMessageW(lb, LB_SETCURSEL, 0, 0) == 0 && SendMessageW(lb, LB_GETCURSEL, 0, 0) == 0);
    CHECK(SendMessageW(lb, LB_GETTEXT, 0, (LPARAM)text) == 4 && !wcscmp(text, L"ModA"));

    // SysTabControl32
    HWND tab = GetDlgItem(dlg, 106);
    TCITEMW tci = {TCIF_TEXT, 0, 0, L"Video", 0, -1, 0};
    CHECK(tab && SendMessageW(tab, TCM_INSERTITEMW, 0, (LPARAM)&tci) == 0);
    tci.pszText = L"Mods";
    CHECK(SendMessageW(tab, TCM_INSERTITEMW, 1, (LPARAM)&tci) == 1);
    CHECK(SendMessageW(tab, TCM_GETITEMCOUNT, 0, 0) == 2);
    CHECK(SendMessageW(tab, TCM_SETCURSEL, 1, 0) == 0 && SendMessageW(tab, TCM_GETCURSEL, 0, 0) == 1);
    RECT tr = {0, 0, 200, 150};
    SendMessageW(tab, TCM_ADJUSTRECT, FALSE, (LPARAM)&tr);
    CHECK(tr.top > 0 && tr.left > 0 && tr.right < 200);

    // Tab navigation & scroll info
    HWND btn = GetDlgItem(dlg, 101);
    CHECK(GetNextDlgTabItem(dlg, btn, FALSE) == GetDlgItem(dlg, 102));
    CHECK(GetLastActivePopup(dlg) == dlg && ShowOwnedPopups(dlg, TRUE));
    SCROLLINFO si = {sizeof si, SIF_RANGE | SIF_POS, 0, 100, 0, 25, 0};
    CHECK(SetScrollInfo(lb, SB_VERT, &si, FALSE) == 25);
    si.nPos = 0;
    CHECK(GetScrollInfo(lb, SB_VERT, &si) && si.nMax == 100 && si.nPos == 25);

    // RichEdit20A
    CHECK(LoadLibraryW(L"RICHED20.DLL") != NULL);
    HWND re = CreateWindowExA(0, "RichEdit20A", "Notes", WS_CHILD | WS_VISIBLE, 0, 0, 50, 20, dlg, (HMENU)107, NULL, NULL);
    CHECK(re != NULL);
    SendMessageA(re, EM_SETSEL, 0, -1);
    SendMessageA(re, EM_REPLACESEL, 0, (LPARAM)"Changelog");
    CHECK(GetWindowTextA(re, atext, 64) == 9 && !strcmp(atext, "Changelog"));

    // Paint the dialog and its child controls once
    RedrawWindow(dlg, NULL, NULL, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);

    CHECK(DestroyWindow(dlg) && cbt_destroyed >= 1);
    CHECK(UnhookWindowsHookEx(hook_second) && UnhookWindowsHookEx(hook_first));

    // Modal DialogBoxIndirectParamW + EndDialog
    build_template(&tpl, 1, L"Modal");
    add_item(&tpl, BS_DEFPUSHBUTTON | WS_TABSTOP, 10, 10, 50, 14, 101, 0x0080, NULL, L"OK");
    CHECK(DialogBoxIndirectParamW(NULL, (LPCDLGTEMPLATEW)tpl.data, NULL, modal_proc, 0) == 77);

    test_gdi_and_comctl();

    // ToAsciiEx translates virtual keys with an explicit keyboard layout.
    BYTE keys[256] = {0};
    WORD ascii = 0;
    CHECK(ToAsciiEx('A', 0, keys, &ascii, 0, GetKeyboardLayout(0)) == 1 && (ascii & 0xff) == 'a');

    // The room around letters, and their pictures.
    HDC paper = CreateCompatibleDC(NULL);
    SelectObject(paper, CreateFontA(-40, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, "Arial"));
    ABC abc[2];
    INT widths[2];
    CHECK(GetCharABCWidthsW(paper, 'H', 'I', abc) && GetCharWidth32W(paper, 'H', 'I', widths));
    CHECK(abc[0].abcA > 0 && abc[0].abcA + (int)abc[0].abcB + abc[0].abcC == widths[0] && abc[1].abcB < abc[0].abcB);
    GLYPHMETRICS glyph;
    MAT2 same = {{0, 1}, {0, 0}, {0, 0}, {0, 1}};
    static BYTE ink[10000];
    DWORD ink_size = GetGlyphOutlineW(paper, 'I', GGO_GRAY8_BITMAP, &glyph, 0, NULL, &same);
    CHECK(glyph.gmBlackBoxX == abc[1].abcB && glyph.gmptGlyphOrigin.y == (int)glyph.gmBlackBoxY && glyph.gmCellIncX == widths[1]);
    DWORD ink_row = (glyph.gmBlackBoxX + 3) & ~3u;
    CHECK(ink_size == ink_row * glyph.gmBlackBoxY && GetGlyphOutlineW(paper, 'I', GGO_GRAY8_BITMAP, &glyph, ink_size, ink, &same) == ink_size);
    CHECK(ink[ink_row * (glyph.gmBlackBoxY / 2) + glyph.gmBlackBoxX / 2] == 64);
    CHECK(GetGlyphOutlineW(paper, ' ', GGO_BITMAP, &glyph, 0, NULL, &same) == 0 && glyph.gmCellIncX > 0);
    DeleteDC(paper);

    // Fonts that the program has in memory or in a file.
    const char *file = "Z:\\System\\Library\\Fonts\\Supplemental\\Arial.ttf";
    static BYTE font_data[4 << 20];
    DWORD font_size = 0, fonts = 0;
    HANDLE opened = CreateFileA(file, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(ReadFile(opened, font_data, sizeof font_data, &font_size, NULL) && font_size > 1000);
    CloseHandle(opened);
    HANDLE added = AddFontMemResourceEx(font_data, font_size, NULL, &fonts);
    CHECK(added && fonts == 1 && RemoveFontMemResourceEx(added) && !RemoveFontMemResourceEx(added));
    CHECK(!AddFontMemResourceEx("not a font", 10, NULL, &fonts));
    CHECK(AddFontResourceExA(file, FR_PRIVATE, NULL) == 1 && RemoveFontResourceExA(file, FR_PRIVATE, NULL));
    CHECK(!AddFontResourceExA("C:\\nothing.ttf", FR_PRIVATE, NULL));

    HKL layout = LoadKeyboardLayoutA("00000409", KLF_ACTIVATE);
    char name[KL_NAMELENGTH];
    CHECK(layout == GetKeyboardLayout(0) && ActivateKeyboardLayout(layout, 0) == layout);
    CHECK(GetKeyboardLayoutNameA(name) && !strcmp(name, "00000409") && VkKeyScanExA('a', layout) == 'A');

    if (!failures) puts("done");
    return failures ? 1 : 42;
}
