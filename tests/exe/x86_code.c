#include <windows.h>
static volatile LONG n, stop; static CRITICAL_SECTION s;
static void say(const char*s){DWORD n;WriteFile(GetStdHandle(STD_OUTPUT_HANDLE),s,lstrlenA(s),&n,0);}
static DWORD WINAPI busy(void*p){ while(!stop){EnterCriticalSection(&s);n++;LeaveCriticalSection(&s);GetCurrentThreadId();} return 0;}
void start(void){ InitializeCriticalSection(&s); HANDLE b[2]; for(int i=0;i<2;i++) b[i]=CreateThread(0,0,busy,0,0,0); say("busy\n");
 for(int i=0;i<3000;i++){ unsigned char*p=VirtualAlloc(0,0x3000,MEM_COMMIT|MEM_RESERVE,PAGE_EXECUTE_READWRITE); p[0]=0xb8;*(int*)(p+1)=i;p[5]=0xc3; if(((int(*)(void))p)()!=i)say("bad\n"); p[1]^=1; if(((int(*)(void))p)()!=(i^1))say("bad2\n"); VirtualFree(p,0,MEM_RELEASE);}
 say("made\n"); stop=1; WaitForMultipleObjects(2,b,1,-1); say("done\n"); ExitProcess(42);}
