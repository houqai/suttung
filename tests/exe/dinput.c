// DirectInput with the keyboard and the mouse.
#define DIRECTINPUT_VERSION 0x0800
#include <windows.h>
#include <dinput.h>
#include <stdio.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))

static void key(WORD code, BOOL up) {
    INPUT i = {.type = INPUT_KEYBOARD, .ki = {.wVk = code, .dwFlags = up ? KEYEVENTF_KEYUP : 0}};
    SendInput(1, &i, sizeof i);
}
static void mouse(DWORD flags, int dx, int dy, DWORD data) {
    INPUT i = {.type = INPUT_MOUSE, .mi = {.dx = dx, .dy = dy, .dwFlags = flags, .mouseData = data}};
    SendInput(1, &i, sizeof i);
}
static BOOL CALLBACK on_device(const DIDEVICEINSTANCEW *d, void *seen) {
    CHECK(d->dwSize == sizeof *d && d->tszInstanceName[0] && d->tszProductName[0]);
    if (GET_DIDEVICE_TYPE(d->dwDevType) == DI8DEVTYPE_KEYBOARD) CHECK(IsEqualGUID(&d->guidInstance, &GUID_SysKeyboard)), *(int *)seen += 1;
    if (GET_DIDEVICE_TYPE(d->dwDevType) == DI8DEVTYPE_MOUSE) CHECK(IsEqualGUID(&d->guidInstance, &GUID_SysMouse)), *(int *)seen += 10;
    return DIENUM_CONTINUE;
}
static BOOL CALLBACK on_object(const DIDEVICEOBJECTINSTANCEW *o, void *n) {
    CHECK(o->dwSize == sizeof *o && o->tszName[0]);
    ++*(int *)n;
    return DIENUM_CONTINUE;
}

static void keyboard(IDirectInput8W *input, HWND w) {
    IDirectInputDevice8W *d;
    BYTE keys[256];
    CHECK(IDirectInput8_CreateDevice(input, &GUID_SysKeyboard, &d, NULL) == DI_OK);
    CHECK(IDirectInputDevice8_Acquire(d) == DIERR_INVALIDPARAM);
    CHECK(IDirectInputDevice8_SetDataFormat(d, &c_dfDIKeyboard) == DI_OK);
    CHECK(IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_FOREGROUND) == DIERR_INVALIDPARAM);
    CHECK(IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_FOREGROUND | DISCL_NONEXCLUSIVE) == DI_OK);
    CHECK(IDirectInputDevice8_GetDeviceState(d, sizeof keys, keys) == DIERR_NOTACQUIRED);
    DIPROPDWORD size = {{sizeof size, sizeof(DIPROPHEADER), 0, DIPH_DEVICE}, 4};
    CHECK(IDirectInputDevice8_SetProperty(d, DIPROP_BUFFERSIZE, &size.diph) == DI_OK);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(IDirectInputDevice8_SetEventNotification(d, event) == DI_OK);
    key('W', FALSE); // held before
    CHECK(IDirectInputDevice8_Acquire(d) == DI_OK && IDirectInputDevice8_Acquire(d) == S_FALSE);
    CHECK(IDirectInputDevice8_SetDataFormat(d, &c_dfDIKeyboard) == DIERR_ACQUIRED);
    CHECK(IDirectInputDevice8_GetDeviceState(d, sizeof keys, keys) == DI_OK && keys[DIK_W] == 0x80 && !keys[DIK_F]);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    key('W', TRUE), key('F', FALSE), key(VK_RIGHT, FALSE);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(IDirectInputDevice8_GetDeviceState(d, sizeof keys, keys) == DI_OK && !keys[DIK_W] && keys[DIK_F] == 0x80 && keys[DIK_RIGHT] == 0x80);
    CHECK(IDirectInputDevice8_GetDeviceState(d, 10, keys) == DIERR_INVALIDPARAM);
    DIDEVICEOBJECTDATA data[8];
    DWORD n = 8;
    CHECK(IDirectInputDevice8_GetDeviceData(d, sizeof *data, data, &n, DIGDD_PEEK) == DI_OK && n == 3);
    CHECK(data[0].dwOfs == DIK_W && !data[0].dwData && data[1].dwOfs == DIK_F && data[1].dwData == 0x80);
    CHECK(data[2].dwOfs == DIK_RIGHT && data[2].dwSequence > data[1].dwSequence);
    key(VK_RIGHT, TRUE), key('F', TRUE); // the second one has no room
    n = 8;
    CHECK(IDirectInputDevice8_GetDeviceData(d, sizeof *data, data, &n, 0) == DI_BUFFEROVERFLOW && n == 4);
    n = 8;
    CHECK(IDirectInputDevice8_GetDeviceData(d, sizeof *data, data, &n, 0) == DI_OK && n == 0);
    CHECK(IDirectInputDevice8_Unacquire(d) == DI_OK && IDirectInputDevice8_Unacquire(d) == DI_NOEFFECT);
    DIDEVICEOBJECTINSTANCEW object = {sizeof object};
    CHECK(IDirectInputDevice8_GetObjectInfo(d, &object, DIK_F, DIPH_BYOFFSET) == DI_OK && !wcscmp(object.tszName, L"F"));
    int objects = 0;
    CHECK(IDirectInputDevice8_EnumObjects(d, on_object, &objects, DIDFT_ALL) == DI_OK && objects > 80);
    IDirectInputDevice8_Release(d);
}

static void the_mouse(IDirectInput8W *input, HWND w) {
    IDirectInputDevice8W *d;
    DIMOUSESTATE2 s;
    CHECK(IDirectInput8_CreateDevice(input, &GUID_SysMouse, &d, NULL) == DI_OK);
    DIDEVCAPS caps = {sizeof caps};
    CHECK(IDirectInputDevice8_GetCapabilities(d, &caps) == DI_OK && caps.dwAxes == 3 && caps.dwButtons == 5);
    CHECK(IDirectInputDevice8_SetDataFormat(d, &c_dfDIMouse2) == DI_OK);
    CHECK(IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_BACKGROUND | DISCL_NONEXCLUSIVE) == DI_OK);
    CHECK(IDirectInputDevice8_Acquire(d) == DI_OK);
    mouse(MOUSEEVENTF_MOVE, 5, -3, 0), mouse(MOUSEEVENTF_MOVE, 2, 0, 0);
    mouse(MOUSEEVENTF_LEFTDOWN, 0, 0, 0), mouse(MOUSEEVENTF_WHEEL, 0, 0, -WHEEL_DELTA);
    CHECK(IDirectInputDevice8_GetDeviceState(d, sizeof s, &s) == DI_OK && s.lX == 7 && s.lY == -3 && s.lZ == -WHEEL_DELTA);
    CHECK(s.rgbButtons[0] == 0x80 && !s.rgbButtons[1]);
    mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0);
    CHECK(IDirectInputDevice8_GetDeviceState(d, sizeof s, &s) == DI_OK && !s.lX && !s.lY && !s.lZ && !s.rgbButtons[0]);
    DWORD n = 1;
    CHECK(IDirectInputDevice8_GetDeviceData(d, sizeof(DIDEVICEOBJECTDATA), NULL, &n, 0) == DIERR_NOTBUFFERED);
    IDirectInputDevice8_Release(d);
}

int main(void) {
    WNDCLASSW c = {.lpfnWndProc = DefWindowProcW, .lpszClassName = L"input"};
    CHECK(RegisterClassW(&c));
    HWND w = CreateWindowExW(0, L"input", L"input", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 300, 200, NULL, NULL, NULL, NULL);
    SetForegroundWindow(w);
    IDirectInput8W *input;
    CHECK(DirectInput8Create(GetModuleHandleW(NULL), DIRECTINPUT_VERSION, &IID_IDirectInput8W, (void **)&input, NULL) == DI_OK);
    int seen = 0;
    CHECK(IDirectInput8_EnumDevices(input, DI8DEVCLASS_ALL, on_device, &seen, DIEDFL_ATTACHEDONLY) == DI_OK && seen == 11);
    seen = 0;
    CHECK(IDirectInput8_EnumDevices(input, DI8DEVCLASS_GAMECTRL, on_device, &seen, 0) == DI_OK && !seen);
    keyboard(input, w);
    the_mouse(input, w);
    IDirectInput8_Release(input);
    puts("done");
    return failures ? 1 : 42;
}
