// An ordinary C program: main(), stdio, heap. Every check compares with known Windows behavior.
#include <errno.h>
#include <setjmp.h>
#include <limits.h>
#include <math.h>
#include <mbstring.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>
#include <windows.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))
#define PRINTS(expected, ...) do { \
    char b_[200]; int n_ = snprintf(b_, sizeof b_, __VA_ARGS__); \
    if (n_ != (int)strlen(expected) || strcmp(b_, expected)) \
        failures++, printf("FAIL line %d: got [%s] want [%s]\n", __LINE__, b_, expected); } while (0)

static int by_value(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
extern int __cdecl _dpcomp(double, double);
static int always_less(const void *a, const void *b) { (void)a; (void)b; return -1; }
static jmp_buf target;
static void jumps(int n) { if (n) jumps(n - 1); else longjmp(target, 3); }
static void bye(void) { puts("atexit ran"); }

// The headers of mingw lack these.
static int print_p(char *out, const char *format, ...) {
    int (*print)(unsigned long long, char *, size_t, const char *, void *, va_list) =
        (void *)GetProcAddress(GetModuleHandleA("ucrtbase.dll"), "__stdio_common_vsprintf_p");
    va_list args;
    va_start(args, format);
    int len = print ? print(0, out, 200, format, NULL, args) : -9;
    va_end(args);
    return len;
}

int main(int argc, char **argv) {
    char buf[64];
    wchar_t wide[64];
    int a, b;
    char *end;

    PRINTS("-42|+7|  5|005|5  ", "%d|%+d|%3d|%03d|%-3d", -42, 7, 5, 5, 5);
    PRINTS("ff|0XFF|010|0|", "%x|%#X|%#o|%#x|%.0d", 255, 255, 8, 0, 0);
    PRINTS("-1|9223372036854775807|65535|-1", "%ld|%lld|%hu|%hhd", -1L, LLONG_MAX, 65535, 255);
    PRINTS("1.500000|1.50|-0002.5|1e+10|1.500000e-07", "%f|%.2f|%07.1f|%g|%e", 1.5, 1.5, -2.5, 1e10, 1.5e-7);
    PRINTS("0x1.0000000000000p+0|inf|-INF", "%a|%f|%F", 1.0, INFINITY, -INFINITY);
    PRINTS("2|0.12|0|2.5e+01|100|0x2p+0", "%.0f|%.2f|%.0f|%.1e|%.3g|%.0a", 2.5, 0.125, 0.5, 25.0, 100.5, 1.5); // mingw asks for standard rounding
    PRINTS("  abc|ab|x|(null)|wide", "%5s|%.2s|%c|%s|%ls", "abc", "abc", 'x', (char *)NULL, L"wide");
    PRINTS("0000000000001234|100%", "%p|%d%%", (void *)0x1234, 100);
    PRINTS("   7|7   |1.50", "%*d|%-*d|%.*f", 4, 7, 4, 7, 2, 1.5);
    CHECK(print_p(buf, "%2$s %1$d %2$.1s|%3$*1$.1f|", 5, "ab", 2.5) == 13 && !strcmp(buf, "ab 5 a|  2.5|"));
    CHECK(print_p(buf, "%d %s%%", 5, "ab") == 5 && !strcmp(buf, "5 ab%"));
    CHECK(snprintf(buf, 4, "abcdef") == 6 && !strcmp(buf, "abc"));
    CHECK(swprintf(wide, 64, L"%d %ls %hs", 5, L"w", "n") == 5 && !wcscmp(wide, L"5 w n"));

    CHECK(sscanf("12 -0x1f abc 2.5", "%d %i %3s %*f", &a, &b, buf) == 3 && a == 12 && b == -31 && !strcmp(buf, "abc"));
    double d; float f; char c;
    CHECK(sscanf("1.5e2,0.25;z", "%lf,%f;%c", &d, &f, &c) == 3 && d == 150 && f == 0.25f && c == 'z');
    CHECK(sscanf("key=value", "%[^=]=%n", buf, &a) == 1 && a == 4 && !strcmp(buf, "key"));
    CHECK(sscanf("", "%d", &a) == EOF && sscanf("x", "%d", &a) == 0);

    CHECK(sizeof(long) == 4 && strtol("99999999999", &end, 10) == LONG_MAX && errno == ERANGE && *end == 0);
    CHECK(strtoul("-1", NULL, 10) == ULONG_MAX && atoi("42abc") == 42 && atof("1.25") == 1.25);

    int v[] = {5, 3, 9, 1, 7}, key = 7;
    qsort(v, 5, sizeof *v, by_value);
    CHECK(v[0] == 1 && v[1] == 3 && v[2] == 5 && v[3] == 7 && v[4] == 9);
    CHECK(bsearch(&key, v, 5, sizeof *v, by_value) == &v[3]);
    qsort(v, 5, sizeof *v, always_less); // must not crash
    srand(1);
    CHECK(rand() == 41 && rand() == 18467); // the well-known Windows sequence

    volatile int before = 11;
    int jumped = setjmp(target);
    if (!jumped) before = 12, jumps(5);
    CHECK(jumped == 3 && before == 12);

    char *p = malloc(4);
    strcpy(p, "abc");
    p = realloc(p, 100000);
    CHECK(!strcmp(p, "abc"));
    free(p);
    CHECK(fabs(pow(2, 0.5) - sqrt(2)) < 1e-15 && sinf(0) == 0);
    CHECK(_dpcomp(1.0, 1.0) == 2 && _dpcomp(1.0, 2.0) == 1 && _dpcomp(2.0, 1.0) == 4);
    CHECK(_dpcomp(NAN, 1.0) == 0 && _dpcomp(1.0, NAN) == 0);
    HMODULE runtime = GetModuleHandleA("ucrtbase.dll");
    if (!runtime) runtime = LoadLibraryA("ucrtbase.dll");
    double (*make_nan)(const char *) = (void *)GetProcAddress(runtime, "nan");
    float (*make_nanf)(const char *) = (void *)GetProcAddress(runtime, "nanf");
    CHECK(make_nan && make_nanf && isnan(make_nan("")) && isnan(make_nanf("1")));

    unsigned char text[] = "abc,def";
    CHECK(_mbschr(text, 'b') == text + 1 && _mbschr(text, 'z') == NULL);
    CHECK(_mbschr(text, 0) == text + 7 && !_mbspbrk(text, (const unsigned char *)""));
    CHECK(_mbspbrk(text, (const unsigned char *)",;") == text + 3);
    CHECK(_mbsnbcmp((const unsigned char *)"abc", (const unsigned char *)"abd", 3) < 0);
    CHECK(_mbsnbcmp((const unsigned char *)"abc", (const unsigned char *)"abc", 8) == 0);
    unsigned char copied[6];
    memset(copied, 'X', sizeof copied);
    CHECK(_mbsnbcpy(copied, (const unsigned char *)"ab", 5) == copied);
    CHECK(copied[0] == 'a' && copied[1] == 'b' && copied[2] == 0 && copied[4] == 0);
    CHECK(_mbsnbcpy(copied, text, 5) == copied && !memcmp(copied, text, 5) && copied[5] == 'X');
    CHECK(!_mbsnbcmp(text, copied, 0) && !_mbsnbcmp(text, copied, 5));
    char **messages = __sys_errlist();
    CHECK(messages && *__sys_nerr() == 43 && messages[2] && strstr(messages[2], "No such file"));

    FILE *file = fopen("crt-test.txt", "wb");
    CHECK(file && fprintf(file, "line %d\n77 rest", 1) == 14 && !fclose(file));
    file = fopen("crt-test.txt", "rb");
    CHECK(fgets(buf, sizeof buf, file) && !strcmp(buf, "line 1\n"));
    CHECK(fscanf(file, "%d", &a) == 1 && a == 77 && fgetc(file) == ' ');
    CHECK(!fseek(file, -4, SEEK_END) && fread(buf, 1, 9, file) == 4 && feof(file) && ftell(file) == 14);
    CHECK(!fclose(file) && !remove("crt-test.txt"));
    CHECK(!fopen("crt-test.txt", "r") && errno == ENOENT && !strcmp(strerror(errno), "No such file or directory"));
    CHECK(!strcmp(strerror(0), "No error"));

    // Text files hold CRLF, while the program sees LF.
    file = fopen("crt-text.txt", "w");
    CHECK(fputs("a\nb\n", file) >= 0 && ftell(file) == 6 && !fclose(file));
    file = fopen("crt-text.txt", "rb");
    CHECK(fread(buf, 1, 9, file) == 6 && !memcmp(buf, "a\r\nb\r\n", 6) && !fclose(file));
    file = fopen("crt-text.txt", "r");
    CHECK(fgets(buf, 9, file) && !strcmp(buf, "a\n") && ftell(file) == 3 && fread(buf, 1, 9, file) == 2 && buf[1] == '\n');
    CHECK(!fclose(file) && !remove("crt-text.txt"));

    time_t day = 86400;
    struct tm *tm = gmtime(&day);
    CHECK(tm->tm_year == 70 && tm->tm_mday == 2 && strftime(buf, 64, "%Y-%m-%d", tm) == 10 && !strcmp(buf, "1970-01-02"));
    struct { struct tm tm; int guard; } local = {*localtime(&day), 1234};
    CHECK(mktime(&local.tm) == day && local.guard == 1234);
    CHECK(getenv("SUTTUNG_TEST") && !strcmp(getenv("suttung_test"), "yes"));
    // The variables of every Windows are there for all ways to ask, and later changes are seen.
    CHECK(getenv("APPDATA") && !strncmp(getenv("APPDATA"), "C:\\", 3));
    int has_folder = 0;
    for (char **e = _environ; *e; e++) has_folder |= !_strnicmp(*e, "APPDATA=C:\\", 11);
    CHECK(has_folder);
    CHECK(!_putenv("SUTTUNG_NEW=1") && getenv("SUTTUNG_NEW") && !strcmp(getenv("SUTTUNG_NEW"), "1"));

    CHECK(scanf("%d %63s", &a, buf) == 2);
    printf("read %d %s, argc=%d argv[1]=%s\n", a, buf, argc, argv[1]);
    atexit(bye);
    return failures ? 1 : 42;
}
