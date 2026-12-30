// Fibers: switching, their stacks, their own variables, exceptions on them, and how they end.
#include <stdio.h>
#include <windows.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static void *first, *second, *third;
static DWORD fls;
static int steps, ended;

static void WINAPI on_end(void *value) { ended += (int)(INT_PTR)value; }
static LONG WINAPI on_exception(EXCEPTION_POINTERS *e) {
    if (e->ExceptionRecord->ExceptionCode != 0xe0001234) return EXCEPTION_CONTINUE_SEARCH;
    steps += 100;
    return EXCEPTION_CONTINUE_EXECUTION;
}
// Windows code can read the fiber directly or through the TEB.
static void *fiber(void) {
    void *at;
    __asm__ volatile("movq %%gs:0x20,%0" : "=r"(at));
    CHECK(at == ((NT_TIB *)NtCurrentTeb())->FiberData);
    return at;
}
static int is_on_stack(void *at) {
    NT_TIB *tib = (NT_TIB *)NtCurrentTeb();
    return at < tib->StackBase && at >= tib->StackLimit;
}
static void WINAPI count(void *argument) {
    volatile double half = 0.5;
    int here = 0;
    CHECK(argument == &steps && fiber() == second && *(void **)second == argument && is_on_stack(&here));
    CHECK(FlsGetValue(fls) == NULL && FlsSetValue(fls, (void *)7));
    for (;;) {
        here++;
        steps++;
        RaiseException(0xe0001234, 0, 0, NULL);
        SwitchToFiber(first);
        CHECK(FlsGetValue(fls) == (void *)7 && half * 2 == 1.0 && here == steps / 101);
    }
}
static void WINAPI finish(void *argument) { steps = -1; }
static DWORD WINAPI ends_by_fiber(void *argument) {
    void *own = ConvertThreadToFiber(NULL);
    CHECK(own && fiber() == own);
    third = CreateFiber(0, finish, NULL);
    SwitchToFiber(third);
    steps = -2; // never comes here
    return 5;
}

int main(void) {
    int here = 0;
    CHECK(!IsThreadAFiber() && !ConvertFiberToThread() && GetLastError() == ERROR_ALREADY_THREAD);
    first = ConvertThreadToFiber((void *)3);
    CHECK(first && IsThreadAFiber() && fiber() == first && *(void **)first == (void *)3);
    POINT point;
    CHECK(GetCursorPos(&point) && fiber() == first);
    CHECK(!ConvertThreadToFiber(NULL) && GetLastError() == ERROR_ALREADY_FIBER);
    fls = FlsAlloc(on_end);
    CHECK(FlsSetValue(fls, (void *)1));
    AddVectoredExceptionHandler(1, on_exception);
    second = CreateFiber(0x10000, count, &steps);
    for (int i = 1; i <= 3; i++) {
        SwitchToFiber(second);
        CHECK(steps == 101 * i && FlsGetValue(fls) == (void *)1 && fiber() == first && is_on_stack(&here));
    }
    DeleteFiber(second);
    CHECK(ended == 7 && FlsGetValue(fls) == (void *)1);
    CHECK(ConvertFiberToThread() && !IsThreadAFiber());
    first = ConvertThreadToFiber(NULL);
    CHECK(first && fiber() == first && ConvertFiberToThread());

    HANDLE thread = CreateThread(NULL, 0, ends_by_fiber, NULL, 0, NULL);
    DWORD code = 5;
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0 && GetExitCodeThread(thread, &code) && code == 0);
    CHECK(steps == -1);
    return failures ? 1 : 42;
}
