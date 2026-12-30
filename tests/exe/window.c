// Windows, messages, drawing and simulated input. Runs without showing anything.
#define WINVER 0x0A00
#define _WIN32_WINNT 0x0A00
#define UNICODE
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <windowsx.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

// A log of messages, for checking their order.
static UINT messages[4096];
static WPARAM wparams[4096];
static LPARAM lparams[4096];
static int count;
static void forget(void) { count = 0; }
static int find(UINT m) {
    for (int i = 0; i < count; i++)
        if (messages[i] == m) return i;
    return -1;
}
static int number_of(UINT m) {
    int n = 0;
    for (int i = 0; i < count; i++) n += messages[i] == m;
    return n;
}
static BOOL in_order(int n, const UINT *list) {
    int at = 0;
    for (int i = 0; i < count && at < n; i++) at += messages[i] == list[at];
    if (at < n) printf("message %x is missing\n", list[at]);
    return at == n;
}
#define ORDER(...) in_order(sizeof((UINT[]){__VA_ARGS__}) / sizeof(UINT), (UINT[]){__VA_ARGS__})

static BOOL refuse_create;
static RECT painted;
static DWORD window_thread;

static LRESULT CALLBACK procedure(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (count < 4096) messages[count] = m, wparams[count] = wp, lparams[count] = lp, count++;
    switch (m) {
    case WM_CREATE: {
        CREATESTRUCTW *c = (CREATESTRUCTW *)lp;
        if (refuse_create) return -1;
        SetWindowLongPtrW(w, GWLP_USERDATA, (LONG_PTR)c->lpCreateParams);
        return 0;
    }
    case WM_PAINT: {
        PAINTSTRUCT p;
        HDC dc = BeginPaint(w, &p);
        painted = p.rcPaint;
        RECT r = {10, 10, 20, 20};
        HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
        FillRect(dc, &r, red);
        DeleteObject(red);
        EndPaint(w, &p);
        return 0;
    }
    case WM_USER: return GetCurrentThreadId() == window_thread ? wp * 2 + lp : 0;
    case WM_USER + 1: // from another thread, which must be able to answer meanwhile
        return SendMessageW((HWND)wp, WM_USER + 2, 5, 0) + 1;
    case WM_DESTROY:
        if (!GetParent(w) && lp == 0 && GetWindowLongPtrW(w, GWLP_USERDATA) == 77) PostQuitMessage(9);
        return 0;
    }
    return DefWindowProcW(w, m, wp, lp);
}
static LRESULT CALLBACK ansi_procedure(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_NCCREATE) CHECK(!strcmp(((CREATESTRUCTA *)lp)->lpszName, "\xD0\x9E\xD0\xBA\xD0\xBD\xD0\xBE"));
    if (count < 4096) messages[count] = m, wparams[count] = wp, lparams[count] = lp, count++;
    return DefWindowProcA(w, m, wp, lp);
}
static void pump(void) {
    MSG m;
    while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
}

static LRESULT CALLBACK worker_procedure(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_USER + 2) return wp * 10;
    if (m == WM_DESTROY) PostQuitMessage(0);
    return DefWindowProcW(w, m, wp, lp);
}
static DWORD WINAPI worker(void *arg) {
    HWND main_window = arg;
    WNDCLASSW c = {.lpfnWndProc = worker_procedure, .lpszClassName = L"Worker"};
    CHECK(RegisterClassW(&c));
    HWND w = CreateWindowW(L"Worker", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(w != NULL);
    CHECK(SendMessageW(main_window, WM_USER, 20, 2) == 42);
    CHECK(SendMessageW(main_window, WM_USER + 1, (WPARAM)w, 0) == 51);
    PostMessageW(main_window, WM_USER + 3, 1, 2);
    DestroyWindow(w);
    MSG m;
    CHECK(GetMessageW(&m, NULL, 0, 0) == 0 && m.message == WM_QUIT);
    return 0;
}

static int timer_calls;
static VOID CALLBACK on_timer(HWND w, UINT m, UINT_PTR id, DWORD time) {
    CHECK(m == WM_TIMER && id == 3);
    timer_calls++;
}
static BOOL CALLBACK count_window(HWND w, LPARAM out) {
    ++*(int *)out;
    return TRUE;
}
static void key(WORD code, BOOL up) {
    INPUT i = {.type = INPUT_KEYBOARD, .ki = {.wVk = code, .dwFlags = up ? KEYEVENTF_KEYUP : 0}};
    CHECK(SendInput(1, &i, sizeof i) == 1);
}
static void mouse(DWORD flags, DWORD data) {
    INPUT i = {.type = INPUT_MOUSE, .mi = {.dwFlags = flags, .mouseData = data}};
    SendInput(1, &i, sizeof i);
}

static void drawing(void) {
    HDC dc = CreateCompatibleDC(NULL);
    BITMAPINFO info = {{sizeof(BITMAPINFOHEADER), 64, -64, 1, 32, BI_RGB}};
    DWORD *bits;
    HBITMAP bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    HGDIOBJ old = SelectObject(dc, bitmap);
    CHECK(bitmap && bits && old);
#define AT(x, y) (bits[(y) * 64 + (x)] & 0xffffff)
    PatBlt(dc, 0, 0, 64, 64, WHITENESS);
    CHECK(AT(63, 63) == 0xffffff);

    HPEN pen = CreatePen(PS_SOLID, 1, RGB(0, 0, 255));
    HBRUSH brush = CreateSolidBrush(RGB(0, 255, 0));
    HGDIOBJ old_pen = SelectObject(dc, pen);
    SelectObject(dc, brush);
    Rectangle(dc, 2, 2, 12, 12);
    CHECK(AT(2, 2) == 0xff && AT(11, 11) == 0xff && AT(3, 3) == 0xff00 && AT(12, 12) == 0xffffff);
    MoveToEx(dc, 20, 5, NULL);
    LineTo(dc, 30, 5);
    CHECK(AT(20, 5) == 0xff && AT(29, 5) == 0xff && AT(30, 5) == 0xffffff && AT(20, 6) == 0xffffff);
    MoveToEx(dc, 20, 10, NULL);
    LineTo(dc, 25, 15);
    CHECK(AT(22, 12) == 0xff && AT(25, 15) == 0xffffff);
    Ellipse(dc, 40, 0, 60, 20);
    CHECK(AT(50, 10) == 0xff00 && AT(50, 0) == 0xff && AT(41, 1) == 0xffffff);
    POINT triangle[] = {{0, 40}, {20, 40}, {0, 60}};
    Polygon(dc, triangle, 3);
    CHECK(AT(3, 45) == 0xff00 && AT(18, 55) == 0xffffff && AT(5, 40) == 0xff);

    IntersectClipRect(dc, 30, 30, 32, 32);
    CHECK(SetPixel(dc, 5, 30, 0) == 0 && AT(5, 30) == 0xffffff);
    SetPixel(dc, 31, 31, RGB(1, 2, 3));
    CHECK(AT(31, 31) == 0x010203 && GetPixel(dc, 31, 31) == RGB(1, 2, 3) && GetPixel(dc, 5, 5) == CLR_INVALID);
    SelectClipRgn(dc, NULL);

    // Copies between formats, upside down, stretched, and with a raster operation.
    WORD small[2 * 2] = {0x7c00, 0x03e0, 0x001f, 0x7fff}; // rows from the bottom
    BITMAPINFO little = {{sizeof(BITMAPINFOHEADER), 2, 2, 1, 16, BI_RGB}};
    CHECK(StretchDIBits(dc, 32, 32, 4, 4, 0, 0, 2, 2, small, &little, DIB_RGB_COLORS, SRCCOPY) == 2);
    CHECK(AT(32, 32) == 0xff && AT(35, 32) == 0xffffff && AT(33, 35) == 0xff0000 && AT(34, 34) == 0xff00);
    CHECK(BitBlt(dc, 32, 32, 4, 4, dc, 32, 32, SRCINVERT) && AT(33, 33) == 0);
    SelectObject(dc, old_pen);

    // Text
    LOGFONTW f = {.lfHeight = -20, .lfWeight = FW_BOLD, .lfFaceName = L"Arial"}, back;
    HFONT font = CreateFontIndirectW(&f);
    CHECK(GetObjectW(font, sizeof back, &back) == sizeof back && back.lfWeight == FW_BOLD && !wcscmp(back.lfFaceName, L"Arial"));
    SelectObject(dc, font);
    TEXTMETRICW tm;
    SIZE one, two;
    CHECK(GetTextMetricsW(dc, &tm) && tm.tmHeight >= 20 && tm.tmHeight < 30 && tm.tmAscent + tm.tmDescent == tm.tmHeight);
    GetTextExtentPoint32W(dc, L"W", 1, &one);
    GetTextExtentPoint32W(dc, L"WW", 2, &two);
    CHECK(two.cx == 2 * one.cx && one.cy == tm.tmHeight && one.cx > 10);
    PatBlt(dc, 0, 0, 64, 64, WHITENESS);
    SetTextColor(dc, RGB(255, 0, 0));
    SetBkMode(dc, TRANSPARENT);
    TextOutW(dc, 0, 0, L"\x0416", 1);
    int reddish = 0, outside = 0;
    for (int y = 0; y < 64; y++)
        for (int x = 0; x < 64; x++)
            if (AT(x, y) != 0xffffff) {
                CHECK(AT(x, y) >> 16 == 0xff);
                if (x < 32 && y < tm.tmHeight) reddish++; else outside++;
            }
    CHECK(reddish > 50 && outside == 0);
    RECT r = {0, 0, 200, 0};
    CHECK(DrawTextW(dc, L"a\nb &c", -1, &r, DT_CALCRECT) == 2 * tm.tmHeight && r.bottom == 2 * tm.tmHeight && r.right < 100);

    // Regions
    HRGN a = CreateRectRgn(0, 0, 10, 10), b = CreateRectRgn(5, 5, 15, 15);
    CHECK(CombineRgn(a, a, b, RGN_OR) == COMPLEXREGION && PtInRegion(a, 12, 12) && !PtInRegion(a, 12, 2));
    CHECK(GetRgnBox(a, &r) == COMPLEXREGION && r.right == 15);

    SelectObject(dc, old);
    CHECK(DeleteDC(dc) && DeleteObject(bitmap) && !DeleteObject(bitmap));
}

static void layered(void) {
    HWND w = CreateWindowExW(WS_EX_LAYERED, L"STATIC_TEST", L"", WS_POPUP | WS_VISIBLE, 10, 10, 20, 20, NULL, NULL, NULL, NULL);
    CHECK(w);
    BYTE alpha = 0;
    DWORD flags = 0;
    CHECK(!GetLayeredWindowAttributes(w, NULL, &alpha, &flags));
    CHECK(SetLayeredWindowAttributes(w, 0, 200, LWA_ALPHA));
    CHECK(GetLayeredWindowAttributes(w, NULL, &alpha, &flags) && alpha == 200 && flags == LWA_ALPHA);
    HDC picture = CreateCompatibleDC(NULL);
    BITMAPINFO info = { { sizeof(BITMAPINFOHEADER), 40, -30, 1, 32 } };
    DWORD *pixels;
    HBITMAP bitmap = CreateDIBSection(NULL, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0);
    HGDIOBJ old = SelectObject(picture, bitmap);
    for (int i = 0; i < 40 * 30; i++) pixels[i] = 0xff102030;
    POINT place = { 50, 60 }, start = { 0, 0 };
    SIZE size = { 40, 30 };
    CHECK(UpdateLayeredWindow(w, NULL, &place, &size, picture, &start, 0, NULL, ULW_OPAQUE));
    RECT r;
    CHECK(GetWindowRect(w, &r) && r.left == 50 && r.top == 60 && r.right == 90 && r.bottom == 90);
    HDC dc = GetDC(w);
    CHECK(GetPixel(dc, 39, 29) == RGB(0x10, 0x20, 0x30));
    ReleaseDC(w, dc);
    SelectObject(picture, old);
    DeleteObject(bitmap);
    DeleteDC(picture);
    DestroyWindow(w);
}

static void display_config(void) {
    BOOL running = TRUE;
    CHECK(SystemParametersInfoW(SPI_GETSCREENSAVERRUNNING, 0, &running, 0) && !running);
    UINT32 n = 0, m = 0;
    CHECK(GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &n, &m) == ERROR_SUCCESS);
    CHECK(n == 1 && m == 2);
    if (n != 1 || m != 2) return;
    DISPLAYCONFIG_PATH_INFO path;
    DISPLAYCONFIG_MODE_INFO modes[2];
    m = 1;
    CHECK(QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &n, &path, &m, modes, NULL) == ERROR_INSUFFICIENT_BUFFER);
    n = 1, m = 2;
    CHECK(!QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &n, &path, &m, modes, NULL));
    CHECK(n == 1 && m == 2 && path.flags == DISPLAYCONFIG_PATH_ACTIVE && path.targetInfo.targetAvailable);
    CHECK(path.sourceInfo.modeInfoIdx == 0 && path.targetInfo.modeInfoIdx == 1);
    CHECK(modes[0].infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE);
    CHECK(modes[0].sourceMode.width == GetSystemMetrics(SM_CXSCREEN));
    CHECK(modes[0].sourceMode.height == GetSystemMetrics(SM_CYSCREEN));
    CHECK(modes[1].infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET);
    CHECK(modes[1].targetMode.targetVideoSignalInfo.activeSize.cx == modes[0].sourceMode.width);
    CHECK(path.targetInfo.refreshRate.Numerator && path.targetInfo.refreshRate.Denominator == 1);
    DISPLAYCONFIG_SOURCE_DEVICE_NAME name = {0};
    name.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, sizeof name,
        path.sourceInfo.adapterId, path.sourceInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&name.header) && !wcscmp(name.viewGdiDeviceName, L"\\\\.\\DISPLAY1"));
    name.header.size--;
    CHECK(DisplayConfigGetDeviceInfo(&name.header) != ERROR_SUCCESS);
    DISPLAYCONFIG_TARGET_DEVICE_NAME monitor = {0};
    monitor.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, sizeof monitor,
        path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&monitor.header) && monitor.monitorFriendlyDeviceName[0]);
    CHECK(monitor.outputTechnology == path.targetInfo.outputTechnology);
    CHECK(monitor.monitorDevicePath[0]);
    DISPLAYCONFIG_TARGET_PREFERRED_MODE preferred = {0};
    preferred.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
        sizeof preferred, path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&preferred.header) && preferred.width == modes[0].sourceMode.width);
    CHECK(!memcmp(&preferred.targetMode, &modes[1].targetMode, sizeof preferred.targetMode));
    DISPLAYCONFIG_ADAPTER_NAME adapter = {0};
    adapter.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, sizeof adapter,
        path.targetInfo.adapterId, 0};
    CHECK(!DisplayConfigGetDeviceInfo(&adapter.header) && adapter.adapterDevicePath[0]);
    DISPLAYCONFIG_TARGET_BASE_TYPE base = {0};
    base.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE, sizeof base,
        path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&base.header) && base.baseOutputTechnology == monitor.outputTechnology);
    DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO color = {0};
    color.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, sizeof color,
        path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&color.header) && color.bitsPerColorChannel == 8 && !color.advancedColorEnabled);
    DISPLAYCONFIG_SDR_WHITE_LEVEL white = {0};
    white.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, sizeof white,
        path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&white.header) && white.SDRWhiteLevel == 1000);
    DISPLAYCONFIG_SUPPORT_VIRTUAL_RESOLUTION resolution = {0};
    resolution.header = (DISPLAYCONFIG_DEVICE_INFO_HEADER){DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION,
        sizeof resolution, path.targetInfo.adapterId, path.targetInfo.id};
    CHECK(!DisplayConfigGetDeviceInfo(&resolution.header) && resolution.disableMonitorVirtualResolution);
    DISPLAYCONFIG_TOPOLOGY_ID topology;
    CHECK(!QueryDisplayConfig(QDC_DATABASE_CURRENT, &n, &path, &m, modes, &topology));
    CHECK(topology == DISPLAYCONFIG_TOPOLOGY_INTERNAL);
    CHECK(GetDisplayConfigBufferSizes(0, &n, &m) == ERROR_INVALID_PARAMETER);
    CHECK(QueryDisplayConfig(QDC_DATABASE_CURRENT, &n, &path, &m, modes, NULL) == ERROR_INVALID_PARAMETER);
}

/// Programs that know about dense screens get their pixels, and others the points of the usual size.
static void density(void) {
    int width = GetSystemMetrics(SM_CXSCREEN);
    CHECK(!IsProcessDPIAware() && GetDpiForSystem() == 96);
#ifdef KNOWS_DENSITY
    CHECK(SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) && IsProcessDPIAware());
    HDC dc = GetDC(NULL);
    CHECK(GetDeviceCaps(dc, LOGPIXELSX) == GetDpiForSystem());
    ReleaseDC(NULL, dc);
#endif
    CHECK(GetSystemMetrics(SM_CXSCREEN) == width * (int)GetDpiForSystem() / 96);
}

int main(void) {
    density();
    display_config();
    WNDCLASSW plain = { .lpfnWndProc = DefWindowProcW, .lpszClassName = L"STATIC_TEST" };
    CHECK(RegisterClassW(&plain));
    layered();
    window_thread = GetCurrentThreadId();
    WNDCLASSEXW c = {sizeof c};
    c.style = CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW;
    c.lpfnWndProc = procedure;
    c.cbWndExtra = 8;
    c.hInstance = GetModuleHandleW(NULL);
    c.hCursor = LoadCursorW(NULL, IDC_ARROW);
    c.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    c.lpszClassName = L"Main";
    CHECK(RegisterClassExW(&c) && !RegisterClassExW(&c) && GetLastError() == ERROR_CLASS_ALREADY_EXISTS);
    CHECK(!CreateWindowW(L"Absent", L"", 0, 0, 0, 9, 9, NULL, NULL, NULL, NULL) && GetLastError() == ERROR_CANNOT_FIND_WND_CLASS);
    refuse_create = TRUE;
    CHECK(!CreateWindowW(L"Main", L"", WS_OVERLAPPEDWINDOW, 0, 0, 9, 9, NULL, NULL, NULL, NULL));
    CHECK(ORDER(WM_NCCREATE, WM_CREATE, WM_DESTROY, WM_NCDESTROY));
    refuse_create = FALSE;

    // Creating and showing
    RECT r = {0, 0, 300, 200}, client;
    CHECK(AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, FALSE) && r.top < 0);
    int height = r.bottom - r.top;
    forget();
    HWND w = CreateWindowExW(0, L"Main", L"\x041e\x043a\x043d\x043e", WS_OVERLAPPEDWINDOW, 100, 100, r.right - r.left,
                             height, NULL, NULL, c.hInstance, (void *)77);
    CHECK(w && ORDER(WM_GETMINMAXINFO, WM_NCCREATE, WM_CREATE, WM_SIZE, WM_MOVE) && !IsWindowVisible(w));
    CHECK(GetClientRect(w, &client) && client.right == 300 && client.bottom == 200);
    CHECK(GetWindowRect(w, &r) && r.left == 100 && r.top == 100 && r.bottom - r.top == height);
    CHECK(GetWindowLongPtrW(w, GWLP_USERDATA) == 77);
    SetWindowLongPtrW(w, 0, 0x123456789abc);
    CHECK(GetWindowLongPtrW(w, 0) == 0x123456789abc);
    WCHAR text[20];
    CHECK(GetWindowTextW(w, text, 20) == 4 && text[0] == 0x41e);
    CHECK(SetWindowTextA(w, "abc") && GetWindowTextLengthW(w) == 3 && GetWindowTextW(w, text, 3) == 2 && !wcscmp(text, L"ab"));
    CHECK(GetClassNameW(w, text, 20) == 4 && !wcscmp(text, L"Main"));
    CHECK(FindWindowW(L"main", L"abc") == w && !FindWindowW(L"main", L"x"));

    forget();
    CHECK(!ShowWindow(w, SW_SHOW) && IsWindowVisible(w));
    CHECK(ORDER(WM_SHOWWINDOW, WM_WINDOWPOSCHANGING, WM_WINDOWPOSCHANGED, WM_ACTIVATEAPP, WM_NCACTIVATE, WM_ACTIVATE, WM_SETFOCUS));
    CHECK(GetForegroundWindow() == w && GetFocus() == w && GetActiveWindow() == w);
    CHECK(find(WM_PAINT) < 0);
    UpdateWindow(w);
    CHECK(ORDER(WM_PAINT, WM_ERASEBKGND) && painted.right == 300 && painted.bottom == 200);
    HDC dc = GetDC(w);
    CHECK(GetPixel(dc, 15, 15) == RGB(255, 0, 0) && GetPixel(dc, 5, 5) == RGB(255, 255, 255));
    ReleaseDC(w, dc);
    pump();

    // Repainting only what is needed
    forget();
    RECT part = {5, 5, 25, 25};
    InvalidateRect(w, &part, TRUE);
    CHECK(GetUpdateRect(w, &r, FALSE) && EqualRect(&r, &part));
    pump();
    CHECK(number_of(WM_PAINT) == 1 && EqualRect(&painted, &part) && !GetUpdateRect(w, NULL, FALSE));

    // Moving and resizing
    forget();
    CHECK(MoveWindow(w, 120, 130, 320, height + 10, TRUE));
    CHECK(ORDER(WM_WINDOWPOSCHANGING, WM_WINDOWPOSCHANGED, WM_MOVE, WM_SIZE));
    CHECK(lparams[find(WM_SIZE)] == MAKELPARAM(320, 210) && LOWORD(lparams[find(WM_MOVE)]) == 120);
    pump();
    CHECK(painted.right == 320 && painted.bottom == 210);
    POINT p = {1, 2};
    ClientToScreen(w, &p);
    CHECK(p.x == 121 && p.y == 130 + (height - 200) + 2 && WindowFromPoint(p) == w);
    ShowWindow(w, SW_MINIMIZE);
    CHECK(IsIconic(w) && GetActiveWindow() != w);
    ShowWindow(w, SW_RESTORE);
    CHECK(!IsIconic(w) && GetWindowRect(w, &r) && r.left == 120 && r.right == 440 && GetActiveWindow() == w);

    // A child window
    HWND child = CreateWindowW(L"Main", L"child", WS_CHILD | WS_VISIBLE, 50, 60, 100, 50, w, (HMENU)12, NULL, NULL);
    CHECK(child && GetParent(child) == w && GetDlgItem(w, 12) == child && IsChild(w, child) && GetAncestor(child, GA_ROOT) == w);
    pump();
    dc = GetDC(w);
    CHECK(GetPixel(dc, 65, 75) == RGB(255, 0, 0));
    ReleaseDC(w, dc);
    dc = GetDC(child);
    CHECK(GetPixel(dc, 15, 15) == RGB(255, 0, 0) && GetPixel(dc, 100, 0) == CLR_INVALID);
    ReleaseDC(child, dc);
    int children = 0;
    EnumChildWindows(w, count_window, (LPARAM)&children);
    CHECK(children == 1);

    // The mouse: the child gets it unless it is captured.
    p.x = 60, p.y = 70;
    ClientToScreen(w, &p);
    SetCursorPos(p.x, p.y);
    forget();
    pump();
    CHECK(find(WM_MOUSEMOVE) >= 0 && lparams[find(WM_MOUSEMOVE)] == MAKELPARAM(10, 10) && ORDER(WM_SETCURSOR, WM_MOUSEMOVE));
    CHECK(GetCursorPos(&p) && ScreenToClient(child, &p) && p.x == 10);
    for (int i = 0; i < 2; i++) mouse(MOUSEEVENTF_LEFTDOWN, 0), mouse(MOUSEEVENTF_LEFTUP, 0);
    forget();
    CHECK(GetAsyncKeyState(VK_LBUTTON) >= 0);
    pump();
    CHECK(ORDER(WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP) && wparams[find(WM_LBUTTONDOWN)] == MK_LBUTTON);
    SetCapture(w);
    mouse(MOUSEEVENTF_WHEEL, (DWORD)-WHEEL_DELTA);
    mouse(MOUSEEVENTF_MOVE, 0);
    forget();
    pump();
    CHECK(lparams[find(WM_MOUSEMOVE)] == MAKELPARAM(60, 70));
    CHECK(GET_WHEEL_DELTA_WPARAM(wparams[find(WM_MOUSEWHEEL)]) == -120);
    ReleaseCapture();
    CHECK(find(WM_CAPTURECHANGED) >= 0);
    TRACKMOUSEEVENT track = {sizeof track, TME_LEAVE, child, 0};
    TrackMouseEvent(&track);
    p.x = p.y = 5;
    ClientToScreen(w, &p);
    SetCursorPos(p.x, p.y);
    pump();
    CHECK(find(WM_MOUSELEAVE) >= 0);

    // The keyboard
    CHECK(GetFocus() == w);
    forget();
    key(VK_SHIFT, FALSE), key('A', FALSE), key('A', FALSE), key('A', TRUE), key(VK_SHIFT, TRUE), key('B', FALSE), key('B', TRUE);
    CHECK(GetKeyState(VK_SHIFT) >= 0); // nothing has been taken from the queue
    pump();
    CHECK(ORDER(WM_KEYDOWN, WM_KEYDOWN, WM_CHAR, WM_KEYDOWN, WM_CHAR, WM_KEYUP, WM_KEYUP, WM_KEYDOWN, WM_CHAR, WM_KEYUP));
    CHECK(wparams[find(WM_CHAR)] == 'A' && wparams[find(WM_KEYDOWN)] == VK_SHIFT && lparams[find(WM_KEYDOWN)] == 0x2a0001);
    CHECK((UINT)lparams[find(WM_KEYUP)] == 0xc01e0001);
    CHECK(MapVirtualKeyW('A', MAPVK_VK_TO_VSC) == 0x1e && MapVirtualKeyW(0x1e, MAPVK_VSC_TO_VK) == 'A');
    forget();
    key(VK_MENU, FALSE), key('X', FALSE), key('X', TRUE), key(VK_MENU, TRUE);
    pump();
    CHECK(ORDER(WM_SYSKEYDOWN, WM_SYSKEYDOWN, WM_SYSCHAR, WM_SYSKEYUP) && find(WM_KEYDOWN) < 0);
    SetFocus(child);
    CHECK(GetFocus() == child);
    SetFocus(w);

    // Raw input
    RAWINPUTDEVICE device = {1, 2, 0, w};
    CHECK(RegisterRawInputDevices(&device, 1, sizeof device));
    INPUT move = {.type = INPUT_MOUSE, .mi = {.dx = 3, .dy = -4, .dwFlags = MOUSEEVENTF_MOVE}};
    SendInput(1, &move, sizeof move);
    MSG m;
    CHECK(PeekMessageW(&m, NULL, WM_INPUT, WM_INPUT, PM_REMOVE) && m.hwnd == w);
    RAWINPUT raw;
    UINT size = sizeof raw;
    CHECK(GetRawInputData((HRAWINPUT)m.lParam, RID_INPUT, &raw, &size, sizeof(RAWINPUTHEADER)) == sizeof raw);
    CHECK(raw.header.dwType == RIM_TYPEMOUSE && raw.data.mouse.lLastX == 3 && raw.data.mouse.lLastY == -4);
    pump();
    SendInput(1, &move, sizeof move), SendInput(1, &move, sizeof move), SendInput(1, &move, sizeof move);
    RAWINPUT many[2];
    CHECK(GetRawInputBuffer(NULL, &size, sizeof(RAWINPUTHEADER)) == 0 && size == sizeof raw);
    size = sizeof many;
    CHECK(GetRawInputBuffer(many, &size, sizeof(RAWINPUTHEADER)) == 2 && many[1].data.mouse.lLastY == -4);
    CHECK(PeekMessageW(&m, NULL, WM_INPUT, WM_INPUT, PM_REMOVE) && !PeekMessageW(&m, NULL, WM_INPUT, WM_INPUT, PM_REMOVE));
    size = sizeof many;
    CHECK(GetRawInputBuffer(many, &size, sizeof(RAWINPUTHEADER)) == 0);
    pump();
    WCHAR name[100];
    RID_DEVICE_INFO info = {sizeof info};
    size = 100;
    CHECK(GetRawInputDeviceInfoW(raw.header.hDevice, RIDI_DEVICENAME, name, &size) == wcslen(name) + 1);
    size = sizeof info;
    CHECK(GetRawInputDeviceInfoW(raw.header.hDevice, RIDI_DEVICEINFO, &info, &size) == sizeof info);
    CHECK(info.dwType == RIM_TYPEMOUSE && info.mouse.dwNumberOfButtons == 5);

    // Timers, filters and posted messages
    SetTimer(w, 3, 10, on_timer);
    DWORD start = GetTickCount();
    while (timer_calls < 3 && GetMessageW(&m, NULL, 0, 0)) DispatchMessageW(&m);
    CHECK(GetTickCount() - start >= 25 && KillTimer(w, 3) && !KillTimer(w, 3));
    PostMessageW(w, WM_USER + 5, 1, 0);
    PostMessageW(w, WM_USER + 6, 2, 0);
    CHECK(PeekMessageW(&m, NULL, WM_USER + 6, WM_USER + 6, PM_NOREMOVE) && m.wParam == 2);
    CHECK(PeekMessageW(&m, NULL, 0, 0, PM_REMOVE) && m.wParam == 1 && PeekMessageW(&m, w, 0, 0, PM_REMOVE) && m.wParam == 2);
    CHECK(!PeekMessageW(&m, NULL, 0, 0, PM_REMOVE));
    CHECK(MsgWaitForMultipleObjects(0, NULL, FALSE, 20, QS_ALLINPUT) == WAIT_TIMEOUT);

    // Messages between threads
    forget();
    HANDLE thread = CreateThread(NULL, 0, worker, w, 0, NULL);
    DWORD got;
    while ((got = MsgWaitForMultipleObjects(1, &thread, FALSE, 5000, QS_ALLINPUT)) == WAIT_OBJECT_0 + 1) pump();
    CHECK(got == WAIT_OBJECT_0);
    pump();
    CHECK(find(WM_USER + 3) >= 0 && lparams[find(WM_USER + 3)] == 2);

    // A window with an ANSI procedure gets converted texts.
    WNDCLASSA ansi = {.lpfnWndProc = ansi_procedure, .lpszClassName = "Ansi"};
    CHECK(RegisterClassA(&ansi));
    HWND a = CreateWindowW(L"Ansi", L"\x041e\x043a\x043d\x043e", WS_POPUP, 0, 0, 10, 10, w, NULL, NULL, NULL);
    CHECK(a && !IsWindowUnicode(a) && GetWindow(a, GW_OWNER) == w);
    CHECK(GetWindowTextW(a, text, 20) == 4 && text[3] == 0x43e && GetWindowTextLengthA(a) == 8);
    CHECK(SetWindowTextW(a, L"\x044f") && GetWindowTextA(a, (char *)text, 20) == 2 && !strcmp((char *)text, "\xD1\x8F"));

    drawing();

    // A borderless window over the whole screen. The new style counts as soon as the size changes.
    HWND full = CreateWindowW(L"Ansi", L"\x041e\x043a\x043d\x043e", WS_OVERLAPPEDWINDOW, 10, 10, 200, 100, NULL, NULL, NULL, NULL);
    RECT inner;
    CHECK(GetClientRect(full, &inner) && inner.bottom < 100);
    SetWindowLongA(full, GWL_STYLE, (LONG)WS_POPUP);
    SetWindowPos(full, HWND_NOTOPMOST, 0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), SWP_SHOWWINDOW);
    p.x = p.y = 0;
    CHECK(GetClientRect(full, &inner) && inner.bottom == GetSystemMetrics(SM_CYSCREEN) && ClientToScreen(full, &p) && !p.x && !p.y);
    DestroyWindow(full);

    // The cursor stays in a rectangle, however far the mouse moves, and comes back at once.
    RECT cage = {100, 100, 200, 150}, seen;
    SetCursorPos(500, 120);
    CHECK(ClipCursor(&cage) && GetClipCursor(&seen) && EqualRect(&seen, &cage));
    CHECK(GetCursorPos(&p) && p.x == 199 && p.y == 120);
    INPUT jump = {.type = INPUT_MOUSE, .mi = {.dx = 5000, .dy = -10, .dwFlags = MOUSEEVENTF_MOVE}};
    SendInput(1, &jump, sizeof jump);
    CHECK(GetCursorPos(&p) && p.x == 199 && p.y == 110);
    jump.mi.dx = -20, jump.mi.dy = 0;
    SendInput(1, &jump, sizeof jump);
    CHECK(GetCursorPos(&p) && p.x == 179 && p.y == 110);
    // Without a size it stays in one point.
    RECT point = {150, 120, 150, 120}, wrong = {150, 120, 140, 120};
    CHECK(ClipCursor(&point) && GetClipCursor(&seen) && EqualRect(&seen, &point));
    SendInput(1, &jump, sizeof jump);
    CHECK(GetCursorPos(&p) && p.x == 150 && p.y == 120);
    CHECK(!ClipCursor(&wrong) && GetClipCursor(&seen) && EqualRect(&seen, &point));
    ClipCursor(&cage);
    SetCursorPos(179, 110);
    ClipCursor(NULL);
    SendInput(1, &jump, sizeof jump), SendInput(1, &jump, sizeof jump), SendInput(1, &jump, sizeof jump), SendInput(1, &jump, sizeof jump);
    CHECK(GetCursorPos(&p) && p.x == 99);
    pump();
    SetForegroundWindow(w);

    // The mouse as a pointer, which DefWindowProc turns back into a mouse
    CHECK(!IsMouseInPointerEnabled() && EnableMouseInPointer(TRUE) && IsMouseInPointerEnabled());
    CHECK(!EnableMouseInPointer(FALSE) && GetLastError() == ERROR_ACCESS_DENIED);
    p.x = 60, p.y = 70;
    ClientToScreen(w, &p);
    SetCursorPos(p.x, p.y);
    pump();
    forget();
    mouse(MOUSEEVENTF_LEFTDOWN, 0), mouse(MOUSEEVENTF_RIGHTDOWN, 0);
    pump();
    CHECK(ORDER(WM_POINTERDOWN, WM_POINTERUPDATE) && find(WM_LBUTTONDOWN) >= 0 && find(WM_RBUTTONDOWN) >= 0);
    CHECK(lparams[find(WM_POINTERDOWN)] == MAKELPARAM(p.x, p.y));
    CHECK(IS_POINTER_INCONTACT_WPARAM(wparams[find(WM_POINTERDOWN)]) && IS_POINTER_FIRSTBUTTON_WPARAM(wparams[find(WM_POINTERDOWN)]));
    POINTER_INFO pointer;
    POINTER_INPUT_TYPE type;
    UINT32 id = GET_POINTERID_WPARAM(wparams[find(WM_POINTERDOWN)]);
    CHECK(GetPointerType(id, &type) && type == PT_MOUSE && !GetPointerType(id + 1, &type));
    CHECK(GetPointerInfo(id, &pointer) && pointer.ButtonChangeType == POINTER_CHANGE_SECONDBUTTON_DOWN);
    CHECK(pointer.ptPixelLocation.x == p.x && pointer.pointerFlags & POINTER_FLAG_SECONDBUTTON);
    forget();
    mouse(MOUSEEVENTF_LEFTUP, 0), mouse(MOUSEEVENTF_RIGHTUP, 0), mouse(MOUSEEVENTF_WHEEL, 120);
    pump();
    CHECK(ORDER(WM_POINTERUPDATE, WM_POINTERUP, WM_POINTERWHEEL) && find(WM_RBUTTONUP) >= 0);
    CHECK(GET_WHEEL_DELTA_WPARAM(wparams[find(WM_POINTERWHEEL)]) == 120 && find(WM_MOUSEWHEEL) >= 0);

    // Maximized: a popup covers the whole screen, a usual window leaves room for the taskbar.
    MONITORINFO screen = {sizeof screen};
    GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTOPRIMARY), &screen);
    HWND big = CreateWindowW(L"Main", L"big", WS_POPUP | WS_SYSMENU, 10, 10, 200, 100, NULL, NULL, NULL, NULL);
    ShowWindow(big, SW_MAXIMIZE);
    CHECK(GetWindowRect(big, &r) && EqualRect(&r, &screen.rcMonitor) && IsZoomed(big));
    ShowWindow(big, SW_MINIMIZE), ShowWindow(big, SW_RESTORE);
    CHECK(GetWindowRect(big, &r) && EqualRect(&r, &screen.rcMonitor));
    ShowWindow(big, SW_RESTORE);
    CHECK(GetWindowRect(big, &r) && r.left == 10 && r.right == 210);
    SetWindowLongW(big, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE);
    ShowWindow(big, SW_MAXIMIZE);
    CHECK(GetWindowRect(big, &r) && EqualRect(&r, &screen.rcWork));
    DestroyWindow(big);
    SetForegroundWindow(w);
    pump();

    // Other sizes of the screen. The last mode in the list is the largest one.
    DEVMODEW usual = {.dmSize = sizeof usual}, mode = usual, now = usual;
    int modes = 0;
    BOOL has_usual = FALSE;
    CHECK(EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &usual));
    CHECK(usual.dmPelsWidth == GetSystemMetrics(SM_CXSCREEN) && usual.dmPelsHeight == GetSystemMetrics(SM_CYSCREEN));
    for (; EnumDisplaySettingsW(NULL, modes, &mode); modes++) {
        has_usual |= mode.dmPelsWidth == usual.dmPelsWidth && mode.dmPelsHeight == usual.dmPelsHeight;
    }
    CHECK(modes > 0 && has_usual && ChangeDisplaySettingsW(&usual, CDS_FULLSCREEN) == DISP_CHANGE_SUCCESSFUL);
    big = CreateWindowW(L"Main", L"big", WS_POPUP, 0, 0, 200, 100, NULL, NULL, NULL, NULL);
    ShowWindow(big, SW_MAXIMIZE);
    forget();
    CHECK(ChangeDisplaySettingsW(&mode, CDS_TEST) == DISP_CHANGE_SUCCESSFUL);
    CHECK(GetSystemMetrics(SM_CXSCREEN) == usual.dmPelsWidth && find(WM_DISPLAYCHANGE) < 0);
    CHECK(ChangeDisplaySettingsW(&mode, CDS_FULLSCREEN) == DISP_CHANGE_SUCCESSFUL);
    CHECK(GetSystemMetrics(SM_CXSCREEN) == mode.dmPelsWidth && GetSystemMetrics(SM_CYSCREEN) == mode.dmPelsHeight);
    CHECK(EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &now) && now.dmPelsWidth == mode.dmPelsWidth);
    CHECK(EnumDisplaySettingsW(NULL, ENUM_REGISTRY_SETTINGS, &now) && now.dmPelsWidth == usual.dmPelsWidth);
    if (mode.dmPelsWidth != usual.dmPelsWidth) {
        int told = find(WM_DISPLAYCHANGE);
        CHECK(told >= 0 && wparams[told] == 32 && lparams[told] == MAKELPARAM(mode.dmPelsWidth, mode.dmPelsHeight));
    }
    pump();
    CHECK(GetWindowRect(big, &r) && r.right == mode.dmPelsWidth && r.bottom == mode.dmPelsHeight);
    // The places in pixels stay, although the points of macOS are coarser.
    CHECK(MoveWindow(w, 121, 133, 301, 203, TRUE));
    pump();
    CHECK(GetWindowRect(w, &r) && r.left == 121 && r.top == 133 && r.right == 422 && r.bottom == 336);
    mode.dmPelsWidth = 123;
    CHECK(ChangeDisplaySettingsW(&mode, 0) == DISP_CHANGE_BADMODE);
    CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL && GetSystemMetrics(SM_CXSCREEN) == usual.dmPelsWidth);
    DestroyWindow(big);
    SetForegroundWindow(w);
    pump();

    // A cursor from a file, 1 x 1 pixel
    BYTE file[22 + 40 + 4 + 4] = {0, 0, 2, 0, 1, 0, 1, 1, 0, 0, 0, 0, 0, 0, 48, 0, 0, 0, 22, 0, 0, 0,
        40, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 32};
    *(DWORD *)(file + 62) = 0xffff0000;
    DWORD written;
    HANDLE f = CreateFileW(L"window-test.cur", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(WriteFile(f, file, sizeof file, &written, NULL) && CloseHandle(f));
    HCURSOR red = LoadCursorFromFileW(L"window-test.cur"), before = SetCursor(red);
    ICONINFO cursor_info;
    CHECK(GetIconInfo(red, &cursor_info) && !cursor_info.fIcon && !cursor_info.xHotspot && !cursor_info.yHotspot);
    CHECK(DeleteObject(cursor_info.hbmMask) && DeleteObject(cursor_info.hbmColor));
    // Changing the cursor must keep its position, even at the edge of the clip rectangle.
    CHECK(ClipCursor(&cage) && SetCursorPos(300, 115));
    CHECK(GetCursorPos(&p) && p.x == 199 && p.y == 115);
    CHECK(SetCursor(before) == red && SetCursor(red) == before);
    CHECK(GetCursorPos(&p) && p.x == 199 && p.y == 115);
    CHECK(ClipCursor(NULL));
    CHECK(red && red != LoadCursorW(NULL, IDC_ARROW) && GetCursor() == red && SetCursor(before) == red);
    CHECK(LoadCursorFromFileA("window-test.cur") == red);
    CHECK(LoadImageW(NULL, L"window-test.cur", IMAGE_CURSOR, 0, 0, LR_LOADFROMFILE) == red);
    CHECK(DeleteFileW(L"window-test.cur") && !LoadCursorFromFileW(L"window-test.cur") && GetLastError() == ERROR_FILE_NOT_FOUND);

    // Closing: Alt+F4, which also destroys the child and the owned window.
    forget();
    SetFocus(w);
    key(VK_MENU, FALSE), key(VK_F4, FALSE);
    int result;
    while ((result = GetMessageW(&m, NULL, 0, 0)) > 0) TranslateMessage(&m), DispatchMessageW(&m);
    CHECK(result == 0 && m.wParam == 9 && ORDER(WM_SYSCOMMAND, WM_CLOSE, WM_DESTROY, WM_DESTROY, WM_NCDESTROY, WM_NCDESTROY));
    CHECK(!IsWindow(w) && !IsWindow(child) && !IsWindow(a) && UnregisterClassW(L"Main", NULL));
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
