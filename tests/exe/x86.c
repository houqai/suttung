#include <windows.h>
#include <setjmp.h>
static int fails; static char buf[300];
static void say(const char*s){DWORD n;WriteFile(GetStdHandle(STD_OUTPUT_HANDLE),s,lstrlenA(s),&n,0);}
static void num(int n){char t[12];int i=11;unsigned u=n<0?-n:n;t[i]=0;do{t[--i]='0'+u%10;u/=10;}while(u);if(n<0)t[--i]='-';say(t+i);}
#define CHECK(x) do{if(!(x)){fails++;say("FAIL ");num(__LINE__);say(" " #x "\n");}}while(0)
static volatile int order; static DWORD tls; static int own;
static DWORD WINAPI work(void*p){TlsSetValue(tls,p);Sleep(1);CHECK(TlsGetValue(tls)==p);InterlockedIncrement((LONG*)&order);return (DWORD)p*2;}
typedef struct Reg{struct Reg*next;void*handler;void*esp;void*ebp;void*eip;}Reg;
static DWORD code; static DWORD where;
static int __cdecl handler(EXCEPTION_RECORD*r,void*f,CONTEXT*c,void*d){
 if(r->ExceptionFlags&6) return 1;
 code=r->ExceptionCode; where=r->NumberParameters>1?r->ExceptionInformation[1]:0;
 Reg*g=f; c->Eip=(DWORD)g->eip; c->Esp=(DWORD)g->esp; c->Ebp=(DWORD)g->ebp; return 0;}
#define TRY(stmt) do{Reg g; __asm__ volatile("movl $1f,%0\n":"=m"(g.eip)); g.handler=handler;\
 __asm__ volatile("movl %%fs:0,%0\n":"=r"(g.next)); __asm__ volatile("movl %%esp,%0\n movl %%ebp,%1\n":"=m"(g.esp),"=m"(g.ebp));\
 __asm__ volatile("movl %0,%%fs:0"::"r"(&g):"memory"); stmt; __asm__ volatile("1:":::"eax","ebx","ecx","edx","esi","edi","memory");\
 __asm__ volatile("movl %0,%%fs:0"::"r"(g.next):"memory");}while(0)
static LRESULT CALLBACK proc(HWND h,UINT m,WPARAM w,LPARAM l){ if(m==WM_CREATE){CREATESTRUCTA*c=(void*)l; CHECK(c->cx==200&&c->lpCreateParams==(void*)0x1234);order+=100;} if(m==WM_USER) return w+l; return DefWindowProcA(h,m,w,l);}
#include "menus.h"
// A garbage collector wants to see the registers of a thread that stands still, in the program and in our functions.
#define MARK 0x12345678
static volatile int stop, turns; static HANDLE gate;
static void spin(void){while(!stop)turns++;}
static void allocate(void){while(!stop){HeapFree(GetProcessHeap(),0,HeapAlloc(GetProcessHeap(),0,100));turns++;}}
static void sleeps(void){WaitForSingleObject(gate,INFINITE);}
static DWORD WINAPI marked(void*f){__asm__ volatile("movl %1,%%ebx\n notl %%ebx\n call *%0\n xorl %%ebx,%%ebx"::"S"(f),"D"(~MARK):"eax","ebx","ecx","edx","memory");return 5;}
static void test_contexts(void){
 void(*all[])(void)={spin,allocate,sleeps}; gate=CreateEventA(0,TRUE,FALSE,0); CONTEXT c; MEMORY_BASIC_INFORMATION m;
 for(int k=0;k<3;k++){ stop=turns=0; ResetEvent(gate); HANDLE h=CreateThread(0,0,marked,all[k],0,0); while(k<2&&!turns)Sleep(1); Sleep(5);
  for(int i=0;i<50;i++){ c.ContextFlags=CONTEXT_CONTROL|CONTEXT_INTEGER; c.Dr7=77; CHECK(SuspendThread(h)==0); BOOL ok=GetThreadContext(h,&c); CHECK(ok&&c.Dr7==77);
   CHECK(c.Eip>=0x10000&&VirtualQuery((void*)c.Esp,&m,sizeof m)&&m.State==MEM_COMMIT); int found=c.Ebx==MARK||c.Esi==MARK||c.Edi==MARK||c.Ebp==MARK;
   if(ok)for(DWORD*p=(DWORD*)c.Esp,*end=(DWORD*)((char*)m.BaseAddress+m.RegionSize);p<end&&!found;p++)found=*p==MARK; CHECK(found); CHECK(ResumeThread(h)==1); Sleep(0);}
  stop=1; SetEvent(gate); CHECK(WaitForSingleObject(h,5000)==0); CloseHandle(h);}
 c.ContextFlags=CONTEXT_FULL; CHECK(GetThreadContext(GetCurrentThread(),&c)&&(DWORD)&c-c.Esp<0x10000&&c.SegCs&&c.SegDs);}
// Threads go somewhere else, or through a function and back to where they were.
volatile LONG visits; volatile DWORD back_to;
static void leave(void){visits+=100; ExitThread(5);}
__attribute__((naked)) static void visit(void){__asm__("pushal\n pushfl\n lock incl _visits\n popfl\n popal\n jmp *_back_to");}
static DWORD WINAPI waits(void*p){return WaitForSingleObject(gate,INFINITE)==WAIT_OBJECT_0?5:6;}
static DWORD WINAPI times_out(void*p){return WaitForSingleObject(gate,30)==WAIT_TIMEOUT?5:6;}
static void test_changed_contexts(void){
 LPTHREAD_START_ROUTINE all[]={marked,waits,times_out}; CONTEXT c; DWORD code;
 for(int k=0;k<6;k++){ stop=turns=visits=0; ResetEvent(gate); HANDLE h=CreateThread(0,0,all[k/2],spin,0,0); while(k<2&&!turns)Sleep(1); Sleep(5);
  c.ContextFlags=CONTEXT_FULL; CHECK(SuspendThread(h)==0&&GetThreadContext(h,&c)); back_to=c.Eip; c.Eip=(DWORD)(k&1?leave:visit); CHECK(SetThreadContext(h,&c));
  c.Eip=0; CHECK(GetThreadContext(h,&c)&&c.Eip==(DWORD)(k&1?leave:visit)); CHECK(ResumeThread(h)==1); if(k<2)Sleep(5); stop=1; if(k/2==1)SetEvent(gate);
  CHECK(WaitForSingleObject(h,5000)==0&&GetExitCodeThread(h,&code)&&code==5); CHECK(visits==(k&1?100:1)); CloseHandle(h);}
 HANDLE h=CreateThread(0,0,marked,0,CREATE_SUSPENDED,0); CHECK(GetThreadContext(h,&c)&&c.Eax==(DWORD)marked&&c.Ebx==0); c.Eax=(DWORD)waits; SetEvent(gate);
 CHECK(SetThreadContext(h,&c)&&ResumeThread(h)==1&&WaitForSingleObject(h,5000)==0&&GetExitCodeThread(h,&code)&&code==5); CloseHandle(h);}
// Breakpoints of the processor, at a function of the program and at one of the system
static volatile LONG hits;
static LONG WINAPI on_step(EXCEPTION_POINTERS*e){CONTEXT*c=e->ContextRecord; if(e->ExceptionRecord->ExceptionCode!=EXCEPTION_SINGLE_STEP||!(c->Dr6&3))return 0;
 int i=c->Dr6&1?0:1; if(c->Eip!=(i?c->Dr1:c->Dr0))return 0; hits+=i?100:1; if(hits%100<3||i)c->EFlags|=0x10000; else c->Dr7&=~1; return -1;}
__attribute__((noinline)) static int plus(int a){__asm__ volatile("nop"); return a+1;}
static DWORD WINAPI adds(void*p){int n=0; for(int i=0;i<5;i++)n=plus(n); SetLastError(77); return n+GetLastError();}
static void test_breakpoints(void){
 void*handler=AddVectoredExceptionHandler(1,on_step);
 for(int k=0;k<2;k++){ static CONTEXT c; DWORD code=0; HANDLE h=k?GetCurrentThread():CreateThread(0,0,adds,0,CREATE_SUSPENDED,0); hits=0;
  c.ContextFlags=CONTEXT_DEBUG_REGISTERS; c.Dr0=(DWORD)plus; c.Dr1=(DWORD)GetProcAddress(GetModuleHandleA("kernel32"),"SetLastError"); c.Dr7=5;
  CHECK(SetThreadContext(h,&c)); c.Dr0=0; CHECK(GetThreadContext(h,&c)&&c.Dr0==(DWORD)plus&&c.Dr7==5);
  if(k)code=adds(0); else ResumeThread(h),WaitForSingleObject(h,5000),GetExitCodeThread(h,&code); CHECK(code==82&&hits==103);
  c.Dr0=c.Dr1=c.Dr6=c.Dr7=0; if(k)CHECK(SetThreadContext(h,&c)&&adds(0)==82&&hits==103);}
 RemoveVectoredExceptionHandler(handler);}
// What belongs to a thread, and what comes from macOS, must lie where the program can reach it.
static void test_addresses(void){
 HMODULE c=LoadLibraryA("msvcrt.dll"); int*(__cdecl*err)(void)=(void*)GetProcAddress(c,"_errno"); char*(__cdecl*text)(int)=(void*)GetProcAddress(c,"strerror");
 int*(__cdecl*local)(long*)=(void*)GetProcAddress(c,"localtime"); char*(__cdecl*as)(int*)=(void*)GetProcAddress(c,"asctime"); unsigned long*(__cdecl*dos)(void)=(void*)GetProcAddress(c,"__doserrno");
 *err()=2; CHECK(*err()==2&&!lstrcmpA(text(2),"No such file or directory")); *dos()=3; CHECK(*dos()==3);
 long noon=43200+86400*200; int*t=local(&noon); CHECK(t[5]==70&&t[4]==6); CHECK(as(t)[24]=='\n');
 char*(WINAPI*ip)(DWORD)=(void*)GetProcAddress(LoadLibraryA("ws2_32.dll"),"inet_ntoa"); CHECK(!lstrcmpA(ip(0x0100007f),"127.0.0.1"));}
void start(void){
 test_addresses(); test_menus(); test_ole_arrays(); test_contexts(); test_changed_contexts(); test_breakpoints();
 tls=TlsAlloc(); HANDLE t[4]; for(int i=0;i<4;i++)t[i]=CreateThread(0,0,work,(void*)(i+1),0,0);
 CHECK(WaitForMultipleObjects(4,t,TRUE,5000)==0); CHECK(order==4); DWORD c; CHECK(GetExitCodeThread(t[2],&c)&&c==6);
 char*p=VirtualAlloc(0,100000,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE); CHECK(p&&(DWORD)p<0x80000000); p[99999]=1;
 MEMORY_BASIC_INFORMATION m; CHECK(VirtualQuery(p,&m,sizeof m)==sizeof m&&m.AllocationBase==p&&m.State==MEM_COMMIT&&m.RegionSize>=100000); CHECK(VirtualFree(p,0,MEM_RELEASE));
 CHECK(VirtualQuery(p,&m,sizeof m)&&m.State==MEM_FREE);
 CRITICAL_SECTION s; InitializeCriticalSection(&s); EnterCriticalSection(&s);CHECK(s.RecursionCount==1);LeaveCriticalSection(&s);DeleteCriticalSection(&s);
 HMODULE k=GetModuleHandleA("kernel32"); CHECK(GetProcAddress(k,"Sleep")==(void*)Sleep); CHECK(GetProcAddress(k,"NoSuch")==0&&GetLastError()==127);
 TRY(*(volatile int*)0x1234=5); CHECK(code==0xc0000005&&where==0x1234);
 TRY(RaiseException(0xe0001234,0,0,0)); CHECK(code==0xe0001234);
 SYSTEMTIME st; GetSystemTime(&st); CHECK(st.wYear>=2026);
 WNDCLASSA wc={0}; wc.lpfnWndProc=proc; wc.lpszClassName="x"; wc.hInstance=GetModuleHandleA(0); CHECK(RegisterClassA(&wc)); order=0;
 HWND h=CreateWindowExA(0,"x","title",WS_OVERLAPPEDWINDOW,10,20,200,100,0,0,0,(void*)0x1234); CHECK(h&&order==100); CHECK(SendMessageA(h,WM_USER,3,4)==7);
 GetWindowTextA(h,buf,300); CHECK(!lstrcmpA(buf,"title")); RECT r; CHECK(GetWindowRect(h,&r)&&r.right-r.left==200); CHECK(DestroyWindow(h));
 wsprintfA(buf,"%d %s %04X %c",-5,"text",0xab,'z'); CHECK(!lstrcmpA(buf,"-5 text 00AB z"));
 int (__cdecl*print)(char*,const char*,...)=(void*)GetProcAddress(LoadLibraryA("msvcrt.dll"),"sprintf"); CHECK(print);
 CHECK(print(buf,"%I64d %.2f %d %p",-5000000000ll,1.5,7,(void*)0x1234)==27); CHECK(!lstrcmpA(buf,"-5000000000 1.50 7 00001234"));
 say(fails?"failed\n":"done\n"); ExitProcess(fails?1:42);}
