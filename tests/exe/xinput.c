// XInput with a controller that the test describes in a file.
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))

typedef struct {
    WORD buttons;
    BYTE left_trigger, right_trigger;
    SHORT left_x, left_y, right_x, right_y;
} Gamepad;
typedef struct { DWORD packet; Gamepad gamepad; } State;
typedef struct { WORD left, right; } Vibration;
typedef struct { BYTE kind, subtype; WORD flags; Gamepad gamepad; Vibration vibration; } Capabilities;
typedef struct { BYTE kind, level; } Battery;
typedef struct { WORD key, unicode; DWORD flags; BYTE user, hid; WORD reserved; } Keystroke;

#define CONNECTED 1167
#define BAD_ARGUMENTS 160
#define EMPTY 4306
#define DOWN 1
#define UP 2

static const char *path;
/// What the controller reports. An empty file means that no controller is connected.
static void reports(const char *text) {
    FILE *f = fopen(path, "wb");
    if (text[0]) fwrite(text, 1, strlen(text), f);
    fclose(f);
}
static void takes(Keystroke *keys, int n, WORD key, DWORD flags) {
    int found = 0;
    for (int i = 0; i < n; i++) found += keys[i].key == key && keys[i].flags == flags;
    if (!found) printf("%s: no keystroke of %#x with the flags %lu\n", __func__, key, (unsigned long)flags);
    failures += !found;
}

int main(int argc, char **argv) {
    path = argv[1];
    CHECK(sizeof(Gamepad) == 12 && sizeof(State) == 16 && sizeof(Capabilities) == 20 && sizeof(Keystroke) == 12);
    HMODULE lib = LoadLibraryA("xinput1_4.dll");
    CHECK(lib != NULL);
    DWORD (*get_state)(DWORD, State *) = (void *)GetProcAddress(lib, "XInputGetState");
    DWORD (*get_state_ex)(DWORD, State *) = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(100));
    DWORD (*set_state)(DWORD, Vibration *) = (void *)GetProcAddress(lib, "XInputSetState");
    DWORD (*capabilities)(DWORD, DWORD, Capabilities *) = (void *)GetProcAddress(lib, "XInputGetCapabilities");
    DWORD (*battery)(DWORD, BYTE, Battery *) = (void *)GetProcAddress(lib, "XInputGetBatteryInformation");
    DWORD (*keystroke)(DWORD, DWORD, Keystroke *) = (void *)GetProcAddress(lib, "XInputGetKeystroke");
    void (*enable)(BOOL) = (void *)GetProcAddress(lib, "XInputEnable");
    CHECK(get_state && get_state_ex && set_state && capabilities && battery && keystroke && enable);

    reports("");
    State state = {0};
    Capabilities caps = {0};
    Vibration vibration = {0};
    Battery charge = {0};
    Keystroke key = {0};

    // Nothing is connected yet.
    CHECK(get_state(0, &state) == CONNECTED);
    CHECK(get_state(1, &state) == CONNECTED);
    CHECK(get_state(4, &state) == BAD_ARGUMENTS);
    CHECK(set_state(0, &vibration) == CONNECTED);
    CHECK(capabilities(0, 0, &caps) == CONNECTED);
    CHECK(battery(0, 0, &charge) == CONNECTED);
    CHECK(keystroke(0, 0, &key) == CONNECTED);
    CHECK(keystroke(0xff, 0, &key) == EMPTY);

    // A full stick to the right and down, a trigger and the A button.
    reports("lx=1,ly=-1,lt=1,held=0x1000");
    CHECK(get_state(0, &state) == 0);
    CHECK(state.gamepad.buttons == 0x1000);
    CHECK(state.gamepad.left_trigger == 255 && state.gamepad.right_trigger == 0);
    CHECK(state.gamepad.left_x == 32767 && state.gamepad.left_y == -32768);
    CHECK(state.gamepad.right_x == 0 && state.gamepad.right_y == 0);
    DWORD first = state.packet;
    CHECK(get_state(0, &state) == 0 && state.packet == first);
    // Only one controller is connected.
    CHECK(get_state(1, &state) == CONNECTED);
    // Nothing changed since the controller appeared, so there is no keystroke.
    CHECK(keystroke(0, 0, &key) == EMPTY);

    CHECK(capabilities(0, 0, &caps) == 0);
    CHECK(caps.kind == 1 && caps.subtype == 1 && caps.flags == 0);
    CHECK(caps.gamepad.buttons == 0xF3FF && caps.gamepad.left_trigger == 0xFF && caps.gamepad.right_trigger == 0xFF);
    CHECK(caps.gamepad.left_x == -64 && caps.gamepad.left_y == -64 && caps.gamepad.right_x == -64);
    CHECK(caps.vibration.left == 0 && caps.vibration.right == 0);
    CHECK(capabilities(4, 0, &caps) == BAD_ARGUMENTS);

    CHECK(battery(0, 0, &charge) == 0 && charge.kind == 1 && charge.level == 3);
    CHECK(battery(0, 7, &charge) == BAD_ARGUMENTS);
    CHECK(battery(4, 0, &charge) == BAD_ARGUMENTS);

    // Vibration needs no controller that can do it, and succeeds anyway.
    vibration.left = 30000;
    vibration.right = 0;
    CHECK(set_state(0, &vibration) == 0);
    CHECK(set_state(4, &vibration) == BAD_ARGUMENTS);
    vibration.left = vibration.right = 0;
    CHECK(set_state(0, &vibration) == 0);

    // Releasing A and pressing B makes keystrokes, and a new packet number. The stick comes back
    // to the middle and the trigger goes out, which are keystrokes of their own.
    reports("held=0x2000");
    CHECK(get_state(0, &state) == 0 && state.gamepad.buttons == 0x2000 && state.packet != first);
    Keystroke keys[4];
    int n = 0;
    while (n < 4 && keystroke(0, 0, &keys[n]) == 0) n++;
    CHECK(n == 4);
    if (n == 4) {
        CHECK(keys[0].key == 0x5800 && keys[0].flags == UP && keys[0].user == 0);
        CHECK(keys[1].key == 0x5801 && keys[1].flags == DOWN && keys[1].user == 0);
        takes(keys, n, 0x5806, UP);
        takes(keys, n, 0x5816, UP);
    }
    CHECK(keystroke(0, 0, &key) == EMPTY);

    // A trigger past its threshold, and back. The button stays held.
    reports("held=0x2000,lt=0.5");
    CHECK(get_state(0, &state) == 0 && state.gamepad.left_trigger == 128);
    CHECK(keystroke(0, 0, &key) == 0 && key.key == 0x5806 && key.flags == DOWN);
    CHECK(keystroke(0, 0, &key) == EMPTY);
    reports("held=0x2000,lt=0");
    CHECK(get_state(0, &state) == 0 && state.gamepad.left_trigger == 0);
    CHECK(keystroke(0, 0, &key) == 0 && key.key == 0x5806 && key.flags == UP);
    CHECK(keystroke(0, 0, &key) == EMPTY);

    // The guide button is there only for the old number 100. It comes before the others in the
    // order of keystrokes, then A goes down and B goes up.
    reports("held=0x1400");
    CHECK(get_state(0, &state) == 0 && state.gamepad.buttons == 0x1000);
    DWORD packet = state.packet;
    CHECK(get_state_ex(0, &state) == 0 && state.gamepad.buttons == 0x1400 && state.packet == packet);
    n = 0;
    while (n < 4 && keystroke(0, 0, &keys[n]) == 0) n++;
    CHECK(n == 3);
    if (n == 3) {
        CHECK(keys[0].key == 0x5820 && keys[0].flags == DOWN);
        takes(keys, n, 0x5800, DOWN);
        takes(keys, n, 0x5801, UP);
    }
    CHECK(keystroke(0, 0, &key) == EMPTY);

    // Keystrokes of any controller report which one it was.
    reports("held=0x1000");
    CHECK(get_state(0, &state) == 0 && state.gamepad.buttons == 0x1000);
    CHECK(keystroke(0xff, 0, &key) == 0);
    CHECK(key.key == 0x5820 && key.flags == UP && key.user == 0);
    CHECK(keystroke(0xff, 0, &key) == EMPTY);
    CHECK(keystroke(0, 1, &key) == BAD_ARGUMENTS);

    // A disabled controller is neutral and quiet, but still there.
    enable(FALSE);
    memset(&state, 0xff, sizeof state);
    CHECK(get_state(0, &state) == 0 && state.packet == 0 && state.gamepad.buttons == 0);
    CHECK(get_state_ex(0, &state) == 0 && state.gamepad.buttons == 0);
    CHECK(keystroke(0, 0, &key) == EMPTY);
    CHECK(keystroke(0xff, 0, &key) == EMPTY);
    CHECK(capabilities(0, 0, &caps) == 0 && caps.kind == 1);
    enable(TRUE);
    CHECK(get_state_ex(0, &state) == 0 && state.gamepad.buttons == 0x1000);

    // A controller that goes away is gone, also in the middle of work.
    reports("");
    CHECK(get_state(0, &state) == CONNECTED);
    CHECK(get_state_ex(0, &state) == CONNECTED);
    CHECK(set_state(0, &vibration) == CONNECTED);
    CHECK(capabilities(0, 0, &caps) == CONNECTED);
    CHECK(battery(0, 0, &charge) == CONNECTED);
    CHECK(keystroke(0, 0, &key) == CONNECTED);

    printf(failures ? "failed %d\n" : "done\n", failures);
    return failures ? 1 : 42;
}
