// Textures and buffers that Direct3D 9Ex, Direct3D 11 and another process share.
#include <d3d11_1.h>
#include <d3d9.h>
#include <dxgi1_2.h>
#include <initializer_list>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;
#define CHECK(x) do { if (!(x)) printf("FAIL line %d: %s\n", __LINE__, #x), failures++; } while (0)
#define OK(x) do { HRESULT hr_ = (x); if (hr_ != S_OK) printf("FAIL line %d: %s is %08lx\n", __LINE__, #x, (unsigned long)hr_), failures++; } while (0)

static ID3D11Device *device;
static ID3D11DeviceContext *context;
static IDirect3DDevice9Ex *nine;

static ID3D11Texture2D *texture(UINT width, UINT height, UINT misc) {
    D3D11_TEXTURE2D_DESC d = {width, height, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
        D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, misc};
    ID3D11Texture2D *t = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &t));
    return t;
}
static void fill(ID3D11Texture2D *t, float red, float green, float blue) {
    ID3D11RenderTargetView *view = nullptr;
    OK(device->CreateRenderTargetView(t, nullptr, &view));
    float color[4] = {red, green, blue, 1};
    context->ClearRenderTargetView(view, color);
    view->Release();
}
static uint32_t read(ID3D11Resource *r, UINT x, UINT y) {
    D3D11_RESOURCE_DIMENSION kind;
    r->GetType(&kind);
    ID3D11Resource *copy = nullptr;
    if (kind == D3D11_RESOURCE_DIMENSION_BUFFER) {
        D3D11_BUFFER_DESC d;
        ((ID3D11Buffer *)r)->GetDesc(&d);
        d.Usage = D3D11_USAGE_STAGING, d.BindFlags = d.MiscFlags = 0, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        OK(device->CreateBuffer(&d, nullptr, (ID3D11Buffer **)&copy));
    } else {
        D3D11_TEXTURE2D_DESC d;
        ((ID3D11Texture2D *)r)->GetDesc(&d);
        d.Usage = D3D11_USAGE_STAGING, d.BindFlags = d.MiscFlags = 0, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        OK(device->CreateTexture2D(&d, nullptr, (ID3D11Texture2D **)&copy));
    }
    context->CopyResource(copy, r);
    D3D11_MAPPED_SUBRESOURCE m = {};
    OK(context->Map(copy, 0, D3D11_MAP_READ, 0, &m));
    uint32_t value = m.pData ? *(uint32_t *)((char *)m.pData + y * m.RowPitch + x * 4) : 0;
    context->Unmap(copy, 0);
    copy->Release();
    return value;
}
/// Everything that the device has been told is done afterwards.
static void finish(void) {
    D3D11_QUERY_DESC d = {D3D11_QUERY_EVENT, 0};
    ID3D11Query *query = nullptr;
    OK(device->CreateQuery(&d, &query));
    context->End(query);
    context->Flush();
    while (context->GetData(query, nullptr, 0, 0) == S_FALSE) Sleep(0);
    query->Release();
}
static HANDLE handle_of(ID3D11Resource *r) {
    IDXGIResource *resource = nullptr;
    HANDLE handle = nullptr;
    OK(r->QueryInterface(__uuidof(IDXGIResource), (void **)&resource));
    OK(resource->GetSharedHandle(&handle));
    resource->Release();
    return handle;
}

static uint32_t read9(IDirect3DTexture9 *t, UINT x, UINT y) {
    IDirect3DSurface9 *from = nullptr, *to = nullptr;
    D3DSURFACE_DESC d;
    OK(t->GetSurfaceLevel(0, &from));
    OK(from->GetDesc(&d));
    OK(nine->CreateOffscreenPlainSurface(d.Width, d.Height, d.Format, D3DPOOL_SYSTEMMEM, &to, nullptr));
    OK(nine->GetRenderTargetData(from, to));
    D3DLOCKED_RECT r = {};
    OK(to->LockRect(&r, nullptr, D3DLOCK_READONLY));
    uint32_t value = *(uint32_t *)((char *)r.pBits + y * r.Pitch + x * 4);
    to->UnlockRect();
    from->Release(), to->Release();
    return value;
}
static void fill9(IDirect3DTexture9 *t, D3DCOLOR color) {
    IDirect3DSurface9 *s = nullptr;
    OK(t->GetSurfaceLevel(0, &s));
    OK(nine->ColorFill(s, nullptr, color));
    s->Release();
    IDirect3DQuery9 *query = nullptr;
    OK(nine->CreateQuery(D3DQUERYTYPE_EVENT, &query));
    query->Issue(D3DISSUE_END);
    while (query->GetData(nullptr, 0, D3DGETDATA_FLUSH) == S_FALSE) Sleep(0);
    query->Release();
}
static void nine_and_eleven(void) {
    // Made by Direct3D 9Ex
    HANDLE handle = nullptr;
    IDirect3DTexture9 *first = nullptr, *second = nullptr, *again = nullptr, *bad = nullptr;
    OK(nine->CreateTexture(32, 16, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &first, &handle));
    CHECK(handle);
    ID3D11Texture2D *opened = nullptr;
    OK(device->OpenSharedResource(handle, __uuidof(ID3D11Texture2D), (void **)&opened));
    OK(nine->CreateTexture(32, 16, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &again, &handle));
    CHECK(nine->CreateTexture(32, 32, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &bad, &handle) == D3DERR_INVALIDCALL && !bad);
    HANDLE wrong = (HANDLE)(uintptr_t)0x1234;
    CHECK(nine->CreateTexture(32, 16, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &bad, &wrong) == D3DERR_INVALIDCALL && !bad);
    for (int i = 1; i <= 20; i++) {
        fill9(first, 0xff102000 + i);
        CHECK(read(opened, 31, 15) == 0xff102000u + i && read9(again, 3, 3) == 0xff102000u + i);
        fill(opened, 1, 0, i / 255.f);
        finish();
        CHECK(read9(first, 7, 7) == 0xffff0000u + i);
    }
    // Made by Direct3D 11
    ID3D11Texture2D *newer = texture(20, 20, D3D11_RESOURCE_MISC_SHARED);
    fill(newer, 0, 1, 0);
    finish();
    handle = handle_of(newer);
    OK(nine->CreateTexture(20, 20, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &second, &handle));
    if (second) CHECK(read9(second, 19, 19) == 0xff00ff00);
    // Surfaces, and a device that is not Ex
    IDirect3DSurface9 *target = nullptr, *same = nullptr;
    handle = nullptr;
    OK(nine->CreateRenderTarget(8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, 0, FALSE, &target, &handle));
    OK(nine->CreateRenderTarget(8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, 0, FALSE, &same, &handle));
    CHECK(handle && target != same);
    for (IUnknown *u : {(IUnknown *)first, (IUnknown *)second, (IUnknown *)again, (IUnknown *)opened, (IUnknown *)newer, (IUnknown *)target, (IUnknown *)same}) {
        if (u) u->Release();
    }
}

static IDXGIKeyedMutex *mutex_of(ID3D11Texture2D *t) {
    IDXGIKeyedMutex *mutex = nullptr;
    OK(t->QueryInterface(__uuidof(IDXGIKeyedMutex), (void **)&mutex));
    return mutex;
}
static const DWORD ACCESS = DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE;
/// The other process: a texture, a buffer, and one in turns, which comes by its name or by a handle.
static int child(char **args) {
    HANDLE plain = (HANDLE)(uintptr_t)strtoull(args[0], nullptr, 16), numbers = (HANDLE)(uintptr_t)strtoull(args[1], nullptr, 16);
    ID3D11Device1 *newer = nullptr;
    OK(device->QueryInterface(__uuidof(ID3D11Device1), (void **)&newer));
    ID3D11Texture2D *t = nullptr, *turns = nullptr, *by_handle = nullptr;
    ID3D11Buffer *b = nullptr;
    OK(device->OpenSharedResource(plain, __uuidof(ID3D11Texture2D), (void **)&t));
    OK(device->OpenSharedResource(numbers, __uuidof(ID3D11Buffer), (void **)&b));
    OK(newer->OpenSharedResourceByName(L"Suttung turns", ACCESS, __uuidof(ID3D11Texture2D), (void **)&turns));
    CHECK(newer->OpenSharedResourceByName(L"Suttung nothing", ACCESS, __uuidof(ID3D11Texture2D), (void **)&by_handle) != S_OK);
    if (!t || !b || !turns) return 1;
    D3D11_TEXTURE2D_DESC d;
    t->GetDesc(&d);
    CHECK(d.Width == 100 && d.Height == 50 && d.Format == DXGI_FORMAT_B8G8R8A8_UNORM && read(t, 99, 49) == 0xff0000ff);
    CHECK(read(b, 4999, 0) == 4999 * 3);
    uint32_t more = 77;
    D3D11_BOX box = {16, 0, 0, 20, 1, 1};
    context->UpdateSubresource(b, 0, &box, &more, 0, 0);
    fill(t, 1, 1, 0);
    finish();
    IDXGIKeyedMutex *mutex = mutex_of(turns);
    for (int i = 0; i < 20; i++) {
        OK(mutex->AcquireSync(i * 2 + 1, 10000));
        CHECK(read(turns, 5, 5) == 0xff000000u + i);
        fill(turns, 0, i / 255.f, 0);
        OK(mutex->ReleaseSync(i * 2 + 2));
    }
    // The handle that the parent has put here
    OK(mutex->AcquireSync(41, 10000));
    uint32_t given = read(turns, 0, 0);
    OK(mutex->ReleaseSync(42));
    OK(newer->OpenSharedResource1((HANDLE)(uintptr_t)given, __uuidof(ID3D11Texture2D), (void **)&by_handle));
    CHECK(by_handle && read(by_handle, 9, 9) == 0xffff00ff);
    return failures != 0;
}
static void two_processes(const char *own) {
    ID3D11Texture2D *t = texture(100, 50, D3D11_RESOURCE_MISC_SHARED);
    fill(t, 0, 0, 1);
    uint32_t numbers[5000];
    for (int i = 0; i < 5000; i++) numbers[i] = i * 3;
    D3D11_BUFFER_DESC d = {sizeof numbers, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, D3D11_RESOURCE_MISC_SHARED, 0};
    D3D11_SUBRESOURCE_DATA data = {numbers, 0, 0};
    ID3D11Buffer *b = nullptr;
    OK(device->CreateBuffer(&d, &data, &b));
    const UINT in_turns = D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;
    ID3D11Texture2D *turns = texture(10, 10, in_turns), *last = texture(10, 10, D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE);
    IDXGIResource1 *resource = nullptr;
    HANDLE handle = nullptr, its = nullptr, there = nullptr;
    OK(turns->QueryInterface(__uuidof(IDXGIResource1), (void **)&resource));
    OK(resource->CreateSharedHandle(nullptr, ACCESS, L"Suttung turns", &handle));
    resource->Release();
    OK(last->QueryInterface(__uuidof(IDXGIResource1), (void **)&resource));
    OK(resource->CreateSharedHandle(nullptr, ACCESS, nullptr, &its));
    resource->Release();
    fill(last, 1, 0, 1);
    finish();

    char line[600];
    snprintf(line, sizeof line, "\"%s\" child %llx %llx", own, (unsigned long long)(uintptr_t)handle_of(t), (unsigned long long)(uintptr_t)handle_of(b));
    STARTUPINFOA startup = {sizeof startup};
    PROCESS_INFORMATION process = {};
    CHECK(CreateProcessA(nullptr, line, nullptr, nullptr, FALSE, 0, nullptr, nullptr, &startup, &process));
    IDXGIKeyedMutex *mutex = mutex_of(turns);
    for (int i = 0; i < 20; i++) {
        HRESULT result = mutex->AcquireSync(i * 2, 20000);
        CHECK(result == S_OK);
        if (result != S_OK) return;
        if (i) CHECK(read(turns, 3, 9) == 0xff000000u + ((i - 1) << 8));
        fill(turns, 0, 0, i / 255.f);
        OK(mutex->ReleaseSync(i * 2 + 1));
    }
    OK(mutex->AcquireSync(40, 20000));
    CHECK(DuplicateHandle(GetCurrentProcess(), its, process.hProcess, &there, 0, FALSE, DUPLICATE_SAME_ACCESS) && there);
    uint32_t given[100] = {(uint32_t)(uintptr_t)there};
    context->UpdateSubresource(turns, 0, nullptr, given, 40, 0);
    OK(mutex->ReleaseSync(41));
    DWORD code = 99;
    CHECK(WaitForSingleObject(process.hProcess, 20000) == WAIT_OBJECT_0 && GetExitCodeProcess(process.hProcess, &code) && code == 0);
    CHECK(read(t, 50, 25) == 0xffffff00 && read(b, 4, 0) == 77 && read(b, 5, 0) == 15);
    // A name is free again once its handle is closed.
    CHECK(CloseHandle(handle) && CloseHandle(its));
    OK(turns->QueryInterface(__uuidof(IDXGIResource1), (void **)&resource));
    OK(resource->CreateSharedHandle(nullptr, ACCESS, L"Suttung turns", &handle));
    CHECK(CloseHandle(handle));
    resource->Release(), mutex->Release(), turns->Release(), last->Release(), b->Release(), t->Release();
}

int main(int count, char **args) {
    HRESULT result = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context);
    if (result != S_OK) {
        puts("no graphics card");
        return 43;
    }
    if (count > 3 && !strcmp(args[1], "child")) return child(args + 2);
    IDirect3D9Ex *d3d = nullptr;
    OK(Direct3DCreate9Ex(D3D_SDK_VERSION, &d3d));
    HWND window = CreateWindowA("static", "shared", WS_POPUP, 0, 0, 64, 64, nullptr, nullptr, nullptr, nullptr);
    D3DPRESENT_PARAMETERS p = {};
    p.Windowed = TRUE, p.SwapEffect = D3DSWAPEFFECT_DISCARD, p.BackBufferFormat = D3DFMT_X8R8G8B8, p.hDeviceWindow = window;
    OK(d3d->CreateDeviceEx(0, D3DDEVTYPE_HAL, window, D3DCREATE_HARDWARE_VERTEXPROCESSING, &p, nullptr, &nine));
    if (!nine) return 1;
    nine_and_eleven();
    char own[300];
    GetModuleFileNameA(nullptr, own, sizeof own);
    two_processes(own);
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
