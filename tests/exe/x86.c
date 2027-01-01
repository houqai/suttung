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
void start(void){
 test_menus(); test_ole_arrays();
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
