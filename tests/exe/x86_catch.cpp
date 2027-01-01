// Exceptions of Visual C++ in a program of 32 bits, with the handlers of msvcrt.dll.
extern "C" {
__declspec(dllimport) int __cdecl printf(const char*, ...);
__declspec(dllimport) void __stdcall ExitProcess(unsigned);
__declspec(dllimport) double __cdecl floor(double);
int __cdecl _setjmp3(int*, int, ...) __attribute__((returns_twice));
__declspec(noreturn) void __cdecl longjmp(int*, int);
void __cdecl _CIpow();
void __cdecl _ftol();
struct FILE;
__declspec(dllimport) FILE* __cdecl fopen(const char*, const char*);
__declspec(dllimport) int __cdecl fprintf(FILE*, const char*, ...);
__declspec(dllimport) int __cdecl fscanf(FILE*, const char*, ...);
__declspec(dllimport) int __cdecl fclose(FILE*);
__declspec(dllimport) int __cdecl remove(const char*);
__declspec(dllimport) int __cdecl __getmainargs(int*, char***, char***, int, int*);
extern __declspec(dllimport) char** __argv;
int _fltused;
void* type_info_table[2] asm("??_7type_info@@6B@") = {0, 0};
}
void __cdecl operator delete(void*, unsigned) noexcept {}
static int fails, alive;
#define CHECK(x) do { if (!(x)) { fails++; printf("FAIL %d: %s\n", __LINE__, #x); } } while (0)

struct Base { int a = 1; virtual ~Base() {} };
struct Other { int b = 2; virtual ~Other() {} };
struct Both : Base, Other { int c = 3; };
struct Counted {
    int value;
    Counted(int v) : value(v) { alive++; }
    Counted(const Counted& o) : value(o.value) { alive++; }
    ~Counted() { alive--; }
};
__attribute__((noinline)) static void raise(int kind) {
    Counted local(0);
    switch (kind) {
    case 0: throw 42;
    case 1: throw Counted(7);
    case 2: throw Both();
    case 3: { static Both both; throw &both; }
    case 4: throw 1.5f;
    }
}
__attribute__((noinline)) static int caught(int kind) {
    Counted local(1);
    try {
        Counted inner(2);
        raise(kind);
    } catch (int v) { return v; }
    catch (const Counted& c) { return c.value; }
    catch (Other& o) { return 10 + o.b; }
    catch (Other* o) { return 20 + o->b; }
    catch (...) { return 99; }
    return -1;
}
__attribute__((noinline)) static int again() {
    int sum = 0;
    try {
        try { raise(1); }
        catch (Counted c) { sum += c.value; throw; }
    } catch (Counted& c) { sum += c.value * 10; }
    // Another one out of a catch block ends the first.
    try {
        try { raise(1); } catch (Counted&) { throw 5; }
    } catch (int v) { sum += v * 100; }
    for (int i = 0; i < 3; i++) try { raise(0); } catch (int) { sum += 1000; }
    return sum;
}
static int steps;
static int filter(unsigned code) { steps = steps * 10 + 1; return code == 0xc0000005; }
// The compiler must not see what happens here.
static void write_to(int* p) { *(volatile int*)p = 1; }
static void (*volatile writer)(int*) = write_to;
__attribute__((noinline)) static void deep(int* p) {
    __try { writer(p); } __finally { steps = steps * 10 + 2; }
}
__attribute__((noinline)) static int structured() {
    __try { deep(0); }
    __except (filter(_exception_code())) { steps = steps * 10 + 3; return 1; }
    return 0;
}
static int buffer[16];
__attribute__((noinline)) static void jump() { longjmp(buffer, 6); }
static double rounded(double x) { return floor(x); }

extern "C" void start() {
    CHECK(caught(0) == 42); CHECK(caught(1) == 7); CHECK(caught(2) == 12); CHECK(caught(3) == 22); CHECK(caught(4) == 99); CHECK(alive == 0);
    int sum = again(); CHECK(sum == 3577); CHECK(alive == 0);
    CHECK(structured() == 1); CHECK(steps == 123); steps = 0; CHECK(structured() == 1);
    int back = _setjmp3(buffer, 0); if (!back) jump(); CHECK(back == 6);
    CHECK(rounded(2.5) == 2);
    double x = 2, y = 10.5, power = 0; int whole = 0;
    __asm { fld x
            fld y
            call _CIpow
            fstp power
            fld y
            call _ftol
            mov whole, eax }
    CHECK(power > 1448.15 && power < 1448.16); CHECK(whole == 10);
    // Files of macOS have addresses that do not fit here.
    FILE* f = fopen("catch.txt", "w+"); CHECK(f && fprintf(f, "%d %s %.1f", 7, "seven", 1.5) == 11 && !fclose(f));
    char text[20]; double number = 0; f = fopen("catch.txt", "r"); CHECK(f && fscanf(f, "%d %19s %lf", &whole, text, &number) == 3);
    CHECK(whole == 7 && text[4] == 'n' && !text[5] && number == 1.5); fclose(f); remove("catch.txt");
    int count = 0, mode = 0; char **arguments, **variables; __getmainargs(&count, &arguments, &variables, 0, &mode);
    CHECK(count == 1 && arguments[0][0] && !arguments[1] && variables[0] && __argv[0] == arguments[0]);
    printf(fails ? "%d failed\n" : "done\n", fails); ExitProcess(fails ? 1 : 42);
}
