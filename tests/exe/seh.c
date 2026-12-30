// Structured exception handling. Built with clang, since gcc has no __try.
// Clang only guards calls, so everything that faults is in a function of its own.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))
#define NOINLINE __attribute__((noinline))

static char trace[64];
static NOINLINE void note(char c) {
    size_t n = strlen(trace);
    trace[n] = c;
    trace[n + 1] = 0;
}

static NOINLINE int load(volatile int *p) { return *p; }
static NOINLINE void store(volatile int *p) { *p = 1; }
static volatile int quotient, zero;
static NOINLINE void divide(int a, int b) { quotient = a / b; }
static NOINLINE int touch(volatile char *p) { return *p = 1; }
static NOINLINE void breakpoint(void) { __asm__ volatile("int3"); }
static NOINLINE void illegal(void) { __asm__ volatile("ud2"); }
static NOINLINE void call(void (*f)(void)) {
    f();
    note('!');
}
static NOINLINE void raise_code(DWORD code) {
    ULONG_PTR info[2] = {7, 8};
    RaiseException(code, 0, 2, info);
    note('r'); // only reached if the exception is continued
}

static EXCEPTION_RECORD seen;
static int keep(EXCEPTION_POINTERS *p, int answer) {
    seen = *p->ExceptionRecord;
    return answer;
}

#define CATCH(statement, expected)                                                    \
    do {                                                                              \
        DWORD code = 0;                                                               \
        __try {                                                                       \
            statement;                                                                \
        } __except (keep(GetExceptionInformation(), EXCEPTION_EXECUTE_HANDLER)) {     \
            code = GetExceptionCode();                                                \
        }                                                                             \
        CHECK(code == (expected));                                                    \
    } while (0)

static NOINLINE void faults(void) {
    CATCH(load(NULL), EXCEPTION_ACCESS_VIOLATION);
    CHECK(seen.ExceptionInformation[0] == 0 && seen.ExceptionInformation[1] == 0);
    CATCH(store((int *)0x1234), EXCEPTION_ACCESS_VIOLATION);
    CHECK(seen.ExceptionInformation[0] == 1 && seen.ExceptionInformation[1] == 0x1234);
    CATCH(divide(100, zero), EXCEPTION_INT_DIVIDE_BY_ZERO);
    CATCH(call(NULL), EXCEPTION_ACCESS_VIOLATION);
    CATCH(breakpoint(), EXCEPTION_BREAKPOINT);
    CATCH(illegal(), EXCEPTION_ILLEGAL_INSTRUCTION);
    CATCH(raise_code(0xe0001234), 0xe0001234);
    CHECK(seen.NumberParameters == 2 && seen.ExceptionInformation[1] == 8);
}

static NOINLINE void cleans_up(int depth) {
    __try {
        if (depth == 0) load(NULL);
        cleans_up(depth - 1);
    } __finally {
        note(AbnormalTermination() ? 'a' + depth : '?');
    }
}
static NOINLINE void raises_in_finally(void) {
    __try {
        raise_code(0xe0000001);
    } __finally {
        note('1');
        raise_code(0xe0000002);
    }
}
static NOINLINE void order(void) {
    trace[0] = 0;
    CATCH(cleans_up(3), EXCEPTION_ACCESS_VIOLATION);
    CHECK(!strcmp(trace, "abcd"));

    trace[0] = 0;
    __try {
        __try {
            note('x');
        } __finally {
            note(AbnormalTermination() ? '?' : 'y');
        }
        __try {
            load(NULL);
        } __except (GetExceptionCode() == 1 ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH) {
            note('?');
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        note('z');
    }
    CHECK(!strcmp(trace, "xyz"));

    // The second exception replaces the first, and the __finally block does not run again.
    trace[0] = 0;
    CATCH(raises_in_finally(), 0xe0000002);
    CHECK(!strcmp(trace, "1"));
}

// Memory that is only committed when it is touched.
static char *lazy;
static int commit(EXCEPTION_POINTERS *p) {
    char *at = (char *)p->ExceptionRecord->ExceptionInformation[1];
    if (at < lazy || at >= lazy + 0x100000) return EXCEPTION_CONTINUE_SEARCH;
    return VirtualAlloc(at, 1, MEM_COMMIT, PAGE_READWRITE) ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}
static NOINLINE void continues(void) {
    lazy = VirtualAlloc(NULL, 0x100000, MEM_RESERVE, PAGE_NOACCESS);
    long sum = 0;
    double keep_me = 1.5; // must survive in its register
    __try {
        for (int i = 0; i < 0x100000; i += 0x800) {
            sum += touch(lazy + i);
            keep_me += 1;
        }
    } __except (commit(GetExceptionInformation())) {
        CHECK(0);
    }
    CHECK(sum == 512 && keep_me == 513.5);

    trace[0] = 0;
    __try {
        raise_code(0xe0000003);
    } __except (EXCEPTION_CONTINUE_EXECUTION) {
        CHECK(0);
    }
    CHECK(!strcmp(trace, "r"));
}

static LONG CALLBACK first_of_all(EXCEPTION_POINTERS *p) {
    note('v');
    if (p->ExceptionRecord->ExceptionCode == EXCEPTION_BREAKPOINT) {
        BYTE *at = p->ExceptionRecord->ExceptionAddress;
        CHECK((DWORD64)at == p->ContextRecord->Rip && *at == 0xcc);
        CHECK(p->ExceptionRecord->ExceptionFlags == 0);
    }
    return p->ExceptionRecord->ExceptionCode == 0xe0000004 ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}
static NOINLINE void vectored(void) {
    void *h = AddVectoredExceptionHandler(1, first_of_all);
    trace[0] = 0;
    raise_code(0xe0000004);
    CATCH(raise_code(0xe0000005), 0xe0000005);
    CHECK(!strcmp(trace, "vrv"));
    // A vectored handler that declines a breakpoint must leave it for the frame handler.
    CATCH(breakpoint(), EXCEPTION_BREAKPOINT);
    CHECK(!strcmp(trace, "vrvv") && *(BYTE *)seen.ExceptionAddress == 0xcc);
    CHECK(RemoveVectoredExceptionHandler(h) && !RemoveVectoredExceptionHandler(h));
    CATCH(raise_code(0xe0000005), 0xe0000005);
    CHECK(!strcmp(trace, "vrvv"));
}

static int filter_faults(void) {
    CATCH(load(NULL), EXCEPTION_ACCESS_VIOLATION);
    note('f');
    return EXCEPTION_EXECUTE_HANDLER;
}
static NOINLINE void nested(void) {
    trace[0] = 0;
    __try {
        raise_code(0xe0000006);
    } __except (filter_faults()) {
        note('h');
    }
    CHECK(!strcmp(trace, "fh"));
}

static DWORD WINAPI on_thread(void *arg) {
    int caught = 0;
    for (int i = 0; i < 300; i++) {
        __try {
            i % 2 ? load(arg) : raise_code(0xe0000007);
        } __except (EXCEPTION_EXECUTE_HANDLER) {
            caught++;
        }
    }
    return caught;
}
static void threads(void) {
    HANDLE h[8];
    for (int i = 0; i < 8; i++) h[i] = CreateThread(NULL, 0, on_thread, NULL, 0, NULL);
    for (int i = 0; i < 8; i++) {
        DWORD code = 0;
        WaitForSingleObject(h[i], INFINITE);
        CHECK(GetExitCodeThread(h[i], &code) && code == 300);
        CloseHandle(h[i]);
    }
}

static LONG WINAPI last_resort(EXCEPTION_POINTERS *p) {
    printf("filter %lx\n", p->ExceptionRecord->ExceptionCode);
    fflush(stdout);
    return EXCEPTION_EXECUTE_HANDLER;
}
static NOINLINE int recurse(volatile char *p) {
    volatile char big[4096];
    big[0] = p ? p[0] + 1 : 0;
    return big[0] == 100 && !p ? 0 : recurse(big) + big[0];
}

// Discard every frame before jumping to an invalid address. There is no return address to read.
static NOINLINE void empty_stack(void) {
    __asm__ volatile("movq %%gs:0x30, %%rax\n\t"
                     "movq 8(%%rax), %%rsp\n\t"
                     "xor %%eax, %%eax\n\t"
                     "jmp *%%rax" ::: "rax", "memory");
}

// The way in which Visual C++ runs catch blocks.
static CONTEXT place;
static DWORD64 CALLBACK block(EXCEPTION_RECORD *r) {
    note('c');
    if (r->ExceptionInformation[1]) raise_code(0xe0000009);
    return place.Rip;
}
static NOINLINE void consolidates(ULONG_PTR throws) {
    volatile int round = 0;
    RtlCaptureContext(&place);
    if (round++) {
        note('b');
        return;
    }
    EXCEPTION_RECORD r = { .ExceptionCode = 0x80000029, .NumberParameters = 2 };
    r.ExceptionInformation[0] = (ULONG_PTR)block;
    r.ExceptionInformation[1] = throws;
    CONTEXT start = place;
    start.Rip++; // nothing may continue here
    RtlRestoreContext(&start, &r);
}
static NOINLINE void catch_blocks(void) {
    trace[0] = 0;
    consolidates(0);
    CHECK(!strcmp(trace, "cb"));
    trace[0] = 0;
    CATCH(consolidates(1), 0xe0000009);
    CHECK(!strcmp(trace, "c"));
}

// .NET keeps compiled code in views of files.
static NOINLINE void mapped(void) {
    static const BYTE code[] = {
        0x48, 0x83, 0xec, 0x28,             // sub rsp, 0x28
        0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, // mov rax, raise_code
        0xff, 0xd0,                         // call rax
        0x48, 0x83, 0xc4, 0x28, 0xc3,       // add rsp, 0x28; ret
    };
    static const BYTE unwind[] = { 1, 4, 1, 0, 4, 0x42, 0, 0 };
    static const RUNTIME_FUNCTION function = { 0, sizeof code, 64 };
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_EXECUTE_READWRITE, 0, 0x2000, NULL);
    BYTE *view = MapViewOfFile(section, FILE_MAP_WRITE | FILE_MAP_EXECUTE, 0, 0, 0);
    CHECK(view);
    memcpy(view, code, sizeof code);
    void (*target)(DWORD) = raise_code;
    memcpy(view + 6, &target, 8);
    memcpy(view + 64, unwind, sizeof unwind);
    MEMORY_BASIC_INFORMATION info;
    CHECK(VirtualQuery(view + 0x1000, &info, sizeof info) && info.AllocationBase == view && info.Type == MEM_MAPPED);
    CHECK(RtlAddFunctionTable((PRUNTIME_FUNCTION)&function, 1, (DWORD64)view));
    CATCH(((void (*)(DWORD))view)(0xe0000008), 0xe0000008);
    CHECK(RtlDeleteFunctionTable((PRUNTIME_FUNCTION)&function));
    CHECK(UnmapViewOfFile(view) && CloseHandle(section));
}

static RUNTIME_FUNCTION generated = { 0, 32, 64 };
static int lookups;
static PRUNTIME_FUNCTION CALLBACK lookup(DWORD64 pc, PVOID context) {
    lookups++;
    return pc == 0x12340008 && context == &generated ? &generated : NULL;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        if (!strcmp(argv[1], "empty")) empty_stack();
        if (!strcmp(argv[1], "empty-filter")) {
            SetUnhandledExceptionFilter(last_resort);
            empty_stack();
        }
        if (!strcmp(argv[1], "overflow")) return recurse(NULL);
        if (!strcmp(argv[1], "breakpoint")) {
            SetUnhandledExceptionFilter(last_resort);
            breakpoint();
            return 0;
        }
        if (!strcmp(argv[1], "filter")) SetUnhandledExceptionFilter(last_resort);
        load((int *)0x10);
        return 0;
    }
    DWORD64 base;
    void *dispatcher = (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "KiUserExceptionDispatcher");
    MEMORY_BASIC_INFORMATION page;
    CHECK(dispatcher && VirtualQuery(dispatcher, &page, sizeof page) && page.Protect == PAGE_EXECUTE_READ);
    PVOID (WINAPI *entry)(HANDLE, DWORD64) =
        (void *)GetProcAddress(LoadLibraryW(L"dbghelp.dll"), "SymFunctionTableAccess64");
    CHECK(entry);
    if (entry) {
        DWORD64 pc = (DWORD64)main;
        PRUNTIME_FUNCTION known = RtlLookupFunctionEntry(pc, &base, NULL);
        CHECK(known && entry(GetCurrentProcess(), pc) == known);
        CHECK(!entry(NULL, pc) && GetLastError() == ERROR_INVALID_HANDLE);
    }
    CHECK(RtlInstallFunctionTableCallback(0x12340003, 0x12340000, 32, lookup, &generated, NULL));
    CHECK(RtlLookupFunctionEntry(0x12340008, &base, NULL) == &generated && base == 0x12340000);
    CHECK(!RtlLookupFunctionEntry(0x12340020, &base, NULL) && lookups == 1);
    if (entry) CHECK(entry(GetCurrentProcess(), 0x12340008) == &generated);
    CHECK(RtlDeleteFunctionTable((PRUNTIME_FUNCTION)0x12340003));
    if (entry) CHECK(!entry(GetCurrentProcess(), 0x12340008));
    CHECK(!RtlLookupFunctionEntry(0x12340008, &base, NULL));
    for (int i = 0; i < 100; i++) {
        faults();
        order();
        continues();
        vectored();
        nested();
        catch_blocks();
    }
    mapped();
    threads();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
