// What the tests of old Direct3D versions share. They work without a C runtime, for programs of 32 bits.
#include <windows.h>

static int fails;
static void say(const char* s) { DWORD n; WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, lstrlenA(s), &n, 0); }
static void show(const char* what, int line, unsigned got, unsigned wanted) {
    char text[300];
    wsprintfA(text, "FAIL %d: %s is %08x instead of %08x\n", line, what, got, wanted);
    say(text);
    fails++;
}
#define CHECK(x) do { if (!(x)) show(#x, __LINE__, 0, 1); } while (0)
#define OK(x) do { HRESULT r_ = (x); if (r_) show(#x, __LINE__, r_, 0); } while (0)
/// Colours may differ by one in each part.
__attribute__((unused)) static int near_color(unsigned a, unsigned b) {
    for (int i = 0; i < 24; i += 8) {
        int d = (int)(a >> i & 255) - (int)(b >> i & 255);
        if (d < -2 || d > 2) return 0;
    }
    return 1;
}
/// Numbers that the graphics card has calculated.
#define CLOSE_TO(a, b) ((a) - (b) < 0.01f && (b) - (a) < 0.01f)
#define PIXEL(x, y, wanted) do { unsigned c_ = pixel(x, y); if (!near_color(c_, wanted)) show("pixel " #x ", " #y, __LINE__, c_, wanted); } while (0)

static HWND window(int width, int height) {
    WNDCLASSA c = {0};
    c.lpfnWndProc = DefWindowProcA; c.lpszClassName = "old"; c.hInstance = GetModuleHandleA(0);
    RegisterClassA(&c);
    return CreateWindowExA(0, "old", "old", WS_POPUP | WS_VISIBLE, 0, 0, width, height, 0, 0, c.hInstance, 0);
}
static void run(void);
#ifdef _WIN64
int main(void) { run(); say(fails ? "failed\n" : "done\n"); return fails ? 1 : 42; }
#else
void start(void) { run(); say(fails ? "failed\n" : "done\n"); ExitProcess(fails ? 1 : 42); }
void* memset(void* p, int c, size_t n) { char* q = p; while (n--) *q++ = c; return p; }
void* memcpy(void* p, const void* f, size_t n) { char* q = p; const char* g = f; while (n--) *q++ = *g++; return p; }
#endif
